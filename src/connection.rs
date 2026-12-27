use crate::{
    components, files, metrics,
    store::{Profile, Store},
    transfer,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use russh::{
    ChannelMsg, client,
    keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key, ssh_key::HashAlg},
};
use russh_sftp::client::SftpSession;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, timeout},
};
use zeroize::Zeroizing;

pub type Emit = Arc<dyn Fn(Value) + Send + Sync>;
pub type Storage = Arc<Mutex<Store>>;
const WAIT: Duration = Duration::from_secs(18);
const LIGHT_INTERVAL: Duration = Duration::from_secs(30);
const BACKGROUND_INTERVAL: Duration = Duration::from_secs(15);
const STARTUP_BYTES: usize = 256 * 1024;
const WINDOW: usize = 32;
#[derive(Clone, Copy, PartialEq, Eq)]
enum MonitorView {
    Legacy, // Clients without the view / frame acknowledgement protocol.
    Background,
    Network,
    Summary,
    Full,
}
impl MonitorView {
    fn from_cmd(cmd: &Value) -> Option<Self> {
        match cmd["monitor"].as_str()? {
            "background" => Some(Self::Background),
            "network" => Some(Self::Network),
            "summary" => Some(Self::Summary),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}
#[derive(Clone, Copy)]
struct MonitorOptions {
    interval: u64,
    detailed: bool,
    low_load: bool,
    view: MonitorView,
}
impl MonitorOptions {
    fn light(self) -> bool {
        self.low_load || self.view == MonitorView::Background
    }
    fn changed(self, other: &Self) -> bool {
        self.view != other.view
            || self.detailed != other.detailed
            || self.low_load != other.low_load
    }
}
pub struct Connection {
    input: mpsc::Sender<Value>,
    file: mpsc::Sender<Value>,
    transfers: mpsc::Sender<Value>,
    tools: mpsc::Sender<Value>,
    trust: Option<oneshot::Sender<bool>>,
    credit: Arc<Semaphore>,
    frame_ack: watch::Sender<u64>,
    settings: watch::Sender<MonitorOptions>,
    task: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) struct Server {
    verified: Arc<std::sync::OnceLock<String>>,
    endpoint: String,
    trust: Option<oneshot::Receiver<bool>>,
    store: Storage,
    emit: Emit,
}

impl client::Handler for Server {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        let key = key.public_key();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let old = self
            .store
            .lock()
            .unwrap()
            .data
            .hosts
            .get(&self.endpoint)
            .cloned();
        if old.as_ref() == Some(&fingerprint) {
            let _ = self.verified.set(fingerprint);
            return Ok(true);
        }
        let Some(rx) = self.trust.take() else {
            return Ok(false);
        };
        (self.emit)(
            json!({"type":"hostKey","host":self.endpoint,"algorithm":key.algorithm().to_string(),"fingerprint":fingerprint,"previous":old}),
        );
        if !rx.await.unwrap_or(false) {
            return Ok(false);
        }
        let mut store = self.store.lock().unwrap();
        ensure!(
            store.data.hosts.get(&self.endpoint) == old.as_ref(),
            "服务器密钥已在其他会话中更新，请重试"
        );
        store.change(|data| {
            data.hosts
                .insert(self.endpoint.clone(), fingerprint.clone());
        })?;
        let _ = self.verified.set(fingerprint);
        Ok(true)
    }
}

struct Worker {
    emit: Emit,
    input: mpsc::Receiver<Value>,
    file: mpsc::Receiver<Value>,
    transfers: mpsc::Receiver<Value>,
    tools: mpsc::Receiver<Value>,
    credit: Arc<Semaphore>,
    frame_ack: watch::Receiver<u64>,
    settings: watch::Receiver<MonitorOptions>,
    server: Server,
}

impl Connection {
    pub fn spawn(
        rt: &Handle,
        p: Profile,
        password: Zeroizing<String>,
        store: Storage,
        emit: Emit,
        cmd: &Value,
    ) -> Self {
        let (tx, rx) = mpsc::channel(512);
        let (ftx, frx) = mpsc::channel(16);
        let (transfers, transfer_rx) = mpsc::channel(32);
        let (tools, requests) = mpsc::channel(2);
        let (trust, check) = oneshot::channel();
        let (frame_ack, frames) = watch::channel(0);
        let (settings, changes) = watch::channel(MonitorOptions {
            interval: cmd["interval"].as_u64().unwrap_or(2).clamp(1, 30),
            detailed: false,
            view: MonitorView::from_cmd(cmd).unwrap_or(MonitorView::Legacy),
            low_load: store.lock().unwrap().data.options["lowLoad"] == true,
        });
        let credit = Arc::new(Semaphore::new(WINDOW));
        let server = Server {
            verified: Default::default(),
            endpoint: p.endpoint(),
            trust: Some(check),
            store,
            emit: emit.clone(),
        };
        let worker = Worker {
            emit: emit.clone(),
            input: rx,
            file: frx,
            transfers: transfer_rx,
            tools: requests,
            credit: credit.clone(),
            frame_ack: frames,
            settings: changes,
            server,
        };
        let size = dimensions(cmd);
        let task = rt.spawn(async move {
            let msg = match worker.start(p, password, size).await {
                Ok(()) => "会话已结束".to_owned(),
                Err(e) => format!("{e:#}"),
            };
            emit(json!({"type":"closed","text":msg}));
        });
        Self {
            input: tx,
            file: ftx,
            transfers,
            tools,
            trust: Some(trust),
            task,
            credit,
            frame_ack,
            settings,
        }
    }
    pub fn low_load(&self, enabled: bool) {
        self.settings.send_if_modified(|opt| {
            if opt.low_load == enabled {
                return false;
            }
            opt.low_load = enabled;
            if enabled {
                opt.detailed = false;
                if opt.view != MonitorView::Legacy {
                    opt.view = MonitorView::Background;
                }
            }
            true
        });
    }
    pub fn dispatch(&mut self, cmd: Value) -> Result<()> {
        match cmd["op"].as_str().unwrap_or_default() {
            "trust" => {
                if let Some(tx) = self.trust.take() {
                    let _ = tx.send(cmd["accept"] == true);
                }
            }
            "ack" if cmd.get("frame").is_some() => {
                self.frame_ack.send_if_modified(|last| {
                    if cmd["frame"].as_u64() != last.checked_add(1) {
                        return false;
                    }
                    *last += 1;
                    true
                });
            }
            "ack" => {
                if self.credit.available_permits() < WINDOW {
                    self.credit.add_permits(1)
                }
            }
            "interval" => {
                self.settings.send_if_modified(|opt| {
                    let interval = cmd["interval"].as_u64().unwrap_or(2).clamp(1, 30);
                    let notify = !opt.low_load && opt.interval != interval;
                    opt.interval = interval;
                    notify
                });
            }
            "processView" => {
                self.settings.send_if_modified(|opt| {
                    let view = MonitorView::from_cmd(&cmd).unwrap_or(opt.view);
                    let enabled = cmd["enabled"] == true
                        && matches!(view, MonitorView::Full | MonitorView::Legacy);
                    if opt.low_load || (opt.detailed == enabled && opt.view == view) {
                        return false;
                    }
                    opt.view = view;
                    opt.detailed = enabled;
                    true
                });
            }
            "input" | "resize" => self
                .input
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("终端未连接或输入过快"))?,
            "component" if self.settings.borrow().low_load => bail!("低负载模式下组件已暂停"),
            "component" => self
                .tools
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("组件连接已断开或队列已满"))?,
            "download" | "upload" | "transferControl" => self
                .transfers
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("传输管理器未连接或队列已满"))?,
            "list" | "tree" | "open" | "mkdir" if self.settings.borrow().low_load => {
                bail!("请先退出低负载模式再浏览文件")
            }
            "list" | "tree" | "open" | "save" | "mkdir" => self
                .file
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("SFTP 不可用或队列已满"))?,
            _ => bail!("未知操作"),
        }
        Ok(())
    }
}

fn dimensions(cmd: &Value) -> (u32, u32) {
    (
        cmd["cols"].as_u64().unwrap_or(100).clamp(2, 1200) as u32,
        cmd["rows"].as_u64().unwrap_or(30).clamp(2, 600) as u32,
    )
}

impl Worker {
    async fn start(
        self,
        p: Profile,
        secret: Zeroizing<String>,
        (cols, rows): (u32, u32),
    ) -> Result<()> {
        let Self {
            emit,
            mut input,
            file,
            transfers,
            mut tools,
            credit,
            frame_ack,
            server,
            settings,
        } = self;
        let account = p.id();
        let verified = server.verified.clone();
        let transfers_root = server.store.lock().unwrap().transfer_dir();
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(20));
        config.keepalive_max = 3;
        config.nodelay = true;
        let socket = timeout(
            WAIT,
            tokio::net::TcpStream::connect((p.host.as_str(), p.port)),
        )
        .await
        .context("连接超时")?
        .context("无法连接到此主机，请检查地址和端口")?;
        socket.set_nodelay(true)?;
        let mut session = timeout(
            Duration::from_secs(125),
            client::connect_stream(Arc::new(config), socket, server),
        )
        .await
        .context("等待 SSH 握手或确认指纹超时")?
        .context("SSH 握手未完成")?;
        let auth = if p.key_path.is_empty() {
            let auth = timeout(
                WAIT,
                session.authenticate_password(&p.user, secret.as_str()),
            )
            .await
            .context("登录超时")??;
            drop(secret);
            auth
        } else {
            let key = tokio::task::spawn_blocking(move || {
                load_secret_key(p.key_path, (!secret.is_empty()).then_some(secret.as_str()))
            })
            .await?
            .context("读取私钥失败，请检查文件与口令")?;
            let hash = timeout(WAIT, session.best_supported_rsa_hash())
                .await??
                .flatten();
            timeout(
                WAIT,
                session.authenticate_publickey(
                    &p.user,
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                ),
            )
            .await
            .context("私钥登录超时")??
        };
        ensure!(
            auth.success(),
            "登录失败，请核对用户名、密码或私钥及服务器的登录方式"
        );
        let session = Arc::new(session);
        let task_dir = transfer::directory(
            &transfers_root,
            &account,
            verified.get().context("未确认主机指纹")?,
        );
        let mut shell = timeout(WAIT, session.channel_open_session())
            .await
            .context("终端通道超时")??;
        shell
            .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
            .await?;
        shell.request_shell(true).await?;
        // Some servers send a banner before acknowledging the PTY and shell.
        // Bound it independently; the renderer may not be ready to ACK yet.
        let mut startup = Vec::new();
        timeout(WAIT, async {
            let mut replies = 0;
            while replies < 2 {
                match shell.wait().await {
                    Some(ChannelMsg::Success) => replies += 1,
                    Some(ChannelMsg::Failure) | None | Some(ChannelMsg::Close) => {
                        bail!("服务器拒绝启动交互式终端")
                    }
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        ensure!(
                            startup.len() + data.len() <= STARTUP_BYTES,
                            "终端启动输出过大"
                        );
                        startup.extend_from_slice(&data);
                    }
                    _ => {}
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("启动终端超时")??;
        if !startup.is_empty() {
            credit.try_acquire()?.forget();
            emit(json!({"type":"output","base64":STANDARD.encode(startup),"ack":true}));
        }
        emit(json!({"type":"ready"}));
        let terminal = async {
            // Only throttle reading output. Even with all credits in use,
            // input (including Ctrl+C), resize and shutdown must keep flowing.
            let mut pending = None;
            loop {
                tokio::select! {
                    cmd=input.recv()=>match cmd {
                        None=>break,
                        Some(v) if v["op"]=="resize"=>{
                            let (cols,rows)=dimensions(&v);
                            shell.window_change(cols,rows,0,0).await?;
                        }
                        Some(v)=>if let Some(s)=v["data"].as_str(){shell.data(s.as_bytes()).await?},
                    },
                    permit=credit.acquire(), if pending.is_some()=>{
                        permit?.forget();
                        let data = pending.take().unwrap();
                        emit(json!({"type":"output","base64":STANDARD.encode(data),"ack":true}));
                    }
                    msg=shell.wait(), if pending.is_none()=>match msg {
                        Some(ChannelMsg::Data{data}) | Some(ChannelMsg::ExtendedData{data,..})=>pending=Some(data),
                        None|Some(ChannelMsg::Close|ChannelMsg::Eof|ChannelMsg::ExitStatus{..})=>break,
                        _=>{}
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        // Defer the browser's first channel and home directory listing.
        // Existing browsers, editor saves and transfer channels are independent.
        let mut browser_settings = settings.clone();
        let file_loop = async {
            if browser_settings
                .wait_for(|opt| !opt.low_load)
                .await
                .is_err()
            {
                return;
            }
            let open_browser = || async {
                timeout(WAIT, open_sftp(&session))
                    .await
                    .context("SFTP 启动超时")?
            };
            match open_browser().await {
                Ok(sftp) => {
                    if browser_settings
                        .wait_for(|opt| !opt.low_load)
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let send = emit.clone();
                    files::run(sftp, file, move |v| send(v), open_browser).await;
                }
                Err(e) => emit(
                    json!({"type":"fileError","op":"init","text":format!("无法启动 SFTP · {e:#}")}),
                ),
            }
            std::future::pending::<()>().await
        };
        let components_settings = settings.clone();
        let components_loop = async {
            while let Some(mut cmd) = tools.recv().await {
                cmd["sshPort"] = json!(p.port);
                let tool = cmd["tool"].as_str().unwrap_or_default();
                let action = cmd["action"].as_str().unwrap_or_default();
                if components_settings.borrow().low_load {
                    emit(
                        json!({"type":"component","tool":tool,"action":action,"ok":false,"items":[],"text":"低负载模式下组件已暂停"}),
                    );
                    continue;
                }
                let result = timeout(Duration::from_secs(45), run_component(&session, &cmd))
                    .await
                    .context("请求超时，请刷新核实服务器的实际状态")
                    .and_then(|r| r);
                let (ok, items, text) = match result {
                    Ok(items) => (true, items, String::new()),
                    Err(err) => (false, Vec::new(), err.to_string()),
                };
                emit(
                    json!({"type":"component","tool":tool,"action":action,"ok":ok,"items":items,"text":text}),
                );
            }
        };
        tokio::select! {
            result=terminal=>result,
            _=components_loop=>Ok(()),
            _=transfer::serve(session.clone(), transfers, emit.clone(), task_dir)=>Ok(()),
            _=file_loop=>Ok(()),
            _=monitor(&session,settings,frame_ack,emit.clone())=>Ok(()),
        }
    }
}

pub(crate) type Session = client::Handle<Server>;
// Each component command gets its own non-interactive SSH channel. Never
// inject a management action into the terminal's current foreground program.
async fn run_component(session: &Session, cmd: &Value) -> Result<Vec<Value>> {
    let (script, source) = components::command(cmd)?;
    let mut channel = session.channel_open_session().await?;
    channel.exec(true, script).await?;
    channel.data(source.as_bytes()).await?;
    channel.eof().await?;
    let mut buf = Vec::new();
    let mut status = None;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                ensure!(
                    buf.len() + data.len() <= 4 * 1024 * 1024,
                    "组件数据超过 4 MiB"
                );
                buf.extend_from_slice(&data);
            }
            ChannelMsg::Failure => bail!("服务器拒绝了组件命令"),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    match status {
        Some(0) => components::response(&buf),
        Some(127) => bail!("服务器需要安装 Python 3，且当前账号可执行 python3"),
        _ => bail!("远程插件运行失败，请检查 Python 3 版本和当前账号的权限"),
    }
}
async fn open_sftp(session: &Session) -> Result<SftpSession> {
    let channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    Ok(SftpSession::new(channel.into_stream()).await?)
}

async fn snapshot(session: &Session, options: MonitorOptions) -> Result<(Vec<u8>, u128)> {
    let start = Instant::now();
    let mut channel = session.channel_open_session().await?;
    let latency = start.elapsed().as_millis();
    let (script, max_bytes) = if options.light() {
        (metrics::LIGHT.to_owned(), 1024)
    } else if matches!(options.view, MonitorView::Summary | MonitorView::Network) {
        (
            metrics::summary_script(options.view == MonitorView::Network),
            8 * 1024 * 1024,
        )
    } else {
        (metrics::script(options.detailed), 8 * 1024 * 1024)
    };
    channel.exec(true, script).await?;
    let mut buf = Vec::with_capacity(max_bytes.min(8192));
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                ensure!(buf.len() + data.len() <= max_bytes, "监控数据超过限制");
                buf.extend_from_slice(&data)
            }
            ChannelMsg::Close | ChannelMsg::Eof => break,
            ChannelMsg::Failure => bail!("服务器拒绝监控命令"),
            _ => {}
        }
    }
    Ok((buf, latency))
}

const LARGE_SNAPSHOT: usize = 64 * 1024;
// monitor() shares a select! task with the PTY. Keep large process parsing
// and IPC serialization off that task without starting one thread per session.
static PROCESS_WORKERS: Semaphore = Semaphore::const_new(2);

async fn process_frame<T: Send + 'static>(
    bytes: usize,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    if bytes < LARGE_SNAPSHOT {
        return Ok(work());
    }
    let permit = PROCESS_WORKERS.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || {
        // Hold the slot until work finishes, even if the session is closed.
        let _permit = permit;
        work()
    })
    .await?)
}

async fn monitor(
    session: &Session,
    mut settings: watch::Receiver<MonitorOptions>,
    mut frame_ack: watch::Receiver<u64>,
    emit: Emit,
) {
    let mut sampler = metrics::Sampler::default();
    let mut frame = 0_u64;
    // A separate deadline survives repeated toggles, setting changes, timeouts
    // and failed light requests. None of them can start a second poll early.
    let mut next_light = time::Instant::now();
    let mut next_background = next_light;
    loop {
        let options = *settings.borrow_and_update();
        if options.light() {
            sampler = metrics::Sampler::default();
            let (next, period) = if options.low_load {
                (&mut next_light, LIGHT_INTERVAL)
            } else {
                (&mut next_background, BACKGROUND_INTERVAL)
            };
            if time::Instant::now() < *next {
                tokio::select! {
                    _ = time::sleep_until(*next) => {},
                    changed = settings.changed() => if changed.is_err() {break},
                }
                continue;
            }
            *next = time::Instant::now() + period;
        }
        let started = Instant::now();
        let response = tokio::select! {
            biased;
            changed = settings.wait_for(|opt| options.changed(opt)) => {
                if changed.is_err() {break;}
                continue;
            }
            response = timeout(Duration::from_secs(12), snapshot(session, options)) => response,
        };
        let current = *settings.borrow_and_update();
        if options.changed(&current) {
            continue;
        }
        let managed = options.view != MonitorView::Legacy;
        let bytes = match &response {
            Ok(Ok((raw, _))) => raw.len(),
            _ => 0,
        };
        let target = emit.clone();
        let view = settings.clone();
        let processed = process_frame(bytes, move || {
            let stale = || view.has_changed().is_err() || options.changed(&view.borrow());
            if stale() {
                return (sampler, None);
            }
            let summary = matches!(options.view, MonitorView::Summary | MonitorView::Network);
            let result = match response {
                Ok(Ok((raw, ms))) if options.light() => metrics::light_load(&raw)
                    .map(|load| json!({"type":"lightMetrics","load":load,"latency":ms}))
                    .ok_or_else(|| "无法获取系统负载".to_string()),
                Ok(Ok((raw, ms))) => {
                    let raw = String::from_utf8_lossy(&raw);
                    let data = if summary {
                        sampler.summary(&raw)
                    } else {
                        sampler.sample(&raw)
                    };
                    data.map(|mut data| {
                        data["latency"] = json!(ms);
                        let mut event = json!({"type":"metrics"});
                        event["data"] = data;
                        event
                    })
                }
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("采集超时".to_string()),
            };
            let (mut event, delay) = match result {
                Ok(event) => (event, current.interval),
                Err(text) => (json!({"type":"metricsError","text":text}), 10),
            };
            if stale() {
                return (sampler, None);
            }
            if managed {
                event["frame"] = json!(frame + 1);
                event["monitor"] = json!(if options.low_load {
                    "low"
                } else {
                    match options.view {
                        MonitorView::Background => "background",
                        MonitorView::Summary => "summary",
                        MonitorView::Network => "network",
                        _ => "full",
                    }
                });
            }
            target(event);
            (sampler, Some(delay))
        })
        .await;
        let Ok((updated, delay)) = processed else {
            break;
        };
        sampler = updated;
        // Stale frames never consume an ACK number. Only one emitted frame
        // per session may wait for the WebView, independent of xterm credits.
        let Some(delay) = delay else { continue };
        if managed {
            frame += 1;
        }
        if managed && frame_ack.wait_for(|n| *n == frame).await.is_err() {
            break;
        }
        if options.light() {
            continue;
        }
        tokio::select! {
            _=time::sleep(Duration::from_secs(delay).saturating_sub(started.elapsed()).max(Duration::from_millis(200)))=>{},
            r=settings.changed()=>if r.is_err(){break},
        }
    }
}

#[tokio::test]
async fn large_monitor_frames_run_off_the_ssh_task() {
    let thread = || std::thread::current().id();
    let caller = thread();
    assert_eq!(process_frame(1024, thread).await.unwrap(), caller);
    assert_ne!(process_frame(LARGE_SNAPSHOT, thread).await.unwrap(), caller);
}

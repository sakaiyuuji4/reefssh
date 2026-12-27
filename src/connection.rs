use crate::{
    components, files, metrics,
    store::{Profile, Store},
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
const WINDOW: usize = 32;
#[derive(Clone, Copy)]
struct MonitorOptions {
    interval: u64,
    detailed: bool,
}
pub struct Connection {
    input: mpsc::Sender<Value>,
    file: mpsc::Sender<Value>,
    tools: mpsc::Sender<Value>,
    trust: Option<oneshot::Sender<bool>>,
    credit: Arc<Semaphore>,
    settings: watch::Sender<MonitorOptions>,
    task: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Server {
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
            data.hosts.insert(self.endpoint.clone(), fingerprint);
        })?;
        Ok(true)
    }
}

struct Worker {
    emit: Emit,
    input: mpsc::Receiver<Value>,
    file: mpsc::Receiver<Value>,
    tools: mpsc::Receiver<Value>,
    credit: Arc<Semaphore>,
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
        let (tools, requests) = mpsc::channel(2);
        let (trust, check) = oneshot::channel();
        let (settings, changes) = watch::channel(MonitorOptions {
            interval: cmd["interval"].as_u64().unwrap_or(2).clamp(1, 30),
            detailed: false,
        });
        let credit = Arc::new(Semaphore::new(WINDOW));
        let server = Server {
            endpoint: p.endpoint(),
            trust: Some(check),
            store,
            emit: emit.clone(),
        };
        let worker = Worker {
            emit: emit.clone(),
            input: rx,
            file: frx,
            tools: requests,
            credit: credit.clone(),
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
            tools,
            trust: Some(trust),
            task,
            credit,
            settings,
        }
    }
    pub fn dispatch(&mut self, cmd: Value) -> Result<()> {
        match cmd["op"].as_str().unwrap_or_default() {
            "trust" => {
                if let Some(tx) = self.trust.take() {
                    let _ = tx.send(cmd["accept"] == true);
                }
            }
            "ack" => {
                if self.credit.available_permits() < WINDOW {
                    self.credit.add_permits(1)
                }
            }
            "interval" => {
                self.settings.send_modify(|opt| {
                    opt.interval = cmd["interval"].as_u64().unwrap_or(2).clamp(1, 30);
                });
            }
            "processView" => {
                self.settings
                    .send_modify(|opt| opt.detailed = cmd["enabled"] == true);
            }
            "input" | "resize" => self
                .input
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("终端未连接或输入过快"))?,
            "component" => self
                .tools
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!("组件连接已断开或队列已满"))?,
            "list" | "tree" | "open" | "save" | "download" | "upload" | "mkdir" => self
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
            mut tools,
            credit,
            server,
            settings,
        } = self;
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
        let mut shell = timeout(WAIT, session.channel_open_session())
            .await
            .context("终端通道超时")??;
        shell
            .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
            .await?;
        shell.request_shell(true).await?;
        timeout(WAIT, async {
            let mut replies = 0;
            while replies < 2 {
                match shell.wait().await {
                    Some(ChannelMsg::Success) => replies += 1,
                    Some(ChannelMsg::Failure) | None | Some(ChannelMsg::Close) => {
                        bail!("服务器拒绝启动交互式终端")
                    }
                    Some(ChannelMsg::Data { data }) => {
                        emit(json!({"type":"output","base64":STANDARD.encode(&data)}))
                    }
                    _ => {}
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("启动终端超时")??;
        emit(json!({"type":"ready"}));
        let terminal = async {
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
                    msg=shell.wait()=>match msg {
                        Some(ChannelMsg::Data{data}) | Some(ChannelMsg::ExtendedData{data,..})=>{
                            credit.acquire().await?.forget();
                            emit(json!({"type":"output","base64":STANDARD.encode(&data),"ack":true}));
                        }
                        None|Some(ChannelMsg::Close|ChannelMsg::Eof|ChannelMsg::ExitStatus{..})=>break,
                        _=>{}
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let file_loop = async {
            match timeout(WAIT, open_sftp(&session))
                .await
                .context("SFTP 启动超时")
                .and_then(|r| r)
            {
                Ok(sftp) => {
                    let send = emit.clone();
                    files::run(sftp, file, move |v| send(v)).await;
                }
                Err(e) => emit(
                    json!({"type":"fileError","op":"init","text":format!("无法启动 SFTP · {e:#}")}),
                ),
            }
            std::future::pending::<()>().await
        };
        let components_loop = async {
            while let Some(cmd) = tools.recv().await {
                let tool = cmd["tool"].as_str().unwrap_or_default();
                let action = cmd["action"].as_str().unwrap_or_default();
                let result = timeout(
                    Duration::from_secs(45),
                    run_component(&session, tool, action, &cmd),
                )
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
            _=file_loop=>Ok(()),
            _=monitor(&session,settings,emit.clone())=>Ok(()),
        }
    }
}

type Session = client::Handle<Server>;
// Each component command gets its own non-interactive SSH channel. Never
// inject a management action into the terminal's current foreground program.
async fn run_component(
    session: &Session,
    tool: &str,
    action: &str,
    cmd: &Value,
) -> Result<Vec<Value>> {
    let script = components::script(
        tool,
        action,
        cmd["target"].as_str().unwrap_or_default(),
        cmd["name"].as_str().unwrap_or_default(),
    )?;
    let mut channel = session.channel_open_session().await?;
    channel.exec(true, script).await?;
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
        Some(0) => components::parse(tool, &buf),
        Some(127) => bail!("找不到 {tool}，请确认已安装且当前账号的非交互式 Shell 能访问它"),
        Some(126) => bail!("找不到 Node.js，请检查 PM2 所用账号的 PATH"),
        Some(70) => bail!("当前账号下的 PM2 守护进程未运行或不可访问"),
        Some(71) => bail!("目标已变更或不存在，请刷新后再操作"),
        Some(72) => bail!("读取列表失败，请检查服务状态与当前账号权限"),
        Some(73) => bail!("操作失败，请检查当前账号权限并刷新列表"),
        Some(74) => bail!("操作已完成，但刷新列表失败，请手动刷新"),
        _ => bail!("未能确认执行结果，请刷新核实服务器状态"),
    }
}
async fn open_sftp(session: &Session) -> Result<SftpSession> {
    let channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    Ok(SftpSession::new(channel.into_stream()).await?)
}

async fn snapshot(session: &Session, detailed: bool) -> Result<(Vec<u8>, u128)> {
    let start = Instant::now();
    let mut channel = session.channel_open_session().await?;
    let latency = start.elapsed().as_millis();
    channel.exec(true, metrics::script(detailed)).await?;
    let mut buf = Vec::with_capacity(8192);
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                ensure!(
                    buf.len() + data.len() <= 8 * 1024 * 1024,
                    "监控数据超过 8 MiB"
                );
                buf.extend_from_slice(&data)
            }
            ChannelMsg::Close | ChannelMsg::Eof => break,
            ChannelMsg::Failure => bail!("服务器拒绝监控命令"),
            _ => {}
        }
    }
    Ok((buf, latency))
}

async fn monitor(session: &Session, mut settings: watch::Receiver<MonitorOptions>, emit: Emit) {
    let mut sampler = metrics::Sampler::default();
    loop {
        let started = Instant::now();
        let options = *settings.borrow_and_update();
        let response = timeout(Duration::from_secs(12), snapshot(session, options.detailed)).await;
        // A previous request might complete after the user closed the details view.
        // Drop that frame and sample again with the latest settings immediately.
        if settings.borrow().detailed != options.detailed {
            continue;
        }
        let result = match response {
            Ok(Ok((raw, ms))) => sampler
                .sample(&String::from_utf8_lossy(&raw))
                .map(|mut data| {
                    data["latency"] = json!(ms);
                    data
                }),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("采集超时".to_string()),
        };
        let delay = match result {
            Ok(data) => {
                emit(json!({"type":"metrics","data":data}));
                options.interval
            }
            Err(text) => {
                emit(json!({"type":"metricsError","text":text}));
                10
            }
        };
        tokio::select! {
            _=time::sleep(Duration::from_secs(delay).saturating_sub(started.elapsed()).max(Duration::from_millis(200)))=>{},
            r=settings.changed()=>if r.is_err(){break},
        }
    }
}

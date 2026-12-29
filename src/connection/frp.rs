//! Native FRP component. Only the desktop picker can select a local executable.
//! FRP mappings own a private frpc/frps pair. The multiplexed control link
//! uses standard SSH forwarding on loopback, including when the PC is behind NAT.
use super::{Emit, Session, Storage, client, tr};
use crate::store::FrpPaths;
use anyhow::{Context, Result, bail, ensure};
use russh::{Channel, ChannelMsg};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, timeout},
};

const LOOP: &str = "127.0.0.1";
const START: Duration = Duration::from_secs(15);
// Only read paths from stdin. Test permissions without executing either file.
const VERIFY: &str = r#"# REEFSSH_FRP_VERIFY_V1
for tool in frpc frps; do
  IFS= read -r file || exit 1
  if [ -z "$file" ] || { [ -f "$file" ] && [ -x "$file" ]; }; then
    printf 'REEF_OK_%s\n' "$tool"
  fi
done
"#;
const DETECT: &str = r#"# REEFSSH_FRP_FIND_V1
for tool in frpc frps; do
  for file in "$(command -v "$tool" 2>/dev/null)" "/usr/local/bin/$tool" "/usr/bin/$tool" \
    "/opt/frp/$tool" "/usr/local/frp/$tool" "/usr/local/frps/$tool" "/usr/local/frpc/$tool" \
    "$HOME/frp/$tool" "$HOME/.local/bin/$tool" "$HOME/bin/$tool" /opt/frp_*/"$tool" "$HOME"/frp_*/"$tool"; do
    case "$file" in /*) ;; *) continue ;; esac
    if [ -f "$file" ] && [ -x "$file" ]; then
      printf 'REEF_%s=%s\n' "$tool" "$file"
      break
    fi
  done
done
printf 'REEF_FRP_DONE\n'
"#;
type Link = Channel<client::Msg>;
type ForwardRequest<T> = std::pin::Pin<Box<dyn Future<Output = Result<T, russh::Error>> + Send>>;

mod direct;

enum Listener {
    Control(oneshot::Sender<Link>),
    Direct(mpsc::Sender<Link>),
}

#[derive(Clone, Default)]
pub(super) struct Forwards(Arc<Mutex<HashMap<u32, Listener>>>);

impl Forwards {
    pub(super) async fn accept(
        &self,
        ch: Link,
        address: &str,
        port: u32,
        origin: &str,
        reply: client::ChannelOpenHandle,
    ) {
        if address != LOOP
            || !origin
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return;
        }
        let accepted = {
            let mut listeners = self.0.lock().unwrap();
            match listeners.get(&port) {
                Some(Listener::Direct(tx)) => tx.try_send(ch).is_ok(),
                _ => match listeners.remove(&port) {
                    Some(Listener::Control(tx)) => tx.send(ch).is_ok(),
                    _ => false,
                },
            }
        };
        // Dropping the reply rejects a late connection. Never await a channel
        // write from inside the SSH handler that drains that same queue.
        if accepted {
            reply.accept().await;
        }
    }
}

fn local_tool(path: &Path, role: &str) -> Result<()> {
    let exe = format!("{role}{}", std::env::consts::EXE_SUFFIX);
    ensure!(
        matches!(role, "frpc" | "frps")
            && path.is_absolute()
            && path.is_file()
            && path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case(&exe)),
        "{} {exe}",
        tr("请选择本机的", "Select the local executable")
    );
    Ok(())
}

pub(crate) fn choose(store: &Storage, emit: &Emit, role: &str) -> Result<()> {
    ensure!(matches!(role, "frpc" | "frps"), "Invalid FRP tool");
    let Some(path) = rfd::FileDialog::new()
        .set_title(format!(
            "{} {role}",
            tr("选择本机程序", "Choose local executable")
        ))
        .pick_file()
    else {
        return Ok(());
    };
    local_tool(&path, role)?;
    let mut db = store.lock().unwrap();
    db.change(|settings| {
        settings.frp_tools.insert(role.to_owned(), path);
    })?;
    emit(json!({"type":"frpTools","frpTools":db.data.frp_tools}));
    Ok(())
}

async fn detect(session: &Session) -> Result<Value> {
    let bytes = timeout(Duration::from_secs(6), super::probe_output(session, DETECT))
        .await
        .ok()
        .flatten()
        .context(tr(
            "无法检测远端路径，请检查 SSH 命令权限",
            "Cannot detect tools. Check SSH exec access.",
        ))?;
    let text = String::from_utf8_lossy(&bytes);
    ensure!(
        text.lines().any(|l| l == "REEF_FRP_DONE"),
        "FRP detection failed"
    );
    let mut found = json!({});
    for role in ["frpc", "frps"] {
        let prefix = format!("REEF_{role}=");
        if let Some(path) = text.lines().find_map(|l| l.strip_prefix(&prefix))
            && valid_remote(path, role)
        {
            found[role] = path.into();
        }
    }
    Ok(found)
}

fn valid_remote(path: &str, role: &str) -> bool {
    crate::files::remote_path(path)
        && path.rsplit('/').next() == Some(role)
        && !path.chars().any(char::is_control)
}

async fn remote_tool(
    role: &str,
    saved: Option<String>,
    mut detected: watch::Receiver<Value>,
) -> Result<String> {
    let remote = match saved {
        Some(path) => path,
        None => {
            let found = detected.wait_for(|v| !v.is_null()).await?;
            found[role]
                .as_str()
                .with_context(|| format!("{} {role}", tr("服务器未找到", "Missing on server")))?
                .to_owned()
        }
    };
    ensure!(
        valid_remote(&remote, role),
        "Invalid server path for {role}"
    );
    Ok(remote)
}

async fn verify_paths(session: &Session, value: Value) -> Result<FrpPaths> {
    let mut paths: FrpPaths = serde_json::from_value(value)?;
    paths.frpc = paths.frpc.trim().to_owned();
    paths.frps = paths.frps.trim().to_owned();
    if paths == FrpPaths::default() {
        return Ok(paths);
    }
    for role in ["frpc", "frps"] {
        if let Some(path) = paths.get(role) {
            if let Some(name @ ("frpc" | "frps")) = path.rsplit('/').next()
                && name != role
            {
                bail!(crate::trf!(
                    "服务器 {role} 这一行填入了 {name}，请改选 {role} 文件",
                    "The server {role} field points to {name}. Select the {role} file."
                ));
            }
            ensure!(
                valid_remote(path, role),
                "{} {role} {} /opt/frp/{role}",
                tr("请填写服务器上", "Enter the absolute path to"),
                tr("的绝对路径，例如", "on the server, e.g.")
            );
        }
    }
    let input = format!("{}\n{}\n", paths.frpc, paths.frps);
    let response = timeout(
        Duration::from_secs(6),
        super::probe_with_input(session, VERIFY, input.as_bytes()),
    )
    .await
    .ok()
    .flatten()
    .context(tr(
        "无法验证路径，请检查 SSH 命令权限",
        "Cannot verify paths. Check SSH exec access.",
    ))?;
    let output = String::from_utf8_lossy(&response);
    for role in ["frpc", "frps"] {
        if paths.get(role).is_some() {
            let marker = format!("REEF_OK_{role}");
            ensure!(
                output.lines().any(|line| line == marker),
                "{role} {}",
                tr(
                    "文件不存在或当前账号无执行权限",
                    "is missing or not executable by this account"
                )
            );
        }
    }
    Ok(paths)
}

async fn verify_and_save(
    session: Arc<Session>,
    store: Storage,
    account: String,
    value: Value,
) -> Result<FrpPaths> {
    let was_saved = store
        .lock()
        .unwrap()
        .data
        .profiles
        .iter()
        .any(|p| p.id() == account);
    let paths = verify_paths(&session, value).await?;
    // A blocking job can outlive its SSH task while waiting for the store.
    let (cancelled, _alive) = oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let mut db = store.lock().unwrap();
        ensure!(
            !cancelled.is_closed()
                && (!was_saved || db.data.profiles.iter().any(|p| p.id() == account)),
            tr("连接已关闭或移除", "Connection closed or removed")
        );
        if db
            .data
            .frp_remote_tools
            .get(&account)
            .cloned()
            .unwrap_or_default()
            != paths
        {
            db.change(|settings| {
                if paths == FrpPaths::default() {
                    settings.frp_remote_tools.remove(&account);
                } else {
                    settings.frp_remote_tools.insert(account, paths.clone());
                }
            })?;
        }
        Ok(paths)
    })
    .await?
}

#[derive(Clone, Copy)]
struct Mapping {
    id: u64,
    local: u16,
    remote: u16,
    to_server: bool,
}

impl Mapping {
    fn parse(cmd: &Value) -> Result<Self> {
        let port = |k: &str| {
            cmd[k]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .filter(|v| *v != 0)
                .context(tr("端口范围为 1–65535", "Port must be 1–65535"))
        };
        Ok(Self {
            id: cmd["mapping"].as_u64().context("Missing mapping ID")?,
            local: port("local")?,
            remote: port("remote")?,
            to_server: cmd["toServer"].as_bool().context("Missing direction")?,
        })
    }
    fn roles(&self) -> (&'static str, &'static str) {
        if self.to_server {
            ("frpc", "frps")
        } else {
            ("frps", "frpc")
        }
    }
    async fn tools(
        self,
        store: Storage,
        account: String,
        detected: watch::Receiver<Value>,
    ) -> Result<(PathBuf, String)> {
        let (here, there) = self.roles();
        // A network-mounted executable can block on metadata. Keep this off
        // the PTY task and outside the shared settings lock.
        let (path, saved) =
            tokio::task::spawn_blocking(move || -> Result<_> {
                let db = store.lock().unwrap();
                let path =
                    db.data.frp_tools.get(here).cloned().with_context(|| {
                        format!("{} {here}", tr("请先指定本机", "Select local"))
                    })?;
                let saved = db
                    .data
                    .frp_remote_tools
                    .get(&account)
                    .and_then(|paths| paths.get(there))
                    .map(str::to_owned);
                drop(db);
                local_tool(&path, here)?;
                Ok((path, saved))
            })
            .await??;
        Ok((path, remote_tool(there, saved, detected).await?))
    }
    fn ports(&self) -> (u16, u16) {
        if self.to_server {
            (self.local, self.remote)
        } else {
            (self.remote, self.local)
        }
    }
    fn config(&self, server: bool, control: u16, secret: &str) -> String {
        let (source, published) = self.ports();
        let common = format!(
            "auth.method = \"token\"\nauth.token = \"{secret}\"\nlog.to = \"console\"\nlog.disablePrintColor = true\ntransport.tcpMux = true\n"
        );
        if server {
            let bind = if self.to_server { "0.0.0.0" } else { LOOP };
            format!(
                "{common}bindAddr = \"{LOOP}\"\nbindPort = {control}\nproxyBindAddr = \"{bind}\"\nallowPorts = [{{single = {published}}}]\n"
            )
        } else {
            format!(
                "{common}serverAddr = \"{LOOP}\"\nserverPort = {control}\nloginFailExit = true\n[[proxies]]\nname = \"reef-{}\"\ntype = \"tcp\"\nlocalIP = \"{LOOP}\"\nlocalPort = {source}\nremotePort = {published}\n",
                self.id
            )
        }
    }
}

struct ConfigFile(PathBuf);
impl Drop for ConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn local_process(path: &Path, config: &str) -> Result<(Child, ConfigFile)> {
    let name = getrandom::u64().map_err(|_| anyhow::anyhow!("FRP temporary file"))?;
    let temp = std::env::temp_dir().join(format!("reefssh-{name:016x}.toml"));
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(&temp)?;
    let conf = ConfigFile(temp);
    file.write_all(config.as_bytes())?;
    drop(file);
    let mut proc = Command::new(path);
    // Both control endpoints are loopback. frpc otherwise reads http_proxy
    // even for 127.0.0.1, bypassing the SSH listener.
    for key in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        proc.env_remove(key);
    }
    #[cfg(windows)]
    proc.creation_flags(0x0800_0000);
    let child = proc
        .arg("-c")
        .arg(&conf.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context(tr(
            "本机 frp 启动失败，请检查路径和权限",
            "Check local frp path and permissions",
        ))?;
    Ok((child, conf))
}

#[derive(Default)]
struct Pair {
    local: Option<(Child, ConfigFile)>,
    remote: Option<Link>,
    reverse: Option<u32>,
    registration: Option<ForwardRequest<u32>>,
    cancellation: Option<ForwardRequest<()>>,
}

impl Pair {
    async fn start(
        &mut self,
        session: &Session,
        path: &Path,
        remote: &str,
        config: &str,
        local: bool,
    ) -> Result<()> {
        if local {
            self.local = Some(local_process(path, config)?);
        } else {
            let script = include_str!("frp.sh").replace('\'', "'\\''");
            let ch = self.remote.insert(session.channel_open_session().await?);
            ch.exec(true, format!("# REEFSSH_FRP_RUN_V1\nsh -c '{script}'"))
                .await?;
            ch.data(format!("{remote}\n{config}REEF_END\n").as_bytes())
                .await?;
        }
        Ok(())
    }

    async fn registered_port(&mut self) -> Result<u32> {
        // A pause can arrive while the server is allocating the port. Keep
        // the request so cleanup can still learn and cancel the assigned port.
        let assigned = self.registration.as_mut().unwrap().await;
        self.registration = None;
        let port =
            assigned.context(tr("SSH 服务器拒绝远程转发", "SSH remote forwarding denied"))?;
        self.reverse = Some(port);
        Ok(port)
    }

    async fn cancel_forward(&mut self, session: &Arc<Session>, forwards: &Forwards) -> Result<()> {
        if self.registration.is_some() {
            let _ = self.registered_port().await;
        }
        if let Some(port) = self.reverse {
            forwards.0.lock().unwrap().remove(&port);
            // A pause during the server's acknowledgement must resume the
            // same cancellation, not send a second request for a released port.
            let cancel = self.cancellation.get_or_insert_with(|| {
                let session = session.clone();
                Box::pin(async move { session.cancel_tcpip_forward(LOOP, port).await })
            });
            let result = cancel.await;
            self.cancellation = None;
            result?;
            self.reverse = None;
        }
        Ok(())
    }

    async fn close(&mut self, session: &Arc<Session>, forwards: &Forwards) -> Result<()> {
        let local = self.local.take();
        let remote = self.remote.take();
        let stop_local = async move {
            if let Some((mut child, _cfg)) = local {
                let _ = child.start_kill();
                child.wait().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let stop_remote = async move {
            if let Some(mut ch) = remote {
                let _ = ch.eof().await;
                let mut ended = false;
                while let Some(msg) = ch.wait().await {
                    match msg {
                        ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. } => {
                            ended = true;
                            break;
                        }
                        ChannelMsg::Close => break,
                        _ => {}
                    }
                }
                let _ = ch.close().await;
                ensure!(ended, "Remote process exit unconfirmed");
            }
            Ok::<_, anyhow::Error>(())
        };
        let (here, there, forward) = tokio::join!(
            stop_local,
            stop_remote,
            self.cancel_forward(session, forwards)
        );
        here.and(there).and(forward)
    }
}

// Only match readiness and diagnostic categories. Never forward frp output
// (which may include paths, tokens or terminal control sequences) to the UI.
async fn logs(pair: &mut Pair, local: bool, ready: &str) -> Result<()> {
    let mut recent = String::new();
    let mut buf = [0; 4096];
    loop {
        let bytes = if local {
            let output = pair.local.as_mut().unwrap().0.stdout.as_mut().unwrap();
            let n = output.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            String::from_utf8_lossy(&buf[..n]).to_string()
        } else {
            match pair.remote.as_mut().unwrap().wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    String::from_utf8_lossy(&data).to_string()
                }
                Some(ChannelMsg::Success | ChannelMsg::WindowAdjusted { .. }) => continue,
                _ => break,
            }
        };
        recent.push_str(&bytes);
        if recent.contains(ready) {
            return Ok(());
        }
        if recent.contains("address already in use")
            || recent.contains("port already used")
            || recent.contains("port unavailable")
            || recent.contains("start error")
            || recent.contains("bind:")
        {
            bail!(tr(
                "端口占用或无监听权限，请换端口后重试",
                "Port busy or permission denied. Try another port."
            ));
        }
        if recent.len() > 8192 {
            recent.drain(..recent.ceil_char_boundary(recent.len() - 256));
        }
    }
    bail!(tr(
        "frp 已退出，请检查两端版本、路径和权限",
        "frp exited. Check versions, paths and permissions."
    ))
}

async fn copy(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    bytes: &AtomicU64,
) -> Result<()> {
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            bail!(tr("映射连接已关闭", "Mapping connection closed"));
        }
        to.write_all(&buf[..n]).await?;
        bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

async fn bridge(socket: TcpStream, link: Link, up: &AtomicU64, down: &AtomicU64) -> Result<()> {
    socket.set_nodelay(true)?;
    let (a, b) = socket.into_split();
    let (c, d) = tokio::io::split(link.into_stream());
    tokio::select! { result = copy(a,d,up) => result, result = copy(c,b,down) => result }
}

async fn client_connection<T, E: Into<anyhow::Error>>(
    pair: &mut Pair,
    local: bool,
    accept: impl Future<Output = Result<T, E>>,
) -> Result<T> {
    // An invalid config or incompatible frpc can exit before it ever opens
    // the control socket. Surface that immediately instead of waiting 15s.
    tokio::select! {
        result = accept => result.map_err(Into::into),
        result = logs(pair, local, "start proxy success") => {
            result?;
            // A working proxy before the SSH bridge exists is unexpected.
            bail!(tr("frpc 未通过 SSH 连接", "frpc bypassed the SSH connection"))
        }
    }
}

async fn connect(
    pair: &mut Pair,
    session: &Arc<Session>,
    forwards: &Forwards,
    map: Mapping,
    path: &Path,
    remote: &str,
) -> Result<(TcpStream, Link)> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| anyhow::anyhow!("Random token unavailable"))?;
    let key = key.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let control = if map.to_server {
        32768 + getrandom::u32().unwrap_or_default() as u16 % 28000
    } else {
        TcpListener::bind((LOOP, 0)).await?.local_addr()?.port()
    };
    ensure!(
        control != map.ports().1,
        "FRP control port conflict. Retry."
    );
    pair.start(
        session,
        path,
        remote,
        &map.config(true, control, &key),
        !map.to_server,
    )
    .await?;
    logs(pair, !map.to_server, "frps started successfully").await?;
    if map.to_server {
        let local = TcpListener::bind((LOOP, 0)).await?;
        pair.start(
            session,
            path,
            remote,
            &map.config(false, local.local_addr()?.port(), &key),
            true,
        )
        .await?;
        let (socket, peer) = client_connection(pair, true, local.accept()).await?;
        let link = session
            .channel_open_direct_tcpip(LOOP, control.into(), LOOP, peer.port().into())
            .await
            .context(tr("SSH 服务器拒绝本地转发", "SSH local forwarding denied"))?;
        Ok((socket, link))
    } else {
        let ssh = session.clone();
        pair.registration = Some(Box::pin(async move { ssh.tcpip_forward(LOOP, 0).await }));
        let assigned = pair.registered_port().await?;
        let port = u16::try_from(assigned)
            .ok()
            .filter(|p| *p != 0)
            .context("Invalid SSH forwarding port")?;
        let (tx, rx) = oneshot::channel();
        forwards
            .0
            .lock()
            .unwrap()
            .insert(assigned, Listener::Control(tx));
        pair.start(session, path, remote, &map.config(false, port, &key), false)
            .await?;
        let link = client_connection(pair, false, rx).await?;
        // frp multiplexes all proxy connections on this one transport.
        pair.cancel_forward(session, forwards).await?;
        Ok((TcpStream::connect((LOOP, control)).await?, link))
    }
}

async fn run(
    pair: &mut Pair,
    session: &Arc<Session>,
    forwards: &Forwards,
    map: Mapping,
    tools: (PathBuf, String),
    visible: watch::Receiver<bool>,
    emit: &Emit,
) -> Result<()> {
    let deadline = Instant::now() + START;
    let timeout_msg = tr(
        "启动超时，请检查 frp 版本与 SSH 转发权限",
        "Startup timed out. Check frp versions and SSH forwarding permissions.",
    );
    let (socket, link) = tokio::time::timeout_at(
        deadline,
        connect(pair, session, forwards, map, &tools.0, &tools.1),
    )
    .await
    .context(timeout_msg)??;
    let up = AtomicU64::new(0);
    let down = AtomicU64::new(0);
    let transfer = bridge(socket, link, &up, &down);
    tokio::pin!(transfer);
    tokio::select! {
        result = &mut transfer => return result,
        result = tokio::time::timeout_at(deadline,logs(pair,map.to_server,"start proxy success")) => result.context(timeout_msg)??,
    }
    let id = map.id;
    emit(json!({"type":"frp","state":"running","mapping":id}));
    let local = pair.local.as_mut().unwrap().0.stdout.as_mut().unwrap();
    let remote = pair.remote.as_mut().unwrap();
    let mut buffer = [0; 4096];
    let rates = traffic(id, visible, &up, &down, emit);
    tokio::pin!(rates);
    loop {
        tokio::select! {
            result = &mut transfer => return result,
            result = &mut rates => return result,
            n = local.read(&mut buffer) => if n? == 0 { bail!(tr("本地 frp 已退出","Local frp exited")); },
            event = remote.wait() => if matches!(event, None | Some(ChannelMsg::Eof | ChannelMsg::Close | ChannelMsg::Failure | ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. })) {
                bail!(tr("远端 frp 已退出","Remote frp exited"));
            },
        }
    }
}

async fn traffic(
    id: u64,
    mut visible: watch::Receiver<bool>,
    up: &AtomicU64,
    down: &AtomicU64,
    emit: &Emit,
) -> Result<()> {
    let mut last = Instant::now();
    let mut sample =
        tokio::time::interval_at(last + Duration::from_secs(1), Duration::from_secs(1));
    sample.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    up.store(0, Ordering::Relaxed);
    down.store(0, Ordering::Relaxed);
    let mut idle = true;
    let mut observing = *visible.borrow_and_update();
    loop {
        tokio::select! {
            changed = visible.changed() => {
                changed?;
                observing = *visible.borrow_and_update();
                if observing {
                    // Do not count traffic while hidden as a one-second burst.
                    last = Instant::now();
                    up.store(0, Ordering::Relaxed);
                    down.store(0, Ordering::Relaxed);
                    sample.reset();
                    idle = false;
                }
            }
            _ = sample.tick(), if observing => {
                let now = Instant::now();
                let secs = (now - last).as_secs_f64().max(0.001);
                last = now;
                let rate = |counter: &AtomicU64| counter.swap(0,Ordering::Relaxed) as f64 * 8.0 / (1000.0*secs);
                let (up, down) = (rate(up), rate(down));
                if !idle || up != 0.0 || down != 0.0 {
                    emit(json!({"type":"frp","state":"traffic","mapping":id,"up":up,"down":down}));
                }
                idle = up == 0.0 && down == 0.0;
            }
        }
    }
}

struct Job {
    map: Mapping,
    stop: Option<oneshot::Sender<()>>,
}

impl Job {
    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

// In the same direction listeners must be unique, but sources can be shared.
pub(crate) fn conflicting_ports(
    (to_server, local, remote): (bool, u16, u16),
    (other_direction, other_local, other_remote): (bool, u16, u16),
) -> bool {
    if to_server != other_direction {
        local == other_local || remote == other_remote
    } else if to_server {
        remote == other_remote
    } else {
        local == other_local
    }
}

fn check(map: Mapping, jobs: &HashMap<u64, Job>) -> Result<()> {
    ensure!(
        jobs.len() < 16,
        tr(
            "每个会话最多运行 16 个映射",
            "Up to 16 mappings per session"
        )
    );
    ensure!(
        !jobs.contains_key(&map.id),
        tr("请等待旧映射关闭", "Wait for the previous mapping to stop")
    );
    for job in jobs.values() {
        let other = job.map;
        ensure!(
            !conflicting_ports(
                (map.to_server, map.local, map.remote),
                (other.to_server, other.local, other.remote)
            ),
            if map.to_server == other.to_server {
                tr("监听端口已映射", "Listener already mapped")
            } else {
                tr(
                    "端口已被反向映射使用，可能造成循环",
                    "Port already used by a mapping in the opposite direction",
                )
            }
        );
    }
    Ok(())
}

pub(super) async fn serve(
    session: &Arc<Session>,
    mut rx: mpsc::Receiver<Value>,
    store: Storage,
    account: &str,
    forwards: Forwards,
    emit: &Emit,
) {
    let mut jobs = HashMap::<u64, Job>::new();
    // Hidden panels keep their mappings, without timers or extra SSH pings.
    let (visible, _) = watch::channel(true);
    let mut tasks = JoinSet::<(u64, Result<()>)>::new();
    // Null means one discovery is in flight. Only starts without a saved
    // override wait for it. Stop and reversal must remain responsive.
    let (paths, _) = watch::channel(json!({}));
    let mut detection = JoinSet::<Result<Value>>::new();
    let mut verification = JoinSet::<Result<FrpPaths>>::new();
    let mut ping = JoinSet::new();
    let mut interval = tokio::time::interval(Duration::from_secs(3));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let cmd = tokio::select! {
            Some(outcome) = detection.join_next() => {
                match outcome.context("FRP detection interrupted").and_then(|result| result) {
                    Ok(found) => {
                        paths.send_replace(found.clone());
                        emit(json!({"type":"frp","state":"detected","tools":found}));
                    }
                    Err(e) => {
                        paths.send_replace(json!({}));
                        emit(json!({"type":"frp","state":"error","error":e.to_string()}));
                    }
                }
                continue;
            }
            Some(outcome) = verification.join_next() => {
                let saved = outcome.context("FRP verification interrupted")
                    .and_then(|result| result);
                match saved {
                    Ok(paths) => emit(json!({"type":"frpPaths","key":account,"paths":paths})),
                    Err(e) => emit(json!({"type":"frp","state":"saveError","error":e.to_string()})),
                }
                continue;
            }
            Some(ended) = tasks.join_next() => {
                let Ok((id,result)) = ended else {return};
                jobs.remove(&id);
                let event = match result {
                    Ok(()) => json!({"type":"frp","mapping":id,"state":"stopped"}),
                    Err(e) => json!({"type":"frp","mapping":id,"state":"error","error":e.to_string()}),
                };
                emit(event);
                continue;
            }
            _ = interval.tick(), if *visible.borrow() && !jobs.is_empty() && ping.is_empty() => {
                let session = session.clone();
                ping.spawn(async move {
                    let start = Instant::now();
                    timeout(Duration::from_secs(3),session.send_ping()).await.ok()?.ok()?;
                    Some(start.elapsed().as_millis() as u64)
                });
                continue;
            }
            Some(latency) = ping.join_next() => {
                emit(json!({"type":"frp","state":"latency","ms":latency.ok().flatten()}));
                continue;
            }
            cmd = rx.recv() => if let Some(cmd)=cmd { cmd } else { return },
        };
        let id = cmd["mapping"].as_u64().unwrap_or_default();
        match cmd["action"].as_str() {
            Some("observe") => {
                visible.send_replace(cmd["visible"] == true);
            }
            Some("savePaths") => {
                if verification.is_empty() {
                    verification.spawn(verify_and_save(
                        session.clone(),
                        store.clone(),
                        account.to_owned(),
                        cmd["paths"].clone(),
                    ));
                } else {
                    emit(
                        json!({"type":"frp","state":"saveError","error":tr("正在验证路径", "Path verification in progress")}),
                    );
                }
            }
            Some("detect") if detection.is_empty() => {
                paths.send_replace(Value::Null);
                let session = session.clone();
                detection.spawn(async move { detect(&session).await });
            }
            Some("stopAll") => {
                visible.send_replace(true);
                for job in jobs.values_mut() {
                    job.stop();
                }
            }
            Some("stop") => {
                if let Some(job) = jobs.get_mut(&id) {
                    job.stop();
                } else {
                    emit(json!({"type":"frp","state":"stopped","mapping":id}));
                }
            }
            Some("start") => {
                let request = Mapping::parse(&cmd).and_then(|map| {
                    check(map, &jobs)?;
                    Ok(map)
                });
                let map = match request {
                    Ok(req) => req,
                    Err(e) => {
                        emit(
                            json!({"type":"frp","mapping":id,"state":"error","error":e.to_string()}),
                        );
                        continue;
                    }
                };
                let (tx, stop) = oneshot::channel();
                jobs.insert(
                    id,
                    Job {
                        map,
                        stop: Some(tx),
                    },
                );
                let (session, forwards, emit) = (session.clone(), forwards.clone(), emit.clone());
                let tools = map.tools(store.clone(), account.to_owned(), paths.subscribe());
                let observing = visible.subscribe();
                let direct = cmd["direct"] == true;
                tasks.spawn(async move {
                    let mut pair = Pair::default();
                    let result = tokio::select! {
                        biased;
                        _ = stop => Ok(()),
                        result = async {
                            if direct {
                                direct::run(&mut pair, &session, &forwards, map, observing, &emit).await
                            } else {
                                run(&mut pair, &session, &forwards, map, tools.await?, observing, &emit).await
                            }
                        } => result,
                    };
                    let closed = timeout(Duration::from_secs(5),pair.close(&session,&forwards)).await;
                    if let Some(port) = pair.reverse {forwards.0.lock().unwrap().remove(&port);}
                    let result = if result.is_ok() && !matches!(closed,Ok(Ok(()))) {
                        Err(anyhow::anyhow!(tr("无法确认旧映射已停止，请检查后重试","Stop unconfirmed. Check the old mapping before restarting.")))
                    } else {result};
                    (id,result)
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frp_starts_share_discovery_but_manual_paths_do_not_wait() {
        let (detected, first) = watch::channel(Value::Null);
        let automatic = remote_tool("frps", None, first);
        tokio::pin!(automatic);
        tokio::select! {
            biased;
            _ = &mut automatic => panic!("discovery is still pending"),
            _ = std::future::ready(()) => {}
        }
        let saved = Some("/manual tools/frpc".to_owned());
        tokio::select! {
            biased;
            result = remote_tool("frpc", saved, detected.subscribe()) => {
                assert_eq!(result.unwrap(), "/manual tools/frpc");
            }
            _ = std::future::ready(()) => panic!("saved paths are independent of discovery"),
        }
        detected.send_replace(json!({"frps":"/opt/frp/frps"}));
        assert_eq!(automatic.await.unwrap(), "/opt/frp/frps");
        assert_eq!(
            remote_tool("frps", None, detected.subscribe())
                .await
                .unwrap(),
            "/opt/frp/frps"
        );
        detected.send_replace(json!({}));
        assert!(
            remote_tool("frps", None, detected.subscribe())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn frp_pause_preserves_pending_port_assignment_for_cleanup() {
        let (tx, rx) = oneshot::channel();
        let mut pair = Pair {
            registration: Some(Box::pin(async move { Ok(rx.await.unwrap()) })),
            ..Pair::default()
        };
        tokio::select! {
            biased;
            _ = pair.registered_port() => panic!("server has not acknowledged yet"),
            _ = std::future::ready(()) => {}
        }
        tx.send(38100).unwrap();
        assert_eq!(pair.registered_port().await.unwrap(), 38100);
        assert_eq!(pair.reverse, Some(38100));
        assert!(pair.registration.is_none());
    }

    #[test]
    fn frp_reversing_a_shared_source_cannot_take_another_mappings_port() {
        let a = (true, 9000, 9001);
        let b = (true, 9000, 9002);
        assert!(!conflicting_ports(a, b));
        assert!(conflicting_ports((false, 9000, 9001), b));
        assert!(conflicting_ports((false, 9000, 9001), (false, 9000, 9002)));
        assert!(!conflicting_ports((false, 9000, 9001), (false, 9002, 9001)));
    }

    #[test]
    fn frp_control_is_private_and_only_server_publications_listen_externally() {
        for to_server in [true, false] {
            let map = Mapping {
                id: 4,
                local: 336,
                remote: 99,
                to_server,
            };
            let server = map.config(true, 32231, "example");
            let client = map.config(false, 32232, "example");
            assert!(server.contains("bindAddr = \"127.0.0.1\"\n"));
            assert_eq!(server.contains("proxyBindAddr = \"0.0.0.0\""), to_server);
            assert_eq!(server.contains("proxyBindAddr = \"127.0.0.1\""), !to_server);
            let (source, listen) = if to_server { (336, 99) } else { (99, 336) };
            assert!(server.contains(&format!("allowPorts = [{{single = {listen}}}]")));
            assert!(client.contains(&format!("localPort = {source}\nremotePort = {listen}")));
            assert!(client.contains("serverAddr = \"127.0.0.1\""));
            assert!(client.contains("transport.tcpMux = true"));
        }
    }

    #[test]
    fn frp_rejects_invalid_ports_duplicate_listeners_and_bidirectional_loops() {
        for port in [json!(0), json!(65536), json!("80\n"), json!(-1)] {
            assert!(
                Mapping::parse(&json!({"mapping":1,"local":port,"remote":22,"toServer":true}))
                    .is_err()
            );
        }
        let first = Mapping {
            id: 1,
            local: 336,
            remote: 99,
            to_server: true,
        };
        let jobs = HashMap::from([(
            1,
            Job {
                map: first,
                stop: None,
            },
        )]);
        let other = Mapping { id: 2, ..first };
        assert!(check(other, &jobs).is_err());
        assert!(
            check(
                Mapping {
                    to_server: false,
                    ..other
                },
                &jobs
            )
            .is_err()
        );
        assert!(
            check(
                Mapping {
                    remote: 100,
                    ..other
                },
                &jobs
            )
            .is_ok()
        );
        assert!(
            check(
                Mapping {
                    remote: 100,
                    local: 333,
                    to_server: false,
                    ..other
                },
                &jobs
            )
            .is_ok()
        );
    }
}

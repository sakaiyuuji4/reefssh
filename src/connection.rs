use crate::i18n::tr;
use crate::{
    components,
    credentials::{Credential, PasswordGrant},
    files, metrics,
    store::{AuthMethod, Profile, Store},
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
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, timeout},
};
use zeroize::Zeroizing;

mod agent;
pub(crate) mod frp;
mod interactive;
mod plugin_terminal;
mod stop_process;
mod stream;

pub type Emit = Arc<dyn Fn(Value) + Send + Sync>;
pub type Storage = Arc<Mutex<Store>>;
type LoginSecret = (Zeroizing<String>, Option<PasswordGrant>);
type SecretPrompt = Arc<Mutex<Option<oneshot::Sender<LoginSecret>>>>;
const WAIT: Duration = Duration::from_secs(18);
const LIGHT_INTERVAL: Duration = Duration::from_secs(30);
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
    fn changed(self, other: &Self) -> bool {
        self.view != other.view
            || self.detailed != other.detailed
            || self.low_load != other.low_load
    }
}
pub struct Connection {
    frp: mpsc::Sender<Value>,
    input: mpsc::Sender<Value>,
    file: mpsc::Sender<Value>,
    external: mpsc::Sender<Value>,
    transfers: mpsc::Sender<Value>,
    tools: mpsc::Sender<Value>,
    stops: mpsc::Sender<Value>,
    streams: mpsc::Sender<Value>,
    plugin_terminal: plugin_terminal::Controller,
    foreground: mpsc::Sender<u64>,
    trust: Option<oneshot::Sender<bool>>,
    prompt: Option<SecretPrompt>,
    password_target: Option<(Storage, String)>,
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
    peer_disconnect: Arc<AtomicBool>,
    forwards: frp::Forwards,
    verified: Arc<std::sync::OnceLock<String>>,
    endpoint: String,
    trust: Option<oneshot::Receiver<bool>>,
    store: Storage,
    emit: Emit,
}

impl client::Handler for Server {
    type Error = anyhow::Error;
    async fn disconnected(&mut self, reason: client::DisconnectReason<Self::Error>) -> Result<()> {
        match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => {
                // SSH_MSG_DISCONNECT is a deliberate rejection, not a broken TCP stream.
                self.peer_disconnect.store(true, Ordering::Release);
                Ok(())
            }
            client::DisconnectReason::Error(e) => Err(e),
        }
    }
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        address: &str,
        port: u32,
        origin: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<()> {
        self.forwards
            .accept(channel, address, port, origin, reply)
            .await;
        Ok(())
    }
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
            tr(
                "服务器密钥已在其他会话中更新，请重试",
                "Another session updated the host key. Try again."
            )
        );
        let before = store.data.encrypted_passwords.len();
        store.change(|data| {
            data.forget_endpoint(&self.endpoint);
            data.hosts
                .insert(self.endpoint.clone(), fingerprint.clone());
        })?;
        if old.is_some() {
            let accounts: Vec<_> = store
                .data
                .profiles
                .iter()
                .filter(|p| p.endpoint() == self.endpoint)
                .map(Profile::id)
                .collect();
            for account in accounts {
                store.invalidate_password(&account);
            }
        }
        if before != store.data.encrypted_passwords.len() {
            (self.emit)(store.data.password_event());
        }
        let _ = self.verified.set(fingerprint);
        Ok(true)
    }
}

struct Worker {
    frp: mpsc::Receiver<Value>,
    emit: Emit,
    prompt: Option<SecretPrompt>,
    input: mpsc::Receiver<Value>,
    file: mpsc::Receiver<Value>,
    external: mpsc::Receiver<Value>,
    transfers: mpsc::Receiver<Value>,
    tools: mpsc::Receiver<Value>,
    stops: mpsc::Receiver<Value>,
    streams: mpsc::Receiver<Value>,
    plugin_terminal: mpsc::Receiver<plugin_terminal::Request>,
    foreground: mpsc::Receiver<u64>,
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
        let (frp, frp_rx) = mpsc::channel(32);
        // A single live preview can have one unacknowledged frame and one
        // stop in flight. Reserve both slots even under heavy file activity.
        let (ftx, frx) = mpsc::channel(16 + 2);
        let (external, edit_rx) = mpsc::channel(4);
        let (transfers, transfer_rx) = mpsc::channel(32);
        let (tools, requests) = mpsc::channel(2);
        let (stops, stop_rx) = mpsc::channel(1);
        let (streams, stream_rx) = mpsc::channel(16);
        let (plugin_terminal, terminal_rx) = plugin_terminal::channel();
        let (foreground, checks) = mpsc::channel(1);
        let (trust, check) = oneshot::channel();
        let prompt = (cmd["quick"] == true || p.auth_method == AuthMethod::Interactive)
            .then(SecretPrompt::default);
        let password = if prompt.is_some() || p.auth_method == AuthMethod::Agent {
            Zeroizing::new(String::new())
        } else {
            password
        };
        let (frame_ack, frames) = watch::channel(0);
        let (settings, changes) = watch::channel(MonitorOptions {
            interval: cmd["interval"].as_u64().unwrap_or(2).clamp(1, 30),
            detailed: false,
            view: MonitorView::from_cmd(cmd).unwrap_or(MonitorView::Legacy),
            low_load: store.lock().unwrap().data.options["lowLoad"] == true,
        });
        let credit = Arc::new(Semaphore::new(WINDOW));
        let password_target =
            (prompt.is_some() && p.uses_password()).then(|| (store.clone(), p.id()));
        let grant = (prompt.is_none() && cmd["rememberPassword"] == true && p.uses_password())
            .then(|| PasswordGrant::capture(&store, &p.id()));
        let server = Server {
            peer_disconnect: Default::default(),
            forwards: Default::default(),
            verified: Default::default(),
            endpoint: p.endpoint(),
            trust: Some(check),
            store,
            emit: emit.clone(),
        };
        let worker = Worker {
            frp: frp_rx,
            emit: emit.clone(),
            prompt: prompt.clone(),
            input: rx,
            file: frx,
            external: edit_rx,
            transfers: transfer_rx,
            tools: requests,
            stops: stop_rx,
            streams: stream_rx,
            plugin_terminal: terminal_rx,
            foreground: checks,
            credit: credit.clone(),
            frame_ack: frames,
            settings: changes,
            server,
        };
        let size = dimensions(cmd);
        let task = rt.spawn(async move {
            let mut network_lost = false;
            let msg = match worker
                .start(p, (password, grant), size, &mut network_lost)
                .await
            {
                Ok(()) => tr("会话已结束", "Session ended").to_owned(),
                Err(e) => format!("{e:#}"),
            };
            emit(json!({"type":"closed","text":msg,"networkLost":network_lost}));
        });
        Self {
            frp,
            input: tx,
            file: ftx,
            external,
            transfers,
            tools,
            stops,
            streams,
            plugin_terminal,
            foreground,
            trust: Some(trust),
            prompt,
            password_target,
            task,
            credit,
            frame_ack,
            settings,
        }
    }
    pub fn low_load(&mut self, enabled: bool) {
        if enabled {
            self.plugin_terminal.close();
        }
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
    pub fn dispatch(&mut self, mut cmd: Value) -> Result<()> {
        match cmd["op"].as_str().unwrap_or_default() {
            "frp" => {
                // Removing the panel must still be able to stop every mapping.
                let stop_all = cmd["action"] == "stopAll";
                if (!stop_all && self.frp.capacity() <= 1) || self.frp.try_send(cmd).is_err() {
                    bail!(tr("FRP 请求队列已满或已断开", "FRP disconnected or busy"));
                }
            }
            "checkForeground" => {
                let probe = cmd["probe"].as_u64().unwrap_or_default();
                if let Err(mpsc::error::TrySendError::Closed(_)) = self.foreground.try_send(probe) {
                    bail!(tr("终端已关闭", "Terminal closed"));
                }
            }
            "provideSecret" => {
                let Value::String(value) = cmd["password"].take() else {
                    bail!(tr("登录凭据格式错误", "Invalid login credentials"));
                };
                let value = Zeroizing::new(value);
                let tx = self
                    .prompt
                    .as_ref()
                    .and_then(|prompt| prompt.lock().unwrap().take())
                    .context(tr(
                        "当前会话没有待确认的登录请求",
                        "No pending login request for this session",
                    ))?;
                let grant = self
                    .password_target
                    .as_ref()
                    .filter(|_| cmd["rememberPassword"] == true)
                    .map(|(store, account)| PasswordGrant::capture(store, account));
                tx.send((value, grant))
                    .map_err(|_| anyhow::anyhow!(tr("登录请求已过期", "Login request expired")))?;
            }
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
            "input" | "resize" => self.input.try_send(cmd).map_err(|_| {
                anyhow::anyhow!(tr(
                    "终端未连接或输入过快",
                    "Terminal disconnected or input queue full"
                ))
            })?,
            "stopProcess" => self.stops.try_send(cmd).map_err(|_| {
                anyhow::anyhow!(tr(
                    "无法提交停止请求，请刷新进程列表",
                    "Could not submit the request. Refresh the process list."
                ))
            })?,
            "component" | "componentStream" | "componentTerminal"
                if self.settings.borrow().low_load =>
            {
                bail!(tr(
                    "低负载模式下组件已暂停",
                    "Plugins are paused in low-load mode"
                ))
            }
            "componentTerminal" | "terminalInput" | "terminalResize" | "terminalClose"
            | "terminalAck" => self.plugin_terminal.dispatch(cmd)?,
            "componentStream" | "stopStream" | "streamAck" => self
                .streams
                .try_send(cmd)
                .map_err(|_| anyhow::anyhow!(tr("日志通道不可用", "Log channel unavailable")))?,
            "component" => self.tools.try_send(cmd).map_err(|_| {
                anyhow::anyhow!(tr(
                    "组件连接已断开或队列已满",
                    "Plugin disconnected or request queue full"
                ))
            })?,
            "download" | "upload" | "transferControl" => {
                self.transfers.try_send(cmd).map_err(|_| {
                    anyhow::anyhow!(tr(
                        "传输管理器未连接或队列已满",
                        "Transfer manager disconnected or queue full"
                    ))
                })?
            }
            "list" | "tree" | "open" | "mkdir" | "move" | "rename" | "createFile"
            | "permissions" | "chmod" | "preview" | "externalEdit" | "fileTail"
                if self.settings.borrow().low_load
                    && (cmd["op"] != "fileTail" || cmd["action"] == "start") =>
            {
                bail!(tr(
                    "请先退出低负载模式再浏览文件",
                    "Turn off low-load mode to browse files"
                ))
            }
            "checkDirectory" if self.settings.borrow().low_load => {}
            "checkDirectory" | "list" | "tree" | "open" | "save" | "mkdir" | "move" | "rename"
            | "createFile" | "permissions" | "chmod" | "preview" | "saveSegment"
            | "cancelSegment" | "fileTail" | "directoryUsage" | "cancelUsage" => {
                let control = cmd["op"] == "fileTail"
                    && matches!(cmd["action"].as_str(), Some("ack" | "stop"));
                let unavailable = || {
                    anyhow::anyhow!(tr(
                        "SFTP 不可用或队列已满",
                        "SFTP unavailable or request queue full"
                    ))
                };
                if !control && self.file.capacity() <= 2 {
                    return Err(unavailable());
                }
                self.file.try_send(cmd).map_err(|_| unavailable())?;
            }
            "externalEdit" | "externalStop" => self.external.try_send(cmd).map_err(|_| {
                anyhow::anyhow!(tr(
                    "本地编辑同步不可用或队列已满",
                    "Editor sync unavailable or queue full"
                ))
            })?,
            _ => bail!(tr("未知操作", "Unknown action")),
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

fn terminal_output(data: impl AsRef<[u8]>) -> Value {
    let data = data.as_ref();
    // SSH can split a UTF-8 character across packets. Preserve those bytes
    // for the terminal's streaming parser, just like other binary output.
    match std::str::from_utf8(data) {
        Ok(text) => json!({"type":"output","text":text,"ack":true}),
        Err(_) => json!({"type":"output","base64":STANDARD.encode(data),"ack":true}),
    }
}

#[test]
fn terminal_output_preserves_split_utf8_and_binary_bytes() {
    let text = "\x1b[32m已连接\r\n";
    assert_eq!(
        terminal_output(text),
        json!({"type":"output","text":text,"ack":true})
    );
    for bytes in [b"\xe4\xb8", b"\xad!", b"\xff\0"] {
        let event = terminal_output(bytes);
        assert_eq!(event["ack"], true);
        assert_eq!(
            STANDARD.decode(event["base64"].as_str().unwrap()).unwrap(),
            *bytes
        );
    }
}

// A reply is accepted once, only after host-key verification. Session close
// aborts the worker and drops the receiver without queuing a PTY command.
async fn ask_secret(prompt: &SecretPrompt, emit: &Emit, reason: &str) -> Result<LoginSecret> {
    let (tx, rx) = oneshot::channel();
    *prompt.lock().unwrap() = Some(tx);
    emit(json!({"type":"needSecret", "reason":reason}));
    let result = timeout(Duration::from_secs(120), rx).await;
    prompt.lock().unwrap().take();
    result
        .context(tr(
            "等待输入登录凭据超时",
            "Timed out waiting for login credentials",
        ))?
        .context(tr("登录已取消", "Login canceled"))
}

impl Worker {
    async fn start(
        self,
        p: Profile,
        (secret, grant): LoginSecret,
        (cols, rows): (u32, u32),
        network_lost: &mut bool,
    ) -> Result<()> {
        let Self {
            frp,
            emit,
            prompt,
            mut input,
            file,
            external,
            transfers,
            mut tools,
            mut stops,
            streams,
            plugin_terminal,
            mut foreground,
            credit,
            frame_ack,
            server,
            settings,
        } = self;
        let account = p.id();
        let peer_disconnect = server.peer_disconnect.clone();
        let forwards = server.forwards.clone();
        let frp_store = server.store.clone();
        let storage = server.store.clone();
        let verified = server.verified.clone();
        let transfers_root = server.store.lock().unwrap().transfer_dir();
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(20));
        config.keepalive_max = 3;
        config.nodelay = true;
        // TCP connection failures can extend a retry, never a first login.
        *network_lost = true;
        let socket = timeout(
            WAIT,
            tokio::net::TcpStream::connect((p.host.as_str(), p.port)),
        )
        .await
        .context(tr("连接超时", "Connection timed out"))?
        .context(tr(
            "无法连接到此主机，请检查地址和端口",
            "Could not connect. Check the host and port.",
        ))?;
        *network_lost = false;
        socket.set_nodelay(true)?;
        let peer = socket.peer_addr()?.ip();
        let mut session = timeout(
            Duration::from_secs(125),
            client::connect_stream(Arc::new(config), socket, server),
        )
        .await
        .context(tr(
            "等待 SSH 握手或确认指纹超时",
            "Timed out waiting for the SSH handshake or host key verification",
        ))?
        .context(tr("SSH 握手未完成", "SSH handshake failed"))?;
        let fingerprint = verified
            .get()
            .context(tr("未确认主机指纹", "Host key fingerprint not verified"))?;
        match p.auth_method {
            AuthMethod::Agent => agent::authenticate(&mut session, &p.user).await?,
            AuthMethod::Interactive => {
                let prompt = prompt
                    .as_ref()
                    .context(tr("登录已取消", "Login canceled"))?;
                interactive::authenticate(&mut session, &p.user, prompt, &emit).await?;
            }
            AuthMethod::Password => {
                // No password is decrypted before check_server_key has verified this host.
                let mut from_store = false;
                let saved = prompt
                    .as_ref()
                    .and_then(|_| Credential::snapshot(&storage, &p, fingerprint));
                let (mut password, mut grant) = match &prompt {
                    Some(prompt) => {
                        let loaded = match &saved {
                            Some(record) => record.load(&storage).await,
                            None => Ok(None),
                        };
                        match loaded {
                            Ok(Some(password)) => {
                                from_store = true;
                                (password, None)
                            }
                            Ok(None) => ask_secret(prompt, &emit, "").await?,
                            Err(_) => {
                                ask_secret(
                                    prompt,
                                    &emit,
                                    tr(
                                        "无法读取已保存的密码，请重新输入",
                                        "Could not read the saved password. Enter it again.",
                                    ),
                                )
                                .await?
                            }
                        }
                    }
                    None => (secret, grant),
                };
                loop {
                    let auth = timeout(
                        WAIT,
                        session.authenticate_password(&p.user, password.as_str()),
                    )
                    .await
                    .context(tr("登录超时", "Login timed out"))??;
                    if auth.success() {
                        if let Some(grant) = grant {
                            let save_to = Credential::snapshot(&storage, &p, fingerprint)
                                .filter(|record| grant.allows(record));
                            let notice = match save_to {
                                Some(record) => record.save(&storage, &emit, password).await.err()
                                    .map(|_| tr("已登录，但未能加密保存密码", "Connected, but the password could not be stored securely")),
                                None => Some(tr("连接或凭据已变更，未保存密码", "The connection or credentials changed. Password not saved.")),
                            };
                            if let Some(text) = notice {
                                emit(json!({"type":"notice","text":text}));
                            }
                        }
                        break;
                    }
                    if let client::AuthResult::Failure {
                        partial_success,
                        remaining_methods,
                    } = auth
                    {
                        ensure!(
                            !partial_success,
                            tr(
                                "密码已通过，服务器还要求其他认证方式",
                                "Password accepted. The server requires another authentication method."
                            )
                        );
                        // russh also returns an empty method list on transport loss.
                        // A retry is impossible and the password may still be valid.
                        ensure!(
                            !remaining_methods.is_empty(),
                            tr(
                                "登录连接已中断或服务器未提供后续认证方式，请重新连接",
                                "Disconnected or no authentication methods remain. Reconnect to try again."
                            )
                        );
                    }
                    if !from_store {
                        bail!(tr(
                            "密码登录失败，请检查账号、密码和服务器认证设置",
                            "Password authentication failed. Check your username, password and server settings."
                        ));
                    }
                    // Do not keep retrying a rejected credential. Network errors above
                    // leave the saved record untouched.
                    drop(password);
                    from_store = false;
                    if let Some(record) = &saved {
                        record.rejected(&storage, &emit)?;
                    }
                    (password, grant) = ask_secret(
                        prompt
                            .as_ref()
                            .context(tr("请重新连接", "Please reconnect"))?,
                        &emit,
                        tr(
                            "已保存的密码未通过验证，请重新输入",
                            "The server rejected the saved password. Enter it again.",
                        ),
                    )
                    .await?;
                }
            }
            AuthMethod::PrivateKey => {
                let path = p.key_path.clone();
                let quick = prompt.is_some();
                let first = tokio::task::spawn_blocking(move || {
                    let result =
                        load_secret_key(&path, (!secret.is_empty()).then_some(secret.as_str()));
                    // russh 0.67 may return a DER error for an encrypted PKCS#8
                    // without a passphrase. Only its explicit PEM header qualifies.
                    if quick
                        && result.is_err()
                        && std::fs::read_to_string(&path)
                            .map(Zeroizing::new)
                            .is_ok_and(|pem| {
                                pem.lines().next() == Some("-----BEGIN ENCRYPTED PRIVATE KEY-----")
                                    && pem
                                        .trim_end()
                                        .ends_with("-----END ENCRYPTED PRIVATE KEY-----")
                            })
                    {
                        return Err(russh::keys::Error::KeyIsEncrypted);
                    }
                    result
                })
                .await?;
                let key = if let (Some(prompt), Err(russh::keys::Error::KeyIsEncrypted)) =
                    (&prompt, &first)
                {
                    let (phrase, _) = ask_secret(prompt, &emit, "").await?;
                    tokio::task::spawn_blocking(move || {
                        load_secret_key(p.key_path, Some(phrase.as_str()))
                    })
                    .await?
                } else {
                    first
                }
                .context(tr(
                    "读取私钥失败，请检查文件与口令",
                    "Could not read the private key. Check the file and passphrase.",
                ))?;
                let hash = timeout(WAIT, session.best_supported_rsa_hash())
                    .await??
                    .flatten();
                let auth = timeout(
                    WAIT,
                    session.authenticate_publickey(
                        &p.user,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                    ),
                )
                .await
                .context(tr("私钥登录超时", "Private key authentication timed out"))??;
                ensure!(
                    auth.success(),
                    tr(
                        "私钥登录失败，请检查账号、私钥和服务器认证设置",
                        "Private key authentication failed. Check your username, key and server settings."
                    )
                );
            }
        }
        let session = Arc::new(session);
        let task_dir = transfer::directory(&transfers_root, &account, fingerprint);
        let mut shell = timeout(WAIT, session.channel_open_session())
            .await
            .context(tr("终端通道超时", "Timed out opening the terminal channel"))??;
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
                        bail!(tr(
                            "服务器拒绝启动交互式终端",
                            "The server refused to start an interactive terminal"
                        ))
                    }
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        ensure!(
                            startup.len() + data.len() <= STARTUP_BYTES,
                            tr(
                                "终端启动输出过大",
                                "Terminal startup output exceeded the limit"
                            )
                        );
                        startup.extend_from_slice(&data);
                    }
                    _ => {}
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context(tr("启动终端超时", "Timed out starting the terminal"))??;
        if !startup.is_empty() {
            credit.try_acquire()?.forget();
            emit(terminal_output(startup));
        }
        let paths = frp_store
            .lock()
            .unwrap()
            .data
            .frp_remote_tools
            .get(&account)
            .cloned();
        emit(json!({"type":"ready","peer":peer,"frpPaths":paths}));
        let terminal_settings = settings.clone();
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
                        Some(v)=>if let Some(s)=v["data"].as_str(){
                            // The interactive shell must receive exactly the user's input, once.
                            if let Some(token) = v["follow"].as_u64()
                                && !terminal_settings.borrow().low_load
                                && let Some((pid,path)) = shell_directory(&session).await
                            {
                                emit(json!({"type":"cdOrigin","token":token,"pid":pid,"path":path}));
                            }
                            shell.data(s.as_bytes()).await?
                        },
                    },
                    permit=credit.acquire(), if pending.is_some()=>{
                        permit?.forget();
                        let data = pending.take().unwrap();
                        emit(terminal_output(data));
                    }
                    msg=shell.wait(), if pending.is_none()=>match msg {
                        Some(ChannelMsg::Data{data}) | Some(ChannelMsg::ExtendedData{data,..})=>pending=Some(data),
                        None if session.is_closed() => bail!(tr("网络连接中断", "Network connection lost")),
                        None => break,
                        Some(ChannelMsg::Close|ChannelMsg::Eof|ChannelMsg::ExitStatus{..}|ChannelMsg::ExitSignal{..})=>break,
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
                    .context(tr("SFTP 启动超时", "Timed out starting SFTP"))?
            };
            let initial = match open_browser().await {
                Ok(sftp) => Some(sftp),
                Err(e) => {
                    emit(json!({"type":"fileError","op":"init","text":crate::trf!(
                        "无法启动 SFTP，请刷新重试 · {e:#}", "Could not start SFTP. Refresh to retry. {e:#}"
                    )}));
                    None
                }
            };
            if browser_settings
                .wait_for(|opt| !opt.low_load)
                .await
                .is_err()
            {
                return;
            }
            files::run(initial, file, emit.clone(), open_browser, &session).await;
        };
        let foreground_loop = async {
            while let Some(probe) = foreground.recv().await {
                let running = timeout(Duration::from_millis(900), check_foreground(&session))
                    .await
                    .ok()
                    .flatten();
                emit(json!({"type":"foreground","running":running,"probe":probe}));
            }
        };
        let stop_loop = async {
            while let Some(cmd) = stops.recv().await {
                let result = stop_process::stop(&session, &cmd).await;
                let ok = result.is_ok();
                let text = match result {
                    Ok(()) => tr("已发送终止信号", "Termination signal sent.").to_owned(),
                    Err(e) => e.to_string(),
                };
                emit(
                    json!({"type":"processStop","pid":cmd["pid"],"start":cmd["start"],"ok":ok,"text":text}),
                );
            }
        };
        let components_settings = settings.clone();
        let components_loop = async {
            while let Some(mut cmd) = tools.recv().await {
                cmd["sshPort"] = json!(p.port);
                let tool = cmd["tool"].as_str().unwrap_or_default();
                let action = cmd["action"].as_str().unwrap_or_default();
                if components_settings.borrow().low_load {
                    emit(
                        json!({"type":"component","tool":tool,"action":action,"ok":false,"items":[],"text":tr("低负载模式下组件已暂停", "Plugins are paused in low-load mode")}),
                    );
                    continue;
                }
                let result = timeout(Duration::from_secs(45), run_component(&session, &cmd))
                    .await
                    .context(tr(
                        "请求超时，请刷新核实服务器的实际状态",
                        "Request timed out. Refresh to check the server status.",
                    ))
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
            result=terminal=>{
                if result.is_err() && session.is_closed() && !peer_disconnect.load(Ordering::Acquire) {
                    *network_lost = true;
                }
                result
            },
            _=frp::serve(&session, frp, frp_store, &account, forwards, &emit)=>Ok(()),
            _=foreground_loop=>Ok(()),
            _=stop_loop=>Ok(()),
            _=stream::serve(&session, streams, &emit)=>Ok(()),
            _=plugin_terminal::serve(&session, plugin_terminal, &emit)=>Ok(()),
            _=components_loop=>Ok(()),
            _=transfer::serve(session.clone(), transfers, emit.clone(), task_dir)=>Ok(()),
            _=file_loop=>Ok(()),
            _=crate::external_edit::run(&session, external, emit.clone(), || async {
                timeout(WAIT, open_sftp(&session)).await
                    .context(tr("SFTP 启动超时", "SFTP startup timed out"))?
            })=>Ok(()),
            _=monitor(&session,settings,frame_ack,emit.clone())=>Ok(()),
        }
    }
}

pub(crate) type Session = client::Handle<Server>;

// An exec channel on this connection normally shares its sshd parent with
// exactly one PTY leader. No arguments, environment or terminal input needed.
// The second snapshot also catches a child sharing the foreground process
// group when job control is disabled. Unsupported shells/ps fail closed.
const FOREGROUND_CHECK: &str = r#"export LC_ALL=C
owner=$PPID
case "$owner" in ''|*[!0-9]*) exit 1;; esac
row=$(ps --ppid "$owner" -o pid=,ppid=,sid=,pgid=,tpgid=,tty=,comm= |
  awk '$6 != "?" { n++; row=$0 } END { if (n != 1) exit 1; print row }') || exit 1
set -f
set -- $row
[ "$#" = 7 ] || exit 1
case "$1" in ''|*[!0-9]*) exit 1;; esac
printf 'REEFSSH_FG %s\n%s\n' "$owner" "$row"
ps -s "$1" -o pid=,pgid=,tpgid=,s=
"#;

fn foreground_state(bytes: &[u8]) -> Option<bool> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let owner = lines
        .next()?
        .strip_prefix("REEFSSH_FG ")?
        .parse::<u32>()
        .ok()?;
    let mut row = lines.next()?.split_ascii_whitespace();
    let pid = row.next()?.parse::<u32>().ok()?;
    let parent = row.next()?.parse::<u32>().ok()?;
    let sid = row.next()?.parse::<u32>().ok()?;
    let group = row.next()?.parse::<u32>().ok()?;
    let fg = row.next()?.parse::<u32>().ok()?;
    let _pty = row.next()?.strip_prefix("pts/")?.parse::<u32>().ok()?;
    let shell = row.next()?.trim_start_matches('-');
    if owner <= 1
        || owner != parent
        || pid != sid
        || pid != group
        || fg == 0
        || row.next().is_some()
    {
        return None;
    }
    let mut leader = None;
    let mut active = false;
    for line in lines {
        let mut fields = line.split_ascii_whitespace();
        let id = fields.next()?.parse::<u32>().ok()?;
        let pgid = fields.next()?.parse::<u32>().ok()?;
        let tpgid = fields.next()?.parse::<i64>().ok()?;
        let state = fields.next()?;
        if fields.next().is_some() || state.len() != 1 {
            return None;
        }
        if id == pid {
            if leader.is_some() || pgid != group || tpgid != i64::from(fg) {
                return None;
            }
            leader = Some(state);
        } else if pgid == fg && tpgid == i64::from(fg) && matches!(state, "R" | "S" | "D") {
            active = true;
        }
    }
    let state = leader?;
    if active {
        return Some(true);
    }
    // An exec-replaced shell or a job that changed between snapshots is
    // ambiguous. Never classify it as safely idle.
    let known = matches!(
        shell,
        "sh" | "bash" | "dash" | "ash" | "zsh" | "fish" | "ksh" | "mksh" | "tcsh" | "csh" | "nu"
    );
    (known && fg == group && state == "S").then_some(false)
}

async fn probe_output(session: &Session, script: &str) -> Option<Vec<u8>> {
    probe_with_input(session, script, &[]).await
}

async fn probe_with_input(session: &Session, script: &str, input: &[u8]) -> Option<Vec<u8>> {
    let mut channel = session.channel_open_session().await.ok()?;
    channel.exec(true, script).await.ok()?;
    if !input.is_empty() {
        channel.data(input).await.ok()?;
        channel.eof().await.ok()?;
    }
    let mut bytes = Vec::new();
    let mut success = false;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } if bytes.len() + data.len() <= 16 * 1024 => {
                bytes.extend_from_slice(&data);
            }
            ChannelMsg::ExitStatus { exit_status: 0 } => success = true,
            ChannelMsg::Data { .. } | ChannelMsg::ExitStatus { .. } | ChannelMsg::Failure => {
                return None;
            }
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    success.then_some(bytes)
}

async fn check_foreground(session: &Session) -> Option<bool> {
    foreground_state(&probe_output(session, FOREGROUND_CHECK).await?)
}

// Match only this SSH connection's foreground PTY leader. The physical cwd
// matches SFTP realpath even after cd via a symlink. No user data in the script.
const SHELL_DIRECTORY: &str = r#"# REEFSSH_CWD
export LC_ALL=C
row=$(ps --ppid "$PPID" -o pid=,sid=,pgid=,tpgid=,tty=,comm= |
  awk '$5 ~ /^pts\// { n++; row=$0 } END { if (n != 1) exit 1; print row }') || exit 1
set -f
set -- $row
[ "$#" = 6 ] && [ "$1" = "$2" ] && [ "$1" = "$3" ] && [ "$1" = "$4" ] || exit 1
case ${6#-} in sh|bash|dash|ash|zsh|fish|ksh|mksh|tcsh|csh|nu) ;; *) exit 1;; esac
printf 'REEFSSH_CWD %s ' "$1"
readlink "/proc/$1/cwd"
"#;

pub(crate) async fn shell_directory(session: &Session) -> Option<(u32, String)> {
    let bytes = timeout(
        Duration::from_millis(900),
        probe_output(session, SHELL_DIRECTORY),
    )
    .await
    .ok()??;
    let line = std::str::from_utf8(&bytes).ok()?.strip_suffix('\n')?;
    let (pid, path) = line.strip_prefix("REEFSSH_CWD ")?.split_once(' ')?;
    if (path != "/" && !files::remote_path(path)) || path.chars().any(char::is_control) {
        return None;
    }
    Some((pid.parse().ok()?, path.to_owned()))
}

#[test]
fn foreground_probe_distinguishes_jobs_from_background_and_stale_snapshots() {
    let idle = "REEFSSH_FG 100\n101 100 101 101 101 pts/2 bash\n101 101 101 S\n";
    let run = "REEFSSH_FG 100\n101 100 101 101 120 pts/2 bash\n101 101 120 S\n120 120 120 R\n";
    assert_eq!(foreground_state(idle.as_bytes()), Some(false));
    assert_eq!(foreground_state(run.as_bytes()), Some(true));
    assert_eq!(
        foreground_state(format!("{idle}130 130 101 S\n").as_bytes()),
        Some(false)
    );
    assert_eq!(
        foreground_state(format!("{idle}130 101 101 S\n").as_bytes()),
        Some(true)
    );
    assert_eq!(
        foreground_state(idle.replace("bash", "vim").as_bytes()),
        None
    );
    assert_eq!(
        foreground_state(idle.replace("pts/2", "?").as_bytes()),
        None
    );
    assert_eq!(
        foreground_state(idle.replace("FG 100", "FG 200").as_bytes()),
        None
    );
    assert_eq!(
        foreground_state(run.replace("101 101 120 S", "101 101 101 S").as_bytes()),
        None
    );
    assert_eq!(foreground_state(b""), None);
}

// Each component command gets its own non-interactive SSH channel. Never
// inject a management action into the terminal's current foreground program.
async fn run_component(session: &Session, cmd: &Value) -> Result<Vec<Value>> {
    let (script, source) = components::command(cmd)?;
    let shell = cmd["remoteRuntime"] == "sh";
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
                    tr("组件数据超过 4 MiB", "Plugin data exceeds 4 MiB")
                );
                buf.extend_from_slice(&data);
                if shell && components::log_overflow(&buf) {
                    let _ = channel.close().await;
                    return components::shell_response(&buf);
                }
            }
            ChannelMsg::Failure => bail!(tr(
                "服务器拒绝了组件命令",
                "The server rejected the plugin command"
            )),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    match status {
        Some(0) if shell => components::shell_response(&buf),
        Some(0) => components::response(&buf),
        Some(127) => {
            let runtime = cmd["remoteRuntime"].as_str().unwrap_or("python3");
            bail!(crate::trf!(
                "当前账号无法运行 {runtime}",
                "Cannot run {runtime} as the current user."
            ))
        }
        _ => bail!(tr(
            "插件执行失败，请检查服务状态和账号权限",
            "Plugin failed. Check the service and account permissions."
        )),
    }
}
pub(crate) async fn open_sftp(session: &Session) -> Result<SftpSession> {
    let mut channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    // into_stream would discard a rejected subsystem request and wait for a
    // version reply until timeout. No SFTP data is sent before client INIT.
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::WindowAdjusted { .. } | ChannelMsg::ExtendedData { .. }) => continue,
            _ => {
                let _ = channel.close().await;
                bail!(tr(
                    "服务器未接受 SFTP 请求",
                    "The server did not accept the SFTP request."
                ));
            }
        }
    }
    Ok(SftpSession::new(channel.into_stream()).await?)
}

async fn snapshot(session: &Session, options: MonitorOptions) -> Result<(Vec<u8>, u128)> {
    let start = Instant::now();
    let mut channel = session.channel_open_session().await?;
    let latency = start.elapsed().as_millis();
    let (script, max_bytes) = if options.low_load {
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
                ensure!(
                    buf.len() + data.len() <= max_bytes,
                    tr("监控数据超过限制", "Monitoring data exceeds the size limit")
                );
                buf.extend_from_slice(&data)
            }
            ChannelMsg::Close | ChannelMsg::Eof => break,
            ChannelMsg::Failure => bail!(tr(
                "服务器拒绝监控命令",
                "The server rejected the monitoring command"
            )),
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
    loop {
        let options = *settings.borrow_and_update();
        if options.low_load || options.view == MonitorView::Background {
            sampler = metrics::Sampler::default();
            // Only low-load mode displays load without a visible monitor.
            if !options.low_load {
                if settings.changed().await.is_err() {
                    break;
                }
                continue;
            }
            if time::Instant::now() < next_light {
                tokio::select! {
                    _ = time::sleep_until(next_light) => {},
                    changed = settings.changed() => if changed.is_err() {break},
                }
                continue;
            }
            next_light = time::Instant::now() + LIGHT_INTERVAL;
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
                Ok(Ok((raw, ms))) if options.low_load => metrics::light_load(&raw)
                    .map(|load| json!({"type":"lightMetrics","load":load,"latency":ms}))
                    .ok_or_else(|| {
                        tr("无法获取系统负载", "Could not read the system load").to_string()
                    }),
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
                Err(_) => Err(tr("采集超时", "Monitoring request timed out").to_string()),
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
        // per session may wait for the UI, independent of terminal credits.
        let Some(delay) = delay else { continue };
        if managed {
            frame += 1;
        }
        if managed && frame_ack.wait_for(|n| *n == frame).await.is_err() {
            break;
        }
        if options.low_load {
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

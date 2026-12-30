mod commands;
mod files;
mod fonts;
mod frp;
mod icons;
mod monitor;
mod plugin_terminal;
mod plugins;
mod retry;
mod tabs;
mod terminal;
#[cfg(test)]
mod tests;
mod transfers;
mod updates;
mod view;

use crate::{
    connection::{Emit, Storage},
    hub::Hub,
    i18n::{Language, english, tr},
    store::{AuthMethod, Profile, ServerMarker},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use fonts::{mono_font, ui_font};
use iced::{
    Size, Subscription, Task, Theme, event, keyboard, mouse,
    widget::{self, operation},
    window,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tabs::{Close, TabAction};
use tokio::runtime::Handle;
use zeroize::Zeroizing;

struct SharedExecutor(Handle);
impl iced::Executor for SharedExecutor {
    fn new() -> std::io::Result<Self> {
        Ok(Self(Handle::current()))
    }
    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.0.spawn(future);
    }
    fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = self.0.enter();
        f()
    }
    fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.0.block_on(future)
    }
}

// Backend events are Rust values, never executable UI code. Batch bursts without polling.
type Events = tokio::sync::mpsc::UnboundedReceiver<Value>;
fn backend(store: Storage, runtime: Handle) -> std::io::Result<(mpsc::Sender<Value>, Events)> {
    let (out, events) = tokio::sync::mpsc::unbounded_channel();
    let (tx, requests) = mpsc::channel::<Value>();
    std::thread::Builder::new()
        .name("reefssh-dispatch".into())
        .spawn(move || {
            let _guard = runtime.enter();
            let emit: Emit = Arc::new(move |v| {
                let _ = out.send(v);
            });
            let mut hub = Hub::new(store, emit.clone(), runtime.clone());
            for command in requests {
                if command["op"] == "prepareUpdateExit" {
                    // Keep the hub and all SSH sessions alive until the installer
                    // actually starts. A failed launch must not strand the UI.
                    let request = &command["request"];
                    match hub.flush_history() {
                        Ok(()) => emit(json!({"type":"updateExitReady","request":request})),
                        Err(e) => emit(json!({"type":"updateExitFailed","request":request,
                            "text":e.to_string()})),
                    }
                } else if command["op"] == "shutdown" {
                    match hub.flush_history() {
                        Ok(()) => {
                            emit(json!({"type":"shutdownReady"}));
                            break;
                        }
                        Err(e) => emit(json!({"type":"flushFailed","text":e.to_string()})),
                    }
                } else {
                    hub.handle_value(command);
                }
            }
            let _ = hub.flush_history();
        })?;
    Ok((tx, events))
}

pub fn run(store: Storage, runtime: Handle) -> anyhow::Result<()> {
    let (tx, events) = backend(store, runtime)?;
    let events = Mutex::new(Some(events));
    let icon = window::icon::from_rgba(include_bytes!("../../ui/icon.rgba").to_vec(), 64, 64).ok();
    let settings = window::Settings {
        size: Size::new(1340., 854.),
        min_size: Some(Size::new(900., 598.)),
        position: window::Position::Centered,
        exit_on_close_request: false,
        icon,
        ..Default::default()
    };
    iced::application(
        move || {
            let rx = events
                .lock()
                .unwrap()
                .take()
                .expect("application started twice");
            let app = App::new(tx.clone());
            app.send(0, json!({"op":"init"}));
            let stream = iced::futures::stream::unfold(rx, |mut rx| async move {
                let mut batch = Vec::new();
                if rx.recv_many(&mut batch, 48).await == 0 {
                    return None;
                }
                Some((Arc::new(batch), rx))
            });
            (app, Task::run(stream, Msg::Events))
        },
        App::update,
        App::view,
    )
    .title("ReefSSH")
    .executor::<SharedExecutor>()
    .settings(iced::Settings {
        default_text_size: iced::Pixels(14.0),
        default_font: ui_font(),
        ..Default::default()
    })
    .window(settings)
    .theme(|app: &App| app.theme.clone())
    .subscription(App::subscription)
    .run()
    .map_err(|e| anyhow::anyhow!("{e}"))
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Phase {
    #[default]
    Connecting,
    Ready,
    Closed,
}

struct Session {
    retry: retry::Retry,
    frp: frp::Panel,
    peer: String,
    profile: Profile,
    key: String,
    phase: Phase,
    pane: String,
    sampling: (String, bool),
    term: terminal::Terminal,
    files: files::Files,
    monitor: monitor::Monitor,
    commands: commands::Commands,
    transfers: transfers::Transfers,
    line: String,
    search: String,
    error: String,
    light: String,
}

impl Session {
    fn new(profile: Profile, init: &Value) -> Self {
        let key = profile.id();
        let o = &init["options"];
        let mut term = terminal::Terminal::new(
            number(o, "scrollback", 3000, 100, 10000) as usize,
            number(o, "font", 15, 11, 26) as u16,
        );
        term.set_blink(o["blink"] == true);
        let mut commands = commands::Commands::default();
        commands.configure(&key, init);
        let mut monitor = monitor::Monitor::default();
        monitor.configure(&key, o, &init["notes"]);
        let mut frp = frp::Panel::default();
        frp.presets_changed(&init["frpPresets"][&key]);
        let mut files = files::Files::default();
        files.set_bookmarks(&init["directoryBookmarks"][&key]);
        files.bookmark_names = init["bookmarkNames"][&key].clone();
        Self {
            frp,
            retry: Default::default(),
            peer: profile.host.clone(),
            profile,
            key,
            phase: Phase::Connecting,
            pane: "files".into(),
            sampling: Default::default(),
            term,
            monitor,
            commands,
            files,
            transfers: Default::default(),
            line: String::new(),
            search: String::new(),
            error: String::new(),
            light: String::new(),
        }
    }
}
impl Phase {
    fn label(self) -> &'static str {
        match self {
            Phase::Connecting => tr("连接中", "Connecting"),
            Phase::Ready => tr("已连接", "Connected"),
            Phase::Closed => tr("已断开", "Disconnected"),
        }
    }
}

#[derive(Default)]
struct Login {
    previous: Option<Profile>,
    name: String,
    group: String,
    marker: Option<ServerMarker>,
    host: String,
    port: String,
    user: String,
    key_path: String,
    key_request: Option<u64>,
    auth_method: AuthMethod,
    save: bool,
    remember: bool,
    secret: Zeroizing<String>,
}
#[derive(Default, PartialEq)]
struct Settings {
    reconnect: bool,
    language: Language,
    font: String,
    scrollback: String,
    interval: String,
    limit: String,
    downloads: String,
    retries: String,
    keep: bool,
    blink: bool,
}

impl Settings {
    fn from_options(o: &Value) -> Self {
        Self {
            reconnect: o["autoReconnect"] != false,
            language: Language::from_code(o["language"].as_str()),
            font: number(o, "font", 15, 11, 26).to_string(),
            scrollback: number(o, "scrollback", 3000, 100, 10000).to_string(),
            interval: number(o, "interval", 2, 1, 30).to_string(),
            limit: number(o, "downloadLimit", 0, 0, 1048576).to_string(),
            downloads: crate::transfer::download_count(&o["downloadCount"]).to_string(),
            retries: number(o, "retries", 3, 0, 6).to_string(),
            keep: o["keep"] == true,
            blink: o["blink"] == true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Servers,
    Profile(usize),
    Tab(u64),
    Transfers,
    History,
    Plugins,
    Search,
}
enum Prompt {
    Login,
    Prefs,
    Remove(Profile),
    Trust(u64, Value),
    Password(u64, String),
    Paste(u64, String),
    Disconnect(Close, String),
    Flush(String),
}
impl Prompt {
    fn session(&self) -> Option<u64> {
        match self {
            Self::Trust(id, _) | Self::Password(id, _) | Self::Paste(id, _) => Some(*id),
            _ => None,
        }
    }
}
#[derive(Clone, Copy)]
enum Field {
    Name,
    Group,
    Host,
    Port,
    User,
    KeyPath,
    Secret,
    Font,
    Scrollback,
    Interval,
    Limit,
    Downloads,
    Retries,
}
#[derive(Clone, Copy)]
enum Toggle {
    AutoReconnect,
    Save,
    Remember,
    Keep,
    Blink,
    Low,
    Sidebar,
    Bottom,
    Full,
    Expand,
}
#[derive(Clone)]
enum Msg {
    Frp(u64, frp::Msg),
    Events(Arc<Vec<Value>>),
    RenameAfter(u64, Instant),
    PreviewExported(Option<String>),
    Update(updates::Msg),
    Dialog(u64, Box<Msg>),
    CommandBar(u64, Box<Msg>),
    Tick,
    Resize(Size),
    Key(keyboard::Event, bool),
    Quit,
    Close(u64),
    Tab(u64),
    Cursor(iced::Point),
    TabAction(u64, TabAction),
    Plus,
    Panel(Panel),
    HidePanel,
    New,
    Edit(usize),
    Remove(usize),
    Forget(usize),
    Quick(usize),
    Reconnect,
    Prefs,
    Field(Field, String),
    Switch(Toggle, bool),
    Auth(AuthMethod),
    Marker(Option<ServerMarker>),
    SetLanguage(Language),
    Browse(&'static str),
    Cancel,
    Submit,
    Filter(String),
    Line(String),
    Execute,
    Copy,
    Paste,
    Bottom,
    Search(String),
    Find(bool),
    Pane(String),
    Terminal(u64, terminal::Msg),
    PluginTerminal(u64, plugin_terminal::Msg),
    Files(u64, files::Msg),
    Monitor(u64, monitor::Msg),
    Commands(u64, commands::Msg),
    Transfers(u64, transfers::Msg),
    Plugin(u64, plugins::Msg),
    StartDrag(bool),
    Drag(iced::Point),
    StopDrag,
    FocusLine,
    Noop,
}
// Do not write input, credentials, SSH output, or filenames into debug traces.
impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReefSSH event")
    }
}

struct App {
    tx: mpsc::Sender<Value>,
    theme: Theme,
    init: Value,
    profiles: Vec<Profile>,
    pages: Vec<u64>,
    active: u64,
    split: Option<[u64; 2]>,
    sequence: u64,
    sessions: BTreeMap<u64, Session>,
    plugins: plugins::Plugins,
    plugin_terminal: Option<plugin_terminal::Dialog>,
    empty: monitor::Monitor,
    panel: Option<Panel>,
    cursor: iced::Point,
    filter: String,
    prompt: Option<Prompt>,
    prompt_id: u64,
    prompts: VecDeque<Prompt>,
    login: Login,
    settings: Settings,
    updates: updates::Updates,
    portable: bool,
    error: String,
    checking: Option<(Close, Vec<u64>, Instant, u64)>,
    toast: Option<(String, Instant)>,
    exporting: bool,
    term_focus: bool,
    size: Size,
    sidebar: f32,
    bottom: f32,
    left: bool,
    dock: bool,
    full: bool,
    expanded: bool,
    drag: Option<bool>,
    tasks: Vec<Task<Msg>>,
}

fn number(o: &Value, field: &str, default: u64, min: u64, max: u64) -> u64 {
    o[field].as_u64().unwrap_or(default).clamp(min, max)
}
fn val(m: &Value, k: &str) -> String {
    m[k].as_str().unwrap_or_default().to_owned()
}
fn terminal_output(term: &mut terminal::Terminal, message: &Value) -> Vec<Value> {
    if let Some(data) = message["base64"].as_str() {
        return STANDARD
            .decode(data)
            .map(|bytes| term.receive(&bytes))
            .unwrap_or_default();
    }
    message["text"]
        .as_str()
        .map(|s| term.receive(s.as_bytes()))
        .unwrap_or_default()
}
fn label(p: &Profile) -> &str {
    if p.name.is_empty() { &p.host } else { &p.name }
}

impl App {
    fn new(tx: mpsc::Sender<Value>) -> Self {
        Self {
            tx,
            theme: view::theme(),
            init: json!({"options":{},"commands":{},"notes":{},"groups":{}}),
            profiles: Vec::new(),
            pages: vec![1],
            active: 1,
            split: None,
            sequence: 1,
            sessions: Default::default(),
            plugins: Default::default(),
            plugin_terminal: None,
            empty: Default::default(),
            panel: None,
            cursor: iced::Point::ORIGIN,
            filter: String::new(),
            prompt: None,
            prompt_id: 0,
            prompts: Default::default(),
            login: Default::default(),
            settings: Default::default(),
            updates: Default::default(),
            portable: false,
            error: String::new(),
            checking: None,
            toast: None,
            exporting: false,
            term_focus: false,
            size: Size::new(1340., 854.),
            sidebar: 282.,
            bottom: 301.,
            left: true,
            dock: true,
            full: false,
            expanded: false,
            drag: None,
            tasks: Vec::new(),
        }
    }
    fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![event::listen_with(|e, status, _| match e {
            iced::Event::Keyboard(e) => Some(Msg::Key(e, status == event::Status::Captured)),
            iced::Event::Window(window::Event::CloseRequested) => Some(Msg::Quit),
            iced::Event::Window(window::Event::Unfocused) => Some(Msg::StopDrag),
            iced::Event::Window(window::Event::Resized(size)) => Some(Msg::Resize(size)),
            _ => None,
        })];
        if self.drag.is_some() || self.current().is_some_and(|s| s.frp.dragging()) {
            subs.push(event::listen_with(|e, _, _| match e {
                iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    Some(Msg::Drag(position))
                }
                iced::Event::Mouse(mouse::Event::ButtonReleased(_)) => Some(Msg::StopDrag),
                _ => None,
            }));
        }
        let foreground = self.current().filter(|s| {
            s.phase == Phase::Ready && self.readers_visible() && !s.monitor.overlay_open()
        });
        let interval = if self.checking.is_some() {
            Some(Duration::from_millis(200))
        } else if let Some(interval) = foreground.and_then(|s| s.files.live_interval()) {
            Some(interval)
        } else if self.toast.is_some()
            || self.sessions.values().any(|s| s.retry.at.is_some())
            || foreground.is_some_and(|s| {
                !s.files.overlay_open() && s.pane.starts_with("extra-") && s.pane != frp::TAB
            })
        {
            Some(Duration::from_secs(1))
        } else {
            None
        };
        if let Some(interval) = interval {
            subs.push(iced::time::every(interval).map(|_| Msg::Tick));
        }
        Subscription::batch(subs)
    }
    fn current(&self) -> Option<&Session> {
        self.sessions.get(&self.active)
    }
    fn low(&self) -> bool {
        self.init["options"]["lowLoad"] == true
    }
    fn bottom_visible(&self) -> bool {
        self.dock && !self.low() && !self.full
    }
    fn readers_visible(&self) -> bool {
        self.bottom_visible()
            && self.prompt.is_none()
            && self.plugin_terminal.is_none()
            && self.panel.is_none()
    }
    fn left_visible(&self) -> bool {
        self.left
            && !self.low()
            && !self.full
            && (self.current().is_some() || !self.profiles.is_empty())
    }
    fn side_width(&self) -> f32 {
        self.sidebar.min((self.size.width - 620.).max(224.))
    }
    fn bottom_height(&self) -> f32 {
        if self.expanded {
            self.size.height - 225.
        } else {
            self.bottom.min((self.size.height - 265.).max(155.))
        }
    }
    fn send(&self, id: u64, mut command: Value) {
        if id > 0 {
            command["id"] = json!(id);
        }
        let _ = self.tx.send(command);
    }
    fn notify(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now() + Duration::from_secs(4)));
    }
    fn focus(&mut self, id: &'static str) {
        self.term_focus = false;
        self.tasks.push(operation::focus(id));
    }
    fn focus_terminal(&mut self) {
        self.term_focus = self.current().is_some();
        self.tasks.push(operation::focus("terminal-unfocus-inputs"));
    }
    fn next(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }
    fn activate(&mut self, id: u64) {
        if self.pages.contains(&id) {
            if id != self.active {
                self.close_plugin_terminal();
            }
            self.active = id;
            if !self.in_split(id) {
                self.split = None;
                self.full = false;
            }
            self.panel = None;
            self.focus_terminal();
        }
    }
    fn blank(&mut self) {
        self.checking = None;
        let id = self.next();
        self.pages.push(id);
        self.activate(id);
        self.tasks.push(operation::snap_to_end("tabs"));
    }
    fn open(&mut self, p: Profile, secret: String, quick: bool, remember: bool) {
        let replace = self.current().is_none().then_some(self.active);
        self.open_session(p, secret, quick, remember, replace, 0)
    }
    fn open_session(
        &mut self,
        p: Profile,
        secret: String,
        quick: bool,
        remember: bool,
        replace: Option<u64>,
        attempt: u8,
    ) {
        self.checking = None;
        let id = self.next();
        let mut s = Session::new(p.clone(), &self.init);
        s.retry.attempt = attempt;
        if let Some(old) = replace {
            let Some(index) = self.pages.iter().position(|t| *t == old) else {
                return;
            };
            if attempt > 0
                && let Some(old) = self.sessions.get_mut(&old)
            {
                s.line = std::mem::take(&mut old.line);
            }
            self.remove_session(old);
            self.pages[index] = id;
        } else {
            self.pages.push(id)
        }
        self.plugins
            .identify(id, &format!("{}@{}:{}", p.user, p.host, p.port), p.port);
        let (cols, rows) = s.term.size();
        self.sessions.insert(id, s);
        if attempt == 0 {
            self.activate(id);
            if self.pages.last() == Some(&id) {
                self.tasks.push(operation::snap_to_end("tabs"));
            }
        } else if replace == Some(self.active) {
            self.active = id;
        }
        let mut cmd = json!({"op":"connect","profile":p,"quick":quick,"rememberPassword":remember,"cols":cols,"rows":rows,
            "monitor":if id == self.active && self.left_visible(){"summary"}else{"background"},"interval":number(&self.init["options"],"interval",2,1,30)});
        cmd["password"] = Value::String(secret);
        self.send(id, cmd);
    }
    fn remove_session(&mut self, id: u64) {
        if self.in_split(id) {
            self.split = None;
        }
        if self
            .plugin_terminal
            .as_ref()
            .is_some_and(|t| t.session == id)
        {
            self.close_plugin_terminal();
        }
        if let Some(s) = self.sessions.remove(&id) {
            self.plugins.close(id);
            if s.phase != Phase::Closed {
                self.send(id, json!({"op":"close"}));
            }
        }
        self.prompts.retain(|p| p.session() != Some(id));
        if self.panel == Some(Panel::Tab(id)) {
            self.panel = None;
        }
    }
    fn close_tab(&mut self, id: u64) {
        let peer = self
            .split
            .and_then(|pair| pair.into_iter().find(|&p| p != id));
        self.remove_session(id);
        if let Some(i) = self.pages.iter().position(|p| *p == id) {
            self.pages.remove(i);
            if self.pages.is_empty() {
                self.blank()
            } else if id == self.active {
                self.activate(peer.unwrap_or(self.pages[i.min(self.pages.len() - 1)]));
            }
        }
    }

    fn request_close(&mut self, target: Close) {
        if self.checking.is_some() {
            return;
        }
        let probe = self.next();
        let mut pending = vec![];
        for (&id, s) in &self.sessions {
            if !target.includes(id) {
                continue;
            }
            if s.phase == Phase::Ready && !s.term.alternate() && s.term.busy() {
                self.send(id, json!({"op":"checkForeground","probe":probe}));
                pending.push(id);
            }
        }
        if pending.is_empty() {
            self.confirm_close(target, false)
        } else {
            self.checking = Some((
                target,
                pending,
                Instant::now() + Duration::from_millis(1300),
                probe,
            ));
        }
    }
    fn confirm_close(&mut self, target: Close, maybe_busy: bool) {
        self.checking = None;
        let mut reasons = vec![];
        for (&id, s) in &self.sessions {
            if !target.includes(id) {
                continue;
            }
            if s.files.saving() {
                return self.notify(tr(
                    "文件正在保存，请稍后关闭",
                    "File save in progress. Try again shortly.",
                ));
            }
            if s.files.external_editing() {
                reasons.push(
                    tr(
                        "关闭将停止本地编辑同步",
                        "Closing will stop local editor sync",
                    )
                    .to_owned(),
                );
            } else if s.files.dirty() {
                reasons.push(tr("文件有未保存的修改", "Unsaved file changes").to_owned());
            }
            if s.monitor.dirty() {
                reasons.push(tr("进程备注尚未保存", "Unsaved process notes").to_owned());
            }
            if self.plugins.dirty(id) {
                reasons.push(tr("插件有未保存的修改", "Unsaved plugin changes").into())
            }
            if s.commands.dirty() {
                reasons.push(tr("命令组有未保存的修改", "Unsaved command group").to_owned());
            }
            if s.phase == Phase::Ready {
                if s.files.moving() {
                    reasons.push(tr("正在更改远程文件", "A remote file is being changed").into())
                }
                if s.term.alternate() {
                    reasons.push(tr("有前台程序正在运行", "A foreground program is running").into())
                }
                if let Some(reason) = s.transfers.pending() {
                    reasons.push(reason)
                }
            }
        }
        if maybe_busy {
            reasons.push(
                tr(
                    "有前台程序可能仍在运行",
                    "A foreground program may still be running",
                )
                .into(),
            );
        }
        reasons.sort();
        reasons.dedup();
        if matches!(target, Close::Install) {
            if matches!(self.prompt, Some(Prompt::Prefs)) {
                self.prompt_id = self.next();
                self.prompt = Some(Prompt::Disconnect(target, reasons.join(tr("，", ". "))));
                self.error.clear();
                self.focus("dismiss-focus");
            }
        } else if reasons.is_empty() {
            self.finish_close(target)
        } else {
            self.ask(Prompt::Disconnect(target, reasons.join(tr("，", ". "))));
        }
    }
    fn finish_close(&mut self, target: Close) {
        if self
            .sessions
            .iter()
            .any(|(&id, s)| target.includes(id) && s.files.saving())
        {
            return self.notify(tr(
                "文件正在保存，请稍后关闭",
                "File save in progress. Try again shortly.",
            ));
        }
        match target {
            Close::Tab(t) => self.close_tab(t),
            Close::Disconnect(id) => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    s.retry = Default::default();
                }
                self.receive(json!({"type":"closed","id":id}));
            }
            Close::Others(keep) if !self.pages.contains(&keep) => {}
            Close::Others(_) | Close::All => {
                for id in std::mem::take(&mut self.pages) {
                    if target.includes(id) {
                        self.remove_session(id);
                    } else {
                        self.pages.push(id);
                    }
                }
                if let Some(&keep) = self.pages.first() {
                    self.activate(keep)
                } else {
                    self.blank()
                }
            }
            Close::Install => self.prepare_update_exit(),
            Close::Quit => {
                self.cancel_retries();
                if self.tx.send(json!({"op":"shutdown"})).is_err() {
                    self.ask(Prompt::Flush(
                        tr(
                            "后台已停止，无法确认保存结果。",
                            "The backend stopped before confirming the save.",
                        )
                        .into(),
                    ));
                }
            }
        }
    }
    fn ask(&mut self, p: Prompt) {
        self.checking = None;
        self.drag = None;
        self.prompts.push_back(p);
        self.next_prompt();
    }
    fn next_prompt(&mut self) {
        if self.prompt.is_some() || self.plugin_terminal.is_some() {
            return;
        }
        while let Some(p) = self.prompts.pop_front() {
            if let Some(id) = p.session() {
                if !self.sessions.contains_key(&id) {
                    continue;
                }
                self.activate(id);
            }
            self.error.clear();
            self.panel = None;
            self.term_focus = false;
            match p {
                Prompt::Login => self.focus("host"),
                Prompt::Password(id, _) => {
                    self.login = Login {
                        auth_method: self.sessions[&id].profile.auth_method,
                        ..Default::default()
                    };
                    self.focus("secret")
                }
                _ => self.focus("dismiss-focus"),
            }
            self.prompt_id = self.next();
            self.prompt = Some(p);
            break;
        }
    }
    fn cancel(&mut self) {
        if let Some(p) = self.prompt.take() {
            match p {
                Prompt::Disconnect(Close::Install, _) => return self.restore_settings(),
                Prompt::Prefs => self.cancel_update_exit(),
                Prompt::Trust(id, _) => self.send(id, json!({"op":"trust","accept":false})),
                Prompt::Password(id, _) => self.close_tab(id),
                _ => {}
            }
            self.login = Login::default();
            self.focus_terminal();
            self.next_prompt();
        } else if let Some(t) = &self.plugin_terminal {
            self.plugin_terminal_action(t.id, plugin_terminal::Msg::Close);
        } else if self.panel.take().is_some() {
            self.focus_terminal();
        } else if let Some(s) = self.sessions.get_mut(&self.active) {
            if s.files.overlay_open() {
                let out = s.files.update(files::Msg::Cancel);
                self.dispatch(self.active, out);
            } else if s.monitor.overlay_open() {
                let out = s.monitor.update(monitor::Msg::Close);
                self.dispatch(self.active, out);
            } else {
                self.full = false;
            }
        }
    }
    fn build_profile(&self) -> Result<Profile, String> {
        let l = &self.login;
        let host = l.host.trim();
        let host = host
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(host);
        let p = Profile {
            host: host.to_owned(),
            user: l.user.trim().to_owned(),
            port: l
                .port
                .trim()
                .parse()
                .map_err(|_| tr("端口应为 1 到 65535", "Port must be between 1 and 65535"))?,
            name: l.name.trim().to_owned(),
            group: l.group.trim().to_owned(),
            marker: l.marker,
            auth_method: l.auth_method,
            key_path: if l.auth_method == AuthMethod::PrivateKey {
                l.key_path.trim().to_owned()
            } else {
                String::new()
            },
        };
        p.validate().map_err(|e| e.to_string())?;
        Ok(p)
    }
    fn can_remember_password(&self, session: &Session) -> bool {
        session.profile.uses_password()
            && !self
                .profiles
                .iter()
                .any(|p| p.id() == session.key && !p.uses_password())
    }
    fn submit(&mut self) {
        let Some(p) = self.prompt.take() else { return };
        match p {
            Prompt::Login => {
                let profile = match self.build_profile() {
                    Ok(p) => p,
                    Err(e) => {
                        self.error = e;
                        self.prompt = Some(Prompt::Login);
                        return;
                    }
                };
                let mut form = std::mem::take(&mut self.login);
                if let Some(old) = form.previous {
                    self.send(
                        0,
                        json!({"op":"editProfile","previous":old,"profile":profile}),
                    );
                } else {
                    if form.save {
                        self.send(0, json!({"op":"profile","profile":profile}));
                    }
                    self.open(
                        profile,
                        std::mem::take(&mut *form.secret),
                        false,
                        form.auth_method == AuthMethod::Password && form.remember && form.save,
                    );
                }
            }
            Prompt::Prefs => {
                let f = &self.settings;
                let mut data = json!({"keep":f.keep,"blink":f.blink,"language":f.language.code(),"autoReconnect":f.reconnect});
                for (key, val, min, max) in [
                    ("font", &f.font, 11, 26),
                    ("scrollback", &f.scrollback, 100, 10000),
                    ("interval", &f.interval, 1, 30),
                    ("downloadLimit", &f.limit, 0, 1048576),
                    ("downloadCount", &f.downloads, 1, 16),
                    ("retries", &f.retries, 0, 6),
                ] {
                    let Some(n) = val
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (min..=max).contains(n))
                    else {
                        self.error = crate::trf!(
                            "请输入 {min} 到 {max} 之间的整数",
                            "Enter a whole number from {min} to {max}"
                        );
                        self.prompt = Some(Prompt::Prefs);
                        return;
                    };
                    data[key] = json!(n);
                }
                f.language.activate();
                self.merge_options(&data, None);
            }
            Prompt::Remove(profile) => self.send(0, json!({"op":"remove","profile":profile})),
            Prompt::Trust(id, _) => self.send(id, json!({"op":"trust","accept":true})),
            Prompt::Password(id, _) => {
                if let Some(s) = self.sessions.get(&id) {
                    let remember = self.login.remember && self.can_remember_password(s);
                    if remember && !self.profiles.iter().any(|p| p.id() == s.key) {
                        self.send(
                            0,
                            json!({"op":"profile","profile":s.profile,"onlyIfMissing":true}),
                        );
                    }
                    let mut cmd = json!({"op":"provideSecret","rememberPassword":remember});
                    cmd["password"] = Value::String(std::mem::take(&mut *self.login.secret));
                    self.send(id, cmd);
                }
            }
            Prompt::Paste(id, data) => self.paste(id, &data),
            Prompt::Disconnect(Close::Install, _) => {
                self.restore_settings();
                self.finish_close(Close::Install);
                return;
            }
            Prompt::Disconnect(target, _) => self.finish_close(target),
            Prompt::Flush(_) => self.tasks.push(iced::exit()),
        }
        self.login = Login::default();
        self.focus_terminal();
        self.next_prompt();
    }
    fn merge_options(&mut self, changes: &Value, source: Option<u64>) {
        let old = self.low();
        let prev = self.init["options"]["interval"].as_u64();
        if !self.init["options"].is_object() {
            self.init["options"] = json!({});
        }
        let o = &mut self.init["options"];
        if let Some(map) = changes.as_object() {
            o.as_object_mut().unwrap().extend(map.clone())
        }
        let config = o.clone();
        if config["autoReconnect"] == false {
            self.cancel_retries();
        }
        self.send(0, json!({"op":"options","options":config}));
        if let Some(source) = source
            && let Some(fields) = changes.as_object()
            && fields.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "managerColumns" | "processColumns" | "components"
                )
            })
        {
            // The originating table already applied the change. Other tabs
            // only need column settings, not a replay of notes or font changes.
            for (&id, session) in &mut self.sessions {
                if id != source {
                    session.monitor.sync_columns(changes);
                }
            }
            return;
        }
        let low = self.low();
        if low {
            self.close_plugin_terminal();
        }
        let mut extra = vec![];
        for (&id, s) in &mut self.sessions {
            s.term.set_font(number(&config, "font", 15, 11, 26) as u16);
            s.term.set_blink(config["blink"] == true);
            if low && !old {
                extra.extend(s.monitor.save_drafts().into_iter().map(|cmd| (id, cmd)));
            }
            s.monitor.configure(&s.key, &config, &self.init["notes"]);
            if prev != config["interval"].as_u64() {
                extra.push((id, json!({"op":"interval","interval":config["interval"]})));
            }
            if low != old {
                s.sampling = Default::default();
                if !low && !s.files.path().is_empty() && s.phase == Phase::Ready {
                    extra.push((id, json!({"op":"list","path":s.files.path()})))
                }
            }
        }
        for (id, m) in extra {
            self.send(id, m)
        }
    }
    fn sampling(&mut self) {
        let id = self.active;
        let side = self.left_visible();
        let dock = self.bottom_visible();
        let low = self.low();
        for (&sid, s) in &mut self.sessions {
            if s.phase != Phase::Ready || low {
                continue;
            }
            let visible = id == sid;
            let mode = if !visible {
                "background"
            } else if s.monitor.managing() {
                if s.monitor.paused() {
                    "background"
                } else {
                    "full"
                }
            } else if dock && s.pane == "processes" && !s.monitor.paused() {
                "full"
            } else if side {
                "summary"
            } else if dock && s.pane == "network" && !s.monitor.paused() {
                "network"
            } else {
                "background"
            };
            let detail = mode == "full" && s.monitor.detailed();
            if s.sampling.0 != mode || s.sampling.1 != detail {
                if s.sampling.0 == "full" && mode != "full" {
                    s.monitor.compact()
                }
                s.sampling = (mode.to_owned(), detail);
                let _ = self
                    .tx
                    .send(json!({"op":"processView","id":sid,"monitor":mode,"enabled":detail}));
            }
        }
    }
    fn pane(&mut self, pane: String) {
        self.panel = None;
        if let Some(s) = self.sessions.get_mut(&self.active) {
            s.pane = pane;
            self.dock = true;
            self.full = false;
            s.commands.set_path(s.files.path());
        }
        self.term_focus = false;
    }
    fn valid_line(line: &str) -> bool {
        !line
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    }
    fn execute(&mut self, id: u64, line: &str, record: bool) {
        if line.trim().is_empty() {
            return;
        }
        if !Self::valid_line(line) {
            return self.notify(tr("仅支持单行命令", "Enter a single-line command"));
        }
        let follow = self.bottom_visible()
            && id == self.active
            && line.split_whitespace().next() == Some("cd");
        let Some(s) = self.sessions.get_mut(&id) else {
            return;
        };
        if s.phase != Phase::Ready {
            return self.notify(tr("会话未连接", "Not connected"));
        }
        if s.term.alternate() {
            return self.notify(tr("请先退出全屏程序", "Exit the full-screen program first"));
        }
        self.checking = None;
        let token = s.files.command_started(follow && s.pane == "files");
        s.term.submit();
        let mut cmd = if record {
            json!({"op":"command","command":line})
        } else {
            json!({"op":"input","data":format!("{line}\r")})
        };
        if let Some(token) = token {
            cmd["follow"] = json!(token);
        }
        self.send(id, cmd);
        self.panel = None;
        self.focus_terminal();
    }
    fn paste(&mut self, id: u64, text: &str) {
        if let Some(s) = self.sessions.get_mut(&id)
            && s.phase == Phase::Ready
        {
            let out = s.term.paste(text);
            self.dispatch(id, out);
            self.focus_terminal()
        }
    }
    fn dispatch(&mut self, id: u64, out: Vec<Value>) {
        for mut cmd in out {
            match cmd["op"].as_str().unwrap_or_default() {
                "openTerminal" => self.open_plugin_terminal(id, &cmd),
                "toast" => self.notify(val(&cmd, "text")),
                "exportPreview" => {
                    if id == self.active
                        && !self.exporting
                        && let Some(snapshot) =
                            self.current().and_then(|s| s.files.export_preview())
                    {
                        self.exporting = true;
                        self.tasks
                            .push(Task::perform(snapshot.run(), Msg::PreviewExported));
                    }
                }
                "fileFocus" | "fileScroll" if id != self.active => {}
                "tree" if self.low() => {}
                "fileFocus" => {
                    let name = widget::Id::from(val(&cmd, "widget"));
                    self.focus("dismiss-focus");
                    self.tasks.push(operation::focus(name.clone()));
                    if cmd["select"] == true {
                        self.tasks.push(operation::select_all(name));
                    }
                }
                "fileScroll" => self.tasks.push(operation::scroll_to(
                    widget::Id::from(val(&cmd, "widget")),
                    widget::scrollable::AbsoluteOffset {
                        x: (cmd["verticalOnly"] != true).then_some(0.),
                        y: Some(cmd["y"].as_f64().unwrap_or(0.) as f32),
                    },
                )),
                "showTransfers" if id == self.active => self.panel = Some(Panel::Transfers),
                "showTransfers" => {}
                "previewStream" => {
                    if id == self.active
                        && self.bottom_visible()
                        && let Some(s) = self.sessions.get_mut(&id)
                        && s.phase == Phase::Ready
                    {
                        cmd["op"] = json!("componentStream");
                        let events = s.files.preview_stream(cmd);
                        self.dispatch(id, events);
                    }
                }
                "previewLog" if id == self.active && !self.low() => {
                    if let Some(s) = self.sessions.get_mut(&id)
                        && s.phase == Phase::Ready
                    {
                        let events = s.files.preview_log(val(&cmd, "path"));
                        self.dispatch(id, events);
                    }
                }
                "previewLog" => {}
                "openPane" if id == 0 || id == self.active => self.pane(val(&cmd, "pane")),
                "openPane" => {}
                "mergeOptions" => self.merge_options(&cmd["options"], Some(id)),
                "terminalCd" => {
                    let path = val(&cmd, "path");
                    if id != self.active {
                        continue;
                    }
                    if !Self::valid_line(&path)
                        || !(path == "/" || crate::files::remote_path(&path))
                    {
                        self.notify(tr("目录路径无效", "Invalid folder path"));
                        continue;
                    }
                    let Some(s) = self.sessions.get_mut(&id) else {
                        continue;
                    };
                    if s.phase != Phase::Ready || s.term.busy() {
                        self.notify(tr("请等待终端空闲", "Wait for the shell prompt"));
                        continue;
                    }
                    // Readline: move to the end before killing the entire draft.
                    let data = format!("\x05\x15cd {}\r", commands::quote(&path));
                    if data.len() > 4096 {
                        self.notify(tr("目录路径过长", "Folder path too long"));
                        continue;
                    }
                    s.line.clear();
                    s.files.command_started(false);
                    s.term.submit();
                    self.send(id, json!({"op":"input","data":data}));
                    self.panel = None;
                    self.focus_terminal();
                }
                "execute" => self.execute(id, &val(&cmd, "text"), cmd["record"] == true),
                "fill" => {
                    if let Some(s) = self.sessions.get_mut(&id) {
                        s.line = val(&cmd, "text");
                        self.panel = None;
                        self.focus("command")
                    }
                }
                "closePanel" => {
                    self.panel = None;
                    self.focus_terminal()
                }
                "component"
                    if self
                        .sessions
                        .get(&id)
                        .is_some_and(|s| s.phase == Phase::Closed) =>
                {
                    let response = json!({"type":"component","tool":cmd["tool"],"action":cmd["action"],
                        "ok":false,"items":[],"text":Phase::Closed.label()});
                    self.plugins.receive(id, &response);
                }
                "input" | "resize"
                    if self
                        .sessions
                        .get(&id)
                        .is_none_or(|s| s.phase != Phase::Ready) => {}
                "input" => {
                    self.checking = None;
                    self.send(id, cmd)
                }
                _ => self.send(id, cmd),
            }
        }
    }

    fn receive(&mut self, m: Value) {
        let id = m["id"].as_u64().unwrap_or(0);
        let kind = m["type"].as_str().unwrap_or_default();
        let mut out = vec![];
        if matches!(kind, "init" | "profiles" | "savedPasswords") {
            if let Ok(profiles) = serde_json::from_value(m["profiles"].clone()) {
                self.profiles = profiles;
                // Keep the saved order inside each group. Empty groups come last.
                self.profiles.sort_by(|a, b| {
                    (a.group.is_empty(), &a.group).cmp(&(b.group.is_empty(), &b.group))
                });
            }
            if let Some(data) = m.get("savedPasswords") {
                self.init["savedPasswords"] = data.clone();
            }
            if kind == "profiles" {
                self.panel = None;
            }
        }
        match kind {
            "frpTools" => self.init["frpTools"] = m["frpTools"].clone(),
            "frpPresets" => {
                if let Some(key) = m["key"].as_str() {
                    self.init["frpPresets"][key] = m["items"].clone();
                    for session in self.sessions.values_mut().filter(|s| s.key == key) {
                        session.frp.presets_changed(&m["items"]);
                    }
                }
            }
            "frpPaths" => {
                if let Ok(paths) =
                    serde_json::from_value::<crate::store::FrpPaths>(m["paths"].clone())
                {
                    for (&sid, session) in &mut self.sessions {
                        if m["key"] == session.key {
                            session.frp.paths_changed(paths.clone(), sid == id);
                        }
                    }
                }
            }
            "init" => {
                Language::from_code(m["options"]["language"].as_str()).activate();
                out.extend(self.plugins.receive(0, &m));
                self.init = m;
                for k in ["options", "commands", "groups", "notes"] {
                    if !self.init[k].is_object() {
                        self.init[k] = json!({});
                    }
                }
            }
            "shutdownReady" => self.tasks.push(iced::exit()),
            "updateExitReady" | "updateExitFailed" => {
                self.finish_update_exit(&m, crate::update::launch)
            }
            "flushFailed" => self.ask(Prompt::Flush(val(&m, "text"))),
            "downloads" => {
                self.init["downloadPath"] = m["downloadPath"].clone();
                self.init["customDownload"] = m["customDownload"].clone();
            }
            "key" => {
                if let Some(request) = self.login.key_request
                    && m["request"].as_u64() == Some(request)
                    && matches!(self.prompt, Some(Prompt::Login))
                    && self.login.auth_method == AuthMethod::PrivateKey
                {
                    self.login.key_request = None;
                    self.login.key_path = val(&m, "path");
                }
            }
            "notice" => {
                if m["op"] == "options"
                    && let Some(keep) = m["keep"].as_bool()
                {
                    self.init["options"]["keep"] = json!(keep);
                }
                self.notify(val(&m, "text"));
            }
            "component"
                if self
                    .sessions
                    .get(&id)
                    .is_none_or(|s| s.phase == Phase::Closed) => {}
            "saved" | "savedCopy" | "fileError" if m["blockEdit"].is_u64() => {
                out.extend(self.plugins.receive(id, &m))
            }
            "pluginDirectory" | "localPlugin" | "component" => {
                out.extend(self.plugins.receive(id, &m))
            }
            "historyEntry" | "historyCleared" | "groups" | "groupsError" => {
                let key = val(&m, "key");
                if kind == "historyEntry" {
                    let entries = &mut self.init["commands"][&key];
                    if !entries.is_array() {
                        *entries = json!([]);
                    }
                    let arr = entries.as_array_mut().unwrap();
                    arr.retain(|v| v != &m["command"]);
                    arr.insert(0, m["command"].clone());
                    arr.truncate(200);
                } else if kind == "historyCleared" {
                    self.init["commands"][&key] = json!([]);
                } else if matches!(kind, "groups" | "groupsError") && m["groups"].is_array() {
                    self.init["groups"][&key] = m["groups"].clone();
                }
                for s in self.sessions.values_mut() {
                    out.extend(s.commands.receive(&m));
                }
            }
            "directoryBookmarks" => {
                let key = val(&m, "key");
                self.init["directoryBookmarks"][&key] = m["paths"].clone();
                self.init["bookmarkNames"][&key] = m["names"].clone();
                for s in self.sessions.values_mut().filter(|s| s.key == key) {
                    s.files.set_bookmarks(&m["paths"]);
                    s.files.bookmark_names = m["names"].clone();
                }
            }
            "processNote" | "noteError" => {
                if kind == "processNote" {
                    let key = val(&m, "key");
                    self.init["notes"][key] = m["note"].clone();
                }
                for s in self.sessions.values_mut() {
                    out.extend(s.monitor.receive(&m));
                }
            }
            // A dropped connection may still have events queued on the UI thread.
            _ if self
                .sessions
                .get(&id)
                .is_none_or(|s| s.phase == Phase::Closed) => {}
            "hostKey" | "needSecret" if self.sessions[&id].retry.attempt > 0 => {
                // Never pop up a password or trust prompt from a background retry.
                let reason = if kind == "hostKey" {
                    tr(
                        "需核对主机指纹，请手动重连",
                        "Reconnect manually to verify the host key",
                    )
                } else {
                    tr(
                        "需要登录凭据，请手动重连",
                        "Reconnect manually to enter credentials",
                    )
                };
                self.receive(json!({"type":"closed","id":id,"text":reason}));
            }
            "hostKey" => self.ask(Prompt::Trust(id, m)),
            "processStop" => {
                let s = self.sessions.get_mut(&id).unwrap();
                out.extend(s.monitor.receive(&m));
                let notice = format!(
                    "{} · PID {} · {}",
                    s.profile.name,
                    m["pid"],
                    val(&m, "text")
                );
                self.notify(notice);
            }
            "needSecret" => self.ask(Prompt::Password(
                id,
                val(&m, "reason")
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(272)
                    .collect(),
            )),
            "terminalReady" | "terminalData" | "terminalClosed" => {
                out = self.plugin_terminal_event(id, kind, &m);
            }
            "paste"
                if id == self.active
                    && self.prompt.is_none()
                    && self.panel.is_none()
                    && self.plugin_terminal.is_none() =>
            {
                let data = val(&m, "text");
                if data
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                {
                    self.ask(Prompt::Paste(id, data));
                } else {
                    self.paste(id, &data)
                }
            }
            "foreground" => {
                if let Some((target, waiting, _, probe)) = &mut self.checking
                    && m["probe"].as_u64() == Some(*probe)
                    && waiting.contains(&id)
                {
                    waiting.retain(|i| *i != id);
                    let busy = m["running"] != false;
                    if busy || waiting.is_empty() {
                        let target = *target;
                        self.confirm_close(target, busy)
                    }
                }
            }
            _ => {
                let low = self.low();
                let s = self.sessions.get_mut(&id).unwrap();
                match kind {
                    "frp" if s.phase == Phase::Ready => out.extend(s.frp.receive(&m)),
                    "cdOrigin" | "cdTarget" if low => {}
                    "streamData" => out.extend(s.files.receive(&m)),
                    "output" => {
                        out.extend(terminal_output(&mut s.term, &m));
                        if m["ack"] == true {
                            out.push(json!({"op":"ack"}))
                        }
                        if !s.term.busy() && !low {
                            out.extend(s.files.shell_prompt());
                        }
                    }
                    "ready" => {
                        if let Ok(paths) = serde_json::from_value(m["frpPaths"].clone()) {
                            s.frp.paths_changed(paths, true);
                        }
                        if let Some(address) = m["peer"].as_str() {
                            s.peer = address.to_owned();
                        }
                        s.phase = Phase::Ready;
                        let manual = s.retry.attempt == 0;
                        s.retry.ready_since = Some(Instant::now());
                        out.extend(s.transfers.receive(&m));
                        let (cols, rows) = s.term.size();
                        out.push(json!({"op":"resize","cols":cols,"rows":rows}));
                        if manual && id == self.active && self.prompt.is_none() {
                            self.focus_terminal();
                        }
                    }
                    "closed" => {
                        let reconnect = m["networkLost"] == true
                            && (s.phase == Phase::Ready || s.retry.attempt > 0);
                        s.frp.disconnected();
                        s.phase = Phase::Closed;
                        // Keep focus on a disconnected tab. Never send the
                        // user's next keystrokes to the surviving connection.
                        if self.split.is_some_and(|pair| pair.contains(&id)) {
                            self.split = None;
                        }
                        if self
                            .plugin_terminal
                            .as_ref()
                            .is_some_and(|t| t.session == id)
                        {
                            self.plugin_terminal = None;
                        }
                        out.extend(s.monitor.receive(&m));
                        self.plugins.disconnected(id);
                        s.error = val(&m, "text")
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(500)
                            .collect();
                        s.monitor.compact();
                        out.extend(s.transfers.receive(&m));
                        out.extend(s.files.receive(&m));
                        if reconnect {
                            self.schedule_retry(id);
                        }
                        self.send(id, json!({"op":"close"}));
                        self.prompts.retain(|p| p.session() != Some(id));
                        if self.prompt.as_ref().and_then(Prompt::session) == Some(id) {
                            self.prompt = None;
                            self.login = Login::default();
                            self.next_prompt();
                        }
                    }
                    "metrics" | "lightMetrics" | "metricsError" => {
                        if kind == "lightMetrics" {
                            s.light = format!("{}    {} ms", m["load"], m["latency"]);
                        }
                        if s.phase == Phase::Ready
                            && m["monitor"]
                                .as_str()
                                .is_none_or(|mode| mode == s.sampling.0 || mode == "low")
                        {
                            out.extend(s.monitor.receive(&m));
                        }
                        if let Some(n) = m.get("frame") {
                            out.push(json!({"op":"ack","frame":n}))
                        }
                    }
                    "transferTask" => {
                        out.extend(s.transfers.receive(&m));
                        if m["state"] == "complete"
                            && m["direction"] == "upload"
                            && m["destination"] == s.files.path()
                            && self.init["options"]["lowLoad"] != true
                        {
                            out.push(json!({"op":"list","path":s.files.path()}));
                        }
                    }
                    _ => {
                        out.extend(s.files.receive(&m));
                        if matches!(kind, "files" | "fileBatch") {
                            s.commands.set_path(s.files.path());
                        }
                    }
                }
            }
        }
        self.dispatch(id, out);
    }
    fn toggle_panel(&mut self, panel: Panel) {
        if self.panel == Some(panel) {
            self.panel = None;
            self.focus_terminal();
            return;
        }
        self.panel = Some(panel);
        self.term_focus = false;
        match panel {
            Panel::Servers => {
                self.filter.clear();
                self.focus("filter");
            }
            Panel::History => {
                if let Some(s) = self.sessions.get_mut(&self.active) {
                    s.commands.update(commands::Msg::ResetQuick);
                }
                self.focus("history-search");
            }
            Panel::Search => self.focus("find"),
            _ => self.focus("dismiss-focus"),
        }
    }
    fn key(&mut self, event: keyboard::Event, captured: bool) {
        use keyboard::{Key, key::Named};
        if self.prompt.is_none()
            && let Some(dialog) = &self.plugin_terminal
        {
            if !captured {
                self.plugin_terminal_action(dialog.id, plugin_terminal::Msg::Key(event));
            }
            return;
        }
        let id = self.active;
        if let keyboard::Event::KeyPressed { key, modifiers, .. } = &event {
            let k = key.as_ref();
            if k == Key::Named(Named::Escape) && (self.prompt.is_some() || self.panel.is_some()) {
                return self.cancel();
            }
            if self.prompt.is_some() {
                if k == Key::Named(Named::Tab) {
                    self.tasks.push(if modifiers.shift() {
                        operation::focus_previous()
                    } else {
                        operation::focus_next()
                    });
                }
                return;
            }
            if self.panel == Some(Panel::History)
                && matches!(k, Key::Named(Named::ArrowDown | Named::ArrowUp))
            {
                let step = if k == Key::Named(Named::ArrowDown) {
                    1
                } else {
                    -1
                };
                if let Some(s) = self.sessions.get_mut(&id) {
                    let out = s.commands.update(commands::Msg::Step(step));
                    self.dispatch(id, out);
                }
                return;
            }
            if self.panel.is_some() {
                return;
            }
            if self.current().is_some_and(|s| s.monitor.overlay_open()) {
                if k == Key::Named(Named::Escape) {
                    self.cancel();
                }
                return;
            }
            let in_file = self.current().is_some_and(|s| s.files.overlay_open());
            if !in_file {
                let chord = modifiers.command() && (modifiers.shift() || cfg!(target_os = "macos"));
                let c = if let Key::Character(v) = k {
                    v.to_ascii_lowercase()
                } else {
                    String::new()
                };
                if chord && c == "o" {
                    return self.toggle_panel(Panel::Servers);
                }
                if self.current().is_none() {
                    return;
                }
                if k == Key::Named(Named::F11) {
                    self.full = !self.full;
                    return;
                }
                if modifiers.alt() && c == "h" {
                    return self.toggle_panel(Panel::History);
                }
                if modifiers.alt() && c == "d" && !self.low() {
                    self.pane("files".into());
                    if let Some(s) = self.sessions.get_mut(&id) {
                        let out = s.files.update(files::Msg::EditPath);
                        self.dispatch(id, out);
                    }
                    return;
                }
                if k == Key::Named(Named::Escape)
                    && !self.term_focus
                    && self.bottom_visible()
                    && let Some(s) = self.sessions.get_mut(&id)
                    && s.pane == "files"
                    && s.files.cancel_path()
                {
                    return;
                }
                if chord && c == "f" {
                    return self.toggle_panel(Panel::Search);
                }
                if self.term_focus && !captured {
                    if modifiers.command()
                        && c == "c"
                        && (chord || self.current().and_then(|s| s.term.selection()).is_some())
                    {
                        return self.copy_selection();
                    }
                    if modifiers.command() && c == "v" {
                        return self.send(id, json!({"op":"paste"}));
                    }
                }
            }
        }
        if self.prompt.is_some() || self.panel.is_some() {
            return;
        }
        let dock = self.bottom_visible();
        if let Some(s) = self.sessions.get_mut(&id) {
            let out = if s.files.overlay_open()
                || (dock
                    && s.pane == "files"
                    && (!self.term_focus || matches!(event, keyboard::Event::ModifiersChanged(_))))
            {
                if captured && !matches!(event, keyboard::Event::ModifiersChanged(_)) {
                    return;
                }
                s.files.key(event)
            } else if !captured
                && self.term_focus
                && s.phase == Phase::Ready
                && !s.monitor.overlay_open()
            {
                s.term.key(event)
            } else {
                vec![]
            };
            self.dispatch(id, out);
        }
    }
    fn copy_selection(&mut self) {
        if let Some(data) = self.current().and_then(|s| s.term.selection()) {
            self.send(0, json!({"op":"copy","text":data}));
        }
    }
    fn tick(&mut self) {
        let now = Instant::now();
        if self.toast.as_ref().is_some_and(|(_, t)| *t <= now) {
            self.toast = None;
        }
        if let Some((target, _, until, _)) = &self.checking {
            if now >= *until {
                self.confirm_close(*target, true)
            }
            return;
        }
        self.retry_due(now);
        let id = self.active;
        let dock = self.readers_visible();
        if let Some(s) = self.sessions.get_mut(&id)
            && dock
            && !s.monitor.overlay_open()
            && s.phase == Phase::Ready
        {
            let cmds = if s.files.overlay_open() {
                s.files.tick()
            } else if s.pane.starts_with("extra-") && s.pane != frp::TAB {
                self.plugins.tick(id, &s.pane)
            } else {
                vec![]
            };
            self.dispatch(id, cmds);
        }
    }
    fn update(&mut self, msg: Msg) -> Task<Msg> {
        // A batch can still contain input or a second submit from a dialog
        // which has already closed and yielded to another session's prompt.
        let msg = match msg {
            Msg::Dialog(id, action) if self.prompt.is_some() && id == self.prompt_id => *action,
            Msg::Dialog(..) => return Task::none(),
            Msg::CommandBar(id, action)
                if id == self.active && self.panel.is_none() && self.prompt.is_none() =>
            {
                *action
            }
            Msg::CommandBar(..) => return Task::none(),
            msg => msg,
        };
        if matches!(self.prompt, Some(Prompt::Prefs))
            && matches!(
                &msg,
                Msg::Submit
                    | Msg::Field(..)
                    | Msg::SetLanguage(_)
                    | Msg::Switch(..)
                    | Msg::Browse(_)
            )
        {
            self.cancel_update_exit();
        }
        if self.prompt.is_some()
            && !matches!(
                &msg,
                Msg::Events(..)
                    | Msg::PreviewExported(_)
                    | Msg::Update(_)
                    | Msg::Tick
                    | Msg::Key(..)
                    | Msg::Resize(..)
                    | Msg::Quit
                    | Msg::Cancel
                    | Msg::Submit
                    | Msg::Field(..)
                    | Msg::Auth(_)
                    | Msg::Marker(_)
                    | Msg::SetLanguage(_)
                    | Msg::Browse(..)
                    | Msg::Switch(
                        Toggle::Save
                            | Toggle::Keep
                            | Toggle::Remember
                            | Toggle::Blink
                            | Toggle::AutoReconnect,
                        _
                    )
            )
        {
            return Task::none();
        }
        let sid = self.active;
        let frp_enabled = self.plugins.frp_enabled();
        if self.prompt.is_none()
            && self.plugin_terminal.is_some()
            && !matches!(
                &msg,
                Msg::PluginTerminal(..)
                    | Msg::Events(..)
                    | Msg::Tick
                    | Msg::Key(..)
                    | Msg::Resize(_)
                    | Msg::Quit
                    | Msg::Cancel
                    | Msg::Tab(_)
                    | Msg::Close(_)
                    | Msg::Plus
                    | Msg::Switch(Toggle::Low, _)
                    | Msg::PreviewExported(_)
                    | Msg::Update(_)
            )
        {
            return Task::none();
        }
        let mut out = Vec::new();
        let plugin_before = self
            .current()
            .filter(|s| self.bottom_visible() && s.pane.starts_with("extra-"))
            .map(|s| s.pane.clone());
        match msg {
            Msg::Update(event) => self.handle_update(event),
            Msg::PreviewExported(notice) => {
                self.exporting = false;
                if let Some(text) = notice {
                    self.notify(text);
                }
            }
            Msg::Events(batch) => {
                for m in Arc::unwrap_or_clone(batch) {
                    self.receive(m)
                }
            }
            Msg::Tick => self.tick(),
            Msg::Key(key, captured) => self.key(key, captured),
            Msg::Quit if self.prompt.is_none() && self.plugin_terminal.is_some() => {
                self.cancel();
            }
            Msg::Quit => {
                if self.prompt.is_some() {
                    self.cancel()
                }
                if self.prompt.is_none() {
                    self.request_close(Close::Quit)
                }
            }
            Msg::Close(id) => self.request_close(Close::Tab(id)),
            Msg::Tab(id) => self.activate(id),
            Msg::Cursor(point) => self.cursor = point,
            Msg::TabAction(id, action) => self.tab_action(id, action),
            Msg::Plus => self.blank(),
            Msg::Quick(i) => {
                if let Some(p) = self.profiles.get(i).cloned() {
                    self.open(p, String::new(), true, false)
                }
            }
            Msg::Reconnect => self.tab_action(sid, TabAction::Connect),
            Msg::New => {
                self.login = Login {
                    port: "22".into(),
                    user: "root".into(),
                    save: true,
                    ..Default::default()
                };
                self.ask(Prompt::Login);
            }
            Msg::Edit(i) => {
                if let Some(p) = self.profiles.get(i).cloned() {
                    self.login = Login {
                        name: p.name.clone(),
                        group: p.group.clone(),
                        marker: p.marker,
                        host: p.host.clone(),
                        port: p.port.to_string(),
                        user: p.user.clone(),
                        auth_method: p.auth_method,
                        key_path: p.key_path.clone(),
                        previous: Some(p),
                        ..Default::default()
                    };
                    self.ask(Prompt::Login);
                }
            }
            Msg::Remove(i) => {
                if let Some(p) = self.profiles.get(i) {
                    self.ask(Prompt::Remove(p.clone()))
                }
            }
            Msg::Forget(i) => {
                if let Some(p) = self.profiles.get(i) {
                    self.send(0, json!({"op":"forgetPassword","profile":p}));
                    self.panel = None;
                }
            }
            Msg::Prefs => {
                self.settings = Settings::from_options(&self.init["options"]);
                self.ask(Prompt::Prefs);
            }
            Msg::SetLanguage(language) => self.settings.language = language,
            Msg::Browse("selectKey") => {
                if matches!(self.prompt, Some(Prompt::Login))
                    && self.login.auth_method == AuthMethod::PrivateKey
                {
                    let request = self.next();
                    self.login.key_request = Some(request);
                    self.send(0, json!({"op":"selectKey","request":request}));
                }
            }
            Msg::Browse(op) => self.send(0, json!({"op":op})),
            Msg::Panel(p) => self.toggle_panel(p),
            Msg::HidePanel => {
                self.panel = None;
                self.focus_terminal();
            }
            Msg::Cancel => self.cancel(),
            Msg::Submit => self.submit(),
            Msg::Field(f, v) => {
                self.error.clear();
                match f {
                    Field::Name => self.login.name = v,
                    Field::Group => self.login.group = v,
                    Field::Host => self.login.host = v,
                    Field::Port => self.login.port = v,
                    Field::User => self.login.user = v,
                    Field::KeyPath => {
                        self.login.key_request = None;
                        self.login.key_path = v;
                    }
                    Field::Secret => self.login.secret = Zeroizing::new(v),
                    Field::Font => self.settings.font = v,
                    Field::Scrollback => self.settings.scrollback = v,
                    Field::Interval => self.settings.interval = v,
                    Field::Limit => self.settings.limit = v,
                    Field::Downloads => self.settings.downloads = v,
                    Field::Retries => self.settings.retries = v,
                }
            }
            Msg::Marker(marker) => self.login.marker = marker,
            Msg::Auth(method) => {
                if matches!(self.prompt, Some(Prompt::Login)) && method != self.login.auth_method {
                    self.login.auth_method = method;
                    self.login.key_request = None;
                    self.login.secret = Zeroizing::default();
                    self.login.remember = false;
                    self.error.clear();
                }
            }
            Msg::Switch(t, b) => match t {
                Toggle::Save => {
                    self.login.save = b;
                    if !b {
                        self.login.remember = false;
                    }
                }
                Toggle::Remember => {
                    self.login.remember = b && self.login.auth_method == AuthMethod::Password;
                    if self.login.remember {
                        self.login.save = true;
                    }
                }
                Toggle::Keep => self.settings.keep = b,
                Toggle::Blink => self.settings.blink = b,
                Toggle::AutoReconnect => self.settings.reconnect = b,
                Toggle::Low => {
                    self.merge_options(&json!({"lowLoad":b}), None);
                    self.panel = None;
                    self.full = false;
                }
                Toggle::Sidebar => self.left = b,
                Toggle::Bottom => {
                    self.dock = b;
                    self.panel = None;
                }
                Toggle::Full => {
                    self.full = b;
                    self.panel = None;
                }
                Toggle::Expand => self.expanded = b,
            },
            Msg::Filter(v) => self.filter = v,
            Msg::FocusLine => {
                self.term_focus = false;
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.files.cancel_click();
                }
            }
            Msg::Line(v) => {
                if let Some(s) = self.sessions.get_mut(&sid) {
                    self.checking = None;
                    self.term_focus = false;
                    s.line = v
                }
            }
            Msg::Execute => {
                if let Some(s) = self.current() {
                    let data = s.line.clone();
                    if !s.term.alternate()
                        && s.phase == Phase::Ready
                        && !data.trim().is_empty()
                        && Self::valid_line(&data)
                    {
                        self.sessions.get_mut(&sid).unwrap().line.clear();
                    }
                    self.execute(sid, &data, true)
                }
            }
            Msg::Copy => self.copy_selection(),
            Msg::Paste => self.send(sid, json!({"op":"paste"})),
            Msg::Bottom => {
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.term.bottom();
                    self.focus_terminal()
                }
            }
            Msg::Search(v) => {
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.search = v
                }
            }
            Msg::Find(prev) => {
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.term.find(&s.search, prev)
                }
            }
            Msg::Pane(p) => self.pane(p),
            Msg::StartDrag(side) => self.drag = Some(side),
            Msg::StopDrag => {
                self.drag = None;
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.files.cancel_click();
                    s.frp.cancel_drag();
                }
            }
            Msg::Resize(sz) => self.size = sz,
            Msg::Drag(point) => match self.drag {
                Some(true) => self.sidebar = point.x.clamp(224., 430.),
                Some(false) => {
                    self.expanded = false;
                    self.bottom = (self.size.height - point.y - 25.)
                        .clamp(155., self.size.height.max(420.) - 225.);
                }
                None => {}
            },
            Msg::PluginTerminal(id, m) => self.plugin_terminal_action(id, m),
            Msg::Terminal(id, m) if sid == id || self.in_split(id) => {
                if matches!(m, terminal::Msg::Commit(_)) && (sid != id || !self.term_focus) {
                    return Task::none();
                }
                if m.focuses() && self.prompt.is_none() {
                    if sid != id {
                        self.activate(id);
                    } else {
                        self.focus_terminal();
                        self.panel = None;
                    }
                }
                let flushed = matches!(m, terminal::Msg::FlushSync) && !self.low();
                if let Some(s) = self.sessions.get_mut(&id) {
                    let mut commands = s.term.update(m);
                    if flushed && !s.term.busy() {
                        commands.extend(s.files.shell_prompt());
                    }
                    // Both panes resize, flush and receive mouse events.
                    self.dispatch(id, commands);
                }
            }
            Msg::Files(id, m) if sid == id => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    if m.focuses() {
                        self.term_focus = false;
                    }
                    let prior = s.files.rename_deadline();
                    out = s.files.update(m);
                    if let Some(at) = s.files.rename_deadline()
                        && Some(at) != prior
                    {
                        self.tasks.push(Task::perform(
                            async move { tokio::time::sleep_until(at.into()).await },
                            move |_| Msg::RenameAfter(id, at),
                        ));
                    }
                }
            }
            Msg::RenameAfter(id, at) if sid == id => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    out = s.files.rename_after(at);
                }
            }
            Msg::Monitor(id, m) if sid == id => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    if !matches!(&m, monitor::Msg::Scroll(_) | monitor::Msg::NetScroll(_)) {
                        self.term_focus = false;
                    }
                    out = s.monitor.update(m)
                }
            }
            Msg::Commands(id, m) if sid == id => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    self.term_focus = false;
                    out = s.commands.update(m)
                }
            }
            Msg::Transfers(id, m) if sid == id => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    self.term_focus = false;
                    out = s.transfers.update(m)
                }
            }
            Msg::Frp(id, m) if sid == id && frp_enabled && self.bottom_visible() => {
                if let Some(s) = self.sessions.get_mut(&id)
                    && s.pane == frp::TAB
                    && s.phase == Phase::Ready
                {
                    self.term_focus = false;
                    out = s.frp.update(m, &s.peer, &self.init["frpTools"]);
                }
            }
            Msg::Plugin(id, m) if sid == id => {
                self.term_focus = false;
                out = self.plugins.update(id, m);
            }
            _ => {}
        }
        self.dispatch(sid, out);
        if !self.prompts.is_empty() {
            self.next_prompt();
        }
        let enabled = self.plugins.frp_enabled();
        let visible = self.readers_visible();
        for (&id, s) in &mut self.sessions {
            if s.phase != Phase::Ready {
                continue;
            }
            if frp_enabled && !enabled {
                s.frp.reset();
                if s.pane == frp::TAB {
                    s.pane = "files".into();
                }
                let _ = self.tx.send(json!({"op":"frp","id":id,"action":"stopAll"}));
            } else if enabled
                && let Some(mut cmd) = s.frp.visibility(
                    visible
                        && id == self.active
                        && s.pane == frp::TAB
                        && !s.monitor.overlay_open()
                        && !s.files.overlay_open(),
                )
            {
                cmd["id"] = id.into();
                let _ = self.tx.send(cmd);
            }
        }
        if let Some(before) = plugin_before
            && (sid != self.active
                || !self.bottom_visible()
                || self.current().is_none_or(|s| s.pane != before))
        {
            if let Some(s) = self.sessions.get_mut(&sid) {
                let events = s.files.pause_stream();
                self.dispatch(sid, events);
            }
            self.plugins.tick(0, "");
        }
        if sid != self.active
            && let Some(s) = self.sessions.get_mut(&sid)
        {
            s.files.cancel_click();
            let commands = s.files.sync_tail(false);
            self.dispatch(sid, commands);
        }
        if let Some(s) = self.sessions.get_mut(&self.active) {
            let active = visible && s.phase == Phase::Ready && !s.monitor.overlay_open();
            if !active || s.pane != "files" || self.term_focus {
                s.files.cancel_click();
            }
            let commands = s.files.sync_tail(active);
            self.dispatch(self.active, commands);
        }
        self.sampling();
        Task::batch(std::mem::take(&mut self.tasks))
    }
}

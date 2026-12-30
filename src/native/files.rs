//! Native SFTP explorer. Each connection owns its selection, cursors and pending writes.
use crate::files::parent;
use crate::i18n::{english, tr};
use iced::{
    Element, Point,
    keyboard::{self, Key, Modifiers, key::Named},
    widget::text_editor,
};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    time::{Duration, Instant},
};

mod dialogs;
mod diff;
mod events;
mod export;
mod highlight;
mod incoming;
mod log;
mod model;
#[cfg(test)]
mod tests;
mod view;
pub(super) use dialogs::Editor;
use dialogs::{Dialog, Preview, SyncState};
use model::{Entry, Folder, Target, basename, display, join, within};

const ROW: f32 = 27.0;
const LIST: &str = "sftp-grid";
const NAME: &str = "sftp-name";
const ADDRESS: &str = "sftp-path";
const PREVIEW: &str = "sftp-preview";
const STREAM_LINES: [u64; 5] = [50, 100, 200, 500, 1000];
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

enum ClickIntent {
    Select,
    Open,
    Rename,
}

struct Click {
    path: String,
    released: Instant,
    rename: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    EditPath,
    Address(String),
    Go,
    Navigate(String),
    ToggleBookmarks,
    NameBookmark(String),
    BookmarkScroll(f32),
    SetBookmark(String, bool),
    History(i32),
    Filter(String),
    Sort(usize),
    Scroll(f32, f32),
    TreeScroll(f32),
    Toggle(String),
    Press(Target),
    PressName(Target),
    Release(Target),
    AbortDrag,
    Hover(Option<String>),
    Context(Target),
    BlankContext,
    Mouse(Point),
    Reset,
    Create(&'static str),
    Action(&'static str),
    EditName(String),
    ApplyName,
    ConfirmMove,
    Mode(String),
    ModeBit(u32),
    ApplyMode,
    Edit(text_editor::Action),
    Save,
    CancelSegment,
    CopyDraft,
    Compare,
    DiffPage(usize),
    Export,
    Discard,
    Preview(&'static str),
    LogQuery(String),
    LogLevel(log::Level),
    StreamLines(u64),
    More,
    Follow,
    PreviewScroll {
        x: f32,
        y: f32,
        rest: f32,
        width: f32,
    },
    PreviewWheel(f32),
    EditSegment,
    EditExternal,
    StopExternal,
    KeepExternal,
    Cancel,
}

impl Msg {
    pub fn focuses(&self) -> bool {
        !matches!(
            self,
            Self::Scroll(..)
                | Self::BookmarkScroll(_)
                | Self::TreeScroll(_)
                | Self::Hover(_)
                | Self::AbortDrag
                | Self::Mouse(_)
                | Self::PreviewScroll { .. }
                | Self::PreviewWheel(..)
        )
    }
}

#[derive(Default)]
pub struct Files {
    path: String,
    address: String,
    editing_path: bool,
    history: VecDeque<String>,
    bookmarks: Vec<String>,
    bookmarks_open: bool,
    pub(super) bookmark_names: Value,
    bookmark_offset: f32,
    pos: usize,
    pending_pos: Option<usize>,
    filter: String,
    list: Vec<Entry>,
    batch: Option<(String, Vec<Entry>)>,
    order: Vec<usize>,
    sort: usize,
    desc: bool,
    selected: HashSet<String>,
    anchor: String,
    current: String,
    modifiers: Modifiers,
    offset: f32,
    tree_offset: f32,
    height: f32,
    expanded: HashSet<String>,
    tree: VecDeque<Folder>,
    tree_index: std::cell::OnceCell<view::TreeIndex>,
    press: Option<(Target, ClickIntent)>,
    hover: Option<String>,
    pointer: Point,
    click: Option<Click>,
    context: Option<Target>,
    blank_context: bool,
    rename: Option<(String, String)>,
    dialog: Option<Dialog>,
    error: String,
    listing_error: String,
    partial: bool,
    token: u64,
    stream_id: u64,
    tail: Option<(u64, u64)>,
    cd_pid: Option<u32>,
    disconnected: bool,
    open_pending: Option<(u64, String)>,
    pending: Option<(&'static str, String)>,
}

fn field<'a>(m: &'a Value, key: &str) -> &'a str {
    m[key].as_str().unwrap_or_default()
}

fn toast(message: impl AsRef<str>) -> Value {
    json!({"op":"toast","text":message.as_ref()})
}

fn skipped_names() -> Value {
    toast(tr(
        "已跳过非 UTF-8 或无效的文件名",
        "Skipped invalid or non-UTF-8 file names.",
    ))
}

fn focus(widget: &str) -> Value {
    json!({"op":"fileFocus","widget":widget,"select":true})
}

fn scroll(widget: &str, y: f32) -> Value {
    json!({"op":"fileScroll","widget":widget,"y":y})
}

impl Files {
    pub fn item_count(&self) -> usize {
        self.order.len()
    }
    pub fn cancel_path(&mut self) -> bool {
        if self.editing_path
            && !self.overlay_open()
            && self.rename.is_none()
            && self.context.is_none()
        {
            self.editing_path = false;
            self.address.clone_from(&self.path);
            true
        } else {
            false
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn set_bookmarks(&mut self, paths: &Value) {
        self.bookmarks = paths
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|p| *p == "/" || crate::files::remote_path(p))
            .take(100)
            .map(str::to_owned)
            .collect();
    }

    fn can_follow(&self) -> bool {
        !self.path.is_empty()
            && !self.disconnected
            && !self.editing_path
            && self.rename.is_none()
            && self.dialog.is_none()
            && self.pending.is_none()
            && self.open_pending.is_none()
            && self.pending_pos.is_none()
            && self.press.is_none()
            && self.context.is_none()
            && !self.blank_context
    }

    pub(super) fn command_started(&mut self, follow: bool) -> Option<u64> {
        self.token = self.token.wrapping_add(1);
        self.cd_pid = None;
        (follow && self.can_follow()).then_some(self.token)
    }

    pub(super) fn shell_prompt(&mut self) -> Option<Value> {
        let pid = self.cd_pid.take()?;
        self.can_follow()
            .then(|| json!({"op":"checkDirectory","pid":pid,"token":self.token,"path":self.path}))
    }

    pub fn dirty(&self) -> bool {
        self.dialog
            .as_ref()
            .and_then(Dialog::editor)
            .is_some_and(|ed| ed.changed || ed.pending)
            || self.external_editing()
    }

    pub fn saving(&self) -> bool {
        self.dialog
            .as_ref()
            .and_then(Dialog::editor)
            .is_some_and(|ed| ed.pending)
            || matches!(&self.dialog,Some(Dialog::Preview(p)) if matches!(p.sync,Some(SyncState::Saving | SyncState::Stopping)))
    }

    pub fn external_editing(&self) -> bool {
        matches!(&self.dialog,Some(Dialog::Preview(p)) if p.sync.is_some())
    }

    pub fn preview_log(&mut self, path: String) -> Vec<Value> {
        if let Some(error) = self.log_blocked() {
            return vec![error];
        }
        self.start_preview(path, "live")
    }

    fn log_blocked(&self) -> Option<Value> {
        if self.overlay_open() || self.moving() || self.open_pending.is_some() {
            return Some(toast(tr(
                "请先关闭当前文件面板",
                "Close the current file panel first.",
            )));
        }
        None
    }

    pub fn preview_stream(&mut self, request: Value) -> Vec<Value> {
        if let Some(error) = self.log_blocked() {
            return vec![error];
        }
        self.start_stream(request)
    }

    fn start_stream(&mut self, mut request: Value) -> Vec<Value> {
        if self.disconnected {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        if request["op"] != "componentStream" || request["action"] != "logs" {
            return vec![];
        }
        let lines = request["lines"]
            .as_u64()
            .or_else(|| field(&request, "lines").parse().ok())
            .filter(|n| STREAM_LINES.contains(n))
            .unwrap_or(200);
        self.stream_id = self.stream_id.wrapping_add(1);
        request["lines"] = json!(lines);
        request["streamId"] = json!(self.stream_id);
        let mut title = field(&request, "tool").to_owned();
        if let Some(initial) = title.get_mut(..1) {
            initial.make_ascii_uppercase();
        }
        title.push_str(" · ");
        title.push_str(field(&request, "name"));
        let mut p = Preview::new(title, self.stream_id, "live");
        p.checked = true;
        p.pending = true;
        p.stream = Some(request.clone());
        let position = p.initial_scroll(self.dialog.as_ref());
        self.dialog = Some(Dialog::Preview(p));
        self.error.clear();
        vec![request, position]
    }

    pub fn pause_stream(&mut self) -> Vec<Value> {
        if let Some(Dialog::Preview(p)) = &mut self.dialog
            && p.stream.is_some()
            && !p.paused
            && !p.failed
        {
            p.paused = true;
            p.pending = false;
            return vec![json!({"op":"stopStream","streamId":p.token})];
        }
        vec![]
    }

    pub fn moving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn overlay_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn following(&self) -> bool {
        matches!(&self.dialog,Some(Dialog::Preview(p)) if p.stream.is_none() && p.mode=="live"&&!p.failed&&!p.paused&&p.sync.is_none())
    }

    pub fn live_interval(&self) -> Option<Duration> {
        match &self.dialog {
            Some(Dialog::Preview(p)) if self.following() && self.tail.is_none() => Some(p.interval),
            _ => None,
        }
    }

    // Reconcile after navigation as well as file events. Only the foreground
    // reader can own a tail process. A new preview always has a fresh token.
    pub fn sync_tail(&mut self, visible: bool) -> Vec<Value> {
        let restore = if let Some(Dialog::Preview(p)) = &mut self.dialog
            && p.mode == "live"
        {
            // Iced recreates the scrollable on tab switches. Its virtualized
            // rows may start well below the top even if the log is now idle.
            let restore = visible && p.restore_on_show && p.offset > 0.;
            p.restore_on_show = !visible;
            restore.then(|| p.scroll_vertical())
        } else {
            None
        };
        let desired = match &self.dialog {
            Some(Dialog::Preview(p))
                if visible && self.following() && p.tail_ready && !p.pending && !p.more =>
            {
                Some(p.token)
            }
            _ => None,
        };
        let mut events = vec![];
        if desired != self.tail.map(|(token, _)| token) {
            if let Some((token, id)) = self.tail.take() {
                events.push(json!({"op":"fileTail","action":"stop","token":token,"streamId":id}));
            }
            if let Some(token) = desired {
                self.stream_id = self.stream_id.wrapping_add(1);
                self.tail = Some((token, self.stream_id));
                events.push(
                    json!({"op":"fileTail","action":"start","token":token,"streamId":self.stream_id}),
                );
            }
        }
        events.extend(restore);
        events
    }

    pub fn dismiss(&mut self) {
        self.bookmarks_open = false;
        self.context = None;
        self.blank_context = false;
        self.rename = None;
        self.cancel_click();
        if let Some(ed) = self.dialog.as_mut().and_then(Dialog::editor_mut)
            && (ed.pending || ed.changed)
        {
            ed.discard = !ed.pending;
            return;
        }
        if let Some(Dialog::Preview(p)) = &mut self.dialog {
            if p.sync.is_some() {
                p.confirm_close = !matches!(p.sync, Some(SyncState::Saving | SyncState::Stopping));
                return;
            }
            if p.edit.take().is_some() {
                self.error.clear();
                return;
            }
        }
        if self.moving() {
            if let Some(Dialog::Move(work)) = &mut self.dialog {
                work.stop = true;
            }
            return;
        }
        self.error.clear();
        self.dialog = None;
    }

    pub fn tick(&mut self) -> Vec<Value> {
        if let Some(Dialog::Preview(p)) = &mut self.dialog
            && p.mode == "live"
            && p.stream.is_none()
            && self.tail.is_none()
            // A timer can fire as a hidden preview becomes visible. Let
            // sync_tail resume it instead of racing a redundant SFTP read.
            && (!p.tail_ready || p.more)
        {
            return p.request(false);
        }
        vec![]
    }

    pub fn key(&mut self, key: keyboard::Event) -> Vec<Value> {
        self.handle_key(key)
    }

    pub fn view(&self) -> Element<'_, Msg> {
        self.browser()
    }

    pub fn overlay(&self) -> Option<Element<'_, Msg>> {
        if self.checking_preview() {
            return None;
        }
        self.modal()
    }

    pub fn checking_preview(&self) -> bool {
        matches!(&self.dialog, Some(Dialog::Preview(p)) if !p.checked && p.pending)
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        self.handle(msg)
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        if m["type"] == "cdOrigin" {
            if m["token"] == self.token && m["path"] == self.path && self.can_follow() {
                self.cd_pid = m["pid"].as_u64().and_then(|id| id.try_into().ok());
            }
            return vec![];
        }
        if m["type"] == "cdTarget" {
            let path = field(m, "path");
            if m["token"] == self.token
                && m["from"] == self.path
                && self.can_follow()
                && path.starts_with('/')
                && path != self.path
            {
                return self.update(Msg::Navigate(path.to_owned()));
            }
            return vec![];
        }
        if matches!(
            field(m, "type"),
            "files" | "tree" | "renamed" | "moved" | "closed"
        ) || (m["type"] == "fileBatch" && m["first"] == true)
            || (m["type"] == "fileError" && m["op"] == "tree")
        {
            self.tree_index.take();
        }
        self.incoming(m)
    }
}

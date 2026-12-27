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
mod events;
mod incoming;
mod model;
#[cfg(test)]
mod tests;
mod view;
use dialogs::{Dialog, Editor, Preview, SyncState};
use model::{Entry, Folder, Target, basename, display, join, within};

const ROW: f32 = 27.0;
const LIST: &str = "sftp-grid";
const NAME: &str = "sftp-name";
const ADDRESS: &str = "sftp-path";
const PREVIEW: &str = "sftp-preview";

#[derive(Debug, Clone)]
pub enum Msg {
    EditPath,
    Address(String),
    Go,
    Navigate(String),
    History(i32),
    Filter(String),
    Sort(usize),
    Scroll(f32, f32),
    TreeScroll(f32),
    Toggle(String),
    Press(Target),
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
    Discard,
    Preview(&'static str),
    More,
    Follow,
    PreviewScroll(f32, f32),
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
                | Self::TreeScroll(_)
                | Self::Hover(_)
                | Self::AbortDrag
                | Self::Mouse(_)
                | Self::PreviewScroll(..)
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
    press: Option<Target>,
    hover: Option<String>,
    pointer: Point,
    click: Option<(String, Instant)>,
    context: Option<Target>,
    blank_context: bool,
    rename: Option<(String, String)>,
    dialog: Option<Dialog>,
    error: String,
    listing_error: String,
    partial: bool,
    token: u64,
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
        if self.overlay_open() || self.moving() || self.open_pending.is_some() {
            return vec![toast(tr(
                "请先关闭当前文件面板",
                "Close the current file panel first.",
            ))];
        }
        self.start_preview(path, "live")
    }

    pub fn moving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn overlay_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn following(&self) -> bool {
        matches!(&self.dialog,Some(Dialog::Preview(p)) if p.mode=="live"&&!p.failed&&!p.paused&&p.sync.is_none())
    }

    pub fn dismiss(&mut self) {
        self.context = None;
        self.blank_context = false;
        self.rename = None;
        self.press = None;
        self.click = None;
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
        {
            return p.poll();
        }
        vec![]
    }

    pub fn catch_up(&mut self, reply: &Value) -> Vec<Value> {
        if let Some(Dialog::Preview(p)) = &mut self.dialog
            && reply["token"] == p.token
            && reply["path"] == p.path
            && reply["mode"] == "live"
            && reply["more"] == true
            && !field(reply, "text").is_empty()
        {
            return p.catch_up();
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

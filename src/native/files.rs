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
use dialogs::{Dialog, Editor, Preview};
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
    CopyDraft,
    Discard,
    Preview(&'static str),
    More,
    Follow,
    PreviewScroll(f32, f32),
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
    disconnected: bool,
    open_pending: Option<String>,
    pending: Option<(&'static str, String)>,
}

fn field<'a>(m: &'a Value, key: &str) -> &'a str {
    m[key].as_str().unwrap_or_default()
}

fn toast(message: impl AsRef<str>) -> Value {
    json!({"op":"toast","text":message.as_ref()})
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

    pub fn dirty(&self) -> bool {
        matches!(self.dialog.as_ref(), Some(Dialog::Editor(ed)) if ed.changed || ed.pending)
    }

    pub fn moving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn overlay_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn following(&self) -> bool {
        matches!(&self.dialog,Some(Dialog::Preview(p)) if p.mode=="live"&&!p.failed&&!p.paused)
    }

    pub fn dismiss(&mut self) {
        self.context = None;
        self.blank_context = false;
        self.rename = None;
        self.press = None;
        self.click = None;
        if let Some(Dialog::Editor(ed)) = &mut self.dialog
            && (ed.pending || ed.changed)
        {
            ed.discard = true;
            return;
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
        self.modal()
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        self.handle(msg)
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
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

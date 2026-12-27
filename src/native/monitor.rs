//! Native process, network and disk views for one SSH session.
mod model;
mod view;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::i18n::tr;
use model::{Field, Frame, Identity, Process, Sort, Table};
use serde::Deserialize;
use serde_json::{Value, json};

const HISTORY: usize = 60;
static NEXT_NOTE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub enum Msg {
    Interface(String),
    Copy(String),
    Volume(String),
    MiniSort(Field),
    Sort(Field),
    Filter(String),
    State(&'static str),
    NetSort(Field),
    NetFilter(String),
    NetScroll(f32),
    Pause,
    Scroll(f32),
    Manage,
    Expand,
    Select(Identity),
    Context(Identity),
    AskStop(Identity),
    ConfirmStop(Identity),
    Edit(String),
    Save,
    Discard,
    Columns(Option<Field>),
    Toggle(Field),
    Hide(Field),
    Reset,
    Close,
}

enum ProcessMenu {
    Actions(Identity),
    Confirm(Identity, String),
}

#[derive(Default)]
struct Charts {
    latency: VecDeque<f64>,
    cpu: VecDeque<f64>,
    memory: VecDeque<f64>,
    traffic: HashMap<String, VecDeque<(f64, f64)>>,
}

fn append<T>(queue: &mut VecDeque<T>, value: T) {
    if queue.len() == HISTORY {
        queue.pop_front();
    }
    queue.push_back(value);
}

impl Charts {
    fn push(&mut self, data: &Frame, selected: &str) {
        append(&mut self.latency, data.latency);
        append(&mut self.cpu, data.cpu);
        append(&mut self.memory, data.memory.percent());
        // Avoid retaining disappeared virtual interfaces indefinitely.
        let mut next = HashMap::new();
        for (i, nic) in data.nets.iter().enumerate() {
            if i >= 256 && nic.name != selected {
                continue;
            }
            let mut samples = self.traffic.remove(&nic.name).unwrap_or_default();
            append(&mut samples, (nic.rx, nic.tx));
            next.insert(nic.name.clone(), samples);
        }
        self.traffic = next;
    }
}

enum MonitorError {
    InvalidData,
    Unavailable,
    Remote(String),
}

impl MonitorError {
    fn message(&self) -> &str {
        match self {
            Self::InvalidData => tr("监控数据格式错误", "Invalid monitoring data"),
            Self::Unavailable => tr("监控暂不可用", "Monitoring unavailable"),
            Self::Remote(message) => message,
        }
    }
}

pub struct Monitor {
    key: String,
    interval: u64,
    low: bool,
    error: Option<MonitorError>,
    live: Arc<Frame>,
    frozen: Option<Arc<Frame>>,
    charts: Charts,
    iface: String,
    mini_sort: Sort,
    mini_order: Vec<usize>,
    network_sort: Sort,
    network_query: String,
    network_order: Vec<usize>,
    network_scroll: f32,
    normal: Table,
    manager: Table,
    managing: bool,
    expanded: bool,
    chooser: Option<Option<Field>>,
    menu: Option<ProcessMenu>,
    stopping: Option<Identity>,
    disconnected: bool,
    selected: Option<Identity>,
    selected_index: Option<usize>,
    notes: HashMap<Identity, String>,
    drafts: HashMap<Identity, String>,
    writing: HashMap<Identity, (u64, String)>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            key: String::new(),
            interval: 2,
            low: false,
            error: None,
            live: Arc::new(Frame {
                summary: true,
                ..Frame::default()
            }),
            frozen: None,
            charts: Charts::default(),
            iface: String::new(),
            mini_sort: Sort::default(),
            mini_order: Vec::new(),
            network_sort: Sort {
                field: "name",
                descending: false,
            },
            network_query: String::new(),
            network_order: Vec::new(),
            network_scroll: 0.,
            normal: Table::new(false),
            manager: Table::new(true),
            managing: false,
            expanded: false,
            chooser: None,
            menu: None,
            stopping: None,
            disconnected: false,
            selected: None,
            selected_index: None,
            notes: HashMap::new(),
            drafts: HashMap::new(),
            writing: HashMap::new(),
        }
    }
}

impl Monitor {
    pub fn configure(&mut self, key: &str, options: &Value, notes: &Value) {
        if self.key != key {
            *self = Self::default();
            self.key = key.into();
        }
        self.interval = options["interval"].as_u64().unwrap_or(2).clamp(1, 30);
        self.low = options["lowLoad"] == true;
        if self.low {
            self.live = Arc::new(Frame {
                summary: true,
                ..Frame::default()
            });
            self.frozen = None;
            self.charts = Charts::default();
            self.selected = None;
            self.selected_index = None;
            self.mini_order.clear();
            self.managing = false;
            self.chooser = None;
            self.menu = None;
            self.error = None;
        }
        if let Some(notes) = notes.as_object() {
            self.notes.clear();
            for (raw, note) in notes {
                if let Some(id) = self.parse_key(raw)
                    && let Some(value) = note.as_str()
                {
                    self.notes.insert(id, value.to_owned());
                }
            }
        }
        self.normal.load(&options["processColumns"], false);
        self.manager.load(&options["managerColumns"], true);
        self.annotate();
        self.sort_interfaces();
        self.refresh();
    }

    pub fn sync_columns(&mut self, changes: &Value) {
        let normal = changes.get("processColumns");
        let manager = changes.get("managerColumns");
        if let Some(cols) = normal {
            self.normal.load(cols, false);
        }
        if let Some(cols) = manager {
            self.manager.load(cols, true);
        }
        if (self.managing && manager.is_some()) || (!self.managing && normal.is_some()) {
            self.refresh();
        }
    }

    fn parse_key(&self, raw: &str) -> Option<Identity> {
        let (key, boot, pid, start) = serde_json::from_str::<(String, u64, u64, u64)>(raw).ok()?;
        (key == self.key).then_some((boot, pid, start))
    }

    fn annotate(&mut self) {
        let notes = &self.notes;
        edit_frames(&mut self.live, &mut self.frozen, |data| {
            for p in &mut data.processes {
                let id = p.identity(data.boot);
                if let Some(note) = notes.get(&id) {
                    p.note.clone_from(note);
                } else {
                    p.note.clear();
                }
            }
        });
    }

    fn frame(&self) -> &Frame {
        self.frozen.as_deref().unwrap_or(&self.live)
    }

    fn rank_mini(&mut self) {
        let rows = self.live.mini();
        let sort = self.mini_sort;
        let order = &mut self.mini_order;
        order.clear();
        order.extend(0..rows.len());
        let compare = |&a: &usize, &b: &usize| rows[a].compare(&rows[b], sort);
        if order.len() > 5 {
            order.select_nth_unstable_by(5, compare);
            order.truncate(5);
        }
        order.sort_unstable_by(compare);
    }

    fn sort_interfaces(&mut self) {
        let data = self.frozen.as_deref().unwrap_or(&self.live);
        let query = self.network_query.trim().to_lowercase();
        self.network_order.clear();
        self.network_order
            .extend(data.nets.iter().enumerate().filter_map(|(index, nic)| {
                (query.is_empty() || nic.name.to_lowercase().contains(&query)).then_some(index)
            }));
        self.network_order
            .sort_unstable_by(|&a, &b| data.nets[a].compare(&data.nets[b], self.network_sort));
    }

    fn active(&self) -> &Table {
        if self.managing {
            &self.manager
        } else {
            &self.normal
        }
    }

    fn table(&mut self) -> &mut Table {
        if self.managing {
            &mut self.manager
        } else {
            &mut self.normal
        }
    }

    pub fn managing(&self) -> bool {
        self.managing
    }
    pub fn dirty(&self) -> bool {
        !self.drafts.is_empty() || !self.writing.is_empty()
    }

    pub fn overlay_open(&self) -> bool {
        self.managing || self.chooser.is_some() || self.menu.is_some()
    }

    pub fn paused(&self) -> bool {
        self.frozen.is_some()
    }

    pub fn detailed(&self) -> bool {
        !self.low && !self.paused() && (self.managing || self.normal.columns.contains(&"cmdline"))
    }

    pub fn compact(&mut self) {
        // A paused table owns its snapshot. Do not deep-clone thousands of
        // processes to trim a second reference to that same frame.
        if !self.live.summary
            && self
                .frozen
                .as_ref()
                .is_none_or(|f| !Arc::ptr_eq(f, &self.live))
        {
            Arc::make_mut(&mut self.live).trim();
            self.rank_mini();
            if !self.paused() {
                self.selected_index = None;
                self.normal.order = Vec::new();
                self.manager.order = Vec::new();
            }
        }
    }

    pub fn dismiss(&mut self) {
        if self.menu.take().is_some() || self.chooser.take().is_some() || !self.managing {
            return;
        }
        self.managing = false;
        self.expanded = false;
        self.selected = None;
        self.selected_index = None;
        self.manager.order = Vec::new();
        self.manager.query.clear();
        self.manager.state = "";
        self.manager.scroll = 0.0;
        self.frozen = None;
        self.sort_interfaces();
        self.refresh();
    }

    fn open_manager(&mut self) {
        let resume = self.frozen.take().is_some();
        self.managing = true;
        if resume {
            self.sort_interfaces();
        }
        // Both tables default to the same CPU ordering. The compact table
        // stays hidden until dismiss() rebuilds it against the latest sample.
        if !resume
            && !self.live.summary
            && self.normal.sort == self.manager.sort
            && self.normal.order.len() == self.live.processes.len()
            && self.manager.query.trim().is_empty()
            && self.manager.state.is_empty()
        {
            self.manager.order = std::mem::take(&mut self.normal.order);
            if self.selected.is_some() {
                self.locate_selected();
            } else {
                self.select_first();
            }
        } else {
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        if !self.managing
            && !self.normal.columns.contains(&"cmdline")
            && (self.live.detailed || self.frozen.as_ref().is_some_and(|f| f.detailed))
        {
            edit_frames(&mut self.live, &mut self.frozen, |data| {
                if data.detailed {
                    data.redact();
                }
            });
        }
        let data = self.frozen.as_ref().unwrap_or(&self.live).clone();
        self.table().rebuild(&data);
        if self.managing {
            if self.selected.is_none() {
                self.select_first();
            } else if self.current().is_none() {
                self.locate_selected();
            }
        }
    }

    fn select_first(&mut self) {
        self.selected_index = self.manager.order.first().copied();
        let data = self.frame();
        self.selected = self
            .selected_index
            .map(|i| data.processes[i].identity(data.boot));
    }

    fn locate_selected(&mut self) {
        let data = self.frame();
        self.selected_index = data
            .processes
            .iter()
            .position(|p| Some(p.identity(data.boot)) == self.selected);
    }

    fn current(&self) -> Option<&Process> {
        let identity = self.selected?;
        let data = self.frame();
        data.processes
            .get(self.selected_index?)
            .filter(|p| p.identity(data.boot) == identity)
    }

    // A right click does not change the note editor's selection. Resolve
    // the target against the current sample, independent of row ordering.
    fn stop_target(&self, (boot, pid, start): Identity) -> Option<&Process> {
        if self.disconnected
            || self.low
            || self.error.is_some()
            || self.stopping.is_some()
            || boot == 0
            || boot != self.live.boot
            || !(2..=i32::MAX as u64).contains(&pid)
            || !(1..u64::MAX).contains(&start)
        {
            return None;
        }
        // The sidebar stays live while the table is paused. A fresh PID
        // always wins, even when its start time rules out the frozen row.
        if let Some(p) = self.live.processes.iter().find(|p| p.pid == pid) {
            return (p.start == Some(start)).then_some(p);
        }
        // Summary samples omit processes outside the sidebar rankings. Keep
        // those frozen rows usable; the server checks start time before TERM.
        let frozen = self.frozen.as_ref()?;
        if !self.live.summary || frozen.boot != boot {
            return None;
        }
        frozen
            .processes
            .iter()
            .find(|p| p.pid == pid && p.start == Some(start))
    }

    fn save(&mut self) -> Option<Value> {
        let id = self.selected?;
        self.save_note(id)
    }

    fn save_note(&mut self, id: Identity) -> Option<Value> {
        let (boot, pid, start) = id;
        if boot == 0 || pid == 0 || start == u64::MAX || self.writing.contains_key(&id) {
            return None;
        }
        let note = self.drafts.get(&id)?.trim().to_owned();
        if self.notes.get(&id).map_or("", String::as_str) == note {
            self.drafts.remove(&id);
            return None;
        }
        self.drafts.insert(id, note.clone());
        let request = NEXT_NOTE.fetch_add(1, Ordering::Relaxed);
        self.writing.insert(id, (request, note.clone()));
        Some(
            json!({"op":"processNote","request":request,"key":json!([self.key,boot,pid,start]).to_string(),"note":note}),
        )
    }

    pub(super) fn save_drafts(&mut self) -> Vec<Value> {
        let ids: Vec<_> = self.drafts.keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| self.save_note(id))
            .collect()
    }

    fn unsaved(&self, except: Option<Identity>) -> Option<Identity> {
        self.drafts
            .keys()
            .copied()
            .filter(|id| Some(*id) != except && !self.writing.contains_key(id))
            .min()
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        match m["type"].as_str().unwrap_or_default() {
            "closed" => {
                self.disconnected = true;
                self.menu = None;
                self.stopping = None;
            }
            "processStop" => {
                if let Some((_, pid, start)) = self.stopping
                    && m["pid"] == pid
                    && m["start"] == start
                {
                    self.stopping = None;
                }
            }
            "metrics" if !self.low => {
                if self.managing && self.paused() {
                    return vec![];
                }
                let Ok(mut data) = Frame::deserialize(&m["data"]) else {
                    self.error = Some(MonitorError::InvalidData);
                    return vec![];
                };
                self.error = None;
                if !data.nets.iter().any(|n| self.iface == n.name) {
                    self.iface = data
                        .nets
                        .iter()
                        .find(|n| n.name != "lo")
                        .or_else(|| data.nets.first())
                        .map(|n| n.name.clone())
                        .unwrap_or_default();
                }
                self.charts.push(&data, &self.iface);
                if !data.summary && !self.notes.is_empty() {
                    for p in &mut data.processes {
                        if let Some(note) = self.notes.get(&p.identity(data.boot)) {
                            p.note.clone_from(note);
                        }
                    }
                }
                self.live = Arc::new(data);
                self.rank_mini();
                if !self.paused() {
                    self.sort_interfaces();
                    self.refresh();
                }
            }
            "metricsError" => {
                self.error = Some(match m["text"].as_str() {
                    Some(message) if !message.is_empty() => {
                        MonitorError::Remote(message.to_owned())
                    }
                    _ => MonitorError::Unavailable,
                });
            }
            "processNote" | "noteError" => {
                if let Some(id) = m["key"].as_str().and_then(|k| self.parse_key(k)) {
                    // A reply is broadcast to all tabs of this server. Only
                    // acknowledge the write from the tab which submitted it.
                    let mine = self
                        .writing
                        .get(&id)
                        .is_some_and(|(request, _)| m["request"].as_u64() == Some(*request));
                    let pending = if mine {
                        self.writing.remove(&id).map(|(_, text)| text)
                    } else {
                        None
                    };
                    if m["type"] == "noteError" {
                        if pending.is_some() {
                            return vec![json!({"op":"toast","text":m["text"]})];
                        }
                    } else if let Some(text) = m["note"].as_str() {
                        if mine && pending.as_ref() == self.drafts.get(&id) {
                            self.drafts.remove(&id);
                        }
                        if text.is_empty() {
                            self.notes.remove(&id);
                        } else {
                            self.notes.insert(id, text.into());
                        }
                        self.annotate();
                        self.refresh();
                        if mine && self.selected != Some(id) {
                            // A newer draft may have been typed before the
                            // previous write completed, then hidden by a filter.
                            return self.save_note(id).into_iter().collect();
                        }
                    }
                }
            }
            _ => {}
        }
        vec![]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        match msg {
            Msg::Copy(text) => return vec![json!({"op":"copy","text":text})],
            Msg::Volume(path) => {
                return vec![
                    json!({"op":"openPane","pane":"files"}),
                    json!({"op":"list","path":path}),
                ];
            }
            Msg::Interface(name) => self.iface = name,
            Msg::MiniSort(field) => {
                self.mini_sort.change(field);
                self.rank_mini();
            }
            Msg::Sort(field) => {
                self.table().sort.change(field);
                self.refresh();
            }
            Msg::Filter(q) => {
                self.table().query = q;
                self.refresh();
                return self.select_match();
            }
            Msg::State(code) => {
                self.table().state = code;
                self.refresh();
                return self.select_match();
            }
            Msg::NetSort(field) => {
                self.network_sort.change(field);
                self.sort_interfaces();
            }
            Msg::NetFilter(q) => {
                self.network_query = q;
                self.sort_interfaces();
            }
            Msg::NetScroll(y) => self.network_scroll = y.max(0.0),
            Msg::Scroll(y) => self.table().scroll = y.max(0.0),
            Msg::Pause => {
                self.menu = None;
                self.frozen = if self.paused() {
                    None
                } else {
                    Some(self.live.clone())
                };
                self.sort_interfaces();
                self.refresh();
            }
            Msg::Manage => {
                if !self.managing {
                    self.selected = self.unsaved(None);
                }
                self.open_manager()
            }
            Msg::Expand => self.expanded = !self.expanded,
            Msg::Context(id) => {
                if !self.low && !self.disconnected && self.chooser.is_none() {
                    self.menu = Some(ProcessMenu::Actions(id));
                }
            }
            Msg::AskStop(id) => {
                if matches!(self.menu, Some(ProcessMenu::Actions(target)) if target == id)
                    && let Some(p) = self.stop_target(id)
                {
                    self.menu = Some(ProcessMenu::Confirm(id, p.command.clone()));
                }
            }
            Msg::ConfirmStop(id) => {
                if let Some(ProcessMenu::Confirm(target, name)) = &self.menu
                    && *target == id
                    && self.stop_target(id).is_some_and(|p| p.command == *name)
                {
                    self.menu = None;
                    self.stopping = Some(id);
                    return vec![json!({"op":"stopProcess","pid":id.1,"start":id.2})];
                }
            }
            Msg::Select(id) => {
                self.menu = None;
                let mut out = Vec::new();
                if self.managing && self.selected != Some(id) {
                    out.extend(self.save());
                }
                self.selected = Some(id);
                if !self.managing {
                    self.open_manager();
                } else {
                    self.locate_selected();
                }
                return out;
            }
            Msg::Edit(raw) => {
                if let Some(id) = self.selected {
                    let note = raw
                        .chars()
                        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                        .take(50)
                        .collect::<String>();
                    if !self.writing.contains_key(&id)
                        && self.notes.get(&id).map_or("", String::as_str) == note
                    {
                        self.drafts.remove(&id);
                    } else {
                        self.drafts.insert(id, note);
                    }
                }
            }
            Msg::Save => return self.save().into_iter().collect(),
            Msg::Discard => {
                if let Some(id) = self.selected
                    && !self.writing.contains_key(&id)
                {
                    self.drafts.remove(&id);
                }
            }
            Msg::Columns(field) => self.chooser = Some(field),
            Msg::Toggle(_) | Msg::Hide(_) | Msg::Reset => {
                let manager = self.managing;
                match msg {
                    Msg::Reset => self.table().reset_columns(manager),
                    Msg::Toggle(field) => self.table().toggle(field),
                    Msg::Hide(field) => {
                        if self.active().columns.contains(&field) {
                            self.table().toggle(field);
                        }
                        self.chooser = None;
                    }
                    _ => unreachable!(),
                }
                self.refresh();
                let option = if manager {
                    "managerColumns"
                } else {
                    "processColumns"
                };
                return vec![
                    json!({"op":"mergeOptions","options":{(option):self.active().columns}}),
                ];
            }
            Msg::Close => {
                let save = if self.chooser.is_none() && self.menu.is_none() {
                    self.save_drafts()
                } else {
                    vec![]
                };
                self.dismiss();
                return save;
            }
        }
        vec![]
    }

    fn select_match(&mut self) -> Vec<Value> {
        if !self.managing {
            return vec![];
        }
        // A deliberate filter can change the selection. A periodic sample cannot.
        if self
            .selected_index
            .is_none_or(|i| !self.manager.order.contains(&i))
        {
            let save = self.save();
            self.select_first();
            return save.into_iter().collect();
        }
        vec![]
    }
}

// Pausing initially points both views at one frame. Avoid cloning every process
// and command line when updating a note or redacting that shared frame.
fn edit_frames(live: &mut Arc<Frame>, frozen: &mut Option<Arc<Frame>>, edit: impl Fn(&mut Frame)) {
    let shared = frozen
        .as_ref()
        .is_some_and(|snapshot| Arc::ptr_eq(snapshot, live));
    if shared {
        *frozen = None;
    }
    if !live.summary {
        edit(Arc::make_mut(live));
    }
    if shared {
        *frozen = Some(live.clone());
    } else if let Some(snapshot) = frozen
        && !snapshot.summary
    {
        edit(Arc::make_mut(snapshot));
    }
}

#[cfg(test)]
mod tests;

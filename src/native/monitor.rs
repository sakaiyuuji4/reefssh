//! Native process, network and disk views for one SSH session.
mod model;
mod view;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use model::{Field, Frame, Identity, Process, Sort, Table};
use serde::Deserialize;
use serde_json::{Value, json};

const HISTORY: usize = 60;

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
    Edit(String),
    Save,
    Columns(Option<Field>),
    Toggle(Field),
    Hide(Field),
    Reset,
    Close,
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

pub struct Monitor {
    key: String,
    interval: u64,
    low: bool,
    error: String,
    live: Arc<Frame>,
    frozen: Option<Arc<Frame>>,
    charts: Charts,
    iface: String,
    mini_sort: Sort,
    network_sort: Sort,
    network_query: String,
    network_order: Vec<usize>,
    network_scroll: f32,
    normal: Table,
    manager: Table,
    managing: bool,
    expanded: bool,
    chooser: Option<Option<Field>>,
    selected: Option<Identity>,
    notes: HashMap<Identity, String>,
    drafts: HashMap<Identity, String>,
    writing: HashMap<Identity, String>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            key: String::new(),
            interval: 2,
            low: false,
            error: String::new(),
            live: Arc::new(Frame {
                summary: true,
                ..Frame::default()
            }),
            frozen: None,
            charts: Charts::default(),
            iface: String::new(),
            mini_sort: Sort::default(),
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
            selected: None,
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
            self.managing = false;
            self.chooser = None;
            self.error.clear();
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

    fn parse_key(&self, raw: &str) -> Option<Identity> {
        let (key, boot, pid, start) = serde_json::from_str::<(String, u64, u64, u64)>(raw).ok()?;
        (key == self.key).then_some((boot, pid, start))
    }

    fn annotate(&mut self) {
        for frame in std::iter::once(&mut self.live).chain(self.frozen.iter_mut()) {
            if frame.summary {
                continue;
            }
            let data = Arc::make_mut(frame);
            for p in &mut data.processes {
                let id = p.identity(data.boot);
                p.note = self.notes.get(&id).cloned().unwrap_or_default();
            }
        }
    }

    fn frame(&self) -> &Frame {
        self.frozen.as_deref().unwrap_or(&self.live)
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
        self.managing || self.chooser.is_some()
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
            if !self.paused() {
                self.normal.order = Vec::new();
                self.manager.order = Vec::new();
            }
        }
    }

    pub fn dismiss(&mut self) {
        if self.chooser.take().is_some() || !self.managing {
            return;
        }
        self.managing = false;
        self.expanded = false;
        self.selected = None;
        self.manager.order = Vec::new();
        self.manager.query.clear();
        self.manager.state = "";
        self.manager.scroll = 0.0;
        self.frozen = None;
        self.sort_interfaces();
        self.refresh();
    }

    fn refresh(&mut self) {
        if !self.managing && !self.normal.columns.contains(&"cmdline") {
            for data in std::iter::once(&mut self.live).chain(self.frozen.iter_mut()) {
                if data.detailed {
                    Arc::make_mut(data).redact();
                }
            }
        }
        let data = self.frozen.as_ref().unwrap_or(&self.live).clone();
        self.table().rebuild(&data);
        if self.managing && self.selected.is_none() {
            self.selected = self
                .manager
                .order
                .first()
                .map(|&i| data.processes[i].identity(data.boot));
        }
    }

    fn current(&self) -> Option<&Process> {
        let identity = self.selected?;
        let data = self.frame();
        data.processes
            .iter()
            .find(|p| p.identity(data.boot) == identity)
    }

    fn save(&mut self) -> Option<Value> {
        let id @ (boot, pid, start) = self.selected?;
        if boot == 0 || pid == 0 || start == u64::MAX || self.writing.contains_key(&id) {
            return None;
        }
        let note = self.drafts.get(&id)?.trim().to_owned();
        if self.notes.get(&id).map_or("", String::as_str) == note {
            self.drafts.remove(&id);
            return None;
        }
        self.drafts.insert(id, note.clone());
        self.writing.insert(id, note.clone());
        Some(
            json!({"op":"processNote","key":json!([self.key,boot,pid,start]).to_string(),"note":note}),
        )
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        match m["type"].as_str().unwrap_or_default() {
            "metrics" if !self.low => {
                if self.managing && self.paused() {
                    return vec![];
                }
                let Ok(mut data) = Frame::deserialize(&m["data"]) else {
                    self.error = "监控数据格式错误".into();
                    return vec![];
                };
                self.error.clear();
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
                if !self.paused() {
                    self.sort_interfaces();
                    self.refresh();
                }
            }
            "metricsError" => self.error = m["text"].as_str().unwrap_or("监控暂不可用").to_string(),
            "processNote" | "noteError" => {
                if let Some(id) = m["key"].as_str().and_then(|k| self.parse_key(k)) {
                    let pending = self.writing.remove(&id);
                    if m["type"] == "noteError" {
                        if pending.is_some() {
                            return vec![json!({"op":"toast","text":m["text"]})];
                        }
                    } else if let Some(text) = m["note"].as_str() {
                        if pending.as_ref() == self.drafts.get(&id) {
                            self.drafts.remove(&id);
                        }
                        if text.is_empty() {
                            self.notes.remove(&id);
                        } else {
                            self.notes.insert(id, text.into());
                        }
                        self.annotate();
                        self.refresh();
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
            Msg::MiniSort(field) => self.mini_sort.change(field),
            Msg::Sort(field) => {
                self.table().sort.change(field);
                self.refresh();
            }
            Msg::Filter(q) => {
                self.table().query = q;
                self.refresh();
                self.select_match();
            }
            Msg::State(label) => {
                self.table().state = model::STATES
                    .iter()
                    .find(|&&(_, v)| v == label)
                    .map_or("", |&(k, _)| k);
                self.refresh();
                self.select_match();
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
                self.frozen = if self.paused() {
                    None
                } else {
                    Some(self.live.clone())
                };
                self.sort_interfaces();
                self.refresh();
            }
            Msg::Manage => {
                self.managing = true;
                self.frozen = None;
                self.sort_interfaces();
                self.refresh();
            }
            Msg::Expand => self.expanded = !self.expanded,
            Msg::Select(id) => {
                let mut out = Vec::new();
                if self.managing && self.selected != Some(id) {
                    out.extend(self.save());
                }
                self.selected = Some(id);
                if !self.managing {
                    self.managing = true;
                    self.frozen = None;
                    self.sort_interfaces();
                    self.refresh();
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
                    self.drafts.insert(id, note);
                }
            }
            Msg::Save => return self.save().into_iter().collect(),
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
                let save = self.chooser.is_none().then(|| self.save()).flatten();
                self.dismiss();
                return save.into_iter().collect();
            }
        }
        vec![]
    }

    fn select_match(&mut self) {
        if !self.managing {
            return;
        }
        // A deliberate filter can change the selection. A periodic sample cannot.
        let data = self.frame();
        let identity = |&i: &usize| data.processes[i].identity(data.boot);
        if !self
            .manager
            .order
            .iter()
            .any(|i| Some(identity(i)) == self.selected)
        {
            self.selected = self.manager.order.first().map(identity);
        }
    }
}

#[cfg(test)]
mod tests;

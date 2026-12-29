//! Data-only renderer for independently installed API 2 plugins.
use crate::components::{Command, Filter, View};
use crate::i18n::{english, tr};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};

mod blocks;
mod display;
mod edit;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Plugins {
    directory: String,
    catalog: BTreeMap<String, Panel>,
    enabled: Vec<String>,
    hosts: HashMap<u64, (String, u16)>,
    sessions: HashMap<u64, HashMap<String, Board>>,
    restart: bool,
}

struct Panel {
    tool: String,
    name: String,
    title: String,
    view: View,
    // Render the local layout before the first visible-session tick sends "list".
    initial: Board,
}

#[derive(Default)]
struct Board {
    rows: Vec<Value>,
    // Queries search formatted cells, which can vary with the UI language.
    visible: [OnceCell<Vec<usize>>; 2],
    filter_counts: OnceCell<Vec<usize>>,
    header: Value,
    attempted: bool,
    pending: Option<String>,
    requested_scope: Option<String>,
    preferred_name: Option<Value>,
    sampling: Option<usize>,
    error: String,
    notice: String,
    query: String,
    filter: String,
    sort: String,
    descending: bool,
    page: usize,
    selected: usize,
    blocks: Vec<blocks::Block>,
    block: Option<usize>,
    source: bool,
    summary: Option<usize>,
    editor: Option<Editor>,
    draft: Option<edit::Draft>,
    generation: u64,
}

struct Editor {
    index: usize,
    values: Vec<String>,
    params: Value,
    preview: Option<Value>,
    output: Option<String>,
    reviewing: bool,
    wrap: bool,
    page: usize,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Choose,
    Disconnect,
    Enable(String),
    Remove(String),
    Select(String),
    Local(u64, String, Event),
}

#[derive(Debug, Clone)]
pub enum Event {
    Refresh,
    Scope(String),
    Query(String),
    Filter(String),
    Sort(String),
    Page(usize),
    Select(usize),
    Block(Option<usize>),
    EditBlock(usize, usize, u64),
    EditText(iced::widget::text_editor::Action),
    CompareBlock,
    SaveBlock,
    Source(bool),
    Copy,
    CopyId(usize, u64),
    Log(usize, usize, u64),
    Summary(usize),
    Run(usize, Option<usize>, u64),
    Field(usize, String),
    Submit,
    Confirm,
    Stop,
    Cancel,
    Wrap,
    TextPage(usize),
}

const PAGE: usize = 64;
const CARD_PAGE: usize = 24;

fn toast(text: &str) -> Value {
    json!({"op":"toast","text":text})
}

fn scalar(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(scalar).collect::<Vec<_>>().join("  "),
        _ => v.to_string(),
    }
}

fn matches(f: &Filter, row: &Value) -> bool {
    let hit = if f.positive.is_empty() {
        f.values.contains(&scalar(&row[&f.key]))
    } else {
        f.positive
            .iter()
            .any(|k| row[k].as_f64().is_some_and(|n| n > 0.0))
    };
    hit != f.inverse
}

fn available(c: &Command, row: &Value) -> bool {
    c.when.as_ref().is_none_or(|test| matches(test, row))
        && c.bind.values().all(|k| !row[k].is_null())
        && (c.result != "terminal"
            || crate::components::terminal_identity(
                row["id"].as_str().unwrap_or_default(),
                row["name"].as_str().unwrap_or_default(),
            ))
}

fn remote_path<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().filter(|s| {
        s.starts_with('/')
            && s.len() <= 16_384
            && !s.chars().any(char::is_control)
            && !s
                .split('/')
                .skip(1)
                .any(|part| matches!(part, "" | "." | ".."))
            && !matches!(s.split('/').nth(1), Some("proc" | "dev" | "sys"))
    })
}

fn open(pane: &str) -> Value {
    json!({"op":"openPane","pane":pane})
}

impl Plugins {
    pub fn frp_enabled(&self) -> bool {
        self.enabled.iter().any(|key| key == super::frp::TAB)
    }

    pub fn identify(&mut self, id: u64, host: &str, port: u16) {
        self.hosts.insert(id, (host.to_owned(), port));
    }

    pub fn tabs(&self) -> Vec<(String, String)> {
        self.enabled
            .iter()
            .filter_map(|k| {
                if k == super::frp::TAB {
                    Some((k.clone(), "FRP".into()))
                } else {
                    self.catalog.get(k).map(|p| (k.clone(), p.name.clone()))
                }
            })
            .collect()
    }

    pub fn close(&mut self, id: u64) {
        self.sessions.remove(&id);
        self.hosts.remove(&id);
    }

    pub fn disconnected(&mut self, id: u64) {
        let Some(boards) = self.sessions.get_mut(&id) else {
            return;
        };
        for board in boards.values_mut() {
            if let Some(draft) = &mut board.draft {
                draft.editor.pending = false;
                draft.editor.blocked = true;
                board.error = tr(
                    "连接已断开，请重连后核对配置",
                    "Disconnected. Reconnect to verify the configuration.",
                )
                .into();
            }
            board.sampling = None;
            board.requested_scope = None;
            board.preferred_name = None;
            // The worker may stop without replying. Unlock the form but keep its draft.
            if board.pending.take().is_some() {
                board.error = tr(
                    "连接已断开，插件操作结果未知。请在重连后核对。",
                    "Disconnected. Reconnect to check whether the plugin action succeeded.",
                )
                .into();
            }
        }
    }

    pub fn dirty(&self, id: u64) -> bool {
        self.sessions.get(&id).is_some_and(|boards| {
            boards
                .iter()
                .any(|(key, b)| self.catalog.get(key).is_some_and(|p| b.dirty(p)))
        })
    }

    fn save_tabs(&self) -> Value {
        json!({"op":"mergeOptions","options":{"components":self.enabled}})
    }

    pub fn update(&mut self, id: u64, msg: Msg) -> Vec<Value> {
        match msg {
            Msg::Choose | Msg::Disconnect if self.sessions.keys().any(|&sid| self.dirty(sid)) => {
                vec![toast(tr(
                    "先完成或取消插件中的编辑",
                    "Save or cancel your plugin edits first",
                ))]
            }
            Msg::Choose => vec![json!({"op":"choosePlugins"})],
            Msg::Disconnect => vec![json!({"op":"removePlugins"})],
            Msg::Enable(key) if key == super::frp::TAB || self.catalog.contains_key(&key) => {
                if !self.enabled.contains(&key) {
                    if self.enabled.len() >= 24 {
                        return vec![toast(tr(
                            "最多添加 24 个插件标签",
                            "You can open up to 24 plugin tabs",
                        ))];
                    }
                    self.enabled.push(key.clone());
                }
                vec![self.save_tabs(), open(&key)]
            }
            Msg::Remove(key) => {
                if self.catalog.get(&key).is_some_and(|p| {
                    self.sessions
                        .values()
                        .any(|boards| boards.get(&key).is_some_and(|b| b.dirty(p)))
                }) {
                    return vec![toast(tr(
                        "先完成或取消组件中的编辑",
                        "Save or cancel your plugin edits first",
                    ))];
                }
                self.enabled.retain(|k| k != &key);
                for group in self.sessions.values_mut() {
                    // Keep pending requests associated with the original snapshot.
                    if let Some(b) = group.get_mut(&key) {
                        b.editor = None;
                        b.draft = None;
                        b.sampling = None;
                    }
                }
                vec![self.save_tabs(), open("files")]
            }
            Msg::Select(key) if self.enabled.contains(&key) => vec![open(&key)],
            Msg::Local(origin, key, event) if origin == id && self.enabled.contains(&key) => {
                let Some(p) = self.catalog.get(&key) else {
                    return vec![];
                };
                let port = self.hosts.get(&id).map_or(22, |(_, port)| *port);
                let board = self.sessions.entry(id).or_default().entry(key).or_default();
                board.update(p, event, port).into_iter().collect()
            }
            _ => vec![],
        }
    }

    pub fn receive(&mut self, id: u64, m: &Value) -> Vec<Value> {
        match m["type"].as_str().unwrap_or_default() {
            "localPlugin" if id == 0 => {
                let meta = &m["meta"];
                if format!("extra-{}", scalar(&meta["tab"])) == super::frp::TAB {
                    return vec![];
                }
                let Ok(view) = serde_json::from_value::<View>(m["view"].clone()) else {
                    return vec![toast(tr("无法加载插件视图", "Could not load plugin view"))];
                };
                self.catalog.insert(
                    format!("extra-{}", scalar(&meta["tab"])),
                    Panel {
                        tool: scalar(&meta["id"]),
                        name: scalar(&meta["name"]),
                        title: scalar(&meta["title"]),
                        view,
                        initial: Board::default(),
                    },
                );
            }
            "pluginDirectory" if id == 0 => {
                self.directory = scalar(&m["path"]);
                if m["changed"] == true {
                    self.restart = true;
                    self.enabled.clear();
                    self.catalog.clear();
                    self.sessions.clear();
                    return vec![
                        self.save_tabs(),
                        open("files"),
                        toast(tr(
                            "插件目录已更改，请重启应用",
                            "Plugin folder changed. Restart ReefSSH.",
                        )),
                    ];
                }
            }
            "init" if id == 0 => {
                self.enabled.clear();
                for key in m["options"]["components"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(24)
                {
                    if (key == super::frp::TAB || self.catalog.contains_key(key))
                        && !self.enabled.iter().any(|k| k == key)
                    {
                        self.enabled.push(key.into());
                    }
                }
            }
            "component" => {
                if let Some((key, p)) = self.catalog.iter().find(|(_, p)| m["tool"] == p.tool)
                    && let Some(b) = self
                        .sessions
                        .get_mut(&id)
                        .and_then(|boards| boards.get_mut(key))
                {
                    b.receive(p, m);
                }
            }
            "saved" | "savedCopy" | "fileError" if m["blockEdit"].is_u64() => {
                if let Some(boards) = self.sessions.get_mut(&id) {
                    for b in boards.values_mut() {
                        b.finish_edit(m);
                    }
                }
            }
            _ => {}
        }
        vec![]
    }

    pub fn tick(&mut self, id: u64, pane: &str) -> Vec<Value> {
        for (sid, boards) in &mut self.sessions {
            for (key, b) in boards {
                if *sid != id || key != pane {
                    b.sampling = None;
                    if let Some(panel) = self.catalog.get(key)
                        && b.editor
                            .as_ref()
                            .is_some_and(|e| panel.view.commands[e.index].result == "text")
                    {
                        b.editor = None;
                    }
                }
            }
        }
        if id == 0 || !self.enabled.iter().any(|k| k == pane) {
            return vec![];
        }
        let Some(p) = self.catalog.get(pane) else {
            return vec![];
        };
        let board = self
            .sessions
            .entry(id)
            .or_default()
            .entry(pane.to_owned())
            .or_default();
        if board.pending.is_some() || board.draft.is_some() {
            return vec![];
        }
        if !board.attempted {
            let notice = std::mem::take(&mut board.notice);
            let request = board.list(p, None);
            board.notice = notice;
            return vec![request];
        }
        if let Some(index) = board.sampling
            && let Some(c) = p.view.commands.get(index)
        {
            return vec![board.request(p, &c.action, json!({}))];
        }
        vec![]
    }
}

impl Board {
    fn loading(&self) -> bool {
        !self.attempted || self.pending.is_some()
    }

    fn rows_changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.visible = Default::default();
        self.filter_counts.take();
    }

    fn dirty(&self, p: &Panel) -> bool {
        self.draft.as_ref().is_some_and(|d| d.editor.changed)
            || self.editor.as_ref().is_some_and(|ed| {
                let c = &p.view.commands[ed.index];
                c.result != "text"
                    && (ed.preview.is_some()
                        || self.pending.as_deref() == Some(c.action.as_str())
                        || c.fields
                            .iter()
                            .zip(&ed.values)
                            .any(|(field, value)| field.default != *value))
            })
    }

    fn request(&mut self, p: &Panel, action: &str, mut args: Value) -> Value {
        self.pending = Some(action.to_owned());
        self.error.clear();
        self.notice.clear();
        let key = &p.view.selector;
        if !key.is_empty() && args[key].is_null() {
            args[key] = self.header[key].clone();
        }
        self.requested_scope = args[key].as_str().map(str::to_owned);
        args["op"] = json!("component");
        args["tool"] = json!(p.tool);
        args["action"] = json!(action);
        args
    }

    fn list(&mut self, p: &Panel, scope: Option<String>) -> Value {
        self.attempted = true;
        let mut args = json!({});
        if let Some(scope) = scope {
            args[&p.view.selector] = json!(scope);
        }
        self.request(p, "list", args)
    }

    // Only index the selected, already-redacted document. Drawing, changing
    // pages and following child links must not reparse or contact the host.
    fn select_document(&mut self, view: &View, index: usize) {
        self.selected = index;
        self.page = 0;
        self.source = false;
        self.block = None;
        self.blocks = if view.block_icons.is_empty() {
            Vec::new()
        } else {
            self.rows
                .get(index)
                .and_then(|item| item[&view.reader].as_str())
                .and_then(blocks::parse)
                .unwrap_or_default()
        };
    }

    fn document<'a>(&'a self, view: &View) -> Option<&'a str> {
        let text = self.rows.get(self.selected)?[&view.reader].as_str()?;
        if let Some(i) = self.block {
            let block = self.blocks.get(i)?;
            return text.get(block.start..block.end);
        }
        Some(text)
    }

    fn update(&mut self, p: &Panel, event: Event, port: u16) -> Option<Value> {
        let v = &p.view;
        if self.draft.is_some() {
            return self.edit_event(v, event);
        }
        let idle = self.pending.is_none() && self.sampling.is_none();
        match event {
            Event::EditBlock(index, selected, generation)
                if idle
                    && self.attempted
                    && self.editor.is_none()
                    && generation == self.generation
                    && selected == self.selected =>
            {
                return self.begin_edit(v, index);
            }
            Event::Query(s) => {
                self.query = s;
                self.visible = Default::default();
                self.page = 0;
            }
            Event::Filter(s) => {
                self.filter = s;
                self.visible = Default::default();
                self.page = 0;
            }
            Event::Page(i) => self.page = i,
            Event::Sort(key) => {
                self.descending = self.sort == key && !self.descending;
                self.sort = key;
                self.visible = Default::default();
                self.page = 0;
            }
            Event::Refresh if idle && self.editor.is_none() => return Some(self.list(p, None)),
            Event::Scope(s) if idle && !v.selector.is_empty() => {
                if self.header[&v.choices]
                    .as_array()
                    .is_some_and(|choices| choices.iter().any(|q| q == &s))
                {
                    return Some(self.list(p, Some(s)));
                }
            }
            Event::Select(i) if i < self.rows.len() => self.select_document(v, i),
            Event::Block(i) if i.is_none_or(|index| index < self.blocks.len()) => {
                self.page = if i.is_none() {
                    self.block.unwrap_or(0) / CARD_PAGE
                } else {
                    0
                };
                self.block = i;
                self.source = false;
            }
            Event::Source(raw) => {
                self.source = raw;
                self.page = 0;
            }
            Event::Cancel => {
                if !self.dirty(p) || self.pending.is_none() {
                    self.editor = None;
                    self.error.clear();
                }
            }
            Event::Stop => self.sampling = None,
            Event::Summary(i) if i < v.summary.len() => {
                self.summary = (self.summary != Some(i)).then_some(i);
            }
            Event::Log(index, source, generation)
                if generation == self.generation
                    && idle
                    && self.error.is_empty()
                    && self.editor.is_none() =>
            {
                let path = remote_path(self.rows.get(index)?, &v.live_logs.get(source)?.key)?;
                return Some(json!({"op":"previewLog","path":path}));
            }
            Event::CopyId(index, generation) if generation == self.generation => {
                let col = v.columns.iter().find(|c| c.format == "shortId")?;
                let id = self.rows.get(index)?[&col.key].as_str()?;
                return Some(json!({"op":"copy","text":id}));
            }
            Event::Copy => {
                let text = if let Some(editor) = &self.editor {
                    editor.output.as_ref()?
                } else {
                    self.document(v)?
                };
                return Some(json!({"op":"copy","text":text}));
            }
            Event::Wrap => {
                let editor = self.editor.as_mut()?;
                editor.wrap = !editor.wrap;
            }
            Event::TextPage(i) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.page = i;
                } else {
                    self.page = i;
                }
            }
            Event::Run(index, row, revision)
                if idle
                    && self.editor.is_none()
                    && self.error.is_empty()
                    && revision == self.generation =>
            {
                let c = v.commands.get(index)?;
                if !self.attempted || c.row != row.is_some() {
                    return None;
                }
                if c.result == "sample" {
                    self.sampling = Some(index);
                    return Some(self.request(p, &c.action, json!({})));
                }
                let mut params = json!({});
                if let Some(i) = row {
                    let r = self.rows.get(i)?;
                    if !available(c, r) {
                        return None;
                    }
                    for (target, source) in &c.bind {
                        params[target] = r[source].clone();
                    }
                }
                if !v.selector.is_empty() {
                    params[&v.selector] = self.header[&v.selector].clone();
                }
                if c.result == "stream" || c.result == "terminal" {
                    params["op"] = json!(if c.result == "terminal" {
                        "openTerminal"
                    } else {
                        "previewStream"
                    });
                    params["tool"] = json!(p.tool);
                    params["action"] = json!(c.action);
                    if let Some(lines) = c.fields.iter().find(|f| f.key == "lines") {
                        params["lines"] = json!(lines.default);
                    }
                    return Some(params);
                }
                if c.confirm.is_empty() && c.fields.is_empty() && c.result != "text" {
                    return Some(self.request(p, &c.action, params));
                }
                let editor = Editor {
                    index,
                    values: c.fields.iter().map(|f| f.default.clone()).collect(),
                    params,
                    preview: None,
                    output: None,
                    reviewing: c.fields.is_empty(),
                    wrap: true,
                    page: 0,
                };
                self.editor = Some(editor);
                if c.result == "text" {
                    return self.submit(p, port, false);
                }
            }
            Event::Field(i, value) if idle && value.len() <= 1024 => {
                let editor = self.editor.as_mut()?;
                *editor.values.get_mut(i)? = value;
                editor.preview = None;
                editor.reviewing = false;
                editor.output = None;
                self.error.clear();
                if v.commands[editor.index].result == "text" {
                    return self.submit(p, port, false);
                }
            }
            Event::Submit if idle => return self.submit(p, port, false),
            Event::Confirm if idle => return self.submit(p, port, true),
            _ => {}
        }
        None
    }

    fn submit(&mut self, p: &Panel, port: u16, confirm: bool) -> Option<Value> {
        let editor = self.editor.as_mut()?;
        let c = p.view.commands.get(editor.index)?;
        let mut args = editor.params.clone();
        for (f, value) in c.fields.iter().zip(&editor.values) {
            let value = value.trim();
            if value.is_empty() || (!f.choices.is_empty() && !f.choices.iter().any(|s| s == value))
            {
                self.error = if english() {
                    format!("Enter {}", f.title)
                } else {
                    format!("请填写{}", f.title)
                };
                return None;
            }
            args[&f.key] = if f.number {
                let Ok(n) = value.parse::<u16>() else {
                    self.error = if english() {
                        format!("{} must be an integer from 1 to 65535", f.title)
                    } else {
                        format!("{}应为 1 至 65535 的整数", f.title)
                    };
                    return None;
                };
                if n == 0 {
                    self.error = if english() {
                        format!("{} cannot be zero", f.title)
                    } else {
                        format!("{}不能为零", f.title)
                    };
                    return None;
                }
                if f.protect && (n == 22 || n == port) {
                    self.error = tr(
                        "不能修改 SSH 管理端口",
                        "Cannot change the SSH management port",
                    )
                    .into();
                    return None;
                }
                json!(n)
            } else {
                json!(value)
            };
        }
        self.error.clear();
        if !c.confirm.is_empty() {
            if !confirm {
                if !c.preview.is_empty() {
                    return Some(self.request(p, &c.preview, args));
                }
                editor.reviewing = true;
                return None;
            }
            if !editor.reviewing {
                return None;
            }
            if !c.preview.is_empty() {
                args["token"] = editor.preview.as_ref()?["token"].clone();
                self.preferred_name = editor.preview.as_ref().map(|info| info["name"].clone());
                editor.preview = None;
                editor.reviewing = false;
            }
        }
        if c.result == "text" {
            editor.output = None;
        }
        Some(self.request(p, &c.action, args))
    }

    fn receive(&mut self, p: &Panel, m: &Value) {
        let Some(action) = m["action"].as_str() else {
            return;
        };
        if self.pending.as_deref() != Some(action) {
            return;
        }
        self.pending = None;
        if m["ok"] != true {
            self.preferred_name = None;
            self.error = m["text"]
                .as_str()
                .unwrap_or(tr(
                    "读取失败，请核对权限",
                    "Could not read. Check your permissions.",
                ))
                .to_owned();
            self.sampling = None;
            return;
        }
        let Some(items) = m["items"].as_array() else {
            self.error = tr("响应格式无效", "Invalid response format").into();
            self.sampling = None;
            return;
        };
        let first = items.first().unwrap_or(&Value::Null);
        let v = &p.view;
        if action != "list" {
            let Some(c) = v
                .commands
                .iter()
                .find(|c| c.action == action || c.preview == action)
            else {
                return;
            };
            if c.preview == action {
                if let Some(editor) = &mut self.editor {
                    if ["name", "content", "token"]
                        .iter()
                        .all(|k| first[*k].as_str().is_some_and(|s| !s.is_empty()))
                    {
                        editor.preview = Some(first.clone());
                        editor.reviewing = true;
                    } else {
                        self.error = tr("预览无效，请重试", "Invalid preview. Try again.").into();
                    }
                }
                return;
            }
            match c.result.as_str() {
                "text" => {
                    if let Some(editor) = &mut self.editor {
                        if let Some(message) = first["message"].as_str() {
                            editor.output = Some(message.to_owned());
                            editor.page =
                                message.lines().count().saturating_sub(1) / display::TEXT_PAGE;
                        } else {
                            self.error = tr("响应中缺少文本", "Missing text in response").into();
                        }
                    }
                    return;
                }
                "sample" => {
                    if self.sampling.is_some() {
                        if let Some(rows) = first[&v.rows].as_array() {
                            self.merge(v, rows);
                            if !first["note"].is_null() {
                                self.header["note"] = first["note"].clone();
                            }
                        } else {
                            self.error = tr("采样格式无效", "Invalid sample format").into();
                            self.sampling = None;
                        }
                    }
                    return;
                }
                "refresh" | "notice" => {
                    self.notice = scalar(&first["message"]);
                    if c.result == "refresh" {
                        self.attempted = false;
                        self.rows.clear();
                        self.rows_changed();
                        self.select_document(v, 0);
                    }
                    self.editor = None;
                    return;
                }
                _ => {}
            }
        }
        self.editor = None;
        self.page = 0;
        let prior = self
            .preferred_name
            .take()
            .or_else(|| self.rows.get(self.selected).map(|r| r["name"].clone()));
        if v.rows.is_empty() {
            self.rows = items.clone();
        } else if let Some(rows) = first[&v.rows].as_array() {
            if !v.selector.is_empty()
                && (first[&v.selector].as_str().is_none()
                    || self
                        .requested_scope
                        .as_ref()
                        .is_some_and(|expected| first[&v.selector] != *expected))
            {
                self.error = tr(
                    "返回的区域与请求不符，请刷新",
                    "Unexpected zone. Refresh and try again.",
                )
                .into();
                return;
            }
            self.rows = rows.clone();
            self.header = Value::Object(
                first
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| *k != &v.rows)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            );
            self.notice = scalar(&first["message"]);
        } else {
            self.error = tr("列表格式无效", "Invalid list format").into();
            return;
        }
        self.rows_changed();
        let selected = self
            .rows
            .iter()
            .position(|r| prior.as_ref() == Some(&r["name"]))
            .or_else(|| self.rows.iter().position(|r| r["main"] == true))
            .unwrap_or_default();
        self.select_document(v, selected);
    }

    // Periodic responses contain only volatile fields. Keep the approved
    // metadata and static rows from the last user-initiated refresh.
    fn merge(&mut self, v: &View, rows: &[Value]) {
        let mut stored = HashMap::new();
        for r in self.rows.drain(..) {
            stored.insert(scalar(&r[&v.sample_key]), r);
        }
        for r in rows {
            let Some(id) = r[&v.sample_key].as_str() else {
                continue;
            };
            let mut updated = r.clone();
            if let Some(old) = stored.remove(id) {
                for field in &v.preserve {
                    updated[field] = old[field].clone();
                }
            }
            self.rows.push(updated);
        }
        let mut retained = vec![];
        for (id, old) in stored {
            if v.retain.is_empty() || scalar(&old[&v.retain]) != id {
                continue;
            }
            let mut row = json!({});
            for key in &v.preserve {
                row[key] = old[key].clone();
            }
            row[&v.sample_key] = json!(id);
            retained.push(row);
        }
        retained.sort_by(|a, b| a[&v.sample_key].as_str().cmp(&b[&v.sample_key].as_str()));
        self.rows.extend(retained);
        self.rows_changed();
    }
}

#[test]
fn disconnect_keeps_the_plugin_draft_and_allows_cancel() {
    let mut plugins = Plugins::default();
    let key = "extra-unit";
    plugins.receive(
        0,
        &json!({"type":"localPlugin","meta":{"id":"unit","tab":"unit"},
            "view":{"commands":[{"action":"write","result":"notice","fields":[{"key":"name"}]}]}}),
    );
    plugins.update(1, Msg::Enable(key.into()));
    plugins.tick(1, key);
    plugins.tick(2, key);
    let mut reply = json!({"type":"component","tool":"unit","action":"list","ok":true,"items":[]});
    plugins.receive(1, &reply);
    let local = |event| Msg::Local(1, key.into(), event);
    plugins.update(1, local(Event::Run(0, None, 1)));
    plugins.update(1, local(Event::Field(0, "draft".into())));
    let request = plugins.update(1, local(Event::Submit));
    assert_eq!(request[0]["action"], "write");
    plugins.disconnected(1);
    reply["action"] = json!("write");
    plugins.receive(1, &reply);
    let board = &plugins.sessions[&1][key];
    assert!(board.pending.is_none() && !board.error.is_empty());
    assert_eq!(board.editor.as_ref().unwrap().values[0], "draft");
    assert_eq!(plugins.sessions[&2][key].pending.as_deref(), Some("list"));
    assert!(plugins.dirty(1));
    plugins.update(1, local(Event::Cancel));
    assert!(!plugins.dirty(1));
}

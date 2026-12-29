//! Built-in FRP panel. Cards belong to one authenticated session. A reversal
//! must wait for the old pair's shutdown acknowledgement before swapping roles.
use super::{
    icons::icon,
    view::{bold, input_style, primary_style, rails, secondary_style},
};
use crate::i18n::tr;
use crate::store::{FrpPaths, FrpPreset};
use iced::{
    Alignment, Border, Color, Element, Fill, Point, Rectangle, Renderer, Theme, color, mouse,
    widget::{
        button, canvas, column, container, mouse_area, responsive, row, scrollable, space, text,
        text_input, tooltip,
    },
};
use serde_json::{Value, json};

pub const TAB: &str = "extra-reef-frp";
const BLUE: Color = color!(0x126cda);
const GREEN: Color = color!(0x008274);
const DIM: Color = color!(0x647991);
const INK: Color = color!(0x16304c);
const RED: Color = color!(0xbd3c40);
type El<'a> = Element<'a, Msg>;

#[derive(Clone, Debug)]
pub enum Msg {
    Settings,
    Pick(&'static str),
    ServerPath(&'static str, String),
    SwapPaths,
    SavePaths,
    Presets,
    Favorite(FrpPreset, bool),
    StartPresets(Option<FrpPreset>),
    ConfirmPublic(bool),
    Detect,
    Add(bool),
    Direct(bool),
    Local(String),
    Remote(String),
    Submit,
    Cancel,
    Grab(u64),
    Drop(bool),
    Copy(u64, bool),
    Toggle(u64),
    Remove(u64),
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum State {
    Starting,
    Running,
    Stopped,
    Error,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Stop {
    Pause,
    Reverse,
}

struct Card {
    id: u64,
    local: u16,
    remote: u16,
    to_server: bool,
    direct: bool,
    state: State,
    pending: Option<Stop>,
    up: f64,
    down: f64,
    error: String,
}

fn address(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

impl Card {
    fn preset(&self) -> FrpPreset {
        FrpPreset {
            local: self.local,
            remote: self.remote,
            to_server: self.to_server,
            direct: self.direct,
        }
    }

    fn start(&mut self) -> Value {
        self.state = State::Starting;
        self.up = 0.;
        self.down = 0.;
        self.error.clear();
        let mut request = json!({"op":"frp","action":"start","mapping":self.id,"local":self.local,
            "remote":self.remote,"toServer":self.to_server});
        if self.direct {
            request["direct"] = true.into();
        }
        request
    }
    fn stop(&mut self, action: Stop) -> Value {
        self.pending = Some(action);
        self.error.clear();
        json!({"op":"frp","action":"stop","mapping":self.id})
    }
    fn inactive(&self) -> bool {
        matches!(self.state, State::Stopped | State::Error)
    }
    fn stopping(&self) -> bool {
        self.pending.is_some()
    }
    fn endpoint(&self, local: bool, host: &str) -> String {
        if local {
            address("127.0.0.1", self.local)
        } else {
            address(if self.direct { "127.0.0.1" } else { host }, self.remote)
        }
    }
}

#[derive(Default)]
pub struct Panel {
    attempted: bool,
    visible: bool,
    tools: Value,
    settings: bool,
    saved: FrpPaths,
    editing: FrpPaths,
    saving: bool,
    path_error: String,
    error: String,
    presets: Vec<FrpPreset>,
    show_presets: bool,
    pending_presets: Vec<FrpPreset>,
    draft: Option<bool>,
    direct: bool,
    local: String,
    remote: String,
    cards: Vec<Card>,
    next: u64,
    dragging: Option<u64>,
    latency: Option<u64>,
}

impl Panel {
    pub fn visibility(&mut self, visible: bool) -> Option<Value> {
        if !visible {
            self.cancel_drag();
            self.pending_presets.clear();
        }
        if self.visible == visible {
            return None;
        }
        self.visible = visible;
        if !self.attempted && visible {
            self.attempted = true;
            Some(json!({"op":"frp","action":"detect"}))
        } else {
            Some(json!({"op":"frp","action":"observe","visible":visible}))
        }
    }

    fn paths_reversed(&self) -> bool {
        self.editing.frpc.trim().ends_with("/frps") && self.editing.frps.trim().ends_with("/frpc")
    }

    // Check cached state before closing a working mapping. The worker still
    // validates the actual paths and ports when the next pair starts.
    fn check_reverse(&self, card: &Card, local_tools: &Value) -> Result<(), String> {
        let to_server = !card.to_server;
        let (here, there) = if to_server {
            ("frpc", "frps")
        } else {
            ("frps", "frpc")
        };
        if !card.direct && !local_tools[here].is_string() {
            return Err(format!("{} {here}", tr("请先指定本机", "Select local")));
        }
        if !card.direct && self.saved.get(there).is_none() && !self.tools[there].is_string() {
            return Err(if self.tools.is_null() {
                tr("正在检测服务器…", "Detecting server tools…").into()
            } else {
                format!("{} {there}", tr("服务器未找到", "Missing on server"))
            });
        }
        if self.cards.iter().any(|other| {
            other.id != card.id
                && !other.inactive()
                && crate::connection::frp::conflicting_ports(
                    (to_server, card.local, card.remote),
                    (other.to_server, other.local, other.remote),
                )
        }) {
            return Err(tr(
                "换向后端口冲突",
                "Reversing would conflict with another mapping",
            )
            .into());
        }
        Ok(())
    }

    pub fn paths_changed(&mut self, paths: FrpPaths, own: bool) {
        // Another tab with the same SSH account may have saved while we were typing.
        if own || self.editing == self.saved {
            self.editing = paths.clone();
            self.path_error.clear();
        }
        self.saved = paths;
        if own {
            self.saving = false;
        }
    }

    pub fn presets_changed(&mut self, items: &Value) {
        self.pending_presets.clear();
        self.presets.clear();
        if let Some(items) = items.as_array() {
            for item in items.iter().take(FrpPreset::LIMIT) {
                if let Ok(preset) = serde_json::from_value::<FrpPreset>(item.clone())
                    && preset.local != 0
                    && preset.remote != 0
                    && !self.presets.contains(&preset)
                {
                    self.presets.push(preset);
                }
            }
        }
        self.show_presets &= !self.presets.is_empty();
    }

    fn add_card(&mut self, preset: FrpPreset) -> Value {
        self.next += 1;
        let mut card = Card {
            id: self.next,
            local: preset.local,
            remote: preset.remote,
            to_server: preset.to_server,
            direct: preset.direct,
            state: State::Stopped,
            pending: None,
            up: 0.,
            down: 0.,
            error: String::new(),
        };
        let cmd = card.start();
        self.cards.push(card);
        cmd
    }

    fn start_presets(&mut self, items: Vec<FrpPreset>) -> Vec<Value> {
        let mut commands = Vec::new();
        self.error.clear();
        for preset in items {
            if let Some(card) = self.cards.iter_mut().find(|c| c.preset() == preset) {
                if card.inactive() && !card.stopping() {
                    commands.push(card.start());
                }
            } else if self
                .cards
                .iter()
                .any(|c| c.local == preset.local && c.remote == preset.remote)
            {
                self.error = tr(
                    "已跳过方向或模式不同的同端口映射",
                    "Skipped a port pair with a different mode or direction",
                )
                .into();
            } else {
                commands.push(self.add_card(preset));
            }
        }
        self.show_presets = !self.error.is_empty();
        commands
    }

    pub fn reset(&mut self) {
        // The session can still deliver replies for the removed panel.
        *self = Self {
            next: self.next,
            saving: self.saving,
            editing: self.saved.clone(),
            saved: std::mem::take(&mut self.saved),
            presets: std::mem::take(&mut self.presets),
            ..Self::default()
        };
    }
    pub fn dragging(&self) -> bool {
        self.dragging.is_some()
    }
    pub fn cancel_drag(&mut self) {
        self.dragging = None;
    }
    pub fn disconnected(&mut self) {
        self.cancel_drag();
        self.pending_presets.clear();
        self.latency = None;
        self.saving = false;
        for card in &mut self.cards {
            card.state = State::Stopped;
            card.pending = None;
            card.error.clear();
        }
    }
    pub fn receive(&mut self, event: &Value) -> Vec<Value> {
        let state = event["state"].as_str().unwrap_or("");
        match state {
            "saveError" => {
                self.saving = false;
                self.path_error = super::val(event, "error");
            }
            "detected" => {
                self.tools = event["tools"].clone();
                self.error.clear();
            }
            "latency" => self.latency = event["ms"].as_u64(),
            "error" if !event["mapping"].is_u64() => {
                self.error = super::val(event, "error");
                self.tools = json!({});
            }
            _ => {
                let Some(card) = self.cards.iter_mut().find(|c| event["mapping"] == c.id) else {
                    return vec![];
                };
                match state {
                    "running" if card.state == State::Starting => card.state = State::Running,
                    "warning" if card.state == State::Running => {
                        card.error = super::val(event, "error")
                    }
                    "traffic" if card.state == State::Running => {
                        card.up = event["up"].as_f64().unwrap_or_default();
                        card.down = event["down"].as_f64().unwrap_or_default();
                    }
                    "stopped" if card.stopping() => {
                        if card.pending.take() == Some(Stop::Reverse) {
                            card.to_server = !card.to_server;
                            return vec![card.start()];
                        }
                        card.state = State::Stopped;
                    }
                    "stopError" if card.stopping() => {
                        // The stop command never reached the worker. Keep its real state.
                        card.pending = None;
                        card.error = super::val(event, "error");
                    }
                    "error" => {
                        card.pending = None;
                        card.state = State::Error;
                        card.error = super::val(event, "error");
                    }
                    _ => {}
                }
            }
        }
        vec![]
    }

    pub fn update(&mut self, msg: Msg, host: &str, local_tools: &Value) -> Vec<Value> {
        match msg {
            Msg::Presets => {
                self.show_presets = !self.show_presets;
                self.pending_presets.clear();
            }
            Msg::Favorite(preset, save) => {
                if save != self.presets.contains(&preset)
                    && (!save || self.cards.iter().any(|c| c.preset() == preset))
                {
                    return vec![json!({"op":"frpPreset", "preset":preset,"save":save})];
                }
            }
            Msg::StartPresets(selected) => {
                self.pending_presets.clear();
                let items: Vec<_> = self
                    .presets
                    .iter()
                    .copied()
                    .filter(|p| selected.is_none_or(|s| s == *p))
                    .filter(|p| {
                        !self
                            .cards
                            .iter()
                            .any(|c| c.preset() == *p && (!c.inactive() || c.stopping()))
                    })
                    .collect();
                if items.iter().any(|p| p.to_server && !p.direct) {
                    self.pending_presets = items;
                    self.show_presets = true;
                } else {
                    return self.start_presets(items);
                }
            }
            Msg::ConfirmPublic(confirm) => {
                let items = std::mem::take(&mut self.pending_presets);
                if confirm && !items.is_empty() {
                    return self.start_presets(items);
                }
            }
            Msg::Settings => self.settings = !self.settings,
            Msg::Pick(tool) => return vec![json!({"op":"chooseFrp","tool":tool})],
            Msg::ServerPath(role, path) => {
                if !self.saving {
                    self.path_error.clear();
                    match role {
                        "frpc" => self.editing.frpc = path,
                        "frps" => self.editing.frps = path,
                        _ => {}
                    }
                }
            }
            Msg::SwapPaths => {
                if !self.saving && self.paths_reversed() {
                    std::mem::swap(&mut self.editing.frpc, &mut self.editing.frps);
                    self.path_error.clear();
                }
            }
            Msg::SavePaths => {
                if !self.saving && !self.paths_reversed() && self.editing != self.saved {
                    self.saving = true;
                    self.path_error.clear();
                    return vec![json!({"op":"frp","action":"savePaths","paths":self.editing})];
                }
            }
            Msg::Detect => {
                if self.attempted && self.tools.is_null() {
                    return vec![];
                }
                self.attempted = true;
                self.tools = Value::Null;
                self.error.clear();
                return vec![json!({"op":"frp","action":"detect"})];
            }
            Msg::Direct(direct) => self.direct = direct,
            Msg::Add(direction) => {
                self.draft = Some(direction);
                self.local.clear();
                self.remote.clear();
                self.error.clear();
                self.settings = false;
            }
            Msg::Cancel => {
                self.draft = None;
                self.error.clear();
            }
            Msg::Local(value) => self.local = value,
            Msg::Remote(value) => self.remote = value,
            Msg::Submit => {
                let Some(to_server) = self.draft else {
                    return vec![];
                };
                let port = |s: &str| s.trim().parse::<u16>().ok().filter(|n| *n > 0);
                let (Some(local), Some(remote)) = (port(&self.local), port(&self.remote)) else {
                    self.error = tr(
                        "请输入 1–65535 的端口号",
                        "Enter port numbers from 1 to 65535",
                    )
                    .into();
                    return vec![];
                };
                if self
                    .cards
                    .iter()
                    .any(|c| c.local == local && c.remote == remote)
                {
                    self.error = tr(
                        "已有这组端口，可拖动卡片换向",
                        "Ports already listed. Drag the card to reverse.",
                    )
                    .into();
                    return vec![];
                }
                self.draft = None;
                self.error.clear();
                return vec![self.add_card(FrpPreset {
                    local,
                    remote,
                    to_server,
                    direct: self.direct,
                })];
            }
            Msg::Grab(id) => {
                self.dragging = self
                    .cards
                    .iter()
                    .find(|c| c.id == id && !c.stopping())
                    .map(|c| c.id)
            }
            Msg::Drop(direction) => {
                let Some(id) = self.dragging.take() else {
                    return vec![];
                };
                if let Some(index) = self
                    .cards
                    .iter()
                    .position(|c| c.id == id && !c.stopping() && c.to_server != direction)
                {
                    if let Err(error) = self.check_reverse(&self.cards[index], local_tools) {
                        self.error = error;
                        return vec![];
                    }
                    self.error.clear();
                    let card = &mut self.cards[index];
                    if card.inactive() {
                        card.to_server = direction;
                        return vec![card.start()];
                    }
                    return vec![card.stop(Stop::Reverse)];
                }
            }
            Msg::Copy(id, local) => {
                if let Some(card) = self.cards.iter().find(|c| c.id == id) {
                    return vec![json!({"op":"copy","text":card.endpoint(local,host)})];
                }
            }
            Msg::Toggle(id) => {
                if let Some(card) = self.cards.iter_mut().find(|c| c.id == id && !c.stopping()) {
                    return vec![if card.inactive() {
                        card.start()
                    } else {
                        card.stop(Stop::Pause)
                    }];
                }
            }
            Msg::Remove(id) => self.cards.retain(|c| c.id != id || !c.inactive()),
        }
        vec![]
    }
}

struct Arrows {
    running: bool,
    rates: [f64; 2],
}
#[derive(Default)]
struct Motion {
    last: Option<std::time::Instant>,
    progress: [f32; 2],
    unfocused: bool,
    drawn: std::cell::Cell<bool>,
}

// Smaller values round to 0.0 kb/s in the card.
const MIN_VISIBLE_RATE: f64 = 0.05;

impl canvas::Program<Msg> for Arrows {
    type State = Motion;
    fn update(
        &self,
        state: &mut Motion,
        event: &canvas::Event,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<canvas::Action<Msg>> {
        let now = match event {
            canvas::Event::Window(iced::window::Event::Unfocused) => {
                state.unfocused = true;
                state.last = None;
                return None;
            }
            canvas::Event::Window(iced::window::Event::Focused) => {
                state.unfocused = false;
                return Some(canvas::Action::request_redraw());
            }
            canvas::Event::Window(iced::window::Event::RedrawRequested(now)) => now,
            _ => return None,
        };
        if state.unfocused
            || !self.running
            || self.rates.iter().all(|&rate| rate < MIN_VISIBLE_RATE)
        {
            state.last = None;
            return None;
        }
        // A scrollable can deliver redraw events to cards outside its viewport.
        let previous = state.last.replace(*now);
        if !state.drawn.replace(false) && previous.is_some() {
            return None;
        }
        let dt = previous
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().min(0.1))
            .unwrap_or(0.);
        for (i, rate) in self.rates.iter().enumerate() {
            if *rate >= MIN_VISIBLE_RATE {
                let speed = 0.32 + (rate.log10().max(0.) as f32 * 0.22).min(1.2);
                state.progress[i] = (state.progress[i] + speed * dt).fract();
            }
        }
        Some(canvas::Action::request_redraw_at(
            *now + std::time::Duration::from_millis(40),
        ))
    }
    fn draw(
        &self,
        state: &Motion,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        state.drawn.set(true);
        let mut f = canvas::Frame::new(renderer, bounds.size());
        let mid = bounds.width * 0.5;
        let half = (mid - 3.).clamp(0., 73.);
        for (i, (direction, y, tint)) in [(1., 4., BLUE), (-1., 13., GREEN)].into_iter().enumerate()
        {
            let tint = if self.running { tint } else { color!(0x9dabb9) };
            let end = mid + half * direction;
            let path = canvas::Path::new(|p| {
                p.move_to(Point::new(mid - half * direction, y));
                p.line_to(Point::new(end, y));
                p.move_to(Point::new(end - 5. * direction, y - 3.));
                p.line_to(Point::new(end, y));
                p.line_to(Point::new(end - 5. * direction, y + 3.));
            });
            f.stroke(
                &path,
                canvas::Stroke::default().with_width(1.6).with_color(tint),
            );
            if self.running && self.rates[i] >= MIN_VISIBLE_RATE {
                let dot = Point::new(mid + half * direction * (state.progress[i] * 2. - 1.), y);
                f.fill(&canvas::Path::circle(dot, 3.9), tint.scale_alpha(0.18));
                f.fill(&canvas::Path::circle(dot, 2.7), tint);
            }
        }
        vec![f.into_geometry()]
    }
}

fn small<'a>(name: &str, tint: Color, label: impl Into<String>, msg: Option<Msg>) -> El<'a> {
    tooltip(
        button(icon(name, 15, tint))
            .padding([3, 5])
            .style(button::text)
            .on_press_maybe(msg),
        text(label.into()).size(12),
        tooltip::Position::Top,
    )
    .style(container::rounded_box)
    .into()
}

impl Card {
    fn port(&self, here: bool, host: &str) -> El<'static> {
        let port = if here { self.local } else { self.remote };
        column![
            text(port.to_string())
                .font(bold())
                .size(21)
                .color(if self.inactive() { DIM } else { INK }),
            small(
                "Copy",
                if self.inactive() { DIM } else { BLUE },
                format!("{} {}", tr("复制", "Copy"), self.endpoint(here, host)),
                Some(Msg::Copy(self.id, here))
            )
        ]
        .width(72)
        .align_x(Alignment::Center)
        .into()
    }

    fn view(&self, host: &str, latency: Option<u64>, dragging: bool, favorite: bool) -> El<'_> {
        let running = self.state == State::Running && !self.stopping();
        let rate = |n: f64| {
            if running {
                format!("{n:.1} kb/s")
            } else {
                "— kb/s".to_owned()
            }
        };
        let traffic = column![
            text(rate(self.up))
                .color(if running { BLUE } else { DIM })
                .size(11),
            canvas(Arrows {
                running,
                rates: [self.up, self.down]
            })
            .width(Fill)
            .height(17),
            text(rate(self.down))
                .color(if running { GREEN } else { DIM })
                .size(11)
        ]
        .align_x(Alignment::Center)
        .width(Fill);
        let (label, tone) = match (self.pending, self.state) {
            (Some(Stop::Pause), _) => (tr("关闭中", "Stopping"), DIM),
            (Some(Stop::Reverse), _) => (tr("切换中", "Reversing"), BLUE),
            (None, State::Starting) => (tr("启动中", "Starting"), BLUE),
            (None, State::Stopped) => (tr("已暂停", "Paused"), DIM),
            (None, State::Error) => (tr("失败", "Failed"), RED),
            (None, State::Running) => (tr("已连接", "Active"), GREEN),
        };
        let start = self.inactive();
        let time = if running {
            latency
                .map(|v| format!("SSH {v} ms"))
                .unwrap_or_else(|| "SSH —".into())
        } else {
            String::new()
        };
        let mut actions = row![
            text(label).size(12).color(tone),
            text(time).size(11).color(DIM),
            space().width(Fill),
            small(
                "Save",
                if favorite { BLUE } else { DIM },
                if favorite {
                    tr("取消收藏", "Remove favorite")
                } else {
                    tr("收藏映射", "Save favorite")
                },
                (!self.stopping()).then_some(Msg::Favorite(self.preset(), !favorite))
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(5);
        if start {
            actions = actions.push(small(
                "Trash2",
                DIM,
                tr("移除", "Remove"),
                Some(Msg::Remove(self.id)),
            ));
        }
        // Keep the toggle under the pointer even as the remove action appears.
        let actions = actions.push(small(
            if start { "Play" } else { "Pause" },
            if start { DIM } else { BLUE },
            if start {
                tr("启动", "Start")
            } else {
                tr("暂停", "Pause")
            },
            (!self.stopping()).then_some(Msg::Toggle(self.id)),
        ));
        let left = tr("本地", "Local");
        let right = tr("服务器", "Server");
        let tint = if !running {
            DIM
        } else if self.to_server {
            BLUE
        } else {
            GREEN
        };
        let inactive = self.inactive();
        let direction = row![
            text(if self.direct { "SSH" } else { "FRP" })
                .size(11)
                .font(bold())
                .color(tint),
            text(left).size(11).color(tint),
            icon(
                if self.to_server {
                    "ArrowRight"
                } else {
                    "ArrowLeft"
                },
                17,
                tint
            ),
            text(right).size(11).color(tint)
        ]
        .align_y(Alignment::Center)
        .spacing(5);
        let mut card = column![
            actions,
            row![self.port(true, host), traffic, self.port(false, host)]
                .align_y(Alignment::Center)
                .spacing(5),
            container(direction).center_x(Fill)
        ]
        .spacing(1);
        if !self.error.is_empty() {
            card = card.push(text(&self.error).size(12).color(RED));
        }
        mouse_area(container(card).padding([3, 9]).width(Fill).style(move |_| {
            container::Style::default()
                .background(if dragging {
                    color!(0xeaf4ff)
                } else if inactive {
                    color!(0xeff1f4)
                } else {
                    Color::WHITE
                })
                .border(Border::default().rounded(8).width(1).color(if dragging {
                    BLUE
                } else {
                    color!(0xd4e1ef)
                }))
        }))
        .on_press(Msg::Grab(self.id))
        .interaction(if dragging {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::Grab
        })
        .into()
    }
}

impl Panel {
    fn lane(&self, direction: bool, host: &str, height: f32) -> El<'_> {
        let highlight = self
            .dragging
            .and_then(|id| self.cards.iter().find(|c| c.id == id))
            .is_some_and(|c| c.to_server != direction);
        let tint = if direction { BLUE } else { GREEN };
        let label = if direction {
            tr("本地 → 服务器", "Local → Server")
        } else {
            tr("服务器 → 本地", "Server → Local")
        };
        let cards: Vec<_> = self
            .cards
            .iter()
            .filter(|c| c.to_server == direction)
            .collect();
        let head = row![
            text(label).font(bold()).size(13).color(tint),
            text(cards.len().to_string()).color(DIM).size(12),
            space().width(Fill),
            button(
                row![
                    icon("Plus", 14, tint),
                    text(tr("添加映射", "Add")).size(12).color(tint)
                ]
                .spacing(3)
                .align_y(Alignment::Center)
            )
            .style(button::text)
            .padding([2, 6])
            .on_press(Msg::Add(direction))
        ]
        .spacing(7)
        .align_y(Alignment::Center);
        let mut body = column![].spacing(6);
        if cards.is_empty() {
            let hint = if highlight {
                tr("松开后切换方向并启动", "Drop to reverse and start")
            } else if direction {
                tr(
                    "将本机服务映射到服务器",
                    "Forward a local service to the server",
                )
            } else {
                tr(
                    "通过本机回环地址访问服务器服务",
                    "Access a server service on localhost",
                )
            };
            body = body.push(
                container(
                    text(hint)
                        .size(12)
                        .color(if highlight { tint } else { DIM }),
                )
                .center_x(Fill)
                .center_y(59)
                .style(move |_| {
                    container::Style::default()
                        .background(color!(0xf7fafd))
                        .border(
                            Border::default()
                                .rounded(7)
                                .color(if highlight { tint } else { color!(0xdce6f2) })
                                .width(1),
                        )
                }),
            );
        }
        for pair in cards.chunks(2) {
            let mut line = row![].spacing(9);
            for card in pair {
                line = line.push(card.view(
                    host,
                    self.latency,
                    self.dragging == Some(card.id),
                    self.presets.contains(&card.preset()),
                ));
            }
            if pair.len() == 1 {
                line = line.push(space().width(Fill));
            }
            body = body.push(line);
        }
        // Each direction scrolls independently. The other drop target stays
        // within reach even when one direction has many mappings.
        let content = column![
            head,
            container(scrollable(body).style(rails).width(Fill)).max_height(height)
        ]
        .spacing(2);
        mouse_area(
            container(content)
                .width(Fill)
                .padding([1, 6])
                .style(move |_| {
                    container::Style::default()
                        .background(if highlight {
                            color!(0xdfedff)
                        } else {
                            Color::TRANSPARENT
                        })
                        .border(Border::default().rounded(9).width(1).color(if highlight {
                            tint
                        } else {
                            Color::TRANSPARENT
                        }))
                }),
        )
        .on_release(Msg::Drop(direction))
        .into()
    }

    pub fn view<'a>(&'a self, local: &'a Value, host: &'a str) -> El<'a> {
        responsive(move |size| self.layout(local, host, ((size.height - 77.) / 2.).max(94.))).into()
    }

    fn favorites(&self) -> El<'_> {
        if !self.pending_presets.is_empty() {
            let ports = self
                .pending_presets
                .iter()
                .filter(|p| p.to_server && !p.direct)
                .map(|p| p.remote.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            return row![
                text(format!(
                    "{} {ports}",
                    tr("将对外开放服务器端口", "Expose server ports")
                ))
                .size(13)
                .color(RED)
                .width(Fill),
                button(text(tr("取消", "Cancel")).size(12))
                    .style(secondary_style)
                    .on_press(Msg::ConfirmPublic(false)),
                button(text(tr("确认启动", "Confirm start")).size(12))
                    .style(primary_style)
                    .on_press(Msg::ConfirmPublic(true)),
            ]
            .spacing(6)
            .padding([3, 7])
            .align_y(Alignment::Center)
            .into();
        }
        let mut rows = column![].spacing(2);
        let mut any = false;
        for &p in &self.presets {
            let mode = if p.direct { "SSH" } else { "FRP" };
            let local = tr("本地", "Local");
            let remote = if p.to_server && !p.direct {
                tr("服务器（对外）", "Server (public)")
            } else {
                tr("服务器", "Server")
            };
            let active = self
                .cards
                .iter()
                .any(|c| c.preset() == p && (!c.inactive() || c.stopping()));
            any |= !active;
            rows = rows.push(
                row![
                    text(mode).color(BLUE).font(bold()).size(12).width(42),
                    text(format!("{local} {}", p.local)).size(13).width(95),
                    icon(
                        if p.to_server {
                            "ArrowRight"
                        } else {
                            "ArrowLeft"
                        },
                        16,
                        DIM
                    ),
                    text(format!("{remote} {}", p.remote)).size(13).width(Fill),
                    button(
                        text(if active {
                            tr("已添加", "Added")
                        } else {
                            tr("启动", "Start")
                        })
                        .size(12)
                    )
                    .style(secondary_style)
                    .on_press_maybe((!active).then_some(Msg::StartPresets(Some(p)))),
                    small(
                        "Trash2",
                        DIM,
                        tr("取消收藏", "Remove favorite"),
                        Some(Msg::Favorite(p, false))
                    ),
                ]
                .spacing(7)
                .align_y(Alignment::Center),
            );
        }
        row![
            container(scrollable(rows).style(rails))
                .width(Fill)
                .max_height(116),
            button(text(tr("启动收藏", "Start all")).size(12))
                .style(primary_style)
                .on_press_maybe(any.then_some(Msg::StartPresets(None))),
        ]
        .spacing(10)
        .padding([4, 7])
        .into()
    }

    fn layout<'a>(&'a self, local: &'a Value, host: &str, height: f32) -> El<'a> {
        let roles = ["frpc", "frps"];
        let manual = roles
            .iter()
            .filter_map(|&k| self.saved.get(k))
            .collect::<Vec<_>>();
        let summary = if self.tools.is_null() && manual.len() != roles.len() {
            tr("正在检测服务器…", "Detecting server tools…").to_owned()
        } else {
            format!(
                "{} {}/2   ·   {} {}/2",
                tr("本机", "Local"),
                roles.iter().filter(|&&k| local[k].is_string()).count(),
                tr("服务器", "Server"),
                roles
                    .iter()
                    .filter(|&&k| self.saved.get(k).is_some() || self.tools[k].is_string())
                    .count()
            )
        };
        let paths = if self.dragging() {
            tr("拖到另一排切换方向", "Drop in the other row to reverse").to_owned()
        } else if manual.is_empty() && !self.settings {
            tr(
                "TCP  ·  跨排拖动换向",
                "TCP  ·  Drag between rows to reverse",
            )
            .to_owned()
        } else if self.settings {
            String::new()
        } else {
            format!("{}  {}", tr("已保存", "Saved"), manual.join("   ·   "))
        };
        let top = row![
            icon("ArrowRightLeft", 16, BLUE),
            text(summary).size(12).color(DIM),
            small(
                "RefreshCw",
                DIM,
                tr("重新检测", "Detect again"),
                (!self.attempted || !self.tools.is_null()).then_some(Msg::Detect)
            ),
            container(
                text(paths)
                    .size(12)
                    .color(if manual.is_empty() || self.dragging() {
                        DIM
                    } else {
                        GREEN
                    })
                    .wrapping(text::Wrapping::None)
            )
            .width(Fill)
            .clip(true),
            button(
                text(format!(
                    "{} {}",
                    tr("收藏", "Favorites"),
                    self.presets.len()
                ))
                .size(12)
            )
            .style(secondary_style)
            .padding([3, 7])
            .on_press_maybe((!self.presets.is_empty()).then_some(Msg::Presets)),
            button(
                row![
                    icon("Settings", 14, BLUE),
                    text(tr("程序路径", "Tools")).size(12)
                ]
                .spacing(4)
                .align_y(Alignment::Center)
            )
            .style(secondary_style)
            .padding([3, 7])
            .on_press(Msg::Settings)
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let mut area = column![container(top).padding([0, 7])].spacing(2);
        if self.show_presets {
            area = area.push(self.favorites());
        }
        if self.settings {
            for tool in roles {
                let lp = local[tool].as_str().unwrap_or(tr("点击选择", "Choose…"));
                let hint = match self.tools[tool].as_str() {
                    Some(path) => format!("{}  {path}", tr("自动", "Auto")),
                    None if self.tools.is_null() => tr("检测中…", "Detecting…").into(),
                    None => format!("{}  /opt/frp/{tool}", tr("未找到，例如", "Not found, e.g.")),
                };
                area = area.push(
                    row![
                        text(format!("{} {tool}", tr("本机", "Local")))
                            .font(bold())
                            .size(13)
                            .color(INK),
                        button(text(lp).size(12).wrapping(text::Wrapping::None))
                            .style(secondary_style)
                            .width(Fill)
                            .on_press(Msg::Pick(tool)),
                        text(format!("{} {tool}", tr("服务器", "Server")))
                            .font(bold())
                            .size(13)
                            .color(INK),
                        text_input(&hint, self.editing.get(tool).unwrap_or_default())
                            .width(Fill)
                            .size(13)
                            .padding(5)
                            .style(input_style)
                            .on_input_maybe(
                                (!self.saving).then_some(move |value| Msg::ServerPath(tool, value))
                            )
                            .on_submit(Msg::SavePaths),
                    ]
                    .align_y(Alignment::Center)
                    .padding([0, 7])
                    .spacing(8),
                );
            }
            let changed = self.editing != self.saved;
            let reversed = self.paths_reversed();
            let (label, color) = if reversed {
                (
                    tr(
                        "服务器 frpc 和 frps 路径填反了。对调后请点「保存路径」。",
                        "The server paths are reversed. Swap them, then save.",
                    ),
                    RED,
                )
            } else if !self.path_error.is_empty() {
                (self.path_error.as_str(), RED)
            } else if self.saving {
                (tr("正在验证服务器路径…", "Checking server paths…"), DIM)
            } else if !changed && !manual.is_empty() {
                (
                    tr(
                        "已保存到当前 SSH 账号。清空后保存即可恢复自动检测。",
                        "Saved for this SSH account. Clear and save to restore automatic detection.",
                    ),
                    GREEN,
                )
            } else {
                (
                    tr(
                        "填写服务器程序的绝对路径，留空自动检测。保存后对新启动的映射生效。",
                        "Enter absolute server paths or leave blank for auto-detection. Applies to new starts.",
                    ),
                    DIM,
                )
            };
            area = area.push(
                row![
                    text(label).size(12).color(color).width(Fill),
                    button(
                        text(if reversed {
                            tr("对调路径", "Swap paths")
                        } else {
                            tr("保存路径", "Save paths")
                        })
                        .size(12)
                    )
                    .style(primary_style)
                    .padding([4, 10])
                    .on_press_maybe((changed && !self.saving).then_some(if reversed {
                        Msg::SwapPaths
                    } else {
                        Msg::SavePaths
                    }))
                ]
                .align_y(Alignment::Center)
                .padding([2, 7])
                .spacing(6),
            );
        }
        if let Some(direction) = self.draft {
            let hint = if direction {
                tr("本机服务", "Local service")
            } else {
                tr("本地监听", "Local listener")
            };
            let remote = if direction && self.direct {
                tr("服务器本机端口", "Server loopback port")
            } else if direction {
                tr("服务器对外端口", "Public server port")
            } else {
                tr("服务器服务", "Server service")
            };
            area = area.push(
                row![
                    button(text("SSH").size(13))
                        .style(if self.direct {
                            primary_style
                        } else {
                            secondary_style
                        })
                        .on_press(Msg::Direct(true)),
                    button(text("FRP").size(13))
                        .style(if self.direct {
                            secondary_style
                        } else {
                            primary_style
                        })
                        .on_press(Msg::Direct(false)),
                    text_input(hint, &self.local)
                        .size(13)
                        .style(input_style)
                        .on_input(Msg::Local)
                        .on_submit(Msg::Submit),
                    icon(if direction { "ArrowRight" } else { "ArrowLeft" }, 17, BLUE),
                    text_input(remote, &self.remote)
                        .size(13)
                        .style(input_style)
                        .on_input(Msg::Remote)
                        .on_submit(Msg::Submit),
                    button(text(tr("启动", "Start")).size(13))
                        .style(primary_style)
                        .on_press(Msg::Submit),
                    small("X", DIM, tr("取消", "Cancel"), Some(Msg::Cancel))
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .padding([0, 7]),
            );
        }
        if !self.error.is_empty() {
            area = area.push(text(&self.error).size(12).color(RED));
        }
        area = area
            .push(self.lane(true, host, height))
            .push(self.lane(false, host, height));
        scrollable(
            container(area)
                .padding([2, 6])
                .width(Fill)
                .style(|_| container::Style::default().background(color!(0xf1f6fc))),
        )
        .style(rails)
        .height(Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "203.0.113.8";

    fn both_tools() -> Value {
        json!({"frpc":"frpc","frps":"frps"})
    }

    #[test]
    fn frp_saved_paths_survive_detection_reopening_and_failed_edits() {
        let mut panel = Panel::default();
        let stored = FrpPaths {
            frpc: "/opt/自定义/frpc".into(),
            frps: String::new(),
        };
        panel.paths_changed(stored.clone(), true);
        panel.update(Msg::Settings, HOST, &both_tools());
        assert_eq!(panel.editing, stored);
        panel.update(
            Msg::ServerPath("frps", "/bad/frps".into()),
            HOST,
            &both_tools(),
        );
        panel.receive(&json!({"state":"detected","tools":{"frpc":"/bin/frpc","frps":"/bin/frps"}}));
        assert_eq!(panel.editing.frpc, stored.frpc);
        assert_eq!(panel.editing.frps, "/bad/frps");
        assert_eq!(
            panel.update(Msg::SavePaths, HOST, &both_tools())[0]["paths"]["frps"],
            "/bad/frps"
        );
        assert!(panel.update(Msg::SavePaths, HOST, &both_tools()).is_empty());
        panel.receive(&json!({"state":"saveError","error":"missing"}));
        assert!(!panel.saving);
        assert_eq!(panel.path_error, "missing");
        assert_eq!(panel.saved, stored);
        panel.reset();
        panel.update(Msg::Settings, HOST, &both_tools());
        assert_eq!(panel.editing, stored);
        panel.update(Msg::ServerPath("frpc", String::new()), HOST, &both_tools());
        assert_eq!(
            panel.update(Msg::SavePaths, HOST, &both_tools())[0]["paths"],
            json!({"frpc":"","frps":""})
        );
        panel.paths_changed(FrpPaths::default(), true);
        assert!(!panel.saving && panel.editing == FrpPaths::default());
    }

    #[test]
    fn frp_swapping_reversed_server_paths_only_changes_the_draft() {
        let mut panel = Panel::default();
        let client = "/usr/local/frps/frpc";
        let server = "/usr/local/frps/frps";
        panel.update(Msg::ServerPath("frpc", server.into()), HOST, &both_tools());
        panel.update(Msg::ServerPath("frps", client.into()), HOST, &both_tools());
        assert!(panel.paths_reversed());
        assert!(panel.update(Msg::SavePaths, HOST, &both_tools()).is_empty());
        assert!(panel.update(Msg::SwapPaths, HOST, &both_tools()).is_empty());
        assert!(!panel.paths_reversed());
        assert_eq!(panel.saved, FrpPaths::default());
        panel.update(Msg::SwapPaths, HOST, &both_tools());
        let save = panel.update(Msg::SavePaths, HOST, &both_tools());
        assert_eq!(save[0]["paths"], json!({"frpc":client,"frps":server}));
    }

    #[test]
    fn frp_path_fields_and_save_button_are_reachable() {
        use iced::{
            Event, Size,
            advanced::{
                clipboard,
                renderer::{Headless, Style},
            },
            window,
        };
        use iced_runtime::user_interface::{Cache, UserInterface};
        let mut p = Panel::default();
        p.receive(&json!({"state":"detected","tools":{"frpc":"/usr/local/frps/frpc","frps":"/usr/local/frps/frps"}}));
        p.update(Msg::Settings, HOST, &both_tools());
        p.update(
            Msg::ServerPath("frpc", "/usr/local/frps/frpc".into()),
            HOST,
            &both_tools(),
        );
        p.update(
            Msg::ServerPath("frps", "/usr/local/frps/frps".into()),
            HOST,
            &both_tools(),
        );
        let tools = json!({"frpc":r"C:\Program Files\ReefSSH\plugins\frp\frpc.exe","frps":r"C:\Program Files\ReefSSH\plugins\frp\frps.exe"});
        let mut r = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
        let mut ui = UserInterface::build(
            p.view(&tools, HOST),
            Size::new(1040., 310.),
            Cache::new(),
            &mut r,
        );
        let position = Point::new(988., 100.);
        let cursor = mouse::Cursor::Available(position);
        let mut out = vec![];
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(std::time::Instant::now())),
                Event::Mouse(mouse::Event::CursorMoved { position }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
            cursor,
            &mut r,
            &mut clipboard::Null,
            &mut out,
        );
        ui.draw(&mut r, &Theme::Light, &Style::default(), cursor);
        if let Some(dir) = std::env::var_os("REEFSSH_RENDER_DIR") {
            std::fs::write(
                std::path::PathBuf::from(dir).join("frp-paths.rgba"),
                r.screenshot(Size::new(1040, 310), 1., Color::WHITE),
            )
            .unwrap();
        }
        assert!(matches!(out.as_slice(), [Msg::SavePaths]), "{out:?}");
    }

    fn add(p: &mut Panel, here: u16, there: u16, to_server: bool) -> Value {
        p.update(Msg::Add(to_server), HOST, &both_tools());
        p.update(Msg::Local(here.to_string()), HOST, &both_tools());
        p.update(Msg::Remote(there.to_string()), HOST, &both_tools());
        p.update(Msg::Submit, HOST, &both_tools()).remove(0)
    }

    #[test]
    fn frp_favorites_never_start_on_load_or_unconfirmed_public_restore() {
        let mut p = Panel::default();
        let public = FrpPreset {
            local: 3000,
            remote: 8080,
            to_server: true,
            direct: false,
        };
        let private = FrpPreset {
            local: 3001,
            remote: 8081,
            direct: true,
            ..public
        };
        let tools = both_tools();
        p.presets_changed(&json!([public,private,public,{"local":22}]));
        assert!(p.cards.is_empty());
        assert_eq!(p.presets, [public, private]);
        p.reset();
        assert!(p.update(Msg::StartPresets(None), HOST, &tools).is_empty());
        assert!(p.cards.is_empty() && p.show_presets);
        assert!(p.update(Msg::ConfirmPublic(false), HOST, &tools).is_empty());
        assert!(p.update(Msg::ConfirmPublic(true), HOST, &tools).is_empty());
        assert!(p.update(Msg::StartPresets(None), HOST, &tools).is_empty());
        p.presets_changed(&json!([private]));
        assert!(p.update(Msg::ConfirmPublic(true), HOST, &tools).is_empty());
        let start = p.update(Msg::StartPresets(None), HOST, &tools);
        assert_eq!(start.len(), 1);
        assert_eq!(start[0]["direct"], true);
        p.presets_changed(&json!([private, public]));
        assert!(p.update(Msg::StartPresets(None), HOST, &tools).is_empty());
        let start = p.update(Msg::ConfirmPublic(true), HOST, &tools);
        assert_eq!(start.len(), 1);
        assert_eq!(start[0]["remote"], 8080);
        assert_ne!(start[0]["direct"], true);
        assert!(p.update(Msg::StartPresets(None), HOST, &tools).is_empty());
        let remove = p.update(Msg::Favorite(public, false), HOST, &tools);
        assert_eq!(
            remove,
            [json!({"op":"frpPreset","save":false,"preset":public})]
        );
        p.presets_changed(&json!([private]));
        assert!(p.cards.iter().all(|c| c.state == State::Starting));
        assert_eq!(
            p.update(Msg::Favorite(public, true), HOST, &tools)[0]["save"],
            true
        );
    }

    #[test]
    fn frp_favorites_reuse_paused_cards_without_reversing_other_mappings() {
        let mut p = Panel::default();
        let tools = both_tools();
        let cmd = add(&mut p, 3000, 8080, false);
        let saved = p.cards[0].preset();
        let opposite = FrpPreset {
            to_server: true,
            ..saved
        };
        p.presets_changed(&json!([saved, opposite]));
        p.cards[0].state = State::Stopped;
        assert_eq!(
            p.update(Msg::StartPresets(Some(saved)), HOST, &tools),
            [cmd]
        );
        assert!(
            p.update(Msg::StartPresets(Some(opposite)), HOST, &tools)
                .is_empty()
        );
        assert!(p.update(Msg::ConfirmPublic(true), HOST, &tools).is_empty());
        assert!(!p.error.is_empty());
        assert_eq!(p.cards.len(), 1);
        assert_eq!(p.cards[0].preset(), saved);
    }

    #[test]
    fn frp_direct_needs_no_tools_and_copies_loopback_on_both_sides() {
        let mut p = Panel::default();
        p.update(Msg::Direct(true), HOST, &Value::Null);
        assert_eq!(add(&mut p, 3001, 9001, false)["direct"], true);
        let card = &p.cards[0];
        assert!(p.check_reverse(card, &Value::Null).is_ok());
        assert_eq!(card.endpoint(false, HOST), "127.0.0.1:9001");
        assert_eq!(card.endpoint(true, HOST), "127.0.0.1:3001");
    }

    #[test]
    fn frp_reopening_ignores_previous_mapping_events() {
        let mut p = Panel::default();
        let old = add(&mut p, 8000, 80, true);
        p.reset();
        let new = add(&mut p, 9000, 90, false);
        assert_ne!(old["mapping"], new["mapping"]);
        p.receive(&json!({"state":"running","mapping":old["mapping"]}));
        p.receive(&json!({"state":"error","mapping":old["mapping"],"error":"late"}));
        assert!(p.cards[0].state == State::Starting);
        assert!(p.cards[0].error.is_empty());
    }

    #[test]
    fn frp_rejected_stop_keeps_the_live_mapping_controllable() {
        let mut p = Panel::default();
        let tools = both_tools();
        p.tools = tools.clone();
        add(&mut p, 8000, 80, true);
        p.update(Msg::Grab(1), HOST, &tools);
        assert_eq!(
            p.update(Msg::Drop(false), HOST, &tools)[0]["action"],
            "stop"
        );
        p.receive(&json!({"state":"running","mapping":1}));
        p.receive(&json!({"state":"stopError","mapping":1,"error":"busy"}));
        p.update(Msg::Remove(1), HOST, &tools);
        assert!(p.cards[0].to_server && p.cards[0].state == State::Running);
        assert_eq!(p.cards[0].error, "busy");
        assert_eq!(p.update(Msg::Toggle(1), HOST, &tools)[0]["action"], "stop");
        assert!(
            p.receive(&json!({"state":"stopped","mapping":1}))
                .is_empty()
        );
        assert!(p.cards[0].state == State::Stopped);
    }

    #[test]
    fn frp_reversal_requires_both_roles_and_respects_saved_paths() {
        let mut p = Panel::default();
        let tools = both_tools();
        assert_eq!(p.update(Msg::Detect, HOST, &tools)[0]["action"], "detect");
        assert!(p.update(Msg::Detect, HOST, &tools).is_empty());
        p.receive(&json!({"state":"detected","tools":{"frps":"/bin/frps"}}));
        add(&mut p, 8000, 80, true);
        p.receive(&json!({"state":"running","mapping":1}));
        p.update(Msg::Grab(1), HOST, &tools);
        assert!(p.update(Msg::Drop(false), HOST, &tools).is_empty());
        assert!(p.error.contains("frpc"));
        p.paths_changed(
            FrpPaths {
                frpc: "/opt/frpc".into(),
                ..FrpPaths::default()
            },
            true,
        );
        p.update(Msg::Grab(1), HOST, &tools);
        assert!(
            p.update(Msg::Drop(false), HOST, &json!({"frpc":"frpc"}))
                .is_empty()
        );
        assert!(p.error.contains("frps"));
        assert!(p.cards[0].state == State::Running && !p.cards[0].stopping());
        p.update(Msg::Grab(1), HOST, &tools);
        assert_eq!(
            p.update(Msg::Drop(false), HOST, &tools)[0]["action"],
            "stop"
        );
        assert!(p.error.is_empty());
    }

    #[test]
    fn frp_reversal_keeps_shared_source_mappings_running() {
        let tools = both_tools();
        let mut p = Panel {
            tools: tools.clone(),
            ..Panel::default()
        };
        add(&mut p, 8000, 80, true);
        add(&mut p, 8000, 8080, true);
        for id in [1, 2] {
            p.receive(&json!({"state":"running","mapping":id}));
        }
        p.update(Msg::Grab(1), HOST, &tools);
        assert!(p.update(Msg::Drop(false), HOST, &tools).is_empty());
        assert!(!p.error.is_empty());
        assert!(
            p.cards
                .iter()
                .all(|c| c.state == State::Running && !c.stopping())
        );
    }

    #[test]
    fn frp_animation_stops_when_offscreen_unfocused_or_idle() {
        use canvas::Program;
        use iced::window::Event;
        let mut motion = Motion::default();
        let mut arrows = Arrows {
            running: true,
            rates: [10., 0.],
        };
        let frame = || Event::RedrawRequested(std::time::Instant::now());
        let update = |arrows: &Arrows, motion: &mut Motion, event| {
            arrows.update(
                motion,
                &canvas::Event::Window(event),
                Rectangle::default(),
                mouse::Cursor::Unavailable,
            )
        };
        assert!(update(&arrows, &mut motion, frame()).is_some());
        // The scrollable skipped drawing this row.
        assert!(update(&arrows, &mut motion, frame()).is_none());
        motion.drawn.set(true);
        assert!(update(&arrows, &mut motion, frame()).is_some());
        assert!(update(&arrows, &mut motion, Event::Unfocused).is_none());
        motion.drawn.set(true);
        assert!(update(&arrows, &mut motion, frame()).is_none());
        assert!(update(&arrows, &mut motion, Event::Focused).is_some());
        assert!(update(&arrows, &mut motion, frame()).is_some());
        arrows.rates = [0.01, 0.];
        motion.drawn.set(true);
        assert!(update(&arrows, &mut motion, frame()).is_none());
    }

    #[test]
    fn frp_card_uses_one_toggle_and_waits_for_stop_before_reversing() {
        let mut p = Panel::default();
        p.tools = both_tools();
        assert_eq!(add(&mut p, 336, 99, true)["action"], "start");
        p.receive(&json!({"state":"running","mapping":1}));
        p.update(Msg::Grab(1), HOST, &both_tools());
        assert!(p.update(Msg::Drop(true), HOST, &both_tools()).is_empty());
        p.update(Msg::Grab(1), HOST, &both_tools());
        assert_eq!(
            p.update(Msg::Drop(false), HOST, &both_tools()),
            [json!({"op":"frp","action":"stop","mapping":1})]
        );
        assert!(p.cards[0].to_server && p.cards[0].pending == Some(Stop::Reverse));
        assert!(p.update(Msg::Toggle(1), HOST, &both_tools()).is_empty());
        assert!(
            p.receive(&json!({"state":"running","mapping":1}))
                .is_empty()
        );
        let next = p.receive(&json!({"state":"stopped","mapping":1}));
        assert_eq!(
            next,
            [
                json!({"op":"frp","action":"start","local":336,"remote":99,"mapping":1,"toServer":false})
            ]
        );
        assert!(
            p.receive(&json!({"state":"stopped","mapping":1}))
                .is_empty()
        );
        assert_eq!(
            p.update(Msg::Copy(1, true), HOST, &both_tools())[0]["text"],
            "127.0.0.1:336"
        );
        assert_eq!(
            p.update(Msg::Copy(1, false), HOST, &both_tools())[0]["text"],
            "203.0.113.8:99"
        );
        assert_eq!(
            p.update(Msg::Copy(1, false), "::1", &both_tools())[0]["text"],
            "[::1]:99"
        );
        p.receive(&json!({"state":"running","mapping":1}));
        assert_eq!(
            p.update(Msg::Toggle(1), HOST, &both_tools())[0]["action"],
            "stop"
        );
        assert!(
            p.receive(&json!({"state":"stopped","mapping":1}))
                .is_empty()
        );
        assert!(p.cards[0].state == State::Stopped);
        assert_eq!(
            p.update(Msg::Toggle(1), HOST, &both_tools())[0]["action"],
            "start"
        );
        p.update(Msg::Grab(1), HOST, &both_tools());
        p.update(Msg::Drop(true), HOST, &both_tools());
        assert!(
            p.receive(&json!({"state":"error","mapping":1,"error":"stop unconfirmed"}))
                .is_empty()
        );
        assert!(!p.cards[0].to_server && p.cards[0].state == State::Error);
        p.update(Msg::Remove(1), HOST, &both_tools());
        assert!(p.cards.is_empty());
    }

    #[test]
    fn frp_layout_and_mouse_drop_use_distinct_lanes() {
        use iced::{
            Event, Size,
            advanced::{
                clipboard,
                renderer::{Headless, Style},
            },
            window,
        };
        use iced_runtime::user_interface::{Cache, UserInterface};
        let mut p = Panel::default();
        let tools = json!({"frpc":"frpc","frps":"frps"});
        p.tools = tools.clone();
        p.latency = Some(32);
        for (here, there, dir) in [
            (336, 99, true),
            (3000, 8080, true),
            (8081, 3001, false),
            (6380, 6379, false),
        ] {
            let id = add(&mut p, here, there, dir)["mapping"].as_u64().unwrap();
            p.receive(&json!({"state":"running","mapping":id}));
            p.receive(&json!({"state":"traffic","mapping":id,"up":17.5 * id as f64,"down":142.8 * id as f64}));
        }
        p.cards[1].state = State::Stopped;
        let mut r = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
        let size = Size::new(1040., 310.);
        let mut cache = Cache::new();
        for (position, event) in [
            (
                Point::new(209., 99.),
                mouse::Event::ButtonPressed(mouse::Button::Left),
            ),
            (
                Point::new(209., 225.),
                mouse::Event::ButtonReleased(mouse::Button::Left),
            ),
        ] {
            let mut ui = UserInterface::build(p.view(&tools, HOST), size, cache, &mut r);
            let mut out = vec![];
            let cursor = mouse::Cursor::Available(position);
            let _ = ui.update(
                &[
                    Event::Window(window::Event::RedrawRequested(std::time::Instant::now())),
                    Event::Mouse(mouse::Event::CursorMoved { position }),
                    Event::Mouse(event),
                ],
                cursor,
                &mut r,
                &mut clipboard::Null,
                &mut out,
            );
            ui.draw(&mut r, &Theme::Light, &Style::default(), cursor);
            if !p.dragging()
                && let Some(dir) = std::env::var_os("REEFSSH_RENDER_DIR")
            {
                std::fs::write(
                    std::path::PathBuf::from(dir).join("frp.rgba"),
                    r.screenshot(Size::new(1040, 310), 1., Color::WHITE),
                )
                .unwrap();
            }
            cache = ui.into_cache();
            for msg in out {
                p.update(msg, HOST, &both_tools());
            }
        }
        assert!(p.cards[0].pending == Some(Stop::Reverse));
        // Repeated clicks at one point must never land on Remove.
        let position = Point::new(1006., 62.);
        for (action, state) in [
            ("start", "running"),
            ("stop", "stopped"),
            ("start", "running"),
        ] {
            let mut ui = UserInterface::build(p.view(&tools, HOST), size, cache, &mut r);
            let mut out = vec![];
            let _ = ui.update(
                &[
                    Event::Window(window::Event::RedrawRequested(std::time::Instant::now())),
                    Event::Mouse(mouse::Event::CursorMoved { position }),
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                ],
                mouse::Cursor::Available(position),
                &mut r,
                &mut clipboard::Null,
                &mut out,
            );
            cache = ui.into_cache();
            assert!(matches!(out.as_slice(), [Msg::Toggle(2)]), "{out:?}");
            assert_eq!(
                p.update(out.pop().unwrap(), HOST, &both_tools())[0]["action"],
                action
            );
            p.receive(&json!({"state":state,"mapping":2}));
        }
    }
}

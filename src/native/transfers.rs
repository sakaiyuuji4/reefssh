use iced::widget::{
    button, column, container, progress_bar, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Element, Fill, color};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum Msg {
    Pause(String),
    Resume(String),
    Clear(String),
    ClearDone,
    Forget(String),
    ConfirmForget(String),
    Cancel,
    Limit(String),
    Amount(String),
    Unit,
    Apply(String),
    Downloads,
    Hide,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Working,
    Retrying,
    Paused,
    Failed,
    Waiting,
    Complete,
}

impl State {
    fn active(self) -> bool {
        matches!(self, Self::Working | Self::Retrying)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Working => "传输中",
            Self::Retrying => "正在重试",
            Self::Paused => "已暂停",
            Self::Failed => "传输失败",
            Self::Waiting => "等待恢复",
            Self::Complete => "已完成",
        }
    }
}

#[derive(Deserialize)]
struct Transfer {
    key: String,
    state: State,
    direction: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    destination: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    done: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    limit: u64,
    #[serde(default)]
    remaining: u64,
    #[serde(default)]
    finished: u64,
    #[serde(skip)]
    sample: Option<(Instant, u64)>,
    #[serde(skip)]
    speed: u64,
}

impl Transfer {
    fn download(&self) -> bool {
        self.direction == "download"
    }

    fn percent(&self) -> u32 {
        if self.state == State::Complete {
            100
        } else if self.total != 0 {
            (100 * u128::from(self.done.min(self.total)) / u128::from(self.total)) as u32
        } else {
            0
        }
    }

    fn measure(&mut self, previous: Option<&Transfer>, now: Instant) {
        if self.state != State::Working {
            return;
        }
        self.sample = Some((now, self.done));
        let Some(prev) = previous.filter(|t| t.name == self.name && t.done <= self.done) else {
            return;
        };
        let Some((then, bytes)) = prev.sample else {
            return;
        };
        let elapsed = now.saturating_duration_since(then);
        if elapsed < Duration::from_millis(600) {
            self.sample = prev.sample;
            self.speed = prev.speed;
        } else {
            self.speed = ((self.done - bytes) as f64 / elapsed.as_secs_f64()).round() as u64;
        }
    }
}

struct Limit {
    key: String,
    amount: String,
    mib: bool,
}

impl Limit {
    fn new(task: &Transfer) -> Self {
        let mib = task.limit > 0 && task.limit.is_multiple_of(1024);
        Self {
            key: task.key.clone(),
            amount: if mib { task.limit / 1024 } else { task.limit }.to_string(),
            mib,
        }
    }

    fn kib(&self) -> Option<u64> {
        let raw = self.amount.trim().parse::<f64>().ok()?;
        let kib = if self.mib { raw * 1024. } else { raw };
        (kib == 0. || (1.0..=1_048_576.).contains(&kib)).then(|| kib.round() as u64)
    }
}

#[derive(Default)]
pub struct Transfers {
    tasks: Vec<Transfer>,
    connected: bool,
    limit: Option<Limit>,
    forgetting: Option<String>,
}

fn bytes(count: u64) -> String {
    if count < 1024 {
        return format!("{count} B");
    }
    let mut size = count as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024. {
            return format!("{size:.1} {unit}");
        }
        size /= 1024.;
    }
    count.to_string()
}

fn action(label: &str, msg: Msg) -> Element<'_, Msg> {
    button(text(label).size(12))
        .padding([4, 7])
        .style(button::subtle)
        .on_press(msg)
        .into()
}

impl Transfers {
    pub fn pending(&self) -> Option<String> {
        let mut up = false;
        let mut down = false;
        for t in self.tasks.iter().filter(|t| t.state.active()) {
            if t.download() {
                down = true;
            } else {
                up = true;
            }
        }
        match (up, down) {
            (true, true) => Some("正在上传和下载文件".into()),
            (false, true) => Some("正在下载文件".into()),
            (true, false) => Some("正在上传文件".into()),
            _ => None,
        }
    }

    pub fn status(&self) -> String {
        let (mut active, mut pending, mut speed, mut percent) = (0, 0, 0_u64, None);
        for t in &self.tasks {
            if t.state.active() {
                active += 1;
                speed = speed.saturating_add(t.speed);
                if t.total > 0 {
                    percent = Some(t.percent());
                }
            } else if t.state != State::Complete {
                pending += 1;
            }
        }
        if active == 0 {
            return if pending == 0 {
                String::new()
            } else {
                format!("{pending} 项待处理")
            };
        }
        let mut label = format!("{active} 项传输中");
        if active == 1
            && let Some(p) = percent
        {
            label.push_str(&format!(" · {p}%"));
        }
        if speed > 0 {
            label.push_str(&format!(" · {}/s", bytes(speed)));
        }
        label
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        match m["type"].as_str() {
            Some("ready") => self.connected = true,
            Some("closed") => {
                self.connected = false;
                self.limit = None;
                self.forgetting = None;
                for task in self.tasks.iter_mut().filter(|t| t.state.active()) {
                    task.state = State::Waiting;
                    task.text = "连接已断开，重连后可恢复".into();
                    task.speed = 0;
                    task.sample = None;
                }
            }
            Some("transferTask") => {
                let Some(key) = m["key"].as_str() else {
                    return vec![];
                };
                let old = self.tasks.iter().position(|t| t.key == key);
                if m["state"] == "removed" {
                    if let Some(i) = old {
                        self.tasks.remove(i);
                    }
                    if self.forgetting.as_deref() == Some(key) {
                        self.forgetting = None;
                    }
                    if self.limit.as_ref().is_some_and(|l| l.key == key) {
                        self.limit = None;
                    }
                    return vec![];
                }
                let Ok(mut t) = Transfer::deserialize(m) else {
                    return vec![];
                };
                let previous = old.map(|i| &self.tasks[i]);
                t.measure(previous, Instant::now());
                let completed = t.state == State::Complete;
                let notify = !t.text.is_empty()
                    && matches!(t.state, State::Failed | State::Complete | State::Waiting)
                    && previous.is_none_or(|p| p.state != t.state);
                if (completed || t.state.active()) && self.forgetting.as_deref() == Some(key) {
                    self.forgetting = None;
                }
                if (completed || !t.download()) && self.limit.as_ref().is_some_and(|l| l.key == key)
                {
                    self.limit = None;
                }
                let feedback = if notify {
                    vec![json!({"op":"toast","text":t.text})]
                } else {
                    vec![]
                };
                if let Some(i) = old {
                    self.tasks[i] = t;
                } else {
                    self.tasks.insert(0, t);
                }
                if completed {
                    // Bound completed history without dropping live or resumable work.
                    let mut done = 0;
                    self.tasks.retain(|t| {
                        if t.state != State::Complete {
                            return true;
                        }
                        done += 1;
                        done <= 100
                    });
                }
                return feedback;
            }
            _ => {}
        }
        vec![]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        match msg {
            Msg::Downloads => return vec![json!({"op":"openDownloads"})],
            Msg::Hide => {
                self.limit = None;
                self.forgetting = None;
                return vec![json!({"op":"closePanel"})];
            }
            Msg::ClearDone => self.tasks.retain(|t| t.state != State::Complete),
            Msg::Clear(key) => self
                .tasks
                .retain(|t| t.key != key || t.state != State::Complete),
            Msg::Cancel => {
                self.forgetting = None;
                self.limit = None;
            }
            _ if !self.connected => {}
            Msg::Amount(s) => {
                if let Some(l) = &mut self.limit {
                    l.amount = s;
                }
            }
            Msg::Unit => {
                if let Some(l) = &mut self.limit {
                    l.mib = !l.mib;
                }
            }
            change => {
                let key = match &change {
                    Msg::Pause(k)
                    | Msg::Resume(k)
                    | Msg::Forget(k)
                    | Msg::ConfirmForget(k)
                    | Msg::Limit(k)
                    | Msg::Apply(k) => k,
                    _ => return vec![],
                };
                let Some(t) = self
                    .tasks
                    .iter()
                    .find(|t| &t.key == key && t.state != State::Complete)
                else {
                    return vec![];
                };
                let action = match change {
                    Msg::Pause(_) if t.state.active() => "pause",
                    Msg::Resume(_) if !t.state.active() => "resume",
                    Msg::Forget(_) if !t.state.active() => {
                        self.forgetting = Some(key.clone());
                        self.limit = None;
                        return vec![];
                    }
                    Msg::ConfirmForget(_)
                        if !t.state.active() && self.forgetting.as_ref() == Some(key) =>
                    {
                        self.forgetting = None;
                        "forget"
                    }
                    Msg::Limit(_) if t.download() => {
                        self.forgetting = None;
                        self.limit = if self.limit.as_ref().is_some_and(|l| &l.key == key) {
                            None
                        } else {
                            Some(Limit::new(t))
                        };
                        return vec![];
                    }
                    Msg::Apply(_) if t.download() => {
                        let Some(l) = self.limit.as_ref().filter(|l| &l.key == key) else {
                            return vec![];
                        };
                        let Some(kib) = l.kib() else {
                            return vec![
                                json!({"op":"toast","text":"限速为 1 KiB/s 至 1024 MiB/s，0 不限速"}),
                            ];
                        };
                        self.limit = None;
                        return vec![
                            json!({"op":"transferControl","key":key,"action":"limit","limit":kib}),
                        ];
                    }
                    _ => return vec![],
                };
                return vec![json!({"op":"transferControl","key":key,"action":action})];
            }
        }
        vec![]
    }

    fn task<'a>(&'a self, t: &'a Transfer) -> Element<'a, Msg> {
        let key = &t.key;
        let done = t.state == State::Complete;
        let muted = color!(0x61788f);
        let status = match t.state {
            State::Failed => color!(0xc64a34),
            State::Complete => color!(0x138257),
            State::Working => color!(0x176cc4),
            _ => muted,
        };
        let title = if t.label.is_empty() {
            &t.name
        } else {
            &t.label
        };
        let mut head = row![
            text(if t.download() {
                "↓ 下载"
            } else {
                "↑ 上传"
            })
            .size(13)
            .color(color!(0x176cc4)),
            container(text(title).size(14).wrapping(text::Wrapping::None))
                .width(Fill)
                .clip(true),
            text(t.state.label()).size(12).color(status),
        ]
        .align_y(Alignment::Center)
        .spacing(6);
        if done {
            head = head.push(action("清除", Msg::Clear(key.clone())));
        } else if self.connected {
            if t.state.active() {
                head = head.push(action("暂停", Msg::Pause(key.clone())));
            } else {
                let resume = if t.state == State::Failed {
                    "重试"
                } else {
                    "继续"
                };
                head = head
                    .push(action(resume, Msg::Resume(key.clone())))
                    .push(action("移除", Msg::Forget(key.clone())));
            }
        }
        let mut body = column![head].spacing(5);
        if !t.destination.is_empty() {
            let target = if t.download() { "本地" } else { "远端" };
            body = body.push(
                text(format!("{target}　{}", t.destination))
                    .size(12)
                    .color(muted)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        let percent = t.percent();
        let progress = progress_bar(0.0..=100.0, percent as f32)
            .girth(5)
            .style(move |theme| progress_bar::Style {
                bar: status.into(),
                ..progress_bar::primary(theme)
            });
        let mut stats = row![
            text(format!("{percent}%")).size(13).color(status),
            text(format!("{} / {}", bytes(t.done), bytes(t.total))).size(12),
            space::horizontal(),
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        if t.speed > 0 {
            stats = stats.push(text(format!("{}/s", bytes(t.speed))).size(12).color(muted));
        }
        if t.download() && self.connected && !done {
            stats = stats.push(action("限速", Msg::Limit(key.clone())));
        }
        body = body.push(progress).push(stats);
        if t.finished + t.remaining > 1 || (!t.name.is_empty() && &t.name != title) {
            let mut files = format!("已完成 {} 项", t.finished);
            if !done {
                files.push_str(&format!(" · 剩余 {} 项", t.remaining));
            }
            if !t.name.is_empty() && &t.name != title {
                files.push_str(&format!("　{}", t.name));
            }
            body = body.push(
                text(files)
                    .size(12)
                    .color(muted)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        if matches!(
            t.state,
            State::Failed | State::Waiting | State::Retrying | State::Paused
        ) && !t.text.is_empty()
        {
            body = body.push(
                text(&t.text)
                    .size(12)
                    .color(status)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        if let Some(limit) = self.limit.as_ref().filter(|l| &l.key == key) {
            body = body.push(
                row![
                    text_input("0 不限速", &limit.amount)
                        .size(13)
                        .padding(5)
                        .on_input(Msg::Amount)
                        .on_submit(Msg::Apply(key.clone())),
                    action(if limit.mib { "MiB/s ▾" } else { "KiB/s ▾" }, Msg::Unit),
                    button(text("应用").size(12))
                        .padding([5, 9])
                        .on_press(Msg::Apply(key.clone())),
                    action("取消", Msg::Cancel)
                ]
                .align_y(Alignment::Center)
                .spacing(5),
            );
        }
        if self.forgetting.as_ref() == Some(key) {
            body = body.push(
                row![
                    text("移除续传记录并保留文件？").size(13).width(Fill),
                    action("取消", Msg::Cancel),
                    button(text("确认移除").size(12))
                        .padding([5, 8])
                        .style(button::danger)
                        .on_press(Msg::ConfirmForget(key.clone()))
                ]
                .align_y(Alignment::Center)
                .spacing(5),
            );
        }
        container(body)
            .padding(7)
            .width(Fill)
            .style(container::bordered_box)
            .into()
    }

    pub fn view(&self) -> Element<'_, Msg> {
        let head = row![
            text("文件传输").size(15),
            space::horizontal(),
            action("打开下载目录", Msg::Downloads),
            action("收起", Msg::Hide)
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        let mut panel = column![head].padding(9).spacing(8);
        if self.tasks.is_empty() {
            panel = panel.push(
                container(text("暂无传输任务").size(13).color(color!(0x7289a4)))
                    .height(56)
                    .center_x(Fill)
                    .align_y(Alignment::Center),
            );
        } else {
            let mut list = column![].spacing(5).padding([0, 5]);
            let (mut running, mut done) = (0, 0);
            for t in &self.tasks {
                if t.state.active() {
                    running += 1;
                }
                if t.state == State::Complete {
                    done += 1;
                }
                list = list.push(self.task(t));
            }
            let pending = self.tasks.len() - running - done;
            let mut foot = row![
                text(format!("传输中 {running}　待处理 {pending}　已完成 {done}"))
                    .size(12)
                    .color(color!(0x62758a)),
                space::horizontal(),
            ]
            .align_y(Alignment::Center);
            if done > 0 {
                foot = foot.push(action("清除已完成", Msg::ClearDone));
            }
            panel = panel
                .push(scrollable(list).height(Fill).width(Fill))
                .push(foot);
        }
        let height = match self.tasks.len() {
            0 => 108,
            1 if self.limit.is_none() && self.forgetting.is_none() => 224,
            _ => 294,
        };
        container(panel)
            .style(container::bordered_box)
            .width(410)
            .height(height)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(id: &str, state: &str, direction: &str) -> Value {
        json!({"type":"transferTask","key":id,"state":state,"direction":direction,
            "name":"中文.txt","total":8192,"done":2048,"limit":2048})
    }

    #[test]
    fn speed_resets_on_pause_new_file_or_restart() {
        let make = || Transfer::deserialize(&progress("1", "working", "download")).unwrap();
        let t0 = Instant::now();
        let mut old = make();
        old.measure(None, t0);
        let mut t = make();
        t.done += 2048;
        t.measure(Some(&old), t0 + Duration::from_secs(1));
        assert_eq!(t.speed, 2048);
        assert_eq!(t.percent(), 50);
        for change in ["new", "resume", "pause"] {
            let mut next = make();
            match change {
                "new" => {
                    next.done = 8192;
                    next.name = "other".into();
                }
                "pause" => next.state = State::Paused,
                _ => {}
            }
            next.measure(Some(&t), t0 + Duration::from_secs(2));
            assert_eq!(next.speed, 0);
        }
    }

    #[test]
    fn independent_limit_resists_progress_events_and_disallows_upload() {
        let mut ui = Transfers::default();
        ui.receive(&json!({"type":"ready"}));
        ui.receive(&progress("a", "working", "download"));
        ui.receive(&progress("b", "working", "upload"));
        ui.update(Msg::Limit("b".into()));
        assert!(ui.limit.is_none());
        ui.update(Msg::Limit("a".into()));
        assert!(ui.limit.as_ref().unwrap().mib);
        for invalid in ["-1", "0.0001", "1024.5", "NaN"] {
            ui.update(Msg::Amount(invalid.into()));
            assert_eq!(ui.update(Msg::Apply("a".into()))[0]["op"], "toast");
        }
        ui.update(Msg::Amount("0.5".into()));
        ui.receive(&progress("a", "working", "download"));
        assert!(ui.update(Msg::Apply("b".into())).is_empty());
        assert_eq!(
            ui.update(Msg::Apply("a".into()))[0],
            json!({"op":"transferControl","key":"a","action":"limit","limit":512})
        );
        assert!(ui.limit.is_none());
        assert_eq!(ui.pending().as_deref(), Some("正在上传和下载文件"));
        ui.receive(&json!({"type":"closed"}));
        assert!(ui.pending().is_none());
        assert!(ui.update(Msg::Resume("a".into())).is_empty());
    }

    #[test]
    fn forget_needs_fresh_confirmation_and_finished_cleanup_preserves_pending_tasks() {
        let mut ui = Transfers::default();
        ui.receive(&json!({"type":"ready"}));
        for state in ["paused", "working", "paused"] {
            ui.receive(&progress("a", state, "download"));
            assert!(ui.update(Msg::ConfirmForget("a".into())).is_empty());
            ui.update(Msg::Forget("a".into()));
        }
        ui.receive(&progress("b", "complete", "download"));
        ui.update(Msg::ClearDone);
        assert_eq!(ui.tasks.len(), 1);
        assert_eq!(
            ui.update(Msg::ConfirmForget("a".into()))[0]["action"],
            "forget"
        );
        ui.receive(&json!({"type":"transferTask","state":"removed","key":"a"}));
        assert!(ui.tasks.is_empty());
    }
}

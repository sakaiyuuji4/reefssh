use crate::i18n::{english, tr};
use crate::native::{
    icons::icon,
    view::{bold, input_style},
};
use iced::widget::{
    button, column, container, progress_bar, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Border, Color, Element, Fill, Shadow, Vector, color};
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
            Self::Working => tr("传输中", "Active"),
            Self::Retrying => tr("正在重试", "Retrying"),
            Self::Paused => tr("已暂停", "Paused"),
            Self::Failed => tr("传输失败", "Failed"),
            Self::Waiting => tr("等待恢复", "Waiting"),
            Self::Complete => tr("已完成", "Done"),
        }
    }
}

#[derive(Deserialize)]
struct Transfer {
    key: String,
    state: State,
    #[serde(default)]
    interrupted: bool,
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
    #[serde(default, rename = "activeFiles")]
    active_files: u64,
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

    fn can_limit(&self) -> bool {
        self.download() && !self.interrupted && self.state != State::Complete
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

pub(super) fn bytes(count: u64) -> String {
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

const INK: Color = color!(0x20334a);
const BLUE: Color = color!(0x126cda);
const DIM: Color = color!(0x677d99);
const LINE: Color = color!(0xd5e1ed);

fn divider<'a>() -> Element<'a, Msg> {
    container(space())
        .width(Fill)
        .height(1)
        .style(|_| container::background(color!(0xe4ecf4)))
        .into()
}

fn action(glyph: &'static str, label: &'static str, msg: Msg) -> Element<'static, Msg> {
    let danger = matches!(msg, Msg::ConfirmForget(_) | Msg::Forget(_));
    let outlined = matches!(msg, Msg::ConfirmForget(_) | Msg::Apply(_) | Msg::Unit);
    let accent = matches!(
        msg,
        Msg::Resume(_) | Msg::Downloads | Msg::Limit(_) | Msg::Apply(_)
    );
    let ink = if danger {
        color!(0xb03232)
    } else if accent {
        BLUE
    } else {
        color!(0x506780)
    };
    let size = if matches!(msg, Msg::Hide | Msg::Downloads) {
        16
    } else {
        14
    };
    let mut body = row![].align_y(Alignment::Center).spacing(4);
    if !glyph.is_empty() {
        body = body.push(icon(glyph, size, ink));
    }
    if !label.is_empty() {
        body = body.push(text(label).size(12).wrapping(text::Wrapping::None));
    }
    button(body)
        .on_press(msg)
        .padding([4, 6])
        .style(move |_, status| {
            let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = match (danger, hover, outlined) {
                (true, true, _) => color!(0xffedec),
                (_, true, _) => color!(0xe2efff),
                (_, _, true) => Color::WHITE,
                _ => Color::TRANSPARENT,
            };
            button::Style {
                border: Border::default()
                    .rounded(4)
                    .width(if outlined { 1 } else { 0 })
                    .color(if danger { color!(0xefd0ca) } else { LINE }),
                text_color: if hover && !danger { BLUE } else { ink },
                shadow: if outlined {
                    Shadow {
                        color: color!(0x274976).scale_alpha(0.10),
                        offset: Vector::new(0., 1.),
                        blur_radius: 2.,
                    }
                } else {
                    Shadow::default()
                },
                ..button::Style::default().with_background(bg)
            }
        })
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
            (true, true) => {
                Some(tr("正在上传和下载文件", "Uploads and downloads in progress").into())
            }
            (false, true) => Some(tr("正在下载文件", "Downloads in progress").into()),
            (true, false) => Some(tr("正在上传文件", "Uploads in progress").into()),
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
            } else if english() {
                format!("{pending} pending")
            } else {
                format!("{pending} 项待处理")
            };
        }
        let mut label = if english() {
            format!("{active} active")
        } else {
            format!("{active} 项传输中")
        };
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
                    task.text.clear();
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
                if !t.can_limit() && self.limit.as_ref().is_some_and(|l| l.key == key) {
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
                    Msg::Resume(_) if !t.state.active() && !t.interrupted => "resume",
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
                    Msg::Limit(_) if t.can_limit() => {
                        self.forgetting = None;
                        self.limit = if self.limit.as_ref().is_some_and(|l| &l.key == key) {
                            None
                        } else {
                            Some(Limit::new(t))
                        };
                        return vec![];
                    }
                    Msg::Apply(_) if t.can_limit() => {
                        let Some(l) = self.limit.as_ref().filter(|l| &l.key == key) else {
                            return vec![];
                        };
                        let Some(kib) = l.kib() else {
                            return vec![
                                json!({"op":"toast","text":tr("限速为 1 KiB/s 至 1024 MiB/s，0 不限速", "Enter 1 KiB/s to 1024 MiB/s, or 0 for no limit.")}),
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
        let status = match t.state {
            State::Failed => color!(0xba3b3b),
            State::Complete => color!(0x088367),
            State::Working => BLUE,
            State::Retrying => color!(0xad640c),
            _ => DIM,
        };
        let title = if t.label.is_empty() {
            &t.name
        } else {
            &t.label
        };
        let (kind, symbol, ink, fill) = if t.download() {
            (
                tr("下载", "Download"),
                "Download",
                color!(0x0b67cb),
                color!(0xe9f3ff),
            )
        } else {
            (
                tr("上传", "Upload"),
                "Upload",
                color!(0x007c66),
                color!(0xe5f7f1),
            )
        };
        let badge = container(
            row![icon(symbol, 14, ink), text(kind).size(12).color(ink)]
                .align_y(Alignment::Center)
                .spacing(4),
        )
        .padding([3, 6])
        .style(move |_| container::Style {
            border: Border::default().rounded(4),
            ..container::background(fill)
        });
        let mut head = row![
            badge,
            container(
                text(title)
                    .size(13)
                    .color(INK)
                    .wrapping(text::Wrapping::None)
            )
            .width(Fill)
            .clip(true),
            text(t.state.label()).size(12).color(status)
        ]
        .align_y(Alignment::Center)
        .spacing(6);
        if done {
            head = head.push(action("X", tr("清除", "Clear"), Msg::Clear(key.clone())));
        } else if self.connected {
            if t.state.active() {
                head = head.push(action(
                    "Pause",
                    tr("暂停", "Pause"),
                    Msg::Pause(key.clone()),
                ));
            } else {
                if !t.interrupted {
                    let (glyph, label) = if t.state == State::Failed {
                        ("RotateCw", tr("重试", "Retry"))
                    } else {
                        ("Play", tr("继续", "Resume"))
                    };
                    head = head.push(action(glyph, label, Msg::Resume(key.clone())));
                }
                head = head.push(action(
                    "Trash2",
                    tr("移除", "Remove"),
                    Msg::Forget(key.clone()),
                ));
            }
        }
        let mut body = column![head].spacing(5);
        if !t.destination.is_empty() {
            let target = if t.download() {
                tr("本地目录", "Local folder")
            } else {
                tr("远程目录", "Remote folder")
            };
            body = body.push(
                text(format!("{target}　{}", t.destination))
                    .size(12)
                    .color(DIM)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        let percent = t.percent();
        let progress = progress_bar(0.0..=100., percent as f32)
            .girth(4)
            .style(move |_| progress_bar::Style {
                bar: status.into(),
                border: Border::default().rounded(3),
                background: color!(0xe9eff6).into(),
            });
        let mut stats = row![
            text(format!("{percent}%")).size(13).color(status),
            text(format!("{} / {}", bytes(t.done), bytes(t.total)))
                .size(12)
                .color(color!(0x435973)),
            space::horizontal()
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        if t.speed > 0 {
            stats = stats.push(text(format!("{}/s", bytes(t.speed))).size(12).color(status));
        }
        body = body.push(progress).push(stats);
        let mut files = if english() {
            format!("{} completed", t.finished)
        } else {
            format!("已完成 {} 项", t.finished)
        };
        if !done {
            let remaining = if english() {
                format!(" · {} remaining", t.remaining)
            } else {
                format!(" · 剩余 {} 项", t.remaining)
            };
            files.push_str(&remaining);
            if t.direction == "download" && t.state == State::Working && t.active_files > 0 {
                let n = t.active_files;
                files.push_str(&crate::trf!(" · 下载中 {n} 个", " · {n} downloading"));
            }
        }
        if !t.name.is_empty() && &t.name != title {
            files.push_str(&format!("　{}", t.name));
        }
        let mut detail = row![
            container(
                text(files)
                    .size(12)
                    .color(DIM)
                    .wrapping(text::Wrapping::None)
            )
            .clip(true)
            .width(Fill)
        ]
        .align_y(Alignment::Center);
        if self.connected && t.can_limit() {
            detail = detail.push(action(
                "Gauge",
                tr("限速", "Speed limit"),
                Msg::Limit(key.clone()),
            ));
        }
        body = body.push(detail);
        if let Some(l) = self.limit.as_ref().filter(|l| &l.key == key) {
            body = body.push(
                row![
                    space::horizontal(),
                    text_input(tr("0 不限速", "0 = unlimited"), &l.amount)
                        .size(12)
                        .padding([5, 7])
                        .width(102)
                        .style(input_style)
                        .on_input(Msg::Amount)
                        .on_submit(Msg::Apply(key.clone())),
                    action(
                        "ChevronDown",
                        if l.mib { "MiB/s" } else { "KiB/s" },
                        Msg::Unit
                    ),
                    action("Check", tr("应用", "Apply"), Msg::Apply(key.clone())),
                    action("", tr("取消", "Cancel"), Msg::Cancel)
                ]
                .align_y(Alignment::Center)
                .spacing(5),
            );
        }
        let message = if t.state == State::Waiting && t.text.is_empty() && !self.connected {
            tr(
                "连接已断开，重连后可恢复",
                "Disconnected. Reconnect to resume.",
            )
        } else {
            t.text.as_str()
        };
        if matches!(
            t.state,
            State::Failed | State::Waiting | State::Retrying | State::Paused
        ) && !message.is_empty()
        {
            body = body.push(
                text(message)
                    .size(12)
                    .color(status)
                    .wrapping(text::Wrapping::WordOrGlyph),
            );
        }
        if self.forgetting.as_ref() == Some(key) {
            body = body.push(
                container(
                    row![
                        icon("CircleAlert", 15, color!(0xb67723)),
                        text(tr(
                            "移除续传记录并保留文件？",
                            "Remove the resume record and keep the files?"
                        ))
                        .size(12)
                        .color(color!(0x81521a))
                        .width(Fill),
                        action("", tr("取消", "Cancel"), Msg::Cancel),
                        action(
                            "",
                            tr("确认移除", "Remove"),
                            Msg::ConfirmForget(key.clone())
                        )
                    ]
                    .align_y(Alignment::Center)
                    .spacing(5),
                )
                .padding([5, 7])
                .style(|_| container::Style {
                    border: Border::default().rounded(5),
                    ..container::background(color!(0xfff6e8))
                }),
            );
        }
        container(body).padding([8, 12]).width(Fill).into()
    }

    pub fn view<'a>(&'a self, host: &'a str) -> Element<'a, Msg> {
        let head = row![
            icon("ArrowRightLeft", 16, BLUE),
            text(tr("传输", "Transfers"))
                .size(14)
                .color(INK)
                .font(bold()),
            container(space())
                .width(1)
                .height(15)
                .style(|_| container::background(LINE)),
            container(
                text(host)
                    .size(12)
                    .color(DIM)
                    .wrapping(text::Wrapping::None)
            )
            .width(Fill)
            .clip(true),
            action(
                "FolderOpen",
                tr("打开下载目录", "Downloads"),
                Msg::Downloads
            ),
            action("ChevronDown", tr("收起", "Collapse"), Msg::Hide)
        ]
        .align_y(Alignment::Center)
        .spacing(6);
        let mut panel = column![
            container(head)
                .padding([6, 10])
                .style(|_| container::background(color!(0xf5f8fc))),
            divider()
        ];
        if self.tasks.is_empty() {
            panel = panel.push(
                container(
                    row![
                        icon("Files", 21, color!(0x90aac7)),
                        text(tr("暂无传输任务", "No transfers")).size(14).color(DIM)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(8),
                )
                .center(Fill),
            );
        } else {
            let mut list = column![].width(Fill);
            let (mut running, mut done) = (0, 0);
            for (i, t) in self.tasks.iter().enumerate() {
                if t.state.active() {
                    running += 1;
                }
                if t.state == State::Complete {
                    done += 1;
                }
                if i > 0 {
                    list = list.push(divider());
                }
                list = list.push(self.task(t));
            }
            let pending = self.tasks.len() - running - done;
            let mut counts = Vec::new();
            for (label, n) in [
                (tr("传输中", "Active"), running),
                (tr("待处理", "Pending"), pending),
                (tr("已完成", "Done"), done),
            ] {
                if n > 0 {
                    counts.push(format!("{label} {n}"));
                }
            }
            let mut foot = row![
                text(counts.join(" · ")).size(12).color(BLUE),
                space::horizontal()
            ]
            .align_y(Alignment::Center);
            if done > 0 {
                foot = foot.push(action(
                    "Eraser",
                    tr("清除已完成", "Clear done"),
                    Msg::ClearDone,
                ));
            }
            panel = panel
                .push(scrollable(list).height(Fill).width(Fill))
                .push(divider())
                .push(
                    container(foot)
                        .padding([0, 10])
                        .height(32)
                        .align_y(Alignment::Center),
                );
        }
        let height = match self.tasks.len() {
            0 => 114,
            1 if self.limit.is_none()
                && self.forgetting.is_none()
                && matches!(self.tasks[0].state, State::Working | State::Complete) =>
            {
                204
            }
            1 => 258,
            _ => 294,
        };
        container(panel)
            .padding(1)
            .width(410)
            .height(height)
            .style(|_| container::Style {
                border: Border::default().rounded(7).width(1).color(LINE),
                shadow: Shadow {
                    color: color!(0x254873).scale_alpha(0.15),
                    offset: Vector::new(0., 5.),
                    blur_radius: 18.,
                },
                ..container::background(Color::WHITE)
            })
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
    fn transfer_status_follows_language_and_preserves_file_names() {
        let mut ui = Transfers::default();
        ui.receive(&progress("a", "working", "download"));
        crate::i18n::Language::English.activate();
        assert_eq!(ui.pending().as_deref(), Some("Downloads in progress"));
        assert!(ui.status().starts_with("1 active"));
        assert_eq!(ui.tasks[0].name, "中文.txt");
        ui.receive(&json!({"type":"closed"}));
        assert_eq!(ui.status(), "1 pending");
        crate::i18n::Language::Chinese.activate();
        assert_eq!(ui.status(), "1 项待处理");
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
    fn interrupted_transfer_only_allows_confirmed_removal() {
        let mut ui = Transfers::default();
        ui.receive(&json!({"type":"ready"}));
        ui.receive(&progress("a", "working", "download"));
        ui.update(Msg::Limit("a".into()));
        let mut failed = progress("a", "failed", "download");
        failed["interrupted"] = json!(true);
        ui.receive(&failed);
        assert!(ui.pending().is_none());
        assert!(ui.limit.is_none());
        ui.update(Msg::Limit("a".into()));
        assert!(ui.limit.is_none());
        assert!(ui.update(Msg::Apply("a".into())).is_empty());
        assert!(ui.update(Msg::Resume("a".into())).is_empty());
        ui.update(Msg::Forget("a".into()));
        assert_eq!(
            ui.update(Msg::ConfirmForget("a".into()))[0]["action"],
            "forget"
        );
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

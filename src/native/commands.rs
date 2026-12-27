use crate::i18n::{english, tr};
use crate::native::{icons::icon, view::input_style};
use crate::store::{CommandGroup, recordable};
use iced::widget::{
    button, column, container, row, scrollable, space, stack, text, text_editor, text_input,
};
use iced::{
    Alignment, Border, Color, Element, Fill, Font, Length, Padding, Shadow, Vector, color, font,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

// Replies are broadcast to every tab sharing a profile, including re-opened tabs.
static NEXT_SAVE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub enum Msg {
    Tab(bool),
    Filter(String),
    QuickFilter(String),
    ResetQuick,
    Step(i8),
    Fill(usize),
    Run(usize),
    SaveHistory(usize),
    New,
    Edit(usize),
    Name(String),
    Dir(String),
    UsePath,
    Script(text_editor::Action),
    Save,
    Cancel,
    Remove(usize),
    Clear(bool),
    Confirm,
    Back,
    Hide,
}

#[derive(Clone, Copy)]
enum Confirm {
    Remove(usize),
    Clear { quick: bool },
    Discard,
}

struct Draft {
    index: Option<usize>,
    name: String,
    dir: String,
    script: text_editor::Content,
    changed: bool,
    stale: bool,
}

#[derive(Default)]
pub struct Commands {
    key: String,
    path: String,
    history: Vec<String>,
    groups: Vec<CommandGroup>,
    grouped: bool,
    quick: String,
    quick_index: usize,
    query: String,
    confirm: Option<Confirm>,
    draft: Option<Draft>,
    pending: Option<u64>,
}

fn toast(message: &str) -> Vec<Value> {
    vec![json!({"op":"toast","text":message})]
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

// Keep the entire request on one PTY line. The trailing dot in the multiline
// case protects trailing newlines from shell command-substitution trimming.
fn shell_line(group: &CommandGroup) -> String {
    let mut script = String::new();
    if !group.dir.is_empty() {
        script.push_str("cd ");
        script.push_str(&quote(&group.dir));
        script.push_str(" || exit 1; ");
    }
    script.push_str(&group.commands);
    if !script.contains(['\n', '\t', '!', '\u{2028}', '\u{2029}']) {
        return format!("sh -c {}", quote(&script));
    }
    let mut data = String::with_capacity(script.len());
    for ch in script.chars() {
        match ch {
            '\\' => data.push_str("\\0134"),
            '\n' => data.push_str("\\n"),
            '\t' => data.push_str("\\t"),
            '!' => data.push_str("\\0041"),
            '\'' => data.push_str("\\0047"),
            '\u{2028}' => data.push_str("\\0342\\0200\\0250"),
            '\u{2029}' => data.push_str("\\0342\\0200\\0251"),
            _ => data.push(ch),
        }
    }
    format!(
        "sh -c 'code=$(printf \"%b.\" \"$1\"); exec sh -c \"${{code%.}}\"' sh '{}'",
        data
    )
}

fn line_count(count: usize) -> String {
    let unit = tr("行", if count == 1 { "line" } else { "lines" });
    format!("{count} {unit}")
}

fn line(s: &str, limit: usize) -> String {
    let mut chars = s.chars();
    let mut short = chars
        .by_ref()
        .take(limit)
        .collect::<String>()
        .replace('\n', " ↵ ");
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

const BLUE: Color = color!(0x126cda);
const DIM: Color = color!(0x677d99);
const INK: Color = color!(0x20334a);
const LINE: Color = color!(0xd5e1ed);
const PALE: Color = color!(0xe9f3ff);

fn shadow(y: f32, size: f32) -> Shadow {
    Shadow {
        color: color!(0x254873).scale_alpha(0.13),
        offset: Vector::new(0., y),
        blur_radius: size,
    }
}

fn popover(_: &iced::Theme) -> container::Style {
    container::Style {
        border: Border::default().rounded(7).width(1).color(LINE),
        shadow: shadow(5., 18.),
        ..container::background(Color::WHITE)
    }
}

fn divider<'a>() -> Element<'a, Msg> {
    container(space())
        .width(Fill)
        .height(1)
        .style(|_| container::background(color!(0xe5edf6)))
        .into()
}

fn plain(_: &iced::Theme, status: button::Status) -> button::Style {
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        text_color: if active { BLUE } else { INK },
        border: Border::default().rounded(4),
        ..button::Style::default().with_background(if active {
            color!(0xf0f6ff)
        } else {
            Color::TRANSPARENT
        })
    }
}

fn action(glyph: &'static str, label: &'static str, msg: Msg) -> button::Button<'static, Msg> {
    let run = matches!(msg, Msg::Run(_));
    let primary = matches!(msg, Msg::New | Msg::Save);
    let remove = matches!(msg, Msg::Remove(_) | Msg::Confirm);
    let outline = matches!(msg, Msg::Cancel | Msg::Back | Msg::UsePath | Msg::Clear(_));
    let ink = if primary {
        Color::WHITE
    } else if run {
        BLUE
    } else if remove {
        color!(0xb43836)
    } else {
        color!(0x506780)
    };
    let mut body = row![].spacing(4).align_y(Alignment::Center);
    if !glyph.is_empty() {
        body = body.push(icon(glyph, 14, ink));
    }
    if !label.is_empty() {
        body = body.push(text(label).size(13).wrapping(text::Wrapping::None));
    }
    button(body)
        .padding([5, if run || primary { 10 } else { 7 }])
        .on_press(msg)
        .style(move |_, s| {
            let hover = matches!(s, button::Status::Hovered | button::Status::Pressed);
            let bg = match (primary, run, remove, hover) {
                (true, _, _, true) => color!(0x075abc),
                (true, _, _, _) => BLUE,
                (_, true, _, true) => color!(0xd6eaff),
                (_, true, _, _) => PALE,
                (_, _, true, true) => color!(0xffebea),
                (_, _, _, true) => color!(0xedf5ff),
                _ if outline => Color::WHITE,
                _ => Color::TRANSPARENT,
            };
            button::Style {
                text_color: if s == button::Status::Disabled {
                    DIM
                } else if hover && !primary && !remove {
                    BLUE
                } else {
                    ink
                },
                border: Border::default()
                    .rounded(4)
                    .color(if hover { color!(0x97bce7) } else { LINE })
                    .width(if outline { 1 } else { 0 }),
                shadow: if (primary || outline) && s != button::Status::Pressed {
                    shadow(1., 2.)
                } else {
                    Shadow::default()
                },
                ..button::Style::default().with_background(bg)
            }
        })
}

fn filter_input<'a>(field: iced::widget::TextInput<'a, Msg>) -> Element<'a, Msg> {
    stack![
        field
            .style(input_style)
            .padding(Padding::new(6.).left(28))
            .size(13),
        container(icon("Search", 14, DIM)).padding([7, 8])
    ]
    .into()
}
impl Commands {
    pub fn configure(&mut self, key: &str, init: &Value) {
        *self = Self {
            key: key.into(),
            groups: serde_json::from_value(init["groups"][key].clone()).unwrap_or_default(),
            history: init["commands"][key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| recordable(s))
                .take(200)
                .map(str::to_owned)
                .collect(),
            ..Self::default()
        };
    }

    pub fn set_path(&mut self, path: &str) {
        if self.path != path {
            self.path.clear();
            self.path.push_str(path);
        }
    }

    pub fn dirty(&self) -> bool {
        self.pending.is_some() || self.draft.as_ref().is_some_and(|d| d.changed)
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        if m["key"].as_str() != Some(&self.key) {
            return vec![];
        }
        match m["type"].as_str().unwrap_or_default() {
            "historyEntry" => {
                if let Some(cmd) = m["command"].as_str().filter(|s| recordable(s)) {
                    self.history.retain(|entry| entry != cmd);
                    self.history.insert(0, cmd.to_owned());
                    self.history.truncate(200);
                    self.quick_index = 0;
                }
            }
            "historyCleared" => {
                self.history.clear();
                self.quick.clear();
                self.quick_index = 0;
                if matches!(self.confirm, Some(Confirm::Clear { .. })) {
                    self.confirm = None;
                }
            }
            kind @ ("groups" | "groupsError") => {
                let mine = self.pending.is_some() && self.pending == m["request"].as_u64();
                if mine {
                    self.pending = None;
                }
                // A conflict includes the latest saved groups. Ordinary failures
                // (such as a disk error) leave the last known snapshot intact.
                if kind == "groups" || m["groups"].is_array() {
                    let Ok(groups) = serde::Deserialize::deserialize(&m["groups"]) else {
                        return toast(tr("读取命令组失败", "Could not load command groups"));
                    };
                    self.groups = groups;
                    if let Some(draft) = &mut self.draft {
                        draft.stale = draft.index.is_some();
                    }
                    if matches!(self.confirm, Some(Confirm::Remove(_))) {
                        self.confirm = None;
                    }
                }
                if mine {
                    if kind == "groupsError" {
                        return toast(
                            m["text"]
                                .as_str()
                                .unwrap_or(tr("保存命令组失败", "Could not save command groups")),
                        );
                    }
                    self.draft = None;
                    self.grouped = true;
                    self.query.clear();
                }
            }
            _ => {}
        }
        vec![]
    }

    fn edit(&mut self, index: Option<usize>, seed: &str) -> Vec<Value> {
        if self.draft.is_some() || self.pending.is_some() {
            return vec![];
        }
        if index.is_none() && self.groups.len() >= 100 {
            return toast(tr("已保存 100 个命令组", "You can save up to 100 groups"));
        }
        let (name, dir, commands) = if let Some(i) = index {
            let Some(item) = self.groups.get(i) else {
                return vec![];
            };
            (item.name.clone(), item.dir.clone(), item.commands.as_str())
        } else {
            (String::new(), String::new(), seed)
        };
        self.confirm = None;
        self.draft = Some(Draft {
            index,
            name,
            dir,
            script: text_editor::Content::with_text(commands),
            changed: false,
            stale: false,
        });
        vec![]
    }

    fn write(&mut self, groups: Vec<CommandGroup>) -> Vec<Value> {
        let request = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        self.pending = Some(request);
        vec![json!({"op":"saveGroups","key":self.key,"request":request,
            "base":self.groups,"groups":groups})]
    }

    fn save(&mut self) -> Vec<Value> {
        let Some(d) = self.draft.as_ref() else {
            return vec![];
        };
        let mut item = CommandGroup {
            name: d.name.clone(),
            dir: d.dir.clone(),
            commands: d.script.text().replace("\r\n", "\n"),
        };
        if let Err(e) = item.normalize() {
            return toast(&e.to_string());
        }
        let mut groups = self.groups.clone();
        if let Some(i) = d.index.filter(|_| !d.stale) {
            let Some(entry) = groups.get_mut(i) else {
                return toast(tr("命令组已变更", "This group has changed"));
            };
            *entry = item;
        } else {
            if groups.len() >= 100 {
                return toast(tr("已保存 100 个命令组", "You can save up to 100 groups"));
            }
            groups.insert(0, item);
        }
        self.write(groups)
    }

    fn quick_matches(&self) -> Vec<usize> {
        let query = self.quick.trim().to_lowercase();
        self.history
            .iter()
            .enumerate()
            .filter_map(|(i, cmd)| {
                (query.is_empty() || cmd.to_lowercase().contains(&query)).then_some(i)
            })
            .collect()
    }

    fn quick_scroll(&self) -> Vec<Value> {
        vec![json!({"op":"fileScroll","widget":"quick-history-scroll",
            "y":self.quick_index.saturating_sub(1) * 29})]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        if self.pending.is_some()
            && !matches!(
                msg,
                Msg::Hide | Msg::Fill(_) | Msg::QuickFilter(_) | Msg::Step(_) | Msg::ResetQuick
            )
        {
            return vec![];
        }
        match msg {
            Msg::Tab(grouped) => {
                self.grouped = grouped;
                self.query.clear();
                self.confirm = None;
            }
            Msg::Filter(q) => self.query = q,
            Msg::QuickFilter(q) => {
                self.quick = q;
                self.quick_index = 0;
                return self.quick_scroll();
            }
            Msg::Step(n) => {
                let len = self.quick_matches().len();
                if len > 0 {
                    self.quick_index = (self.quick_index as isize + isize::from(n))
                        .rem_euclid(len as isize) as usize;
                    return self.quick_scroll();
                }
            }
            Msg::ResetQuick => {
                self.quick.clear();
                self.quick_index = 0;
                if matches!(self.confirm, Some(Confirm::Clear { quick: true })) {
                    self.confirm = None;
                }
            }
            Msg::Fill(i) => {
                if let Some(line) = self.history.get(i) {
                    self.quick.clear();
                    return vec![json!({"op":"fill","text":line})];
                }
            }
            Msg::Run(i) => {
                let line = if self.grouped {
                    let Some(mut item) = self.groups.get(i).cloned() else {
                        return vec![];
                    };
                    if let Err(e) = item.normalize() {
                        return toast(&e.to_string());
                    }
                    shell_line(&item)
                } else {
                    let Some(line) = self.history.get(i) else {
                        return vec![];
                    };
                    line.clone()
                };
                return vec![json!({"op":"execute","text":line,"record":false})];
            }
            Msg::SaveHistory(i) => {
                if let Some(seed) = self.history.get(i).cloned() {
                    return self.edit(None, &seed);
                }
            }
            Msg::New => return self.edit(None, ""),
            Msg::Edit(i) => return self.edit(Some(i), ""),
            Msg::Save => return self.save(),
            Msg::Cancel => {
                if self.dirty() {
                    self.confirm = Some(Confirm::Discard);
                } else {
                    self.draft = None;
                }
            }
            Msg::Remove(i) => self.confirm = Some(Confirm::Remove(i)),
            Msg::Clear(quick) => self.confirm = Some(Confirm::Clear { quick }),
            Msg::Back => self.confirm = None,
            Msg::Confirm => match self.confirm.take() {
                Some(Confirm::Remove(i)) if i < self.groups.len() => {
                    let mut groups = self.groups.clone();
                    groups.remove(i);
                    return self.write(groups);
                }
                Some(Confirm::Clear { .. }) => {
                    return vec![json!({"op":"clearHistory","key":self.key})];
                }
                Some(Confirm::Discard) => self.draft = None,
                _ => {}
            },
            Msg::Hide => {
                self.quick.clear();
                if matches!(self.confirm, Some(Confirm::Clear { quick: true })) {
                    self.confirm = None;
                }
                return vec![json!({"op":"closePanel"})];
            }
            msg => {
                let Some(d) = &mut self.draft else {
                    return vec![];
                };
                match msg {
                    Msg::Name(s) => d.name = s,
                    Msg::Dir(s) => d.dir = s,
                    Msg::UsePath => d.dir = self.path.clone(),
                    Msg::Script(action) => {
                        d.changed |= action.is_edit();
                        d.script.perform(action);
                        return vec![];
                    }
                    _ => return vec![],
                }
                d.changed = true;
            }
        }
        vec![]
    }

    fn confirmation(&self, ask: Confirm) -> Element<'_, Msg> {
        let (label, yes) = match ask {
            Confirm::Remove(i) => {
                let name = self
                    .groups
                    .get(i)
                    .map(|g| line(&g.name, 28))
                    .unwrap_or_default();
                let question = if english() {
                    format!("Delete “{name}”?")
                } else {
                    format!("删除「{name}」？")
                };
                (question, tr("删除", "Delete"))
            }
            Confirm::Clear { .. } => (
                tr(
                    "清空此连接的本地历史？",
                    "Clear local history for this connection?",
                )
                .into(),
                tr("清空", "Clear"),
            ),
            Confirm::Discard => (
                tr("放弃未保存的修改？", "Discard unsaved changes?").into(),
                tr("放弃", "Discard"),
            ),
        };
        row![
            icon("CircleAlert", 17, color!(0xc97113)),
            text(label).size(14).width(Fill).color(INK),
            action("", tr("取消", "Cancel"), Msg::Back),
            action("Trash2", yes, Msg::Confirm)
        ]
        .align_y(Alignment::Center)
        .spacing(8)
        .padding(8)
        .into()
    }

    fn editor<'a>(&'a self, draft: &'a Draft) -> Element<'a, Msg> {
        let name = if draft.index.is_some() {
            tr("编辑命令组", "Edit group")
        } else {
            tr("新建命令组", "New group")
        };
        let save = if self.pending.is_some() {
            tr("保存中", "Saving…")
        } else if draft.stale {
            tr("另存为新组", "Save as new group")
        } else {
            tr("保存", "Save")
        };
        let head = row![
            icon("SquareTerminal", 17, BLUE),
            text(name).size(14).color(INK),
            text_input(tr("名称", "Name"), &draft.name)
                .width(Length::FillPortion(2))
                .style(input_style)
                .size(14)
                .padding(6)
                .on_input(Msg::Name),
            text_input(
                tr("执行目录（可选）", "Working directory (optional)"),
                &draft.dir
            )
            .width(Length::FillPortion(if english() { 3 } else { 2 }))
            .style(input_style)
            .size(14)
            .padding(6)
            .on_input(Msg::Dir),
            action(
                "FolderOpen",
                tr("文件面板目录", "Use Files path"),
                Msg::UsePath
            )
            .on_press_maybe(self.path.starts_with('/').then_some(Msg::UsePath)),
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        let status = if draft.stale {
            tr("命令组已在其他标签修改", "Group changed in another tab").to_owned()
        } else {
            line_count(draft.script.line_count())
        };
        let foot = row![
            text(status)
                .size(12)
                .color(if draft.stale { color!(0xbc413c) } else { DIM }),
            space::horizontal(),
            action("", tr("取消", "Cancel"), Msg::Cancel),
            action("Save", save, Msg::Save)
                .on_press_maybe(self.pending.is_none().then_some(Msg::Save))
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        column![
            head,
            text_editor(&draft.script)
                .font(Font::MONOSPACE)
                .style(|_, s| text_editor::Style {
                    background: color!(0xf9fbfd).into(),
                    value: INK,
                    placeholder: DIM,
                    selection: color!(0xc7ddf8),
                    border: Border::default().rounded(4).width(1).color(
                        if matches!(s, text_editor::Status::Focused { .. }) {
                            BLUE
                        } else {
                            LINE
                        }
                    )
                })
                .size(14)
                .height(Fill)
                .padding(8)
                .placeholder(tr("每行一条命令", "One command per line"))
                .on_action(Msg::Script),
            foot
        ]
        .padding(8)
        .spacing(5)
        .height(Fill)
        .into()
    }

    pub fn view(&self) -> Element<'_, Msg> {
        if let Some(ask) = self
            .confirm
            .filter(|c| !matches!(c, Confirm::Clear { quick: true }))
        {
            return self.confirmation(ask);
        }
        if let Some(draft) = &self.draft {
            return self.editor(draft);
        }
        let mut tabs = row![].spacing(2).align_y(Alignment::Center);
        for (grouped, glyph, name) in [
            (false, "History", tr("历史命令", "History")),
            (true, "Layers", tr("保存的命令组", "Saved groups")),
        ] {
            let active = grouped == self.grouped;
            let ink = if active { BLUE } else { color!(0x536882) };
            let tab = button(
                row![
                    icon(glyph, 15, ink),
                    text(name).size(13).wrapping(text::Wrapping::None)
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([5, 9])
            .height(26)
            .on_press(Msg::Tab(grouped))
            .style(move |theme, s| {
                if !active {
                    return button::Style {
                        text_color: ink,
                        ..plain(theme, s)
                    };
                }
                button::Style {
                    border: Border::default().color(LINE).width(1).rounded(4),
                    text_color: BLUE,
                    shadow: shadow(1., 3.),
                    ..button::Style::default().with_background(Color::WHITE)
                }
            });
            tabs = tabs.push(tab);
        }
        let switch = container(tabs).padding(2).style(|_| container::Style {
            border: Border::default().rounded(5),
            ..container::background(color!(0xedf2f8))
        });
        let hint = if self.grouped {
            tr("名称、目录或命令", "Name, directory or command")
        } else {
            tr("搜索历史命令", "Search history")
        };
        let filter_field = filter_input(text_input(hint, &self.query).on_input(Msg::Filter));
        let mut bar = row![
            switch,
            container(container(filter_field).max_width(225)).width(Fill)
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !self.grouped {
            bar = bar.push(
                action("Trash2", tr("清空", "Clear"), Msg::Clear(false))
                    .on_press_maybe((!self.history.is_empty()).then_some(Msg::Clear(false))),
            );
        }
        bar = bar.push(action("Plus", tr("新建命令组", "New group"), Msg::New));
        let filter = self.query.trim().to_lowercase();
        let mut list = column![].width(Fill);
        let mut count = 0;
        if self.grouped {
            for (i, g) in self.groups.iter().enumerate() {
                if !filter.is_empty()
                    && ![&g.name, &g.dir, &g.commands]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&filter))
                {
                    continue;
                }
                count += 1;
                let dir = if g.dir.is_empty() {
                    tr("终端当前目录", "Current shell directory")
                } else {
                    &g.dir
                };
                let summary = column![
                    text(&g.name)
                        .size(14)
                        .wrapping(text::Wrapping::None)
                        .font(Font {
                            weight: font::Weight::Semibold,
                            ..super::ui_font()
                        }),
                    row![
                        icon("Folder", 13, DIM),
                        text(line(dir, 48))
                            .wrapping(text::Wrapping::None)
                            .size(12)
                            .color(DIM)
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                ]
                .spacing(3);
                let entry = row![
                    icon("Layers", 16, BLUE),
                    container(summary).width(Length::FillPortion(2)).clip(true),
                    container(
                        text(line(g.commands.trim(), 140))
                            .font(Font::MONOSPACE)
                            .size(13)
                            .wrapping(text::Wrapping::None)
                            .color(color!(0x52687f))
                    )
                    .width(Length::FillPortion(3))
                    .clip(true),
                    text(line_count(g.commands.split('\n').count()))
                        .size(12)
                        .color(DIM)
                ]
                .spacing(9)
                .align_y(Alignment::Center);
                let tools = row![
                    button(entry)
                        .padding([5, 4])
                        .width(Fill)
                        .clip(true)
                        .style(plain)
                        .on_press(Msg::Edit(i)),
                    action("Pencil", tr("编辑", "Edit"), Msg::Edit(i)),
                    action("Trash2", tr("删除", "Delete"), Msg::Remove(i)),
                    action("Play", tr("执行", "Run"), Msg::Run(i)),
                ]
                .align_y(Alignment::Center)
                .spacing(6)
                .padding([3, 12]);
                list = list.push(tools).push(divider());
            }
        } else {
            for (i, cmd) in self.history.iter().enumerate() {
                if !filter.is_empty() && !cmd.to_lowercase().contains(&filter) {
                    continue;
                }
                count += 1;
                let entry = row![
                    icon("Terminal", 16, BLUE),
                    text(line(cmd, 175))
                        .size(13)
                        .font(Font::MONOSPACE)
                        .wrapping(text::Wrapping::None)
                ]
                .align_y(Alignment::Center)
                .spacing(9);
                let tools = row![
                    button(entry)
                        .padding([5, 4])
                        .width(Fill)
                        .clip(true)
                        .style(plain)
                        .on_press(Msg::Fill(i)),
                    action("CornerDownLeft", tr("填入", "Insert"), Msg::Fill(i)),
                    action("Save", tr("保存为组", "Save as group"), Msg::SaveHistory(i)),
                    action("Play", tr("执行", "Run"), Msg::Run(i)),
                ]
                .align_y(Alignment::Center)
                .spacing(6)
                .padding([3, 12]);
                list = list.push(tools).push(divider());
            }
        }
        let rows: Element<'_, Msg> = if count == 0 {
            let empty = if !filter.is_empty() {
                tr("没有匹配的命令", "No matching commands")
            } else if self.grouped {
                tr("暂无命令组", "No saved groups")
            } else {
                tr("暂无历史命令", "No command history")
            };
            container(
                row![
                    icon(
                        if self.grouped { "Layers" } else { "History" },
                        21,
                        color!(0x90aac7)
                    ),
                    text(empty).size(14).color(DIM)
                ]
                .align_y(Alignment::Center)
                .spacing(8),
            )
            .center(Fill)
            .into()
        } else {
            scrollable(list).height(Fill).width(Fill).into()
        };
        column![container(bar).padding([5, 10]), divider(), rows]
            .height(Fill)
            .into()
    }
    pub fn history(&self) -> Element<'_, Msg> {
        let head = row![
            icon("History", 16, BLUE),
            text(tr("历史命令", "History"))
                .size(14)
                .color(INK)
                .font(Font {
                    weight: font::Weight::Semibold,
                    ..super::ui_font()
                }),
            space::horizontal(),
            action("Trash2", tr("清空", "Clear"), Msg::Clear(true))
                .on_press_maybe((!self.history.is_empty()).then_some(Msg::Clear(true))),
            action("ChevronDown", tr("收起", "Collapse"), Msg::Hide)
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        let mut panel = column![
            container(head)
                .padding([5, 10])
                .style(|_| container::background(color!(0xf5f8fc))),
            divider()
        ];
        if let Some(ask @ Confirm::Clear { quick: true }) = self.confirm {
            panel = panel.push(self.confirmation(ask));
        } else {
            let matches = self.quick_matches();
            let selected = matches.get(self.quick_index).copied();
            let mut list = column![].spacing(2).padding([0, 6]);
            for i in matches {
                let active = Some(i) == selected;
                let body = row![
                    icon("Terminal", 14, if active { BLUE } else { DIM }),
                    text(line(&self.history[i], 86))
                        .font(Font::MONOSPACE)
                        .wrapping(text::Wrapping::None)
                        .size(13)
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                let item = button(body)
                    .clip(true)
                    .height(27)
                    .width(Fill)
                    .padding([5, 7])
                    .on_press(Msg::Fill(i))
                    .style(move |theme, s| {
                        if active {
                            button::Style {
                                text_color: BLUE,
                                border: Border::default().rounded(4),
                                ..button::Style::default().with_background(PALE)
                            }
                        } else {
                            plain(theme, s)
                        }
                    });
                list = list.push(item);
            }
            let quick = text_input(tr("搜索历史命令", "Search history"), &self.quick)
                .id("history-search")
                .on_input(Msg::QuickFilter)
                .on_submit_maybe(selected.map(Msg::Fill));
            panel = panel.push(container(filter_input(quick)).padding([6, 9]));
            if selected.is_none() {
                list = list.push(
                    container(
                        text(if self.quick.is_empty() {
                            tr("暂无历史命令", "No command history")
                        } else {
                            tr("没有匹配的命令", "No matching commands")
                        })
                        .color(DIM)
                        .size(13),
                    )
                    .center_x(Fill)
                    .padding(10),
                );
            }
            panel = panel.push(scrollable(list).id("quick-history-scroll").width(Fill));
        }
        container(panel)
            .padding(1)
            .style(popover)
            .width(460)
            .max_height(300)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "dev@[example]:22";

    fn configured() -> Commands {
        let mut cmd = Commands::default();
        cmd.configure(
            KEY,
            &json!({
                "commands":{(KEY):["pwd","echo x\nwhoami","curl -u one:two example.org"]},
                "groups":{(KEY):[{"name":"列目录","dir":"/a b","commands":"ls"}]}
            }),
        );
        cmd
    }

    #[test]
    fn language_switch_keeps_command_names_and_shell_input() {
        let cmd = configured();
        let payload = shell_line(&cmd.groups[0]);
        crate::i18n::Language::English.activate();
        assert_eq!(line_count(1), "1 line");
        assert_eq!(line_count(4), "4 lines");
        assert_eq!(cmd.groups[0].name, "列目录");
        assert_eq!(shell_line(&cmd.groups[0]), payload);
        crate::i18n::Language::Chinese.activate();
        assert_eq!(line_count(4), "4 行");
    }

    #[test]
    fn shell_payload_is_one_pty_line_and_directory_failure_aborts() {
        let mut g = CommandGroup {
            name: "目录".into(),
            dir: "/a 'b".into(),
            commands: "pwd".into(),
        };
        assert_eq!(
            shell_line(&g),
            format!("sh -c {}", quote(r"cd '/a '\''b' || exit 1; pwd"))
        );
        g.dir.clear();
        g.commands = "echo '!'\n\t\\n\n".into();
        let encoded = shell_line(&g);
        assert!(!encoded.chars().any(char::is_control));
        assert!(!encoded.contains('!'));
        assert!(encoded.ends_with(r"sh 'echo \0047\0041\0047\n\t\0134n\n'"));
    }

    #[test]
    fn profile_isolation_and_history_guards() {
        let mut cmd = configured();
        assert_eq!(cmd.history, ["pwd"]);
        cmd.receive(&json!({"type":"historyCleared","key":"someone else"}));
        assert_eq!(cmd.update(Msg::Fill(0))[0]["text"], "pwd");
        for line in ["echo hi", "pwd", " ls", "sudo --password=hi"] {
            cmd.receive(&json!({"type":"historyEntry","key":KEY,"command":line}));
        }
        assert_eq!(cmd.history, ["pwd", "echo hi"]);
        assert_eq!(cmd.update(Msg::Run(0))[0]["record"], false);
        assert!(cmd.update(Msg::Clear(true)).is_empty());
        assert_eq!(
            cmd.update(Msg::Confirm)[0],
            json!({"op":"clearHistory","key":KEY})
        );
        assert!(!cmd.history.is_empty());
        cmd.receive(&json!({"type":"historyCleared","key":KEY}));
        assert!(cmd.history.is_empty());
    }

    #[test]
    fn quick_history_wraps_within_filtered_results() {
        let mut cmd = configured();
        for line in ["echo hi", "ls", "echo bye"] {
            cmd.receive(&json!({"type":"historyEntry","key":KEY,"command":line}));
        }
        cmd.update(Msg::QuickFilter("EcHo".into()));
        assert_eq!(cmd.quick_matches(), [0, 2]);
        cmd.update(Msg::Step(-1));
        assert_eq!(cmd.quick_index, 1);
        cmd.update(Msg::Step(1));
        assert_eq!(cmd.quick_index, 0);
        cmd.update(Msg::ResetQuick);
        assert_eq!(cmd.quick_matches(), [0, 1, 2, 3]);
    }

    #[test]
    fn saved_group_requires_backend_ack_and_preserves_draft_on_error() {
        let mut cmd = configured();
        cmd.set_path("/data/test");
        cmd.update(Msg::SaveHistory(0));
        cmd.update(Msg::UsePath);
        assert_eq!(cmd.update(Msg::Save)[0]["op"], "toast");
        cmd.update(Msg::Name("  工作目录 ".into()));
        let request = cmd.update(Msg::Save).remove(0);
        assert_eq!(request["op"], "saveGroups");
        assert_eq!(
            request["groups"][0],
            json!({"name":"工作目录","dir":"/data/test","commands":"pwd"})
        );
        assert!(cmd.update(Msg::Save).is_empty());
        cmd.receive(
            &json!({"type":"groupsError","text":"不可写","key":KEY,"request":request["request"]}),
        );
        assert!(cmd.dirty());
        let retry = cmd.update(Msg::Save).remove(0);
        assert_ne!(request["request"], retry["request"]);
        cmd.receive(
            &json!({"type":"groups","groups":retry["groups"],"key":KEY,"request":retry["request"]}),
        );
        assert!(!cmd.dirty());
        assert_eq!(cmd.update(Msg::Run(0))[0]["op"], "execute");
        cmd.update(Msg::Remove(0));
        assert_eq!(
            cmd.update(Msg::Confirm)[0]["groups"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn simultaneous_same_profile_edits_only_acknowledge_the_requesting_tab() {
        let mut a = configured();
        let mut b = configured();
        let edit = |tab: &mut Commands, name: &str| {
            tab.update(Msg::Edit(0));
            tab.update(Msg::Name(name.into()));
            tab.update(Msg::Save).remove(0)
        };
        let first = edit(&mut a, "先保存");
        let second = edit(&mut b, "后保存");
        assert_eq!(first["base"], second["base"]);
        assert_ne!(first["request"], second["request"]);
        let success =
            json!({"type":"groups","key":KEY,"request":first["request"],"groups":first["groups"]});
        a.receive(&success);
        b.receive(&success);
        assert!(!a.dirty());
        assert_eq!(b.pending, second["request"].as_u64());
        assert_eq!(b.draft.as_ref().unwrap().name, "后保存");
        assert!(b.update(Msg::Save).is_empty());
        let conflict = json!({"type":"groupsError","key":KEY,"request":second["request"],
            "groups":first["groups"],"text":"其他标签已修改"});
        assert!(a.receive(&conflict).is_empty());
        assert_eq!(
            b.receive(&conflict),
            vec![json!({"op":"toast","text":"其他标签已修改"})]
        );
        assert!(b.dirty());
        assert!(b.pending.is_none());
        let retry = b.update(Msg::Save).remove(0);
        assert_eq!(retry["base"], first["groups"]);
        assert_eq!(retry["groups"][0]["name"], "后保存");
        assert_eq!(retry["groups"][1]["name"], "先保存");
    }

    #[test]
    fn edit_in_another_tab_does_not_overwrite_the_reordered_group() {
        let mut cmd = configured();
        cmd.update(Msg::Edit(0));
        cmd.update(Msg::Name("本地草稿".into()));
        let changed = json!([{"name":"新的目录","commands":"ls","dir":"/"}]);
        cmd.receive(&json!({"type":"groups","groups":changed,"key":KEY}));
        let req = cmd.update(Msg::Save).remove(0);
        assert_eq!(req["groups"][0]["name"], "本地草稿");
        assert_eq!(req["groups"][1], changed[0]);
    }
}

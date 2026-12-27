use super::*;
use crate::native::{icons::icon, view::input_style};
use iced::{
    Alignment, Color, Fill, Font, Pixels,
    widget::{
        button, checkbox, column, container, row, scrollable, space, text, text_editor, text_input,
    },
};

const LINE: f32 = 21.;
const MAX_LOG: usize = 2 * 1024 * 1024;

pub(super) enum Dialog {
    Name {
        op: &'static str,
        path: String,
        name: String,
    },
    Move(Move),
    Mode(Permissions),
    Editor(Editor),
    Preview(Preview),
}

pub(super) struct Move {
    pub paths: Vec<String>,
    pub target: String,
    pub done: usize,
    pub stop: bool,
}

pub(super) struct Permissions {
    pub path: String,
    pub mode: String,
    pub attrs: Value,
}

impl Permissions {
    pub fn parsed(&self) -> Option<u32> {
        let original = self.attrs["mode"].as_u64()? as u32;
        let special = original & 0o7000;
        if !(3..=4).contains(&self.mode.len())
            || !self.mode.bytes().all(|b| matches!(b, b'0'..=b'7'))
        {
            return None;
        }
        let n = u32::from_str_radix(&self.mode, 8).ok()?;
        if self.mode.len() == 4 && n & 0o7000 != special {
            return None;
        }
        Some(special | n)
    }

    pub fn request(&self) -> Option<Value> {
        let m = self.parsed()?;
        if self.attrs["mode"] == m
            || self.attrs["uid"].as_u64().is_none()
            || self.attrs["gid"].as_u64().is_none()
            || !matches!(field(&self.attrs, "kind"), "directory" | "file")
        {
            return None;
        }
        Some(
            json!({"op":"chmod","path":self.path,"mode":m,"previous":self.attrs["mode"],
            "uid":self.attrs["uid"],"gid":self.attrs["gid"],"kind":self.attrs["kind"]}),
        )
    }
}

pub(super) struct Editor {
    pub path: String,
    pub token: String,
    pub content: text_editor::Content,
    pub pending: bool,
    pub changed: bool,
    pub discard: bool,
    pub blocked: bool,
}

impl Editor {
    // The native editor allocates a layout object for each line. A 2 MiB
    // file consisting of newlines can cost much more than its size on disk.
    pub fn fits(text: &str, existing_lines: usize) -> bool {
        text.len() <= 2 * 1024 * 1024
            && text
                .split(['\n', '\r'])
                .enumerate()
                .all(|(i, line)| i + existing_lines < 100_000 && line.len() <= 256 * 1024)
    }

    pub fn new(m: &Value) -> Self {
        Self {
            path: field(m, "path").to_owned(),
            token: field(m, "token").to_owned(),
            content: text_editor::Content::with_text(field(m, "text")),
            pending: false,
            changed: false,
            discard: false,
            blocked: false,
        }
    }

    pub fn request(&mut self) -> Vec<Value> {
        if self.blocked || self.pending || !self.changed {
            return vec![];
        }
        let content = self.content.text();
        if content.len() > 2 * 1024 * 1024 {
            return vec![toast("内容超过 2 MiB，未保存")];
        }
        self.pending = true;
        self.discard = false;
        vec![json!({"op":"save","token":self.token,"path":self.path,"text":content})]
    }
}

pub(super) struct Preview {
    pub path: String,
    pub token: u64,
    pub mode: &'static str,
    pub pending: bool,
    pub paused: bool,
    pub failed: bool,
    pub more: bool,
    pub follow: bool,
    pub offset: f32,
    pub rows: VecDeque<String>,
    partial: bool,
    trimmed: bool,
    size: usize,
}

impl Preview {
    pub fn new(path: String, token: u64, mode: &'static str) -> Self {
        Self {
            path,
            token,
            mode,
            pending: false,
            paused: false,
            failed: false,
            more: false,
            follow: true,
            offset: 0.,
            rows: VecDeque::new(),
            partial: false,
            trimmed: false,
            size: 0,
        }
    }

    pub fn request(&mut self, start: bool) -> Vec<Value> {
        if self.pending
            || self.failed
            || self.paused
            || (!start && self.mode != "live" && !self.more)
        {
            return vec![];
        }
        self.pending = true;
        vec![
            json!({"op":"preview","token":self.token,"path":self.path,"mode":self.mode,"start":start}),
        ]
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        if !self.pending
            || m["token"] != self.token
            || m["path"] != self.path
            || m["mode"] != self.mode
        {
            return vec![];
        }
        self.pending = false;
        self.more = m["more"] == true;
        if m["reset"] == true {
            self.rows.clear();
            self.follow = true;
            self.size = 0;
            self.partial = false;
            self.trimmed = false;
        }
        let raw = field(m, "text");
        if raw.is_empty() {
            return vec![];
        }
        let first = self.rows.is_empty();
        let tail = self.mode == "tail";
        let mut lines = raw.split_terminator('\n');
        if !tail
            && self.partial
            && let Some(last) = self.rows.back_mut()
        {
            self.size -= last.len();
            last.push_str(lines.next().unwrap_or_default());
            if last.ends_with('\r') {
                last.pop();
            }
            if last.len() > 256 * 1024 {
                let cut = last.ceil_char_boundary(last.len() - 256 * 1024);
                last.replace_range(..cut, "…");
                self.trimmed = true;
            }
            self.size += last.len();
        }
        self.partial = !raw.ends_with('\n');
        let mut added = 0;
        let mut removed = 0;
        for line in lines {
            let s = line.trim_end_matches('\r').to_string();
            self.size += s.len();
            if tail {
                self.rows.insert(added, s)
            } else {
                self.rows.push_back(s)
            }
            added += 1;
        }
        while self.rows.len() > 1 && (self.rows.len() > 2000 || self.size > MAX_LOG) {
            let old = if tail {
                self.rows.pop_back()
            } else {
                self.rows.pop_front()
            };
            if let Some(s) = old {
                self.size -= s.len();
                removed += 1;
                self.trimmed = true;
            }
        }
        if (tail && first) || (self.mode == "live" && self.follow) {
            self.offset = self.rows.len() as f32 * LINE;
        } else if tail {
            self.offset += added as f32 * LINE;
        } else if removed > 0 {
            self.offset = (self.offset - removed as f32 * LINE).max(0.);
        } else if !first {
            return vec![];
        }
        vec![scroll(PREVIEW, self.offset)]
    }
}

fn title_line(symbol: &str, title: impl Into<String>) -> Element<'static, Msg> {
    let title: String = title.into();
    column![
        row![
            icon(symbol, 18, iced::color!(0x126cda)),
            text(title).size(16).width(Fill)
        ]
        .align_y(Alignment::Center)
        .spacing(9),
        container(space().height(1).width(Fill))
            .style(|_| container::Style::default().background(iced::color!(0xd5e1ed)))
    ]
    .spacing(12)
    .into()
}

fn preview_content(p: &Preview) -> Element<'_, Msg> {
    let mut tabs = row![].spacing(6);
    for (mode, title) in [
        ("head", "正向预览"),
        ("tail", "反向预览"),
        ("live", "实时预览"),
    ] {
        let mut tab = button(title).on_press(Msg::Preview(mode));
        if mode != p.mode {
            tab = tab.style(button::text);
        }
        tabs = tabs.push(tab);
    }
    tabs = tabs.push(space().width(Fill)).push(
        button("刷新")
            .style(button::text)
            .on_press(Msg::Preview(p.mode)),
    );
    let first = ((p.offset / LINE) as usize)
        .saturating_sub(36)
        .min(p.rows.len());
    let end = (first + 85).min(p.rows.len());
    let mut lines = column![space().height(first as f32 * LINE)];
    for line in p.rows.range(first..end) {
        lines = lines.push(
            text(line.as_str())
                .size(14)
                .font(Font::MONOSPACE)
                .height(LINE)
                .line_height(Pixels(LINE))
                .wrapping(text::Wrapping::None),
        );
    }
    lines = lines.push(space().height((p.rows.len() - end) as f32 * LINE));
    let body = scrollable(lines)
        .id(PREVIEW)
        .width(Fill)
        .height(if p.rows.len() <= 10 { 195. } else { 345. })
        .direction(scrollable::Direction::Both {
            vertical: Default::default(),
            horizontal: Default::default(),
        })
        .on_scroll(|v| Msg::PreviewScroll(v.absolute_offset().y, v.absolute_offset_reversed().y));
    let label = if p.failed {
        "已停止"
    } else if p.pending {
        "读取中…"
    } else if p.paused {
        "已暂停"
    } else if p.mode == "live" {
        "实时"
    } else if !p.more {
        "已读完"
    } else {
        "已读取"
    };
    let info = format!(
        "{} · {}{} 行",
        label,
        if p.trimmed { "保留 " } else { "" },
        p.rows.len()
    );
    let mut footer = row![text(info).size(13), space().width(Fill)]
        .spacing(5)
        .align_y(Alignment::Center);
    if !p.failed && p.mode == "live" && !p.follow {
        footer = footer.push(button("回到最新").on_press(Msg::Follow));
    }
    if !p.failed && (p.mode == "live" || p.more) {
        let title = match p.mode {
            "live" if p.paused => "继续",
            "live" => "暂停",
            "head" => "后 10 行",
            _ => "前 10 行",
        };
        footer = footer.push(button(title).on_press(Msg::More));
    }
    footer = footer.push(
        button("复制内容")
            .style(button::text)
            .on_press(Msg::CopyDraft),
    );
    let framed = container(body).width(Fill).padding(7).style(|_| {
        container::Style::default()
            .background(iced::color!(0xf9fbfd))
            .border(
                iced::Border::default()
                    .width(1)
                    .rounded(4)
                    .color(iced::color!(0xd5e1ed)),
            )
    });
    column![tabs, framed, footer].spacing(8).into()
}

impl Files {
    pub(super) fn modal(&self) -> Option<Element<'_, Msg>> {
        let dialog = self.dialog.as_ref()?;
        let mut width = 450.;
        let mut actions = row![].spacing(10).align_y(Alignment::Center);
        let mut close_label = "取消";
        let mut submit = None;
        let pending = self.pending.is_some();
        let mut panel = column![].spacing(12);
        match dialog {
            Dialog::Name { op, path, name } => {
                let title = match *op {
                    "mkdir" => "新建文件夹",
                    "createFile" => "新建文件",
                    _ => "重命名",
                };
                let mut input = text_input("名称", name)
                    .id(NAME)
                    .style(input_style)
                    .padding(7);
                if !pending {
                    input = input.on_input(Msg::EditName).on_submit(Msg::ApplyName);
                }
                panel = panel
                    .push(title_line(
                        match *op {
                            "mkdir" => "FolderPlus",
                            "createFile" => "File",
                            _ => "Pencil",
                        },
                        title,
                    ))
                    .push(text(display(if *op == "rename" { parent(path) } else { path })).size(13))
                    .push(input);
                submit = Some(("确定", (!pending).then_some(Msg::ApplyName)));
            }
            Dialog::Move(work) => {
                let n = work.paths.len();
                let target = display(&work.target);
                panel = panel.push(title_line("FolderOpen", format!("移动到 {target}？")));
                let mut items = column![].spacing(3);
                for path in work.paths.iter().take(100) {
                    items = items.push(text(display(basename(path))).size(14));
                }
                if n > 100 {
                    items = items.push(text(format!("共 {n} 项")));
                }
                panel = panel.push(container(scrollable(items)).max_height(190));
                if pending {
                    close_label = "停止后续移动";
                    actions = actions.push(text(format!("移动中 · {}/{}", work.done + 1, n)));
                } else {
                    submit = Some(("移动", Some(Msg::ConfirmMove)));
                }
            }
            Dialog::Mode(perms) => {
                panel = panel
                    .push(title_line("LockKeyhole", "文件权限"))
                    .push(text(display(&perms.path)).size(13));
                if let Some(original) = perms.attrs["mode"].as_u64() {
                    let mode = perms.parsed();
                    panel = panel.push(
                        text(format!(
                            "UID  {}      GID  {}",
                            perms.attrs["uid"], perms.attrs["gid"]
                        ))
                        .size(13),
                    );
                    let mut grid = column![].spacing(8);
                    for (i, role) in ["所有者", "用户组", "其他用户"].iter().enumerate() {
                        let mut line = row![text(*role).width(85)]
                            .align_y(Alignment::Center)
                            .spacing(20);
                        for (j, title) in ["读取", "写入", "执行"].iter().enumerate() {
                            let bit = 1 << (8 - i * 3 - j);
                            let mut check =
                                checkbox(mode.unwrap_or_default() & bit != 0).label(*title);
                            if !pending && mode.is_some() {
                                check = check.on_toggle(move |_| Msg::ModeBit(bit));
                            }
                            line = line.push(check);
                        }
                        grid = grid.push(line);
                    }
                    let mut input = text_input("644", &perms.mode).style(input_style).width(100);
                    if !pending {
                        input = input.on_input(Msg::Mode);
                    }
                    panel = panel.push(grid).push(
                        row![text("八进制").width(85), input]
                            .spacing(20)
                            .align_y(Alignment::Center),
                    );
                    if mode.is_none() {
                        panel = panel.push(
                            text("输入 3 位八进制权限，或保留原特殊位。")
                                .color(Color::from_rgb8(176, 54, 50)),
                        );
                    } else if perms.attrs["uid"].is_null() || perms.attrs["gid"].is_null() {
                        panel = panel.push(text("归属信息不完整，仅可查看。"));
                    } else if original & 0o7000 != 0 {
                        panel = panel.push(text(format!("保留特殊位 {:o}", original & 0o7000)));
                    }
                    submit = Some((
                        "应用",
                        (!pending && perms.request().is_some()).then_some(Msg::ApplyMode),
                    ));
                } else if self.error.is_empty() {
                    panel = panel.push(text("读取中…"));
                }
            }
            Dialog::Editor(ed) => {
                width = 920.;
                close_label = "关闭";
                let editor = text_editor(&ed.content)
                    .id("sftp-editor")
                    .size(14)
                    .font(Font::MONOSPACE)
                    .on_action(Msg::Edit)
                    .height(380)
                    .key_binding(|key| match key.key.as_ref() {
                        Key::Character(ch)
                            if key.modifiers.command() && ch.eq_ignore_ascii_case("s") =>
                        {
                            Some(text_editor::Binding::Custom(Msg::Save))
                        }
                        Key::Named(Named::Tab) => Some(text_editor::Binding::Insert('\t')),
                        _ => text_editor::Binding::from_key_press(key),
                    });
                panel = panel
                    .push(title_line("SquarePen", display(&ed.path)))
                    .push(editor);
                let label = if ed.pending {
                    "正在保存…"
                } else if ed.changed {
                    "未保存"
                } else {
                    "UTF-8"
                };
                actions = actions
                    .push(text(format!("{} 行 · {}", ed.content.line_count(), label)).size(13))
                    .push(
                        button("复制草稿")
                            .style(button::text)
                            .on_press(Msg::CopyDraft),
                    );
                if ed.discard {
                    panel = panel.push(text(if ed.pending {
                        "保存结果尚未确认，关闭不会撤销服务器写入。"
                    } else {
                        "放弃未保存的修改？"
                    }));
                    actions = actions.push(
                        button("放弃修改")
                            .style(button::danger)
                            .on_press(Msg::Discard),
                    );
                }
                submit = Some((
                    "保存到服务器",
                    (ed.changed && !ed.pending && !ed.blocked).then_some(Msg::Save),
                ));
            }
            Dialog::Preview(p) => {
                width = 840.;
                close_label = "关闭";
                panel = panel
                    .push(title_line("Eye", display(&p.path)))
                    .push(preview_content(p));
            }
        }
        if !self.error.is_empty() {
            panel = panel.push(
                text(self.error.as_str())
                    .size(13)
                    .color(Color::from_rgb8(181, 42, 42)),
            );
        }
        actions = actions.push(space().width(Fill)).push(
            button(close_label)
                .style(button::secondary)
                .on_press(Msg::Cancel),
        );
        if let Some((label, msg)) = submit {
            actions = actions.push(button(label).on_press_maybe(msg));
        }
        let body = scrollable(panel.push(actions).width(Fill))
            .height(iced::Length::Shrink)
            .width(Fill);
        Some(
            container(body)
                .padding(18)
                .width(width)
                .style(|_| container::Style {
                    border: iced::Border::default()
                        .rounded(8)
                        .width(1)
                        .color(iced::color!(0xd5e1ed)),
                    shadow: iced::Shadow {
                        color: iced::color!(0x20334a).scale_alpha(0.16),
                        offset: iced::Vector::new(0., 6.),
                        blur_radius: 22.,
                    },
                    ..container::Style::default().background(Color::WHITE)
                })
                .into(),
        )
    }
}

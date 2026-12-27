use crate::store::{CommandGroup, recordable};
use iced::widget::{
    button, column, container, row, scrollable, space, text, text_editor, text_input,
};
use iced::{Alignment, Element, Fill, color};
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

fn action(label: &str, msg: Msg) -> Element<'_, Msg> {
    button(text(label).size(13))
        .padding([5, 8])
        .style(button::subtle)
        .on_press(msg)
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
                        return toast("读取命令组失败");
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
                        return toast(m["text"].as_str().unwrap_or("保存命令组失败"));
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
            return toast("已保存 100 个命令组");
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
                return toast("命令组已变更");
            };
            *entry = item;
        } else {
            if groups.len() >= 100 {
                return toast("已保存 100 个命令组");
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
            Confirm::Remove(i) => (
                format!(
                    "删除「{}」？",
                    self.groups
                        .get(i)
                        .map(|g| line(&g.name, 28))
                        .unwrap_or_default()
                ),
                "删除",
            ),
            Confirm::Clear { .. } => ("清空此连接的本地历史？".into(), "清空"),
            Confirm::Discard => ("放弃未保存的修改？".into(), "放弃"),
        };
        row![
            text(label).size(14).width(Fill),
            action("取消", Msg::Back),
            button(text(yes).size(13))
                .padding([5, 10])
                .style(button::danger)
                .on_press(Msg::Confirm)
        ]
        .align_y(Alignment::Center)
        .spacing(8)
        .padding(8)
        .into()
    }

    fn editor<'a>(&'a self, draft: &'a Draft) -> Element<'a, Msg> {
        let name = if draft.index.is_some() {
            "编辑命令组"
        } else {
            "新建命令组"
        };
        let save = if self.pending.is_some() {
            "保存中"
        } else if draft.stale {
            "另存为新组"
        } else {
            "保存"
        };
        let head = row![
            text(name).size(14),
            text_input("名称", &draft.name)
                .size(14)
                .padding(6)
                .on_input(Msg::Name),
            text_input("执行目录（可选）", &draft.dir)
                .size(14)
                .padding(6)
                .on_input(Msg::Dir),
            button(text("文件面板目录").size(13))
                .style(button::subtle)
                .padding([6, 8])
                .on_press_maybe(self.path.starts_with('/').then_some(Msg::UsePath)),
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        let status = if draft.stale {
            "命令组已在其他标签修改".to_owned()
        } else {
            format!("{} 行", draft.script.line_count())
        };
        let foot = row![
            text(status).size(12).color(color!(0x62758a)),
            space::horizontal(),
            action("取消", Msg::Cancel),
            button(text(save).size(13))
                .padding([5, 13])
                .on_press_maybe(self.pending.is_none().then_some(Msg::Save))
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        column![
            head,
            text_editor(&draft.script)
                .size(14)
                .height(Fill)
                .padding(8)
                .placeholder("每行一条命令")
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
        let mut bar = row![].spacing(6).align_y(Alignment::Center);
        for (grouped, name) in [(false, "历史命令"), (true, "保存的命令组")] {
            let tab = button(text(name).size(13))
                .padding([6, 12])
                .on_press(Msg::Tab(grouped));
            bar = bar.push(if grouped == self.grouped {
                tab
            } else {
                tab.style(button::subtle)
            });
        }
        let hint = if self.grouped {
            "名称、目录或命令"
        } else {
            "搜索历史命令"
        };
        bar = bar.push(
            text_input(hint, &self.query)
                .size(13)
                .padding(6)
                .on_input(Msg::Filter),
        );
        if !self.grouped {
            bar = bar.push(
                button(text("清空").size(13))
                    .style(button::subtle)
                    .on_press_maybe((!self.history.is_empty()).then_some(Msg::Clear(false))),
            );
        }
        bar = bar.push(
            button(text("＋ 新建命令组").size(13))
                .padding([6, 10])
                .on_press(Msg::New),
        );
        let filter = self.query.trim().to_lowercase();
        let mut list = column![].spacing(3).padding([0, 8]);
        let mut count = 0;
        if self.grouped {
            for (i, group) in self.groups.iter().enumerate() {
                if !filter.is_empty()
                    && ![&group.name, &group.dir, &group.commands]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&filter))
                {
                    continue;
                }
                count += 1;
                let dir = if group.dir.is_empty() {
                    "终端当前目录"
                } else {
                    &group.dir
                };
                let entry = column![
                    text(&group.name)
                        .wrapping(text::Wrapping::None)
                        .size(14)
                        .color(color!(0x1267c5)),
                    text(format!(
                        "{}   ·   {}",
                        line(dir, 48),
                        line(group.commands.trim(), 100)
                    ))
                    .wrapping(text::Wrapping::None)
                    .size(12)
                    .color(color!(0x62758a)),
                ]
                .spacing(3);
                list = list.push(
                    row![
                        button(entry)
                            .padding([5, 7])
                            .width(Fill)
                            .clip(true)
                            .style(button::background)
                            .on_press(Msg::Edit(i)),
                        action("编辑", Msg::Edit(i)),
                        action("删除", Msg::Remove(i)),
                        action("执行", Msg::Run(i)),
                    ]
                    .align_y(Alignment::Center)
                    .spacing(5),
                );
            }
        } else {
            for (i, cmd) in self.history.iter().enumerate() {
                if !filter.is_empty() && !cmd.to_lowercase().contains(&filter) {
                    continue;
                }
                count += 1;
                list = list.push(
                    row![
                        button(text(line(cmd, 175)).size(14).wrapping(text::Wrapping::None))
                            .width(Fill)
                            .clip(true)
                            .padding([6, 7])
                            .style(button::background)
                            .on_press(Msg::Fill(i)),
                        action("填入", Msg::Fill(i)),
                        action("保存为组", Msg::SaveHistory(i)),
                        action("执行", Msg::Run(i)),
                    ]
                    .align_y(Alignment::Center)
                    .spacing(5),
                );
            }
        }
        let rows: Element<'_, Msg> = if count == 0 {
            let empty = if !filter.is_empty() {
                "没有匹配的命令"
            } else if self.grouped {
                "暂无命令组"
            } else {
                "暂无历史命令"
            };
            container(text(empty).size(14).color(color!(0x75889f)))
                .center(Fill)
                .into()
        } else {
            scrollable(list).height(Fill).width(Fill).into()
        };
        column![bar, rows].spacing(7).padding(8).height(Fill).into()
    }

    pub fn history(&self) -> Element<'_, Msg> {
        let head = row![
            text("历史命令").size(15),
            space::horizontal(),
            button(text("清空").size(13))
                .padding([5, 10])
                .style(button::subtle)
                .on_press_maybe((!self.history.is_empty()).then_some(Msg::Clear(true))),
            action("收起", Msg::Hide)
        ]
        .align_y(Alignment::Center)
        .spacing(6);
        let mut panel = column![head].spacing(7).padding(9);
        if let Some(ask @ Confirm::Clear { quick: true }) = self.confirm {
            panel = panel.push(self.confirmation(ask));
        } else {
            let matches = self.quick_matches();
            let mut list = column![].spacing(2).padding([0, 5]);
            let selected = matches.get(self.quick_index).copied();
            for i in matches {
                let item = button(
                    text(line(&self.history[i], 86))
                        .wrapping(text::Wrapping::None)
                        .size(13),
                )
                .clip(true)
                .height(27)
                .width(Fill)
                .padding([5, 6])
                .on_press(Msg::Fill(i));
                list = list.push(if Some(i) == selected {
                    item
                } else {
                    item.style(button::background)
                });
            }
            panel = panel.push(
                text_input("搜索历史命令", &self.quick)
                    .id("history-search")
                    .padding(6)
                    .size(13)
                    .on_input(Msg::QuickFilter)
                    .on_submit_maybe(selected.map(Msg::Fill)),
            );
            if selected.is_none() {
                list = list.push(
                    text(if self.quick.is_empty() {
                        "暂无历史命令"
                    } else {
                        "没有匹配的命令"
                    })
                    .color(color!(0x75889f))
                    .size(13),
                );
            }
            panel = panel.push(scrollable(list).id("quick-history-scroll").width(Fill));
        }
        container(panel)
            .style(container::bordered_box)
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

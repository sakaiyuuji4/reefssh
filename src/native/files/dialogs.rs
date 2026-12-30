use super::*;
use crate::native::{
    icons::icon,
    mono_font,
    view::{input_style, scrollable_text},
};
use iced::{
    Alignment, Color, Fill, Pixels,
    widget::{
        button, checkbox, column, container, mouse_area, pick_list, row, scrollable, space, text,
        text_editor, text_input,
    },
};

const LINE: f32 = 21.;
const MAX_LOG: usize = 2 * 1024 * 1024;
const MAX_LOG_ROWS: usize = 2000;
const IDLE: Duration = Duration::from_secs(1);
const ACTIVE: Duration = Duration::from_millis(250);
const CATCH_UP: Duration = Duration::from_millis(100);

pub(super) enum Dialog {
    Name {
        op: &'static str,
        path: String,
        name: String,
    },
    Move(Move),
    Mode(Permissions),
    Usage {
        path: String,
        token: u64,
        result: Option<String>,
    },
    Editor(Box<Editor>),
    Preview(Preview),
}

impl Dialog {
    pub fn editor(&self) -> Option<&Editor> {
        match self {
            Self::Editor(ed) => Some(ed),
            Self::Preview(p) => p.edit.as_deref(),
            _ => None,
        }
    }

    pub fn editor_mut(&mut self) -> Option<&mut Editor> {
        match self {
            Self::Editor(ed) => Some(ed),
            Self::Preview(p) => p.edit.as_deref_mut(),
            _ => None,
        }
    }
}

struct Segment {
    token: u64,
    offset: u64,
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

pub(in crate::native) struct Editor {
    pub path: String,
    pub token: String,
    pub content: text_editor::Content,
    pub pending: bool,
    pub changed: bool,
    pub discard: bool,
    pub blocked: bool,
    pub as_copy: bool,
    pub phase: &'static str,
    original: String,
    pub comparison: Option<diff::Diff>,
    segment: Option<Segment>,
}

impl Editor {
    pub fn apply(&mut self, action: text_editor::Action, error: &mut String) -> Option<Value> {
        if self.comparison.is_some() {
            return None;
        }
        if action.is_edit() {
            if self.pending || self.blocked {
                return None;
            }
            if let text_editor::Action::Edit(text_editor::Edit::Paste(content)) = &action
                && !Self::fits(content, self.content.line_count())
            {
                return Some(toast(tr("粘贴内容过大", "Clipboard content is too large")));
            }
            self.changed = true;
            self.discard = false;
            error.clear();
        }
        self.content.perform(action);
        None
    }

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
        Self::from_text(
            field(m, "path"),
            field(m, "token").to_owned(),
            field(m, "text"),
        )
    }

    pub fn from_text(path: &str, token: String, text: &str) -> Self {
        Self {
            path: path.to_owned(),
            token,
            content: text_editor::Content::with_text(text),
            pending: false,
            changed: false,
            discard: false,
            blocked: false,
            as_copy: false,
            phase: "",
            original: text.to_owned(),
            comparison: None,
            segment: None,
        }
    }

    pub fn compare(&mut self, block: bool) -> Option<Value> {
        if self.pending || !self.changed {
            return None;
        }
        if self.comparison.take().is_some() {
            return None;
        }
        let content = self.content.text();
        if !Self::fits(&content, 0) {
            return Some(toast(tr(
                "草稿过大，无法对比",
                "Draft is too large to compare",
            )));
        }
        let original = if self.segment.as_ref().is_some_and(|s| s.offset == 0) {
            self.original
                .strip_prefix('\u{feff}')
                .unwrap_or(&self.original)
        } else {
            &self.original
        };
        self.discard = false;
        self.comparison = Some(diff::Diff::new(
            original,
            if block {
                content.trim_ascii()
            } else {
                &content
            },
        ));
        None
    }

    pub fn saved(&mut self, token: &str) {
        self.original = self.content.text();
        self.comparison = None;
        self.pending = false;
        self.discard = false;
        self.changed = false;
        self.token = token.into();
    }

    pub fn request(&mut self) -> Vec<Value> {
        if self.blocked || self.pending || !self.changed {
            return vec![];
        }
        let content = self.content.text();
        if content.len() > 2 * 1024 * 1024 {
            return vec![toast(tr(
                "内容超过 2 MiB，未保存",
                "File exceeds 2 MiB. Changes weren't saved.",
            ))];
        }
        self.pending = true;
        self.discard = false;
        let mut request = if let Some(segment) = &self.segment {
            self.phase = "upload";
            json!({"op":"saveSegment","token":segment.token,"path":self.path,"progress":true,
                "offset":segment.offset,"original":self.original,"text":content})
        } else {
            json!({"op":"save","token":self.token,"path":self.path,"text":content})
        };
        if self.as_copy {
            request["asCopy"] = json!(true);
        }
        vec![request]
    }

    pub fn save_error(&mut self, m: &Value) {
        self.pending = false;
        self.blocked = m["unconfirmed"] == true;
        // A failed copy must never turn a retry into an overwrite.
        self.as_copy |= !self.blocked && m["copyAvailable"] == true;
    }

    pub fn matches_copy(&self, m: &Value) -> bool {
        self.pending
            && self.as_copy
            && m["path"] == self.path
            && match &self.segment {
                Some(s) => m["op"] == "saveSegment" && m["token"] == s.token,
                None => m["op"] == "save" && m["token"] == self.token,
            }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum SyncState {
    Opening,
    Watching,
    Saving,
    Saved,
    Stopping,
}

pub(super) struct Preview {
    pub path: String,
    pub stream: Option<Value>,
    pub checked: bool,
    pub token: u64,
    pub mode: &'static str,
    pub pending: bool,
    pub paused: bool,
    pub failed: bool,
    pub more: bool,
    pub follow: bool,
    pub offset: f32,
    pub min_width: f32,
    pub rows: VecDeque<String>,
    pub filter: log::Filter,
    // Head/live drop the oldest rows; reverse pages drop rows nearest EOF.
    pub dropped_rows: u64,
    pub edit: Option<Box<Editor>>,
    pub sync: Option<SyncState>,
    pub local_path: String,
    pub confirm_close: bool,
    pub close_after_stop: bool,
    first_byte: Option<u64>,
    editable: bool,
    partial: bool,
    trimmed: bool,
    size: usize,
    pub interval: Duration,
    pub tail_ready: bool,
    pub restore_on_show: bool,
    behind_since: Option<Instant>,
    paused_page: Option<Box<Value>>,
    rendered: std::cell::OnceCell<Vec<RenderedLine>>,
}

struct RenderedLine {
    decoded: Option<String>,
    color: Option<Color>,
}

impl Preview {
    pub fn new(path: String, token: u64, mode: &'static str) -> Self {
        Self {
            path,
            stream: None,
            checked: false,
            token,
            mode,
            pending: false,
            paused: false,
            failed: false,
            more: false,
            follow: true,
            offset: 0.,
            min_width: 0.,
            rows: VecDeque::new(),
            filter: log::Filter::default(),
            dropped_rows: 0,
            edit: None,
            sync: None,
            local_path: String::new(),
            confirm_close: false,
            close_after_stop: false,
            first_byte: None,
            editable: false,
            partial: false,
            trimmed: false,
            size: 0,
            interval: IDLE,
            tail_ready: false,
            restore_on_show: false,
            behind_since: None,
            paused_page: None,
            rendered: Default::default(),
        }
    }

    pub fn initial_scroll(&mut self, dialog: Option<&Dialog>) -> Value {
        if let Some(Dialog::Preview(old)) = dialog
            && old.path == self.path
            && old.stream.is_some() == self.stream.is_some()
        {
            self.min_width = old.min_width;
            if self.mode == "live" && old.mode == "live" {
                self.filter.query.clone_from(&old.filter.query);
                self.filter.level = old.filter.level;
            }
            self.scroll_vertical()
        } else {
            scroll(PREVIEW, 0.)
        }
    }

    pub fn scroll_vertical(&self) -> Value {
        json!({"op":"fileScroll","widget":PREVIEW,"y":self.offset,"verticalOnly":true})
    }

    pub fn request(&mut self, start: bool) -> Vec<Value> {
        if self.stream.is_some()
            || self.pending
            || self.edit.is_some()
            || self.sync.is_some()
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

    fn catching_up(&self) -> bool {
        self.behind_since
            .is_some_and(|start| start.elapsed() >= Duration::from_secs(1))
    }

    pub fn toggle_pause(&mut self) -> Vec<Value> {
        self.paused = !self.paused;
        if self.paused {
            return vec![];
        }
        if let Some(page) = self.paused_page.take() {
            return self.apply_page(&page);
        }
        self.request(false)
    }

    pub fn receive(&mut self, m: &Value) -> Vec<Value> {
        if self.stream.is_some()
            || !self.pending
            || m["token"] != self.token
            || m["path"] != self.path
            || m["mode"] != self.mode
        {
            return vec![];
        }
        self.pending = false;
        self.checked = true;
        // SFTP has already advanced its cursor. Keep the single in-flight
        // reply until resume, even if it replaces the file on rotation.
        if self.paused {
            self.paused_page = Some(Box::new(m.clone()));
            return vec![];
        }
        self.apply_page(m)
    }

    fn apply_page(&mut self, m: &Value) -> Vec<Value> {
        if m["tailReady"] == true {
            self.tail_ready = true;
        }
        self.more = m["more"] == true;
        if self.mode == "live" {
            // The tick is also the render budget. Never chain unbounded reads
            // from a reply or queue a second request while one is pending.
            self.interval = if self.more {
                self.behind_since.get_or_insert_with(Instant::now);
                CATCH_UP
            } else {
                self.behind_since = None;
                if field(m, "text").is_empty() {
                    IDLE
                } else {
                    ACTIVE
                }
            };
        }
        if m["reset"] == true {
            self.rows.clear();
            self.filter.hits.clear();
            self.rendered.take();
            self.offset = 0.;
            self.dropped_rows = 0;
            self.follow = true;
            self.size = 0;
            self.partial = false;
            self.trimmed = false;
        }
        self.append(m)
    }

    pub fn append(&mut self, m: &Value) -> Vec<Value> {
        let mut raw = field(m, "text");
        let tail = self.mode == "tail";
        let live = self.mode == "live";
        let previous_scroll = self.max_scroll();
        let at_capacity = live
            && self.follow
            && self.rows.len() == MAX_LOG_ROWS
            && self.offset == previous_scroll;
        // A burst of short lines can replace the whole live window. Skip
        // discarded lines before allocating strings or growing the deque.
        if live
            && raw.len() > MAX_LOG_ROWS
            && let Some((cut, _)) = raw
                .strip_suffix('\n')
                .unwrap_or(raw)
                .rmatch_indices('\n')
                .nth(MAX_LOG_ROWS - 1)
        {
            let discarded = self.rows.len().saturating_sub(usize::from(self.partial))
                + raw[..=cut].bytes().filter(|&b| b == b'\n').count();
            self.dropped_rows = self.dropped_rows.saturating_add(discarded as u64);
            raw = &raw[cut + 1..];
            self.rows.clear();
            self.size = 0;
            self.offset = 0.;
            self.partial = false;
            self.trimmed = true;
        }
        let first = self.rows.is_empty();
        // Keep the original bytes of static rows, including CRLF and BOM.
        // Display-only lines in a live stream never become editable.
        if !live {
            let offset = m["offset"].as_u64();
            let contiguous = match (self.first_byte, offset) {
                (_, Some(_)) if first => true,
                (Some(base), Some(start)) if tail => {
                    start.checked_add(raw.len() as u64) == Some(base)
                }
                (Some(base), Some(start)) => base.checked_add(self.size as u64) == Some(start),
                _ => false,
            };
            self.editable = (first || self.editable)
                && contiguous
                && m["editable"] == true
                && !raw.contains('\x1b');
            if first || tail {
                self.first_byte = offset;
            }
        }
        if raw.is_empty() {
            return vec![];
        }
        self.rendered.take();
        let changed =
            self.dropped_rows + self.rows.len().saturating_sub(usize::from(self.partial)) as u64;
        let mut lines = raw.split_inclusive('\n');
        if live
            && self.partial
            && let Some(last) = self.rows.back_mut()
        {
            self.size -= last.len();
            last.push_str(lines.next().unwrap_or_default().trim_end_matches('\n'));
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
            let s = if live {
                line.trim_end_matches(['\r', '\n'])
            } else {
                line
            }
            .to_string();
            self.size += s.len();
            if tail {
                self.rows.insert(added, s)
            } else {
                self.rows.push_back(s)
            }
            added += 1;
        }
        while self.rows.len() > 1 && (self.rows.len() > MAX_LOG_ROWS || self.size > MAX_LOG) {
            let old = if tail {
                self.rows.pop_back()
            } else {
                self.rows.pop_front()
            };
            if let Some(s) = old {
                self.size -= s.len();
                if !tail && let Some(start) = &mut self.first_byte {
                    *start += s.len() as u64;
                }
                removed += 1;
                self.trimmed = true;
            }
        }
        self.dropped_rows = self.dropped_rows.saturating_add(removed);
        if self.filter.active() {
            removed = self.filter.update(&self.rows, self.dropped_rows, changed) as u64;
        }
        if (tail && first) || (live && self.follow) {
            self.offset = self.max_scroll();
            // A rolling window keeps the same height and bottom position.
            if at_capacity && self.offset == previous_scroll {
                return vec![];
            }
        } else if tail {
            self.offset = (self.offset + added as f32 * LINE).min(self.max_scroll());
        } else if removed > 0 || self.offset > self.max_scroll() {
            self.offset = (self.offset - removed as f32 * LINE).clamp(0., self.max_scroll());
        } else if !first {
            return vec![];
        }
        vec![self.scroll_vertical()]
    }

    fn height(&self) -> f32 {
        if self.rows.len() <= 10 {
            10. * LINE
        } else {
            17. * LINE
        }
    }

    pub fn max_scroll(&self) -> f32 {
        (self.shown_count() as f32 * LINE - self.height()).max(0.)
    }

    pub fn shown_count(&self) -> usize {
        if self.filter.active() {
            self.filter.hits.len()
        } else {
            self.rows.len()
        }
    }

    pub fn shown_rows(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = &String> {
        let filtered = self.filter.active();
        range.map(move |i| {
            let index = if filtered {
                (self.filter.hits[i] - self.dropped_rows) as usize
            } else {
                i
            };
            &self.rows[index]
        })
    }

    pub fn refilter(&mut self) -> Vec<Value> {
        self.filter.hits.clear();
        if self.filter.active() {
            self.filter
                .update(&self.rows, self.dropped_rows, self.dropped_rows);
        }
        self.rendered.take();
        self.min_width = 0.;
        self.offset = if self.follow { self.max_scroll() } else { 0. };
        vec![scroll(PREVIEW, self.offset)]
    }

    pub fn set_offset(&mut self, y: f32) {
        if (self.offset / LINE) as usize != (y / LINE) as usize {
            self.rendered.take();
        }
        self.offset = y;
    }

    pub fn wheel(&mut self, delta: f32) -> Vec<Value> {
        if (self.mode == "head" && delta < 0. && self.offset >= self.max_scroll() - 1.)
            || (self.mode == "tail" && delta > 0. && self.offset <= 1.)
        {
            self.request(false)
        } else {
            vec![]
        }
    }

    fn can_edit(&self) -> bool {
        self.editable
            && !self.failed
            && !self.pending
            && self.mode != "live"
            && self.edit.is_none()
            && self.sync.is_none()
    }

    pub fn edit_visible(&mut self) -> Vec<Value> {
        let Some(base) = self.first_byte.filter(|_| self.can_edit()) else {
            return vec![];
        };
        let y = self.offset.min(self.max_scroll()).max(0.);
        let start = (y / LINE).floor() as usize;
        let end = (((y + self.height()) / LINE).ceil() as usize).min(self.rows.len());
        let offset = base
            + self
                .rows
                .iter()
                .take(start)
                .map(|s| s.len() as u64)
                .sum::<u64>();
        let original: String = self.rows.range(start..end).map(String::as_str).collect();
        let visible = if offset == 0 {
            original.strip_prefix('\u{feff}').unwrap_or(&original)
        } else {
            &original
        };
        if !Editor::fits(visible, 0) {
            return vec![toast(tr(
                "本段过大，请使用编辑全文",
                "Selection too large. Edit the whole file instead.",
            ))];
        }
        self.edit = Some(Box::new(Editor {
            path: self.path.clone(),
            token: String::new(),
            content: text_editor::Content::with_text(visible),
            pending: false,
            changed: false,
            discard: false,
            blocked: false,
            as_copy: false,
            phase: "",
            original,
            comparison: None,
            segment: Some(Segment {
                token: self.token,
                offset,
            }),
        }));
        vec![json!({"op":"fileFocus","widget":"sftp-editor"})]
    }
}

fn title_line(symbol: &str, title: impl Into<String>) -> Element<'static, Msg> {
    title_action(symbol, title.into(), None)
}

fn title_action(
    symbol: &str,
    title: String,
    action: Option<Element<'static, Msg>>,
) -> Element<'static, Msg> {
    column![
        row![
            icon(symbol, 18, iced::color!(0x126cda)),
            text(title).size(16).width(Fill)
        ]
        .extend(action)
        .align_y(Alignment::Center)
        .spacing(9),
        container(space().height(1).width(Fill))
            .style(|_| container::Style::default().background(iced::color!(0xd5e1ed)))
    ]
    .spacing(12)
    .into()
}

fn external_button(sync: Option<SyncState>, enabled: bool) -> Element<'static, Msg> {
    let (title, msg) = if let Some(state) = sync {
        (
            tr("停止同步", "Stop sync"),
            (!matches!(state, SyncState::Stopping | SyncState::Saving))
                .then_some(Msg::StopExternal),
        )
    } else {
        (
            tr("编辑全文", "Edit full file"),
            enabled.then_some(Msg::EditExternal),
        )
    };
    button(
        row![
            icon(
                if sync.is_some() { "Pause" } else { "SquarePen" },
                15,
                iced::color!(0x126cda)
            ),
            text(title).size(13)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .style(crate::native::view::secondary_style)
    .on_press_maybe(msg)
    .into()
}

fn line_count(n: usize) -> String {
    if english() {
        format!("{n} {}", if n == 1 { "line" } else { "lines" })
    } else {
        format!("{n} 行")
    }
}

pub(super) fn displayed_line(raw: &str) -> std::borrow::Cow<'_, str> {
    let line = raw.trim_end_matches(['\r', '\n']);
    if !line.contains(crate::components::unsafe_char) {
        return line.into();
    }
    // Use the terminal parser only for decoding. Never execute escape
    // sequences (including clipboard requests) when viewing or copying logs.
    struct Plain(String);
    impl alacritty_terminal::vte::Perform for Plain {
        fn print(&mut self, c: char) {
            self.0.push(if crate::components::unsafe_char(c) {
                ' '
            } else {
                c
            });
        }
        fn execute(&mut self, byte: u8) {
            self.print(char::from(byte));
        }
    }
    let mut plain = Plain(String::with_capacity(line.len()));
    alacritty_terminal::vte::Parser::new().advance(&mut plain, line.as_bytes());
    plain.0.into()
}

fn preview_content(p: &Preview) -> Element<'_, Msg> {
    let mut tabs = row![].spacing(6).align_y(Alignment::Center);
    if let Some(request) = &p.stream {
        tabs = tabs.push(text(tr("最近行数", "Tail lines")).size(13)).push(
            pick_list(STREAM_LINES, request["lines"].as_u64(), Msg::StreamLines)
                .text_size(13)
                .padding([5, 7]),
        );
    } else {
        for (mode, title) in [
            ("head", tr("正向预览", "From start")),
            ("tail", tr("反向预览", "From end")),
            ("live", tr("实时预览", "Live")),
        ] {
            let mut tab =
                button(title).on_press_maybe(p.sync.is_none().then_some(Msg::Preview(mode)));
            if mode != p.mode {
                tab = tab.style(button::text);
            }
            tabs = tabs.push(tab);
        }
    }
    tabs = tabs.push(space().width(Fill));
    if p.mode == "live" {
        tabs = tabs
            .push(
                text_input(tr("筛选日志", "Filter logs"), &p.filter.query)
                    .on_input(Msg::LogQuery)
                    .style(input_style)
                    .size(13)
                    .padding([5, 7])
                    .width(160),
            )
            .push(
                pick_list(log::LEVELS, Some(p.filter.level), Msg::LogLevel)
                    .text_size(13)
                    .padding([5, 7]),
            );
    }
    if p.mode != "live" && p.sync.is_none() {
        tabs = tabs.push(
            button(tr("编辑本段", "Edit visible lines"))
                .style(crate::native::view::secondary_style)
                .on_press_maybe(p.can_edit().then_some(Msg::EditSegment)),
        );
    }
    tabs = tabs.push(
        button(tr("刷新", "Refresh"))
            .style(button::text)
            .on_press_maybe(p.sync.is_none().then_some(Msg::Preview(p.mode))),
    );
    // Keep a small margin for wheel and trackpad scrolling. ANSI parsing
    // and text layout are only needed near the viewport.
    const MARGIN: usize = 12;
    let top = (p.offset / LINE) as usize;
    let count = p.shown_count();
    let first = top.saturating_sub(MARGIN).min(count);
    let end = (top + (p.height() / LINE).ceil() as usize + 1 + MARGIN).min(count);
    let mut lines = column![space().height(first as f32 * LINE)];
    // Stream titles can also end in ".log", but they are not file paths.
    let is_log = p.stream.is_none()
        && p.path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("log"));
    // Reuse ANSI decoding and JSON level parsing across unrelated redraws.
    // Cache only the visible window and borrow ordinary lines from the deque.
    let rendered = p.rendered.get_or_init(|| {
        p.shown_rows(first..end)
            .map(|raw| {
                let line = displayed_line(raw);
                let color = if is_log { log::line_color(&line) } else { None };
                let decoded = match line {
                    std::borrow::Cow::Borrowed(_) => None,
                    std::borrow::Cow::Owned(s) => Some(s),
                };
                RenderedLine { decoded, color }
            })
            .collect()
    });
    for (raw, line) in p.shown_rows(first..end).zip(rendered) {
        let shown = line
            .decoded
            .as_deref()
            .unwrap_or_else(|| raw.trim_end_matches(['\r', '\n']));
        lines = lines.push(
            text(shown)
                .color_maybe(line.color)
                .size(14)
                .font(mono_font())
                .height(LINE)
                .line_height(Pixels(LINE))
                .wrapping(text::Wrapping::None),
        );
    }
    lines = lines.push(space().height((count - end) as f32 * LINE));
    let body = scrollable_text(lines, Some(p.height()), p.min_width)
        .id(PREVIEW)
        .on_scroll(|v| {
            let offset = v.absolute_offset();
            Msg::PreviewScroll {
                x: offset.x,
                y: offset.y,
                rest: v.absolute_offset_reversed().y,
                width: v.content_bounds().width,
            }
        });
    // The scrollable does not notify again if its offset no longer changes.
    // Handle the unconsumed wheel at either edge, even for a short first page.
    let body = mouse_area(body).on_scroll(|delta| match delta {
        iced::mouse::ScrollDelta::Lines { y, .. } | iced::mouse::ScrollDelta::Pixels { y, .. } => {
            Msg::PreviewWheel(y)
        }
    });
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
    column![tabs, framed].spacing(8).into()
}

pub(super) fn preview_status(p: &Preview) -> &'static str {
    if let Some(sync) = p.sync {
        match sync {
            SyncState::Opening => tr("正在打开本地编辑器…", "Opening local editor…"),
            SyncState::Watching => tr("本地保存后自动同步", "Syncing on local save"),
            SyncState::Saving => tr("正在同步…", "Syncing…"),
            SyncState::Saved => tr("已同步 · 继续监听", "Synced · Watching"),
            SyncState::Stopping => tr("正在停止同步…", "Stopping sync…"),
        }
    } else if p.failed {
        tr("已停止", "Stopped")
    } else if p.paused {
        tr("已暂停", "Paused")
    } else if p.catching_up() {
        tr("追读中…", "Catching up…")
    } else if p.mode == "live" {
        // A routine check for new bytes is not a visible state transition.
        tr("实时", "Live")
    } else if p.pending {
        tr("读取中…", "Loading…")
    } else if p.trimmed {
        tr("仅保留部分内容", "Partial preview")
    } else {
        ""
    }
}

fn preview_footer(p: &Preview) -> Element<'_, Msg> {
    let mut footer = row![text(preview_status(p)).size(13)]
        .spacing(5)
        .align_y(Alignment::Center);
    if p.filter.active() {
        let count = p.shown_count();
        footer = footer.push(text(crate::trf!("匹配 {count} 行", "Matches: {count}")).size(13));
    }
    footer = footer.push(space().width(Fill));
    if p.sync.is_none()
        && !p.failed
        && p.mode == "live"
        && (!p.follow || p.catching_up() || (p.paused && p.stream.is_none()))
    {
        footer = footer.push(button(tr("回到最新", "Jump to latest")).on_press(Msg::Follow));
    }
    if p.sync.is_none() && !p.failed && p.mode == "live" {
        let title = if p.paused {
            tr("继续", "Resume")
        } else {
            tr("暂停", "Pause")
        };
        footer = footer.push(button(title).on_press(Msg::More));
    }
    footer = footer.push(
        button(tr("导出内容", "Export content"))
            .style(button::text)
            .on_press_maybe((p.shown_count() > 0).then_some(Msg::Export)),
    );
    footer.width(Fill).into()
}

impl Files {
    pub(super) fn modal(&self) -> Option<Element<'_, Msg>> {
        let dialog = self.dialog.as_ref()?;
        let mut width = if english() { 490. } else { 450. };
        let mut actions = row![].spacing(10).align_y(Alignment::Center);
        let mut footer: Element<'_, Msg> = space().width(Fill).into();
        let mut close_label = tr("取消", "Cancel");
        let mut submit = None;
        let pending = self.pending.is_some();
        let mut panel = column![].spacing(12);
        match dialog {
            Dialog::Name { op, path, name } => {
                let title = match *op {
                    "mkdir" => tr("新建文件夹", "New folder"),
                    "createFile" => tr("新建文件", "New file"),
                    "bookmarkName" => tr("收藏名称", "Favorite name"),
                    _ => tr("重命名", "Rename"),
                };
                let mut input = text_input(tr("名称", "Name"), name)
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
                submit = Some((tr("确定", "OK"), (!pending).then_some(Msg::ApplyName)));
            }
            Dialog::Move(work) => {
                let n = work.paths.len();
                let target = display(&work.target);
                panel = panel.push(title_line(
                    "FolderOpen",
                    if english() {
                        format!("Move to {target}?")
                    } else {
                        format!("移动到 {target}？")
                    },
                ));
                let mut items = column![].spacing(3);
                for path in work.paths.iter().take(100) {
                    items = items.push(text(display(basename(path))).size(14));
                }
                if n > 100 {
                    items = items.push(text(if english() {
                        format!("{n} items")
                    } else {
                        format!("共 {n} 项")
                    }));
                }
                panel = panel.push(container(scrollable(items)).max_height(190));
                if pending {
                    close_label = tr("停止后续移动", "Stop after this item");
                    actions = actions.push(text(format!(
                        "{} · {}/{}",
                        tr("移动中", "Moving"),
                        work.done + 1,
                        n
                    )));
                } else {
                    submit = Some((tr("移动", "Move"), Some(Msg::ConfirmMove)));
                }
            }
            Dialog::Usage { path, result, .. } => {
                close_label = if result.is_some() {
                    tr("关闭", "Close")
                } else {
                    tr("取消", "Cancel")
                };
                panel = panel
                    .push(title_line("Folder", tr("分析占用", "Disk usage")))
                    .push(text(display(path)).size(13))
                    .push(
                        text(
                            result
                                .as_deref()
                                .unwrap_or_else(|| tr("正在分析…", "Scanning…")),
                        )
                        .size(18),
                    );
            }
            Dialog::Mode(perms) => {
                panel = panel
                    .push(title_line("LockKeyhole", tr("文件权限", "Permissions")))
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
                    for (i, role) in [
                        tr("所有者", "Owner"),
                        tr("用户组", "Group"),
                        tr("其他用户", "Others"),
                    ]
                    .iter()
                    .enumerate()
                    {
                        let mut line = row![text(*role).width(85)]
                            .align_y(Alignment::Center)
                            .spacing(20);
                        for (j, title) in [
                            tr("读取", "Read"),
                            tr("写入", "Write"),
                            tr("执行", "Execute"),
                        ]
                        .iter()
                        .enumerate()
                        {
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
                        row![text(tr("八进制", "Octal")).width(85), input]
                            .spacing(20)
                            .align_y(Alignment::Center),
                    );
                    if mode.is_none() {
                        panel = panel.push(
                            text(tr(
                                "输入 3 位八进制权限，或保留原特殊位。",
                                "Enter three octal digits or keep the existing special bits.",
                            ))
                            .color(Color::from_rgb8(176, 54, 50)),
                        );
                    } else if perms.attrs["uid"].is_null() || perms.attrs["gid"].is_null() {
                        panel = panel.push(text(tr(
                            "归属信息不完整，仅可查看。",
                            "Ownership details unavailable. Permissions are read-only.",
                        )));
                    } else if original & 0o7000 != 0 {
                        panel = panel.push(text(format!(
                            "{} {:o}",
                            tr("保留特殊位", "Preserving special bits"),
                            original & 0o7000
                        )));
                    }
                    submit = Some((
                        tr("应用", "Apply"),
                        (!pending && perms.request().is_some()).then_some(Msg::ApplyMode),
                    ));
                } else if self.error.is_empty() {
                    panel = panel.push(text(tr("读取中…", "Loading…")));
                }
            }
            Dialog::Editor(ed) | Dialog::Preview(Preview { edit: Some(ed), .. }) => {
                const EDITOR_LINE: f32 = 18.;
                const EDITOR_PADDING: f32 = 10.;
                width = 920.;
                let segment = ed.segment.is_some();
                close_label = if segment {
                    tr("返回预览", "Back")
                } else {
                    tr("关闭", "Close")
                };
                let editor = text_editor(&ed.content)
                    .id("sftp-editor")
                    .size(14)
                    .font(mono_font())
                    .on_action(Msg::Edit)
                    .line_height(Pixels(EDITOR_LINE))
                    .padding(EDITOR_PADDING)
                    .height(20. * EDITOR_LINE + 2. * EDITOR_PADDING)
                    .key_binding(|key| match key.key.as_ref() {
                        Key::Character(ch)
                            if key.modifiers.command() && ch.eq_ignore_ascii_case("s") =>
                        {
                            Some(text_editor::Binding::Custom(Msg::Save))
                        }
                        Key::Named(Named::Tab) => Some(text_editor::Binding::Insert('\t')),
                        _ => text_editor::Binding::from_key_press(key),
                    })
                    .highlight_with::<highlight::Syntax>(
                        highlight::language(&ed.path),
                        highlight::format,
                    );
                let mut tools = row![
                    button(if ed.comparison.is_some() {
                        tr("返回编辑", "Back to editor")
                    } else {
                        tr("查看差异", "View changes")
                    })
                    .style(crate::native::view::secondary_style)
                    .on_press_maybe((ed.changed && !ed.pending).then_some(Msg::Compare))
                ]
                .spacing(7);
                if segment && ed.comparison.is_none() {
                    tools = tools.push(external_button(None, !ed.pending && !self.disconnected));
                }
                panel = panel.push(title_action(
                    "SquarePen",
                    display(&ed.path),
                    Some(tools.into()),
                ));
                panel = if let Some(diff) = &ed.comparison {
                    panel.push(diff.view(Some(335.), Msg::DiffPage))
                } else {
                    panel.push(editor)
                };
                let label = if ed.pending {
                    match ed.phase {
                        "upload" => tr("上传本段…", "Uploading edit…"),
                        "building" => tr("服务器拼接中…", "Preparing file…"),
                        "cancel" => tr("正在取消…", "Canceling…"),
                        "committing" => tr("提交并校验…", "Verifying save…"),
                        _ => tr("正在保存…", "Saving…"),
                    }
                } else if ed.changed {
                    tr("未保存", "Unsaved")
                } else {
                    "UTF-8"
                };
                let mut count = ed.content.line_count();
                // The editor adds a cursor line after a final newline.
                if count > 0
                    && ed
                        .content
                        .line(count - 1)
                        .is_some_and(|line| line.text.is_empty())
                {
                    count -= 1;
                }
                actions = actions
                    .push(text(format!("{} · {}", line_count(count), label)).size(13))
                    .push(
                        button(tr("复制草稿", "Copy draft"))
                            .style(button::text)
                            .on_press(Msg::CopyDraft),
                    );
                if ed.pending && segment && matches!(ed.phase, "upload" | "building") {
                    actions = actions.push(
                        button(tr("取消保存", "Cancel save"))
                            .style(button::secondary)
                            .on_press(Msg::CancelSegment),
                    );
                }
                if ed.discard {
                    panel = panel.push(text(if ed.pending {
                        tr(
                            "保存结果尚未确认，关闭不会撤销服务器写入。",
                            "Save unconfirmed. Closing won't undo a write on the server.",
                        )
                    } else {
                        tr("放弃未保存的修改？", "Discard unsaved changes?")
                    }));
                    actions = actions.push(
                        button(tr("放弃修改", "Discard changes"))
                            .style(button::danger)
                            .on_press(Msg::Discard),
                    );
                }
                submit = Some((
                    if ed.as_copy {
                        tr("另存副本", "Save a copy")
                    } else if segment {
                        tr("保存本段", "Save visible lines")
                    } else {
                        tr("保存到服务器", "Save to server")
                    },
                    (ed.changed && !ed.pending && !ed.blocked).then_some(Msg::Save),
                ));
            }
            Dialog::Preview(p) => {
                width = 840.;
                close_label = tr("关闭", "Close");
                panel = panel
                    .push(title_action(
                        "Eye",
                        display(&p.path),
                        p.stream.is_none().then(|| {
                            external_button(
                                p.sync,
                                !self.disconnected && (!p.pending || !p.rows.is_empty()),
                            )
                        }),
                    ))
                    .push(preview_content(p));
                if p.confirm_close {
                    panel = panel.push(preview_footer(p)).push(
                        text(tr(
                            "关闭预览将停止全文同步，是否继续？",
                            "Closing the preview stops file sync. Continue?",
                        ))
                        .size(14),
                    );
                    actions = actions
                        .push(button(tr("继续同步", "Keep syncing")).on_press(Msg::KeepExternal));
                    submit = Some((
                        tr("停止同步并关闭", "Stop and close"),
                        (!self.saving()).then_some(Msg::StopExternal),
                    ));
                } else {
                    footer = preview_footer(p);
                }
            }
        }
        if !self.error.is_empty() {
            panel = panel.push(
                text(self.error.as_str())
                    .size(13)
                    .color(Color::from_rgb8(181, 42, 42)),
            );
        }
        actions = actions.push(footer);
        if !matches!(dialog,Dialog::Preview(p) if p.confirm_close) {
            actions = actions.push(
                button(close_label)
                    .style(crate::native::view::secondary_style)
                    .on_press_maybe((!self.saving()).then_some(Msg::Cancel)),
            );
        }
        if let Some((label, msg)) = submit {
            actions = actions.push(button(label).on_press_maybe(msg));
        }
        let body = scrollable(panel.push(actions).width(Fill))
            .height(iced::Length::Shrink)
            .spacing(4)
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

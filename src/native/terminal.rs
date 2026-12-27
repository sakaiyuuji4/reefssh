//! A terminal emulator for the existing remote PTY. No local shell or PTY is started.
mod input;
mod widget;

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Boundary, Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, Osc52, TermMode, search::RegexSearch},
    vte::ansi,
};
use iced::{Element, keyboard};
use serde_json::{Value, json};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, SyncSender},
};

#[derive(Debug, Clone)]
pub enum Msg {
    Resize(u16, u16),
    Focus(Point, Side, SelectionType),
    Drag(Point, Side),
    Scroll(i32),
    Wheel(i32, Point, keyboard::Modifiers),
    Mouse(u8, Point, bool, keyboard::Modifiers),
    Copy,
    Paste,
    SelectAll,
    Clear,
    Commit(String),
    FlushSync,
}

impl Msg {
    pub fn focuses(&self) -> bool {
        matches!(
            self,
            Self::Focus(..)
                | Self::Mouse(0..=2, _, true, _)
                | Self::Paste
                | Self::Clear
                | Self::SelectAll
        )
    }
}

struct Replies(SyncSender<Event>);

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        // Only protocol responses may go back to the remote PTY. Clipboard,
        // window title and application launch requests are never forwarded.
        if matches!(
            event,
            Event::PtyWrite(_) | Event::TextAreaSizeRequest(_) | Event::ColorRequest(..)
        ) {
            let _ = self.0.try_send(event);
        }
    }
}

struct Size(u16, u16);

impl Dimensions for Size {
    fn screen_lines(&self) -> usize {
        self.1.into()
    }
    fn columns(&self) -> usize {
        self.0.into()
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}

pub struct Terminal {
    widget_id: u64,
    term: Term<Replies>,
    parser: ansi::Processor,
    replies: Receiver<Event>,
    filter: input::OscFilter,
    submitted: Option<usize>,
    font: u16,
    blink: bool,
}

impl Terminal {
    pub fn new(scrollback: usize, font: u16) -> Self {
        static NEXT_WIDGET_ID: AtomicU64 = AtomicU64::new(1);
        let config = Config {
            scrolling_history: scrollback.clamp(100, 10_000),
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let (tx, replies) = mpsc::sync_channel(128);
        Self {
            widget_id: NEXT_WIDGET_ID.fetch_add(1, Ordering::Relaxed),
            term: Term::new(config, &Size(100, 30), Replies(tx)),
            parser: ansi::Processor::new(),
            replies,
            filter: input::OscFilter::default(),
            submitted: None,
            font: font.clamp(11, 26),
            blink: false,
        }
    }

    pub fn view(&self) -> Element<'_, Msg> {
        Element::new(widget::Screen::new(self, true))
    }

    pub fn view_focused(&self, focused: bool) -> Element<'_, Msg> {
        if focused {
            self.view()
        } else {
            Element::new(widget::Screen::new(self, false))
        }
    }

    pub fn set_font(&mut self, font: u16) {
        self.font = font.clamp(11, 26);
    }

    pub fn set_blink(&mut self, blink: bool) {
        self.blink = blink;
    }

    pub fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    pub fn alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn busy(&self) -> bool {
        self.alternate() || self.filter.executing || self.submitted.is_some()
    }

    fn cursor_row(&self) -> usize {
        self.term.history_size() + self.term.grid().cursor.point.line.0.max(0) as usize
    }

    pub fn submit(&mut self) {
        self.submitted = Some(self.cursor_row());
        self.filter.line_feed = false;
        self.bottom();
    }

    fn check_prompt(&mut self) {
        if self.filter.prompt {
            self.submitted = None;
            self.filter.prompt = false;
        }
        let Some(origin) = self.submitted else { return };
        if self.alternate() || self.filter.executing {
            return;
        }
        // At the bottom of a full history, a newline scrolls the grid in
        // place. Ignore buffered sync output until the new row is visible.
        if self.cursor_row() == origin
            && (!self.filter.line_feed || self.parser.sync_bytes_count() != 0)
        {
            return;
        }
        let cursor = self.term.grid().cursor.point;
        // Most output chunks end in ordinary text. Avoid building the
        // whole row unless it could actually be a shell prompt.
        let row = &self.term.grid()[cursor.line];
        let tail = (0..cursor.column.0)
            .rev()
            .map(|i| row[Column(i)].c)
            .find(|c| !c.is_whitespace());
        if !matches!(tail, Some('$' | '#' | '❯' | '➜' | '%')) {
            return;
        }
        let line = self.term.bounds_to_string(
            Point::new(cursor.line, Column(0)),
            Point::new(cursor.line, Column(cursor.column.0 - 1)),
        );
        let text = line.trim_end();
        if text.ends_with(['$', '#', '❯', '➜'])
            || text
                .strip_suffix('%')
                .is_some_and(|head| !head.ends_with(|c: char| c.is_ascii_digit()))
        {
            self.submitted = None;
        }
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Vec<Value> {
        self.filter.advance(bytes, &mut self.parser, &mut self.term);
        self.check_prompt();
        self.responses()
    }

    fn responses(&self) -> Vec<Value> {
        let mut data = String::new();
        for event in self.replies.try_iter() {
            match event {
                Event::PtyWrite(s) => data.push_str(&s),
                Event::TextAreaSizeRequest(format) => {
                    let (num_cols, num_lines) = self.size();
                    let (w, h) = widget::metrics(self.font);
                    data.push_str(&format(WindowSize {
                        num_lines,
                        num_cols,
                        cell_width: w.round() as u16,
                        cell_height: h as u16,
                    }));
                }
                Event::ColorRequest(index, format) => {
                    data.push_str(&format(widget::palette(index)));
                }
                _ => {}
            }
        }
        Self::input(data)
    }

    fn input(data: String) -> Vec<Value> {
        if data.is_empty() {
            Vec::new()
        } else {
            vec![json!({"op":"input","data":data})]
        }
    }

    fn type_text(&mut self, data: String) -> Vec<Value> {
        if !data.is_empty() {
            self.term.selection = None;
            self.bottom();
            if data.contains(['\n', '\r']) {
                self.submit();
            }
        }
        Self::input(data)
    }

    pub fn bottom(&mut self) {
        if self.term.grid().display_offset() > 0 {
            self.term.scroll_display(Scroll::Bottom);
        }
    }

    pub fn selection(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn select_all(&mut self) {
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(self.term.topmost_line(), Column(0)),
            Side::Left,
        );
        selection.update(
            Point::new(self.term.bottommost_line(), self.term.last_column()),
            Side::Right,
        );
        self.term.selection = Some(selection);
    }

    pub fn clear(&mut self) {
        self.bottom();
        self.term.selection = None;
        if !self.alternate() {
            self.term.grid_mut().clear_viewport();
            self.term.grid_mut().clear_history();
        }
    }

    pub fn find(&mut self, query: &str, previous: bool) {
        if query.is_empty() || query.len() > 4096 {
            self.term.selection = None;
            return;
        }
        let mut pattern = String::new();
        for c in query.chars() {
            if r"\.+*?()|[]{}^$".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        let Ok(mut regex) = RegexSearch::new(&pattern) else {
            return;
        };
        let range = self
            .term
            .selection
            .take()
            .and_then(|s| s.to_range(&self.term));
        let top = -(self.term.grid().display_offset() as i32);
        let (start, direction) = if previous {
            let last = Line(top + self.term.screen_lines() as i32 - 1);
            let p = range
                .map(|s| s.start.sub(&self.term, Boundary::None, 1))
                .unwrap_or_else(|| Point::new(last, self.term.last_column()));
            (p, Direction::Left)
        } else {
            let p = range
                .map(|s| s.end.add(&self.term, Boundary::None, 1))
                .unwrap_or_else(|| Point::new(Line(top), Column(0)));
            (p, Direction::Right)
        };
        if let Some(found) =
            self.term
                .search_next(&mut regex, start, direction, direction.opposite(), None)
        {
            let mut selected = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
            selected.update(*found.end(), Side::Right);
            self.term.scroll_to_point(*found.start());
            self.term.selection = Some(selected);
        }
    }

    pub fn key(&mut self, event: keyboard::Event) -> Vec<Value> {
        let keyboard::Event::KeyPressed {
            key,
            modifiers,
            text,
            ..
        } = event
        else {
            return Vec::new();
        };
        if modifiers.shift() {
            use keyboard::{Key::Named, key::Named::*};
            let scroll = match key {
                Named(PageUp) => Some(Scroll::PageUp),
                Named(PageDown) => Some(Scroll::PageDown),
                Named(Home) => Some(Scroll::Top),
                Named(End) => Some(Scroll::Bottom),
                _ => None,
            };
            if let Some(scroll) = scroll {
                self.term.scroll_display(scroll);
                return Vec::new();
            }
        }
        let app = self.term.mode().contains(TermMode::APP_CURSOR);
        self.type_text(input::encode(key.as_ref(), text.as_deref(), modifiers, app))
    }

    /// Called after the application has confirmed control characters/newlines.
    pub fn paste(&mut self, text: &str) -> Vec<Value> {
        if text.len() > 1_048_576 || text.is_empty() {
            return Vec::new();
        }
        let data = if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            // Pasted ESC/C1 cannot terminate the bracketed region prematurely.
            let clean = text.replace(['\x1b', '\u{9b}'], "");
            format!("\x1b[200~{clean}\x1b[201~")
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r")
        };
        self.type_text(data)
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Value> {
        match msg {
            Msg::Resize(cols, rows) => {
                let (cols, rows) = (cols.clamp(2, 1200), rows.clamp(2, 600));
                if self.size() != (cols, rows) {
                    self.term.resize(Size(cols, rows));
                    return vec![json!({"op":"resize","cols":cols,"rows":rows})];
                }
            }
            Msg::Focus(p, side, mode) => {
                self.term.selection = Some(Selection::new(mode, p, side));
            }
            Msg::Drag(p, side) => {
                if let Some(s) = self.term.selection.as_mut() {
                    s.update(p, side);
                }
            }
            Msg::Scroll(lines) => self.term.scroll_display(Scroll::Delta(lines)),
            Msg::Wheel(lines, point, mods) => {
                let mode = *self.term.mode();
                if !mods.shift() && mode.intersects(TermMode::MOUSE_MODE) {
                    let code = if lines > 0 { 64 } else { 65 };
                    let seq = input::mouse(mode, code, point, true, mods);
                    return Self::input(seq.repeat(lines.unsigned_abs().min(24) as usize));
                }
                if !mods.shift() && self.alternate() && mode.contains(TermMode::ALTERNATE_SCROLL) {
                    let prefix = if mode.contains(TermMode::APP_CURSOR) {
                        'O'
                    } else {
                        '['
                    };
                    let key = if lines > 0 { 'A' } else { 'B' };
                    let seq = format!("\x1b{prefix}{key}");
                    return Self::input(seq.repeat(lines.unsigned_abs().min(24) as usize));
                }
                self.term.scroll_display(Scroll::Delta(lines));
            }
            Msg::Mouse(code, point, pressed, mods) => {
                return Self::input(input::mouse(*self.term.mode(), code, point, pressed, mods));
            }
            Msg::Copy => {
                if let Some(text) = self.selection() {
                    return vec![json!({"op":"copy", "text":text})];
                }
            }
            Msg::Paste => return vec![json!({"op":"paste"})],
            Msg::SelectAll => self.select_all(),
            Msg::Clear => self.clear(),
            Msg::Commit(text) => {
                let clean = text.chars().filter(|c| !c.is_control()).collect();
                return self.type_text(clean);
            }
            Msg::FlushSync => {
                self.parser.stop_sync(&mut self.term);
                self.check_prompt();
                return self.responses();
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests;

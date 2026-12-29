use super::{
    Column, Dimensions, Line, Msg, Point as CellPoint, SelectionType, Side, TermMode, Terminal,
    ansi,
};
use crate::i18n::tr;
use crate::native::{fonts::bold, mono_font, ui_font};
use alacritty_terminal::term::{cell::Flags, color::Colors};
use iced::{
    Color, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme,
    advanced::{
        Clipboard, Layout, Renderer as _, Shell, Widget, input_method, layout, mouse,
        renderer::{self, Quad},
        text::{self, Paragraph as _, Renderer as _},
        widget::{Tree, tree},
    },
    alignment, font, keyboard, window,
};
use std::time::{Duration, Instant};

const LEFT: f32 = 4.0;
const TOP: f32 = 3.0;
const BAR: f32 = 9.0;
const BLINK: Duration = Duration::from_millis(600);
const MENU_WIDTH: f32 = 126.0;
const MENU_ROW: f32 = 31.0;
const MENU_ITEMS: [(&str, &str); 4] = [
    ("复制", "Copy"),
    ("粘贴", "Paste"),
    ("全选", "Select all"),
    ("清屏", "Clear screen"),
];

#[derive(Default)]
struct State {
    widget_id: u64,
    next_resize: Option<Instant>,
    width: f32,
    font: u16,
    click: Option<mouse::Click>,
    selection: bool,
    remote_button: Option<u8>,
    last_cell: Option<CellPoint>,
    scrollbar: Option<f32>,
    fraction: f32,
    modifiers: keyboard::Modifiers,
    menu: Option<Rectangle>,
    preedit: Option<input_method::Preedit>,
    unfocused: bool,
    blink_at: Option<Instant>,
    hidden: bool,
}

pub(super) struct Screen<'a> {
    terminal: &'a Terminal,
    focused: bool,
}

pub(super) fn metrics(font: u16) -> (f32, f32) {
    let size = f32::from(font);
    (
        (if cfg!(target_os = "windows") {
            0.55
        } else {
            0.602
        }) * size,
        (size * 1.43).ceil(),
    )
}

struct Grid {
    area: Rectangle,
    w: f32,
    h: f32,
}

impl Grid {
    fn new(area: Rectangle, state: &State) -> Self {
        Self {
            area,
            w: state.width.max(1.0),
            h: metrics(state.font).1.max(1.0),
        }
    }

    fn origin(&self, col: usize, row: usize) -> Point {
        Point::new(
            self.area.x + LEFT + col as f32 * self.w,
            self.area.y + TOP + row as f32 * self.h,
        )
    }

    fn dimensions(&self) -> (u16, u16) {
        let cols = ((self.area.width - LEFT - BAR) / self.w).floor() as u16;
        let rows = ((self.area.height - 2.0 * TOP) / self.h).floor() as u16;
        (cols.clamp(2, 1200), rows.clamp(2, 600))
    }

    fn cell(&self, terminal: &Terminal, position: Point) -> (CellPoint, Side) {
        let off = terminal.term.grid().display_offset() as i32;
        let col = (position.x - self.area.x - LEFT) / self.w;
        let row = (position.y - self.area.y - TOP) / self.h;
        let col_idx = (col.floor() as usize).min(terminal.term.columns() - 1);
        let row_idx = (row.floor() as i32).clamp(0, terminal.term.screen_lines() as i32 - 1);
        let side = if col - (col_idx as f32) < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (CellPoint::new(Line(row_idx - off), Column(col_idx)), side)
    }

    fn thumb(&self, terminal: &Terminal) -> Option<Rectangle> {
        let count = terminal.term.history_size() as f32;
        let height = self.area.height;
        if count == 0.0 || height < 28.0 {
            return None;
        }
        let h = (height * terminal.term.screen_lines() as f32 / terminal.term.total_lines() as f32)
            .clamp(22.0, height - 1.0);
        let at = 1.0 - terminal.term.grid().display_offset() as f32 / count;
        Some(Rectangle {
            x: self.area.x + self.area.width - BAR + 1.0,
            y: self.area.y + (height - h) * at,
            width: BAR - 3.0,
            height: h,
        })
    }

    fn scroll(&self, terminal: &Terminal, y: f32, anchor: f32, thumb: Rectangle) -> Msg {
        let ratio =
            ((y - self.area.y - anchor) / (self.area.height - thumb.height)).clamp(0.0, 1.0);
        let target = ((1.0 - ratio) * terminal.term.history_size() as f32).round() as i32;
        Msg::Scroll(target - terminal.term.grid().display_offset() as i32)
    }
}

impl<'a> Screen<'a> {
    pub(super) fn new(terminal: &'a Terminal, focused: bool) -> Self {
        Self { terminal, focused }
    }

    fn on_mouse(
        &self,
        state: &mut State,
        event: mouse::Event,
        cursor: mouse::Cursor,
        grid: &Grid,
        shell: &mut Shell<'_, Msg>,
    ) {
        use mouse::{Button, Event::*};
        let over = cursor.position_over(grid.area);
        let terminal = self.terminal;
        let mods = state.modifiers;
        let mode = *terminal.term.mode();
        let report = !mods.shift() && mode.intersects(TermMode::MOUSE_MODE);
        match event {
            ButtonPressed(button) => {
                if let Some(menu) = state.menu.take() {
                    shell.request_redraw();
                    if let Some(p) = cursor.position_over(menu) {
                        if button == Button::Left {
                            let row = ((p.y - menu.y) / MENU_ROW) as usize;
                            let actions = [Msg::Copy, Msg::Paste, Msg::SelectAll, Msg::Clear];
                            if let Some(action) = actions.get(row) {
                                shell.publish(action.clone());
                            }
                        }
                        shell.capture_event();
                        return;
                    }
                }
                let Some(p) = over else { return };
                let (point, side) = grid.cell(terminal, p);
                if button == Button::Left
                    && p.x >= grid.area.x + grid.area.width - BAR
                    && let Some(thumb) = grid.thumb(terminal)
                {
                    let dy = if thumb.contains(p) {
                        p.y - thumb.y
                    } else {
                        thumb.height / 2.0
                    };
                    state.scrollbar = Some(dy);
                    shell.publish(grid.scroll(terminal, p.y, dy, thumb));
                } else if report {
                    let code = match button {
                        Button::Left => 0,
                        Button::Middle => 1,
                        Button::Right => 2,
                        _ => return,
                    };
                    state.remote_button = Some(code);
                    state.last_cell = Some(point);
                    shell.publish(Msg::Mouse(code, point, true, mods));
                } else if button == Button::Left {
                    let click = mouse::Click::new(p, button, state.click);
                    state.click = Some(click);
                    let kind = match click.kind() {
                        mouse::click::Kind::Single if mods.alt() => SelectionType::Block,
                        mouse::click::Kind::Single => SelectionType::Simple,
                        mouse::click::Kind::Double => SelectionType::Semantic,
                        mouse::click::Kind::Triple => SelectionType::Lines,
                    };
                    state.selection = true;
                    shell.publish(Msg::Focus(point, side, kind));
                } else if button == Button::Right {
                    let width = MENU_WIDTH.min(grid.area.width);
                    let height = MENU_ROW * MENU_ITEMS.len() as f32;
                    state.menu = Some(Rectangle {
                        x: p.x.min(grid.area.x + grid.area.width - width),
                        y: p.y
                            .min(grid.area.y + grid.area.height - height)
                            .max(grid.area.y),
                        width,
                        height,
                    });
                    shell.request_redraw();
                } else {
                    return;
                }
            }
            CursorMoved { position } => {
                let (point, side) = grid.cell(terminal, position);
                if state.menu.is_some() {
                    shell.request_redraw();
                    return;
                }
                if let (Some(dy), Some(thumb)) = (state.scrollbar, grid.thumb(terminal)) {
                    shell.publish(grid.scroll(terminal, position.y, dy, thumb));
                } else if state.selection {
                    shell.publish(Msg::Drag(point, side));
                } else if report
                    && over.is_some()
                    && state.last_cell != Some(point)
                    && (mode.contains(TermMode::MOUSE_MOTION)
                        || state.remote_button.is_some() && mode.contains(TermMode::MOUSE_DRAG))
                {
                    state.last_cell = Some(point);
                    shell.publish(Msg::Mouse(
                        32 + state.remote_button.unwrap_or(3),
                        point,
                        true,
                        mods,
                    ));
                } else {
                    return;
                }
            }
            ButtonReleased(button) => {
                if let Some(code) = state.remote_button.take() {
                    let p = cursor
                        .position()
                        .map(|pos| grid.cell(terminal, pos).0)
                        .or(state.last_cell);
                    if let Some(p) = p {
                        shell.publish(Msg::Mouse(code, p, false, mods));
                    }
                } else if button == Button::Left && (state.selection || state.scrollbar.is_some()) {
                    state.selection = false;
                    state.scrollbar = None;
                } else {
                    return;
                }
            }
            WheelScrolled { delta } => {
                let Some(p) = over else { return };
                state.fraction += match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * 3.0,
                    mouse::ScrollDelta::Pixels { y, .. } => y / grid.h,
                };
                let amount = state.fraction.trunc() as i32;
                if amount != 0 {
                    state.fraction -= amount as f32;
                    shell.publish(Msg::Wheel(amount, grid.cell(terminal, p).0, mods));
                }
            }
            _ => return,
        }
        shell.capture_event();
    }

    fn redraw(&self, state: &mut State, grid: &Grid, now: Instant, shell: &mut Shell<'_, Msg>) {
        // Never shrink the PTY to 2x2 on minimize. Limit reflows while dragging
        // a pane divider, keeping the last measured size once the drag stops.
        if grid.area.width < LEFT + BAR + grid.w * 2.0
            || grid.area.height < TOP * 2.0 + grid.h * 2.0
        {
            return;
        }
        let dims = grid.dimensions();
        if dims != self.terminal.size() {
            if let Some(at) = state.next_resize
                && now < at
            {
                shell.request_redraw_at(at);
            } else {
                state.next_resize = Some(now + Duration::from_millis(65));
                shell.publish(Msg::Resize(dims.0, dims.1));
            }
        }
        if let Some(at) = self.terminal.parser.sync_timeout().sync_timeout() {
            if now >= at {
                shell.publish(Msg::FlushSync);
            } else {
                shell.request_redraw_at(at);
            }
        }
        if !self.focused || state.unfocused {
            state.preedit = None;
            state.blink_at = None;
            state.hidden = false;
            return;
        }
        let term = &self.terminal.term;
        let pos = term.grid().cursor.point;
        let row = (pos.line.0.max(0) as usize + term.grid().display_offset())
            .min(term.screen_lines() - 1);
        let cursor = Rectangle::new(grid.origin(pos.column.0, row), Size::new(grid.w, grid.h));
        shell.request_input_method(&input_method::InputMethod::Enabled {
            cursor,
            purpose: input_method::Purpose::Terminal,
            preedit: state.preedit.as_ref().map(input_method::Preedit::as_ref),
        });
        if self.terminal.blink
            && term.mode().contains(TermMode::SHOW_CURSOR)
            && term.grid().display_offset() == 0
        {
            let at = state.blink_at.get_or_insert(now + BLINK);
            if now >= *at {
                state.hidden = !state.hidden;
                *at = now + BLINK;
            }
            shell.request_redraw_at(*at);
        } else {
            state.blink_at = None;
            state.hidden = false;
        }
    }
}

fn paragraph<T>(content: T, bounds: Size, size: u16, font: Font) -> text::Text<T> {
    text::Text {
        content,
        bounds,
        size: Pixels(f32::from(size)),
        font,
        align_x: text::Alignment::Left,
        // Cached text damage starts at the supplied position. The fixed line
        // height keeps the same baseline when anchored at the top of the row.
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Auto,
        wrapping: text::Wrapping::None,
        line_height: text::LineHeight::Absolute(Pixels(bounds.height)),
    }
}

impl Widget<Msg, Theme, Renderer> for Screen<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        // Iced may reuse this widget tree across tabs. Never pass a selection
        // drag, context menu or partially composed input to another terminal.
        if state.widget_id != self.terminal.widget_id {
            *state = State {
                widget_id: self.terminal.widget_id,
                unfocused: state.unfocused,
                ..State::default()
            };
        }
        if state.font != self.terminal.font {
            state.font = self.terminal.font;
            let (w, h) = metrics(state.font);
            let run = paragraph(
                "0000000000000000",
                Size::new(w * 32.0, h),
                state.font,
                mono_font(),
            );
            let width = <Renderer as text::Renderer>::Paragraph::with_text(run).min_width() / 16.0;
            state.width = if width.is_finite() && width >= w * 0.8 && width <= w * 1.25 {
                width
            } else {
                w
            };
        }
        layout::Node::new(limits.resolve(Length::Fill, Length::Fill, Size::ZERO))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let grid = Grid::new(layout.bounds(), state);
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                self.redraw(state, &grid, *now, shell)
            }
            Event::Window(window::Event::Unfocused) => {
                state.unfocused = true;
                state.preedit = None;
                state.selection = false;
                state.scrollbar = None;
                state.remote_button = None;
                state.modifiers = keyboard::Modifiers::default();
                state.menu = None;
                shell.request_redraw();
            }
            Event::Window(window::Event::Focused) => {
                state.unfocused = false;
                shell.request_redraw();
            }
            Event::InputMethod(ime) if self.focused && !state.unfocused => {
                match ime {
                    input_method::Event::Preedit(s, range) => {
                        state.preedit = Some(input_method::Preedit {
                            content: s.clone(),
                            selection: range.clone(),
                            text_size: Some(Pixels(self.terminal.font as f32)),
                        });
                    }
                    input_method::Event::Commit(s) => {
                        state.preedit = None;
                        shell.publish(Msg::Commit(s.clone()));
                    }
                    _ => state.preedit = None,
                }
                shell.capture_event();
                shell.request_redraw();
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => state.modifiers = *mods,
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => {
                if state.menu.take().is_some()
                    && key == &keyboard::Key::Named(keyboard::key::Named::Escape)
                {
                    shell.capture_event();
                    shell.request_redraw();
                }
                state.hidden = false;
                state.blink_at = None;
            }
            Event::Mouse(m) => self.on_mouse(state, *m, cursor, &grid, shell),
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.menu.is_some_and(|menu| cursor.is_over(menu)) {
            mouse::Interaction::Pointer
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(clip) = layout.bounds().intersection(viewport) else {
            return;
        };
        let state = tree.state.downcast_ref::<State>();
        let grid = Grid::new(layout.bounds(), state);
        renderer.with_layer(clip, |r| {
            self.paint(r, &grid, clip, state);
            if let Some(thumb) = grid.thumb(self.terminal) {
                quad(
                    r,
                    thumb,
                    if cursor.is_over(thumb) {
                        rgb(0xa3c4e5)
                    } else {
                        rgb(0x527896)
                    },
                );
            }
            if let Some(menu) = state.menu {
                r.with_layer(clip, |r| {
                    quad(r, menu, Color::WHITE);
                    for (i, (zh, en)) in MENU_ITEMS.into_iter().enumerate() {
                        let row = Rectangle {
                            y: menu.y + i as f32 * MENU_ROW,
                            height: MENU_ROW,
                            ..menu
                        };
                        let Some(row_clip) = row.intersection(&clip) else {
                            continue;
                        };
                        if cursor.is_over(row) {
                            quad(r, row, rgb(0xe0eeff));
                        }
                        let run = paragraph(tr(zh, en).to_owned(), row.size(), 14, ui_font());
                        r.fill_text(
                            run,
                            Point::new(row.x + 15.0, row.y),
                            rgb(0x19354c),
                            row_clip,
                        );
                    }
                });
            }
        });
    }
}

fn quad(renderer: &mut Renderer, bounds: Rectangle, color: Color) {
    renderer.fill_quad(
        Quad {
            bounds,
            snap: true,
            ..Quad::default()
        },
        color,
    );
}

fn rgb(value: u32) -> Color {
    Color::from_rgb8((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub(super) fn palette(i: usize) -> ansi::Rgb {
    const COLORS: [u32; 16] = [
        0x23323e, 0xff8581, 0x7be69c, 0xffd990, 0x77baff, 0xef92df, 0x68dbcd, 0xe5f0f8, 0x859bb1,
        0xffa6a1, 0x9ef3b9, 0xffe7af, 0x9cccff, 0xffbcef, 0xb2f6ec, 0xffffff,
    ];
    let value = match i {
        0..=15 => COLORS[i],
        16..=231 => {
            let shade = |n: usize| [0u32, 95, 135, 175, 215, 255][n % 6];
            let n = i - 16;
            shade(n / 36) << 16 | shade(n / 6) << 8 | shade(n)
        }
        232..=255 => (8 + 10 * (i - 232) as u32) * 0x010101,
        257 => 0x193950,
        258 => 0x4ce0b1,
        259..=266 => (COLORS[i - 259] & 0xfefefe) >> 1,
        267 => 0xffffff,
        268 => 0x9aaec7,
        _ => 0xe5f0f8,
    };
    ansi::Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

fn resolve(colors: &Colors, color: ansi::Color) -> Color {
    let mapped = |index: usize| colors[index].unwrap_or_else(|| palette(index));
    let value = match color {
        ansi::Color::Named(n) => mapped(n as usize),
        ansi::Color::Indexed(n) => mapped(n as usize),
        ansi::Color::Spec(rgb) => rgb,
    };
    Color::from_rgb8(value.r, value.g, value.b)
}

impl Screen<'_> {
    fn paint(&self, r: &mut Renderer, grid: &Grid, clip: Rectangle, state: &State) {
        let t = &self.terminal.term;
        let content = t.renderable_content();
        let colors = content.colors;
        let base = resolve(colors, ansi::Color::Named(ansi::NamedColor::Background));
        // The shared terminal backdrop extends through the margins and command bar.
        // Honour explicit ANSI background overrides from the remote application.
        if colors[ansi::NamedColor::Background as usize].is_some() {
            quad(r, grid.area, base);
        }
        let selection = content.selection;
        let cursor_color = resolve(colors, ansi::Color::Named(ansi::NamedColor::Cursor));
        let mut cursor_shape = content.cursor.shape;
        let cursor = content.cursor.point;
        let focused = self.focused && !state.unfocused;
        if state.hidden {
            cursor_shape = ansi::CursorShape::Hidden;
        } else if !focused && cursor_shape != ansi::CursorShape::Hidden {
            cursor_shape = ansi::CursorShape::HollowBlock;
        }

        for row in 0..t.screen_lines() {
            let y = grid.origin(0, row).y;
            if y >= clip.y + clip.height {
                break;
            }
            if y + grid.h <= clip.y {
                continue;
            }
            let line = Line(row as i32 - content.display_offset as i32);
            let cells = &t.grid()[line];
            let mut col = 0;
            while col < t.columns() {
                let start = col;
                let point = CellPoint::new(line, Column(start));
                let cell = &cells[point.column];
                let flags = cell.flags;
                col += 1;
                if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                let is_cursor = point == cursor && cursor_shape != ansi::CursorShape::Hidden;
                let selected = selection.is_some_and(|s| s.contains(point));
                let plain = cell.c.is_ascii() && cell.zerowidth().is_none();
                if plain && !is_cursor {
                    // Draw contiguous ASCII in one shaping pass. Non-ASCII and
                    // combining glyphs keep the terminal's explicit cell positions.
                    while col < t.columns() {
                        let next_point = CellPoint::new(line, Column(col));
                        let next = &cells[next_point.column];
                        if next_point == cursor
                            || next.fg != cell.fg
                            || next.bg != cell.bg
                            || next.flags != flags
                            || !next.c.is_ascii()
                            || next.zerowidth().is_some()
                            || selection.is_some_and(|s| s.contains(next_point)) != selected
                        {
                            break;
                        }
                        col += 1;
                    }
                } else if flags.contains(Flags::WIDE_CHAR) {
                    col = (col + 1).min(t.columns());
                }
                let width = (col - start) as f32 * grid.w;
                let origin = grid.origin(start, row);
                let bounds = Rectangle::new(origin, Size::new(width, grid.h));
                let mut fg = resolve(colors, cell.fg);
                let mut bg = resolve(colors, cell.bg);
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if flags.contains(Flags::DIM) {
                    fg.a = 0.62;
                }
                if selected {
                    bg = rgb(0x34618a);
                    fg = Color::WHITE;
                }
                if is_cursor && cursor_shape == ansi::CursorShape::Block {
                    fg = rgb(0x142d40);
                    bg = cursor_color;
                }
                if bg != base {
                    quad(r, bounds, bg);
                }
                if is_cursor {
                    let x = origin.x;
                    let bottom = y + grid.h - 1.0;
                    match cursor_shape {
                        ansi::CursorShape::Beam => quad(
                            r,
                            Rectangle {
                                width: 2.0,
                                ..bounds
                            },
                            cursor_color,
                        ),
                        ansi::CursorShape::Underline => quad(
                            r,
                            Rectangle {
                                y: bottom - 1.0,
                                height: 2.0,
                                ..bounds
                            },
                            cursor_color,
                        ),
                        ansi::CursorShape::HollowBlock => {
                            for x in [x, x + width - 1.0] {
                                quad(
                                    r,
                                    Rectangle {
                                        x,
                                        width: 1.0,
                                        ..bounds
                                    },
                                    cursor_color,
                                )
                            }
                            for y in [y, bottom] {
                                quad(
                                    r,
                                    Rectangle {
                                        y,
                                        height: 1.0,
                                        ..bounds
                                    },
                                    cursor_color,
                                )
                            }
                        }
                        _ => {}
                    }
                }
                if flags.contains(Flags::HIDDEN) {
                    continue;
                }
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    let underline = cell
                        .underline_color()
                        .map(|c| resolve(colors, c))
                        .unwrap_or(fg);
                    quad(
                        r,
                        Rectangle {
                            y: y + grid.h - 2.0,
                            height: 1.0,
                            ..bounds
                        },
                        underline,
                    );
                }
                if flags.contains(Flags::STRIKEOUT) {
                    quad(
                        r,
                        Rectangle {
                            y: bounds.center_y(),
                            height: 1.0,
                            ..bounds
                        },
                        fg,
                    );
                }
                let mut end = col;
                if plain {
                    while end > start && cells[Column(end - 1)].c == ' ' {
                        end -= 1;
                    }
                    if end == start {
                        continue;
                    }
                }
                // Tiny-skia uses the local clip to cull cached runs. Keep room for
                // italic overhang and combining marks, in logical coordinates.
                let ink = Rectangle {
                    width: (end - start) as f32 * grid.w,
                    ..bounds
                };
                let Some(run_clip) = ink.expand([grid.h * 0.2, grid.w]).intersection(&clip) else {
                    continue;
                };
                let mut glyphs = if plain {
                    (start..end).map(|n| cells[Column(n)].c).collect::<String>()
                } else {
                    String::from(cell.c)
                };
                if let Some(extra) = cell.zerowidth() {
                    glyphs.extend(extra);
                }
                // Wide cells have their own two-column bounds. Use real CJK
                // weights here; asking for a Latin italic can lose Han glyphs.
                let face = if flags.contains(Flags::WIDE_CHAR) {
                    if flags.contains(Flags::BOLD) {
                        bold()
                    } else {
                        ui_font()
                    }
                } else {
                    let mut face = mono_font();
                    if flags.contains(Flags::BOLD) {
                        face.weight = font::Weight::Bold;
                    }
                    if flags.contains(Flags::ITALIC) {
                        face.style = font::Style::Italic;
                    }
                    face
                };
                let text = paragraph(
                    glyphs,
                    Size::new(width + 1.0, grid.h),
                    self.terminal.font,
                    face,
                );
                r.fill_text(text, origin, fg, run_clip);
            }
        }
    }
}

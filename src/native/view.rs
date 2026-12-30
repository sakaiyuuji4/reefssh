pub(super) use super::fonts::bold;
use super::icons::icon;
use super::*;
use iced::widget::{
    button, canvas, checkbox, column, container, mouse_area, opaque, pin, row, scrollable, space,
    stack, text, text_input, tooltip,
};
use iced::{Alignment, Border, Color, Element, Fill, Length, Padding, Shadow, Vector, color};
use iced::{Degrees, gradient};

const INK: Color = color!(0x20334a);
const DIM: Color = color!(0x617894);
const LINE: Color = color!(0xd5e1ed);
const BLUE: Color = color!(0x126cda);
const PALE: Color = color!(0xeaf3ff);
const BAR: Color = color!(0xf3f7fb);
const WHITE: Color = Color::WHITE;
const NAVY: Color = color!(0x112a40);
const GREEN: Color = color!(0x0ab582);
const ERROR: Color = color!(0xbc4035);

type El<'a> = Element<'a, Msg>;

// Keep the underlying widget state, but never let a covered input receive keys
// or participate in focus traversal (especially while entering a password).
fn passive<'a>(body: El<'a>) -> El<'a> {
    use iced::advanced::{
        Layout, Widget, layout, renderer,
        widget::{Tree, tree},
    };
    struct Backdrop<'a>(El<'a>);
    impl Widget<Msg, Theme, iced::Renderer> for Backdrop<'_> {
        fn tag(&self) -> tree::Tag {
            self.0.as_widget().tag()
        }
        fn state(&self) -> tree::State {
            self.0.as_widget().state()
        }
        fn children(&self) -> Vec<Tree> {
            self.0.as_widget().children()
        }
        fn diff(&self, tree: &mut Tree) {
            self.0.as_widget().diff(tree)
        }
        fn size(&self) -> Size<Length> {
            self.0.as_widget().size()
        }
        fn size_hint(&self) -> Size<Length> {
            self.0.as_widget().size_hint()
        }
        fn layout(
            &mut self,
            tree: &mut Tree,
            r: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            self.0.as_widget_mut().layout(tree, r, limits)
        }
        fn update(
            &mut self,
            tree: &mut Tree,
            event: &iced::Event,
            layout: Layout<'_>,
            _: mouse::Cursor,
            r: &iced::Renderer,
            clipboard: &mut dyn iced::advanced::Clipboard,
            shell: &mut iced::advanced::Shell<'_, Msg>,
            viewport: &iced::Rectangle,
        ) {
            if matches!(
                event,
                iced::Event::Window(window::Event::Focused | window::Event::Unfocused)
                    | iced::Event::Keyboard(keyboard::Event::ModifiersChanged(_))
            ) {
                self.0.as_widget_mut().update(
                    tree,
                    event,
                    layout,
                    mouse::Cursor::Unavailable,
                    r,
                    clipboard,
                    shell,
                    viewport,
                );
            }
        }
        fn draw(
            &self,
            tree: &Tree,
            r: &mut iced::Renderer,
            theme: &Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            _: mouse::Cursor,
            viewport: &iced::Rectangle,
        ) {
            self.0.as_widget().draw(
                tree,
                r,
                theme,
                style,
                layout,
                mouse::Cursor::Unavailable,
                viewport,
            );
        }
    }
    Element::new(Backdrop(body))
}
pub(super) fn theme() -> Theme {
    Theme::custom(
        "ReefSSH",
        iced::theme::Palette {
            background: WHITE,
            text: INK,
            primary: BLUE,
            success: GREEN,
            warning: color!(0xe27d12),
            danger: ERROR,
        },
    )
}
fn bg(c: Color) -> container::Style {
    container::Style::default().background(c)
}

const RAIL_WIDTH: f32 = 9.;

pub(super) fn rail() -> scrollable::Scrollbar {
    scrollable::Scrollbar::new()
        .width(RAIL_WIDTH)
        .scroller_width(6)
}

// Iced overlays both scrollbars on the content in two-axis mode. Leave
// matching space in the content and viewport so the final row and column
// can scroll completely into view without changing the vertical offsets.
pub(super) fn scrollable_text<'a, M: 'a>(
    lines: iced::widget::Column<'a, M>,
    visible_height: Option<f32>,
    min_width: f32,
) -> scrollable::Scrollable<'a, M> {
    use iced::advanced::{Layout, Widget, layout, renderer, widget::Tree};

    const GUTTER: f32 = RAIL_WIDTH + 3.;
    const INSET: Padding = Padding {
        right: GUTTER,
        bottom: GUTTER,
        ..Padding::ZERO
    };
    struct Lines<'a, M> {
        column: iced::widget::Column<'a, M>,
        min_width: f32,
    }
    impl<M> Widget<M, Theme, iced::Renderer> for Lines<'_, M> {
        fn children(&self) -> Vec<Tree> {
            self.column.children()
        }
        fn diff(&self, tree: &mut Tree) {
            self.column.diff(tree)
        }
        fn size(&self) -> Size<Length> {
            self.column.size()
        }
        fn layout(
            &mut self,
            tree: &mut Tree,
            r: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            self.column
                .layout(tree, r, &limits.min_width(self.min_width))
        }
        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            r: &iced::Renderer,
            operation: &mut dyn iced::advanced::widget::Operation,
        ) {
            self.column.operate(tree, layout, r, operation)
        }
        fn draw(
            &self,
            tree: &Tree,
            r: &mut iced::Renderer,
            theme: &Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &iced::Rectangle,
        ) {
            self.column.draw(
                tree,
                r,
                theme,
                style,
                layout,
                cursor,
                &viewport.shrink(INSET),
            );
        }
    }

    scrollable(Element::new(Lines {
        column: lines.padding(INSET),
        min_width,
    }))
    .width(Fill)
    .height(visible_height.map_or(Fill, |h| Length::Fixed(h + GUTTER)))
    .direction(scrollable::Direction::Both {
        vertical: rail(),
        horizontal: rail(),
    })
    .style(rails)
}

pub(super) fn rails(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let (x, y) = match status {
        scrollable::Status::Dragged {
            is_horizontal_scrollbar_dragged: x,
            is_vertical_scrollbar_dragged: y,
            ..
        }
        | scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered: x,
            is_vertical_scrollbar_hovered: y,
            ..
        } => (x, y),
        _ => (false, false),
    };
    for (bar, active) in [
        (&mut style.horizontal_rail, x),
        (&mut style.vertical_rail, y),
    ] {
        bar.background = Some(color!(0xf2f6fb).into());
        bar.border = Border::default();
        bar.scroller.background = if active {
            color!(0x7e9dc1)
        } else {
            color!(0xb9c9dc)
        }
        .into();
        bar.scroller.border = Border::default().rounded(4);
    }
    style.gap = Some(BAR.into());
    style
}

pub(super) fn secondary_style(_: &Theme, s: button::Status) -> button::Style {
    let (a, b, c, fg) = match s {
        button::Status::Hovered => (color!(0xf5faff), color!(0xe5f1ff), color!(0x94bdf0), BLUE),
        button::Status::Pressed => (color!(0xd9eaff), color!(0xe7f2ff), color!(0x85afe6), BLUE),
        button::Status::Disabled => (BAR, BAR, LINE, color!(0x9aacbf)),
        _ => (WHITE, color!(0xf8fafd), color!(0xcad9eb), INK),
    };
    button::Style {
        border: edge(c, 4.),
        text_color: fg,
        shadow: lift(1., 2., 0.065),
        ..button::Style::default().with_background(wash(a, b))
    }
}

fn wash(top: Color, bottom: Color) -> gradient::Linear {
    gradient::Linear::new(Degrees(180.))
        .add_stop(0., top)
        .add_stop(1., bottom)
}
fn lift(y: f32, blur: f32, strength: f32) -> Shadow {
    Shadow {
        color: color!(0x18365d).scale_alpha(strength),
        offset: Vector::new(0., y),
        blur_radius: blur,
    }
}
fn edge(color: Color, r: f32) -> Border {
    Border::default().width(1).color(color).rounded(r)
}
fn rule<'a>(tone: Color) -> El<'a> {
    container(space())
        .width(Fill)
        .height(1)
        .style(move |_| bg(tone))
        .into()
}
fn divider<'a>(height: f32, tone: Color) -> El<'a> {
    container(space())
        .width(1)
        .height(height)
        .style(move |_| bg(tone))
        .into()
}
pub(super) fn card(_: &Theme) -> container::Style {
    container::Style {
        border: edge(color!(0xc3d4e9), 8.),
        shadow: lift(7., 22., 0.20),
        ..bg(WHITE)
    }
}
pub(super) fn input_style(_: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    let hover = matches!(status, text_input::Status::Hovered);
    let disabled = matches!(status, text_input::Status::Disabled);
    text_input::Style {
        background: if disabled {
            BAR.into()
        } else {
            wash(color!(0xfcfdff), WHITE).into()
        },
        border: edge(
            if focused {
                color!(0x3689ee)
            } else if hover {
                color!(0x91b3dd)
            } else {
                color!(0xc7d7eb)
            },
            4.,
        ),
        icon: DIM,
        placeholder: color!(0x8ca0b8),
        value: INK,
        selection: color!(0xb8d9ff),
    }
}
fn tool<'a>(
    glyph: &'static str,
    size: u16,
    tone: Color,
    msg: Msg,
    tip: &'static str,
    up: bool,
) -> El<'a> {
    let content = button(container(icon(glyph, size, tone)).center(28))
        .on_press(msg)
        .padding(0)
        .style(|_, s| button::Style {
            border: edge(
                if matches!(s, button::Status::Hovered) {
                    color!(0xc9ddf8)
                } else {
                    Color::TRANSPARENT
                },
                4.,
            ),
            ..panel_style(s, Color::TRANSPARENT, DIM)
        });
    tooltip(
        content,
        text(tip).size(12).color(WHITE),
        if up {
            tooltip::Position::Top
        } else {
            tooltip::Position::Bottom
        },
    )
    .delay(Duration::from_millis(460))
    .gap(5)
    .padding(6)
    .snap_within_viewport(true)
    .style(|_| bg(INK).border(Border::default().rounded(4)))
    .into()
}
fn terminal_tool<'a>(glyph: &'static str, tip: &'static str, msg: Msg) -> El<'a> {
    let item = button(container(icon(glyph, 16, color!(0xd5e6f7))).center(29))
        .padding(0)
        .on_press(msg)
        .style(|_, s| button::Style {
            border: Border::default().rounded(4),
            ..button::Style::default().with_background(match s {
                button::Status::Hovered => color!(0x294d6b),
                button::Status::Pressed => color!(0x37618a),
                _ => Color::TRANSPARENT,
            })
        });
    tooltip(item, text(tip).size(12), tooltip::Position::Top)
        .delay(Duration::from_millis(410))
        .gap(5)
        .snap_within_viewport(true)
        .style(card)
        .padding(7)
        .into()
}

fn label_text(name: &str, n: usize) -> String {
    if name.chars().count() > n {
        format!("{}…", name.chars().take(n).collect::<String>())
    } else {
        name.into()
    }
}

fn marker_color(marker: ServerMarker) -> Color {
    match marker {
        ServerMarker::Red => color!(0xd7414c),
        ServerMarker::Amber => color!(0xd47708),
        ServerMarker::Green => color!(0x078455),
        ServerMarker::Cyan => color!(0x008fa9),
        ServerMarker::Violet => color!(0x8256d1),
    }
}

fn group_title(group: &str, gutter: f32) -> El<'_> {
    container(
        row![
            icon("Folder", 14, DIM),
            text(group)
                .size(12)
                .font(bold())
                .color(DIM)
                .wrapping(text::Wrapping::None)
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .width(Fill)
    .clip(true)
    .padding([5., gutter])
    .style(|_| bg(BAR))
    .into()
}

fn profile_tags<'a>(login: &'a Login, profiles: &'a [Profile]) -> El<'a> {
    use ServerMarker::*;
    let mut groups = profiles
        .iter()
        .map(|p| p.group.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    groups.dedup();
    let mut fields = row![field(
        tr("分组（可选）", "Group (optional)"),
        &login.group,
        Field::Group
    )]
    .spacing(8)
    .align_y(Alignment::End);
    if !groups.is_empty() {
        fields = fields.push(
            iced::widget::pick_list(groups, None::<&str>, |name: &str| {
                Msg::Field(Field::Group, name.into())
            })
            .placeholder(tr("已有分组", "Existing"))
            .width(105)
            .padding([9, 7])
            .text_size(12),
        );
    }
    let mut swatches = row![].spacing(3).align_y(Alignment::Center);
    for marker in [
        None,
        Some(Red),
        Some(Amber),
        Some(Green),
        Some(Cyan),
        Some(Violet),
    ] {
        let selected = login.marker == marker;
        let swatch: El<'a> = if let Some(tone) = marker.map(marker_color) {
            container(space())
                .width(14)
                .height(14)
                .style(move |_| bg(tone).border(Border::default().rounded(7)))
                .into()
        } else {
            icon("X", 15, DIM)
        };
        swatches = swatches.push(
            button(container(swatch).center(26))
                .padding(0)
                .on_press(Msg::Marker(marker))
                .style(move |_, status| button::Style {
                    border: edge(if selected { BLUE } else { Color::TRANSPARENT }, 5.),
                    ..panel_style(status, if selected { PALE } else { WHITE }, INK)
                }),
        );
    }
    fields
        .push(
            column![
                text(tr("颜色标记", "Color marker")).size(13).color(DIM),
                container(swatches).center_y(34)
            ]
            .spacing(5),
        )
        .into()
}
fn panel_style(state: button::Status, base: Color, foreground: Color) -> button::Style {
    let c = match state {
        button::Status::Hovered => PALE,
        button::Status::Pressed => color!(0xd9ebff),
        _ => base,
    };
    button::Style {
        border: Border::default().rounded(5),
        text_color: if state == button::Status::Hovered {
            BLUE
        } else {
            foreground
        },
        ..button::Style::default().with_background(c)
    }
}
fn flat<'a>(title: impl Into<String>, msg: Msg) -> button::Button<'a, Msg> {
    button(text(title.into()).size(13).wrapping(text::Wrapping::None))
        .on_press(msg)
        .padding([6, 9])
        .style(|_, s| panel_style(s, Color::TRANSPARENT, INK))
}

pub(super) fn primary_style(theme: &Theme, s: button::Status) -> button::Style {
    if matches!(s, button::Status::Disabled) {
        return secondary_style(theme, s);
    }
    let (top, bottom) = match s {
        button::Status::Hovered => (color!(0x2a8afe), color!(0x116cdf)),
        button::Status::Pressed => (color!(0x0c58b3), color!(0x1467c9)),
        _ => (color!(0x1b7aeb), color!(0x1067d2)),
    };
    button::Style {
        text_color: WHITE,
        border: edge(color!(0x0e68d6), 5.),
        shadow: if matches!(s, button::Status::Pressed) {
            Shadow::default()
        } else {
            lift(2., 4., 0.17)
        },
        ..button::Style::default().with_background(wash(top, bottom))
    }
}
fn primary(title: &str, msg: Msg) -> button::Button<'static, Msg> {
    button(
        container(
            text(title.to_owned())
                .size(13)
                .wrapping(text::Wrapping::None),
        )
        .center_x(if english() {
            (title.chars().count() as u32 * 7 + 6).max(58)
        } else {
            (title.chars().count() as u32 * 14).max(58)
        }),
    )
    .on_press(msg)
    .padding([8, 11])
    .style(primary_style)
}
fn new_button<'a>(large: bool) -> El<'a> {
    let title = if large {
        tr("新建 SSH 连接", "New SSH connection")
    } else {
        tr("新建连接", "New connection")
    };
    button(
        row![
            icon("Plus", if large { 18 } else { 16 }, WHITE),
            text(title).size(if large { 15 } else { 13 })
        ]
        .align_y(Alignment::Center)
        .spacing(4),
    )
    .on_press(Msg::New)
    .padding(if large { [10, 22] } else { [6, 12] })
    .style(primary_style)
    .into()
}

fn terminal_button(name: &str, msg: Msg) -> button::Button<'static, Msg> {
    flat(name, msg).padding([5, 7]).style(|_, s| button::Style {
        text_color: color!(0xd4e8fc),
        border: Border::default().rounded(4),
        ..button::Style::default().with_background(if s == button::Status::Hovered {
            color!(0x294e6c)
        } else {
            Color::TRANSPARENT
        })
    })
}
fn field<'a>(title: &'static str, value: &'a str, f: Field) -> El<'a> {
    column![
        text(title).size(13).color(DIM),
        text_input("", value)
            .style(input_style)
            .padding(8)
            .on_input(move |v| Msg::Field(f, v))
            .on_submit(Msg::Submit)
    ]
    .spacing(5)
    .width(Fill)
    .into()
}
fn check<'a>(label: &'static str, on: bool, t: Toggle) -> El<'a> {
    checkbox(on)
        .label(label)
        .size(16)
        .spacing(7)
        .on_toggle(move |v| Msg::Switch(t, v))
        .into()
}
fn overlay<'a>(inside: El<'a>) -> El<'a> {
    opaque(
        container(opaque(inside))
            .center(Fill)
            .padding(12)
            .style(|_| bg(color!(0x112b45).scale_alpha(0.31))),
    )
}
fn dismiss_area<'a>() -> El<'a> {
    mouse_area(space().width(Fill).height(Fill))
        .on_press(Msg::HidePanel)
        .on_right_press(Msg::HidePanel)
        .into()
}

// Read window coordinates before tab and process scrollables offset the cursor.
struct MenuAnchor;
impl canvas::Program<Msg> for MenuAnchor {
    type State = ();

    fn update(
        &self,
        _: &mut (),
        event: &canvas::Event,
        bounds: iced::Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Msg>> {
        if matches!(
            event,
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
        ) {
            return cursor
                .position_over(bounds)
                .map(|point| canvas::Action::publish(Msg::Cursor(point)));
        }
        None
    }

    fn draw(
        &self,
        _: &(),
        _: &iced::Renderer,
        _: &Theme,
        _: iced::Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        vec![]
    }
}

impl App {
    fn terminal_pane(&self, id: u64, focus: bool) -> El<'_> {
        let s = &self.sessions[&id];
        let active = self.active == id;
        let terminal = s
            .term
            .view_focused(active && focus)
            .map(move |m| Msg::Terminal(id, m));
        let screen = container(terminal).width(Fill).height(Fill).clip(true);
        let Some([left, _]) = self.split else {
            return screen.into();
        };
        let accent = if active {
            color!(0x71e3ff)
        } else {
            color!(0xb5cbdf)
        };
        let title = row![
            icon("Terminal", 15, accent),
            text(format!(
                "{}  ·  {}@{}:{}",
                label(&s.profile),
                s.profile.user,
                s.profile.host,
                s.profile.port
            ))
            .wrapping(text::Wrapping::None)
            .size(13)
            .color(accent),
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        let mut header = row![
            button(container(title).width(Fill).clip(true))
                .width(Fill)
                .padding([4, 8])
                .on_press(Msg::Tab(id))
                .style(button::text)
        ]
        .align_y(Alignment::Center)
        .height(28);
        if id != left {
            header = header.push(terminal_button(
                tr("退出分屏", "Exit split"),
                Msg::TabAction(id, TabAction::Unsplit),
            ));
        }
        let header = container(header).width(Fill).style(move |_| {
            bg(if active {
                color!(0x225677)
            } else {
                color!(0x142f45)
            })
        });
        column![header, screen]
            .spacing(4)
            .width(Fill)
            .height(Fill)
            .into()
    }

    pub(super) fn view(&self) -> El<'_> {
        let id = self.active;
        let mut body = row![];
        let dimmed = self.prompt.is_some() || self.plugin_terminal.is_some();
        if self.left_visible() {
            let sidebar = if let Some(s) = self.current() {
                s.monitor
                    .sidebar(&s.profile.host, Some(s.phase))
                    .map(move |m| Msg::Monitor(id, m))
            } else {
                self.empty.sidebar("", None).map(|_| Msg::Noop)
            };
            body = body
                .push(
                    container(sidebar)
                        .width(self.side_width())
                        .height(Fill)
                        .clip(true),
                )
                .push(
                    mouse_area(
                        container(
                            container(space())
                                .width(1)
                                .height(Fill)
                                .style(|_| bg(color!(0xcad8e8))),
                        )
                        .width(4)
                        .height(Fill)
                        .style(|_| bg(color!(0xf2f6fb))),
                    )
                    .interaction(mouse::Interaction::ResizingHorizontally)
                    .on_press(Msg::StartDrag(true)),
                );
        }
        let mut main = column![self.toolbar()];
        if let Some(s) = self.current() {
            let focus = self.term_focus
                && !dimmed
                && self.panel.is_none()
                && !s.files.overlay_open()
                && !s.monitor.overlay_open();
            let terminal = if let Some([left, right]) = self.split {
                row![
                    self.terminal_pane(left, focus),
                    container(space())
                        .height(Fill)
                        .width(1)
                        .style(|_| bg(color!(0x476780))),
                    self.terminal_pane(right, focus),
                ]
                .spacing(6)
                .height(Fill)
                .width(Fill)
                .into()
            } else {
                self.terminal_pane(id, focus)
            };
            let mut term_body = column![terminal];
            if let Some(at) = s.retry.at {
                let seconds = at
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    .ceil() as u64;
                term_body = term_body.push(
                    row![
                        text(crate::trf!(
                            "网络中断，{seconds} 秒后重连",
                            "Connection lost. Retrying in {seconds}s"
                        ))
                        .size(13)
                        .color(color!(0xffc098)),
                        space::horizontal(),
                        terminal_button(
                            tr("取消重连", "Cancel retry"),
                            Msg::TabAction(id, TabAction::Disconnect)
                        ),
                        terminal_button(tr("立即重连", "Retry now"), Msg::Reconnect)
                    ]
                    .align_y(Alignment::Center),
                );
            } else if s.phase == Phase::Connecting && s.retry.attempt > 0 {
                term_body = term_body.push(
                    row![
                        text(tr("正在重连…", "Reconnecting…")).size(13).color(LINE),
                        space::horizontal(),
                        terminal_button(
                            tr("取消重连", "Cancel retry"),
                            Msg::TabAction(id, TabAction::Disconnect)
                        )
                    ]
                    .align_y(Alignment::Center),
                );
            } else if s.phase == Phase::Closed {
                term_body = term_body.push(
                    row![
                        text(label_text(&s.error, 80))
                            .size(13)
                            .color(color!(0xffc098)),
                        space::horizontal(),
                        terminal_button(tr("重新连接", "Reconnect"), Msg::Reconnect)
                    ]
                    .align_y(Alignment::Center),
                );
            } else if s.phase == Phase::Connecting {
                term_body = term_body.push(
                    text(crate::trf!(
                        "正在连接 {}:{}",
                        "Connecting to {}:{}",
                        s.profile.host,
                        s.profile.port
                    ))
                    .size(13)
                    .color(LINE),
                );
            }
            let bar = self
                .command_bar(s)
                .map(move |m| Msg::CommandBar(id, Box::new(m)));
            term_body = term_body.push(bar);
            main = main.push(
                container(term_body.spacing(7))
                    .padding(Padding::new(13.).top(11.).bottom(12.))
                    .width(Fill)
                    .height(Fill)
                    .style(|_| {
                        container::Style::default().background(
                            gradient::Linear::new(Degrees(154.))
                                .add_stop(0., color!(0x17374f))
                                .add_stop(0.34, color!(0x214864))
                                .add_stop(0.72, color!(0x1a3951))
                                .add_stop(1., NAVY),
                        )
                    }),
            );
            if self.bottom_visible() {
                main =
                    main.push(
                        mouse_area(
                            container(container(space()).width(32).height(3).style(|_| {
                                bg(color!(0xa1b2c7)).border(Border::default().rounded(2))
                            }))
                            .center_x(Fill)
                            .center_y(5)
                            .style(|_| container::Style::default().background(wash(BAR, LINE))),
                        )
                        .interaction(mouse::Interaction::ResizingVertically)
                        .on_press(Msg::StartDrag(false)),
                    );
                main = main.push(self.desk(s));
            }
            main = main.push(self.status_bar(s));
        } else {
            main = main.push(self.home());
        }
        body = body.push(main.width(Fill).height(Fill));
        let base = body.width(Fill).height(Fill).into();
        let blocked = dimmed
            || self.panel.is_some()
            || self
                .current()
                .is_some_and(|s| s.files.overlay_open() || s.monitor.overlay_open());
        let mut ui = stack![if blocked { passive(base) } else { base }]
            .width(Fill)
            .height(Fill);
        if let Some(prompt) = &self.prompt {
            let prompt_id = self.prompt_id;
            let dialog = self
                .dialog(prompt)
                .map(move |msg| Msg::Dialog(prompt_id, Box::new(msg)));
            ui = ui.push(overlay(dialog));
        } else if let Some(dialog) = &self.plugin_terminal {
            let token = dialog.id;
            ui = ui.push(overlay(
                dialog.view().map(move |m| Msg::PluginTerminal(token, m)),
            ));
        } else if let Some(panel) = self.panel {
            ui = ui.push(dismiss_area());
            if let Some(layer) = self.panel_view(panel) {
                ui = ui.push(layer);
            }
        } else if let Some(s) = self.current() {
            if s.files.checking_preview() {
                let cancel = button(text(tr("读取中 · 取消", "Reading · Cancel")).size(13))
                    .padding([7, 12])
                    .on_press(Msg::Files(id, files::Msg::Cancel));
                ui = ui.push(
                    container(cancel)
                        .align_right(Fill)
                        .align_top(Fill)
                        .padding(Padding::new(16.).top(54)),
                );
            } else if let Some(dialog) = s.files.overlay() {
                ui = ui.push(overlay(dialog.map(move |m| Msg::Files(id, m))));
            } else {
                let menu = s.monitor.context_menu(self.cursor, self.size);
                if let Some(dialog) = s.monitor.overlay() {
                    let layer = overlay(dialog.map(move |m| Msg::Monitor(id, m)));
                    ui = ui.push(if menu.is_some() {
                        passive(layer)
                    } else {
                        layer
                    });
                }
                if let Some(menu) = menu {
                    ui = ui.push(menu.map(move |m| Msg::Monitor(id, m)));
                }
            }
        }
        if let Some((notice, _)) = &self.toast {
            let badge = container(text(label_text(notice, 190)).size(13).color(WHITE))
                .padding([9, 14])
                .max_width(490)
                .style(|_| bg(INK).border(Border::default().rounded(6)));
            let notice = container(badge).align_right(Fill);
            ui = ui.push(if matches!(self.panel, Some(Panel::Tab(_))) {
                notice.align_bottom(Fill).padding(16)
            } else {
                notice.align_top(Fill).padding(Padding::new(16.).top(54))
            });
        }
        ui.push(canvas(MenuAnchor).width(Fill).height(Fill)).into()
    }

    fn toolbar(&self) -> El<'_> {
        let mut tabs = row![].spacing(1).align_y(Alignment::Center);
        for &id in &self.pages {
            let active = id == self.active;
            let targeted = self.panel == Some(Panel::Tab(id));
            let mut name = row![].align_y(Alignment::Center).spacing(9);
            if let Some(s) = self.sessions.get(&id) {
                let dot = match s.phase {
                    Phase::Ready => GREEN,
                    Phase::Connecting => color!(0xe79522),
                    Phase::Closed => color!(0x9baec4),
                };
                name = name
                    .push(
                        container(space())
                            .width(8)
                            .height(8)
                            .style(move |_| bg(dot).border(Border::default().rounded(4))),
                    )
                    .push(
                        text(label_text(label(&s.profile), 17))
                            .wrapping(text::Wrapping::None)
                            .size(14)
                            .font(if active { bold() } else { ui_font() }),
                    );
            } else {
                name = name.push(icon("Unplug", 17, BLUE)).push(
                    text(tr("快速连接", "Quick connect"))
                        .size(14)
                        .font(bold())
                        .wrapping(text::Wrapping::None),
                );
            }
            let tab = button(container(name).center_y(34).padding([0, 13]))
                .padding(0)
                .on_press(Msg::Tab(id))
                .style(move |_, s| {
                    panel_style(s, Color::TRANSPARENT, if active { INK } else { DIM })
                });
            let mut wrap = row![tab].align_y(Alignment::Center);
            if self.pages.len() > 1 || self.sessions.contains_key(&id) {
                wrap = wrap
                    .push(
                        button(container(icon("X", 13, DIM)).center(22))
                            .padding(0)
                            .on_press(Msg::Close(id))
                            .style(|_, s| panel_style(s, Color::TRANSPARENT, DIM)),
                    )
                    .push(space().width(5));
            } else {
                wrap = wrap.push(space().width(14));
            }
            let accent = container(space()).width(Fill).height(3).style(move |_| {
                bg(if active { BLUE } else { Color::TRANSPARENT })
                    .border(Border::default().rounded(iced::border::top(4)))
            });
            let tab = container(column![accent, wrap].width(Length::Shrink).height(38)).style(
                move |_| container::Style {
                    border: edge(
                        if active || targeted {
                            color!(0xcad9e9)
                        } else {
                            Color::TRANSPARENT
                        },
                        4.,
                    )
                    .rounded(iced::border::top(5)),
                    shadow: if active {
                        lift(1., 3., 0.06)
                    } else {
                        Shadow::default()
                    },
                    ..bg(if active {
                        WHITE
                    } else if targeted {
                        PALE
                    } else {
                        Color::TRANSPARENT
                    })
                },
            );
            tabs = tabs.push(mouse_area(tab).on_right_press(Msg::Panel(Panel::Tab(id))));
            if !active {
                tabs = tabs.push(divider(23., LINE));
            }
        }
        tabs = tabs.push(
            container(tool(
                "Plus",
                19,
                DIM,
                Msg::Plus,
                tr("新标签页", "New tab"),
                false,
            ))
            .padding([0, 4]),
        );
        let low = self.low();
        let toggle = iced::widget::toggler(low)
            .size(15)
            .on_toggle(|v| Msg::Switch(Toggle::Low, v))
            .style(move |theme, s| {
                let mut style = iced::widget::toggler::default(theme, s);
                style.background = if low { BLUE } else { color!(0x92a6bd) }.into();
                style.foreground = WHITE.into();
                style.padding_ratio = 0.115;
                style
            });
        let mut bar = row![
            container(tool(
                "FolderOpen",
                21,
                BLUE,
                Msg::Panel(Panel::Servers),
                tr("服务器列表", "Server list"),
                false
            ))
            .padding([0, 5]),
            container(
                scrollable(tabs)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::new().width(2).scroller_width(2)
                    ))
                    .width(Fill)
                    .height(39)
                    .id("tabs")
            )
            .width(Fill)
            .padding(Padding::new(0.).top(5)),
            button(text(tr("低负载", "Low load")).size(13))
                .on_press(Msg::Switch(Toggle::Low, !low))
                .padding([4, 1])
                .style(|_, s| panel_style(s, Color::TRANSPARENT, DIM)),
            toggle
        ]
        .spacing(5)
        .align_y(Alignment::Center);
        if !low && !self.full && (self.current().is_some() || !self.profiles.is_empty()) {
            bar = bar.push(space().width(2)).push(tool(
                "PanelLeft",
                16,
                DIM,
                Msg::Switch(Toggle::Sidebar, !self.left),
                tr("切换系统监控", "Toggle system monitor"),
                false,
            ));
            if self.current().is_some() && !self.dock {
                bar = bar.push(tool(
                    "PanelBottom",
                    16,
                    DIM,
                    Msg::Switch(Toggle::Bottom, true),
                    tr("显示底栏", "Show bottom panel"),
                    false,
                ));
            }
        }
        if self.current().is_some() && !self.bottom_visible() {
            bar = bar.push(tool(
                "ArrowRightLeft",
                16,
                DIM,
                Msg::Panel(Panel::Transfers),
                tr("传输", "Transfers"),
                false,
            ));
        }
        bar = bar.push(tool(
            "Settings",
            17,
            DIM,
            Msg::Prefs,
            tr("设置", "Settings"),
            false,
        ));
        column![
            container(bar)
                .padding([0, 9])
                .height(43)
                .width(Fill)
                .style(|_| container::Style::default()
                    .background(wash(color!(0xf3f7fb), color!(0xe9f0f7)))),
            rule(color!(0xcad8e7))
        ]
        .height(44)
        .into()
    }

    pub(super) fn server_rows(
        &self,
        query: &str,
    ) -> impl Iterator<Item = (usize, &Profile, Option<&str>)> {
        let query = query.trim().to_lowercase();
        let grouped = self.profiles.first().is_some_and(|p| !p.group.is_empty());
        let mut previous = None;
        self.profiles.iter().enumerate().filter_map(move |(i, p)| {
            let group = if p.group.is_empty() {
                tr("未分组", "Ungrouped")
            } else {
                p.group.as_str()
            };
            if !query.is_empty()
                && ![&p.name, &p.host, &p.user]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
                && !(grouped && group.to_lowercase().contains(&query))
            {
                return None;
            }
            let header = (grouped && previous != Some(&p.group)).then_some(group);
            previous = Some(&p.group);
            Some((i, p, header))
        })
    }

    fn home(&self) -> El<'_> {
        if self.profiles.is_empty() {
            let art = column![
                super::icons::mark(),
                text(tr("欢迎来到 ReefSSH", "Welcome to ReefSSH"))
                    .size(29)
                    .font(bold())
                    .color(color!(0x15315a)),
                space().height(2),
                new_button(true)
            ]
            .spacing(14)
            .align_x(Alignment::Center);
            return container(art)
                .center(Fill)
                .padding(Padding::new(0.).bottom(self.size.height * 0.06))
                .style(|_| {
                    container::Style::default().background(
                        wash(WHITE, WHITE)
                            .add_stop(0.45, color!(0xeaf5ff))
                            .add_stop(0.76, color!(0xf8fbff)),
                    )
                })
                .into();
        }
        let body_width = self.size.width
            - if self.left_visible() {
                self.side_width() + 4.
            } else {
                0.
            };
        let narrow = body_width < 843.;
        let gutter = if narrow { 12. } else { 18. };
        let title = |s: &'static str, ratio| {
            container(
                text(s)
                    .size(13)
                    .color(color!(0x536981))
                    .wrapping(text::Wrapping::None),
            )
            .width(Length::FillPortion(ratio))
            .padding([0., gutter])
            .center_y(36)
            .clip(true)
        };
        let head = row![
            title(tr("服务器名称", "Server name"), 38),
            divider(36., LINE),
            title(tr("IP 地址或域名", "IP address or hostname"), 36),
            divider(36., LINE),
            title(tr("使用账号", "Username"), 26)
        ];
        let mut list = column![];
        for (i, p, header) in self.server_rows("") {
            if let Some(group) = header {
                list = list.push(group_title(group, gutter));
            }
            let ip = if p.port == 22 {
                p.host.clone()
            } else {
                format!("{}:{}", p.host, p.port)
            };
            let user = container(
                text(p.user.as_str())
                    .size(14)
                    .wrapping(text::Wrapping::None),
            )
            .width(Fill)
            .clip(true);
            let name = container(text(label(p)).size(14).wrapping(text::Wrapping::None))
                .width(Fill)
                .clip(true);
            let line = row![
                container(
                    row![
                        icon(
                            "Server",
                            17,
                            p.marker.map_or(color!(0x397acc), marker_color)
                        ),
                        name
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center)
                )
                .width(Length::FillPortion(38))
                .padding([0., gutter]),
                space().width(1),
                container(
                    text(ip)
                        .font(mono_font())
                        .size(13)
                        .wrapping(text::Wrapping::None)
                )
                .width(Length::FillPortion(36))
                .padding([0., gutter])
                .clip(true),
                space().width(1),
                container(
                    row![user, icon("ChevronRight", 15, color!(0x7b94b0))]
                        .align_y(Alignment::Center)
                        .spacing(5)
                )
                .width(Length::FillPortion(26))
                .padding([0., gutter])
            ]
            .align_y(Alignment::Center);
            if i > 0 {
                list = list.push(rule(color!(0xe8eef5)));
            }
            list = list.push(
                mouse_area(
                    button(container(line).width(Fill).center_y(45))
                        .width(Fill)
                        .padding(0)
                        .on_press(Msg::Quick(i))
                        .style(move |_, s| {
                            let mut style = panel_style(
                                s,
                                if i % 2 == 0 { WHITE } else { color!(0xfbfdff) },
                                INK,
                            );
                            style.border = Border::default();
                            style
                        }),
                )
                .on_right_press(Msg::Panel(Panel::Profile(i))),
            );
        }
        let table = column![
            container(head)
                .width(Fill)
                .style(|_| container::Style::default()
                    .background(wash(color!(0xf7faff), color!(0xeef4fa)))
                    .border(Border::default().rounded(iced::border::top(5)))),
            rule(LINE),
            scrollable(list).height(Length::Shrink)
        ];
        let body = column![
            row![
                icon("Server", 22, BLUE),
                text(tr("Linux 服务器", "Linux servers"))
                    .size(19)
                    .font(bold())
                    .color(INK),
                space().width(Fill),
                new_button(false)
            ]
            .width(Fill)
            .align_y(Alignment::Center)
            .spacing(9),
            container(table)
                .padding(1)
                .width(Fill)
                .clip(true)
                .style(|_| container::Style {
                    border: edge(LINE, 6.),
                    shadow: lift(2., 7., 0.064),
                    ..bg(WHITE)
                })
        ]
        .spacing(15);
        let width = (body_width * if narrow { 0.90 } else { 0.80 }).min(960.);
        container(container(body).width(width))
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::Center)
            .padding(
                Padding::new(0.)
                    .top(
                        (self.size.height - 44.)
                            * if self.size.height < 690. { 0.10 } else { 0.15 },
                    )
                    .bottom(30),
            )
            .style(|_| {
                container::Style::default()
                    .background(wash(color!(0xf7faff), WHITE).add_stop(0.12, WHITE))
            })
            .into()
    }

    fn command_bar<'a>(&'a self, s: &'a Session) -> El<'a> {
        let mut input = text_input(
            tr("输入命令，回车执行", "Enter a command and press Enter"),
            &s.line,
        )
        .padding([6, 10])
        .id("command")
        .size(14)
        .style(|_, status| text_input::Style {
            background: Color::TRANSPARENT.into(),
            border: Border::default().width(1).rounded(3).color(
                if matches!(status, text_input::Status::Focused { .. }) {
                    color!(0x4b798f)
                } else {
                    Color::TRANSPARENT
                },
            ),
            icon: DIM,
            placeholder: color!(0x84a7bc),
            value: WHITE,
            selection: BLUE,
        });
        if s.phase == Phase::Ready {
            input = input.on_input(Msg::Line).on_submit(Msg::Execute);
        }
        let target: El<'_> = if let Some([left, _]) = self.split {
            let side = if self.active == left {
                tr("左侧", "Left")
            } else {
                tr("右侧", "Right")
            };
            text(side).size(13).color(color!(0x71e3ff)).into()
        } else {
            icon("Terminal", 17, color!(0x6bd5ff))
        };
        let controls = row![
            target,
            mouse_area(input).on_press(Msg::FocusLine),
            terminal_tool(
                "CornerDownLeft",
                tr("执行命令", "Run command"),
                Msg::Execute
            ),
            container(divider(16., color!(0x3d5468))).padding([0, 5]),
            button(
                row![
                    icon("History", 16, color!(0xd9eafa)),
                    text(tr("历史", "History")).size(13)
                ]
                .spacing(5)
                .align_y(Alignment::Center)
            )
            .padding([5, 6])
            .on_press(Msg::Panel(Panel::History))
            .style(|_, s| button::Style {
                text_color: color!(0xe1edfa),
                border: Border::default().rounded(4),
                ..button::Style::default().with_background(
                    if matches!(s, button::Status::Hovered | button::Status::Pressed) {
                        color!(0x294d6b)
                    } else {
                        Color::TRANSPARENT
                    }
                )
            }),
            terminal_tool("Copy", tr("复制选中内容", "Copy selection"), Msg::Copy),
            terminal_tool("ClipboardPaste", tr("粘贴", "Paste"), Msg::Paste),
            terminal_tool("Search", tr("查找", "Find"), Msg::Panel(Panel::Search)),
            terminal_tool(
                "ArrowDownToLine",
                tr("滚动到底部", "Scroll to bottom"),
                Msg::Bottom
            ),
            terminal_tool(
                if self.full { "Minimize" } else { "Maximize" },
                tr("专注模式  F11", "Focus mode  F11"),
                Msg::Switch(Toggle::Full, !self.full)
            )
        ]
        .align_y(Alignment::Center)
        .spacing(2);
        let w = self.size.width
            - if self.left_visible() {
                self.side_width() + 4.
            } else {
                0.
            };
        container(
            container(controls)
                .padding(Padding::new(4.).left(12.).right(7.))
                .width(Fill)
                .max_width((w * 0.84).clamp(560., 1130.))
                .style(|_| container::Style {
                    border: edge(color!(0x36526b), 7.),
                    shadow: lift(3., 9., 0.26),
                    ..container::Style::default()
                        .background(wash(color!(0x0e2539), color!(0x0a1d2e)))
                }),
        )
        .center_x(Fill)
        .into()
    }

    fn desk<'a>(&'a self, s: &'a Session) -> El<'a> {
        let id = self.active;
        let mut tabs = row![];
        let base = [
            ("files", tr("文件", "Files")),
            ("commands", tr("命令", "Commands")),
            ("processes", tr("进程", "Processes")),
            ("network", tr("网络", "Network")),
        ];
        for (key, name) in base
            .into_iter()
            .map(|(k, n)| (k.to_owned(), n.to_owned()))
            .chain(self.plugins.tabs())
        {
            let active = key == s.pane;
            let glyph = match key.as_str() {
                "files" => "Folder",
                "commands" => "SquareTerminal",
                "processes" => "Activity",
                "network" => "Network",
                _ => "LayoutGrid",
            };
            let tone = if active { BLUE } else { color!(0x516985) };
            let label = row![
                icon(glyph, 16, tone),
                text(name)
                    .size(13)
                    .font(if active { bold() } else { ui_font() })
                    .wrapping(text::Wrapping::None)
            ]
            .align_y(Alignment::Center)
            .spacing(7);
            let cap = container(space())
                .width(Fill)
                .height(2)
                .style(move |_| bg(if active { BLUE } else { Color::TRANSPARENT }));
            let body =
                column![cap, container(label).center_y(33).padding([0, 17])].width(Length::Shrink);
            tabs =
                tabs.push(button(body).padding(0).on_press(Msg::Pane(key)).style(
                    move |_, state| button::Style {
                        text_color: tone,
                        ..button::Style::default().with_background(match state {
                            _ if active => WHITE,
                            button::Status::Hovered => color!(0xe2efff),
                            button::Status::Pressed => color!(0xd1e5ff),
                            _ => Color::TRANSPARENT,
                        })
                    },
                ))
                .push(divider(35., LINE));
        }
        let top = row![
            scrollable(tabs)
                .height(35)
                .width(Fill)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(2).scroller_width(2)
                )),
            tool(
                "ArrowRightLeft",
                16,
                DIM,
                Msg::Panel(Panel::Transfers),
                tr("传输", "Transfers"),
                true
            ),
            tool(
                "Plus",
                17,
                BLUE,
                Msg::Panel(Panel::Plugins),
                tr("添加组件", "Add component"),
                true
            ),
            tool(
                "ChevronsUpDown",
                15,
                DIM,
                Msg::Switch(Toggle::Expand, !self.expanded),
                if self.expanded {
                    tr("还原", "Restore")
                } else {
                    tr("展开", "Expand")
                },
                true
            ),
            tool(
                "ChevronDown",
                15,
                DIM,
                Msg::Switch(Toggle::Bottom, false),
                tr("收起底栏", "Collapse panel"),
                true
            ),
            space().width(4)
        ]
        .align_y(Alignment::Center)
        .spacing(1);

        let content = match s.pane.as_str() {
            frp::TAB if self.plugins.frp_enabled() => s
                .frp
                .view(&self.init["frpTools"], &s.peer)
                .map(move |m| Msg::Frp(id, m)),
            "commands" => s.commands.view().map(move |m| Msg::Commands(id, m)),
            "processes" | "network" => s
                .monitor
                .view(s.pane == "network")
                .map(move |m| Msg::Monitor(id, m)),
            p if p.starts_with("extra-") => {
                self.plugins.view(id, p).map(move |m| Msg::Plugin(id, m))
            }
            _ => s.files.view().map(move |m| Msg::Files(id, m)),
        };
        column![
            container(top)
                .width(Fill)
                .height(35)
                .style(|_| container::Style::default()
                    .background(wash(color!(0xf6f9fc), color!(0xeef3f9)))),
            rule(LINE),
            container(content).width(Fill).height(Fill).clip(true)
        ]
        .width(Fill)
        .height(self.bottom_height())
        .into()
    }
    fn status_bar<'a>(&'a self, s: &'a Session) -> El<'a> {
        let (cols, rows) = s.term.size();
        let connected = s.phase == Phase::Ready;
        let tone = if connected { BLUE } else { DIM };
        let mut status = row![
            icon(if connected { "LockKeyhole" } else { "Unplug" }, 13, tone),
            container(
                text(format!("{}@{}", s.profile.user, s.profile.host))
                    .wrapping(text::Wrapping::None)
                    .size(12)
                    .color(tone)
            )
            .max_width((self.size.width * 0.235).clamp(120., 380.))
            .clip(true),
            divider(12., color!(0xc8d6e6)),
            text(if connected && s.pane == "files" && self.bottom_visible() {
                let n = s.files.item_count();
                if english() && n == 1 {
                    "1 item".into()
                } else {
                    crate::trf!("{n} 个项目", "{n} items")
                }
            } else {
                s.phase.label().to_string()
            })
            .size(12)
            .color(DIM),
            space::horizontal()
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        if self.low() && !s.light.is_empty() {
            status = status.push(text(format!("{} {}", tr("负载", "Load"), s.light)).size(12));
        }
        let progress = s.transfers.status();
        if !progress.is_empty() {
            status = status.push(flat(progress, Msg::Panel(Panel::Transfers)).padding(1))
        }
        status = status
            .push(text(format!("{cols} × {rows}")).size(12).color(DIM))
            .push(divider(12., LINE))
            .push(text("UTF-8").size(12).color(DIM))
            .push(divider(12., LINE))
            .push(text("SSH 2").size(12).color(DIM));
        column![
            rule(color!(0xcbd9e9)),
            container(status)
                .padding([0, 12])
                .center_y(23)
                .width(Fill)
                .style(|_| container::Style::default()
                    .background(wash(color!(0xf8fbfe), color!(0xf1f6fb))))
        ]
        .height(24)
        .into()
    }

    fn tab_menu(&self, id: u64) -> El<'_> {
        const ROW: f32 = 28.;
        const PAD: f32 = 5.;
        const GAP: f32 = 4.;
        let item = |action, glyph, title: &'static str| {
            let enabled = self.tab_action_enabled(id, action);
            let muted = color!(0x9aacbf);
            let line = row![
                icon(glyph, 15, if enabled { DIM } else { muted }),
                text(title).size(13).wrapping(text::Wrapping::None)
            ]
            .align_y(Alignment::Center)
            .spacing(9);
            button(container(line).center_y(ROW))
                .width(Fill)
                .padding([0, 9])
                .style(move |_, s| panel_style(s, WHITE, if enabled { INK } else { muted }))
                .on_press_maybe(enabled.then_some(Msg::TabAction(id, action)))
        };
        let separator = || container(rule(LINE)).padding([GAP, 8.]);
        let mut entries = column![];
        let mut height = 3. * ROW + 2. * PAD;
        if self.sessions.contains_key(&id) {
            entries = entries
                .push(item(
                    TabAction::Duplicate,
                    "Copy",
                    tr("复制标签", "Duplicate tab"),
                ))
                .push(separator())
                .push(item(
                    TabAction::Disconnect,
                    "Unplug",
                    tr("断开", "Disconnect"),
                ))
                .push(item(TabAction::Connect, "PlugZap", tr("连接", "Connect")))
                .push(if self.in_split(id) {
                    item(
                        TabAction::Unsplit,
                        "PanelLeft",
                        tr("退出分屏", "Exit split"),
                    )
                } else {
                    item(
                        TabAction::Split,
                        "PanelLeft",
                        tr("终端分屏", "Split terminal"),
                    )
                })
                .push(separator());
            height += 4. * ROW + 2. * (1. + 2. * GAP);
        }
        entries = entries
            .push(item(TabAction::Close, "X", tr("关闭", "Close")))
            .push(item(
                TabAction::CloseOthers,
                "PanelLeft",
                tr("关闭其他", "Close other tabs"),
            ))
            .push(item(
                TabAction::CloseAll,
                "Layers",
                tr("关闭全部", "Close all tabs"),
            ));
        let width = if english() { 176. } else { 144. };
        let menu = container(entries).width(width).padding(PAD).style(card);
        let x = self
            .cursor
            .x
            .clamp(4., (self.size.width - width - 4.).max(4.));
        let y = self
            .cursor
            .y
            .clamp(4., (self.size.height - height - 4.).max(4.));
        pin(opaque(menu)).x(x).y(y).into()
    }

    fn panel_view(&self, panel: Panel) -> Option<El<'_>> {
        if let Panel::Tab(id) = panel {
            return Some(self.tab_menu(id));
        }
        let id = self.active;
        let left = if self.left_visible() {
            self.side_width() + 12.
        } else {
            8.
        };
        let pos = Padding::new(0.).top(49).left(left);
        if panel == Panel::Servers {
            let mut hosts = column![].spacing(2);
            for (i, p, header) in self.server_rows(&self.filter) {
                if let Some(group) = header {
                    hosts = hosts.push(group_title(group, 9.));
                }
                let line = row![
                    icon("Server", 16, p.marker.map_or(BLUE, marker_color)),
                    column![
                        text(label_text(label(p), 22)).font(bold()),
                        text(label_text(&p.host, 31)).size(12).color(DIM)
                    ],
                    space::horizontal(),
                    text(label_text(&p.user, 10)).size(12).color(DIM)
                ]
                .align_y(Alignment::Center)
                .spacing(9);
                hosts = hosts.push(
                    mouse_area(
                        button(line)
                            .width(Fill)
                            .padding([6, 9])
                            .style(|_, s| panel_style(s, WHITE, INK))
                            .on_press(Msg::Quick(i)),
                    )
                    .on_right_press(Msg::Panel(Panel::Profile(i))),
                );
            }
            let content = column![
                row![
                    text(tr("服务器列表", "Server list")).font(bold()).size(16),
                    space::horizontal(),
                    tool(
                        "Plus",
                        17,
                        BLUE,
                        Msg::New,
                        tr("新建连接", "New connection"),
                        false
                    )
                ]
                .align_y(Alignment::Center),
                text_input(
                    tr(
                        "搜索分组、名称、地址或账号",
                        "Search groups, names, hosts or users"
                    ),
                    &self.filter
                )
                .style(input_style)
                .id("filter")
                .on_input(Msg::Filter)
                .padding(7),
                scrollable(hosts).height(Length::Shrink).style(rails)
            ]
            .spacing(7);
            return Some(
                container(opaque(
                    container(content)
                        .width(358)
                        .max_height(445)
                        .padding(12)
                        .style(card),
                ))
                .padding(pos)
                .into(),
            );
        }
        if let Panel::Profile(i) = panel {
            let profile = self.profiles.get(i)?;
            let mut buttons = column![
                text(label_text(label(profile), 16)).font(bold()),
                flat(tr("连接", "Connect"), Msg::Quick(i)).width(Fill),
                flat(tr("编辑连接", "Edit connection"), Msg::Edit(i)).width(Fill)
            ]
            .spacing(4);
            if self.init["savedPasswords"]
                .as_array()
                .is_some_and(|a| a.iter().any(|k| k == &profile.id()))
            {
                buttons = buttons
                    .push(flat(tr("忘记密码", "Forget password"), Msg::Forget(i)).width(Fill));
            }
            buttons = buttons.push(
                flat(tr("删除连接", "Delete connection"), Msg::Remove(i))
                    .style(|_, s| panel_style(s, WHITE, ERROR))
                    .width(Fill),
            );
            return Some(
                container(opaque(
                    container(buttons).width(216).padding(12).style(card),
                ))
                .padding(pos)
                .into(),
            );
        }
        let s = self.current()?;
        let y = if self.bottom_visible() {
            self.bottom_height() + 39.
        } else {
            36.
        };
        let y = if self.size.height - y >= 305. {
            y + 48.
        } else {
            y
        };
        let y = if matches!(panel, Panel::Plugins) {
            y.min((self.size.height - 56. - 170.).max(36.))
        } else {
            y
        };
        let free = (self.size.height - y - 56.).max(114.);
        let (inner, width) = match panel {
            Panel::Transfers => (
                s.transfers
                    .view(label(&s.profile))
                    .map(move |m| Msg::Transfers(id, m)),
                410.,
            ),
            Panel::Plugins => (
                container(self.plugins.picker().map(move |m| Msg::Plugin(id, m)))
                    .style(card)
                    .into(),
                346.,
            ),
            Panel::History => (
                s.commands.history().map(move |m| Msg::Commands(id, m)),
                470.,
            ),
            Panel::Search => (
                container(
                    row![
                        text_input(tr("查找终端内容", "Find in terminal"), &s.search)
                            .style(input_style)
                            .id("find")
                            .on_input(Msg::Search)
                            .on_submit(Msg::Find(false)),
                        flat(tr("上一个", "Previous"), Msg::Find(true)),
                        flat(tr("下一个", "Next"), Msg::Find(false)),
                        tool("X", 15, DIM, Msg::HidePanel, tr("关闭", "Close"), true)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(3),
                )
                .padding(8)
                .style(card)
                .into(),
                413.,
            ),
            _ => return None,
        };
        let pop = opaque(
            container(inner)
                .width(width)
                .max_height(free)
                .clip(true)
                .style(card),
        );
        Some(
            container(pop)
                .align_right(Fill)
                .align_bottom(Fill)
                .padding(Padding::new(10.).bottom(y))
                .into(),
        )
    }
    fn software_update(&self) -> El<'_> {
        use updates::{Msg as Update, Package, Stage, Updates};
        let probing = matches!(self.checking, Some((Close::Install, ..)));
        let checking = matches!(self.updates, Updates::Checking);
        let check = button(
            text(if checking {
                tr("正在检查…", "Checking…")
            } else {
                tr("检查更新", "Check for updates")
            })
            .size(13),
        )
        .on_press_maybe((!self.updates.busy() && !probing).then_some(Msg::Update(Update::Check)))
        .padding([6, 9])
        .style(secondary_style);
        let mut heading = row![
            text(concat!("ReefSSH v", env!("CARGO_PKG_VERSION")))
                .font(bold())
                .color(INK)
                .size(13),
        ]
        .spacing(9)
        .align_y(Alignment::Center);
        if matches!(self.updates, Updates::Current) {
            heading = heading.push(text(tr("已是最新版本", "Up to date")).size(13).color(DIM));
        }
        let mut body = column![heading.push(space::horizontal()).push(check)].spacing(8);
        match &self.updates {
            Updates::CheckFailed(reason) => {
                body = body.push(text(reason).size(13).color(ERROR));
            }
            Updates::Offer(release, stage) => {
                let mut line = row![
                    text(format!("v{}", release.version))
                        .font(bold())
                        .color(BLUE)
                        .size(14)
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                let mut warning = None;
                if let Some(package) = self.updates.package() {
                    let size = updates::package_size(release, package);
                    let kind = if package == Package::Delta {
                        tr("增量包", "Delta")
                    } else {
                        tr("完整包", "Full installer")
                    };
                    let action = match stage {
                        Stage::Failed(Package::Delta, _) => {
                            tr("下载完整包", "Download full installer")
                        }
                        Stage::Failed(Package::Full, _) => tr("重新下载", "Retry download"),
                        _ => tr("下载更新", "Download update"),
                    };
                    line = line
                        .push(text(format!("{kind} · {size}")).size(13).color(DIM))
                        .push(space::horizontal())
                        .push(
                            flat(action, Msg::Update(Update::Download(package)))
                                .style(primary_style),
                        );
                    if let Stage::Failed(package, reason) = stage {
                        warning = Some(if *package == Package::Delta {
                            crate::trf!("增量更新失败。{reason}", "Delta update failed. {reason}")
                        } else {
                            reason.clone()
                        });
                    }
                } else {
                    let status = match stage {
                        Stage::Preparing(_) => tr("正在下载并校验…", "Downloading and verifying…"),
                        Stage::Ready {
                            request: Some(_), ..
                        } => tr("正在保存…", "Saving…"),
                        Stage::Ready { .. } if probing => tr("正在检查会话…", "Checking sessions…"),
                        Stage::Ready { error, .. } => {
                            warning = error.clone();
                            tr("已校验", "Verified")
                        }
                        Stage::Launched if cfg!(target_os = "macos") => {
                            tr("正在打开安装映像…", "Opening disk image…")
                        }
                        Stage::Launched => tr("安装器已启动", "Installer started"),
                        _ => "",
                    };
                    line = line.push(text(status).size(13).color(DIM));
                    if matches!(stage, Stage::Ready { request: None, .. }) && !probing {
                        line = line.push(space::horizontal()).push(
                            flat(updates::install_label(), Msg::Update(Update::Install))
                                .style(primary_style),
                        );
                    }
                }
                body = body.push(line);
                if self.portable {
                    body = body.push(
                        text(tr(
                            "安装器会安装到独立目录，便携版不变。",
                            "Setup installs to a separate folder and leaves this portable copy unchanged.",
                        ))
                        .size(12)
                        .color(DIM),
                    );
                }
                if let Some(reason) = warning {
                    body = body.push(text(reason).size(13).color(ERROR));
                }
                if !release.notes.trim().is_empty() {
                    body = body.push(
                        container(
                            scrollable(
                                column![
                                    text(tr("更新日志", "Release notes"))
                                        .font(bold())
                                        .size(12)
                                        .color(INK),
                                    text(release.notes.trim()).size(12).color(DIM),
                                ]
                                .spacing(4)
                                .padding(Padding::new(0.).right(14)),
                            )
                            .height(Length::Shrink)
                            .style(rails),
                        )
                        .max_height(108)
                        .width(Fill)
                        .padding(8)
                        .style(|_| bg(BAR).border(edge(LINE, 4.))),
                    );
                }
            }
            _ => {}
        }
        body.into()
    }

    fn dialog<'a>(&'a self, p: &'a Prompt) -> El<'a> {
        let l = &self.login;
        let secret = |label: &'static str| {
            column![
                text(label).size(13).color(DIM),
                text_input("", &l.secret)
                    .style(input_style)
                    .id("secret")
                    .secure(true)
                    .on_input(|s| Msg::Field(Field::Secret, s))
                    .on_submit(Msg::Submit)
                    .padding(8)
            ]
            .spacing(5)
        };
        let (title, action, content): (&str, &str, El<'a>) = match p {
            Prompt::Login => {
                let edit = l.previous.is_some();
                let choice = |method, label: &'static str| {
                    let selected = l.auth_method == method;
                    button(container(text(label).size(13)).center_x(Fill))
                        .width(Fill)
                        .padding([7, 0])
                        .on_press(Msg::Auth(method))
                        .style(move |theme, status| {
                            if selected {
                                primary_style(theme, status)
                            } else {
                                panel_style(status, Color::TRANSPARENT, INK)
                            }
                        })
                };
                let mut fields = column![
                    row![
                        field(tr("连接名称", "Connection name"), &l.name, Field::Name),
                        field(tr("用户名", "Username"), &l.user, Field::User)
                    ]
                    .spacing(12),
                    profile_tags(l, &self.profiles),
                    row![
                        column![
                            text(tr("主机地址", "Host")).size(13).color(DIM),
                            text_input(tr("IP 地址或域名", "IP address or hostname"), &l.host)
                                .style(input_style)
                                .id("host")
                                .padding(8)
                                .on_input(|s| Msg::Field(Field::Host, s))
                                .on_submit(Msg::Submit)
                        ]
                        .width(Fill)
                        .spacing(5),
                        container(field(tr("端口", "Port"), &l.port, Field::Port)).width(100)
                    ]
                    .spacing(12),
                    column![
                        text(tr("认证方式", "Authentication")).size(13).color(DIM),
                        container(
                            row![
                                choice(AuthMethod::Password, tr("密码", "Password")),
                                choice(AuthMethod::PrivateKey, tr("私钥", "Private key")),
                                choice(AuthMethod::Agent, "SSH Agent"),
                                choice(AuthMethod::Interactive, tr("交互式", "Interactive")),
                            ]
                            .spacing(2)
                        )
                        .width(Fill)
                        .padding(3)
                        .style(|_| bg(BAR).border(edge(LINE, 6.)))
                    ]
                    .spacing(5)
                ]
                .spacing(13);
                if l.auth_method == AuthMethod::PrivateKey {
                    fields = fields.push(
                        row![
                            field(
                                tr("私钥路径", "Private key path"),
                                &l.key_path,
                                Field::KeyPath
                            ),
                            flat(tr("选择文件", "Browse"), Msg::Browse("selectKey"))
                        ]
                        .align_y(Alignment::End)
                        .spacing(8),
                    );
                }
                match l.auth_method {
                    AuthMethod::Agent => {
                        fields = fields.push(
                            text(tr(
                                "使用本机 SSH Agent 已加载的密钥",
                                "Use a key loaded in the local SSH agent.",
                            ))
                            .size(13)
                            .color(DIM),
                        )
                    }
                    AuthMethod::Interactive => {
                        fields = fields.push(
                            text(tr(
                                "按服务器提示输入密码或验证码",
                                "Enter your password or code when prompted by the server.",
                            ))
                            .size(13)
                            .color(DIM),
                        )
                    }
                    AuthMethod::PrivateKey if !edit => {
                        fields =
                            fields.push(secret(tr("私钥口令（可选）", "Passphrase (optional)")))
                    }
                    AuthMethod::Password if !edit => {
                        fields = fields.push(secret(tr("密码", "Password")))
                    }
                    _ => {}
                }
                if !edit {
                    let mut checks = row![check(
                        tr("保存连接", "Save connection"),
                        l.save,
                        Toggle::Save
                    )]
                    .spacing(22);
                    if l.auth_method == AuthMethod::Password {
                        checks = checks.push(check(
                            tr("加密保存密码", "Save encrypted password"),
                            l.remember,
                            Toggle::Remember,
                        ));
                    }
                    fields = fields.push(checks);
                }
                (
                    if edit {
                        tr("编辑连接", "Edit connection")
                    } else {
                        tr("新建 SSH 连接", "New SSH connection")
                    },
                    if edit {
                        tr("保存", "Save")
                    } else {
                        tr("连接", "Connect")
                    },
                    fields.into(),
                )
            }
            Prompt::Prefs => {
                let f = &self.settings;
                let language_choice = |value: Language, label: &'static str| {
                    let active = value == f.language;
                    button(container(text(label).size(13)).center_x(86))
                        .on_press(Msg::SetLanguage(value))
                        .padding([6, 0])
                        .style(move |theme, status| {
                            if active {
                                primary_style(theme, status)
                            } else {
                                panel_style(status, Color::TRANSPARENT, DIM)
                            }
                        })
                };
                (
                    tr("设置", "Settings"),
                    tr("保存", "Save"),
                    column![
                        row![
                            text(tr("语言", "Language"))
                                .size(13)
                                .color(INK)
                                .font(bold()),
                            space::horizontal(),
                            container(
                                row![
                                    language_choice(Language::Chinese, "简体中文"),
                                    language_choice(Language::English, "English")
                                ]
                                .spacing(2)
                            )
                            .padding(2)
                            .style(|_| bg(BAR).border(edge(LINE, 6.)))
                        ]
                        .align_y(Alignment::Center),
                        rule(LINE),
                        row![
                            field(tr("终端字号", "Font size"), &f.font, Field::Font),
                            field(
                                tr("终端回滚（行）", "Scrollback (lines)"),
                                &f.scrollback,
                                Field::Scrollback
                            ),
                            field(
                                tr("监控间隔（秒）", "Refresh interval (s)"),
                                &f.interval,
                                Field::Interval
                            )
                        ]
                        .spacing(11),
                        text(tr("下载目录", "Download folder")).size(13).color(DIM),
                        row![
                            container(
                                row![
                                    icon("Folder", 15, DIM),
                                    text(
                                        self.init["downloadPath"]
                                            .as_str()
                                            .unwrap_or(tr("默认目录", "Default folder"))
                                    )
                                    .size(13)
                                    .color(INK)
                                ]
                                .align_y(Alignment::Center)
                                .spacing(6)
                            )
                            .width(Fill)
                            .padding(7)
                            .style(|_| bg(BAR).border(edge(LINE, 4.))),
                            flat(
                                tr("选择目录", "Choose folder"),
                                Msg::Browse("chooseDownloads")
                            )
                            .style(secondary_style),
                            flat(tr("恢复默认", "Reset"), Msg::Browse("resetDownloads"))
                                .style(secondary_style)
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        row![
                            field(
                                tr("下载上限（KiB/s）", "Limit (KiB/s)"),
                                &f.limit,
                                Field::Limit
                            ),
                            field(
                                tr("同时下载数（1–16）", "Parallel files (1–16)"),
                                &f.downloads,
                                Field::Downloads
                            ),
                            field(
                                tr("传输重试（次）", "Transfer retries"),
                                &f.retries,
                                Field::Retries
                            )
                        ]
                        .spacing(12),
                        row![
                            check(
                                tr("本地历史（明文）", "Local history (plain text)"),
                                f.keep,
                                Toggle::Keep
                            ),
                            check(tr("光标闪烁", "Blink cursor"), f.blink, Toggle::Blink),
                            check(
                                tr("断线重连", "Auto-reconnect"),
                                f.reconnect,
                                Toggle::AutoReconnect
                            )
                        ]
                        .spacing(15),
                        rule(LINE),
                        self.software_update(),
                        text(if cfg!(target_os = "macos") {
                            tr(
                                "⌘ C / V 复制粘贴     ⌘ F 查找     F11 专注",
                                "⌘ C / V Copy / Paste     ⌘ F Find     F11 Focus",
                            )
                        } else {
                            tr(
                                "Ctrl+Shift+C / V 复制粘贴     Ctrl+Shift+F 查找     F11 专注",
                                "Ctrl+Shift+C / V Copy / Paste     Ctrl+Shift+F Find     F11 Focus",
                            )
                        })
                        .color(DIM)
                        .size(12)
                    ]
                    .spacing(14)
                    .into(),
                )
            }
            Prompt::Remove(p) => (
                tr("删除连接", "Delete connection"),
                tr("删除", "Delete"),
                text(crate::trf!(
                    "删除「{}」及其保存的密码和历史？",
                    "Delete “{}” and its saved password and history?",
                    label(p)
                ))
                .into(),
            ),
            Prompt::Trust(_, key) => {
                let changed = key["previous"].is_string();
                let mut content = column![
                    text(format!("{}   {}", val(key, "host"), val(key, "algorithm"))).font(bold()),
                    text(tr(
                        "核对服务器指纹后再信任。",
                        "Verify the server fingerprint before trusting this key."
                    ))
                    .color(if changed { ERROR } else { DIM }),
                    text(val(key, "fingerprint")).font(mono_font())
                ]
                .spacing(11);
                if changed {
                    content = content.push(
                        text(crate::trf!(
                            "原指纹   {}",
                            "Previous fingerprint   {}",
                            val(key, "previous")
                        ))
                        .color(ERROR),
                    );
                }
                (
                    if changed {
                        tr("主机密钥已变化", "Host key changed")
                    } else {
                        tr(
                            "首次连接 · 确认指纹",
                            "First connection · Verify fingerprint",
                        )
                    },
                    tr("信任并继续", "Trust and continue"),
                    content.into(),
                )
            }
            Prompt::Password(id, reason) => {
                let profile = &self.sessions[id].profile;
                let challenge = profile.auth_method == AuthMethod::Interactive;
                let mut content = column![
                    text(format!(
                        "{}@{}:{}",
                        profile.user, profile.host, profile.port
                    ))
                    .font(bold())
                ]
                .spacing(13);
                if !reason.is_empty() {
                    content = content.push(text(reason).color(if challenge { INK } else { ERROR }));
                }
                content = content.push(secret(if challenge {
                    tr("应答", "Response")
                } else if profile.uses_password() {
                    tr("密码", "Password")
                } else {
                    tr("私钥口令", "Key passphrase")
                }));
                if self.can_remember_password(&self.sessions[id]) {
                    content = content.push(check(
                        tr("加密保存密码", "Save encrypted password"),
                        l.remember,
                        Toggle::Remember,
                    ));
                }
                (
                    if challenge {
                        tr("交互式认证", "Keyboard-interactive authentication")
                    } else {
                        tr("登录服务器", "Sign in to server")
                    },
                    if challenge {
                        tr("继续", "Continue")
                    } else {
                        tr("连接", "Connect")
                    },
                    content.into(),
                )
            }
            Prompt::Paste(_, value) => (
                tr(
                    "粘贴包含换行或控制字符",
                    "Paste contains line breaks or control characters",
                ),
                tr("确认粘贴", "Paste anyway"),
                column![
                    text(tr(
                        "内容可能直接执行，请先核对。",
                        "Pasting may run commands immediately. Review the text first."
                    ))
                    .color(ERROR),
                    scrollable(
                        text(
                            value
                                .chars()
                                .take(4096)
                                .flat_map(|c| if c.is_control() && c != '\n' {
                                    c.escape_debug().to_string().chars().collect::<Vec<_>>()
                                } else {
                                    vec![c]
                                })
                                .collect::<String>()
                        )
                        .font(mono_font())
                    )
                    .height(160),
                    text(crate::trf!(
                        "共 {} 个字符，最多预览 4096 个",
                        "{} characters, showing up to 4,096",
                        value.chars().count()
                    ))
                    .size(12)
                    .color(DIM)
                ]
                .spacing(8)
                .into(),
            ),
            Prompt::Disconnect(target, reason) => {
                let action = match target {
                    Close::Tab(_) => tr("关闭标签", "Close tab"),
                    Close::Disconnect(_) => tr("断开", "Disconnect"),
                    Close::Others(_) => tr("关闭其他标签", "Close other tabs"),
                    Close::All => tr("关闭全部标签", "Close all tabs"),
                    Close::Quit => tr("退出", "Quit"),
                    Close::Install => updates::install_label(),
                };
                let question = if matches!(target, Close::Install) {
                    let mut notice = updates::install_notice(!self.sessions.is_empty());
                    if !reason.is_empty() {
                        notice.push_str("\n\n");
                        notice.push_str(reason);
                    }
                    notice
                } else {
                    crate::trf!("{reason}，是否{action}？", "{reason}. {action} anyway?")
                };
                (tr("确认操作", "Confirm"), action, text(question).into())
            }
            Prompt::Flush(e) => (
                tr("无法确认保存结果", "Save status unknown"),
                tr("仍然退出", "Quit anyway"),
                text(e).into(),
            ),
        };
        let glyph = match p {
            Prompt::Prefs => "Settings",
            Prompt::Login => {
                if l.previous.is_some() {
                    "SquarePen"
                } else {
                    "PlugZap"
                }
            }
            Prompt::Trust(..) => "ShieldCheck",
            Prompt::Password(..) => "KeyRound",
            Prompt::Paste(..) => "ClipboardPaste",
            _ => "CircleAlert",
        };
        let heading = row![
            icon(glyph, 18, BLUE),
            text(title.to_owned()).font(bold()).size(16).color(INK),
            space::horizontal(),
            tool("X", 16, DIM, Msg::Cancel, tr("关闭", "Close"), false)
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let cancel = button(container(text(tr("取消", "Cancel")).size(13)).center_x(58))
            .padding([8, 11])
            .on_press(Msg::Cancel)
            .style(|_, s| button::Style {
                border: edge(color!(0xcad9eb), 5.),
                shadow: lift(1., 2., 0.055),
                ..panel_style(s, WHITE, DIM)
            });
        let footer = row![space::horizontal(), cancel, primary(action, Msg::Submit)]
            .spacing(10)
            .align_y(Alignment::Center);
        let mut main = column![content].spacing(12);
        if !self.error.is_empty() {
            main = main.push(
                row![
                    icon("CircleAlert", 15, ERROR),
                    text(&self.error).color(ERROR).size(13)
                ]
                .spacing(6),
            );
        }
        let form = column![
            container(heading)
                .padding(Padding::new(9.).left(20.).right(12.))
                .width(Fill)
                .style(|_| container::Style::default()
                    .background(wash(color!(0xf9fbff), color!(0xf2f7fc)))
                    .border(Border::default().rounded(iced::border::top(7)))),
            rule(LINE),
            container(main).padding([19, 21]).width(Fill),
            rule(color!(0xe0e9f3)),
            container(footer)
                .width(Fill)
                .padding([13, 21])
                .style(|_| bg(color!(0xfbfdff))
                    .border(Border::default().rounded(iced::border::bottom(7))))
        ];
        container(scrollable(form).height(Length::Shrink))
            .width(if english() { 562 } else { 496 })
            .max_height((self.size.height - 36.).max(180.))
            .padding(1)
            .style(card)
            .into()
    }
}

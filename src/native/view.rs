use super::*;
use iced::widget::{
    button, checkbox, column, container, mouse_area, opaque, row, scrollable, space, stack, text,
    text_input, tooltip,
};
use iced::{Alignment, Border, Color, Element, Fill, Length, Padding, Shadow, Vector, color, font};

const INK: Color = color!(0x173451);
const DIM: Color = color!(0x607997);
const LINE: Color = color!(0xd8e4f1);
const BLUE: Color = color!(0x106cde);
const PALE: Color = color!(0xe6f2ff);
const BAR: Color = color!(0xeff4fa);
const WHITE: Color = Color::WHITE;
const NAVY: Color = color!(0x102a40);
const GREEN: Color = color!(0x08a27c);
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
fn bold() -> Font {
    Font {
        weight: font::Weight::Semibold,
        ..ui_font()
    }
}
fn bg(c: Color) -> container::Style {
    container::Style::default().background(c)
}
fn card(_: &Theme) -> container::Style {
    container::Style {
        border: Border::default().rounded(8).width(1).color(LINE),
        shadow: Shadow {
            color: color!(0x183354).scale_alpha(0.14),
            offset: Vector::new(0., 6.),
            blur_radius: 22.,
        },
        ..bg(WHITE)
    }
}
fn label_text(name: &str, n: usize) -> String {
    if name.chars().count() > n {
        format!("{}…", name.chars().take(n).collect::<String>())
    } else {
        name.into()
    }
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
fn primary(title: &str, msg: Msg) -> button::Button<'static, Msg> {
    button(
        text(title.to_owned())
            .size(14)
            .wrapping(text::Wrapping::None),
    )
    .on_press(msg)
    .padding([7, 14])
    .style(|_, s| {
        let c = match s {
            button::Status::Hovered => color!(0x087bfc),
            button::Status::Pressed => color!(0x075abe),
            _ => BLUE,
        };
        button::Style {
            text_color: WHITE,
            border: Border::default().rounded(5),
            ..button::Style::default().with_background(c)
        }
    })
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

impl App {
    pub(super) fn view(&self) -> El<'_> {
        let id = self.active;
        let mut body = row![];
        let dimmed = self.prompt.is_some();
        if self.left_visible() {
            let sidebar = if let Some(s) = self.current() {
                s.monitor
                    .sidebar(&s.profile.host, s.status())
                    .map(move |m| Msg::Monitor(id, m))
            } else {
                self.empty.sidebar("", "未连接").map(|_| Msg::Noop)
            };
            body = body
                .push(
                    container(sidebar)
                        .width(self.side_width())
                        .height(Fill)
                        .clip(true),
                )
                .push(
                    mouse_area(container(space()).width(4).height(Fill).style(|_| bg(LINE)))
                        .interaction(mouse::Interaction::ResizingHorizontally)
                        .on_press(Msg::StartDrag(true)),
                );
        }
        let mut main = column![self.toolbar()];
        if let Some(s) = self.current() {
            let terminal = s
                .term
                .view_focused(
                    self.term_focus
                        && !dimmed
                        && self.panel.is_none()
                        && !s.files.overlay_open()
                        && !s.monitor.overlay_open(),
                )
                .map(move |m| Msg::Terminal(id, m));
            let mut term_body = column![container(terminal).width(Fill).height(Fill).clip(true)];
            if s.phase == Phase::Closed {
                term_body = term_body.push(
                    row![
                        text(label_text(&s.error, 80))
                            .size(13)
                            .color(color!(0xffc098)),
                        space::horizontal(),
                        terminal_button("重新连接", Msg::Reconnect)
                    ]
                    .align_y(Alignment::Center),
                );
            } else if s.phase == Phase::Connecting {
                term_body = term_body.push(
                    text(format!("正在连接 {}:{}", s.profile.host, s.profile.port))
                        .size(13)
                        .color(LINE),
                );
            }
            term_body = term_body.push(self.command_bar(s));
            main = main.push(
                container(term_body.spacing(7))
                    .padding([10, 14])
                    .width(Fill)
                    .height(Fill)
                    .style(|_| bg(NAVY)),
            );
            if self.bottom_visible() {
                main = main.push(
                    mouse_area(container(space()).width(Fill).height(5).style(|_| bg(LINE)))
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
            ui = ui.push(overlay(self.dialog(prompt)));
        } else if let Some(panel) = self.panel {
            ui = ui.push(dismiss_area());
            if let Some(layer) = self.panel_view(panel) {
                ui = ui.push(layer);
            }
        } else if let Some(s) = self.current() {
            if let Some(dialog) = s.files.overlay() {
                ui = ui.push(overlay(dialog.map(move |m| Msg::Files(id, m))));
            } else if let Some(dialog) = s.monitor.overlay() {
                ui = ui.push(overlay(dialog.map(move |m| Msg::Monitor(id, m))));
            }
        }
        if let Some((notice, _)) = &self.toast {
            let badge = container(text(label_text(notice, 190)).size(13).color(WHITE))
                .padding([9, 14])
                .max_width(490)
                .style(|_| bg(INK).border(Border::default().rounded(6)));
            ui = ui.push(
                container(badge)
                    .align_right(Fill)
                    .align_top(Fill)
                    .padding(Padding::new(16.).top(54)),
            );
        }
        ui.into()
    }

    fn toolbar(&self) -> El<'_> {
        let mut tabs = row![].spacing(2).align_y(Alignment::Center);
        for &id in &self.pages {
            let current = id == self.active;
            let mut name = row![].align_y(Alignment::Center).spacing(6);
            if let Some(s) = self.sessions.get(&id) {
                name = name
                    .push(text("●").size(11).color(match s.phase {
                        Phase::Ready => GREEN,
                        Phase::Connecting => color!(0xe68d19),
                        Phase::Closed => DIM,
                    }))
                    .push(
                        text(label_text(label(&s.profile), 18))
                            .font(if current { bold() } else { ui_font() })
                            .size(14),
                    );
            } else {
                name = name.push(text("快速连接").font(bold()).size(14));
            }
            let tab = button(name)
                .on_press(Msg::Tab(id))
                .padding([6, 10])
                .style(move |_, s| {
                    panel_style(s, Color::TRANSPARENT, if current { BLUE } else { DIM })
                });
            let mut wrap = row![tab].align_y(Alignment::Center);
            if self.pages.len() > 1 || self.sessions.contains_key(&id) {
                wrap = wrap.push(flat("×", Msg::Close(id)).padding([4, 7]));
            }
            tabs = tabs.push(container(wrap).style(move |_| {
                bg(if current { WHITE } else { Color::TRANSPARENT }).border(
                    Border::default().rounded(5).width(1).color(if current {
                        LINE
                    } else {
                        Color::TRANSPARENT
                    }),
                )
            }));
        }
        tabs = tabs.push(tooltip(
            flat("＋", Msg::Plus),
            text("新标签页"),
            tooltip::Position::Bottom,
        ));
        let mut bar = row![
            flat("服务器", Msg::Panel(Panel::Servers)).style(|_, s| panel_style(
                s,
                Color::TRANSPARENT,
                BLUE
            )),
            scrollable(tabs)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3)
                ))
                .width(Fill)
                .id("tabs"),
            primary("＋ 新建连接", Msg::New),
            check("低负载", self.low(), Toggle::Low)
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !self.low() && !self.full {
            bar = bar.push(tooltip(
                flat(
                    if self.left { "◧" } else { "◨" },
                    Msg::Switch(Toggle::Sidebar, !self.left),
                ),
                text("系统监控"),
                tooltip::Position::Bottom,
            ));
            if self.current().is_some() && !self.dock {
                bar = bar.push(flat("底栏", Msg::Switch(Toggle::Bottom, true)));
            }
        }
        if self.current().is_some() && !self.bottom_visible() {
            bar = bar.push(flat("传输", Msg::Panel(Panel::Transfers)));
        }
        bar = bar.push(flat("设置", Msg::Prefs));
        container(bar)
            .padding([5, 9])
            .height(47)
            .width(Fill)
            .center_y(47)
            .style(|_| bg(BAR))
            .into()
    }

    fn home(&self) -> El<'_> {
        if self.profiles.is_empty() {
            let mark = container(text(">_").font(Font::MONOSPACE).size(32).color(WHITE))
                .center(68)
                .style(|_| bg(BLUE).border(Border::default().rounded(15)));
            return container(
                column![
                    mark,
                    text("欢迎来到 ReefSSH").size(26).font(bold()).color(INK),
                    primary("＋ 新建连接", Msg::New)
                ]
                .spacing(22)
                .align_x(Alignment::Center),
            )
            .center(Fill)
            .into();
        }
        let heading = row![
            text("　服务器名称").width(Length::FillPortion(4)),
            text("IP 地址或域名").width(Length::FillPortion(4)),
            text("使用账号").width(Length::FillPortion(3)),
            space().width(22)
        ];
        let mut table = column![
            container(heading)
                .padding([11, 13])
                .width(Fill)
                .style(|_| bg(BAR).color(DIM))
        ];
        let mut list = column![];
        for (i, p) in self.profiles.iter().enumerate() {
            let ip = if p.port == 22 {
                p.host.clone()
            } else {
                format!("{}:{}", p.host, p.port)
            };
            let content = row![
                text(format!("▤   {}", label(p)))
                    .width(Length::FillPortion(4))
                    .wrapping(text::Wrapping::None),
                text(ip)
                    .font(Font::MONOSPACE)
                    .width(Length::FillPortion(4))
                    .wrapping(text::Wrapping::None),
                text(&p.user)
                    .width(Length::FillPortion(3))
                    .wrapping(text::Wrapping::None),
                text("›").width(22).color(BLUE).size(20)
            ]
            .align_y(Alignment::Center)
            .clip(true);
            list = list.push(
                mouse_area(
                    button(content)
                        .width(Fill)
                        .on_press(Msg::Quick(i))
                        .padding([11, 13])
                        .style(move |_, s| {
                            panel_style(s, if i % 2 == 0 { WHITE } else { color!(0xf9fbfe) }, INK)
                        }),
                )
                .on_right_press(Msg::Panel(Panel::Profile(i))),
            );
        }
        table = table.push(scrollable(list).height(Length::Shrink));
        let body = column![
            text("Linux 服务器").size(21).font(bold()),
            container(table)
                .width(Fill)
                .clip(true)
                .style(|_| bg(WHITE).border(Border::default().rounded(6).width(1).color(LINE)))
        ]
        .spacing(16);
        container(container(body).max_width(940).width(Fill))
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::Center)
            .padding(Padding::new(32.).top((self.size.height * 0.13).clamp(30., 165.)))
            .into()
    }
    fn command_bar<'a>(&'a self, s: &'a Session) -> El<'a> {
        let mut input = text_input("输入命令，回车执行", &s.line)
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
        let controls = row![
            text(">_").font(Font::MONOSPACE).color(color!(0x6ad7f3)),
            mouse_area(input).on_press(Msg::FocusLine),
            terminal_button("↵", Msg::Execute),
            terminal_button("历史", Msg::Panel(Panel::History)),
            terminal_button("复制", Msg::Copy),
            terminal_button("粘贴", Msg::Paste),
            terminal_button("查找", Msg::Panel(Panel::Search)),
            terminal_button("↓", Msg::Bottom),
            terminal_button(
                if self.full { "退出" } else { "专注" },
                Msg::Switch(Toggle::Full, !self.full)
            )
        ]
        .align_y(Alignment::Center)
        .spacing(2);
        container(
            container(controls)
                .padding([4, 10])
                .width(Fill)
                .max_width(1140)
                .style(|_| {
                    bg(color!(0x081c2d)).border(
                        Border::default()
                            .rounded(7)
                            .width(1)
                            .color(color!(0x304f64)),
                    )
                }),
        )
        .center_x(Fill)
        .into()
    }
    fn desk<'a>(&'a self, s: &'a Session) -> El<'a> {
        let id = self.active;
        let mut tabs = row![].spacing(2);
        let base = [
            ("files", "文件"),
            ("commands", "命令"),
            ("processes", "进程"),
            ("network", "网络"),
        ];
        for (key, name) in base
            .into_iter()
            .map(|(k, n)| (k.to_owned(), n.to_owned()))
            .chain(self.plugins.tabs())
        {
            let active = key == s.pane;
            tabs = tabs.push(
                flat(name, Msg::Pane(key))
                    .padding([7, 14])
                    .style(move |_, state| {
                        panel_style(
                            state,
                            if active { WHITE } else { Color::TRANSPARENT },
                            if active { BLUE } else { DIM },
                        )
                    }),
            );
        }
        let top = row![
            scrollable(tabs)
                .width(Fill)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3)
                )),
            flat("传输", Msg::Panel(Panel::Transfers)),
            tooltip(
                flat("＋", Msg::Panel(Panel::Plugins)),
                text("添加组件"),
                tooltip::Position::Top
            ),
            flat(
                if self.expanded { "还原" } else { "展开" },
                Msg::Switch(Toggle::Expand, !self.expanded)
            ),
            flat("收起", Msg::Switch(Toggle::Bottom, false))
        ]
        .align_y(Alignment::Center)
        .spacing(3);
        let content = match s.pane.as_str() {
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
                .padding([3, 7])
                .width(Fill)
                .style(|_| bg(BAR)),
            container(content).width(Fill).height(Fill).clip(true)
        ]
        .width(Fill)
        .height(self.bottom_height())
        .into()
    }
    fn status_bar<'a>(&'a self, s: &'a Session) -> El<'a> {
        let (cols, rows) = s.term.size();
        let mut status = row![
            text(format!(
                "{}@{}   ·   {}",
                s.profile.user,
                s.profile.host,
                s.status()
            ))
            .size(12)
            .color(BLUE),
            space::horizontal()
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if self.low() {
            status = status.push(text(&s.light).size(12));
        }
        let progress = s.transfers.status();
        if !progress.is_empty() {
            status = status.push(flat(progress, Msg::Panel(Panel::Transfers)).padding(1))
        }
        status = status.push(
            text(format!("{cols} × {rows}     UTF-8     SSH 2"))
                .size(12)
                .color(DIM),
        );
        container(status)
            .padding([1, 12])
            .center_y(24)
            .width(Fill)
            .style(|_| bg(BAR))
            .into()
    }

    fn panel_view(&self, panel: Panel) -> Option<El<'_>> {
        let id = self.active;
        let left = if self.left_visible() {
            self.side_width() + 12.
        } else {
            8.
        };
        let pos = Padding::new(0.).top(49).left(left);
        if panel == Panel::Servers {
            let q = self.filter.to_lowercase();
            let mut hosts = column![].spacing(2);
            for (i, p) in self.profiles.iter().enumerate().filter(|(_, p)| {
                q.is_empty()
                    || format!("{} {} {}", p.name, p.host, p.user)
                        .to_lowercase()
                        .contains(&q)
            }) {
                let line = row![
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
                    text("服务器列表").font(bold()).size(16),
                    space::horizontal(),
                    flat("＋", Msg::New)
                ]
                .align_y(Alignment::Center),
                text_input("搜索名称、地址或账号", &self.filter)
                    .id("filter")
                    .on_input(Msg::Filter)
                    .padding(7),
                scrollable(hosts).height(Length::Shrink)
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
                flat("连接", Msg::Quick(i)).width(Fill),
                flat("编辑连接", Msg::Edit(i)).width(Fill)
            ]
            .spacing(4);
            if self.init["savedPasswords"]
                .as_array()
                .is_some_and(|a| a.iter().any(|k| k == &profile.id()))
            {
                buttons = buttons.push(flat("忘记密码", Msg::Forget(i)).width(Fill));
            }
            buttons = buttons.push(
                flat("删除连接", Msg::Remove(i))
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
        let free = (self.size.height - y - 56.).max(114.);
        let (inner, width) = match panel {
            Panel::Transfers => (s.transfers.view().map(move |m| Msg::Transfers(id, m)), 410.),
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
                        text_input("查找终端内容", &s.search)
                            .id("find")
                            .on_input(Msg::Search)
                            .on_submit(Msg::Find(false)),
                        flat("上一个", Msg::Find(true)),
                        flat("下一个", Msg::Find(false)),
                        flat("×", Msg::HidePanel)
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
    fn dialog<'a>(&'a self, p: &'a Prompt) -> El<'a> {
        let l = &self.login;
        let secret = |label: &'static str| {
            column![
                text(label).size(13).color(DIM),
                text_input("", &l.secret)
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
                let mut fields = column![
                    field("连接名称", &l.name, Field::Name),
                    row![
                        column![
                            text("主机地址").size(13).color(DIM),
                            text_input("IP 地址或域名", &l.host)
                                .id("host")
                                .padding(8)
                                .on_input(|s| Msg::Field(Field::Host, s))
                                .on_submit(Msg::Submit)
                        ]
                        .width(Fill)
                        .spacing(5),
                        container(field("端口", &l.port, Field::Port)).width(100)
                    ]
                    .spacing(12),
                    row![
                        field("用户名", &l.user, Field::User),
                        check("使用私钥", l.use_key, Toggle::Key)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(18)
                ]
                .spacing(13);
                if l.use_key {
                    fields = fields.push(
                        row![
                            field("私钥路径", &l.key_path, Field::KeyPath),
                            flat("选择文件", Msg::Browse("selectKey"))
                        ]
                        .align_y(Alignment::End)
                        .spacing(8),
                    );
                }
                if !edit {
                    fields = fields.push(secret(if l.use_key {
                        "私钥口令（可选）"
                    } else {
                        "密码"
                    }));
                    let mut checks = row![check("保存连接", l.save, Toggle::Save)].spacing(22);
                    if !l.use_key {
                        checks = checks.push(check("加密保存密码", l.remember, Toggle::Remember));
                    }
                    fields = fields.push(checks);
                }
                (
                    if edit {
                        "编辑连接"
                    } else {
                        "新建 SSH 连接"
                    },
                    if edit { "保存" } else { "连接" },
                    fields.into(),
                )
            }
            Prompt::Prefs => {
                let f = &self.settings;
                (
                    "设置",
                    "保存",
                    column![
                        row![
                            field("终端字号", &f.font, Field::Font),
                            field("终端回滚（行）", &f.scrollback, Field::Scrollback),
                            field("监控间隔（秒）", &f.interval, Field::Interval)
                        ]
                        .spacing(11),
                        text("下载目录").size(13).color(DIM),
                        row![
                            text(self.init["downloadPath"].as_str().unwrap_or("默认目录"))
                                .size(13)
                                .width(Fill),
                            flat("选择目录", Msg::Browse("chooseDownloads")),
                            flat("恢复默认", Msg::Browse("resetDownloads"))
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        row![
                            field("下载上限（KiB/s，0 不限速）", &f.limit, Field::Limit),
                            field("自动重试（次）", &f.retries, Field::Retries)
                        ]
                        .spacing(12),
                        row![
                            check("本地历史（明文）", f.keep, Toggle::Keep),
                            check("光标闪烁", f.blink, Toggle::Blink)
                        ]
                        .spacing(24),
                        text(if cfg!(target_os = "macos") {
                            "⌘ C / V 复制粘贴     ⌘ F 查找     F11 专注"
                        } else {
                            "Ctrl+Shift+C / V 复制粘贴     Ctrl+Shift+F 查找     F11 专注"
                        })
                        .color(DIM)
                        .size(12)
                    ]
                    .spacing(14)
                    .into(),
                )
            }
            Prompt::Remove(p) => (
                "删除连接",
                "删除",
                text(format!("删除「{}」及其保存的密码和历史？", label(p))).into(),
            ),
            Prompt::Trust(_, key) => {
                let changed = key["previous"].is_string();
                let mut content = column![
                    text(format!("{}   {}", val(key, "host"), val(key, "algorithm"))).font(bold()),
                    text("核对服务器指纹后再信任。").color(if changed { ERROR } else { DIM }),
                    text(val(key, "fingerprint")).font(Font::MONOSPACE)
                ]
                .spacing(11);
                if changed {
                    content = content
                        .push(text(format!("原指纹   {}", val(key, "previous"))).color(ERROR));
                }
                (
                    if changed {
                        "主机密钥已变化"
                    } else {
                        "首次连接 · 确认指纹"
                    },
                    "信任并继续",
                    content.into(),
                )
            }
            Prompt::Password(id, reason) => {
                let profile = &self.sessions[id].profile;
                let mut content = column![
                    text(format!(
                        "{}@{}:{}",
                        profile.user, profile.host, profile.port
                    ))
                    .font(bold())
                ]
                .spacing(13);
                if !reason.is_empty() {
                    content = content.push(text(reason).color(ERROR));
                }
                content = content.push(secret(if profile.key_path.is_empty() {
                    "密码"
                } else {
                    "私钥口令"
                }));
                if profile.key_path.is_empty() {
                    content = content.push(check("加密保存密码", l.remember, Toggle::Remember));
                }
                ("登录服务器", "连接", content.into())
            }
            Prompt::Paste(_, value) => (
                "粘贴包含换行或控制字符",
                "确认粘贴",
                column![
                    text("内容可能直接执行，请先核对。").color(ERROR),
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
                        .font(Font::MONOSPACE)
                    )
                    .height(160),
                    text(format!(
                        "共 {} 个字符，最多预览 4096 个",
                        value.chars().count()
                    ))
                    .size(12)
                    .color(DIM)
                ]
                .spacing(8)
                .into(),
            ),
            Prompt::Disconnect(target, reason) => {
                let action = if matches!(target, Close::All) {
                    "退出"
                } else {
                    "断开"
                };
                (
                    "确认操作",
                    action,
                    text(format!("{reason}，是否{action}？")).into(),
                )
            }
            Prompt::Flush(e) => ("无法确认保存结果", "仍然退出", text(e).into()),
        };
        let mut form = column![
            row![
                text(title.to_owned()).font(bold()).size(19),
                space::horizontal(),
                flat("×", Msg::Cancel)
            ]
            .align_y(Alignment::Center),
            content
        ]
        .spacing(17);
        if !self.error.is_empty() {
            form = form.push(text(&self.error).color(ERROR).size(13));
        }
        form = form.push(
            row![
                space::horizontal(),
                flat("取消", Msg::Cancel),
                primary(action, Msg::Submit)
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        );
        container(scrollable(form).height(Length::Shrink))
            .width(504)
            .max_height((self.size.height - 36.).max(180.))
            .padding(22)
            .style(card)
            .into()
    }
}

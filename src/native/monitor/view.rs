use super::model::{FIELDS, Field, NETWORK, STATES, Sort, bytes};
use super::{Monitor, Msg, ProcessMenu};
use crate::i18n::{english, tr};
use crate::native::{Phase, icons::icon, view::input_style};
use crate::trf;
use iced::widget::{
    Column, Row, button, canvas, checkbox, column, container, mouse_area, opaque, pick_list, pin,
    progress_bar, responsive, row, scrollable, space, stack, text, text_input, tooltip,
};
use iced::{
    Alignment, Border, Color, Element, Fill, Font, Point, Rectangle, Renderer, Theme, color, font,
    mouse,
};

type View<'a> = Element<'a, Msg>;
const INK: Color = color!(0x20334a);
const DIM: Color = color!(0x677d99);
const LINE: Color = color!(0xd5e1ed);
const BLUE: Color = color!(0x126cda);
const PALE: Color = color!(0xeaf3ff);
const GREEN: Color = color!(0x07956d);
const AMBER: Color = color!(0xd66b15);
const FAINT: Color = color!(0xf8fafd);
const MUTED: Color = color!(0x50657d);
const GLYPH: Color = color!(0x2478dc);

fn edge(tone: Color) -> Border {
    Border::default().rounded(4).width(1).color(tone)
}

fn surface(top: Color, bottom: Color) -> iced::Background {
    iced::gradient::Linear::new(std::f32::consts::PI)
        .add_stop(0., top)
        .add_stop(1., bottom)
        .into()
}

fn line<'a>() -> View<'a> {
    container(space().width(Fill).height(1))
        .style(|_| strip(LINE))
        .into()
}

fn divider<'a>(height: f32) -> View<'a> {
    container(space().width(1).height(height))
        .style(|_| strip(LINE))
        .into()
}

fn dot<'a>(color: Color) -> View<'a> {
    container(space().width(8).height(8))
        .style(move |_| strip(color).border(Border::default().rounded(4)))
        .into()
}

fn raised() -> iced::Shadow {
    iced::Shadow {
        color: color!(0x223e60, 0.06),
        offset: iced::Vector::new(0., 1.),
        blur_radius: 2.,
    }
}

fn select_style(_: &Theme, status: pick_list::Status) -> pick_list::Style {
    let active = !matches!(status, pick_list::Status::Active);
    pick_list::Style {
        text_color: INK,
        placeholder_color: DIM,
        handle_color: MUTED,
        background: surface(Color::WHITE, FAINT),
        border: edge(if active { color!(0x8cb9ec) } else { LINE }),
    }
}

fn control(_: &Theme, state: button::Status) -> button::Style {
    let off = state == button::Status::Disabled;
    let focus = matches!(state, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        border: edge(if focus { color!(0x8cb9ec) } else { LINE }),
        text_color: if off {
            color!(0x98acc1)
        } else if focus {
            BLUE
        } else {
            INK
        },
        background: Some(if focus {
            PALE.into()
        } else {
            surface(Color::WHITE, FAINT)
        }),
        shadow: if off {
            iced::Shadow::default()
        } else {
            raised()
        },
        ..Default::default()
    }
}

fn glyph_button<'a>(name: &'static str, msg: Msg) -> button::Button<'a, Msg> {
    button(icon(name, 15, MUTED))
        .padding(5)
        .style(|_, state| button::Style {
            border: Border::default().rounded(3),
            ..cell_style(state, Color::TRANSPARENT)
        })
        .on_press(msg)
}

fn heading<'a>(glyph: &'static str, label: &'static str) -> View<'a> {
    row![
        icon(glyph, 16, GLYPH),
        text(label).font(face()).size(14).color(INK)
    ]
    .spacing(7)
    .align_y(Alignment::Center)
    .into()
}

fn face() -> Font {
    Font {
        weight: font::Weight::Semibold,
        ..super::super::ui_font()
    }
}

fn strip(c: Color) -> container::Style {
    container::Style::default().background(c)
}

fn cell_style(state: button::Status, normal: Color) -> button::Style {
    let bg = match state {
        button::Status::Hovered => color!(0xe3f0ff),
        button::Status::Pressed => color!(0xd7e8ff),
        _ => normal,
    };
    button::Style {
        text_color: INK,
        ..button::Style::default().with_background(bg)
    }
}

fn action(label: &'static str, msg: Msg) -> button::Button<'static, Msg> {
    let glyph = match msg {
        Msg::Columns(_) => "SlidersHorizontal",
        Msg::Reset => "RotateCw",
        Msg::Manage => "Activity",
        Msg::Discard => "RotateCw",
        Msg::Close => "Check",
        _ => "List",
    };
    button(
        row![
            icon(glyph, 14, MUTED),
            text(label).size(13).wrapping(text::Wrapping::None)
        ]
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([5, 9])
    .on_press(msg)
    .style(control)
}

fn status_line<'a>(label: &'static str, value: String) -> View<'a> {
    row![
        text(label).color(DIM).size(13),
        space::horizontal(),
        text(value).size(13).color(INK)
    ]
    .align_y(Alignment::Center)
    .into()
}

fn title(label: &'static str) -> text::Text<'static> {
    text(label).size(15).font(face()).color(INK)
}

fn bar(value: f64, tone: Color, height: u16) -> View<'static> {
    progress_bar(0.0..=100.0, value.clamp(0.0, 100.0) as f32)
        .length(Fill)
        .girth(f32::from(height))
        .style(move |_| progress_bar::Style {
            background: color!(0xedf1f6).into(),
            bar: surface(
                tone,
                Color {
                    r: tone.r * 0.97,
                    g: tone.g * 0.97,
                    b: tone.b * 0.97,
                    ..tone
                },
            ),
            border: Border::default().rounded(3),
        })
        .into()
}

fn meter(
    label: &'static str,
    percent: f64,
    detail: String,
    tone: Color,
    loaded: bool,
) -> View<'static> {
    let tag = if loaded {
        percent_text(percent)
    } else {
        "--".to_owned()
    };
    row![
        text(label)
            .size(13)
            .color(INK)
            .width(if english() { 57 } else { 42 }),
        stack![
            bar(percent, tone, 16),
            container(
                text(if loaded { detail } else { String::new() })
                    .size(12)
                    .wrapping(text::Wrapping::None)
                    .color(INK)
            )
            .clip(true)
            .align_right(Fill)
            .center_y(16)
            .padding([0, 6]),
        ]
        .width(Fill),
        text(tag)
            .width(49)
            .size(12.5)
            .font(face())
            .color(if loaded { INK } else { DIM })
            .align_x(Alignment::End)
    ]
    .align_y(Alignment::Center)
    .into()
}

fn percent_text(value: f64) -> String {
    if (value * 10.).round() % 10. == 0. {
        format!("{value:.0}%")
    } else {
        format!("{value:.1}%")
    }
}

struct Plot {
    series: Vec<(Color, Vec<f64>)>,
    scale: f64,
    percent: bool,
}

impl Plot {
    fn draw_widget<'a>(series: Vec<(Color, Vec<f64>)>, height: u16, percent: bool) -> View<'a> {
        let peak = series
            .iter()
            .flat_map(|(_, line)| line.iter().copied())
            .fold(1.0_f64, f64::max);
        let scale = if percent { 100.0 } else { peak * 1.1 };
        canvas(Self {
            series,
            scale,
            percent,
        })
        .width(Fill)
        .height(f32::from(height))
        .into()
    }
}

impl canvas::Program<Msg> for Plot {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = (bounds.width - 4.0).max(0.0);
        let h = (bounds.height - 4.0).max(1.0);
        if !self.percent {
            let count = if h > 55. { 4 } else { 2 };
            let mut guide = canvas::Stroke::default()
                .with_width(1.)
                .with_color(color!(0xd7e4f1));
            if self.series.iter().any(|(_, values)| !values.is_empty()) {
                guide.line_dash = canvas::LineDash {
                    segments: &[2., 3.],
                    offset: 0,
                };
            }
            for i in 0..=count {
                let y = (1. + h * i as f32 / count as f32).round() + 0.5;
                frame.stroke(
                    &canvas::Path::line(Point::new(0., y), Point::new(bounds.width, y)),
                    guide,
                );
            }
        }
        for (color, samples) in &self.series {
            let point = |i: usize| {
                let x = 2.
                    + w * (super::HISTORY - samples.len() + i) as f32 / (super::HISTORY - 1) as f32;
                let y = 2. + h * (1. - (samples[i] / self.scale).clamp(0., 1.) as f32);
                Point::new(x, y)
            };
            if samples.is_empty() {
                continue;
            }
            let end = point(samples.len() - 1);
            if samples.len() > 1 {
                let shape = |fill: bool| {
                    canvas::Path::new(|p| {
                        p.move_to(point(0));
                        for i in 1..samples.len() {
                            p.line_to(point(i));
                        }
                        if fill {
                            p.line_to(Point::new(end.x, h + 2.));
                            p.line_to(Point::new(point(0).x, h + 2.));
                            p.close();
                        }
                    })
                };
                frame.fill(
                    &shape(true),
                    canvas::gradient::Linear::new(Point::new(0., 0.), Point::new(0., h + 2.))
                        .add_stop(0., Color { a: 0.23, ..*color })
                        .add_stop(1., Color { a: 0.035, ..*color }),
                );
                frame.stroke(
                    &shape(false),
                    canvas::Stroke::default().with_width(1.5).with_color(*color),
                );
            }
            frame.fill(&canvas::Path::circle(end, 2.0), *color);
        }
        vec![frame.into_geometry()]
    }
}

fn head<'a>(
    key: Field,
    label: &'static str,
    width: f32,
    sort: Sort,
    msg: Msg,
) -> button::Button<'a, Msg> {
    let mini = matches!(msg, Msg::MiniSort(_));
    let selected = key == sort.field;
    let tone = match (selected, mini) {
        (true, true) => Color::WHITE,
        (true, false) => BLUE,
        _ => MUTED,
    };
    let mut contents = Row::new().height(Fill).align_y(Alignment::Center);
    if mini && key != "command" {
        contents = contents.push(space::horizontal());
    }
    contents = contents.push(
        text(label)
            .wrapping(text::Wrapping::None)
            .size(12.5)
            .color(tone),
    );
    if selected {
        contents = contents.push(icon(
            if sort.descending {
                "ArrowDown"
            } else {
                "ArrowUp"
            },
            13,
            tone,
        ));
    }
    let cell = container(contents)
        .padding([0, if mini { 7 } else { 9 }])
        .width(Fill)
        .height(Fill)
        .clip(true);
    let h = if mini { 25 } else { 28 };
    let mut content = row![cell].height(Fill).width(Fill);
    if !mini {
        content = content.push(divider(h as f32));
    }
    button(content)
        .height(h as f32)
        .width(width)
        .padding(0)
        .clip(true)
        .style(move |_, status| {
            if mini && selected {
                return button::Style::default()
                    .with_background(surface(color!(0x4c95e6), color!(0x3982d5)));
            }
            if status == button::Status::Active {
                let background: iced::Background = if mini {
                    color!(0xeaf1fa).into()
                } else if selected {
                    surface(color!(0xedf5ff), color!(0xe3effd))
                } else {
                    surface(color!(0xf8fafd), color!(0xeff4f9))
                };
                button::Style::default().with_background(background)
            } else {
                cell_style(status, PALE)
            }
        })
        .on_press(msg)
}

fn clip<'a>(
    value: impl text::IntoFragment<'a>,
    width: impl Into<iced::Length>,
    tone: Color,
) -> container::Container<'a, Msg> {
    container(
        text(value)
            .color(tone)
            .size(13)
            .wrapping(text::Wrapping::None),
    )
    .width(width)
    .clip(true)
    .padding([0, 7])
}

fn line_button<'a>(row: Row<'a, Msg>, bg: Color, msg: Msg, height: u16) -> button::Button<'a, Msg> {
    button(row.align_y(Alignment::Center).height(Fill))
        .width(Fill)
        .height(f32::from(height))
        .padding(0)
        .style(move |_, status| cell_style(status, bg))
        .on_press(msg)
}

impl Monitor {
    pub(in crate::native) fn sidebar(&self, host: &str, phase: Option<Phase>) -> View<'_> {
        let data = &self.live;
        let margin = if english() { 10 } else { 15 };
        let loaded = data.cores > 0;
        let minutes = data.uptime as u64 / 60;
        let uptime = if loaded {
            trf!(
                "{} 天 {} 小时 {} 分",
                "{}d {}h {}m",
                minutes / 1440,
                minutes / 60 % 24,
                minutes % 60
            )
        } else {
            "—".into()
        };
        let load = if loaded {
            data.load.map(|n| format!("{n:.2}")).join("  /  ")
        } else {
            "—".into()
        };
        let status = phase.map_or(tr("未连接", "Offline"), Phase::label);
        let state = match phase {
            Some(Phase::Ready) => color!(0x11b885),
            Some(Phase::Connecting) => AMBER,
            Some(Phase::Closed) => color!(0xe36b54),
            None => color!(0xa1afc0),
        };
        let header = container(
            row![
                icon("Activity", 19, BLUE),
                title(tr("系统监控", "Monitor")),
                space::horizontal(),
                dot(state),
                text(status).color(DIM).size(12)
            ]
            .align_y(Alignment::Center)
            .spacing(7),
        )
        .width(Fill)
        .center_y(43)
        .padding([0, margin])
        .style(|_| {
            container::Style::default().background(surface(color!(0xfbfdff), color!(0xf4f8fc)))
        });
        let mut facts = column![
            row![
                icon("Server", 16, MUTED),
                container(
                    text(if host.is_empty() {
                        tr("主机地址　--", "Host   --").to_string()
                    } else {
                        host.to_owned()
                    })
                    .size(14)
                    .font(face())
                    .wrapping(text::Wrapping::None)
                    .color(if host.is_empty() { DIM } else { INK })
                )
                .width(Fill)
                .clip(true),
                glyph_button("Copy", Msg::Copy(host.to_owned()))
                    .on_press_maybe((!host.is_empty()).then(|| Msg::Copy(host.to_owned())))
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            status_line(tr("运行时长", "Uptime"), uptime),
            status_line(tr("系统负载", "Load"), load),
            space().height(1),
            meter(
                "CPU",
                data.cpu,
                if english() && data.cores == 1 {
                    "1 core".to_owned()
                } else {
                    trf!("{} 核", "{} cores", data.cores)
                },
                color!(0x78d4b8),
                loaded
            ),
            meter(
                tr("内存", "Memory"),
                data.memory.percent(),
                data.memory.label(),
                color!(0x88bdf9),
                loaded
            ),
            meter(
                tr("交换", "Swap"),
                data.swap.percent(),
                data.swap.label(),
                color!(0xf8c68a),
                loaded
            ),
        ]
        .spacing(9)
        .width(Fill);
        if let Some(error) = &self.error {
            facts = facts.push(text(error.message()).color(AMBER).size(12));
        }
        let top = data.mini();
        let sort = if loaded {
            self.mini_sort
        } else {
            Sort {
                field: "",
                descending: false,
            }
        };
        let mut mini = column![row![
            head(
                "command",
                tr("进程名", "Name"),
                109.,
                sort,
                Msg::MiniSort("command")
            )
            .width(Fill),
            head("cpu", "CPU", 61., sort, Msg::MiniSort("cpu")),
            head("rss", tr("内存", "RAM"), 69., sort, Msg::MiniSort("rss")),
        ]];
        if top.is_empty() {
            mini = mini.push(space().width(Fill).height(100));
        }
        for (i, &index) in self.mini_order.iter().enumerate() {
            let p = &top[index];
            let row = row![
                clip(&p.command, Fill, INK),
                stack![
                    progress_bar(0.0..=100.0, p.cpu.clamp(0., 100.) as f32)
                        .length(61)
                        .girth(20)
                        .style(|_| progress_bar::Style {
                            background: Color::TRANSPARENT.into(),
                            bar: color!(0xfde5ca).into(),
                            border: Border::default(),
                        }),
                    container(text(percent_text(p.cpu)).size(12.5).color(INK))
                        .align_right(61)
                        .center_y(20)
                        .padding([0, 6]),
                ],
                container(text(bytes(p.rss as f64)).size(12.5).color(INK))
                    .align_right(69)
                    .padding([0, 6])
                    .clip(true)
            ];
            let id = p.identity(data.boot);
            mini = mini.push(
                mouse_area(line_button(row, stripe(i), Msg::Select(id), 25))
                    .on_right_press(Msg::Context(id)),
            );
        }
        let process_count = if loaded {
            data.process_count.to_string()
        } else {
            "--".into()
        };
        let processes = column![
            row![
                heading("Cpu", tr("进程", "Processes")),
                text(process_count).size(12).color(DIM),
                space::horizontal(),
                button(
                    row![
                        text(tr("更多", "More")).size(12),
                        icon("ChevronRight", 13, if loaded { BLUE } else { DIM })
                    ]
                    .spacing(2)
                    .align_y(Alignment::Center)
                )
                .style(button::text)
                .padding([3, 1])
                .on_press_maybe(loaded.then_some(Msg::Manage))
            ]
            .align_y(Alignment::Center)
            .spacing(7),
            container(mini)
                .width(Fill)
                .padding(1)
                .clip(true)
                .style(|_| strip(Color::WHITE)
                    .border(edge(color!(0xe2ebf4)))
                    .shadow(raised()))
        ]
        .spacing(8);
        let nic = data.nets.iter().find(|n| n.name == self.iface);
        let traffic = self.charts.traffic.get(&self.iface);
        let rx = traffic.into_iter().flatten().map(|(rx, _)| *rx).collect();
        let tx = traffic.into_iter().flatten().map(|(_, tx)| *tx).collect();
        let latency = if !loaded {
            "—".into()
        } else if data.latency < 1. {
            "< 1 ms".into()
        } else {
            format!("{:.0} ms", data.latency)
        };
        let net = column![
            row![
                heading("Network", tr("网络速率", "Network")),
                space::horizontal(),
                pick_list(
                    data.nets.iter().map(|n| n.name.clone()).collect::<Vec<_>>(),
                    nic.map(|n| n.name.clone()),
                    Msg::Interface
                )
                .placeholder("--")
                .width(if !loaded {
                    68
                } else if english() {
                    108
                } else {
                    123
                })
                .padding([4, 6])
                .text_size(12)
                .style(select_style)
            ]
            .align_y(Alignment::Center),
            row![
                icon("ArrowDown", 14, GREEN),
                text(nic.map_or_else(|| "--".into(), |n| format!("{}/s", bytes(n.rx))))
                    .color(GREEN)
                    .size(13),
                space::horizontal(),
                icon("ArrowUp", 14, AMBER),
                text(nic.map_or_else(|| "--".into(), |n| format!("{}/s", bytes(n.tx))))
                    .color(AMBER)
                    .size(13)
            ]
            .spacing(3)
            .align_y(Alignment::Center),
            Plot::draw_widget(
                vec![(color!(0x0ab789), rx), (color!(0xfd8b32), tx)],
                82,
                false
            ),
            row![
                text(tr("SSH 延迟", "SSH latency")).size(12).color(DIM),
                text(latency)
                    .size(12)
                    .color(if loaded { BLUE } else { DIM }),
                space::horizontal(),
                text(if !loaded {
                    String::new()
                } else if english() && self.charts.latency.len() == 1 {
                    "1 sample".to_owned()
                } else {
                    trf!("最近 {} 次采样", "{} samples", self.charts.latency.len())
                })
                .size(11.5)
                .color(DIM)
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            Plot::draw_widget(
                vec![(
                    color!(0x3489f4),
                    self.charts.latency.iter().copied().collect()
                )],
                46,
                false
            ),
        ]
        .spacing(8);
        let mut disks = column![
            row![
                heading("HardDrive", tr("磁盘占用", "Disk usage")),
                space::horizontal(),
                text(tr("已用 / 总量", "Used / total")).size(12).color(DIM)
            ]
            .height(24)
            .align_y(Alignment::Center),
            space().height(6)
        ];
        if data.disks.is_empty() {
            disks = disks.push(
                container(text("--").color(DIM).size(12))
                    .center_x(Fill)
                    .center_y(44),
            );
        }
        for disk in &data.disks {
            let percent = disk.percent();
            let tone = if percent > 90. {
                color!(0xef766f)
            } else if percent > 75. {
                color!(0xf9b651)
            } else {
                color!(0x70a9ef)
            };
            let line = row![
                container(text(&disk.path).wrapping(text::Wrapping::None).size(12))
                    .clip(true)
                    .width(Fill),
                container(bar(percent, tone, 6)).width(62),
                text(disk.label())
                    .size(12)
                    .width(100)
                    .align_x(Alignment::End),
            ]
            .spacing(6);
            disks = disks.push(
                tooltip(
                    line_button(line, Color::WHITE, Msg::Volume(disk.path.clone()), 30),
                    text(trf!(
                        "{}   可用 {}",
                        "{}   {} free",
                        disk.path,
                        bytes(disk.free as f64)
                    ))
                    .size(13),
                    tooltip::Position::Top,
                )
                .style(container::rounded_box),
            );
        }
        let body = column![
            container(facts).width(Fill).padding([12, margin]),
            line(),
            container(processes).width(Fill).padding([12, margin]),
            line(),
            container(net).width(Fill).padding([12, margin]),
            line(),
            container(disks).width(Fill).padding([12, margin])
        ]
        .width(Fill);
        column![
            header,
            line(),
            scrollable(body)
                .width(Fill)
                .height(Fill)
                .direction(scrollable::Direction::Vertical(crate::native::view::rail()))
                .style(crate::native::view::rails)
        ]
        .width(Fill)
        .height(Fill)
        .into()
    }

    pub fn view(&self, network: bool) -> View<'_> {
        if self.managing {
            return container(space::vertical())
                .width(Fill)
                .style(|_| strip(FAINT))
                .into();
        }
        let heading = if network {
            tr("网络接口", "Interfaces")
        } else {
            tr("进程监控", "Processes")
        };
        let tools = self.tools(network);
        column![
            container(
                row![title(heading), tools]
                    .spacing(12)
                    .align_y(Alignment::Center)
            )
            .width(Fill)
            .padding([6, 14])
            .style(|_| strip(Color::WHITE)),
            self.grid(network),
        ]
        .width(Fill)
        .height(Fill)
        .into()
    }

    fn tools(&self, network: bool) -> View<'_> {
        let data = self.frame();
        let table = self.active();
        let mut tools = Row::new().spacing(8).width(Fill).align_y(Alignment::Center);
        if network {
            tools = tools.push(
                text_input(tr("搜索网卡", "Search interfaces"), &self.network_query)
                    .on_input(Msg::NetFilter)
                    .size(13)
                    .style(input_style)
                    .padding([5, 8])
                    .width(Fill),
            );
        } else {
            tools = tools.push(
                text_input(
                    tr("进程、用户、PID 或备注", "Process, user, PID or note"),
                    &table.query,
                )
                .on_input(Msg::Filter)
                .size(13)
                .style(input_style)
                .padding([5, 8])
                .width(Fill),
            );
            if self.managing {
                let selected = STATES.iter().find(|s| s.0 == table.state).copied();
                tools = tools.push(
                    pick_list(STATES, selected, |state| Msg::State(state.0))
                        .text_size(13)
                        .style(select_style)
                        .padding([5, 7]),
                );
            }
        }
        let info = if self.paused() {
            tr("已暂停", "Paused").into()
        } else if (!network && data.summary) || data.cores == 0 {
            tr("等待采集", "Waiting for data").into()
        } else {
            let n = if network {
                self.network_order.len()
            } else {
                table.order.len()
            };
            trf!("{n} 项 · {} 秒刷新", "{n} · every {}s", self.interval)
        };
        tools = tools.push(text(info).size(12).color(DIM));
        if !network {
            tools = tools.push(action(tr("选择列", "Columns"), Msg::Columns(None)));
            if !self.managing {
                tools = tools.push(action(tr("更多", "More"), Msg::Manage));
            }
        }
        tools
            .push(
                button(
                    row![
                        icon(if self.paused() { "Play" } else { "Pause" }, 14, MUTED),
                        text(if self.paused() {
                            tr("继续刷新", "Resume")
                        } else {
                            tr("暂停刷新", "Pause")
                        })
                        .size(13)
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .style(control)
                .padding([5, 7])
                .on_press_maybe(
                    ((data.cores > 0 && (network || !data.summary)) || self.paused())
                        .then_some(Msg::Pause),
                ),
            )
            .into()
    }

    fn grid(&self, network: bool) -> View<'_> {
        responsive(move |size| {
            let table = self.active();
            let data = self.frame();
            let fields: Vec<_> = if network {
                NETWORK.iter().map(|spec| spec.layout()).collect()
            } else {
                table
                    .columns
                    .iter()
                    .filter_map(|field| {
                        FIELDS
                            .iter()
                            .find(|spec| *field == spec.0)
                            .map(|spec| spec.layout())
                    })
                    .collect()
            };
            let width_sum = fields
                .iter()
                .map(|&(_, _, w)| w as f32)
                .sum::<f32>()
                .max(1.);
            let width = (size.width - 11.).max(width_sum);
            let scaled: Vec<_> = fields
                .into_iter()
                .map(|(k, l, w)| (k, l, width * w as f32 / width_sum))
                .collect();
            let mut headers = Row::new();
            for &(key, label, w) in &scaled {
                if network {
                    headers =
                        headers.push(head(key, label, w, self.network_sort, Msg::NetSort(key)));
                } else {
                    headers = headers.push(
                        mouse_area(head(key, label, w, table.sort, Msg::Sort(key)))
                            .on_right_press(Msg::Columns(Some(key))),
                    );
                }
            }
            let mut body = Column::new().width(width);
            if network {
                let count = self.network_order.len();
                let range = visible_rows(self.network_scroll, size.height, 28, count);
                if count == 0 {
                    body = body.push(
                        container(
                            text(tr("暂无网络接口", "No network interfaces"))
                                .color(DIM)
                                .size(13),
                        )
                        .padding(14),
                    );
                }
                body = body.push(space::vertical().height(range.start as f32 * 28.));
                let tail = count - range.end;
                for i in range {
                    let n = &data.nets[self.network_order[i]];
                    let line = row![
                        clip(&n.name, scaled[0].2, INK),
                        clip(format!("{}/s", bytes(n.rx)), scaled[1].2, GREEN),
                        clip(format!("{}/s", bytes(n.tx)), scaled[2].2, AMBER),
                        clip(bytes(n.rx_total as f64), scaled[3].2, INK),
                        clip(bytes(n.tx_total as f64), scaled[4].2, INK),
                    ];
                    let bg = if self.iface == n.name {
                        PALE
                    } else {
                        stripe(i)
                    };
                    body = body.push(line_button(line, bg, Msg::Interface(n.name.clone()), 28));
                }
                body = body.push(space::vertical().height(tail as f32 * 28.));
            } else {
                let height = if self.managing { 33_u16 } else { 28_u16 };
                let n = table.order.len();
                let range = visible_rows(table.scroll, size.height, height, n);
                if n == 0 {
                    let empty = if let Some(error) = &self.error {
                        error.message()
                    } else if data.summary {
                        tr("等待采集", "Waiting for data")
                    } else {
                        tr("没有匹配的进程", "No matching processes")
                    };
                    body = body.push(container(text(empty).size(13).color(DIM)).padding(14));
                }
                // Retain the full scroll extent while building only the rows near the viewport.
                body = body.push(space::vertical().height(range.start as f32 * height as f32));
                let tail = n - range.end;
                for i in range {
                    let p = &data.processes[table.order[i]];
                    let id = p.identity(data.boot);
                    let mut line = Row::new();
                    for &(key, _, w) in &scaled {
                        let tone = match key {
                            "cpu" if p.cpu > 0. => AMBER,
                            "state" if p.state == "R" => GREEN,
                            "note" if !p.note.is_empty() => BLUE,
                            "note" => DIM,
                            _ => INK,
                        };
                        if key == "note" && p.note.is_empty() {
                            if self.managing && self.selected == Some(id) {
                                line = line.push(
                                    container(
                                        row![
                                            icon("Pencil", 13, DIM),
                                            text(tr("添加备注", "Add note")).size(12).color(DIM)
                                        ]
                                        .spacing(5)
                                        .align_y(Alignment::Center),
                                    )
                                    .padding([0, 9])
                                    .width(w),
                                );
                            } else {
                                line = line.push(space().width(w));
                            }
                        } else if key == "state" && self.managing {
                            let color = match p.state.as_str() {
                                "R" => GREEN,
                                "T" | "t" | "D" => AMBER,
                                "Z" | "X" => color!(0xd75543),
                                _ => color!(0xa1afc0),
                            };
                            line = line.push(
                                container(
                                    row![
                                        dot(color),
                                        text(p.cell(key))
                                            .size(13)
                                            .color(tone)
                                            .wrapping(text::Wrapping::None)
                                    ]
                                    .spacing(6)
                                    .align_y(Alignment::Center),
                                )
                                .padding([0, 9])
                                .width(w)
                                .clip(true),
                            );
                        } else {
                            line = line.push(clip(p.cell(key), w, tone));
                        }
                    }
                    let bg = if self.managing && self.selected == Some(id) {
                        color!(0xdcecff)
                    } else {
                        stripe(i)
                    };
                    body = body.push(
                        mouse_area(line_button(line, bg, Msg::Select(id), height))
                            .on_right_press(Msg::Context(id)),
                    );
                }
                body = body.push(space::vertical().height(tail as f32 * height as f32));
            }
            let vertical = scrollable(body)
                .width(width + 10.)
                .height(Fill)
                .direction(scrollable::Direction::Vertical(crate::native::view::rail()))
                .style(crate::native::view::rails);
            let vertical = if network {
                vertical.on_scroll(|view| Msg::NetScroll(view.absolute_offset().y))
            } else {
                vertical.on_scroll(|view| Msg::Scroll(view.absolute_offset().y))
            };
            let table = column![
                line(),
                container(headers)
                    .width(Fill)
                    .style(|_| strip(color!(0xf0f5fa))),
                line(),
                vertical
            ]
            .width(width + 10.)
            .height(Fill);
            scrollable(table)
                .style(crate::native::view::rails)
                .direction(scrollable::Direction::Horizontal(
                    crate::native::view::rail().spacing(1),
                ))
                .height(Fill)
                .width(Fill)
                .into()
        })
        .into()
    }

    fn choices(&self, field: Option<Field>) -> View<'_> {
        let cols = &self.active().columns;
        let mut body = column![
            row![
                heading("SlidersHorizontal", tr("选择显示的列", "Choose columns")),
                space::horizontal(),
                action(tr("恢复默认", "Reset"), Msg::Reset)
            ]
            .align_y(Alignment::Center),
            line(),
        ]
        .spacing(12);
        if let Some(key) = field
            && cols.len() > 1
            && cols.contains(&key)
            && let Some(spec) = FIELDS.iter().find(|spec| spec.0 == key)
        {
            body = body.push(
                button(
                    row![
                        icon("EyeOff", 14, BLUE),
                        text(trf!("隐藏此列 · {}", "Hide column · {}", spec.label())).size(13)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(6),
                )
                .style(button::text)
                .on_press(Msg::Hide(key)),
            );
        }
        for chunk in FIELDS.chunks(3) {
            let mut line = Row::new().spacing(10);
            for &spec in chunk {
                let (key, label, _) = spec.layout();
                let selected = cols.contains(&key);
                let cb = checkbox(selected)
                    .label(label)
                    .size(15)
                    .text_size(13)
                    .width(Fill);
                line = line.push(if selected && cols.len() == 1 {
                    cb
                } else {
                    cb.on_toggle(move |_| Msg::Toggle(key))
                });
            }
            body = body.push(line);
        }
        card(
            body.push(row![
                space::horizontal(),
                action(tr("完成", "Done"), Msg::Close)
            ])
            .width(Fill),
            if english() { 540. } else { 450. },
            false,
        )
    }

    fn details(&self) -> View<'_> {
        let Some(id) = self.selected else {
            return container(
                text(tr(
                    "选择一个进程查看详情",
                    "Select a process to see details",
                ))
                .color(DIM)
                .size(13),
            )
            .padding(8)
            .into();
        };
        let mut facts = Row::new().spacing(12).align_y(Alignment::Center);
        let p = self.current();
        if let Some(p) = p {
            facts = facts.push(text(&p.command).color(INK).font(face()).size(14))
                .push(text(trf!("PID {}    父 PID {}    线程 {}    CPU {:.1}%    常驻内存 {}    虚拟内存 {}    已运行 {}",
                    "PID {}    Parent PID {}    Threads {}    CPU {:.1}%    Resident RAM {}    Virtual memory {}    Elapsed {}",
                    p.pid,p.cell("ppid"),p.cell("threads"),p.cpu,p.cell("rss"),p.cell("vms"),p.cell("elapsed"))).color(INK).size(13));
        } else {
            let info = if self.frame().summary {
                tr("正在读取", "Loading")
            } else {
                tr("已离开列表", "No longer listed")
            };
            facts = facts.push(
                text(format!("PID {}  ·  {info}", id.1))
                    .color(AMBER)
                    .size(13),
            );
        }
        let args = p
            .and_then(|p| p.cmdline.as_deref())
            .filter(|s| !s.is_empty());
        let fallback = if self.frame().detailed {
            tr(
                "无命令行或无权限",
                "Command line unavailable or access denied",
            )
        } else {
            tr("正在读取…", "Loading…")
        };
        let valid = id.0 > 0 && id.1 > 0 && id.2 != u64::MAX;
        let saved = self.notes.get(&id).map_or("", String::as_str);
        let note = self.drafts.get(&id).map_or(saved, String::as_str);
        let editor = text_input(
            if valid {
                tr("进程用途", "What does this process do?")
            } else {
                tr("无法确认进程启动时间", "Process start time unavailable")
            },
            note,
        )
        .size(13)
        .style(input_style)
        .padding([5, 7])
        .width(Fill);
        let editor = if valid {
            editor.on_input(Msg::Edit).on_submit(Msg::Save)
        } else {
            editor
        };
        let pending = self.writing.contains_key(&id);
        let mut editor_row = row![editor].align_y(Alignment::Center).spacing(7);
        if !pending && self.drafts.contains_key(&id) {
            editor_row = editor_row.push(action(tr("放弃", "Discard"), Msg::Discard));
        }
        let copy = button(
            row![icon("Copy", 14, MUTED), text(tr("复制", "Copy")).size(13)]
                .align_y(Alignment::Center)
                .spacing(6),
        )
        .padding([5, 9])
        .style(control);
        let copy = if let Some(args) = args {
            copy.on_press_with(move || Msg::Copy(args.to_owned()))
        } else {
            copy
        };
        column![
            scrollable(facts).horizontal().width(Fill).height(27),
            row![
                icon("SquareTerminal", 15, MUTED),
                text(tr("命令行", "Command line"))
                    .size(13)
                    .color(DIM)
                    .width(if english() { 96 } else { 48 }),
                scrollable(
                    text(args.unwrap_or(fallback))
                        .wrapping(text::Wrapping::None)
                        .color(INK)
                        .size(13)
                )
                .horizontal()
                .width(Fill)
                .height(28),
                copy
            ]
            .align_y(Alignment::Center)
            .spacing(5),
            row![
                icon("Pencil", 15, MUTED),
                text(tr("备注", "Note"))
                    .size(13)
                    .color(DIM)
                    .width(if english() { 92 } else { 44 }),
                editor_row.width(Fill),
                text(format!("{} / 50", note.chars().count()))
                    .size(12)
                    .color(DIM),
                button(
                    row![
                        icon("Save", 14, Color::WHITE),
                        text(if pending {
                            tr("保存中", "Saving…")
                        } else {
                            tr("保存", "Save")
                        })
                        .size(13)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(6)
                )
                .padding([5, 9])
                .on_press_maybe((valid && note != saved && !pending).then_some(Msg::Save))
            ]
            .align_y(Alignment::Center)
            .spacing(7),
        ]
        .spacing(5)
        .width(Fill)
        .into()
    }

    pub fn context_menu(&self, cursor: Point, size: iced::Size) -> Option<View<'_>> {
        let menu = self.menu.as_ref()?;
        let backdrop = mouse_area(space().width(Fill).height(Fill))
            .on_press(Msg::Close)
            .on_right_press(Msg::Close);
        let stop = tr("停止任务", "Stop task");
        let danger = color!(0xbc4035);
        match menu {
            ProcessMenu::Actions(id) => {
                let id = *id;
                let item = |symbol, label: &'static str, tone, msg: Option<Msg>| {
                    let tone = if msg.is_some() { tone } else { DIM };
                    button(
                        row![icon(symbol, 14, tone), text(label).size(13).color(tone)]
                            .spacing(8)
                            .align_y(Alignment::Center),
                    )
                    .padding([5, 9])
                    .height(28)
                    .width(Fill)
                    .style(|_, s| cell_style(s, Color::WHITE))
                    .on_press_maybe(msg)
                };
                let entries = column![
                    item(
                        "Activity",
                        tr("进程详情", "Process details"),
                        INK,
                        Some(Msg::Select(id))
                    ),
                    item(
                        "Square",
                        stop,
                        danger,
                        self.stop_target(id).map(|_| Msg::AskStop(id))
                    )
                ];
                let width = if english() { 162. } else { 132. };
                let panel = container(entries)
                    .width(width)
                    .padding(5)
                    .style(crate::native::view::card);
                let x = cursor.x.clamp(4., (size.width - width - 4.).max(4.));
                let y = cursor.y.clamp(4., (size.height - 70.).max(4.));
                Some(stack![backdrop, pin(opaque(panel)).x(x).y(y)].into())
            }
            ProcessMenu::Confirm(id, name) => {
                let valid = self.stop_target(*id).is_some_and(|p| p.command == *name);
                let mut body = column![
                    row![
                        icon("CircleAlert", 18, danger),
                        title(tr("停止任务？", "Stop task?"))
                    ]
                    .align_y(Alignment::Center)
                    .spacing(8),
                    row![
                        clip(name.as_str(), Fill, INK),
                        text(format!("PID {}", id.1)).size(13).color(DIM)
                    ]
                    .align_y(Alignment::Center)
                    .spacing(8)
                ]
                .spacing(14);
                if !valid {
                    body = body.push(
                        text(tr(
                            "进程信息已变化，请重新选择",
                            "Process changed. Select it again.",
                        ))
                        .size(13)
                        .color(AMBER),
                    );
                }
                let buttons = row![
                    space::horizontal(),
                    button(text(tr("取消", "Cancel")).size(13))
                        .padding([6, 14])
                        .style(control)
                        .on_press(Msg::Close),
                    button(text(stop).size(13))
                        .padding([6, 14])
                        .style(button::danger)
                        .on_press_maybe(valid.then_some(Msg::ConfirmStop(*id)))
                ]
                .spacing(8);
                let panel = container(body.push(buttons))
                    .width(360)
                    .padding(18)
                    .style(crate::native::view::card);
                Some(
                    stack![
                        container(backdrop).style(|_| strip(color!(0x112b45, 0.31))),
                        container(opaque(panel)).center(Fill)
                    ]
                    .into(),
                )
            }
        }
    }

    pub fn overlay(&self) -> Option<View<'_>> {
        if let Some(key) = self.chooser {
            return Some(self.choices(key));
        }
        if !self.managing {
            return None;
        }
        let data = self.frame();
        let (running, threads) = data.totals();
        let (status, tone) = if self.error.is_some() {
            (tr("采样失败", "Update failed"), DIM)
        } else if self.paused() {
            (tr("已暂停", "Paused"), DIM)
        } else if data.summary {
            (tr("等待采集", "Waiting for data"), DIM)
        } else {
            (tr("实时", "Live"), GREEN)
        };
        let mut identity = row![clip(&self.key, Fill, DIM)]
            .align_y(Alignment::Center)
            .spacing(6);
        if let Some(id) = self.unsaved(self.selected) {
            identity = identity.push(
                button(
                    text(trf!("未保存 · PID {}", "Unsaved · PID {}", id.1))
                        .size(12)
                        .color(AMBER),
                )
                .padding([4, 7])
                .style(control)
                .on_press(Msg::Select(id)),
            );
        }
        let top = row![
            icon("Activity", 18, BLUE),
            title(tr("进程管理器", "Process Manager")),
            identity.width(Fill),
            dot(tone),
            text(status).size(13).color(tone),
            divider(16.),
            glyph_button(
                if self.expanded {
                    "Minimize"
                } else {
                    "Maximize"
                },
                Msg::Expand
            ),
            glyph_button("X", Msg::Close)
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let summary = row![
            icon("Cpu", 16, GREEN),
            text(format!("CPU   {:.1}%", data.cpu))
                .size(14)
                .color(GREEN),
            Plot::draw_widget(
                vec![(GREEN, self.charts.cpu.iter().copied().collect())],
                33,
                true
            ),
            divider(31.),
            icon("MemoryStick", 16, BLUE),
            text(trf!(
                "内存   {:.1}%",
                "Memory   {:.1}%",
                data.memory.percent()
            ))
            .size(14)
            .color(BLUE),
            Plot::draw_widget(
                vec![(BLUE, self.charts.memory.iter().copied().collect())],
                33,
                true
            ),
            divider(31.),
            text(if english() {
                format!(
                    "{} {}   {running} running   {threads} {}",
                    data.process_count,
                    if data.process_count == 1 {
                        "process"
                    } else {
                        "processes"
                    },
                    if threads == 1 { "thread" } else { "threads" }
                )
            } else {
                format!(
                    "{} 个进程　{running} 个运行中　{threads} 个线程",
                    data.process_count
                )
            })
            .color(INK)
            .size(14)
        ]
        .align_y(Alignment::Center)
        .spacing(12);
        let panel = column![
            container(top)
                .width(Fill)
                .center_y(44)
                .padding([0, 14])
                .style(|_| container::Style::default()
                    .background(surface(color!(0xfbfdff), color!(0xf1f6fa)))),
            line(),
            container(summary).width(Fill).padding([9, 15]),
            line(),
            container(self.tools(false)).width(Fill).padding([7, 15]),
            self.grid(false),
            line(),
            container(self.details())
                .width(Fill)
                .padding([9, 15])
                .style(|_| strip(FAINT))
        ]
        .width(Fill)
        .height(Fill);
        Some(card(
            panel,
            if self.expanded { f32::INFINITY } else { 1150. },
            true,
        ))
    }
}

fn stripe(index: usize) -> Color {
    if index.is_multiple_of(2) {
        Color::WHITE
    } else {
        FAINT
    }
}

fn card(body: Column<'_, Msg>, max: f32, tall: bool) -> View<'_> {
    let c = container(body)
        .padding(if tall { 1 } else { 12 })
        .width(Fill)
        .max_width(max)
        .style(|_| {
            strip(Color::WHITE).border(
                Border::default()
                    .rounded(5)
                    .color(color!(0xcedcec))
                    .width(1),
            )
        });
    if tall && max.is_finite() {
        c.height(Fill).max_height(695).into()
    } else {
        c.into()
    }
}

fn visible_rows(scroll: f32, height: f32, row_height: u16, count: usize) -> std::ops::Range<usize> {
    let h = f32::from(row_height);
    let visible = (height / h).ceil() as usize + 3;
    let top = ((scroll / h) as usize).min(count.saturating_sub(visible));
    top.saturating_sub(6)..(top + visible + 6).min(count)
}

#[cfg(test)]
mod tests {
    use super::visible_rows;

    #[test]
    fn ten_thousand_processes_only_build_visible_rows() {
        assert_eq!(visible_rows(0., 280., 28, 10000), 0..19);
        assert_eq!(visible_rows(28. * 500., 280., 28, 10000), 494..519);
        assert_eq!(visible_rows(300_000., 280., 28, 3), 0..3);
        assert_eq!(visible_rows(300_000., 280., 28, 10000).end, 10000);
    }
}

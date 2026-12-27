use super::model::{FIELDS, Field, NETWORK, STATES, Sort, bytes};
use super::{Monitor, Msg};
use iced::widget::{
    Column, Row, button, canvas, checkbox, column, container, mouse_area, pick_list, progress_bar,
    responsive, row, rule, scrollable, space, stack, text, text_input, tooltip,
};
use iced::{
    Alignment, Border, Color, Element, Fill, Font, Point, Rectangle, Renderer, Theme, color, font,
    mouse,
};

type View<'a> = Element<'a, Msg>;
const INK: Color = color!(0x193655);
const DIM: Color = color!(0x607896);
const BLUE: Color = color!(0x176adb);
const PALE: Color = color!(0xe7f2ff);
const GREEN: Color = color!(0x079574);
const AMBER: Color = color!(0xda6718);
const FAINT: Color = color!(0xf4f8fc);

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
    button(text(label).size(13).wrapping(text::Wrapping::None))
        .padding([5, 9])
        .on_press(msg)
        .style(|_, state| button::Style {
            text_color: BLUE,
            border: Border::default().rounded(5),
            ..cell_style(state, FAINT)
        })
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
            background: color!(0xecf2f8).into(),
            bar: tone.into(),
            border: Border::default().rounded(4),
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
        format!("{percent:.1}%")
    } else {
        "—".to_owned()
    };
    row![
        text(label).size(13).color(INK).width(37),
        stack![
            bar(percent, tone, 20),
            container(
                text(if loaded { detail } else { String::new() })
                    .size(12)
                    .color(INK)
            )
            .align_right(Fill)
            .center_y(20)
            .padding([0, 6]),
        ]
        .width(Fill),
        text(tag)
            .width(51)
            .size(13)
            .color(INK)
            .align_x(Alignment::End)
    ]
    .align_y(Alignment::Center)
    .into()
}

struct Plot {
    series: Vec<(Color, Vec<f64>)>,
    scale: f64,
}

impl Plot {
    fn draw_widget<'a>(series: Vec<(Color, Vec<f64>)>, height: u16, percent: bool) -> View<'a> {
        let peak = series
            .iter()
            .flat_map(|(_, line)| line.iter().copied())
            .fold(1.0_f64, f64::max);
        let scale = if percent { 100.0 } else { peak * 1.1 };
        canvas(Self { series, scale })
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
        let guide = canvas::Stroke::default()
            .with_width(0.7)
            .with_color(color!(0xd9e6f4));
        for i in 0..=4 {
            let y = 2.0 + h * i as f32 / 4.0;
            frame.stroke(
                &canvas::Path::line(Point::new(0., y), Point::new(bounds.width, y)),
                guide,
            );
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
                frame.fill(&shape(true), Color { a: 0.09, ..*color });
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

fn head<'a>(key: Field, label: &str, width: f32, sort: Sort, msg: Msg) -> button::Button<'a, Msg> {
    let selected = key == sort.field;
    let arrow = if !selected {
        ""
    } else if sort.descending {
        " ↓"
    } else {
        " ↑"
    };
    button(
        text(format!("{label}{arrow}"))
            .wrapping(text::Wrapping::None)
            .size(13)
            .color(if selected { BLUE } else { DIM }),
    )
    .height(29)
    .width(width)
    .padding([5, 7])
    .clip(true)
    .style(move |_, state| cell_style(state, if selected { PALE } else { color!(0xf0f5fa) }))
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
    pub fn sidebar(&self, host: &str, status: &str) -> View<'_> {
        let data = &self.live;
        let loaded = data.cores > 0;
        let minutes = data.uptime as u64 / 60;
        let uptime = if loaded {
            format!(
                "{} 天 {} 小时 {} 分",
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
        let state = match status {
            "已连接" => GREEN,
            "连接中" => AMBER,
            _ => DIM,
        };
        let mut body = column![
            row![
                title("系统监控"),
                space::horizontal(),
                text(format!("●  {status}")).color(state).size(13)
            ]
            .align_y(Alignment::Center),
            rule::horizontal(1),
            row![
                container(
                    text(if host.is_empty() {
                        "主机地址　—".into()
                    } else {
                        host.to_owned()
                    })
                    .size(15)
                    .font(face())
                    .wrapping(text::Wrapping::None)
                    .color(INK)
                )
                .clip(true)
                .width(Fill),
                button(text("复制").size(12))
                    .padding([3, 5])
                    .style(button::text)
                    .on_press_maybe((!host.is_empty()).then(|| Msg::Copy(host.to_owned()))),
            ]
            .align_y(Alignment::Center),
            status_line("运行时长", uptime),
            status_line("系统负载", load),
            meter(
                "CPU",
                data.cpu,
                format!("{} 核", data.cores),
                color!(0x82dcc2),
                loaded
            ),
            meter(
                "内存",
                data.memory.percent(),
                data.memory.label(),
                color!(0x9ac9fa),
                loaded
            ),
            meter(
                "交换",
                data.swap.percent(),
                data.swap.label(),
                color!(0xffd198),
                loaded
            ),
        ]
        .spacing(9)
        .width(Fill);
        if !self.error.is_empty() {
            body = body.push(text(&self.error).color(AMBER).size(12));
        }
        let mut top: Vec<_> = data.mini().iter().collect();
        top.sort_unstable_by(|a, b| a.compare(b, self.mini_sort));
        let mut mini = column![row![
            head(
                "command",
                "进程名",
                109.,
                self.mini_sort,
                Msg::MiniSort("command")
            )
            .width(Fill),
            head("cpu", "CPU", 65., self.mini_sort, Msg::MiniSort("cpu")),
            head("rss", "内存", 66., self.mini_sort, Msg::MiniSort("rss")),
        ]];
        for (i, p) in top.into_iter().take(5).enumerate() {
            let row = row![
                clip(&p.command, Fill, INK),
                clip(
                    format!("{:.1}%", p.cpu),
                    65,
                    if p.cpu > 75. { AMBER } else { INK }
                ),
                clip(bytes(p.rss as f64), 66, INK)
            ];
            mini = mini.push(line_button(
                row,
                stripe(i),
                Msg::Select(p.identity(data.boot)),
                24,
            ));
        }
        if !loaded {
            mini = mini.push(container(text("—").color(DIM)).center_x(Fill).center_y(72));
        }
        let process_count = if loaded {
            data.process_count.to_string()
        } else {
            "—".into()
        };
        body = body
            .push(rule::horizontal(1))
            .push(
                row![
                    title("进程"),
                    text(process_count).size(13).color(DIM),
                    space::horizontal(),
                    button(text("更多 ›").size(13))
                        .style(button::text)
                        .padding([3, 6])
                        .on_press_maybe(loaded.then_some(Msg::Manage))
                ]
                .align_y(Alignment::Center)
                .spacing(7),
            )
            .push(mini)
            .push(rule::horizontal(1));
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
        body = body
            .push(
                row![
                    title("网络速率"),
                    space::horizontal(),
                    pick_list(
                        data.nets.iter().map(|n| n.name.clone()).collect::<Vec<_>>(),
                        nic.map(|n| n.name.clone()),
                        Msg::Interface
                    )
                    .placeholder("—")
                    .width(128)
                    .padding([4, 6])
                    .text_size(12)
                ]
                .align_y(Alignment::Center),
            )
            .push(row![
                text(nic.map_or_else(|| "↓  —".into(), |n| format!("↓  {}/s", bytes(n.rx))))
                    .color(GREEN)
                    .size(13),
                space::horizontal(),
                text(nic.map_or_else(|| "↑  —".into(), |n| format!("↑  {}/s", bytes(n.tx))))
                    .color(AMBER)
                    .size(13),
            ])
            .push(Plot::draw_widget(vec![(GREEN, rx), (AMBER, tx)], 72, false))
            .push(status_line("SSH 延迟", latency))
            .push(Plot::draw_widget(
                vec![(BLUE, self.charts.latency.iter().copied().collect())],
                39,
                false,
            ))
            .push(rule::horizontal(1))
            .push(
                row![
                    title("磁盘占用"),
                    space::horizontal(),
                    text("已用 / 总量").size(12).color(DIM)
                ]
                .align_y(Alignment::Center),
            );
        if data.disks.is_empty() {
            body = body.push(container(text("—").color(DIM)).center_x(Fill).center_y(36));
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
                    .width(74),
                bar(percent, tone, 7),
                text(disk.label())
                    .size(12)
                    .width(100)
                    .align_x(Alignment::End),
            ]
            .spacing(6);
            body = body.push(
                tooltip(
                    line_button(line, Color::WHITE, Msg::Volume(disk.path.clone()), 22),
                    text(format!("{}   可用 {}", disk.path, bytes(disk.free as f64))).size(13),
                    tooltip::Position::Top,
                )
                .style(container::rounded_box),
            );
        }
        scrollable(body.padding([14, 15]))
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
            "网络接口"
        } else {
            "进程监控"
        };
        let tools = self.tools(network);
        column![
            container(
                row![title(heading), tools]
                    .spacing(12)
                    .align_y(Alignment::Center)
            )
            .width(Fill)
            .padding([6, 10]),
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
                text_input("搜索网卡", &self.network_query)
                    .on_input(Msg::NetFilter)
                    .size(13)
                    .padding([5, 8])
                    .width(Fill),
            );
        } else {
            tools = tools.push(
                text_input("进程、用户、PID 或备注", &table.query)
                    .on_input(Msg::Filter)
                    .size(13)
                    .padding([5, 8])
                    .width(Fill),
            );
            if self.managing {
                let selected = STATES
                    .iter()
                    .find(|&&(key, _)| key == table.state)
                    .map(|&(_, label)| label);
                tools = tools.push(
                    pick_list(
                        STATES.iter().map(|&(_, s)| s).collect::<Vec<_>>(),
                        selected,
                        Msg::State,
                    )
                    .text_size(13)
                    .padding([5, 7]),
                );
            }
        }
        let info = if self.paused() {
            "已暂停".into()
        } else if (!network && data.summary) || data.cores == 0 {
            "等待采集".into()
        } else {
            let n = if network {
                self.network_order.len()
            } else {
                table.order.len()
            };
            format!("{n} 项 · {} 秒", self.interval)
        };
        tools = tools.push(text(info).size(12).color(DIM));
        if !network {
            tools = tools.push(action("选择列", Msg::Columns(None)));
            if !self.managing {
                tools = tools.push(action("更多", Msg::Manage));
            }
        }
        tools
            .push(
                button(
                    text(if self.paused() {
                        "继续刷新"
                    } else {
                        "暂停刷新"
                    })
                    .size(13),
                )
                .style(button::text)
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
                NETWORK.to_vec()
            } else {
                table
                    .columns
                    .iter()
                    .filter_map(|field| FIELDS.iter().find(|(key, ..)| field == key).copied())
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
                    body =
                        body.push(container(text("暂无网络接口").color(DIM).size(13)).padding(14));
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
                let height = if self.managing { 31_u16 } else { 28_u16 };
                let n = table.order.len();
                let range = visible_rows(table.scroll, size.height, height, n);
                if n == 0 {
                    let empty = if !self.error.is_empty() {
                        &self.error
                    } else if data.summary {
                        "等待采集"
                    } else {
                        "没有匹配的进程"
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
                        let value = if key == "note" && p.note.is_empty() {
                            "＋ 备注".into()
                        } else {
                            p.cell(key)
                        };
                        line = line.push(clip(value, w, tone));
                    }
                    let bg = if self.managing && self.selected == Some(id) {
                        PALE
                    } else {
                        stripe(i)
                    };
                    body = body.push(line_button(line, bg, Msg::Select(id), height));
                }
                body = body.push(space::vertical().height(tail as f32 * height as f32));
            }
            let vertical = scrollable(body).width(width + 10.).height(Fill);
            let vertical = if network {
                vertical.on_scroll(|view| Msg::NetScroll(view.absolute_offset().y))
            } else {
                vertical.on_scroll(|view| Msg::Scroll(view.absolute_offset().y))
            };
            let table = column![
                container(headers)
                    .width(Fill)
                    .style(|_| strip(color!(0xf0f5fa))),
                vertical
            ]
            .width(width + 10.)
            .height(Fill);
            scrollable(table)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::default().spacing(1),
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
                title("选择显示的列"),
                space::horizontal(),
                action("恢复默认", Msg::Reset)
            ]
            .align_y(Alignment::Center),
            rule::horizontal(1),
        ]
        .spacing(12);
        if let Some(key) = field
            && cols.len() > 1
            && cols.contains(&key)
            && let Some(&(_, label, _)) = FIELDS.iter().find(|&&(name, _, _)| name == key)
        {
            body = body.push(
                button(text(format!("隐藏此列 · {label}")).size(13))
                    .style(button::text)
                    .on_press(Msg::Hide(key)),
            );
        }
        for chunk in FIELDS.chunks(3) {
            let mut line = Row::new().spacing(10);
            for &(key, label, _) in chunk {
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
            body.push(row![space::horizontal(), action("完成", Msg::Close)])
                .width(Fill),
            450.,
            false,
        )
    }

    fn details(&self) -> View<'_> {
        let Some(id) = self.selected else {
            return container(text("选择一个进程查看详情").color(DIM).size(13))
                .padding(8)
                .into();
        };
        let mut facts = Row::new().spacing(12).align_y(Alignment::Center);
        let p = self.current();
        if let Some(p) = p {
            facts = facts.push(text(&p.command).color(INK).font(face()).size(14))
                .push(text(format!("PID {}    父 PID {}    线程 {}    CPU {:.1}%    常驻内存 {}    虚拟内存 {}    已运行 {}",
                    p.pid,p.cell("ppid"),p.cell("threads"),p.cpu,p.cell("rss"),p.cell("vms"),p.cell("elapsed"))).color(INK).size(13));
        } else {
            let info = if self.frame().summary {
                "正在读取"
            } else {
                "已离开列表"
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
            "无命令行或无权限"
        } else {
            "正在读取…"
        };
        let valid = id.0 > 0 && id.1 > 0 && id.2 != u64::MAX;
        let saved = self.notes.get(&id).map_or("", String::as_str);
        let note = self.drafts.get(&id).map_or(saved, String::as_str);
        let editor = text_input(
            if valid {
                "进程用途"
            } else {
                "无法确认进程启动时间"
            },
            note,
        )
        .size(13)
        .padding([5, 7])
        .width(Fill);
        let editor = if valid {
            editor.on_input(Msg::Edit).on_submit(Msg::Save)
        } else {
            editor
        };
        let pending = self.writing.contains_key(&id);
        column![
            scrollable(facts).horizontal().width(Fill).height(27),
            row![
                text("命令行").size(13).color(DIM).width(52),
                scrollable(
                    text(args.unwrap_or(fallback))
                        .wrapping(text::Wrapping::None)
                        .color(INK)
                        .size(13)
                )
                .horizontal()
                .width(Fill)
                .height(28),
                button(text("复制").size(13))
                    .padding([5, 9])
                    .style(button::text)
                    .on_press_maybe(args.map(|s| Msg::Copy(s.to_owned())))
            ]
            .align_y(Alignment::Center)
            .spacing(5),
            row![
                text("备注").size(13).color(DIM).width(52),
                editor,
                text(format!("{} / 50", note.chars().count()))
                    .size(12)
                    .color(DIM),
                button(text(if pending { "保存中" } else { "保存" }).size(13))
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

    pub fn overlay(&self) -> Option<View<'_>> {
        if let Some(key) = self.chooser {
            return Some(self.choices(key));
        }
        if !self.managing {
            return None;
        }
        let data = self.frame();
        let running = data.processes.iter().filter(|p| p.state == "R").count();
        let threads = data
            .processes
            .iter()
            .map(|p| p.threads.unwrap_or_default())
            .fold(0, u64::saturating_add);
        let status = if !self.error.is_empty() {
            "采样失败"
        } else if self.paused() {
            "已暂停"
        } else if data.summary {
            "等待采集"
        } else {
            "实时"
        };
        let top = row![
            title("进程管理器"),
            clip(&self.key, Fill, DIM),
            text(status)
                .size(13)
                .color(if status == "实时" { GREEN } else { DIM }),
            action(if self.expanded { "还原" } else { "最大化" }, Msg::Expand),
            action("关闭", Msg::Close)
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let summary = row![
            text(format!("CPU   {:.1}%", data.cpu))
                .size(14)
                .color(GREEN),
            Plot::draw_widget(
                vec![(GREEN, self.charts.cpu.iter().copied().collect())],
                33,
                true
            ),
            text(format!("内存   {:.1}%", data.memory.percent()))
                .size(14)
                .color(BLUE),
            Plot::draw_widget(
                vec![(BLUE, self.charts.memory.iter().copied().collect())],
                33,
                true
            ),
            text(format!(
                "{} 个进程　{running} 个运行中　{threads} 个线程",
                data.process_count
            ))
            .color(INK)
            .size(14)
        ]
        .align_y(Alignment::Center)
        .spacing(12);
        let panel = column![
            top,
            rule::horizontal(1),
            summary,
            self.tools(false),
            self.grid(false),
            rule::horizontal(1),
            self.details()
        ]
        .width(Fill)
        .height(Fill)
        .spacing(9);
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
        .padding(15)
        .width(Fill)
        .max_width(max)
        .style(|_| {
            strip(Color::WHITE).border(
                Border::default()
                    .rounded(9)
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

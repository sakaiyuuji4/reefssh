//! Column widths and compact representations affect display only. Sorting,
//! clipboard data and command arguments use the original rows.
use super::*;
use crate::native::view::{bold, rail};
use iced::widget::{Row, column, tooltip};
use iced::{Border, Color, Font};

const BLUE: Color = color!(0x116bda);
const GREEN: Color = color!(0x008465);
const DIM: Color = color!(0x607791);
const INK: Color = color!(0x213a56);
const LINE: Color = color!(0xd7e4f1);
const RED: Color = color!(0xc14a44);
type Cell<'a> = Element<'a, Event>;

fn pill(tint: Color) -> container::Style {
    container::Style::default()
        .background(tint.scale_alpha(0.09))
        .border(Border::default().rounded(5.))
}

pub(super) fn hint<'a>(content: impl Into<Cell<'a>>, full: impl Into<String>) -> Cell<'a> {
    tooltip(
        content,
        container(
            text(full.into())
                .size(12)
                .color(Color::WHITE)
                .wrapping(text::Wrapping::Glyph),
        )
        .max_width(420)
        .max_height(170)
        .clip(true),
        tooltip::Position::Top,
    )
    .style(|_| {
        container::Style::default()
            .background(color!(0x1f354d))
            .border(Border::default().rounded(5.))
    })
    .delay(std::time::Duration::from_millis(340))
    .gap(4)
    .padding(7)
    .snap_within_viewport(true)
    .into()
}

pub(super) fn elide(raw: &str, width: f32) -> String {
    let mut room = width;
    for (i, c) in raw.char_indices() {
        room -= match c {
            'i' | 'l' | 'I' | ' ' | '.' | ',' | ':' | '-' | '/' => 4.6,
            'm' | 'W' | 'M' => 11.,
            'A'..='Z' => 9.3,
            c if c.is_ascii() => 7.55,
            _ => 13.5,
        };
        if room < 0. || c.is_control() {
            let mut text = &raw[..i];
            if room < 0. {
                text = text.trim_end_matches([' ', '.']);
                let mut it = text.chars();
                it.next_back();
                it.next_back();
                text = it.as_str();
            }
            return format!("{text}…");
        }
    }
    raw.to_owned()
}

fn compact(raw: &str, format: &str, width: f32) -> String {
    match format {
        "ports" => {
            let mut ports = raw.split(',').map(str::trim);
            let first = ports
                .next()
                .unwrap_or_default()
                .trim_start_matches("0.0.0.0:")
                .replace("->", " → ");
            let count = ports.count();
            if count > 0 {
                return format!("{}  +{count}", elide(&first, width - 30.));
            }
            elide(&first, width)
        }
        "image" if raw.contains("@sha256:") => {
            let name = raw.split_once("@sha256:").unwrap().0;
            if elide(name, width) != name {
                elide(name.rsplit('/').next().unwrap_or(name), width)
            } else {
                name.to_string()
            }
        }
        "process" if raw.contains('、') => {
            let mut names = raw.split('、');
            let first = names.next().unwrap_or_default();
            format!("{}  +{}", elide(first, width - 36.), names.count())
        }
        _ => elide(raw, width),
    }
}

fn text_cell<'a>(
    value: &Value,
    col: &Column,
    width: f32,
    small: bool,
    idx: usize,
    generation: u64,
) -> Cell<'a> {
    let raw = format_cell(col, value);
    let fmt = col.format.as_str();
    let tint = match (fmt, value.as_str().unwrap_or_default()) {
        ("status", "running" | "online") | ("rule", "single" | "range") => GREEN,
        ("status", "dead" | "errored") => RED,
        ("status", "paused" | "restarting" | "launching" | "stopping") => color!(0xb16a04),
        ("status", _) if value == true => GREEN,
        ("rule", "protected") => BLUE,
        ("status" | "secondary" | "rule", _) => DIM,
        ("rate", _) if value.as_f64().is_some_and(|v| v > 0.) => {
            if col.key == "tx" {
                color!(0xc7650b)
            } else {
                GREEN
            }
        }
        _ if raw == "—" => color!(0x93a7ba),
        _ => INK,
    };
    let cell: Cell<'a> = if fmt == "shortId" && !value.is_null() {
        let id: String = raw.chars().take(12).collect();
        let copy = button(
            row![
                text(id).font(Font::MONOSPACE).size(12).color(DIM),
                icon("Copy", 12, DIM)
            ]
            .align_y(Alignment::Center)
            .spacing(5),
        )
        .padding([1, 0])
        .style(button::text)
        .on_press(Event::CopyId(idx, generation));
        hint(
            copy,
            format!("{}  ·  {}", tr("复制完整 ID", "Copy full ID"), raw),
        )
    } else if fmt == "status" && raw != "—" {
        let label = elide(&raw, width - 23.);
        let badge = container(
            row![
                container(space())
                    .width(6)
                    .height(6)
                    .style(move |_| container::Style::default()
                        .background(tint)
                        .border(Border::default().rounded(4.))),
                text(label.clone()).size(12).color(tint)
            ]
            .align_y(Alignment::Center)
            .spacing(5),
        )
        .padding([3, 6])
        .style(move |_| pill(tint));
        if label != raw {
            hint(badge, raw)
        } else {
            badge.into()
        }
    } else {
        let label = compact(&raw, fmt, width);
        let mut field = text(label.clone())
            .size(if small { 12 } else { 13 })
            .color(tint)
            .wrapping(text::Wrapping::None);
        if fmt == "primary" {
            field = field.font(bold());
        }
        if label != raw {
            hint(field, raw)
        } else {
            field.into()
        }
    };
    container(cell).width(width).clip(true).into()
}

fn tool_button<'a>(
    title: &'a str,
    glyph: &'static str,
    tint: Color,
    small: bool,
    event: Option<Event>,
) -> Cell<'a> {
    let tint = if event.is_none() {
        color!(0xa5b3c1)
    } else {
        tint
    };
    let mut content = row![icon(glyph, 14, tint)]
        .spacing(4)
        .align_y(Alignment::Center);
    if !small {
        content = content.push(
            text(title)
                .size(12)
                .color(tint)
                .wrapping(text::Wrapping::None),
        );
    }
    let b = button(content)
        .padding([5, 6])
        .style(move |_, state| {
            let mut s = button::Style {
                border: Border::default().rounded(4.),
                ..Default::default()
            };
            if matches!(state, button::Status::Hovered | button::Status::Pressed) {
                s.background = Some(tint.scale_alpha(0.1).into());
            }
            s
        })
        .on_press_maybe(event);
    if small { hint(b, title) } else { b.into() }
}

fn pick(_: &iced::Theme, _: pick_list::Status) -> pick_list::Style {
    pick_list::Style {
        background: Color::WHITE.into(),
        text_color: INK,
        placeholder_color: DIM,
        handle_color: DIM,
        border: Border::default().width(1).rounded(4.).color(LINE),
    }
}

impl Board {
    fn toolbar<'a>(&'a self, p: &'a Panel, width: f32) -> Cell<'a> {
        let v = &p.view;
        let busy = self.loading();
        let idle = !busy && self.sampling.is_none();
        let mut tools = Row::new().align_y(Alignment::Center).spacing(9);
        let compact = width < 800.;
        let glyph = if !v.summary.is_empty() {
            "ShieldCheck"
        } else if !v.live_logs.is_empty() {
            "Layers"
        } else {
            "Box"
        };
        if !compact {
            tools = tools.push(
                row![
                    icon(glyph, 17, BLUE),
                    text(&p.title).font(bold()).size(14).color(INK)
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        if !v.selector.is_empty() {
            let choices: Vec<_> = self.header[&v.choices]
                .as_array()
                .into_iter()
                .flatten()
                .map(scalar)
                .collect();
            if !choices.is_empty() || busy {
                tools = tools.push(
                    pick_list(
                        choices,
                        self.header[&v.selector].as_str().map(str::to_owned),
                        Event::Scope,
                    )
                    .placeholder("—")
                    .style(pick)
                    .text_size(13)
                    .padding([5, 8]),
                );
            }
        }
        let search = text_input(tr("搜索", "Search"), &self.query)
            .on_input(Event::Query)
            .size(13)
            .padding([5, 9])
            .style(input_style)
            .width(if compact {
                114.
            } else {
                (width * 0.19).min(248.)
            });
        tools = tools.push(search);
        if !v.filters.is_empty() {
            if v.filters.len() <= 2 && width > 740. {
                let mut choices = row![].spacing(2);
                let counts = self.filter_counts.get_or_init(|| {
                    std::iter::once(self.rows.len())
                        .chain(
                            v.filters
                                .iter()
                                .map(|f| self.rows.iter().filter(|r| matches(f, r)).count()),
                        )
                        .collect()
                });
                for (opt, count) in std::iter::once(None)
                    .chain(v.filters.iter().map(Some))
                    .zip(counts)
                {
                    let key = opt.map_or("", |f| &f.title);
                    let title = if key.is_empty() {
                        tr("全部", "All")
                    } else {
                        key
                    };
                    let selected = self.filter == key;
                    choices = choices.push(
                        button(text(format!("{title}  {count}")).size(12))
                            .padding([5, 10])
                            .style(move |_, s| button::Style {
                                text_color: if selected { BLUE } else { DIM },
                                border: Border::default().rounded(4.),
                                background: if selected || s == button::Status::Hovered {
                                    Some(color!(0xe5f1ff).into())
                                } else {
                                    None
                                },
                                ..Default::default()
                            })
                            .on_press(Event::Filter(key.to_owned())),
                    );
                }
                tools = tools.push(choices);
            } else {
                let mut options = vec![FilterChoice::All];
                options.extend(
                    v.filters
                        .iter()
                        .map(|f| FilterChoice::Plugin(f.title.clone())),
                );
                let choice = if self.filter.is_empty() {
                    FilterChoice::All
                } else {
                    FilterChoice::Plugin(self.filter.clone())
                };
                tools = tools.push(
                    pick_list(options, Some(choice), |item| {
                        Event::Filter(match item {
                            FilterChoice::All => String::new(),
                            FilterChoice::Plugin(s) => s,
                        })
                    })
                    .style(pick)
                    .text_size(13)
                    .padding([5, 7]),
                );
            }
        }
        let mut other = Row::new().align_y(Alignment::Center).spacing(8);
        if busy && !compact && self.sampling.is_none() {
            other = other.push(text(tr("读取中…", "Loading…")).size(12).color(DIM));
        }
        let mut refresh = row![icon("RefreshCw", 14, if idle { BLUE } else { DIM })]
            .spacing(5)
            .align_y(Alignment::Center);
        if !compact {
            refresh = refresh.push(text(tr("刷新", "Refresh")).size(13));
        }
        other = other.push(
            button(refresh)
                .padding([5, 8])
                .style(secondary_style)
                .on_press_maybe(idle.then_some(Event::Refresh)),
        );
        for (i, c) in v.commands.iter().enumerate().filter(|(_, c)| !c.row) {
            if self.sampling == Some(i) {
                other = other.push(bar(tr("停止监控", "Stop monitoring"), Event::Stop, true));
            } else {
                let ok = idle && self.error.is_empty() && self.attempted;
                let event = Event::Run(i, None, self.generation);
                other = other.push(if c.fields.is_empty() {
                    line(&c.title, event, ok)
                } else {
                    bar(&c.title, event, ok)
                });
            }
        }
        let bar = row![tools, space().width(Fill), other]
            .spacing(8)
            .padding([7, 10])
            .align_y(Alignment::Center)
            .width(Fill);
        container(bar).clip(true).width(Fill).into()
    }

    fn stats<'a>(&'a self, v: &'a View, width: f32) -> Cell<'a> {
        let mut line = Row::new().spacing(10).align_y(Alignment::Center);
        for (i, col) in v.summary.iter().enumerate() {
            let value = &self.header[&col.key];
            if let Some(items) = value.as_array() {
                let active = self.summary == Some(i);
                let tone = if active { BLUE } else { DIM };
                line = line.push(
                    button(
                        row![
                            text(format!("{}  {}", col.title, items.len()))
                                .size(12)
                                .color(tone),
                            icon(
                                if active {
                                    "ChevronDown"
                                } else {
                                    "ChevronRight"
                                },
                                12,
                                tone
                            )
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Event::Summary(i))
                    .style(button::text)
                    .padding([4, 2]),
                );
            } else if let Some(note) = value.as_str() {
                let brief = elide(note, (width - 230.).max(60.));
                line = line.push(hint(
                    container(
                        text(brief)
                            .color(DIM)
                            .size(12)
                            .wrapping(text::Wrapping::None),
                    )
                    .clip(true)
                    .width(Fill),
                    note,
                ));
            } else if self.loading() {
                line = line.push(text(format!("{}  —", col.title)).size(12).color(DIM));
            }
        }
        let mut stats = column![line].width(Fill).padding([3, 10]);
        if let Some(items) = self
            .summary
            .and_then(|i| v.summary.get(i))
            .and_then(|col| self.header[&col.key].as_array())
        {
            let full = if items.is_empty() {
                tr("暂无记录", "No records").to_string()
            } else {
                items.iter().map(scalar).collect::<Vec<_>>().join("    ")
            };
            stats = stats.push(
                scrollable(
                    text(full)
                        .size(12)
                        .color(INK)
                        .wrapping(text::Wrapping::WordOrGlyph),
                )
                .style(rails)
                .width(Fill)
                .height(55),
            );
        }
        container(stats)
            .width(Fill)
            .clip(true)
            .style(|_| container::background(color!(0xf7faff)))
            .into()
    }

    pub(super) fn grid<'a>(
        &'a self,
        p: &'a Panel,
        ids: &[usize],
        page: usize,
        width: f32,
    ) -> Cell<'a> {
        let v = &p.view;
        let enabled = self.error.is_empty() && self.pending.is_none() && self.sampling.is_none();
        let mut body = column![self.toolbar(p, width)];
        if !self.error.is_empty() || !self.notice.is_empty() {
            let (msg, tint) = if self.error.is_empty() {
                (&self.notice, GREEN)
            } else {
                (&self.error, RED)
            };
            body = body.push(container(text(msg).size(13).color(tint)).padding([3, 10]));
        }
        if !v.summary.is_empty() && (self.loading() || !self.header.is_null()) {
            body = body.push(self.stats(v, width));
        }

        let find = |kind: &str| v.columns.iter().find(|col| col.format == kind);
        let stack = width < 965.
            && find("primary").is_some()
            && find("shortId").is_some()
            && find("image").is_some();
        let small = width < 850.;
        let compact_ports = small && find("process").is_some() && !v.summary.is_empty();
        let actions = if compact_ports {
            46.
        } else if v.commands.iter().any(|c| c.result == "terminal") {
            if small { 122. } else { 274. }
        } else if v.commands.iter().filter(|c| c.row).count() <= 2 {
            84.
        } else if small {
            if !v.live_logs.is_empty() { 126. } else { 100. }
        } else if !v.live_logs.is_empty() {
            276.
        } else {
            210.
        };
        let mut specs = Vec::new();
        let mut fixed = actions + 10.;
        let mut flex = 0.;
        for col in &v.columns {
            let fmt = col.format.as_str();
            if stack && matches!(fmt, "shortId" | "secondary") {
                continue;
            }
            let exact = matches!(fmt, "status" | "shortId" | "bytes")
                || (compact_ports && fmt != "process");
            let desired = if compact_ports {
                match fmt {
                    "integer" => 56.,
                    "rule" => 83.,
                    "status" => 80.,
                    "process" => 104.,
                    "rate" => 91.,
                    _ => 54.,
                }
            } else {
                col.width as f32
            };
            if exact {
                fixed += desired;
            } else {
                flex += desired;
            }
            specs.push((col, desired, exact));
        }
        let min_scale = if stack {
            0.69
        } else if !v.live_logs.is_empty() {
            0.76
        } else {
            0.82
        };
        let scale = ((width - fixed - 1.) / flex.max(1.)).max(min_scale);
        let mut cols = vec![];
        let mut total = actions;
        let mut heading = Row::new().align_y(Alignment::Center);
        for (col, desired, exact) in specs {
            let w = (if exact { desired } else { desired * scale })
                .floor()
                .max(36.);
            cols.push((col, w));
            total += w;
            let active = col.key == self.sort;
            let suffix = if !active {
                ""
            } else if self.descending {
                " ↓"
            } else {
                " ↑"
            };
            let label = text(format!("{}{suffix}", col.title))
                .size(12)
                .wrapping(text::Wrapping::None);
            let btn = button(label)
                .padding([6, 9])
                .width(w)
                .height(29)
                .on_press(Event::Sort(col.key.clone()))
                .style(move |_, s| button::Style {
                    text_color: if active { BLUE } else { color!(0x46617f) },
                    background: (active || s == button::Status::Hovered)
                        .then(|| color!(0xe1eeff).into()),
                    ..Default::default()
                });
            heading = heading.push(container(btn).clip(true).width(w));
        }
        heading = heading.push(
            container(text(tr("操作", "Actions")).size(12).color(DIM))
                .padding([6, 9])
                .width(actions),
        );
        let mut rows = column![].width(total);
        for (order, &index) in ids.iter().skip(page * PAGE).take(PAGE).enumerate() {
            let item = &self.rows[index];
            let mut fields = Row::new().align_y(Alignment::Center);
            for &(col, w) in &cols {
                let cell = |c: &Column, small| {
                    text_cell(&item[&c.key], c, w - 16., small, index, self.generation)
                };
                let extra = match (stack, col.format.as_str()) {
                    (true, "primary") => find("shortId"),
                    (true, "image") => find("secondary"),
                    _ => None,
                };
                let mut block = column![cell(col, false)].spacing(1);
                if let Some(c) = extra {
                    block = block.push(cell(c, true));
                }
                fields = fields.push(container(block).padding([0, 8]).width(w).clip(true));
            }
            let mut buttons = Row::new().align_y(Alignment::Center).spacing(2);
            let mut context = None;
            for (i, c) in v
                .commands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.row && available(c, item))
            {
                let event = enabled.then_some(Event::Run(i, Some(index), self.generation));
                if c.right_click {
                    context = event.clone();
                }
                let (glyph, color) = match c.action.as_str() {
                    "stop" => ("Square", RED),
                    "start" => ("Play", GREEN),
                    "restart" => ("RotateCw", BLUE),
                    "logs" => ("FileText", BLUE),
                    "terminal" => ("SquareTerminal", BLUE),
                    "open" => ("Plus", BLUE),
                    "remove" | "close" => ("X", RED),
                    _ => ("ChevronRight", BLUE),
                };
                let title = if c.result == "terminal" {
                    tr("终端", "Terminal")
                } else {
                    &c.title
                };
                buttons = buttons.push(tool_button(title, glyph, color, small, event));
            }
            for (i, log) in v.live_logs.iter().enumerate() {
                let event = (enabled && remote_path(item, &log.key).is_some())
                    .then_some(Event::Log(index, i, self.generation));
                if context.is_none() {
                    context = event.clone();
                }
                buttons = buttons.push(tool_button(
                    &log.title,
                    if i == 0 { "FileText" } else { "CircleAlert" },
                    if i == 0 { BLUE } else { color!(0xae5f14) },
                    small,
                    event,
                ));
            }
            fields = fields.push(container(buttons).padding([0, 3]).width(actions).clip(true));
            let bg = if order % 2 == 0 {
                Color::WHITE
            } else {
                color!(0xf6f9fd)
            };
            let block = container(fields)
                .width(total)
                .height(if stack { 46 } else { 35 })
                .align_y(Alignment::Center)
                .clip(true)
                .style(move |_| container::background(bg));
            rows = if let Some(e) = context {
                rows.push(mouse_area(block).on_right_press(e))
            } else {
                rows.push(block)
            };
        }
        if ids.is_empty() && !self.loading() && self.error.is_empty() {
            rows = rows.push(
                container(text(tr("暂无记录", "No records")).size(13).color(DIM))
                    .padding(14)
                    .center_x(Fill),
            );
        }
        let stripe = || {
            container(space())
                .width(Fill)
                .height(1)
                .style(|_| container::background(LINE))
        };
        let table = column![
            stripe(),
            container(heading)
                .width(Fill)
                .style(|_| container::background(color!(0xeff5fb))),
            stripe(),
            scrollable(rows)
                .height(Fill)
                .width(Fill)
                .direction(scrollable::Direction::Vertical(rail()))
                .style(rails)
        ]
        .width(total + 10.)
        .height(Fill);
        body.push(
            scrollable(table)
                .height(Fill)
                .width(Fill)
                .style(rails)
                .direction(scrollable::Direction::Horizontal(rail())),
        )
        .height(Fill)
        .width(Fill)
        .into()
    }
}

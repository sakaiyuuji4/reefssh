use super::*;
use crate::components::Column;
use crate::native::{
    icons::icon,
    view::{input_style, primary_style, rails, secondary_style},
};
use iced::widget::{
    button, column, container, mouse_area, pick_list, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Element, Fill, color};
use serde_json::Value;
use std::cmp::Ordering;

pub(super) const TEXT_PAGE: usize = 120;

#[derive(Clone, Debug, Eq, PartialEq)]
enum FilterChoice {
    All,
    Plugin(String),
}

impl std::fmt::Display for FilterChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::All => tr("全部", "All"),
            Self::Plugin(title) => title.as_str(),
        })
    }
}

fn both() -> scrollable::Direction {
    scrollable::Direction::Both {
        vertical: Default::default(),
        horizontal: Default::default(),
    }
}
fn line(label: impl Into<String>, msg: Event, enabled: bool) -> Element<'static, Event> {
    button(text(label.into()).size(13))
        .padding([4, 7])
        .style(secondary_style)
        .on_press_maybe(enabled.then_some(msg))
        .into()
}
fn bar(label: impl Into<String>, msg: Event, enabled: bool) -> Element<'static, Event> {
    button(text(label.into()).size(13))
        .padding([5, 9])
        .style(primary_style)
        .on_press_maybe(enabled.then_some(msg))
        .into()
}

fn format_cell(col: &Column, v: &Value) -> String {
    let raw = scalar(v);
    if let Some(label) = col.values.get(&raw) {
        return label.clone();
    }
    if raw.is_empty() {
        return "—".into();
    }
    match (col.format.as_str(), v.as_f64()) {
        ("percent", Some(n)) => format!("{n:.1}%"),
        ("time", Some(n)) => {
            let seconds = n.max(0.) as u64;
            format!(
                "{}{} {:02}:{:02}",
                seconds / 86400,
                tr("天", "d"),
                (seconds / 3600) % 24,
                (seconds / 60) % 60
            )
        }
        ("bytes" | "rate", Some(mut n)) => {
            let mut unit = "B";
            for u in ["KiB", "MiB", "GiB", "TiB"] {
                if n < 1024. {
                    break;
                }
                n /= 1024.;
                unit = u;
            }
            let suffix = if col.format == "rate" { "/s" } else { "" };
            if unit == "B" {
                format!("{n:.0} {unit}{suffix}")
            } else {
                format!("{n:.1} {unit}{suffix}")
            }
        }
        _ => raw,
    }
}

fn pager(index: usize, len: usize, action: fn(usize) -> Event) -> Element<'static, Event> {
    row![
        line(
            tr("上一页", "Previous"),
            action(index.saturating_sub(1)),
            index > 0
        ),
        text(format!("{} / {}", index + 1, len))
            .size(12)
            .color(color!(0x657d95)),
        line(tr("下一页", "Next"), action(index + 1), index + 1 < len)
    ]
    .spacing(3)
    .align_y(Alignment::Center)
    .into()
}

impl Plugins {
    pub fn picker(&self) -> Element<'_, Msg> {
        let mut body = column![
            row![
                icon("LayoutGrid", 16, color!(0x126cda)),
                text(tr("添加组件", "Add component"))
                    .size(15)
                    .color(color!(0x142e49))
            ]
            .spacing(7)
            .align_y(Alignment::Center),
            container(space())
                .height(1)
                .width(Fill)
                .style(|_| container::Style::default().background(color!(0xd9e4ef)))
        ]
        .spacing(8);
        if self.restart {
            return container(
                body.push(text(tr("重启应用后生效", "Restart ReefSSH to apply changes.")).size(13)),
            )
            .width(Fill)
            .padding(12)
            .into();
        }
        if self.catalog.is_empty() {
            body = body.push(
                text(tr("未加载插件", "No plugins loaded"))
                    .size(13)
                    .color(color!(0x627c99)),
            );
        }
        for (key, p) in &self.catalog {
            let enabled = self.enabled.contains(key);
            let open = if enabled {
                Msg::Select(key.clone())
            } else {
                Msg::Enable(key.clone())
            };
            let action = if enabled {
                Msg::Remove(key.clone())
            } else {
                Msg::Enable(key.clone())
            };
            body = body.push(
                row![
                    button(
                        column![
                            text(&p.name).size(14),
                            text(&p.title).size(12).color(color!(0x637b94))
                        ]
                        .spacing(2)
                    )
                    .style(button::text)
                    .on_press(open)
                    .width(Fill)
                    .padding([4, 3]),
                    button(
                        text(if enabled {
                            tr("移除", "Remove")
                        } else {
                            tr("添加", "Add")
                        })
                        .size(13)
                    )
                    .style(secondary_style)
                    .on_press(action)
                ]
                .align_y(Alignment::Center),
            );
        }
        let mut tools = row![
            button(
                row![
                    icon("FolderOpen", 16, color!(0x126cda)),
                    text(tr("选择插件目录", "Choose plugin folder")).size(13)
                ]
                .spacing(5)
                .align_y(Alignment::Center)
            )
            .style(secondary_style)
            .on_press(Msg::Choose)
        ]
        .spacing(8);
        if !self.directory.is_empty() {
            tools = tools.push(
                button(text(tr("断开目录", "Disconnect")).size(13))
                    .style(secondary_style)
                    .on_press(Msg::Disconnect),
            );
        }
        container(
            scrollable(body.push(tools).padding([11, 14]))
                .style(rails)
                .height(116. + (self.catalog.len().min(5) as f32 * 54.)),
        )
        .width(Fill)
        .into()
    }

    pub fn view(&self, id: u64, pane: &str) -> Element<'_, Msg> {
        let Some(p) = self.catalog.get(pane) else {
            return text(tr("组件未加载", "Plugin not loaded")).into();
        };
        let Some(b) = self.sessions.get(&id).and_then(|s| s.get(pane)) else {
            return text(tr("正在读取…", "Loading…")).into();
        };
        let host = self.hosts.get(&id).map_or("", |(s, _)| s.as_str());
        let key = pane.to_owned();
        let content = if let Some(e) = &b.editor {
            b.edit(p, e, host)
        } else {
            b.overview(p)
        };
        content.map(move |e| Msg::Local(id, key.clone(), e))
    }
}

impl Board {
    fn overview<'a>(&'a self, p: &'a Panel) -> Element<'a, Event> {
        let v = &p.view;
        let idle = self.pending.is_none() && self.sampling.is_none();
        let mut tools = row![
            text(format!("{} · {}", p.name, p.title))
                .size(14)
                .color(color!(0x193c65))
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        if !v.selector.is_empty() {
            let options: Vec<_> = self.header[&v.choices]
                .as_array()
                .into_iter()
                .flatten()
                .map(scalar)
                .collect();
            if !options.is_empty() {
                tools = tools.push(
                    pick_list(
                        options,
                        Some(scalar(&self.header[&v.selector])),
                        Event::Scope,
                    )
                    .text_size(13)
                    .padding(4),
                );
            }
        }
        if v.reader.is_empty() {
            tools = tools.push(
                text_input(tr("搜索", "Search"), &self.query)
                    .on_input(Event::Query)
                    .width(138)
                    .size(13)
                    .padding(5),
            );
            if !v.filters.is_empty() {
                let mut labels = vec![FilterChoice::All];
                labels.extend(
                    v.filters
                        .iter()
                        .map(|f| FilterChoice::Plugin(f.title.clone())),
                );
                let selected = if self.filter.is_empty() {
                    FilterChoice::All
                } else {
                    FilterChoice::Plugin(self.filter.clone())
                };
                tools = tools.push(
                    pick_list(labels, Some(selected), |item| {
                        Event::Filter(match item {
                            FilterChoice::All => String::new(),
                            FilterChoice::Plugin(value) => value,
                        })
                    })
                    .text_size(13)
                    .padding(4),
                );
            }
        }
        tools = tools.push(line(tr("刷新", "Refresh"), Event::Refresh, idle));
        for (i, c) in v.commands.iter().enumerate().filter(|(_, c)| !c.row) {
            if self.sampling == Some(i) {
                tools = tools.push(bar(tr("停止监控", "Stop monitoring"), Event::Stop, true));
            } else {
                let enabled = idle && self.error.is_empty() && self.attempted;
                let e = Event::Run(i, None, self.generation);
                tools = tools.push(if c.fields.is_empty() {
                    line(&c.title, e, enabled)
                } else {
                    bar(&c.title, e, enabled)
                });
            }
        }
        if self.pending.is_some() {
            tools = tools.push(
                text(tr("读取中…", "Loading…"))
                    .size(12)
                    .color(color!(0x728599)),
            );
        }
        let mut form = column![
            scrollable(tools).direction(scrollable::Direction::Horizontal(Default::default()))
        ]
        .spacing(4);
        if !self.error.is_empty() {
            form = form.push(text(&self.error).size(13).color(color!(0xb7342b)));
        } else if !self.notice.is_empty() {
            form = form.push(text(&self.notice).size(13).color(color!(0x00866f)));
        }
        if !v.summary.is_empty() {
            let summary = v
                .summary
                .iter()
                .map(|col| {
                    format!(
                        "{}   {}",
                        col.title,
                        format_cell(col, &self.header[&col.key])
                    )
                })
                .collect::<Vec<_>>()
                .join("      ");
            form = form.push(
                scrollable(text(summary).size(12).color(color!(0x5d7287)))
                    .direction(scrollable::Direction::Horizontal(Default::default())),
            );
        }
        if !v.reader.is_empty() {
            let mut files = column![].spacing(4);
            for (index, item) in self.rows.iter().enumerate() {
                let name = scalar(&item["name"]);
                let short = name.rsplit('/').next().unwrap_or_default();
                let title = if item["main"] == true {
                    format!("{} · {short}", tr("主配置", "Main config"))
                } else {
                    short.to_owned()
                };
                let selected = index == self.selected;
                files = files.push(
                    button(text(title).size(13))
                        .on_press(Event::Select(index))
                        .width(Fill)
                        .style(move |theme, status| {
                            if selected {
                                button::primary(theme, status)
                            } else {
                                button::subtle(theme, status)
                            }
                        }),
                );
            }
            if let Some(item) = self.rows.get(self.selected) {
                let path = scalar(&item["name"]);
                let content = item[&v.reader].as_str().unwrap_or_default();
                let title = row![
                    text(path).size(13).width(Fill),
                    line(tr("复制", "Copy"), Event::Copy, true)
                ]
                .align_y(Alignment::Center);
                form = form.push(
                    row![
                        scrollable(files).width(205).height(Fill),
                        column![title, read(content, self.page, false)]
                            .spacing(4)
                            .width(Fill)
                            .height(Fill)
                    ]
                    .spacing(12)
                    .height(Fill),
                );
            }
        } else {
            form = form.push(self.table(p));
        }
        form.width(Fill).height(Fill).padding([6, 10]).into()
    }
    fn table<'a>(&'a self, p: &'a Panel) -> Element<'a, Event> {
        let v = &p.view;
        let query = self.query.trim().to_lowercase();
        let filter = v.filters.iter().find(|f| f.title == self.filter);
        let mut ids: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                filter.is_none_or(|f| matches(f, r))
                    && (query.is_empty()
                        || v.columns.iter().any(|col| {
                            format_cell(col, &r[&col.key])
                                .to_lowercase()
                                .contains(&query)
                        }))
            })
            .map(|(i, _)| i)
            .collect();
        if let Some(col) = v.columns.iter().find(|c| c.key == self.sort) {
            ids.sort_by(|a, b| {
                let x = &self.rows[*a][&col.key];
                let y = &self.rows[*b][&col.key];
                let ordering = if col.format == "integer" {
                    scalar(x)
                        .parse::<u64>()
                        .ok()
                        .cmp(&scalar(y).parse::<u64>().ok())
                } else if let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) {
                    x.partial_cmp(&y).unwrap_or(Ordering::Equal)
                } else {
                    scalar(x).cmp(&scalar(y))
                };
                if self.descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            });
        }
        let pages = ids.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages - 1);
        let enabled = self.error.is_empty() && self.pending.is_none() && self.sampling.is_none();
        let mut heading = row![].spacing(4).align_y(Alignment::Center);
        for col in &v.columns {
            let suffix = if self.sort != col.key {
                ""
            } else if self.descending {
                " ↓"
            } else {
                " ↑"
            };
            heading = heading.push(
                button(text(format!("{}{suffix}", col.title)).size(13))
                    .style(button::text)
                    .padding([5, 3])
                    .width(f32::from(col.width))
                    .on_press(Event::Sort(col.key.clone())),
            );
        }
        heading = heading.push(text(tr("操作", "Actions")).size(13).width(207));
        let mut table = column![
            container(heading)
                .padding([2, 4])
                .style(|_| container::background(color!(0xeef5fd)))
        ]
        .spacing(1);
        for (order, &index) in ids.iter().skip(page * PAGE).take(PAGE).enumerate() {
            let item = &self.rows[index];
            let mut fields = row![].spacing(4).align_y(Alignment::Center);
            for col in &v.columns {
                let val = format_cell(col, &item[&col.key]);
                fields = fields.push(
                    container(text(val).size(13))
                        .padding([3, 3])
                        .width(f32::from(col.width)),
                );
            }
            let mut actions = row![].spacing(2).align_y(Alignment::Center);
            let mut context = None;
            for (i, c) in v
                .commands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.row && available(c, item))
            {
                let event = Event::Run(i, Some(index), self.generation);
                if c.right_click && enabled {
                    context = Some(event.clone());
                }
                actions = actions.push(line(&c.title, event, enabled));
            }
            fields = fields.push(actions.width(207));
            let bg = if order % 2 == 0 {
                color!(0xffffff)
            } else {
                color!(0xf6f9fc)
            };
            let block = container(fields)
                .padding([3, 4])
                .style(move |_| container::background(bg));
            table = if let Some(event) = context {
                table.push(mouse_area(block).on_right_press(event))
            } else {
                table.push(block)
            };
        }
        if ids.is_empty() && self.pending.is_none() {
            table = table.push(text(tr("暂无记录", "No records")).size(13));
        }
        let mut result = column![
            scrollable(table)
                .style(rails)
                .direction(both())
                .height(Fill)
                .width(Fill)
        ];
        if pages > 1 {
            result = result.push(
                row![
                    text(if english() {
                        format!(
                            "{} {}",
                            ids.len(),
                            if ids.len() == 1 { "item" } else { "items" }
                        )
                    } else {
                        format!("共 {} 项", ids.len())
                    })
                    .size(12),
                    space().width(Fill),
                    pager(page, pages, Event::Page)
                ]
                .align_y(Alignment::Center),
            );
        }
        result.height(Fill).width(Fill).into()
    }

    fn edit<'a>(&'a self, p: &'a Panel, editor: &'a Editor, host: &'a str) -> Element<'a, Event> {
        let action = &p.view.commands[editor.index];
        let busy = self.pending.is_some();
        let mut top = row![
            text(format!("{} · {}", p.name, action.title)).size(15),
            text(host).size(13).color(color!(0x637891)),
            space().width(Fill),
            line(tr("返回", "Back"), Event::Cancel, true)
        ]
        .align_y(Alignment::Center)
        .spacing(12);
        if action.result == "text" {
            top = top.push(line(
                tr("复制", "Copy"),
                Event::Copy,
                editor.output.is_some(),
            ));
        }
        let mut form = column![top].spacing(6);
        if let Some(args) = editor.params.as_object() {
            let labels = args
                .values()
                .map(scalar)
                .collect::<Vec<_>>()
                .join("   ·   ");
            if !labels.is_empty() {
                form = form.push(text(labels).size(13));
            }
        }
        if !self.error.is_empty() {
            form = form.push(text(&self.error).size(13).color(color!(0xb83532)));
        }
        if action.result == "text" {
            let mut tools = row![].spacing(6).align_y(Alignment::Center);
            for (i, field) in action.fields.iter().enumerate() {
                tools = tools.push(text(&field.title).size(13)).push(
                    pick_list(
                        field.choices.clone(),
                        Some(editor.values[i].clone()),
                        move |s| Event::Field(i, s),
                    )
                    .padding(4)
                    .text_size(13),
                );
            }
            tools = tools
                .push(line(
                    if editor.wrap {
                        tr("取消换行", "Disable wrapping")
                    } else {
                        tr("自动换行", "Wrap lines")
                    },
                    Event::Wrap,
                    true,
                ))
                .push(bar(tr("刷新", "Refresh"), Event::Submit, !busy));
            if busy {
                tools = tools.push(text(tr("读取中…", "Loading…")).size(12));
            }
            form = form.push(tools);
            if let Some(value) = &editor.output {
                form = form.push(read(value, editor.page, editor.wrap));
            }
            return form.height(Fill).width(Fill).padding([6, 12]).into();
        }
        for (i, field) in action.fields.iter().enumerate() {
            let input: Element<'a, Event> = if busy {
                text(&editor.values[i]).size(13).into()
            } else if !field.choices.is_empty() {
                pick_list(
                    field.choices.clone(),
                    Some(editor.values[i].clone()),
                    move |s| Event::Field(i, s),
                )
                .padding(5)
                .text_size(13)
                .into()
            } else {
                text_input(&field.hint, &editor.values[i])
                    .style(input_style)
                    .size(13)
                    .padding(6)
                    .width(320)
                    .on_input(move |s| Event::Field(i, s))
                    .into()
            };
            form = form.push(
                row![text(&field.title).size(13).width(92), input].align_y(Alignment::Center),
            );
        }
        if let Some(info) = &editor.preview {
            form = form.push(text(scalar(&info["name"])).size(13).color(color!(0x176bbe)));
            if info["hint"].is_string() {
                form = form.push(text(scalar(&info["hint"])).size(12));
            }
            form = form.push(
                container(text(scalar(&info["content"])).size(13))
                    .padding(8)
                    .style(|_| container::background(color!(0xf0f5fa))),
            );
        }
        if busy {
            form = form.push(text(tr("处理中…", "Working…")).size(13));
        } else if editor.reviewing && !action.confirm.is_empty() {
            form = form
                .push(text(&action.confirm).size(13).color(color!(0xab5428)))
                .push(
                    row![
                        line(tr("取消", "Cancel"), Event::Cancel, true),
                        bar(
                            if action.preview.is_empty() {
                                tr("确认执行", "Run")
                            } else {
                                tr("确认写入并校验", "Save and verify")
                            },
                            Event::Confirm,
                            true
                        )
                    ]
                    .spacing(8),
                );
        } else {
            form = form.push(
                row![
                    line(tr("取消", "Cancel"), Event::Cancel, true),
                    bar(
                        if action.preview.is_empty() {
                            tr("下一步", "Next")
                        } else {
                            tr("预览配置", "Preview config")
                        },
                        Event::Submit,
                        true
                    )
                ]
                .spacing(8),
            );
        }
        scrollable(form.padding([6, 12]))
            .width(Fill)
            .height(Fill)
            .into()
    }
}

fn read(content: &str, page: usize, wrap: bool) -> Element<'static, Event> {
    let count = content.lines().count().div_ceil(TEXT_PAGE).max(1);
    let page = page.min(count - 1);
    let body = content
        .lines()
        .skip(page * TEXT_PAGE)
        .take(TEXT_PAGE)
        .collect::<Vec<_>>()
        .join("\n");
    let label = text(if body.is_empty() {
        String::from(tr("暂无内容", "No content"))
    } else {
        body
    })
    .size(13)
    .color(color!(0xe1ecf8));
    let mut content = scrollable(container(label).padding(9))
        .height(Fill)
        .width(Fill);
    if !wrap {
        content = content.direction(both());
    }
    let mut result = column![
        container(content)
            .width(Fill)
            .height(Fill)
            .style(|_| container::background(color!(0x122c41)))
    ];
    if count > 1 {
        result = result.push(pager(page, count, Event::TextPage));
    }
    result.height(Fill).width(Fill).into()
}

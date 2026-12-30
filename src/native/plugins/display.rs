use super::*;
use crate::components::Column;
use crate::native::{
    icons::icon,
    mono_font,
    view::{input_style, primary_style, rails, scrollable_text, secondary_style},
};
use iced::widget::{
    button, column, container, mouse_area, pick_list, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Element, Fill, color};
use serde_json::Value;
use std::cmp::Ordering;

mod cards;
mod grid;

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
        let body = column![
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
        let frp = crate::native::frp::TAB.to_owned();
        let mut items = column![]
            .spacing(8)
            .padding(iced::Padding::default().right(13));
        for (key, name, title) in std::iter::once((
            &frp,
            "FRP",
            tr("双向端口映射 · 内置", "Two-way port mapping · Built in"),
        ))
        .chain(
            self.catalog
                .iter()
                .map(|(key, p)| (key, p.name.as_str(), p.title.as_str())),
        ) {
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
            items = items.push(
                row![
                    button(
                        column![
                            text(name).size(14),
                            text(title).size(12).color(color!(0x637b94))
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
        body.push(scrollable(items).style(rails).height(Fill))
            .push(tools)
            .padding([11, 14])
            .width(Fill)
            .height(116. + ((self.catalog.len() + 1).min(5) as f32 * 54.))
            .into()
    }

    pub fn view(&self, id: u64, pane: &str) -> Element<'_, Msg> {
        let Some(p) = self.catalog.get(pane) else {
            return text(tr("组件未加载", "Plugin not loaded")).into();
        };
        let b = self
            .sessions
            .get(&id)
            .and_then(|s| s.get(pane))
            .unwrap_or(&p.initial);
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
        if v.reader.is_empty() {
            return self.table(p);
        }
        if !v.block_icons.is_empty() {
            return iced::widget::responsive(move |size| self.cards(p, size.width)).into();
        }
        let idle = !self.loading() && self.sampling.is_none();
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
        if self.loading() {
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
        {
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
            let item = self.rows.get(self.selected);
            let path = item.map_or_else(
                || tr("配置内容", "Configuration").into(),
                |r| scalar(&r["name"]),
            );
            let content = item.and_then(|r| r[&v.reader].as_str());
            let title = row![
                text(path).size(13).width(Fill),
                line(tr("复制", "Copy"), Event::Copy, content.is_some())
            ]
            .align_y(Alignment::Center);
            let body = if content.is_none() && self.loading() {
                container(space())
                    .width(Fill)
                    .height(Fill)
                    .style(|_| container::background(color!(0x122c41)))
                    .into()
            } else {
                read(content.unwrap_or_default(), self.page, false)
            };
            form = form.push(
                row![
                    column![
                        text(tr("配置文件", "Files")).size(13),
                        scrollable(files).height(Fill)
                    ]
                    .width(205)
                    .spacing(4),
                    column![title, body].spacing(4).width(Fill).height(Fill)
                ]
                .spacing(12)
                .height(Fill),
            );
        }
        form.width(Fill).height(Fill).padding([6, 10]).into()
    }
    pub(super) fn table_rows(&self, v: &View) -> &[usize] {
        let localized = !self.query.is_empty() && english();
        self.visible[usize::from(localized)].get_or_init(|| self.ordered_rows(v))
    }

    fn ordered_rows(&self, v: &View) -> Vec<usize> {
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
            let integer = |value: &Value| value.as_u64().or_else(|| value.as_str()?.parse().ok());
            ids.sort_by(|a, b| {
                let x = &self.rows[*a][&col.key];
                let y = &self.rows[*b][&col.key];
                let ordering = if col.format == "integer" {
                    integer(x).cmp(&integer(y))
                } else {
                    // Keep numbers together so mixed columns have a transitive order.
                    match (x.as_f64(), y.as_f64()) {
                        (Some(a), Some(b)) => a.total_cmp(&b),
                        (None, Some(_)) => Ordering::Less,
                        (Some(_), None) => Ordering::Greater,
                        (None, None) => match (x, y) {
                            (Value::String(a), Value::String(b)) => a.cmp(b),
                            _ => scalar(x).cmp(&scalar(y)),
                        },
                    }
                };
                if self.descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            });
        }
        ids
    }

    fn table<'a>(&'a self, p: &'a Panel) -> Element<'a, Event> {
        let ids = self.table_rows(&p.view);
        let pages = ids.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages - 1);
        let count = ids.len();
        let mut result = column![iced::widget::responsive(move |size| {
            self.grid(p, ids, page, size.width)
        })];
        if pages > 1 {
            result = result.push(
                row![
                    text(if english() {
                        format!("{} {}", count, if count == 1 { "item" } else { "items" })
                    } else {
                        format!("共 {count} 项")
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
                form = form.push(
                    container(text(labels).size(13).wrapping(text::Wrapping::Glyph))
                        .width(Fill)
                        .clip(true),
                );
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
    .font(mono_font())
    .color(color!(0xe1ecf8));
    let body = container(label).padding(9);
    let content = if wrap {
        scrollable(body).height(Fill).width(Fill).spacing(3)
    } else {
        scrollable_text(column![body], None, 0.)
    };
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

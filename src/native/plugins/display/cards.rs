//! Card layout and inline editing for brace-delimited configuration readers.
use super::grid::{elide, hint};
use super::*;
use crate::native::{
    ui_font,
    view::{bold, rail},
};
use iced::widget::{Row, column, keyed_column, text_editor};
use iced::{Border, Color, Padding, Shadow, Vector};

const INK: Color = color!(0x1b3755);
const DIM: Color = color!(0x60768f);
const BLUE: Color = color!(0x116bd8);
const LINE: Color = color!(0xd9e4f0);
const PAPER: Color = color!(0xf4f8fc);
type Cell<'a> = Element<'a, Event>;

fn border(c: Color, radius: f32) -> Border {
    Border::default().rounded(radius).width(1.).color(c)
}

fn label(s: &str, w: f32, tint: Color) -> Cell<'_> {
    let short = elide(s, w);
    let clipped = short != s;
    let t = text(short)
        .size(12)
        .color(tint)
        .wrapping(text::Wrapping::None);
    let cell = container(t).width(w.max(1.)).clip(true);
    if clipped {
        hint(cell, s.chars().take(380).collect::<String>())
    } else {
        cell.into()
    }
}

fn divider<'a>() -> Cell<'a> {
    container(space())
        .width(Fill)
        .height(1)
        .style(|_| container::background(LINE))
        .into()
}

fn count(n: usize, zh: &str, en: &str) -> String {
    if english() {
        format!("{n} {en}{}", if n == 1 { "" } else { "s" })
    } else {
        format!("{n} {zh}")
    }
}

fn toggle<'a>(title: &'static str, symbol: &'static str, selected: bool, event: Event) -> Cell<'a> {
    let tint = if selected { BLUE } else { DIM };
    button(
        row![icon(symbol, 14, tint), text(title).size(12).color(tint)]
            .spacing(5)
            .align_y(Alignment::Center),
    )
    .padding([4, 8])
    .on_press(event)
    .style(move |_, status| {
        let mut style = button::Style::default();
        style.border = Border::default().rounded(4.);
        if selected {
            style.border = border(color!(0xc9deef), 4.);
            style.background = Some(Color::WHITE.into());
        } else if status == button::Status::Hovered {
            style.background = Some(color!(0xe0ecf9).into());
        }
        style
    })
    .into()
}

fn module_title(b: &blocks::Block) -> String {
    if b.name.is_empty() {
        return tr("全局配置", "Global settings").into();
    }
    if b.args.is_empty() {
        return b.name.clone();
    }
    format!("{}  {}", b.name, b.args)
}

fn symbol<'a>(v: &'a View, b: &blocks::Block) -> (&'a str, Color) {
    let icon = if b.name.is_empty() {
        "Settings"
    } else {
        v.block_icons.get(&b.name).map_or("FileCog", String::as_str)
    };
    let color = match icon {
        "Activity" | "Server" => color!(0x008570),
        "FolderOpen" | "Files" => color!(0xaf670a),
        "ArrowRightLeft" | "Layers" => color!(0x6e52c6),
        _ => BLUE,
    };
    (icon, color)
}

fn scroller<'a>(body: impl Into<Cell<'a>>) -> Cell<'a> {
    scrollable(body)
        .direction(scrollable::Direction::Vertical(rail()))
        .style(rails)
        .height(Fill)
        .width(Fill)
        .into()
}

impl Board {
    fn edit_button(&self, i: usize) -> Cell<'_> {
        let enabled = !self.loading()
            && self
                .rows
                .get(self.selected)
                .and_then(|row| remote_path(row, "name"))
                .is_some();
        hint(
            button(icon("SquarePen", 15, if enabled { BLUE } else { DIM }))
                .style(button::text)
                .padding(4)
                .on_press_maybe(enabled.then_some(Event::EditBlock(
                    i,
                    self.selected,
                    self.generation,
                ))),
            tr("编辑模块", "Edit block"),
        )
    }

    fn block_editor<'a>(&'a self, draft: &'a edit::Draft, w: f32) -> Cell<'a> {
        use iced::keyboard::{Key, key::Named};
        let ed = &draft.editor;
        let title = module_title(&self.blocks[draft.index]);
        let title = elide(&title, (w * 0.25).min(230.));
        let cancel = if ed.discard {
            tr("放弃更改", "Discard changes")
        } else {
            tr("取消", "Cancel")
        };
        let save = if ed.pending {
            tr("保存中…", "Saving…")
        } else if ed.as_copy {
            tr("另存副本", "Save a copy")
        } else {
            tr("保存", "Save")
        };
        let head = row![
            icon("SquarePen", 16, BLUE),
            text(title)
                .font(bold())
                .size(14)
                .color(INK)
                .wrapping(text::Wrapping::None),
            hint(
                container(
                    text(&ed.path)
                        .size(12)
                        .color(DIM)
                        .wrapping(text::Wrapping::None)
                )
                .width(Fill)
                .clip(true),
                &ed.path
            ),
            line(
                if ed.comparison.is_some() {
                    tr("返回编辑", "Back to editor")
                } else {
                    tr("查看差异", "View changes")
                },
                Event::CompareBlock,
                ed.changed && !ed.pending
            ),
            line(cancel, Event::Cancel, !ed.pending),
            bar(
                save,
                Event::SaveBlock,
                ed.changed && !ed.pending && !ed.blocked
            )
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Fill);
        let mut panel = column![head]
            .spacing(7)
            .padding([8, 12])
            .width(Fill)
            .height(Fill);
        if !self.error.is_empty() {
            panel = panel.push(text(&self.error).size(13).color(color!(0xbf3730)));
        }
        if let Some(diff) = &ed.comparison {
            return panel.push(diff.view(None, Event::TextPage)).into();
        }
        panel
            .push(
                text_editor(&ed.content)
                    .font(mono_font())
                    .size(14)
                    .padding(9)
                    .height(Fill)
                    .on_action(Event::EditText)
                    .key_binding(|key| match key.key.as_ref() {
                        Key::Character(ch)
                            if key.modifiers.command() && ch.eq_ignore_ascii_case("s") =>
                        {
                            Some(text_editor::Binding::Custom(Event::SaveBlock))
                        }
                        Key::Named(Named::Tab) => Some(text_editor::Binding::Insert('\t')),
                        _ => text_editor::Binding::from_key_press(key),
                    }),
            )
            .into()
    }

    pub(super) fn cards<'a>(&'a self, p: &'a Panel, w: f32) -> Cell<'a> {
        if let Some(draft) = &self.draft {
            return self.block_editor(draft, w);
        }
        let idle = !self.loading();
        let enabled = idle && self.error.is_empty() && self.attempted;
        let mut tools = row![
            icon("Network", 17, BLUE),
            text(&p.name).font(bold()).size(15).color(INK)
        ]
        .align_y(Alignment::Center)
        .spacing(7);
        if w >= 750. {
            tools = tools.push(text(&p.title).size(13).color(DIM));
        }
        if !idle && w > 700. {
            tools = tools.push(text(tr("读取中…", "Loading…")).size(12).color(DIM));
        }
        tools = tools.push(space().width(Fill)).push(
            button(
                row![
                    icon("RefreshCw", 13, BLUE),
                    text(tr("刷新", "Refresh")).size(13)
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .on_press_maybe(idle.then_some(Event::Refresh))
            .padding([5, 8])
            .style(secondary_style),
        );
        for (i, c) in p.view.commands.iter().enumerate().filter(|(_, c)| !c.row) {
            let event = Event::Run(i, None, self.generation);
            tools = tools.push(if c.fields.is_empty() {
                line(&c.title, event, enabled)
            } else {
                bar(&c.title, event, enabled)
            });
        }
        let mut panel = column![tools.padding([7, 12]).width(Fill), divider()];
        let notice = if !self.error.is_empty() {
            (&self.error, color!(0xbf3730))
        } else {
            (&self.notice, color!(0x007663))
        };
        if !notice.0.is_empty() {
            panel = panel.push(container(text(notice.0).size(13).color(notice.1)).padding([4, 12]));
        }
        let sidebar = if w < 810. {
            152.
        } else {
            (w * 0.17).clamp(190., 235.)
        };
        let page: Cell<'a> = if let Some(item) = self.rows.get(self.selected) {
            let area = (w - sidebar - 1.).max(100.);
            let key = (
                self.generation,
                self.selected,
                self.block,
                self.source,
                self.page,
            );
            keyed_column([(key, self.reader(p, item, area))])
                .width(Fill)
                .height(Fill)
                .into()
        } else {
            column![
                container(text(tr("配置内容", "Configuration")).size(13).color(DIM))
                    .padding([0, 11])
                    .width(Fill)
                    .center_y(39),
                divider(),
                space().height(Fill)
            ]
            .width(Fill)
            .height(Fill)
            .into()
        };
        panel = panel.push(
            row![
                self.file_list(sidebar),
                container(space())
                    .width(1)
                    .height(Fill)
                    .style(|_| container::background(LINE)),
                page
            ]
            .height(Fill),
        );
        panel.height(Fill).width(Fill).into()
    }

    fn file_list(&self, w: f32) -> Cell<'_> {
        let head = row![
            icon("Files", 15, DIM),
            text(tr("配置文件", "Files"))
                .font(bold())
                .size(13)
                .color(INK),
            space().width(Fill),
            text(self.rows.len()).size(12).color(DIM)
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .padding([0, 12]);
        let mut list = column![].spacing(3).padding(Padding::new(5.).right(10.));
        for (i, item) in self.rows.iter().enumerate() {
            let path = item["name"].as_str().unwrap_or_default();
            let file = path.rsplit('/').next().unwrap_or(path);
            let main = item["main"] == true;
            let active = i == self.selected;
            let tint = if active { BLUE } else { INK };
            let side = if main { "FileCog" } else { "FileText" };
            let name = text(elide(file, w - 61.))
                .size(13)
                .font(if active { bold() } else { ui_font() })
                .color(tint)
                .wrapping(text::Wrapping::None);
            let mut line = row![
                icon(side, 15, if active { BLUE } else { DIM }),
                container(name).clip(true).width(Fill)
            ]
            .spacing(7)
            .align_y(Alignment::Center);
            if main {
                let tag = if w >= 180. {
                    tr("主配置", "Main")
                } else {
                    tr("主", "Main")
                };
                line = line.push(text(tag).size(11).color(tint));
            }
            let b = button(line)
                .padding([7, 8])
                .width(Fill)
                .on_press(Event::Select(i))
                .style(move |_, s| {
                    let mut style = button::Style::default();
                    style.border = Border::default().rounded(5.);
                    if active {
                        style.background = Some(color!(0xe6f1ff).into());
                    } else if s == button::Status::Hovered {
                        style.background = Some(PAPER.into());
                    }
                    style
                });
            list = list.push(hint(b, path));
        }
        column![
            container(head).center_y(39).width(Fill),
            divider(),
            scroller(list)
        ]
        .width(w)
        .height(Fill)
        .into()
    }

    fn reader<'a>(&'a self, p: &'a Panel, item: &'a Value, w: f32) -> Cell<'a> {
        let selected = self.block.and_then(|i| self.blocks.get(i));
        let path = item["name"].as_str().unwrap_or_default();
        let raw = self.source || self.blocks.is_empty();
        let mut head = Row::new()
            .align_y(Alignment::Center)
            .spacing(7)
            .width(Fill)
            .padding([0, 11]);
        if let Some(b) = selected {
            head = head.push(
                button(
                    row![
                        icon("ArrowLeft", 14, BLUE),
                        text(tr("全部模块", "Modules")).size(12)
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .style(button::text)
                .on_press(Event::Block(None))
                .padding([4, 1]),
            );
            head = head.push(icon("ChevronRight", 13, DIM));
            head = head.push(
                container(
                    text(module_title(b))
                        .font(bold())
                        .size(13)
                        .color(INK)
                        .wrapping(text::Wrapping::None),
                )
                .width(Fill)
                .clip(true),
            );
        } else {
            let s = if w < 620. {
                path.rsplit('/').next().unwrap_or(path)
            } else {
                path
            };
            head = head.push(icon("FolderOpen", 15, DIM)).push(hint(
                container(text(s).size(12).color(DIM).wrapping(text::Wrapping::None))
                    .width(Fill)
                    .clip(true),
                path,
            ));
        }
        if !self.blocks.is_empty() {
            let name = if selected.is_some() {
                tr("详情", "Details")
            } else {
                tr("模块", "Modules")
            };
            let switches = row![
                toggle(
                    name,
                    if selected.is_some() {
                        "List"
                    } else {
                        "LayoutGrid"
                    },
                    !raw,
                    Event::Source(false)
                ),
                toggle(
                    tr("原文", "Source"),
                    "FileTerminal",
                    raw,
                    Event::Source(true)
                )
            ]
            .spacing(2);
            head = head.push(container(switches).padding(2).style(|_| {
                container::Style::default()
                    .background(color!(0xeff4fa))
                    .border(Border::default().rounded(5.))
            }));
        }
        if let Some(i) = self.block {
            head = head.push(self.edit_button(i));
        }
        let copy = if selected.is_some() {
            tr("复制模块原文", "Copy module source")
        } else {
            tr("复制文件原文", "Copy file source")
        };
        head = head.push(hint(
            button(icon("Copy", 15, DIM))
                .on_press(Event::Copy)
                .style(button::text)
                .padding(4),
            copy,
        ));
        let body = if raw {
            read(self.document(&p.view).unwrap_or_default(), self.page, false)
        } else if let Some(i) = self.block {
            self.details(i, w)
        } else {
            self.overview_cards(&p.view, w)
        };
        column![container(head).width(Fill).center_y(39), divider(), body]
            .height(Fill)
            .width(Fill)
            .into()
    }

    fn overview_cards<'a>(&'a self, v: &'a View, w: f32) -> Cell<'a> {
        let n = (((w - 16.) / 288.).floor() as usize).clamp(1, 4);
        let width = ((w - 33. - (n - 1) as f32 * 10.) / n as f32)
            .floor()
            .max(130.);
        let pages = self.blocks.len().div_ceil(CARD_PAGE).max(1);
        let page = self.page.min(pages - 1);
        let start = page * CARD_PAGE;
        let mut grid = column![]
            .spacing(10)
            .padding(Padding::new(12.).right(19.))
            .width(Fill);
        for chunk in (start..(start + CARD_PAGE).min(self.blocks.len())).step_by(n) {
            let mut line = Row::new().spacing(10);
            for index in chunk..(chunk + n).min(self.blocks.len()) {
                line = line.push(self.block_card(v, index, width));
            }
            grid = grid.push(line);
        }
        let mut body = column![scroller(grid)];
        if pages > 1 {
            body = body.push(
                container(pager(page, pages, Event::Page))
                    .padding(5)
                    .align_right(Fill),
            );
        }
        container(body.height(Fill).width(Fill))
            .height(Fill)
            .width(Fill)
            .style(|_| container::background(PAPER))
            .into()
    }

    fn block_card<'a>(&'a self, v: &'a View, i: usize, w: f32) -> Cell<'a> {
        let b = &self.blocks[i];
        let (icon_name, tint) = symbol(v, b);
        let mark = container(icon(icon_name, 16, tint))
            .center(28)
            .style(move |_| {
                container::Style::default()
                    .background(tint.scale_alpha(0.095))
                    .border(Border::default().rounded(6.))
            });
        let caption = module_title(b);
        let short = elide(&caption, w - 116.);
        let head = row![
            mark,
            container(
                text(short)
                    .size(14)
                    .font(bold())
                    .color(INK)
                    .wrapping(text::Wrapping::None)
            )
            .clip(true)
            .width(Fill),
            self.edit_button(i),
            icon("ChevronRight", 14, DIM)
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let mut data = column![].spacing(4);
        let keys = ((w - 34.) * 0.45).min(134.);
        for (k, value) in b.entries.iter().take(3) {
            let arg = if value.is_empty() {
                "—"
            } else {
                value.as_str()
            };
            data = data.push(
                row![label(k, keys, DIM), label(arg, w - 34. - keys, INK)]
                    .height(17)
                    .spacing(8)
                    .align_y(Alignment::Center),
            );
        }
        let children = self.blocks.iter().filter(|child| child.parent == Some(i));
        let child_count = children.clone().count();
        if b.entries.is_empty() {
            if child_count == 0 {
                data = data.push(text(tr("空模块", "Empty block")).size(12).color(DIM));
            } else {
                for child in children.take(3) {
                    data = data.push(
                        row![
                            icon("Layers", 13, DIM),
                            text(elide(&module_title(child), w - 50.))
                                .size(12)
                                .color(INK)
                                .wrapping(text::Wrapping::None)
                        ]
                        .height(17)
                        .align_y(Alignment::Center)
                        .spacing(6),
                    );
                }
            }
        }
        let mut footer = row![
            text(count(b.entries.len(), "项指令", "directive"))
                .color(DIM)
                .size(12),
            space().width(Fill)
        ]
        .align_y(Alignment::Center)
        .spacing(4);
        if let Some(parent) = b.parent {
            let name = &self.blocks[parent].name;
            footer = footer
                .push(icon("Layers", 12, DIM))
                .push(text(elide(name, 70.)).size(12).color(DIM));
        }
        if child_count > 0 {
            footer = footer.push(
                text(count(child_count, "个子模块", "child block"))
                    .size(12)
                    .color(BLUE),
            );
        }
        let body = column![
            head,
            container(data).height(59).clip(true).width(Fill),
            divider(),
            footer
        ]
        .spacing(9)
        .width(Fill);
        button(body)
            .width(w)
            .padding([11, 12])
            .on_press(Event::Block(Some(i)))
            .style(move |_, s| {
                let hover = matches!(s, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(
                        if s == button::Status::Pressed {
                            color!(0xf1f7ff)
                        } else {
                            Color::WHITE
                        }
                        .into(),
                    ),
                    border: border(if hover { tint.scale_alpha(0.68) } else { LINE }, 8.),
                    shadow: Shadow {
                        color: INK.scale_alpha(if hover { 0.12 } else { 0.055 }),
                        offset: Vector::new(0., 2.),
                        blur_radius: if hover { 6. } else { 3. },
                    },
                    ..Default::default()
                }
            })
            .into()
    }

    fn details(&self, i: usize, w: f32) -> Cell<'_> {
        let b = &self.blocks[i];
        let pages = b.entries.len().div_ceil(PAGE).max(1);
        let page = self.page.min(pages - 1);
        let mut list = column![]
            .width(Fill)
            .padding(Padding::new(12.).right(21.))
            .spacing(8);
        if let Some(parent) = b.parent {
            let parent_title = module_title(&self.blocks[parent]);
            list = list.push(
                button(
                    row![
                        icon("Layers", 14, BLUE),
                        text(elide(&parent_title, w - 90.)).color(BLUE).size(13)
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Event::Block(Some(parent)))
                .style(button::text)
                .padding([1, 0]),
            );
        }
        let mut entries = column![].width(Fill);
        let key_width = (w * 0.32).min(246.);
        for (n, (k, v)) in b.entries.iter().skip(page * PAGE).take(PAGE).enumerate() {
            let value = if v.is_empty() { "—" } else { v.as_str() };
            let row = row![
                text(k)
                    .size(13)
                    .color(DIM)
                    .width(key_width)
                    .wrapping(text::Wrapping::Glyph),
                text(value)
                    .size(13)
                    .font(mono_font())
                    .color(INK)
                    .width(Fill)
                    .wrapping(text::Wrapping::Glyph)
            ]
            .spacing(8)
            .padding([8, 11])
            .width(Fill);
            entries = entries.push(container(row).style(move |_| {
                container::background(if n % 2 == 0 {
                    Color::WHITE
                } else {
                    color!(0xf8fbff)
                })
            }));
        }
        if !b.entries.is_empty() {
            list = list.push(
                container(entries)
                    .padding(1)
                    .width(Fill)
                    .style(|_| container::Style::default().border(border(LINE, 4.))),
            );
        }
        for (index, child) in self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, c)| c.parent == Some(i))
        {
            list = list.push(
                button(
                    row![
                        icon("Layers", 14, BLUE),
                        text(elide(&module_title(child), w - 100.))
                            .size(13)
                            .width(Fill),
                        icon("ChevronRight", 14, DIM)
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .on_press(Event::Block(Some(index)))
                .width(Fill)
                .style(secondary_style)
                .padding([7, 10]),
            );
        }
        if b.entries.is_empty() && !self.blocks.iter().any(|c| c.parent == Some(i)) {
            list = list.push(text(tr("空模块", "Empty block")).size(13).color(DIM));
        }
        let mut body = column![scroller(list)];
        if pages > 1 {
            body = body.push(
                container(pager(page, pages, Event::Page))
                    .padding(5)
                    .align_right(Fill),
            );
        }
        body.height(Fill).width(Fill).into()
    }
}

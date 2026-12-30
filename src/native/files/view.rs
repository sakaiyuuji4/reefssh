use super::model::EntryKind;
use super::*;
use crate::native::{
    icons::icon,
    mono_font,
    view::{input_style, rail, rails},
};
use iced::{
    Alignment, Border, Color, Fill, Rectangle, Renderer, Size, Theme, color, mouse,
    widget::{
        button, canvas, column, container, hover, mouse_area, opaque, pin, responsive, row,
        scrollable, space, stack, text, text_input, tooltip,
    },
};

const INK: Color = color!(0x20334a);
const DIM: Color = color!(0x677d99);
const BLUE: Color = color!(0x126cda);
const TOOL: Color = color!(0x445b73);
const TREE: Color = color!(0xfbfcfe);
const EDGE: Color = color!(0xd5e1ed);
const ACTIVE: Color = color!(0xdeedff);
const PAD: f32 = 10.;

// Capture the menu anchor only on right press. Motion over a large directory
// should not result in a stream of application updates.
struct Anchor(bool);
impl canvas::Program<Msg> for Anchor {
    type State = ();
    fn update(
        &self,
        _: &mut (),
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Msg>> {
        if self.0
            && matches!(
                event,
                canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            )
            && !cursor.is_over(bounds)
        {
            return Some(canvas::Action::publish(Msg::AbortDrag));
        }
        if matches!(
            event,
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
        ) {
            return cursor
                .position_in(bounds)
                .map(|p| canvas::Action::publish(Msg::Mouse(p)));
        }
        None
    }
    fn draw(
        &self,
        _: &(),
        _: &Renderer,
        _: &Theme,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        vec![]
    }
}

fn flat(_: &Theme, status: button::Status) -> button::Style {
    let mut style = button::Style {
        text_color: INK,
        ..Default::default()
    };
    style.border.radius = 4.into();
    match status {
        button::Status::Disabled => style.text_color = DIM,
        button::Status::Hovered | button::Status::Pressed => {
            style.text_color = BLUE;
            style.background = Some(ACTIVE.into());
        }
        _ => {}
    }
    style
}

fn tool(
    symbol: &'static str,
    title: &'static str,
    color: Color,
    show_label: bool,
    msg: Option<Msg>,
) -> Element<'static, Msg> {
    let tint = if msg.is_some() {
        color
    } else {
        color!(0xa5b4c4)
    };
    let mut content = row![icon(symbol, 16, tint)]
        .spacing(5)
        .align_y(Alignment::Center);
    if show_label {
        content = content.push(text(title).size(13).wrapping(text::Wrapping::None));
    }
    let control = button(content)
        .padding([5, 6])
        .style(flat)
        .on_press_maybe(msg);
    if show_label {
        return control.into();
    }
    tooltip(control, text(title).size(12), tooltip::Position::Top)
        .gap(4)
        .style(container::rounded_box)
        .into()
}

fn folder() -> Element<'static, Msg> {
    let part = |w: u32, h: u32, fill: Color, radius: u8| {
        container(space().width(w).height(h)).style(move |_| {
            container::Style::default()
                .background(fill)
                .border(Border::default().rounded(radius))
        })
    };
    stack![
        column![
            part(8, 3, color!(0xe99c24), 1),
            part(17, 10, color!(0xe99c24), 2)
        ],
        pin(part(17, 10, color!(0xffc451), 2)).y(4.)
    ]
    .width(18)
    .height(14)
    .into()
}

fn glyph(kind: EntryKind) -> Element<'static, Msg> {
    let (symbol, tint) = match kind {
        EntryKind::Folder => return folder(),
        EntryKind::Symlink => ("FileSymlink", color!(0x009779)),
        EntryKind::Archive => ("FileArchive", color!(0x9763c7)),
        EntryKind::Config => ("FileCog", color!(0x607fa3)),
        EntryKind::Script => ("FileTerminal", color!(0x008777)),
        EntryKind::Text => ("FileText", color!(0x4786bd)),
        EntryKind::File => ("File", color!(0x8195ac)),
    };
    icon(symbol, 17, tint)
}

fn clip(value: String, w: f32, mono: bool) -> Element<'static, Msg> {
    let mut label = text(value).wrapping(text::Wrapping::None).size(13);
    if mono {
        label = label.font(mono_font());
    }
    container(label)
        .width(w)
        .clip(true)
        .padding([0., PAD])
        .into()
}

fn horizontal_rule() -> Element<'static, Msg> {
    container(space().width(Fill).height(1))
        .style(|_| container::Style::default().background(EDGE))
        .into()
}

fn field_frame(_: &Theme) -> container::Style {
    container::Style {
        border: Border::default()
            .rounded(4)
            .width(1)
            .color(color!(0xcfd9e4)),
        shadow: iced::Shadow {
            color: INK.scale_alpha(0.04),
            offset: iced::Vector::new(0., 1.),
            blur_radius: 2.,
        },
        ..container::Style::default().background(Color::WHITE)
    }
}

fn inside_field(theme: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        border: Border::default(),
        background: if matches!(status, text_input::Status::Focused { .. }) {
            color!(0xf3f8ff).into()
        } else {
            Color::WHITE.into()
        },
        ..input_style(theme, status)
    }
}

// Keep a path component once per row. A deep path may prefix thousands of
// siblings but only visible rows need a fully joined path for their messages.
pub(super) struct TreeIndex {
    rows: Vec<TreeRow>,
    width: f32,
}

struct TreeRow {
    parent: Option<usize>,
    name: String,
    depth: usize,
    loaded: bool,
    open: bool,
    arrow: bool,
}

impl TreeIndex {
    fn path(&self, mut index: usize) -> String {
        let mut segments = Vec::new();
        while let Some(i) = self.rows[index].parent {
            segments.push(self.rows[index].name.as_str());
            index = i;
        }
        segments.reverse();
        format!("/{}", segments.join("/"))
    }
}

impl Files {
    fn add_tree_rows(
        &self,
        items: &mut Vec<TreeRow>,
        path: String,
        owner: Option<usize>,
        depth: usize,
        others: &mut usize,
    ) {
        let prefix = if path == "/" {
            String::from("/")
        } else {
            format!("{path}/")
        };
        let rest = self.path.strip_prefix(&prefix).filter(|s| !s.is_empty());
        let cached = self.tree.iter().find(|n| n.path == path);
        let children = cached.map_or(&[][..], |node| node.children.as_slice());
        let loaded = cached.is_some_and(|n| !n.partial || !n.children.is_empty());
        let arrow = !children.is_empty();
        let open = if arrow {
            self.expanded.contains(&path)
        } else {
            rest.is_some()
        };
        let parent = Some(items.len());
        items.push(TreeRow {
            parent: owner,
            name: basename(&path).to_owned(),
            depth,
            loaded,
            open,
            arrow,
        });
        if !open || (rest.is_none() && *others == 0) {
            return;
        }
        if depth >= 36 {
            if let Some(rest) = rest {
                items.push(TreeRow {
                    parent,
                    name: rest.to_owned(),
                    depth: depth + 1,
                    loaded: true,
                    open: false,
                    arrow: false,
                });
            }
            return;
        }
        let mut route = rest.and_then(|s| s.split('/').next());
        for name in children {
            if let Some(next) = route
                && next < name.as_str()
            {
                self.add_tree_rows(items, format!("{prefix}{next}"), parent, depth + 1, others);
                route = None;
            }
            if route == Some(name.as_str()) {
                route = None;
            } else if *others > 0 {
                *others -= 1;
            } else if route.is_none() {
                break;
            } else {
                continue;
            }
            self.add_tree_rows(items, format!("{prefix}{name}"), parent, depth + 1, others);
        }
        if let Some(next) = route {
            self.add_tree_rows(items, format!("{prefix}{next}"), parent, depth + 1, others);
        }
    }

    fn row_area<'a>(
        &self,
        item: Target,
        content: Element<'a, Msg>,
        chosen: bool,
        alternate: bool,
    ) -> Element<'a, Msg> {
        let target = self.press.is_some() && item.dir && self.hover.as_ref() == Some(&item.path);
        let tree = item.tree;
        let style = move |_: &Theme| {
            let mut style = container::Style::default()
                .background(if target {
                    color!(0xddecff)
                } else if chosen {
                    ACTIVE
                } else if tree {
                    TREE
                } else if alternate {
                    color!(0xf8fafd)
                } else {
                    Color::WHITE
                })
                .color(if chosen { BLUE } else { INK });
            if target || (chosen && !tree) {
                style.border = Border::default().width(1).color(if target {
                    color!(0x458cef)
                } else {
                    color!(0xb3d6fa)
                });
            }
            style
        };
        let surface = hover(
            container(content)
                .width(Fill)
                .center_y(ROW)
                .clip(true)
                .style(style),
            container(space().width(Fill).height(Fill))
                .style(|_| container::Style::default().background(BLUE.scale_alpha(0.055))),
        );
        let mut area = mouse_area(surface)
            .on_press(Msg::Press(item.clone()))
            .on_release(Msg::Release(item.clone()))
            .interaction(if self.press.is_some() {
                mouse::Interaction::Grabbing
            } else {
                mouse::Interaction::Pointer
            });
        if self.press.is_some() && item.dir {
            area = area
                .on_enter(Msg::Hover(Some(item.path.clone())))
                .on_exit(Msg::Hover(None));
        }
        area.on_right_press(Msg::Context(item)).into()
    }

    fn favorites(&self, w: f32, h: f32) -> Element<'_, Msg> {
        let saved = self.bookmarks.contains(&self.path);
        let header = row![
            text(tr("收藏夹", "Favorites")).size(13).width(Fill),
            tool(
                "Star",
                if saved {
                    tr("取消收藏", "Remove bookmark")
                } else {
                    tr("收藏当前目录", "Bookmark current folder")
                },
                if saved { color!(0xdd8f0a) } else { TOOL },
                false,
                (!self.disconnected && !self.path.is_empty())
                    .then(|| Msg::SetBookmark(self.path.clone(), !saved)),
            )
        ]
        .align_y(Alignment::Center);
        let favorites: Element<'_, Msg> = if !self.bookmarks.is_empty() {
            let mut rows = column![]
                .width(Fill)
                .padding(iced::Padding::default().right(9));
            let count = self.bookmarks.len();
            // The scrollable starts at zero when a tab is remounted.
            // Keep its first four rows as well as the current viewport.
            let first = ((self.bookmark_offset / ROW) as usize)
                .saturating_sub(2)
                .min(count.saturating_sub(6));
            let end = (first + 8).min(count);
            for (i, path) in self.bookmarks[..end].iter().enumerate() {
                if i >= 4 && i < first {
                    continue;
                }
                if i == first && first > 4 {
                    rows = rows.push(space().height((first - 4) as f32 * ROW));
                }
                let name = if path == "/" { "/" } else { basename(path) };
                let name = self.bookmark_names[path.as_str()].as_str().unwrap_or(name);
                let label = text(display(name))
                    .size(13)
                    .color(if self.path == *path { BLUE } else { INK })
                    .wrapping(text::Wrapping::None);
                let jump = button(container(label).width(Fill).clip(true))
                    .style(flat)
                    .padding([4, 6])
                    .width(Fill)
                    .on_press_maybe((!self.disconnected).then(|| Msg::Navigate(path.clone())));
                rows = rows.push(
                    row![
                        mouse_area(
                            tooltip(jump, text(display(path)).size(12), tooltip::Position::Top)
                                .style(container::rounded_box)
                        )
                        .on_right_press(Msg::Context(Target::folder(path.clone()))),
                        tool(
                            "Pencil",
                            tr("设置名称", "Set name"),
                            DIM,
                            false,
                            Some(Msg::NameBookmark(path.clone()))
                        ),
                        tool(
                            "X",
                            tr("取消收藏", "Remove bookmark"),
                            DIM,
                            false,
                            (!self.disconnected).then(|| Msg::SetBookmark(path.clone(), false))
                        ),
                    ]
                    .height(ROW)
                    .align_y(Alignment::Center),
                );
            }
            rows = rows.push(space().height((count - end) as f32 * ROW));
            let height = (count.min(4) as f32 * ROW).min((h - 92.).max(ROW));
            scrollable(rows)
                .height(height)
                .width(Fill)
                .style(rails)
                .on_scroll(|v| Msg::BookmarkScroll(v.absolute_offset().y))
                .into()
        } else {
            text(tr("暂无收藏", "No favorites"))
                .size(13)
                .color(DIM)
                .into()
        };
        let card = container(column![header, horizontal_rule(), favorites].spacing(4))
            .padding(7)
            .width(w.min(320.))
            .style(|_| container::Style {
                border: Border::default().rounded(6).width(1).color(EDGE),
                ..container::Style::default().background(Color::WHITE)
            });
        let backdrop = mouse_area(space().width(Fill).height(Fill))
            .on_press(Msg::Cancel)
            .on_right_press(Msg::Cancel);
        stack![backdrop, pin(opaque(card)).x(58.).y(35.)].into()
    }

    fn tree_view(&self, w: f32, h: f32) -> Element<'_, Msg> {
        let tree = self.tree_index.get_or_init(|| {
            let mut rows = vec![];
            self.add_tree_rows(&mut rows, "/".into(), None, 0, &mut 1560);
            let width = rows
                .iter()
                .map(|n| {
                    let indent = (n.depth * 13) as f32;
                    (46. + indent + n.name.chars().count() as f32 * 12.).min(1140.)
                })
                .fold(0., f32::max);
            TreeIndex { rows, width }
        });
        let count = tree.rows.len();
        let first = ((self.tree_offset / ROW) as usize)
            .saturating_sub(12)
            .min(count.saturating_sub(1));
        let end = (first + (h / ROW).ceil() as usize + 24).min(count);
        let width = tree.width.max(w - 1.);
        let mut rows = column![space().height(4. + first as f32 * ROW)].width(width);
        for i in first..end {
            let node = &tree.rows[i];
            let dir = tree.path(i);
            let current = self.path == dir;
            let label = if dir == "/" {
                tr("根目录", "Root").into()
            } else {
                display(basename(&dir))
            };
            let tint = if current {
                BLUE
            } else if node.loaded {
                INK
            } else {
                color!(0x8996a8)
            };
            let name = row![
                if dir == "/" {
                    icon("HardDrive", 17, tint)
                } else {
                    folder()
                },
                text(label)
                    .size(13)
                    .wrapping(text::Wrapping::None)
                    .color(tint)
            ]
            .align_y(Alignment::Center)
            .spacing(6);
            let arrow: Element<'_, Msg> = if node.arrow {
                button(icon(
                    if node.open {
                        "ChevronDown"
                    } else {
                        "ChevronRight"
                    },
                    13,
                    color!(0x8292a6),
                ))
                .padding([5, 3])
                .style(flat)
                .width(19)
                .on_press(Msg::Toggle(dir.clone()))
                .into()
            } else {
                space().width(19).into()
            };
            rows = rows.push(
                self.row_area(
                    Target::folder(dir),
                    row![space().width(2. + node.depth as f32 * 13.), arrow, name,]
                        .height(ROW)
                        .align_y(Alignment::Center)
                        .into(),
                    current,
                    false,
                ),
            );
        }
        rows = rows.push(space().height((count - end) as f32 * ROW));
        scrollable(rows)
            .style(rails)
            .direction(scrollable::Direction::Both {
                horizontal: rail(),
                vertical: rail(),
            })
            .on_scroll(|v| Msg::TreeScroll(v.absolute_offset().y))
            .width(w)
            .height(Fill)
            .into()
    }

    fn list_view(&self, width: f32, h: f32) -> Element<'_, Msg> {
        let width = width.max(if english() { 748. } else { 704. });
        let sizes = if english() {
            [width - 599., 89., 99., 164., 122., 125.]
        } else if width < 835. {
            [width - 551., 85., 79., 164., 108., 115.]
        } else {
            [width - 592., 96., 96., 164., 116., 120.]
        };
        let mut header = row![].align_y(Alignment::Center).height(ROW);
        for (i, title) in [
            tr("文件名", "Name"),
            tr("大小", "Size"),
            tr("类型", "Type"),
            tr("修改时间 (UTC)", "Modified (UTC)"),
            tr("权限", "Permissions"),
            tr("用户 / 组", "User / Group"),
        ]
        .iter()
        .enumerate()
        {
            let active = self.sort == i;
            let mut title = row![text(*title).size(13).wrapping(text::Wrapping::None)]
                .align_y(Alignment::Center)
                .spacing(4);
            if active {
                title = title.push(icon(
                    if self.desc { "ArrowDown" } else { "ArrowUp" },
                    13,
                    BLUE,
                ));
            }
            header = header
                .push(
                    button(container(title).center_y(ROW))
                        .width(sizes[i] - 1.)
                        .style(move |_, state| {
                            let over =
                                matches!(state, button::Status::Hovered | button::Status::Pressed);
                            let fill = if over {
                                ACTIVE
                            } else if active {
                                color!(0xeaf3ff)
                            } else {
                                color!(0xf4f7fa)
                            };
                            button::Style {
                                background: Some(fill.into()),
                                text_color: if active || over {
                                    BLUE
                                } else {
                                    color!(0x50657d)
                                },
                                ..Default::default()
                            }
                        })
                        .padding([0., PAD])
                        .on_press(Msg::Sort(i)),
                )
                .push(
                    container(space().width(1).height(ROW))
                        .style(|_| container::Style::default().background(color!(0xdde4ee))),
                );
        }
        let count = self.order.len();
        let first = ((self.offset / ROW) as usize)
            .saturating_sub(12)
            .min(count.saturating_sub(1));
        let end = (first + (h / ROW).ceil() as usize + 24).min(count);
        let mut rows = column![space().height(first as f32 * ROW)].width(width);
        for i in first..end {
            let item = &self.list[self.order[i]];
            let target = item.target(&self.path);
            let mut cells = row![].align_y(Alignment::Center).height(ROW);
            let kind = item.kind();
            let mut editing = false;
            if let Some((path, name)) = &self.rename
                && path == &target.path
            {
                editing = true;
                cells = cells.push(
                    text_input(tr("文件名", "Name"), name)
                        .id(NAME)
                        .style(input_style)
                        .padding([2, 5])
                        .size(13)
                        .width(sizes[0])
                        .on_input(Msg::EditName)
                        .on_submit(Msg::ApplyName),
                );
            } else {
                let name = display(&item.name);
                let label = mouse_area(
                    container(
                        row![
                            glyph(kind),
                            text(name.clone()).wrapping(text::Wrapping::None).size(13)
                        ]
                        .spacing(6)
                        .padding([0., PAD])
                        .align_y(Alignment::Center),
                    )
                    .width(sizes[0])
                    .center_y(ROW)
                    .clip(true),
                )
                .on_press(Msg::PressName(target.clone()));
                cells = if name.len() as f32 * 8. > sizes[0] - 40. {
                    cells.push(
                        tooltip(label, text(name).size(13), tooltip::Position::FollowCursor)
                            .style(container::rounded_box),
                    )
                } else {
                    cells.push(label)
                };
            }
            cells = cells
                .push(clip(item.size_text(), sizes[1], false))
                .push(clip(kind.label().into(), sizes[2], false))
                .push(clip(item.date(), sizes[3], false))
                .push(clip(item.mode.clone(), sizes[4], true))
                .push(clip(item.owner(), sizes[5], false));
            if editing {
                rows = rows.push(cells);
            } else {
                rows = rows.push(self.row_area(
                    target,
                    cells.into(),
                    self.selected.contains(&item.name),
                    i % 2 == 1,
                ));
            }
        }
        rows = rows.push(space().height((count - end) as f32 * ROW));
        if count == 0 {
            let caption = if !self.listing_error.is_empty() {
                &self.listing_error
            } else if self.path.is_empty() {
                tr("等待文件服务", "Waiting for SFTP")
            } else if self.filter.is_empty() {
                tr("空文件夹", "Empty folder")
            } else {
                tr("没有匹配的文件", "No matching files")
            };
            rows = rows.push(container(text(caption).size(13).color(DIM)).padding(14));
        }
        let blank = Target::folder(self.path.clone());
        let list = mouse_area(
            container(
                scrollable(rows)
                    .style(rails)
                    .direction(scrollable::Direction::Vertical(rail()))
                    .height(Fill)
                    .width(width)
                    .id(LIST)
                    .on_scroll(|v| Msg::Scroll(v.absolute_offset().y, v.bounds().height)),
            )
            .width(Fill)
            .height(Fill),
        )
        .on_press(Msg::Reset)
        .on_release(Msg::Release(blank))
        .on_right_press(Msg::BlankContext);
        let grid = column![header, horizontal_rule(), list]
            .height(Fill)
            .width(width);
        scrollable(grid)
            .style(rails)
            .direction(scrollable::Direction::Horizontal(rail()))
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn actions(&self, ctx: &Target, width: f32, height: f32) -> Element<'_, Msg> {
        let count = if ctx.tree { 1 } else { self.selected.len() };
        let single = count <= 1 && !self.blank_context;
        let saved = self.bookmarks.contains(&ctx.path);
        let mut menu = column![].spacing(1);
        let mut lines = 0;
        for (label, symbol, action, visible) in [
            (
                tr("打开", "Open"),
                if ctx.dir { "FolderOpen" } else { "FileText" },
                "open",
                single,
            ),
            (
                tr("预览", "Preview"),
                "Eye",
                "preview",
                single && !ctx.dir && !ctx.link,
            ),
            (
                tr("命令行转跳", "Go in terminal"),
                "Terminal",
                "terminalCd",
                ctx.dir && (single || self.blank_context),
            ),
            (tr("刷新", "Refresh"), "RefreshCw", "refresh", true),
            (
                if saved {
                    tr("取消收藏", "Remove bookmark")
                } else {
                    tr("收藏目录", "Bookmark folder")
                },
                "Star",
                if saved { "unbookmark" } else { "bookmark" },
                ctx.dir && (single || self.blank_context),
            ),
            (tr("复制路径", "Copy path"), "Copy", "copy", true),
            (
                tr("分析占用", "Disk usage"),
                "Folder",
                "directoryUsage",
                ctx.dir && !ctx.link && (single || self.blank_context),
            ),
            (
                tr("下载到本机", "Download"),
                "Download",
                "download",
                !self.blank_context && ctx.path != "/",
            ),
            (tr("新建文件夹", "New folder"), "FolderPlus", "mkdir", true),
            (tr("新建文件", "New file"), "File", "createFile", true),
            (
                tr("重命名", "Rename"),
                "Pencil",
                "rename",
                single && ctx.path != "/",
            ),
            (
                tr("文件权限", "Permissions"),
                "LockKeyhole",
                "permissions",
                single && ctx.path != "/",
            ),
        ] {
            if visible {
                menu = menu.push(
                    button(
                        row![icon(symbol, 15, DIM), text(label).size(13)]
                            .spacing(8)
                            .align_y(Alignment::Center),
                    )
                    .padding([3, 10])
                    .height(26)
                    .width(Fill)
                    .style(flat)
                    .on_press(Msg::Action(action)),
                );
                lines += 1;
            }
        }
        let h = (lines as f32 * 27. + 10.).min(height);
        let card = container(scrollable(menu).height(Fill))
            .padding(5)
            .width(158)
            .height(h)
            .style(|_| container::Style {
                border: Border::default().rounded(6).width(1).color(EDGE),
                shadow: iced::Shadow {
                    color: INK.scale_alpha(0.15),
                    offset: iced::Vector::new(0., 3.),
                    blur_radius: 11.,
                },
                ..container::Style::default().background(Color::WHITE)
            });
        let x = self.pointer.x.min((width - 160.).max(0.));
        let y = self.pointer.y.min((height - h).max(0.));
        let backdrop = mouse_area(space().width(Fill).height(Fill))
            .on_press(Msg::Cancel)
            .on_right_press(Msg::Cancel);
        stack![backdrop, pin(opaque(card)).x(x).y(y)].into()
    }

    fn address_bar(&self, width: f32) -> Element<'_, Msg> {
        if self.editing_path || self.path.is_empty() {
            return text_input(tr("绝对路径", "Absolute path"), &self.address)
                .id(ADDRESS)
                .on_input(Msg::Address)
                .on_submit(Msg::Go)
                .style(inside_field)
                .size(13)
                .padding([4, 5])
                .width(Fill)
                .into();
        }
        let mut parts = Vec::new();
        let mut end = self.path.trim_end_matches('/');
        let mut budget = (width - 53.).max(28.);
        // Fit complete trailing segments. Keep the actual path for navigation
        // even when the displayed folder name has to be shortened.
        while let Some((parent, segment)) = end.rsplit_once('/') {
            let span = segment
                .chars()
                .map(|c| if c.is_ascii() { 7.5 } else { 14. })
                .sum::<f32>()
                + 15.;
            if !parts.is_empty() && span + 14. > budget {
                break;
            }
            let w = span.min(budget);
            parts.push((end, segment, w));
            budget -= w + 14.;
            end = parent;
            if budget < 28. || parts.len() == 12 {
                break;
            }
        }
        let mut crumbs = row![
            button(text("/").size(13))
                .padding([3, 7])
                .style(flat)
                .on_press(if self.path == "/" {
                    Msg::EditPath
                } else {
                    Msg::Navigate("/".into())
                })
        ]
        .align_y(Alignment::Center);
        if !end.is_empty() {
            crumbs = crumbs.push(
                button(text("…").size(12).color(DIM))
                    .style(flat)
                    .padding([2, 1])
                    .on_press(Msg::EditPath),
            );
        }
        for (target, name, w) in parts.into_iter().rev() {
            let item = container(text(name).size(13).wrapping(text::Wrapping::None))
                .width(w)
                .clip(true)
                .padding([0, 6])
                .center_y(23);
            let action = if target == self.path {
                Msg::EditPath
            } else {
                Msg::Navigate(target.into())
            };
            crumbs = crumbs
                .push(icon("ChevronRight", 12, color!(0x8aa1bb)))
                .push(button(item).style(flat).padding(0).on_press(action));
        }
        crumbs
            .push(
                mouse_area(space().width(Fill).height(24))
                    .on_press(Msg::EditPath)
                    .interaction(mouse::Interaction::Text),
            )
            .width(Fill)
            .clip(true)
            .into()
    }

    fn layout(&self, size: Size) -> Element<'_, Msg> {
        let live = !self.disconnected && !self.path.is_empty();
        let active = live && self.pending.is_none();
        let narrow = size.width < 510.;
        let labels = size.width >= if english() { 740. } else { 680. };
        let gap = if size.width < 680. { 1 } else { 3 };
        let address = container(responsive(|sz| self.address_bar(sz.width)))
            .width(Fill)
            .height(26);
        let reload = (!self.disconnected)
            .then(|| Msg::Navigate(if live { self.path.clone() } else { ".".into() }));
        let path_box = container(
            row![
                space().width(5),
                icon("HardDrive", 16, DIM),
                address,
                tool(
                    if self.editing_path {
                        "Check"
                    } else {
                        "ChevronDown"
                    },
                    if self.editing_path {
                        tr("前往", "Go")
                    } else {
                        tr("编辑路径  Alt+D", "Edit path  Alt+D")
                    },
                    DIM,
                    false,
                    live.then_some(if self.editing_path {
                        Msg::Go
                    } else {
                        Msg::EditPath
                    })
                ),
                tool(
                    "RefreshCw",
                    tr("刷新  F5", "Refresh  F5"),
                    TOOL,
                    false,
                    reload
                ),
            ]
            .align_y(Alignment::Center),
        )
        .center_y(28)
        .padding([0, 2])
        .width(Fill)
        .style(field_frame);
        let nav = row![
            tool(
                "ArrowLeft",
                tr("后退", "Back"),
                TOOL,
                false,
                (live && self.pos > 0).then_some(Msg::History(-1))
            ),
            tool(
                "ArrowRight",
                tr("前进", "Forward"),
                TOOL,
                false,
                (live && self.pos + 1 < self.history.len()).then_some(Msg::History(1))
            ),
            tool(
                "Star",
                tr("收藏夹", "Favorites"),
                if self.bookmarks_open { BLUE } else { TOOL },
                false,
                live.then_some(Msg::ToggleBookmarks)
            ),
            tool(
                "House",
                tr("主目录", "Home"),
                TOOL,
                false,
                live.then(|| Msg::Navigate(".".into()))
            ),
            path_box,
            tool(
                "ArrowUp",
                tr("上一级", "Up"),
                TOOL,
                false,
                (live && self.path != "/").then(|| Msg::Navigate(parent(&self.path).into()))
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(gap)
        .width(Fill);
        let filter = container(
            row![
                icon("Search", 14, color!(0x869ab1)),
                text_input(tr("筛选文件", "Filter files"), &self.filter)
                    .on_input(Msg::Filter)
                    .style(inside_field)
                    .size(13)
                    .padding([4, 5])
                    .width(Fill)
            ]
            .align_y(Alignment::Center),
        )
        .center_y(28)
        .padding([0, 7])
        .width(if narrow {
            iced::Length::Fill
        } else {
            iced::Length::Fixed((size.width * 0.16).clamp(if english() { 110. } else { 98. }, 182.))
        })
        .style(field_frame);
        let tools = row![
            tool(
                "FolderPlus",
                tr("新建文件夹", "New folder"),
                BLUE,
                false,
                active.then_some(Msg::Create("mkdir"))
            ),
            tool(
                "File",
                tr("新建文件", "New file"),
                BLUE,
                false,
                active.then_some(Msg::Create("createFile"))
            ),
            container(space().width(1).height(16))
                .style(|_| container::Style::default().background(EDGE)),
            tool(
                "Upload",
                tr("上传", "Upload"),
                BLUE,
                labels,
                live.then_some(Msg::Action("upload"))
            ),
            tool(
                "HardDriveUpload",
                tr("上传文件夹", "Upload folder"),
                BLUE,
                false,
                live.then_some(Msg::Action("uploadFolder"))
            ),
            tool(
                "Download",
                tr("下载", "Download"),
                BLUE,
                labels,
                (live && !self.selected.is_empty()).then_some(Msg::Action("download"))
            ),
            tool(
                "FolderOpen",
                tr("打开下载目录", "Open downloads folder"),
                TOOL,
                false,
                Some(Msg::Action("openDownloads"))
            ),
            filter
        ]
        .align_y(Alignment::Center)
        .spacing(gap);
        let toolbar: Element<'_, Msg> = if narrow {
            column![nav, tools.width(Fill)]
                .spacing(4)
                .padding([5, 6])
                .into()
        } else {
            row![nav, tools]
                .align_y(Alignment::Center)
                .spacing(5)
                .padding([6, 8])
                .into()
        };
        let tree_width = (size.width * 0.2).clamp(if narrow { 106. } else { 136. }, 215.);
        let body = row![
            container(self.tree_view(tree_width, size.height))
                .style(|_| container::Style::default().background(TREE)),
            container(space().width(1).height(Fill))
                .style(|_| container::Style::default().background(EDGE)),
            self.list_view(size.width - tree_width - 1., size.height)
        ]
        .height(Fill);
        let mut explorer = column![
            container(toolbar)
                .width(Fill)
                .style(|_| container::Style::default().background(color!(0xf9fbfd))),
            horizontal_rule(),
            body
        ]
        .height(Fill);
        if self.partial || self.batch.is_some() || !self.selected.is_empty() {
            let hint = if self.partial {
                tr(" · 仅显示部分", " · Partial listing")
            } else if self.batch.is_some() {
                tr(" · 加载中…", " · Loading…")
            } else {
                ""
            };
            let total = self.order.len();
            let selected = self.selected.len();
            let caption = if english() {
                let noun = if total == 1 { "item" } else { "items" };
                let count = if selected == 0 {
                    String::new()
                } else {
                    format!(" · {selected} selected")
                };
                format!("   {total} {noun}{count}{hint}")
            } else {
                let count = if selected == 0 {
                    String::new()
                } else {
                    format!(" · 已选 {selected} 项")
                };
                format!("   共 {total} 项{count}{hint}")
            };
            explorer = explorer.push(text(caption).size(12).color(DIM));
        }
        let mut layers = stack![
            explorer,
            canvas(Anchor(self.press.is_some()))
                .width(Fill)
                .height(Fill)
        ]
        .width(Fill)
        .height(Fill);
        if let Some(ctx) = &self.context {
            layers = layers.push(self.actions(ctx, size.width, size.height));
        } else if self.bookmarks_open {
            layers = layers.push(self.favorites(size.width - 60., size.height));
        }
        layers.into()
    }

    pub(super) fn browser(&self) -> Element<'_, Msg> {
        responsive(move |size| self.layout(size)).into()
    }
}

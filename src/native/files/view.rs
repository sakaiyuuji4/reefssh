use super::*;
use iced::{
    Alignment, Border, Color, Fill, Font, Rectangle, Renderer, Size, Theme, color, mouse,
    widget::{
        button, canvas, column, container, mouse_area, opaque, pin, responsive, row, scrollable,
        space, stack, text, text_input, tooltip,
    },
};

const INK: Color = color!(0x274563);
const DIM: Color = color!(0x869bb3);
const BLUE: Color = color!(0x0867cc);
const BG: Color = color!(0xf4f8fc);
const EDGE: Color = color!(0xd8e3ee);
const ACTIVE: Color = color!(0xe3f0ff);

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

fn tile(label: &'static str, msg: Option<Msg>) -> Element<'static, Msg> {
    button(text(label).size(14))
        .padding([5, 7])
        .style(flat)
        .on_press_maybe(msg)
        .into()
}

fn glyph(folder: bool, link: bool) -> Element<'static, Msg> {
    if folder {
        let lip = container(space().width(7).height(3)).style(|_| {
            container::Style::default()
                .background(color!(0xeaa229))
                .border(Border::default().rounded(1))
        });
        let base = container(space().width(16).height(10)).style(|_| {
            container::Style::default()
                .background(color!(0xfabd45))
                .border(Border::default().rounded(2))
        });
        column![lip, base].width(18).into()
    } else {
        text(if link { "↗" } else { "▤" })
            .size(15)
            .width(18)
            .color(if link {
                color!(0x009779)
            } else {
                color!(0x4786bd)
            })
            .into()
    }
}

fn clip(value: String, w: f32, mono: bool) -> Element<'static, Msg> {
    let mut label = text(value).wrapping(text::Wrapping::None).size(13);
    if mono {
        label = label.font(Font::MONOSPACE);
    }
    container(label).width(w).clip(true).padding([0, 6]).into()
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
        let style = move |_: &Theme| {
            container::Style::default()
                .background(if target {
                    color!(0xcceadf)
                } else if chosen {
                    ACTIVE
                } else if alternate {
                    color!(0xf8fafc)
                } else {
                    Color::WHITE
                })
                .color(if chosen { BLUE } else { INK })
        };
        let mut area = mouse_area(
            container(content)
                .width(Fill)
                .center_y(ROW)
                .clip(true)
                .style(style),
        )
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
        let mut rows = column![space().height(first as f32 * ROW)].width(width);
        for i in first..end {
            let node = &tree.rows[i];
            let dir = tree.path(i);
            let current = self.path == dir;
            let label = if dir == "/" {
                "根目录".into()
            } else {
                display(basename(&dir))
            };
            let tint = if current {
                BLUE
            } else if node.loaded {
                INK
            } else {
                DIM
            };
            let name = row![
                glyph(true, false),
                text(label)
                    .size(13)
                    .wrapping(text::Wrapping::None)
                    .color(tint)
            ]
            .align_y(Alignment::Center)
            .spacing(3);
            let arrow: Element<'_, Msg> = if node.arrow {
                button(text(if node.open { "⌄" } else { "›" }).size(16))
                    .padding([1, 4])
                    .style(flat)
                    .width(19)
                    .on_press(Msg::Toggle(dir.clone()))
                    .into()
            } else {
                space().width(19).into()
            };
            rows = rows.push(
                row![
                    space().width(2. + node.depth as f32 * 13.),
                    arrow,
                    self.row_area(Target::folder(dir), name.into(), current, false)
                ]
                .height(ROW)
                .align_y(Alignment::Center),
            );
        }
        rows = rows.push(space().height((count - end) as f32 * ROW));
        scrollable(rows)
            .direction(scrollable::Direction::Both {
                horizontal: Default::default(),
                vertical: Default::default(),
            })
            .on_scroll(|v| Msg::TreeScroll(v.absolute_offset().y))
            .width(w)
            .height(Fill)
            .into()
    }

    fn list_view(&self, width: f32, h: f32) -> Element<'_, Msg> {
        let width = width.max(745.);
        let sizes = [width - 563., 89., 83., 164., 116., 111.];
        let mut header = row![].align_y(Alignment::Center).height(ROW);
        for (i, title) in [
            "文件名",
            "大小",
            "类型",
            "修改时间 (UTC)",
            "权限",
            "用户 / 组",
        ]
        .iter()
        .enumerate()
        {
            let active = self.sort == i;
            let arrow = if !active {
                ""
            } else if self.desc {
                " ↓"
            } else {
                " ↑"
            };
            header = header.push(
                button(text(format!("{title}{arrow}")).size(13).color(if active {
                    BLUE
                } else {
                    INK
                }))
                .width(sizes[i])
                .style(flat)
                .padding([4, 6])
                .on_press(Msg::Sort(i)),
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
            let mut editing = false;
            if let Some((path, name)) = &self.rename
                && path == &target.path
            {
                editing = true;
                cells = cells.push(
                    text_input("文件名", name)
                        .id(NAME)
                        .padding([2, 5])
                        .size(13)
                        .width(sizes[0])
                        .on_input(Msg::EditName)
                        .on_submit(Msg::ApplyName),
                );
            } else {
                let name = display(&item.name);
                let label = container(
                    row![
                        glyph(item.dir, item.link),
                        text(name.clone()).wrapping(text::Wrapping::None).size(13)
                    ]
                    .spacing(4)
                    .padding([0, 6])
                    .align_y(Alignment::Center),
                )
                .width(sizes[0])
                .clip(true);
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
                .push(clip(item.kind().into(), sizes[2], false))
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
                "等待文件服务"
            } else if self.filter.is_empty() {
                "空文件夹"
            } else {
                "没有匹配的文件"
            };
            rows = rows.push(container(text(caption).size(13).color(DIM)).padding(14));
        }
        let blank = Target::folder(self.path.clone());
        let list = mouse_area(
            container(
                scrollable(rows)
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
        let grid = column![
            container(header).style(|_| container::Style::default().background(color!(0xeaf1f9))),
            list
        ]
        .height(Fill)
        .width(width);
        scrollable(grid)
            .horizontal()
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn actions(&self, ctx: &Target, width: f32, height: f32) -> Element<'_, Msg> {
        let count = if ctx.tree { 1 } else { self.selected.len() };
        let single = count <= 1 && !self.blank_context;
        let mut menu = column![].spacing(1);
        let mut lines = 0;
        for (label, action, visible) in [
            ("打开", "open", single),
            ("预览", "preview", single && !ctx.dir && !ctx.link),
            ("刷新", "refresh", true),
            ("复制路径", "copy", true),
            (
                "下载到本机",
                "download",
                !self.blank_context && ctx.path != "/",
            ),
            ("新建文件夹", "mkdir", true),
            ("新建文件", "createFile", true),
            ("重命名", "rename", single && ctx.path != "/"),
            ("文件权限", "permissions", single && ctx.path != "/"),
        ] {
            if visible {
                menu = menu.push(
                    button(text(label).size(13))
                        .padding([3, 10])
                        .height(24)
                        .width(Fill)
                        .style(flat)
                        .on_press(Msg::Action(action)),
                );
                lines += 1;
            }
        }
        let h = (lines as f32 * 25. + 10.).min(height);
        let card = container(scrollable(menu).height(Fill))
            .padding(5)
            .width(158)
            .height(h)
            .style(|_| {
                container::Style::default()
                    .background(Color::WHITE)
                    .border(Border {
                        width: 1.,
                        color: EDGE,
                        radius: 6.into(),
                    })
            });
        let x = self.pointer.x.min((width - 160.).max(0.));
        let y = self.pointer.y.min((height - h).max(0.));
        let backdrop = mouse_area(space().width(Fill).height(Fill))
            .on_press(Msg::Cancel)
            .on_right_press(Msg::Cancel);
        stack![backdrop, pin(opaque(card)).x(x).y(y)].into()
    }

    fn layout(&self, size: Size) -> Element<'_, Msg> {
        let live = !self.disconnected && !self.path.is_empty();
        let active = live && self.pending.is_none();
        let mut toolbar = row![
            tile("←", (live && self.pos > 0).then_some(Msg::History(-1))),
            tile(
                "→",
                (live && self.pos + 1 < self.history.len()).then_some(Msg::History(1))
            ),
            tile(
                "↑",
                (live && self.path != "/").then(|| Msg::Navigate(parent(&self.path).into()))
            ),
            tile("主页", live.then(|| Msg::Navigate(".".into()))),
            text_input("绝对路径", &self.address)
                .id(ADDRESS)
                .on_input(Msg::Address)
                .on_submit(Msg::Go)
                .size(13)
                .padding([5, 7])
                .width(Fill),
            tile(
                "刷新",
                (!self.disconnected).then(|| Msg::Navigate(if live {
                    self.path.clone()
                } else {
                    ".".into()
                }))
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(3)
        .padding([4, 5]);
        if active {
            toolbar = toolbar.push(
                iced::widget::pick_list(["文件夹", "文件"], None::<&'static str>, |label| {
                    Msg::Create(if label == "文件夹" {
                        "mkdir"
                    } else {
                        "createFile"
                    })
                })
                .placeholder("新建")
                .width(75)
                .padding([5, 6])
                .text_size(13),
            );
        }
        toolbar = toolbar
            .push(tile("上传", live.then_some(Msg::Action("upload"))))
            .push(tile(
                "传文件夹",
                live.then_some(Msg::Action("uploadFolder")),
            ))
            .push(tile(
                "下载",
                (live && !self.selected.is_empty()).then_some(Msg::Action("download")),
            ));
        if size.width > 720. {
            toolbar = toolbar.push(tile("下载目录", Some(Msg::Action("openDownloads"))));
        }
        toolbar = toolbar.push(
            text_input("筛选文件", &self.filter)
                .on_input(Msg::Filter)
                .size(13)
                .padding([5, 7])
                .width(if size.width < 780. { 90 } else { 141 }),
        );
        let tree_width = (size.width * 0.2).clamp(118., 218.);
        let body = row![
            self.tree_view(tree_width, size.height),
            container(space().width(1).height(Fill))
                .style(|_| container::Style::default().background(EDGE)),
            self.list_view(size.width - tree_width - 1., size.height)
        ]
        .height(Fill);
        let mut explorer = column![
            container(toolbar)
                .width(Fill)
                .style(|_| container::Style::default().background(BG)),
            body
        ]
        .height(Fill);
        if self.partial || self.batch.is_some() || !self.selected.is_empty() {
            let hint = if self.partial {
                " · 仅显示部分"
            } else if self.batch.is_some() {
                " · 加载中…"
            } else {
                ""
            };
            let count = if self.selected.is_empty() {
                String::new()
            } else {
                format!(" · 已选 {} 项", self.selected.len())
            };
            explorer = explorer.push(
                text(format!("   共 {} 项{count}{hint}", self.order.len()))
                    .size(12)
                    .color(DIM),
            );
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
        }
        layers.into()
    }

    pub(super) fn browser(&self) -> Element<'_, Msg> {
        responsive(move |size| self.layout(size)).into()
    }
}

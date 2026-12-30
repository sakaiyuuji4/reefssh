use super::dialogs::{Move, Permissions};
use super::*;

impl Files {
    fn navigate(&mut self, path: &str, pos: Option<usize>) -> Vec<Value> {
        if self.disconnected {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        if !matches!(path, "." | "..") && !path.starts_with('/') {
            return vec![toast(tr("请输入绝对路径", "Enter an absolute path"))];
        }
        // Manual navigation wins even while the requested listing is in flight.
        self.bookmarks_open = false;
        self.command_started(false);
        self.context = None;
        self.click = None;
        self.rename = None;
        self.pending_pos = pos;
        vec![json!({"op":"list","path":path})]
    }

    fn open(&mut self, item: Target) -> Vec<Value> {
        if self.disconnected {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        if item.dir {
            return self.navigate(&item.path, None);
        }
        self.token = self.token.wrapping_add(1);
        self.open_pending = Some((self.token, item.path.clone()));
        vec![json!({"op":"open","path":item.path,"openId":self.token})]
    }

    fn drag_target(&mut self, source: Target, target: Target) -> Vec<Value> {
        if !target.dir {
            return vec![toast(tr("请拖到文件夹上", "Drop onto a folder"))];
        }
        if self.disconnected || self.moving() {
            return vec![toast(tr("当前无法移动", "Can't move items right now"))];
        }
        let paths = if source.tree || !self.selected.contains(basename(&source.path)) {
            vec![source.path]
        } else if let Some(paths) = self.selected_paths() {
            paths
        } else {
            return vec![toast(tr(
                "路径过长，请分批操作",
                "Paths are too long. Select fewer items.",
            ))];
        };
        if paths.is_empty() {
            return vec![];
        }
        if paths.iter().any(|p| p == "/" || within(&target.path, p)) {
            return vec![toast(tr(
                "不能移动根目录，也不能移到自身或子目录",
                "You can't move the root folder or move a folder into itself or a subfolder.",
            ))];
        }
        if paths.iter().any(|p| parent(p) == target.path) {
            return vec![toast(tr("已在此目录中", "Already in this folder"))];
        }
        self.dialog = Some(Dialog::Move(Move {
            paths,
            target: target.path,
            done: 0,
            stop: false,
        }));
        vec![]
    }

    fn press(&mut self, item: Target, on_name: bool) {
        self.context = None;
        self.rename = None;
        self.hover = None;
        // Decide on press so holding the second click past the timer
        // cannot turn a double click into a rename. Release still handles drags.
        let previous = self
            .click
            .take()
            .filter(|c| c.path == item.path && !item.tree);
        let intent = match previous.map(|c| c.released.elapsed()) {
            Some(gap) if gap < DOUBLE_CLICK => ClickIntent::Open,
            Some(gap)
                if on_name
                    && gap >= Duration::from_millis(550)
                    && gap < Duration::from_secs(3)
                    && self.selected.len() == 1
                    && self.selected.contains(basename(&item.path)) =>
            {
                ClickIntent::Rename
            }
            _ => ClickIntent::Select,
        };
        self.press = Some((item, intent));
    }

    pub fn rename_deadline(&self) -> Option<Instant> {
        self.click
            .as_ref()
            .filter(|c| c.rename)
            .map(|c| c.released + DOUBLE_CLICK)
    }

    pub fn cancel_click(&mut self) {
        self.click = None;
        self.press = None;
    }

    pub fn rename_after(&mut self, deadline: Instant) -> Vec<Value> {
        let Some(click) = self
            .click
            .take_if(|c| c.rename && c.released + DOUBLE_CLICK == deadline)
        else {
            return vec![];
        };
        if self.can_follow()
            && self.selected.len() == 1
            && let Some(item) = self.chosen()
            && item.path == click.path
        {
            return self.start_name("rename", item);
        }
        vec![]
    }

    fn release(&mut self, item: Target) -> Vec<Value> {
        let Some((src, intent)) = self.press.take() else {
            return vec![];
        };
        if src.path != item.path {
            return self.drag_target(src, item);
        }
        if src.tree {
            return self.navigate(&item.path, None);
        }
        if parent(&item.path) != self.path {
            return vec![];
        }
        let name = basename(&item.path);
        if self.modifiers.command() || self.modifiers.shift() {
            self.select(name, self.modifiers.command(), self.modifiers.shift());
            return vec![];
        }
        self.select(name, false, false);
        if matches!(intent, ClickIntent::Open) {
            return self.open(item);
        }
        // A slow second click may itself be the start of a double click.
        self.click = Some(Click {
            path: item.path,
            released: Instant::now(),
            rename: matches!(intent, ClickIntent::Rename),
        });
        vec![]
    }

    fn start_name(&mut self, op: &'static str, item: Target) -> Vec<Value> {
        if self.pending.is_some() {
            return vec![toast(tr(
                "请等待上次操作完成",
                "Wait for the previous operation to finish",
            ))];
        }
        if self.disconnected {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        let path = item.path;
        let mut name = String::new();
        if op == "rename" {
            if path == "/" {
                return vec![toast(tr(
                    "不能重命名根目录",
                    "Can't rename the root folder",
                ))];
            }
            name = basename(&path).into();
            if !item.tree && !name.chars().any(char::is_control) {
                self.rename = Some((path, name));
                return vec![focus(NAME)];
            }
        }
        let path = if op != "rename" && !item.dir {
            parent(&path).to_owned()
        } else {
            path
        };
        self.dialog = Some(Dialog::Name { op, path, name });
        vec![focus(NAME)]
    }

    fn submit_name(&mut self) -> Vec<Value> {
        if self.moving() || self.disconnected {
            return vec![];
        }
        let (op, path, name) = if let Some((path, name)) = &self.rename {
            ("rename", path, name)
        } else if let Some(Dialog::Name { op, path, name }) = &self.dialog {
            (*op, path, name)
        } else {
            return vec![];
        };
        if op == "bookmarkName" {
            if name.chars().count() > 64 || name.chars().any(char::is_control) {
                return vec![toast(tr("名称最多 64 个字符", "Maximum 64 characters"))];
            }
            let cmd = json!({"op":"directoryBookmark","path":path,"saved":true,"name":name.trim()});
            self.dismiss();
            self.bookmarks_open = true;
            self.bookmark_offset = 0.;
            return vec![cmd];
        }
        if name.trim().is_empty()
            || matches!(name.as_str(), "." | "..")
            || name.contains('/')
            || name.chars().any(char::is_control)
        {
            return vec![toast(tr(
                "请输入有效名称，不能含斜杠或控制字符",
                "Enter a valid name without slashes or control characters",
            ))];
        }
        if op == "rename" && basename(path) == name {
            self.dismiss();
            return vec![];
        }
        let dst = if op == "rename" {
            path.clone()
        } else {
            join(path, name)
        };
        self.pending = Some((op, dst.clone()));
        let cmd = if op == "rename" {
            json!({"op":op,"path":dst,"name":name})
        } else {
            json!({"op":op,"path":dst,"manualRefresh":true})
        };
        self.error.clear();
        self.rename = None;
        vec![cmd]
    }

    fn bookmark(&mut self, path: String, saved: bool) -> Vec<Value> {
        self.click = None;
        self.blank_context = false;
        vec![json!({"op":"directoryBookmark","path":path,"saved":saved})]
    }

    fn action(&mut self, op: &'static str) -> Vec<Value> {
        if self.path.is_empty() {
            if op == "refresh" {
                return self.navigate(".", None);
            }
            return vec![toast(tr("等待文件服务", "Waiting for SFTP"))];
        }
        let item = self
            .context
            .take()
            .or_else(|| self.chosen())
            .unwrap_or_else(|| Target::folder(self.path.clone()));
        self.click = None;
        if self.disconnected && !matches!(op, "copy" | "openDownloads") {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        match op {
            "open" => self.open(item),
            "terminalCd" if item.dir => {
                self.dismiss();
                vec![json!({"op":"terminalCd","path":item.path})]
            }
            "directoryUsage" if item.dir && !item.link => {
                self.token = self.token.wrapping_add(1);
                self.error.clear();
                self.dialog = Some(Dialog::Usage {
                    path: item.path.clone(),
                    token: self.token,
                    result: None,
                });
                vec![json!({"op":op,"path":item.path,"token":self.token})]
            }
            "bookmark" | "unbookmark" if item.dir => self.bookmark(item.path, op == "bookmark"),
            "preview" if !item.dir && !item.link => self.start_preview(item.path, "head"),
            "mkdir" | "rename" | "createFile" => self.start_name(op, item),
            "permissions" if item.path != "/" => {
                if self.moving() {
                    return vec![];
                }
                self.dialog = Some(Dialog::Mode(Permissions {
                    path: item.path.clone(),
                    mode: String::new(),
                    attrs: Value::Null,
                }));
                vec![json!({"op":op,"path":item.path})]
            }
            "upload" | "uploadFolder" => {
                vec![json!({"op":"upload","path":self.path,"folders":op=="uploadFolder"})]
            }
            "openDownloads" => vec![json!({"op":"openDownloads"})],
            "refresh" if item.tree && item.path != self.path => {
                vec![json!({"op":"tree","path":item.path})]
            }
            "refresh" => self.navigate(&self.path.clone(), None),
            "copy" | "download" => {
                let paths = if item.tree {
                    vec![item.path]
                } else if let Some(paths) = self.selected_paths() {
                    paths
                } else {
                    return vec![toast(tr(
                        "路径过长，请分批操作",
                        "Paths are too long. Select fewer items.",
                    ))];
                };
                if paths.is_empty() {
                    return vec![];
                }
                if op == "copy" {
                    vec![json!({"op":"copy","text":paths.join("\n")})]
                } else if paths[0] == "/" {
                    vec![toast(tr(
                        "请选择要下载的文件或文件夹",
                        "Select files or folders to download",
                    ))]
                } else {
                    vec![json!({"op":"download","path":paths[0],"paths":paths})]
                }
            }
            _ => vec![],
        }
    }

    pub(super) fn start_preview(&mut self, path: String, mode: &'static str) -> Vec<Value> {
        if self.disconnected {
            return vec![toast(tr("连接已断开", "Disconnected"))];
        }
        self.token = self.token.wrapping_add(1);
        self.error.clear();
        let mut p = Preview::new(path, self.token, mode);
        p.checked =
            matches!(&self.dialog, Some(Dialog::Preview(old)) if old.checked && old.path == p.path);
        let mut out = p.request(true);
        out.push(p.initial_scroll(self.dialog.as_ref()));
        self.dialog = Some(Dialog::Preview(p));
        out
    }

    pub(super) fn handle(&mut self, msg: Msg) -> Vec<Value> {
        if let Some(Dialog::Preview(p)) = &mut self.dialog
            && let Some(request) = &p.stream
        {
            match msg {
                Msg::Cancel => {
                    let out = self.pause_stream();
                    self.dismiss();
                    return out;
                }
                Msg::More if !p.paused => return self.pause_stream(),
                Msg::More | Msg::Preview("live") => {
                    let request = request.clone();
                    return self.start_stream(request);
                }
                Msg::StreamLines(lines) if STREAM_LINES.contains(&lines) => {
                    let mut request = request.clone();
                    request["lines"] = json!(lines);
                    return self.start_stream(request);
                }
                Msg::Follow => {
                    p.follow = true;
                    p.set_offset(p.max_scroll());
                    return vec![p.scroll_vertical()];
                }
                Msg::Export | Msg::PreviewScroll { .. } | Msg::LogQuery(_) | Msg::LogLevel(_) => {}
                _ => return vec![],
            }
        }
        if matches!(&self.dialog, Some(Dialog::Preview(_)))
            && !matches!(
                &msg,
                Msg::Preview(_)
                    | Msg::LogQuery(_)
                    | Msg::LogLevel(_)
                    | Msg::PreviewScroll { .. }
                    | Msg::PreviewWheel(_)
                    | Msg::More
                    | Msg::Follow
                    | Msg::EditSegment
                    | Msg::EditExternal
                    | Msg::StopExternal
                    | Msg::KeepExternal
                    | Msg::Cancel
                    | Msg::Edit(_)
                    | Msg::Save
                    | Msg::CancelSegment
                    | Msg::CopyDraft
                    | Msg::Compare
                    | Msg::DiffPage(_)
                    | Msg::Export
                    | Msg::Discard
            )
        {
            return vec![];
        }
        match msg {
            Msg::EditPath => {
                self.click = None;
                if !self.editing_path {
                    self.address = self.path.clone();
                }
                self.editing_path = true;
                return vec![focus(ADDRESS)];
            }
            Msg::Go => {
                let address = self.address.clone();
                return self.navigate(if address.is_empty() { "." } else { &address }, None);
            }
            Msg::Address(address) => self.address = address,
            Msg::Navigate(path) => return self.navigate(&path, None),
            Msg::ToggleBookmarks => {
                self.dismiss();
                self.bookmarks_open = true;
                self.bookmark_offset = 0.;
            }
            Msg::NameBookmark(path) => {
                self.dismiss();
                let name = self.bookmark_names[path.as_str()]
                    .as_str()
                    .unwrap_or_else(|| if path == "/" { "/" } else { basename(&path) })
                    .to_owned();
                self.dialog = Some(Dialog::Name {
                    op: "bookmarkName",
                    path,
                    name,
                });
                return vec![focus(NAME)];
            }
            Msg::BookmarkScroll(y) => self.bookmark_offset = y,
            Msg::SetBookmark(path, saved) => return self.bookmark(path, saved),
            Msg::History(direction) => {
                let index = self.pos.saturating_add_signed(direction as isize);
                if let Some(path) = self.history.get(index).cloned() {
                    return self.navigate(&path, Some(index));
                }
            }
            Msg::Filter(_) | Msg::Sort(_) => {
                if let Msg::Filter(s) = msg {
                    self.filter = s;
                } else if let Msg::Sort(key) = msg {
                    self.desc = if key == self.sort {
                        !self.desc
                    } else {
                        matches!(key, 1 | 3)
                    };
                    self.sort = key;
                }
                self.change_order();
                self.offset = 0.;
                self.dismiss();
                return vec![scroll(LIST, 0.)];
            }
            Msg::Scroll(y, h) => {
                if y != self.offset {
                    self.click = None;
                }
                self.offset = y;
                self.height = h;
            }
            Msg::TreeScroll(y) => self.tree_offset = y,
            Msg::Toggle(path) => {
                self.tree_index.take();
                if !self.expanded.remove(&path) {
                    self.expanded.insert(path);
                }
            }
            Msg::Press(item) => self.press(item, false),
            Msg::PressName(item) => self.press(item, true),
            Msg::Release(item) => return self.release(item),
            Msg::AbortDrag => self.press = None,
            Msg::Hover(target) => self.hover = target,
            Msg::Mouse(p) => self.pointer = p,
            Msg::BlankContext => {
                self.dismiss();
                self.context = Some(Target::folder(self.path.clone()));
                self.blank_context = true;
            }
            Msg::Context(item) => {
                if !item.tree && !self.selected.contains(basename(&item.path)) {
                    self.select(basename(&item.path), false, false)
                }
                self.dismiss();
                self.context = Some(item);
            }
            Msg::Reset => {
                self.editing_path = false;
                self.selected.clear();
                self.anchor.clear();
                self.current.clear();
                self.dismiss();
            }
            Msg::Create(op) => {
                self.dismiss();
                return self.start_name(op, Target::folder(self.path.clone()));
            }
            Msg::Action(op) => return self.action(op),
            Msg::EditName(value) => {
                if let Some((_, name)) = &mut self.rename {
                    *name = value;
                } else if let Some(Dialog::Name { name, .. }) = &mut self.dialog {
                    *name = value;
                }
            }
            Msg::ApplyName => return self.submit_name(),
            Msg::ConfirmMove => {
                if !self.moving()
                    && !self.disconnected
                    && let Some(Dialog::Move(work)) = &self.dialog
                {
                    let path = work.paths[work.done].clone();
                    self.pending = Some(("move", path.clone()));
                    return vec![json!({"op":"move","path":path,"target":work.target})];
                }
            }
            Msg::Mode(value) => {
                if let Some(Dialog::Mode(perms)) = &mut self.dialog
                    && value.len() <= 4
                {
                    perms.mode = value;
                }
            }
            Msg::ModeBit(bit) => {
                if let Some(Dialog::Mode(perms)) = &mut self.dialog
                    && let Some(prev) = perms.parsed()
                {
                    perms.mode = format!("{:03o}", prev ^ bit);
                }
            }
            Msg::ApplyMode => {
                if !self.moving()
                    && !self.disconnected
                    && let Some(Dialog::Mode(perms)) = &self.dialog
                    && let Some(cmd) = perms.request()
                {
                    self.pending = Some(("chmod", perms.path.clone()));
                    return vec![cmd];
                }
            }
            Msg::Edit(action) => {
                if let Some(ed) = self.dialog.as_mut().and_then(Dialog::editor_mut)
                    && let Some(message) = ed.apply(action, &mut self.error)
                {
                    return vec![message];
                }
            }
            Msg::Save => {
                if let Some(ed) = self.dialog.as_mut().and_then(Dialog::editor_mut)
                    && !self.disconnected
                    && !ed.blocked
                {
                    self.error.clear();
                    return ed.request();
                }
            }
            Msg::CancelSegment => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && let Some(ed) = &mut p.edit
                    && ed.pending
                    && matches!(ed.phase, "upload" | "building")
                {
                    ed.phase = "cancel";
                    return vec![json!({"op":"cancelSegment","path":p.path,"token":p.token})];
                }
            }
            Msg::Export => return vec![json!({"op":"exportPreview"})],
            Msg::Compare => {
                if let Some(ed) = self.dialog.as_mut().and_then(Dialog::editor_mut) {
                    let resume = ed.comparison.is_some() && !ed.pending;
                    if let Some(message) = ed.compare(false) {
                        return vec![message];
                    }
                    if resume {
                        return vec![json!({"op":"fileFocus","widget":"sftp-editor"})];
                    }
                }
            }
            Msg::DiffPage(page) => {
                if let Some(ed) = self.dialog.as_mut().and_then(Dialog::editor_mut)
                    && let Some(diff) = &mut ed.comparison
                {
                    diff.set_page(page);
                }
            }
            Msg::CopyDraft => {
                if let Some(ed) = self.dialog.as_ref().and_then(Dialog::editor) {
                    return vec![json!({"op":"copy","text":ed.content.text()})];
                }
            }
            Msg::Discard => {
                if self
                    .dialog
                    .as_ref()
                    .and_then(Dialog::editor)
                    .is_some_and(|ed| ed.discard && !ed.pending)
                {
                    self.error.clear();
                    if let Some(Dialog::Preview(p)) = &mut self.dialog {
                        p.edit = None;
                        return vec![p.scroll_vertical()];
                    }
                    self.dialog = None;
                }
            }
            Msg::StreamLines(_) => {}
            Msg::LogQuery(mut q) => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.mode == "live"
                {
                    q.truncate(q.floor_char_boundary(1024));
                    p.filter.query = q;
                    return p.refilter();
                }
            }
            Msg::LogLevel(level) => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.mode == "live"
                {
                    p.filter.level = level;
                    return p.refilter();
                }
            }
            Msg::Preview(mode) => {
                if let Some(Dialog::Preview(p)) = &self.dialog
                    && p.edit.is_none()
                    && p.sync.is_none()
                {
                    return self.start_preview(p.path.clone(), mode);
                }
            }
            Msg::EditSegment => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && !self.disconnected
                {
                    return p.edit_visible();
                }
            }
            Msg::EditExternal => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && !self.disconnected
                    && p.sync.is_none()
                    && (!p.pending || !p.rows.is_empty())
                {
                    if p.edit.as_ref().is_some_and(|ed| ed.changed || ed.pending) {
                        return vec![toast(tr(
                            "请先保存或放弃本段修改",
                            "Save or discard your edits first.",
                        ))];
                    }
                    self.error.clear();
                    let restore = p.edit.take().is_some();
                    p.local_path.clear();
                    p.sync = Some(SyncState::Opening);
                    let mut out = vec![json!({"op":"externalEdit","token":p.token,"path":p.path})];
                    if restore {
                        out.push(p.scroll_vertical());
                    }
                    return out;
                }
            }
            Msg::StopExternal => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && matches!(
                        p.sync,
                        Some(SyncState::Opening | SyncState::Watching | SyncState::Saved)
                    )
                {
                    p.close_after_stop = p.confirm_close;
                    p.confirm_close = false;
                    p.sync = Some(SyncState::Stopping);
                    return vec![json!({"op":"externalStop","token":p.token,"path":p.path})];
                }
            }
            Msg::KeepExternal => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog {
                    p.confirm_close = false;
                }
            }
            Msg::More => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.edit.is_none()
                    && p.sync.is_none()
                {
                    if p.mode == "live" {
                        return p.toggle_pause();
                    }
                    return p.request(false);
                }
            }
            Msg::Follow => {
                if let Some(Dialog::Preview(p)) = &self.dialog
                    && p.mode == "live"
                    && p.sync.is_none()
                    && !p.failed
                    && p.edit.is_none()
                {
                    let mut out = self.start_preview(p.path.clone(), "live");
                    out.push(toast(tr(
                        "已跳过较早记录，正在读取最新内容",
                        "Skipped older entries. Loading the latest content.",
                    )));
                    return out;
                }
            }
            Msg::PreviewScroll { x, y, rest, width } => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.edit.is_none()
                {
                    let old = p.offset;
                    p.set_offset(y);
                    // A wide row can leave the virtualized window on append.
                    // Keep its scroll range until the reader returns to the left edge.
                    p.min_width = if x > 0. { width } else { 0. };
                    p.follow = rest <= 1.;
                    if (p.mode == "tail" && y <= 1. && y < old)
                        || (p.mode == "head" && rest <= 1. && y > old)
                    {
                        return p.request(false);
                    }
                }
            }
            Msg::PreviewWheel(delta) => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && !self.modifiers.shift()
                {
                    return p.wheel(delta);
                }
            }
            Msg::Cancel => {
                if matches!(self.dialog, Some(Dialog::Usage { result: None, .. })) {
                    self.dismiss();
                    return vec![json!({"op":"cancelUsage"})];
                }
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.edit.as_ref().is_some_and(|ed| !ed.changed && !ed.pending)
                {
                    p.edit = None;
                    self.error.clear();
                    return vec![p.scroll_vertical()];
                }
                self.dismiss();
            }
        }
        vec![]
    }

    pub(super) fn handle_key(&mut self, key: keyboard::Event) -> Vec<Value> {
        if let keyboard::Event::ModifiersChanged(m) = key {
            self.modifiers = m;
            return vec![];
        }
        let keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        } = key
        else {
            return vec![];
        };
        self.modifiers = modifiers;
        self.click = None;
        if key == Key::Named(Named::Escape) {
            if self.cancel_path() {
                return vec![];
            }
            if self.dialog.is_some()
                || self.rename.is_some()
                || self.context.is_some()
                || self.bookmarks_open
                || self.press.is_some()
            {
                return self.handle(Msg::Cancel);
            }
            return self.handle(Msg::Reset);
        }
        if let Some(d) = &self.dialog {
            if d.editor().is_some()
                && modifiers.command()
                && matches!(key.as_ref(), Key::Character("s" | "S"))
            {
                return self.handle(Msg::Save);
            }
            if let Dialog::Preview(p) = d
                && p.edit.is_none()
                && p.sync.is_none()
                && matches!(
                    (p.mode, key.as_ref()),
                    ("tail", Key::Named(Named::PageUp | Named::ArrowUp))
                        | ("head", Key::Named(Named::PageDown | Named::ArrowDown))
                )
            {
                return self.handle(Msg::More);
            }
            return vec![];
        }
        if self.rename.is_some() {
            return vec![];
        }
        match key.as_ref() {
            Key::Named(Named::F5) => self.action("refresh"),
            Key::Character("d") if modifiers.alt() => self.handle(Msg::EditPath),
            Key::Character("a") if modifiers.command() => {
                self.selected = self
                    .order
                    .iter()
                    .map(|&i| self.list[i].name.clone())
                    .collect();
                self.current = self
                    .order
                    .first()
                    .map(|&i| self.list[i].name.clone())
                    .unwrap_or_default();
                self.anchor = self.current.clone();
                vec![]
            }
            Key::Character("c") if modifiers.command() && !self.selected.is_empty() => {
                self.action("copy")
            }
            Key::Named(Named::F2) if self.selected.len() == 1 => self.action("rename"),
            Key::Named(Named::Enter) if !repeat && self.selected.len() == 1 => self.action("open"),
            Key::Named(Named::Backspace) if !repeat && self.path != "/" => {
                self.navigate(&parent(&self.path).to_owned(), None)
            }
            Key::Named(k @ (Named::Home | Named::End | Named::ArrowDown | Named::ArrowUp))
                if !self.order.is_empty() =>
            {
                let n = self.order.len();
                let index = self
                    .order
                    .iter()
                    .position(|&i| self.list[i].name == self.current);
                let i = match k {
                    Named::End => n - 1,
                    Named::Home => 0,
                    Named::ArrowUp => index.unwrap_or_default().saturating_sub(1),
                    _ => index.map_or(0, |i| (i + 1).min(n - 1)),
                };
                let name = self.list[self.order[i]].name.clone();
                self.select(&name, false, modifiers.shift());
                let top = i as f32 * ROW;
                let y = if top < self.offset {
                    top
                } else {
                    (top + ROW - self.height.max(ROW)).max(self.offset)
                };
                if y != self.offset {
                    self.offset = y;
                    vec![scroll(LIST, y)]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        }
    }
}

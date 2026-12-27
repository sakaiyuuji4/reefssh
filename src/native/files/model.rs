use super::*;

#[derive(Debug, Clone)]
pub struct Target {
    pub path: String,
    pub dir: bool,
    pub link: bool,
    pub tree: bool,
}

impl Target {
    pub fn folder(path: String) -> Self {
        Self {
            path,
            dir: true,
            link: false,
            tree: true,
        }
    }
}

#[derive(Clone)]
pub(super) struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub mtime: u64,
    pub mode: String,
    pub uid: Option<u64>,
    pub gid: Option<u64>,
}

fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

pub(super) fn join(path: &str, name: &str) -> String {
    format!("{}/{}", path.trim_end_matches('/'), name)
}

pub(super) fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

pub(super) fn within(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|s| s.starts_with('/'))
}

// Do not let a filename add a line or reverse the direction of a confirmation message.
pub(super) fn display(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            output.extend(ch.escape_unicode());
        } else {
            output.push(ch);
        }
    }
    output
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryKind {
    Folder,
    Symlink,
    File,
    Archive,
    Text,
    Config,
    Script,
}

impl EntryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Folder => tr("文件夹", "Folder"),
            Self::Symlink => tr("符号链接", "Link"),
            Self::File => tr("文件", "File"),
            Self::Archive => tr("压缩文件", "Archive"),
            Self::Text => tr("文本文件", "Text file"),
            Self::Config => tr("配置文件", "Config file"),
            Self::Script => tr("脚本文件", "Script"),
        }
    }
}

impl Entry {
    fn parse(item: &Value) -> Option<Self> {
        let name = field(item, "name");
        valid(name).then(|| Self {
            name: name.to_owned(),
            dir: item["dir"] == true,
            link: item["link"] == true,
            size: item["size"].as_u64().unwrap_or_default(),
            mtime: item["mtime"].as_u64().unwrap_or_default(),
            mode: field(item, "mode").to_owned(),
            uid: item["uid"].as_u64(),
            gid: item["gid"].as_u64(),
        })
    }
    pub fn target(&self, base: &str) -> Target {
        Target {
            path: join(base, &self.name),
            dir: self.dir,
            link: self.link,
            tree: false,
        }
    }

    pub fn kind(&self) -> EntryKind {
        if self.dir {
            return EntryKind::Folder;
        }
        if self.link {
            return EntryKind::Symlink;
        }
        let Some((_, suffix)) = self.name.rsplit_once('.') else {
            return EntryKind::File;
        };
        let mut extension = [0; 4];
        let Some(ext) = extension.get_mut(..suffix.len()) else {
            return EntryKind::File;
        };
        ext.copy_from_slice(suffix.as_bytes());
        ext.make_ascii_lowercase();
        match &*ext {
            b"zip" | b"rar" | b"gz" | b"tar" | b"xz" | b"7z" => EntryKind::Archive,
            b"txt" | b"md" | b"log" => EntryKind::Text,
            b"json" | b"xml" | b"yml" | b"yaml" | b"toml" | b"ini" | b"conf" => EntryKind::Config,
            b"sh" | b"js" | b"py" => EntryKind::Script,
            _ => EntryKind::File,
        }
    }
    pub fn size_text(&self) -> String {
        if self.dir {
            return String::new();
        }
        if self.size < 1024 {
            return format!("{} B", self.size);
        }
        let mut bytes = self.size as f64;
        let mut unit = "B";
        for label in ["KB", "MB", "GB", "TB", "PB", "EB"] {
            bytes /= 1024.;
            unit = label;
            if bytes < 1024. {
                break;
            }
        }
        format!("{bytes:.1} {unit}")
    }

    pub fn owner(&self) -> String {
        let id = |n: Option<u64>| n.map(|n| n.to_string()).unwrap_or_else(|| "—".into());
        format!("{} / {}", id(self.uid), id(self.gid))
    }

    pub fn date(&self) -> String {
        if self.mtime == 0 || self.mtime > u32::MAX as u64 {
            return "—".into();
        }
        // SFTP v3 timestamps are unsigned Unix seconds. Count complete years and
        // months in UTC; only 1970 through 2106 can be represented.
        let mut days = self.mtime / 86_400;
        let mut year = 1970;
        let leap = |year: u64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        loop {
            let len = 365 + u64::from(leap(year));
            if days < len {
                break;
            }
            days -= len;
            year += 1;
        }
        let mut month = 1;
        for len in [
            31,
            28 + u64::from(leap(year)),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ] {
            if days < len {
                break;
            }
            days -= len;
            month += 1;
        }
        format!(
            "{year}/{month:02}/{:02} {:02}:{:02}",
            days + 1,
            self.mtime / 3600 % 24,
            self.mtime / 60 % 60
        )
    }
}

pub(super) struct Folder {
    pub path: String,
    pub children: Vec<String>,
    pub partial: bool,
    cost: usize,
}

impl Files {
    pub(super) fn change_order(&mut self) {
        let list = &self.list;
        let filter = self.filter.to_lowercase();
        let mut indices: Vec<_> = (0..list.len())
            .filter(|i| filter.is_empty() || list[*i].name.to_lowercase().contains(&filter))
            .collect();
        let sort = self.sort;
        indices.sort_unstable_by(|a, b| {
            let (a, b) = (&list[*a], &list[*b]);
            b.dir.cmp(&a.dir).then_with(|| {
                let order = match sort {
                    1 => a.size.cmp(&b.size),
                    2 => a.kind().label().cmp(b.kind().label()),
                    3 => a.mtime.cmp(&b.mtime),
                    4 => a.mode.cmp(&b.mode),
                    5 => (a.uid, a.gid).cmp(&(b.uid, b.gid)),
                    _ => a.name.cmp(&b.name),
                }
                .then_with(|| a.name.cmp(&b.name));
                if self.desc { order.reverse() } else { order }
            })
        });
        if !self.selected.is_empty() {
            let names: HashSet<_> = indices.iter().map(|&i| list[i].name.as_str()).collect();
            self.selected.retain(|name| names.contains(name.as_str()));
            if !self.selected.contains(&self.current) {
                self.current = self.selected.iter().next().cloned().unwrap_or_default();
            }
            if !names.contains(self.anchor.as_str()) {
                self.anchor = self.current.clone();
            }
        }
        self.order = indices;
    }

    pub(super) fn select(&mut self, name: &str, additive: bool, shift: bool) {
        if !additive {
            self.selected.clear()
        }
        if shift && !self.order.is_empty() {
            let index = |key: &str| {
                self.order
                    .iter()
                    .position(|&i| self.list[i].name == key)
                    .unwrap_or(0)
            };
            let a = index(&self.anchor);
            let b = index(name);
            for &i in &self.order[a.min(b)..=a.max(b)] {
                self.selected.insert(self.list[i].name.clone());
            }
        } else {
            if !self.selected.remove(name) {
                self.selected.insert(name.to_owned());
            }
            self.anchor = name.to_owned();
        }
        self.current = if self.selected.contains(name) {
            name.into()
        } else {
            self.selected.iter().next().cloned().unwrap_or_default()
        };
    }

    pub(super) fn chosen(&self) -> Option<Target> {
        self.list
            .iter()
            .find(|item| item.name == self.current)
            .map(|item| item.target(&self.path))
    }

    pub(super) fn selected_paths(&self) -> Option<Vec<String>> {
        let mut paths = Vec::new();
        let mut budget = 12 * 1024 * 1024usize;
        let prefix = serde_json::to_string(&self.path).ok()?.len() + 2;
        for &i in &self.order {
            let name = &self.list[i].name;
            if self.selected.contains(name) {
                budget = budget.checked_sub(prefix + serde_json::to_string(name).ok()?.len())?;
                paths.push(join(&self.path, name));
            }
        }
        Some(paths)
    }

    pub(super) fn cache(&mut self, path: &str, names: impl Iterator<Item = String>, partial: bool) {
        let mut node = Folder {
            path: path.to_owned(),
            children: vec![],
            cost: path.len(),
            partial,
        };
        for name in names.filter(|s| valid(s)) {
            if node.children.len() >= 1600 || node.cost + name.len() > 128 * 1024 {
                node.partial = true;
                break;
            }
            node.cost += name.len();
            node.children.push(name);
        }
        node.children.sort();
        node.children.dedup();
        self.tree.retain(|f| f.path != path);
        self.tree.push_back(node);
        while self.tree.len() > 96
            || self.tree.iter().map(|f| f.cost).sum::<usize>() > 512 * 1024
            || self.tree.iter().map(|f| f.children.len()).sum::<usize>() > 4096
        {
            if let Some(old) = self.tree.pop_front() {
                self.expanded.remove(&old.path);
            }
        }
    }

    pub(super) fn listing(&mut self, m: &Value) -> Vec<Value> {
        let path = field(m, "path");
        if !path.starts_with('/') {
            return vec![];
        }
        let first = m["first"] != false;
        if first {
            self.batch = Some((path.to_owned(), vec![]));
        }
        let Some((expected, items)) = &mut self.batch else {
            return vec![];
        };
        if expected != path {
            return vec![];
        }
        if let Some(entries) = m["entries"].as_array() {
            items.extend(entries.iter().filter_map(Entry::parse));
        }
        let done = m["type"] == "files";
        let changed = path != self.path;
        if !done && !(first && changed) {
            return vec![];
        }
        self.list = if done {
            self.batch.take().unwrap().1
        } else {
            // Publish just the first page while the remaining slices arrive.
            items.clone()
        };
        self.listing_error.clear();
        let mut effects = vec![];
        if changed {
            self.command_started(false);
            self.path = path.into();
            self.offset = 0.;
            self.filter.clear();
            self.selected.clear();
            self.current.clear();
            self.anchor.clear();
            if let Some(index) = self
                .pending_pos
                .filter(|&i| self.history.get(i).is_some_and(|s| s == path))
            {
                self.pos = index;
            } else {
                self.history.truncate(self.pos + 1);
                self.history.push_back(path.into());
                if self.history.len() > 100 {
                    self.history.pop_front();
                }
                self.pos = self.history.len() - 1;
            }
            effects.push(scroll(LIST, 0.));
        }
        self.address = path.into();
        self.editing_path = false;
        self.pending_pos = None;
        self.click = None;
        self.rename = None;
        self.press = None;
        self.context = None;
        self.partial = m["partial"] == true;
        self.change_order();
        let names: Vec<_> = self
            .list
            .iter()
            .filter(|e| e.dir)
            .take(1601)
            .map(|e| e.name.clone())
            .collect();
        self.cache(path, names.into_iter(), !done || self.partial);
        self.expanded.insert(path.into());
        let mut cursor = path;
        for depth in 0..36 {
            if cursor == "/" {
                break;
            }
            cursor = parent(cursor);
            if let Some(index) = self.tree.iter().position(|f| f.path == cursor) {
                self.expanded.insert(cursor.into());
                let node = self.tree.remove(index).unwrap();
                self.tree.push_back(node);
            } else if depth < 8 {
                self.expanded.insert(cursor.into());
                self.cache(cursor, std::iter::empty(), true);
                effects.push(json!({"op":"tree","path":cursor}));
            }
        }
        if m["invalidEncoding"] == true {
            effects.push(skipped_names());
        } else if self.partial {
            effects.push(toast(tr(
                "仅显示部分项目，目录过大或含无效名称",
                "Partial listing. The folder is too large or contains invalid names.",
            )))
        }
        effects
    }
}

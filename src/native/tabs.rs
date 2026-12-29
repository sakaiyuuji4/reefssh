use super::*;

#[derive(Clone, Copy)]
pub(super) enum TabAction {
    Duplicate,
    Disconnect,
    Connect,
    Split,
    Unsplit,
    Close,
    CloseOthers,
    CloseAll,
}

#[derive(Clone, Copy)]
pub(super) enum Close {
    Tab(u64),
    Disconnect(u64),
    Others(u64),
    All,
    Quit,
    Install,
}

impl Close {
    pub(super) fn includes(self, id: u64) -> bool {
        match self {
            Self::Tab(target) | Self::Disconnect(target) => id == target,
            Self::Others(keep) => id != keep,
            Self::All | Self::Quit | Self::Install => true,
        }
    }
}

impl App {
    pub(super) fn in_split(&self, id: u64) -> bool {
        self.split.is_some_and(|panes| panes.contains(&id))
    }

    // Right-click a different tab to pick it explicitly. On the active tab
    // prefer the next connected tab, falling back to the previous one.
    fn split_pair(&self, id: u64) -> Option<[u64; 2]> {
        let ready = |id: &u64| {
            self.sessions
                .get(id)
                .is_some_and(|s| s.phase == Phase::Ready)
        };
        if !ready(&self.active) || !ready(&id) || self.in_split(id) {
            return None;
        }
        let other = if id != self.active {
            id
        } else {
            let i = self.pages.iter().position(|&p| p == id)?;
            *self.pages[i + 1..]
                .iter()
                .chain(self.pages[..i].iter().rev())
                .find(|p| ready(p))?
        };
        Some([self.active, other])
    }

    pub(super) fn tab_action_enabled(&self, id: u64, action: TabAction) -> bool {
        if self.checking.is_some() || !self.pages.contains(&id) {
            return false;
        }
        let session = self.sessions.get(&id);
        match action {
            TabAction::Duplicate => session.is_some(),
            TabAction::Disconnect => {
                session.is_some_and(|s| s.phase != Phase::Closed || s.retry.at.is_some())
            }
            TabAction::Connect => session.is_some_and(|s| s.phase == Phase::Closed),
            TabAction::Split => self.split_pair(id).is_some(),
            TabAction::Unsplit => self.in_split(id),
            TabAction::Close => session.is_some() || self.pages.len() > 1,
            TabAction::CloseOthers => self.pages.len() > 1,
            TabAction::CloseAll => !self.sessions.is_empty() || self.pages.len() > 1,
        }
    }

    pub(super) fn tab_action(&mut self, id: u64, action: TabAction) {
        // A server can disconnect while its menu is open.
        if !self.tab_action_enabled(id, action) {
            return;
        }
        self.panel = None;
        self.focus_terminal();
        match action {
            TabAction::Duplicate | TabAction::Connect => {
                let Some(s) = self.sessions.get(&id) else {
                    return;
                };
                let replace = matches!(action, TabAction::Connect);
                if replace && s.monitor.dirty() && !s.files.overlay_open() {
                    // A failed note write may belong to a process which exited
                    // before this tab disconnected. Keep it reachable offline.
                    self.activate(id);
                    self.term_focus = false;
                    if let Some(s) = self.sessions.get_mut(&id) {
                        s.monitor.update(monitor::Msg::Manage);
                    }
                    return self.notify(tr(
                        "请先处理未保存的备注",
                        "Save or discard the pending process note first",
                    ));
                }
                if replace
                    && (s.files.dirty()
                        || s.monitor.dirty()
                        || s.commands.dirty()
                        || self.plugins.dirty(id))
                {
                    self.notify(tr(
                        "请先处理未保存的修改",
                        "Save or discard your changes first",
                    ));
                    return;
                }
                // A new transport ID isolates delayed SSH events. Quick connect
                // retrieves credentials through the normal verified login flow.
                self.open_session(
                    s.profile.clone(),
                    String::new(),
                    true,
                    false,
                    replace.then_some(id),
                    0,
                );
            }
            TabAction::Disconnect => self.request_close(Close::Disconnect(id)),
            TabAction::Split => self.split = self.split_pair(id),
            TabAction::Unsplit => self.split = None,
            TabAction::Close => self.request_close(Close::Tab(id)),
            TabAction::CloseOthers => self.request_close(Close::Others(id)),
            TabAction::CloseAll => self.request_close(Close::All),
        }
    }
}

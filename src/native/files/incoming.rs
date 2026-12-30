use super::*;

fn remap(path: &mut String, from: &str, to: &str) {
    if !from.is_empty() && within(path, from) {
        path.replace_range(..from.len(), to)
    }
}

impl Files {
    fn reload(&mut self, dirs: &[&str]) -> Vec<Value> {
        if self.disconnected {
            return vec![];
        }
        let mut out = vec![];
        for (i, path) in dirs.iter().enumerate() {
            if path.is_empty() || dirs[..i].contains(path) {
                continue;
            }
            if self.path == *path {
                out.push(json!({"op":"list","path":path}));
            } else if self.tree.iter().any(|n| n.path == *path) {
                out.push(json!({"op":"tree","path":path}));
            }
        }
        out
    }

    fn mutation(&mut self, m: &Value) -> Vec<Value> {
        let Some((op, expected)) = &self.pending else {
            return vec![];
        };
        let kind = field(m, "type");
        let path = field(m, "path");
        let actual = match kind {
            "created" | "fileError" => field(m, "op"),
            "renamed" => "rename",
            "moved" => "move",
            "chmod" => "chmod",
            _ => return vec![],
        };
        if *op != actual || (!path.is_empty() && expected != path) {
            return vec![];
        }
        let (op, expected) = self.pending.take().unwrap();
        let path = expected.as_str();
        if kind == "fileError" {
            let reason = field(m, "text");
            let uncertain = m["unconfirmed"] == true;
            if op == "move" {
                let Some(Dialog::Move(work)) = self.dialog.take() else {
                    return vec![toast(reason)];
                };
                let mut out = self.reload(&[parent(path), &work.target]);
                let (done, total) = (work.done, work.paths.len());
                out.push(toast(if english() {
                    format!("Moved {done} of {total} · {reason}")
                } else {
                    format!("已移动 {done}/{total} 项 · {reason}")
                }));
                return out;
            }
            if uncertain {
                self.dismiss();
                let mut out = self.reload(&[parent(path)]);
                out.push(toast(reason));
                return out;
            }
            if self.dialog.is_some() {
                self.error = reason.into();
                return vec![];
            }
            return vec![toast(reason)];
        }
        if kind == "moved" || kind == "renamed" {
            let destination = field(m, "destination");
            if !destination.starts_with('/') {
                self.dismiss();
                return vec![toast(tr(
                    "无法核对目标路径，请刷新",
                    "Can't verify the destination. Refresh the folder.",
                ))];
            }
            if self.path == parent(path)
                && self.selected.remove(basename(path))
                && kind == "renamed"
            {
                self.current = basename(destination).into();
                self.anchor = self.current.clone();
                self.selected.insert(self.current.clone());
            }
            self.tree
                .retain(|node| !within(&node.path, path) && !within(&node.path, destination));
            self.expanded
                .retain(|p| !within(p, path) && !within(p, destination));
            let moved_current = within(&self.path, path);
            for item in &mut self.history {
                remap(item, path, destination)
            }
            if moved_current {
                remap(&mut self.path, path, destination);
                self.address = self.path.clone();
            }
            if kind == "moved"
                && let Some(Dialog::Move(work)) = &mut self.dialog
            {
                work.done += 1;
                if !work.stop && work.done < work.paths.len() {
                    let next = &work.paths[work.done];
                    self.pending = Some(("move", next.clone()));
                    return vec![json!({"op":"move","path":next,"target":work.target})];
                }
            }
            self.dismiss();
            let current = if moved_current {
                self.path.clone()
            } else {
                String::new()
            };
            return self.reload(&[parent(path), parent(destination), &current]);
        }
        self.dismiss();
        self.reload(&[parent(path)])
    }

    pub(super) fn incoming(&mut self, m: &Value) -> Vec<Value> {
        let path = field(m, "path");
        let op = field(m, "op");
        match field(m, "type") {
            "closed" => {
                self.disconnected = true;
                self.context = None;
                self.rename = None;
                self.cancel_click();
                self.open_pending = None;
                self.batch = None;
                self.expanded
                    .retain(|s| self.tree.iter().any(|f| &f.path == s));
                let mutation = self.pending.take().is_some();
                match &mut self.dialog {
                    Some(
                        Dialog::Editor(editor)
                        | Dialog::Preview(Preview {
                            edit: Some(editor), ..
                        }),
                    ) => {
                        self.error = if editor.pending {
                            tr("保存结果未知，请复制草稿，重连后核对远程文件。", "Save status unknown. Copy your draft, reconnect and check the remote file.")
                        } else {
                            tr("连接已断开，请复制草稿。", "Disconnected. Copy your draft.")
                        }
                        .into();
                        editor.pending = false;
                        editor.blocked = true;
                    }
                    Some(Dialog::Preview(p)) => {
                        p.failed = true;
                        p.pending = false;
                        p.confirm_close = false;
                        p.close_after_stop = false;
                        self.error = if p.sync.take().is_some() {
                            tr("连接已断开，全文同步已停止，请核对本地和远程文件。","Disconnected. Sync stopped. Compare your local file with the server.")
                        } else {
                            tr("连接已断开", "Disconnected")
                        }.into();
                        if !p.local_path.is_empty() {
                            self.error.push_str(tr(
                                " 若有未同步更改，请查看 ",
                                " For unsynced changes, check ",
                            ));
                            self.error.push_str(&p.local_path);
                        }
                    }
                    _ => self.dismiss(),
                }
                if mutation {
                    return vec![toast(tr(
                        "文件操作结果未确认，请重连后检查",
                        "File operation unconfirmed. Reconnect and check the file.",
                    ))];
                }
            }
            "files" | "fileBatch" => {
                // Link targets return a canonical directory path, not the path
                // we opened. A background list must not consume that request.
                if let Some(id) = m["openId"].as_u64() {
                    if self.open_pending.as_ref().map(|p| p.0) != Some(id) {
                        return vec![];
                    }
                    if m["type"] == "files" {
                        self.open_pending = None;
                    }
                }
                return self.listing(m);
            }
            "tree" => {
                let names = m["names"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from));
                self.cache(path, names, m["partial"] == true);
                if m["invalidEncoding"] == true {
                    return vec![skipped_names()];
                }
            }
            "editor" => {
                if !self
                    .open_pending
                    .as_ref()
                    .is_some_and(|(id, name)| m["openId"] == *id && name == path)
                {
                    return vec![];
                }
                self.open_pending = None;
                if self.dialog.is_some() || self.moving() {
                    return vec![toast(tr(
                        "请关闭当前面板后再打开文件",
                        "Close this panel before opening the file",
                    ))];
                }
                if !Editor::fits(field(m, "text"), 0) {
                    let mut out = self.start_preview(path.into(), "head");
                    out.push(toast(tr(
                        "行数或单行长度过大，已切换为分段预览",
                        "Too many lines or a line is too long. Opened a paged preview.",
                    )));
                    return out;
                }
                self.error.clear();
                self.dialog = Some(Dialog::Editor(Box::new(Editor::new(m))));
                return vec![json!({"op":"fileFocus","widget":"sftp-editor"})];
            }
            "fileTail" => {
                if let Some((token, id)) = self.tail
                    && m["token"] == token
                    && m["streamId"] == id
                    && let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.token == token
                    && p.mode == "live"
                    && p.stream.is_none()
                {
                    if m["done"] == true {
                        // Resume from the last acknowledged byte. Only a new
                        // preview or a verified rotation can re-enable tail.
                        self.tail = None;
                        p.tail_ready = false;
                        return p.request(false);
                    }
                    let mut out = p.append(m);
                    out.push(json!({"op":"fileTail","action":"ack","token":token,"streamId":id}));
                    return out;
                }
            }
            "streamData" => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.stream.is_some()
                    && !p.failed
                    && !p.paused
                    && m["streamId"] == p.token
                {
                    p.pending = false;
                    self.error = field(m, "error").to_owned();
                    p.failed = m["done"] == true || !self.error.is_empty();
                    let mut out = p.append(m);
                    if !p.failed {
                        out.push(json!({"op":"streamAck","streamId":p.token}));
                    }
                    return out;
                }
                if m["done"] != true {
                    return vec![json!({"op":"stopStream","streamId":m["streamId"]})];
                }
            }
            "preview" => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog {
                    return p.receive(m);
                }
            }
            "segmentProgress" => {
                if let Some(Dialog::Preview(p)) = &mut self.dialog
                    && p.path == path
                    && m["token"] == p.token
                    && let Some(ed) = &mut p.edit
                    && ed.pending
                {
                    match field(m, "phase") {
                        "building" if ed.phase == "upload" => ed.phase = "building",
                        "committing" => ed.phase = "committing",
                        _ => {}
                    }
                }
            }
            "segmentSaved" => {
                if let Some(Dialog::Preview(p)) = &self.dialog
                    && p.path == path
                    && m["token"] == p.token
                    && p.edit.as_ref().is_some_and(|ed| ed.pending && !ed.as_copy)
                {
                    let mut out = self.start_preview(path.to_owned(), p.mode);
                    out.extend(self.reload(&[parent(path)]));
                    return out;
                }
            }
            "externalEdit" => return self.sync_update(m),
            "directoryUsage" => {
                if let Some(Dialog::Usage {
                    path: expected,
                    token,
                    result,
                }) = &mut self.dialog
                    && expected == path
                    && m["token"] == *token
                {
                    *result = Some(
                        m["bytes"]
                            .as_u64()
                            .map(crate::native::transfers::bytes)
                            .unwrap_or_else(|| field(m, "text").to_owned()),
                    );
                }
            }
            "permissions" => {
                if let Some(Dialog::Mode(perms)) = &mut self.dialog
                    && perms.path == path
                    && perms.attrs.is_null()
                    && let Some(mode) = m["mode"].as_u64()
                {
                    perms.mode = format!("{mode:03o}");
                    perms.attrs = m.clone();
                }
            }
            "created" | "moved" | "renamed" | "chmod" => return self.mutation(m),
            "savedCopy" => {
                let copy = field(m, "copyPath");
                if self
                    .dialog
                    .as_ref()
                    .and_then(Dialog::editor)
                    .is_some_and(|ed| ed.matches_copy(m))
                    && copy.starts_with('/')
                    && !copy.ends_with('/')
                    && copy != path
                {
                    self.dialog = None;
                    self.error.clear();
                    let mut out = self.reload(&[parent(copy)]);
                    out.push(toast(crate::trf!(
                        "副本已保存到 {}",
                        "Copy saved to {}",
                        display(copy)
                    )));
                    return out;
                }
            }
            "saved" => {
                if let Some(Dialog::Editor(ed)) = &mut self.dialog
                    && path == ed.path
                    && ed.pending
                    && !ed.as_copy
                {
                    ed.saved(field(m, "token"));
                    self.error.clear();
                    return self.reload(&[parent(path)]);
                }
            }
            "fileError" => {
                let reason = field(m, "text");
                match op {
                    "externalEdit" | "externalStop" => return self.sync_update(m),
                    "saveSegment" => {
                        if let Some(Dialog::Preview(p)) = &mut self.dialog
                            && p.path == path
                            && m["token"] == p.token
                            && let Some(ed) = &mut p.edit
                            && ed.pending
                        {
                            ed.save_error(m);
                            if ed.blocked {
                                p.failed = true;
                            }
                            self.error = reason.into();
                        }
                        return vec![];
                    }
                    "mkdir" | "createFile" | "rename" | "move" | "chmod" => {
                        return self.mutation(m);
                    }
                    "list" | "open" | "init" => {
                        if op == "open" {
                            if !self
                                .open_pending
                                .as_ref()
                                .is_some_and(|(id, name)| m["openId"] == *id && name == path)
                            {
                                return vec![];
                            }
                            self.open_pending = None;
                        }
                        if self.batch.take().is_some() {
                            self.partial = true
                        }
                        self.pending_pos = None;
                        if self.path.is_empty() {
                            self.listing_error = reason.into();
                        }
                        self.address = self.path.clone();
                    }
                    "tree" => {
                        self.tree.retain(|node| node.path != path);
                        self.expanded.remove(path);
                    }
                    "permissions" => {
                        if let Some(Dialog::Mode(perms)) = &self.dialog
                            && perms.path == path
                        {
                            self.error = reason.into();
                            return vec![];
                        }
                    }
                    "preview" => {
                        if let Some(Dialog::Preview(p)) = &mut self.dialog
                            && p.stream.is_none()
                            && p.pending
                            && m["token"] == p.token
                            && (path.is_empty() || path == p.path)
                        {
                            p.failed = true;
                            p.pending = false;
                            if m["binary"] == true && p.sync.is_none() && p.edit.is_none() {
                                self.dismiss();
                                return vec![toast(reason)];
                            }
                            self.error = reason.into();
                        }
                        return vec![];
                    }
                    "save" => {
                        if let Some(Dialog::Editor(ed)) = &mut self.dialog
                            && ed.pending
                            && (path.is_empty() || ed.path == path)
                            && (m["token"].is_null() || m["token"] == ed.token)
                        {
                            ed.save_error(m);
                            self.error = reason.into();
                            return vec![];
                        }
                    }
                    _ => {}
                }
                return vec![toast(reason)];
            }
            _ => {}
        }
        vec![]
    }

    fn sync_update(&mut self, m: &Value) -> Vec<Value> {
        let Some(Dialog::Preview(p)) = &mut self.dialog else {
            return vec![];
        };
        if p.sync.is_none() || m["token"] != p.token || field(m, "path") != p.path {
            return vec![];
        }
        let status = if m["type"] == "fileError" {
            "error"
        } else {
            field(m, "status")
        };
        if status == "error" || status == "stopped" {
            // Failed to deliver a stop request. Keep the session visible so
            // the user can retry instead of leaving a hidden watcher alive.
            if m["type"] == "fileError" && m["op"] == "externalStop" {
                p.sync = Some(SyncState::Watching);
                p.close_after_stop = false;
                self.error = field(m, "text").to_owned();
                return vec![];
            }
            p.sync = None;
            p.local_path.clear();
            p.confirm_close = false;
            let close = std::mem::take(&mut p.close_after_stop);
            let message = field(m, "text");
            if status == "error" || !message.is_empty() {
                p.failed = true;
                self.error = message.to_owned();
                return vec![];
            }
            let path = p.path.clone();
            let mode = p.mode;
            let mut out = self.reload(&[parent(&path)]);
            if close {
                self.dismiss();
            } else {
                out.extend(self.start_preview(path, mode));
            }
            return out;
        }
        if let Some(path) = m["localPath"].as_str() {
            p.local_path = path.to_owned();
        }
        if p.sync != Some(SyncState::Stopping) {
            p.sync = Some(match status {
                "opening" => SyncState::Opening,
                "watching" => SyncState::Watching,
                "saving" => SyncState::Saving,
                "saved" => SyncState::Saved,
                _ => return vec![],
            });
        }
        vec![]
    }
}

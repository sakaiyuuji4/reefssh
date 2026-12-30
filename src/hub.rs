use crate::{
    connection::{Connection, Emit, Storage},
    i18n::{Language, tr},
    store::{Profile, download_path, recordable},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::runtime::Handle;
use zeroize::Zeroizing;

struct Session {
    key: String,
    link: Connection,
}

#[derive(Default)]
struct PendingHistory {
    entries: BTreeMap<String, Vec<String>>,
    scheduled: bool,
}

fn prepend_unique(commands: &mut Vec<String>, command: String) {
    commands.retain(|item| item != &command);
    commands.insert(0, command);
    commands.truncate(200);
}

// Whenever both locks are needed, lock the store first. All writers,
// including clear/opt-out, serialize with flush and host-key changes.
fn flush_pending(storage: &Storage, pending: &Mutex<PendingHistory>) -> Result<()> {
    let mut db = storage.lock().unwrap();
    let batch = {
        let mut queue = pending.lock().unwrap();
        queue.scheduled = false;
        std::mem::take(&mut queue.entries)
    };
    if batch.is_empty() || db.data.options["keep"] != true {
        return Ok(());
    }
    let saved = db.change(|next| {
        for (key, added) in &batch {
            let commands = next.commands.entry(key.clone()).or_default();
            for command in added.iter().rev() {
                prepend_unique(commands, command.clone());
            }
        }
    });
    if saved.is_err() {
        let mut queue = pending.lock().unwrap();
        for (key, older) in batch {
            let commands = queue.entries.entry(key).or_default();
            for command in older {
                if commands.len() == 200 {
                    break;
                }
                if !commands.contains(&command) {
                    commands.push(command)
                }
            }
        }
    }
    saved
}

pub struct Hub {
    plugins: crate::components::Registry,
    sessions: HashMap<u64, Session>,
    keep_history: bool,
    history_cleanup_pending: bool,
    pending: Arc<Mutex<PendingHistory>>,
    storage: Storage,
    emit: Emit,
    rt: Handle,
}
impl Hub {
    pub fn new(storage: Storage, emit: Emit, rt: Handle) -> Self {
        let keep_history = storage.lock().unwrap().data.options["keep"] == true;
        Self {
            keep_history,
            history_cleanup_pending: false,
            pending: Default::default(),
            plugins: Default::default(),
            storage,
            emit,
            rt,
            sessions: Default::default(),
        }
    }
    fn record(&self, key: &str, command: &str) {
        if !recordable(command) {
            return;
        }
        // Session-only history also goes through this policy. Only eligible
        // lines ever return to the renderer as executable history.
        (self.emit)(json!({"type":"historyEntry","key":key,"command":command}));
        if !self.keep_history {
            return;
        }
        let mut batch = self.pending.lock().unwrap();
        prepend_unique(
            batch.entries.entry(key.to_owned()).or_default(),
            command.to_owned(),
        );
        if batch.scheduled {
            return;
        }
        batch.scheduled = true;
        let pending = self.pending.clone();
        let storage = Arc::downgrade(&self.storage);
        let emit = self.emit.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            tokio::task::spawn_blocking(move || {
                if let Some(db) = storage.upgrade() {
                    if let Err(e) = flush_pending(&db, &pending) {
                        emit(json!({"type":"notice","text":crate::trf!("无法保存命令历史 · {e:#}", "Could not save command history · {e:#}")}));
                    }
                }
            })
            .await
            .ok();
        });
    }
    pub fn flush_history(&mut self) -> Result<()> {
        // If opting out failed on disk, retry on shutdown even when no new
        // commands are waiting. Do not silently re-enable storage on restart.
        if self.history_cleanup_pending {
            self.storage
                .lock()
                .unwrap()
                .change(|db| {
                    db.options["keep"] = json!(false);
                    db.commands.clear();
                })
                .context(tr(
                    "磁盘上的命令历史尚未清除",
                    "Command history on disk has not been cleared",
                ))?;
            self.history_cleanup_pending = false;
        }
        flush_pending(&self.storage, &self.pending)
    }
    #[cfg(test)]
    pub fn handle(&mut self, raw: &str) {
        if raw.len() > 14 * 1024 * 1024 {
            (self.emit)(
                json!({"type":"notice","text":tr("消息超过 14 MiB，已取消操作", "Message exceeds 14 MiB. Operation canceled.")}),
            );
            return;
        }
        let Ok(cmd) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        self.handle_value(cmd);
    }
    pub fn handle_value(&mut self, mut cmd: Value) {
        let id = cmd["id"].as_u64().unwrap_or(0);
        let op = cmd["op"].as_str().unwrap_or_default().to_owned();
        let frp_failure = match cmd["action"].as_str() {
            Some("savePaths") => "saveError",
            Some("stop") => "stopError",
            _ => "error",
        };
        let stream_id = cmd["streamId"].as_u64();
        let mapping = cmd["mapping"].as_u64();
        let preview_token = matches!(
            op.as_str(),
            "preview" | "saveSegment" | "externalEdit" | "externalStop" | "fileTail"
        )
        .then(|| cmd["token"].as_u64());
        // Dispatch takes ownership of the command even if the queue is full.
        // Keep only the identifiers needed to return the error to this card.
        let block_edit = match (op.as_str(), cmd["blockEdit"].as_u64()) {
            ("save", Some(request)) => Some((request, cmd["token"].clone())),
            _ => None,
        };
        let open_id = cmd["openId"].as_u64();
        let usage_token = cmd["token"].as_u64();
        let path = (preview_token.is_some()
            || block_edit.is_some()
            || matches!(
                op.as_str(),
                "open" | "permissions" | "chmod" | "tree" | "move" | "directoryUsage"
            ))
        .then(|| cmd["path"].clone());
        if let Err(e) = self.route(&op, id, &mut cmd) {
            if op == "directoryUsage" {
                (self.emit)(
                    json!({"type":"directoryUsage","id":id,"path":path,"token":usage_token,"text":e.to_string()}),
                );
                return;
            }
            if op == "frp" {
                (self.emit)(
                    json!({"type":"frp","id":id,"mapping":mapping,"state":frp_failure,"error":e.to_string()}),
                );
                return;
            }
            if let Some((request, token)) = block_edit {
                (self.emit)(json!({"type":"fileError","id":id,"op":op,"path":path,
                    "blockEdit":request,"token":token,"text":format!("{e:#}")}));
                return;
            }
            if op == "open" {
                (self.emit)(json!({"type":"fileError","id":id,"op":op,"path":path,
                    "openId":open_id,"text":format!("{e:#}")}));
                return;
            }
            if op == "options" {
                (self.emit)(
                    json!({"type":"notice","op":op,"keep":self.keep_history,"text":format!("{e:#}")}),
                );
                return;
            }
            if let Some(token) = preview_token {
                if op == "fileTail" {
                    (self.emit)(
                        json!({"type":"fileTail","id":id,"token":token,"streamId":stream_id,"done":true}),
                    );
                    return;
                }
                (self.emit)(
                    json!({"type":"fileError","id":id,"op":op,"path":path,"token":token,"text":format!("{e:#}")}),
                );
                return;
            }
            if op == "stopProcess" {
                (self.emit)(
                    json!({"type":"processStop","id":id,"pid":cmd["pid"],"start":cmd["start"],"ok":false,"text":e.to_string()}),
                );
                return;
            }
            if op == "componentTerminal" {
                (self.emit)(json!({"type":"terminalClosed","id":id,
                    "terminalId":cmd["terminalId"].as_u64(),"error":e.to_string()}));
                return;
            }
            if op == "componentStream" {
                (self.emit)(
                    json!({"type":"streamData","id":id,"streamId":cmd["streamId"],"done":true,"error":e.to_string()}),
                );
                return;
            }
            if op == "component" {
                (self.emit)(
                    json!({"type":"component","id":id,"tool":cmd["tool"],"action":cmd["action"],"items":[],"ok":false,"text":e.to_string()}),
                );
                return;
            }
            if matches!(op.as_str(), "processNote" | "saveGroups") {
                let key = cmd["key"].as_str().unwrap_or_default();
                let reply = if op == "saveGroups" {
                    json!({"type":"groupsError","id":id,"request":cmd["request"].as_u64(),
                        "key":key,"text":format!("{e:#}")})
                } else {
                    json!({"type":"noteError","key":key,"request":cmd["request"].as_u64(),"text":format!("{e:#}")})
                };
                (self.emit)(reply);
                return;
            }
            let kind = match op.as_str() {
                "connect" => "closed",
                "list" | "tree" | "save" | "mkdir" | "move" | "rename" | "createFile"
                | "permissions" | "chmod" | "download" | "upload" => "fileError",
                _ => "notice",
            };
            (self.emit)(json!({"type":kind,"id":id,"op":op,"path":path,"text":format!("{e:#}")}));
        }
    }
    fn route(&mut self, op: &str, id: u64, cmd: &mut Value) -> Result<()> {
        let emit = self.emit.clone();
        match op {
            "frpPreset" => {
                let key = &self
                    .sessions
                    .get(&id)
                    .context(tr("会话未连接", "Not connected"))?
                    .key;
                let preset = serde_json::from_value(cmd["preset"].take())?;
                let save = cmd["save"]
                    .as_bool()
                    .context(tr("无效的收藏操作", "Invalid favorite action"))?;
                let mut db = self.storage.lock().unwrap();
                db.set_frp_preset(key, preset, save)?;
                let items = db
                    .data
                    .frp_presets
                    .get(key)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let reply = json!({"type":"frpPresets","key":key,"items":items});
                drop(db);
                emit(reply);
            }
            "chooseFrp" => {
                let tool = cmd["tool"].as_str().unwrap_or_default().to_owned();
                let storage = self.storage.clone();
                self.rt.spawn_blocking(move || {
                    if let Err(e) = crate::connection::frp::choose(&storage, &emit, &tool) {
                        emit(json!({"type":"notice","text":e.to_string()}));
                    }
                });
            }
            "choosePlugins" | "removePlugins" => {
                let registry = self.plugins.clone();
                let storage = self.storage.clone();
                let remove = op == "removePlugins";
                self.rt.spawn_blocking(move || {
                    if let Err(e) = registry.choose(&storage, &emit, remove) {
                        emit(json!({"type":"notice","text":crate::trf!("无法加载插件 · {e:#}", "Could not load plugins · {e:#}")}));
                    }
                });
            }
            "init" => {
                if let Err(e) = self.plugins.restore(&self.storage, &emit) {
                    emit(
                        json!({"type":"notice","text":crate::trf!("插件未加载 · {e:#}", "Plugins unavailable · {e:#}")}),
                    );
                }
                let db = self.storage.lock().unwrap();
                let init = json!({
                    "type":"init", "profiles":db.data.profiles, "options":db.data.options,
                    "frpTools":db.data.frp_tools,
                    "frpPresets":db.data.frp_presets,
                    "savedPasswords":db.data.saved_passwords(),
                    "downloadPath":db.data.download_dir, "customDownload":db.data.download_dir.is_some(),
                    "directoryBookmarks":db.data.directory_bookmarks,
                    "bookmarkNames":db.data.bookmark_names,
                    "commands":db.data.commands, "notes":db.data.notes, "groups":db.data.groups
                });
                drop(db);
                emit(init);
            }
            "chooseDownloads" | "resetDownloads" | "openDownloads" => {
                let storage = self.storage.clone();
                let action = op.to_owned();
                self.rt.spawn_blocking(move || {
                    if let Err(e) = download_settings(storage, &action, &emit) {
                        emit(json!({"type":"notice","text":format!("{e:#}")}));
                    }
                });
            }
            "download" | "upload" => {
                let db = self.storage.lock().unwrap();
                let opt = &db.data.options;
                if op == "download" {
                    // Ignore any client-supplied destination. The transfer
                    // worker resolves and checks this preference before use.
                    cmd["downloadDir"] = json!(db.data.download_dir);
                    cmd["downloadCount"] =
                        json!(crate::transfer::download_count(&opt["downloadCount"]));
                }
                cmd["limit"] = json!(if op == "download" {
                    opt["downloadLimit"].as_u64().unwrap_or(0).min(1048576)
                } else {
                    0
                });
                cmd["retries"] = json!(opt["retries"].as_u64().unwrap_or(3).min(6));
                drop(db);
                self.sessions
                    .get_mut(&id)
                    .context(tr("会话未连接", "Not connected"))?
                    .link
                    .dispatch(cmd.take())?;
            }
            "saveGroups" => {
                let raw = cmd["groups"].take();
                let key = cmd["key"]
                    .as_str()
                    .context(tr("缺少连接标识", "Missing connection ID"))?;
                let request = cmd["request"]
                    .as_u64()
                    .context(tr("缺少保存请求编号", "Missing save request ID"))?;
                let base = cmd["base"]
                    .as_array()
                    .context(tr("缺少原始命令组列表", "Missing original command groups"))?;
                ensure!(
                    raw.as_array()
                        .is_some_and(|items| items.iter().all(Value::is_object)),
                    tr("命令组列表格式错误", "Invalid command group list")
                );
                let groups = serde_json::from_value(raw).map_err(|_| {
                    anyhow::anyhow!(tr(
                        "请检查名称、工作目录和命令格式",
                        "Check the name, working directory and commands"
                    ))
                })?;
                let reply = {
                    let mut db = self.storage.lock().unwrap();
                    // Check the ordered snapshot under the write lock. Index-based
                    // edits and deletions become unsafe if another tab saved first.
                    let current = db
                        .data
                        .groups
                        .get(key)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let matching = base.len() == current.len()
                        && base.iter().zip(current).all(|(prev, group)| {
                            prev["name"] == group.name.as_str()
                                && prev["dir"] == group.dir.as_str()
                                && prev["commands"] == group.commands.as_str()
                        });
                    if matching {
                        let saved = db.set_groups(key, groups)?;
                        json!({"type":"groups","id":id,"request":request,"key":key,"groups":saved})
                    } else {
                        json!({"type":"groupsError","id":id,"request":request,"key":key,
                            "groups":current,"text":tr("命令组已在其他标签修改，本次未保存，请核对后重试", "Command groups changed in another tab. Review the changes and try saving again.")})
                    }
                };
                emit(reply);
            }
            "processNote" => {
                let key = cmd["key"]
                    .as_str()
                    .context(tr("缺少进程标识", "Missing process ID"))?;
                let note = cmd["note"]
                    .as_str()
                    .context(tr("缺少进程备注", "Missing process note"))?;
                let saved = self.storage.lock().unwrap().set_process_note(key, note)?;
                let mut reply = json!({"type":"processNote","key":key,"note":saved});
                if let Some(request) = cmd["request"].as_u64() {
                    reply["request"] = json!(request);
                }
                emit(reply);
            }
            "options" => {
                let o = &cmd["options"];
                let font = o["font"].as_u64().unwrap_or(15).clamp(11, 26);
                let scrollback = o["scrollback"].as_u64().unwrap_or(3000).clamp(100, 10000);
                let interval = o["interval"].as_u64().unwrap_or(2).clamp(1, 30);
                let keep = o["keep"] == true;
                let low_load = o["lowLoad"] == true;
                let blink = o["blink"] == true;
                let mut storage = self.storage.lock().unwrap();
                // Opt-out is immediate, including on a read-only or full disk.
                // Holding the store lock also serializes us with a delayed flush.
                if !keep {
                    self.history_cleanup_pending |= self.keep_history
                        || storage.data.options["keep"] == true
                        || !storage.data.commands.is_empty();
                    self.keep_history = false;
                    self.pending.lock().unwrap().entries.clear();
                }
                let clear_history = !keep || self.history_cleanup_pending;
                let saved = storage.change(|db| {
                    let download_limit = o["downloadLimit"].as_u64().unwrap_or(0).min(1048576);
                    let language = Language::from_code(o["language"].as_str().or_else(|| db.options["language"].as_str()));
                    let retries = o["retries"].as_u64().unwrap_or(3).min(6);
                    db.options = json!({
                        "downloadCount":crate::transfer::download_count(&o["downloadCount"]),
                        "autoReconnect":o["autoReconnect"] != false,
                        "language":language.code(),
                        "font":font,"scrollback":scrollback,"interval":interval,"keep":keep,
                        "blink":blink,"downloadLimit":download_limit,"retries":retries,"lowLoad":low_load
                    });
                    if let Some(components) = o["components"].as_array() {
                        db.options["components"] = json!(
                            components
                                .iter()
                                .filter_map(|v| v.as_str())
                                .filter(|v| v.len() <= 40
                                    && v.starts_with("extra-")
                                    && v.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
                                .take(24)
                                .collect::<Vec<_>>()
                        );
                    }
                    for key in ["processColumns", "managerColumns"] {
                        if let Some(columns) = o[key].as_array() {
                            db.options[key] = json!(
                                columns
                                    .iter()
                                    .filter_map(|v| v.as_str())
                                    .filter(|v| v.len() <= 24
                                        && v.bytes().all(|c| c.is_ascii_alphabetic()))
                                    .take(40)
                                    .collect::<Vec<_>>()
                            );
                        }
                    }
                    if clear_history {
                        db.commands.clear();
                    }
                });
                if self.history_cleanup_pending {
                    saved.context(tr(
                        "本次已停止记录，磁盘历史未清除，请重试保存设置",
                        "Recording stopped for this session. History remains on disk. Save settings again to retry.",
                    ))?;
                } else {
                    saved?;
                }
                self.history_cleanup_pending = false;
                self.keep_history = keep;
                drop(storage);
                for session in self.sessions.values_mut() {
                    session.link.low_load(low_load);
                }
            }
            "command" => {
                let command = cmd["command"]
                    .as_str()
                    .context(tr("缺少命令", "Missing command"))?;
                ensure!(
                    !command.trim().is_empty()
                        && !command
                            .chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
                    tr("请输入单行命令", "Enter a single-line command")
                );
                let session = self
                    .sessions
                    .get_mut(&id)
                    .context(tr("会话未连接", "Not connected"))?;
                let mut input = json!({"op":"input","data":format!("{command}\r")});
                if let Some(token) = cmd["follow"].as_u64() {
                    input["follow"] = json!(token);
                }
                session.link.dispatch(input)?;
                let key = session.key.clone();
                self.record(&key, command);
            }
            "directoryBookmark" => {
                let key = &self
                    .sessions
                    .get(&id)
                    .context(tr("会话未连接", "Not connected"))?
                    .key;
                let path = cmd["path"]
                    .as_str()
                    .context(tr("目录路径无效", "Invalid folder path"))?;
                let saved = cmd["saved"]
                    .as_bool()
                    .context(tr("收藏状态无效", "Invalid bookmark state"))?;
                let mut db = self.storage.lock().unwrap();
                if let Some(name) = cmd["name"].as_str() {
                    db.rename_bookmark(key, path, name)?;
                } else {
                    db.set_directory_bookmark(key, path, saved)?;
                }
                emit(
                    json!({"type":"directoryBookmarks","key":key,"paths":db.data.directory_bookmarks.get(key).map(Vec::as_slice).unwrap_or_default(),"names":db.data.bookmark_names.get(key)}),
                );
            }
            "clearHistory" => {
                let key = cmd["key"]
                    .as_str()
                    .context(tr("缺少连接标识", "Missing connection ID"))?;
                let mut db = self.storage.lock().unwrap();
                if db.data.commands.contains_key(key) {
                    db.change(|d| {
                        d.commands.remove(key);
                    })?;
                }
                self.pending.lock().unwrap().entries.remove(key);
                emit(json!({"type":"historyCleared","key":key}));
            }
            "forgetPassword" => {
                let p: Profile = serde_json::from_value(cmd["profile"].take())?;
                p.validate()?;
                let mut db = self.storage.lock().unwrap();
                ensure!(
                    db.data.profiles.contains(&p),
                    tr(
                        "原连接已被更改或移除",
                        "The connection was changed or deleted"
                    )
                );
                db.forget_password(&p.id())?;
                emit(db.data.password_event());
            }
            "editProfile" => {
                ensure!(
                    cmd["previous"].is_object() && cmd["profile"].is_object(),
                    tr(
                        "缺少原连接或新连接信息",
                        "Missing original or updated connection"
                    )
                );
                let previous: Profile = serde_json::from_value(cmd["previous"].take())?;
                let profile: Profile = serde_json::from_value(cmd["profile"].take())?;
                profile.validate()?;
                let old_id = previous.id();
                let new_id = profile.id();
                let reply = {
                    let mut db = self.storage.lock().unwrap();
                    let saved = &db.data.profiles;
                    let index = saved.iter().position(|p| p == &previous).context(tr(
                        "原连接已被更改或移除，请重新打开编辑窗口",
                        "The connection was changed or deleted. Reopen the editor.",
                    ))?;
                    for (i, other) in saved.iter().enumerate() {
                        if i != index {
                            let id = other.id();
                            ensure!(
                                id != old_id,
                                tr(
                                    "原连接记录重复，请先核对连接列表",
                                    "Duplicate connections found. Check the server list."
                                )
                            );
                            ensure!(
                                id != new_id,
                                tr(
                                    "该主机、端口和账号已存在，请勿重复保存",
                                    "This host, port and username are already saved."
                                )
                            );
                        }
                    }
                    // Trust, history, notes and groups belong to their original keys.
                    let changed = old_id != new_id
                        || previous.auth_method != profile.auth_method
                        || previous.key_path != profile.key_path;
                    db.change(|data| {
                        if changed {
                            data.encrypted_passwords.remove(&old_id);
                            data.encrypted_passwords.remove(&new_id);
                        }
                        data.profiles[index] = profile;
                    })?;
                    if changed {
                        db.invalidate_password(&old_id);
                        if old_id != new_id {
                            db.invalidate_password(&new_id);
                        }
                    }
                    json!({"type":"profiles","profiles":db.data.profiles,"edited":true,"savedPasswords":db.data.saved_passwords()})
                };
                emit(reply);
            }
            "profile" | "remove" => {
                let p: Profile = serde_json::from_value(cmd["profile"].take())?;
                p.validate()?;
                let key = p.id();
                let mut db = self.storage.lock().unwrap();
                // A password prompt may belong to an older tab. Do not replace
                // an existing profile, even if the UI still believes it is new.
                if op == "profile"
                    && cmd["onlyIfMissing"] == true
                    && db.data.profiles.iter().any(|saved| saved.id() == key)
                {
                    return Ok(());
                }
                let clear = op == "remove" || !p.uses_password();
                let removed_bookmarks =
                    op == "remove" && db.data.directory_bookmarks.contains_key(&key);
                let removed_paths = op == "remove" && db.data.frp_remote_tools.contains_key(&key);
                let removed_presets = op == "remove" && db.data.frp_presets.contains_key(&key);
                db.change(|d| {
                    if clear {
                        d.encrypted_passwords.remove(&key);
                    }
                    d.profiles.retain(|x| x.id() != key);
                    if op == "profile" {
                        d.profiles.insert(0, p)
                    } else {
                        d.commands.remove(&key);
                        d.directory_bookmarks.remove(&key);
                        d.bookmark_names.remove(&key);
                        d.frp_remote_tools.remove(&key);
                        d.frp_presets.remove(&key);
                    }
                })?;
                if clear {
                    db.invalidate_password(&key);
                }
                if op == "remove" {
                    self.pending.lock().unwrap().entries.remove(&key);
                }
                emit(
                    json!({"type":"profiles","profiles":db.data.profiles,"savedPasswords":db.data.saved_passwords()}),
                );
                if op == "remove" {
                    emit(json!({"type":"historyCleared","key":key}));
                    if removed_presets {
                        emit(json!({"type":"frpPresets","key":key,"items":[]}));
                    }
                    if removed_bookmarks {
                        emit(json!({"type":"directoryBookmarks","key":key,"paths":[]}));
                    }
                    if removed_paths {
                        emit(
                            json!({"type":"frpPaths","key":key,"paths":crate::store::FrpPaths::default()}),
                        );
                    }
                }
            }
            "selectKey" => {
                let request = cmd["request"].as_u64();
                self.rt.spawn_blocking(move || {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title(tr("选择 SSH 私钥文件", "Select SSH private key"))
                        .pick_file()
                    {
                        emit(json!({"type":"key","request":request,"path":path.to_string_lossy()}));
                    }
                });
            }
            "copy" => {
                let text = cmd["text"]
                    .as_str()
                    .context(tr("无可复制的内容", "Nothing to copy"))?;
                arboard::Clipboard::new()?.set_text(text)?;
                emit(json!({"type":"notice","text":tr("已复制到剪贴板", "Copied to clipboard")}));
            }
            "paste" => {
                let text = arboard::Clipboard::new()?
                    .get_text()
                    .context(tr("剪贴板中没有文本", "No text on clipboard"))?;
                ensure!(
                    text.len() <= 1024 * 1024,
                    tr(
                        "粘贴内容超过 1 MiB，请使用文件上传",
                        "Text exceeds 1 MiB. Upload it as a file instead."
                    )
                );
                emit(json!({"type":"paste","id":id,"text":text}));
            }
            "connect" => {
                ensure!(
                    id != 0 && !self.sessions.contains_key(&id),
                    tr("会话编号重复", "Duplicate session ID")
                );
                let profile: Profile = serde_json::from_value(cmd["profile"].take())?;
                profile.validate()?;
                let secret = match cmd["password"].take() {
                    Value::String(s) => Zeroizing::new(s),
                    _ => Zeroizing::new(String::new()),
                };
                let send: Emit = Arc::new(move |mut v| {
                    v["id"] = json!(id);
                    emit(v)
                });
                self.sessions.insert(
                    id,
                    Session {
                        key: profile.id(),
                        link: Connection::spawn(
                            &self.rt,
                            profile,
                            secret,
                            self.storage.clone(),
                            send,
                            cmd,
                        ),
                    },
                );
            }
            "close" => {
                self.sessions.remove(&id);
            }
            "stopProcess" => {
                self.sessions
                    .get_mut(&id)
                    .context(tr("会话未连接", "Not connected"))?
                    .link
                    .dispatch(cmd.clone())?;
            }
            "component" | "componentStream" | "componentTerminal" => {
                // Keep routing fields for dispatch errors without cloning the script.
                let mut request = cmd.clone();
                self.plugins.authorize(&mut request)?;
                self.sessions
                    .get_mut(&id)
                    .context(tr("会话未连接", "Not connected"))?
                    .link
                    .dispatch(request)?;
            }
            _ => match self.sessions.get_mut(&id) {
                Some(s) => s.link.dispatch(cmd.take())?,
                None if matches!(
                    op,
                    "ack" | "resize" | "terminalAck" | "terminalClose" | "terminalResize"
                ) => {}
                None => bail!(tr("会话未连接", "Not connected")),
            },
        }
        Ok(())
    }
}
fn download_settings(storage: Storage, action: &str, emit: &Emit) -> Result<()> {
    let (current, data_dir) = {
        let db = storage.lock().unwrap();
        (db.data.download_dir.clone(), db.data_dir()?.to_owned())
    };
    // A network lookup or an open folder picker may outlive the window.
    let weak = Arc::downgrade(&storage);
    drop(storage);
    if action == "openDownloads" {
        let path = download_path(current, &data_dir)?;
        if weak.strong_count() == 0 {
            return Ok(());
        }
        std::fs::create_dir_all(&path).context(tr(
            "无法创建下载目录",
            "Could not create the download folder",
        ))?;
        let program = if cfg!(windows) {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(program)
            .arg(path)
            .status()
            .context(tr("无法打开下载目录", "Could not open the download folder"))?;
        return Ok(());
    }
    let selected = if action == "chooseDownloads" {
        let picker = rfd::FileDialog::new().set_title(tr("选择下载目录", "Select download folder"));
        let Some(path) = picker.pick_folder() else {
            return Ok(());
        };
        ensure!(
            path.is_absolute() && path.is_dir() && path.to_str().is_some(),
            tr("下载目录不可用", "Download folder unavailable")
        );
        Some(path)
    } else {
        None
    };
    let custom = selected.is_some();
    let path = download_path(selected, &data_dir)?;
    if let Some(storage) = weak.upgrade() {
        storage.lock().unwrap().change(|data| {
            data.download_dir = custom.then(|| path.clone());
        })?;
        emit(json!({"type":"downloads","downloadPath":path,"customDownload":custom}));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::{fs, path::PathBuf, sync::Mutex};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "reefssh-test-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            Self(root.join("connections.json"))
        }

        fn client(&self) -> impl FnMut(Value) -> Value {
            let storage = Arc::new(Mutex::new(Store::load(self.0.clone()).unwrap()));
            let (tx, rx) = std::sync::mpsc::channel();
            let mut hub = Hub::new(
                storage,
                Arc::new(move |msg| tx.send(msg).unwrap()),
                Handle::current(),
            );
            move |request: Value| {
                hub.handle(&request.to_string());
                rx.try_recv().unwrap()
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.0.with_extension("lock"));
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn untrusted_terminal_requests_return_a_scoped_error() {
        let scratch = Scratch::new("plugin-terminal");
        let reply = scratch.client()(json!({
            "op":"componentTerminal","id":42,"terminalId":7,"tool":"docker",
            "action":"terminal","remoteRuntime":"sh","remoteSource":"untrusted text"
        }));
        assert_eq!(reply["type"], "terminalClosed");
        assert_eq!(reply["id"], 42);
        assert_eq!(reply["terminalId"], 7);
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
        );
        assert!(!reply.to_string().contains("untrusted text"));
    }

    #[tokio::test]
    async fn rejected_block_save_reaches_the_originating_card() {
        let scratch = Scratch::new("block-save");
        let mut send = scratch.client();
        let cmd = json!({"op":"save","id":17,"blockEdit":u64::MAX,
            "path":"/etc/nginx/sites-enabled/demo","token":"previous","text":"draft"});
        let error = send(cmd.clone());
        assert_eq!(error["type"], "fileError");
        for key in ["id", "op", "path", "token", "blockEdit"] {
            assert_eq!(error[key], cmd[key]);
        }
    }

    #[tokio::test]
    async fn init_and_download_dispatch_only_snapshot_the_preference() {
        let scratch = Scratch::new("download-snapshot");
        let storage = Arc::new(Mutex::new(Store::load(scratch.0.clone()).unwrap()));
        // Forbidden at transfer time. An eager check here would drop the
        // display path or fail before replacing the untrusted destination.
        let selected = scratch.0.with_file_name("internal");
        storage.lock().unwrap().data.download_dir = Some(selected.clone());
        let check = storage.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hub = Hub::new(
            storage.clone(),
            Arc::new(move |msg| {
                if msg["type"] == "init" {
                    assert!(check.try_lock().is_ok());
                    tx.send(msg).unwrap();
                }
            }),
            Handle::current(),
        );
        hub.handle_value(json!({"op":"init"}));
        assert_eq!(rx.try_recv().unwrap()["downloadPath"], json!(selected));
        let mut cmd = json!({"op":"download","downloadDir":"spoof"});
        assert!(hub.route("download", 1, &mut cmd).is_err()); // No SSH session.
        assert_eq!(cmd["downloadDir"], json!(selected));
        storage.lock().unwrap().data.download_dir = None;
        assert!(hub.route("download", 1, &mut cmd).is_err());
        assert!(cmd["downloadDir"].is_null());
        hub.flush_history().unwrap();
    }

    #[tokio::test]
    async fn profile_edits_keep_the_row_and_leave_private_data_at_its_original_keys() {
        let scratch = Scratch::new("edit");
        let first = json!({"name":"共享","host":"one","port":22,"user":"u","keyPath":"","authMethod":"password"});
        let old = json!({"name":"旧名","host":"two","port":22,"user":"dev","keyPath":"id_old"});
        let last = json!({"name":"末尾","host":"three","port":22,"user":"u","keyPath":"","authMethod":"password"});
        let initial = json!({
            "profiles":[first,old,last], "options":{"keep":true},
            "hosts":{"[two]:22":"old-fingerprint","[four]:2200":"known-fingerprint"},
            "commands":{"dev@[two]:22":["pwd"]},
            "groups":{"dev@[two]:22":[{"name":"查看","commands":"ls","dir":"/tmp"}]},
            "notes":{"local":"保留"}
        });
        fs::write(&scratch.0, initial.to_string()).unwrap();
        let mut send = scratch.client();
        let mut rename = old.clone();
        rename["name"] = json!("共享");
        rename["keyPath"] = json!("");
        rename["authMethod"] = json!("password");
        let edit = |previous: &Value, next: &Value| json!({"op":"editProfile","previous":previous,"profile":next});
        let reply = send(edit(&old, &rename));
        assert_eq!(reply["profiles"], json!([first, rename, last]));
        let saved = fs::read(&scratch.0).unwrap();
        let new = json!({"name":"新名","host":"four","port":2200,"user":"ops","keyPath":"id_new","authMethod":"privateKey"});
        let mut collision = first.clone();
        collision["host"] = json!("ONE");
        let mut invalid = new.clone();
        invalid["port"] = json!(0);
        for bad in [
            edit(&old, &new),
            edit(&rename, &collision),
            edit(&rename, &invalid),
            edit(&new, &rename),
        ] {
            let error = send(bad);
            assert_eq!(error["type"], "notice");
            assert_eq!(error["op"], "editProfile");
            assert_eq!(fs::read(&scratch.0).unwrap(), saved);
        }
        let mut request = edit(&rename, &new);
        request["profile"]["password"] = json!("not-for-disk");
        let reply = send(request);
        assert_eq!(
            reply,
            json!({"type":"profiles","profiles":[first,new,last],"edited":true,"savedPasswords":[]})
        );
        drop(send);
        let raw = fs::read_to_string(&scratch.0).unwrap();
        assert!(!raw.contains("not-for-disk"));
        let persisted: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(persisted["profiles"], reply["profiles"]);
        for field in ["hosts", "commands", "groups", "notes"] {
            assert_eq!(persisted[field], initial[field]);
        }
    }

    #[tokio::test]
    async fn frp_presets_persist_per_account_and_follow_explicit_removal() {
        use crate::store::FrpPreset;
        let scratch = Scratch::new("frp-presets");
        let key = "dev@[host]:22";
        let other = "ops@[host]:22";
        let p = FrpPreset {
            local: 8000,
            remote: 8080,
            to_server: true,
            direct: false,
        };
        let ssh = FrpPreset { direct: true, ..p };
        {
            let mut db = Store::load(scratch.0.clone()).unwrap();
            db.set_frp_preset(key, p, true).unwrap();
            db.set_frp_preset(key, p, true).unwrap();
            db.set_frp_preset(other, ssh, true).unwrap();
            assert!(
                db.set_frp_preset(key, FrpPreset { local: 0, ..p }, true)
                    .is_err()
            );
            for local in 1..FrpPreset::LIMIT as u16 {
                db.set_frp_preset(key, FrpPreset { local, ..p }, true)
                    .unwrap();
            }
            assert!(db.set_frp_preset(key, ssh, true).is_err());
            db.set_frp_preset(key, p, false).unwrap();
            assert!(!db.data.frp_presets[key].contains(&p));
        }
        let db = Store::load(scratch.0.clone()).unwrap();
        assert_eq!(db.data.frp_presets[key].len(), FrpPreset::LIMIT - 1);
        assert_eq!(db.data.frp_presets[other], [ssh]);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hub = Hub::new(
            Arc::new(Mutex::new(db)),
            Arc::new(move |msg| tx.send(msg).unwrap()),
            Handle::current(),
        );
        hub.handle_value(json!({"op":"frpPreset","id":999,"key":other,"preset":ssh,"save":false}));
        assert_eq!(rx.try_recv().unwrap()["type"], "notice");
        hub.handle_value(json!({"op":"remove","profile":{"host":"host","user":"dev","port":22}}));
        assert!(
            rx.try_iter()
                .any(|m| m["type"] == "frpPresets" && m["key"] == key && m["items"] == json!([]))
        );
        drop(hub);
        let saved = Store::load(scratch.0.clone()).unwrap().data.frp_presets;
        assert!(!saved.contains_key(key));
        assert_eq!(saved[other], [ssh]);
    }

    #[tokio::test]
    async fn frp_paths_survive_restart_and_are_removed_only_for_the_deleted_account() {
        let scratch = Scratch::new("frp-paths");
        let keys = [
            "dev@[host]:22",
            "ops@[host]:22",
            "dev@[host]:2222",
            "dev@[other]:22",
        ];
        {
            let mut db = Store::load(scratch.0.clone()).unwrap();
            db.change(|settings| {
                for (i, key) in keys.iter().enumerate() {
                    settings.frp_remote_tools.insert(
                        (*key).into(),
                        crate::store::FrpPaths {
                            frpc: format!("/opt/{i}/frpc"),
                            frps: String::new(),
                        },
                    );
                }
            })
            .unwrap();
        }
        let db = Store::load(scratch.0.clone()).unwrap();
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(
                db.data.frp_remote_tools[*key].frpc,
                format!("/opt/{i}/frpc")
            );
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hub = Hub::new(
            Arc::new(Mutex::new(db)),
            Arc::new(move |msg| tx.send(msg).unwrap()),
            Handle::current(),
        );
        hub.handle_value(json!({"op":"remove","profile":{"host":"host","user":"dev","port":22}}));
        assert!(
            rx.try_iter().any(|m| m["type"] == "frpPaths"
                && m["key"] == keys[0]
                && m["paths"]["frpc"] == "")
        );
        drop(hub);
        let remaining = Store::load(scratch.0.clone())
            .unwrap()
            .data
            .frp_remote_tools;
        assert_eq!(remaining.len(), 3);
        assert!(!remaining.contains_key(keys[0]));
    }

    #[tokio::test]
    async fn editing_and_removing_profiles_never_transfers_credentials() {
        let scratch = Scratch::new("forget");
        let p = json!({"name":"A","host":"one","port":22,"user":"u","keyPath":""});
        let mut alias = p.clone();
        alias["name"] = json!("B");
        for field in ["host", "port", "user", "keyPath", "remove"] {
            let key = "u@[one]:22";
            let initial = json!({"profiles":[p],"hosts":{"[one]:22":"fp"},
                "encrypted_passwords":{(key):"test-envelope"}});
            fs::write(&scratch.0, initial.to_string()).unwrap();
            let mut send = scratch.client();
            let rename = send(json!({"op":"editProfile","previous":p,"profile":alias}));
            assert_eq!(rename["savedPasswords"], json!([key]));
            assert!(!rename.to_string().contains("test-envelope"));
            let reply = if field == "remove" {
                send(json!({"op":"remove","profile":alias}))
            } else {
                let mut change = alias.clone();
                change[field] = if field == "port" {
                    json!(2222)
                } else {
                    json!("other")
                };
                send(json!({"op":"editProfile","previous":alias,"profile":change}))
            };
            assert_eq!(reply["savedPasswords"], json!([]));
            assert!(
                !fs::read_to_string(&scratch.0)
                    .unwrap()
                    .contains("test-envelope")
            );
        }
    }

    #[tokio::test]
    async fn switching_auth_methods_clears_saved_passwords_on_edit_and_replace() {
        let scratch = Scratch::new("auth-method");
        let account = "u@[one]:22";
        let password = json!({"host":"one","port":22,"user":"u"});
        for op in ["editProfile", "profile"] {
            for method in ["agent", "interactive", "privateKey"] {
                let initial = json!({"profiles":[password],"hosts":{"[one]:22":"fp"},
                    "encrypted_passwords":{(account):"old-envelope"}});
                fs::write(&scratch.0, initial.to_string()).unwrap();
                let mut send = scratch.client();
                let mut next = password.clone();
                next["authMethod"] = json!(method);
                if method == "privateKey" {
                    next["keyPath"] = json!("id_ed25519");
                }
                let reply = send(json!({"op":op,"previous":password,"profile":next}));
                assert_eq!(reply["profiles"][0]["authMethod"], method);
                assert_eq!(reply["savedPasswords"], json!([]));
                assert!(
                    !fs::read_to_string(&scratch.0)
                        .unwrap()
                        .contains("old-envelope")
                );
                let back = send(json!({"op":op,"previous":next,"profile":password}));
                assert_eq!(back["profiles"][0]["authMethod"], "password");
                assert_eq!(back["savedPasswords"], json!([]));
            }
        }
    }

    #[test]
    fn credentials_require_password_mode_in_both_request_and_saved_profile() {
        use crate::{credentials::Credential, store::AuthMethod};
        let scratch = Scratch::new("auth-storage");
        let initial = json!({
            "profiles":[
                {"host":"one","port":22,"user":"u"},
                {"host":"two","port":22,"user":"u","authMethod":"agent"}
            ],
            "hosts":{"[one]:22":"fp","[two]:22":"fp"},
            "encrypted_passwords":{"u@[one]:22":"keep","u@[two]:22":"drop"}
        });
        fs::write(&scratch.0, initial.to_string()).unwrap();
        let db = Arc::new(Mutex::new(Store::load(scratch.0.clone()).unwrap()));
        assert_eq!(db.lock().unwrap().data.saved_passwords(), ["u@[one]:22"]);
        assert!(!fs::read_to_string(&scratch.0).unwrap().contains("drop"));
        let mut request = db.lock().unwrap().data.profiles[0].clone();
        assert!(Credential::snapshot(&db, &request, "fp").is_some());
        for method in [
            AuthMethod::Interactive,
            AuthMethod::Agent,
            AuthMethod::PrivateKey,
        ] {
            request.auth_method = method;
            assert!(Credential::snapshot(&db, &request, "fp").is_none());
        }
        request.host = "two".into();
        request.auth_method = AuthMethod::Password;
        assert!(Credential::snapshot(&db, &request, "fp").is_none());
    }

    #[tokio::test]
    async fn profile_edits_reject_ambiguous_legacy_rows() {
        let scratch = Scratch::new("edit-duplicate");
        let old = json!({"host":"server","port":22,"user":"a"});
        let mut other = old.clone();
        other["host"] = json!("SERVER");
        other["name"] = json!("另一条");
        let initial = json!({"profiles":[old,other]}).to_string();
        fs::write(&scratch.0, &initial).unwrap();
        let reply = scratch.client()(json!({
            "op":"editProfile","previous":old,"profile":{"host":"new","port":22,"user":"a"}
        }));
        assert_eq!(reply["type"], "notice");
        assert_eq!(fs::read_to_string(&scratch.0).unwrap(), initial);
    }

    #[tokio::test]
    async fn groups_are_local_atomic_and_isolated_by_connection() {
        let scratch = Scratch::new("groups");
        fs::write(&scratch.0, r#"{"options":{"keep":false}}"#).unwrap();
        let mut send = scratch.client();
        let init = json!({"op":"init"});
        assert_eq!(send(init.clone())["groups"], json!({}));
        let key = "dev@[2001:db8::1]:2222";
        let save = |key: &str, base: &Value, groups: Value| json!({"op":"saveGroups","key":key,"base":base,"groups":groups,"request":12,"id":3});
        let input = json!([{"name":"  巡检  ","dir":"/srv/我的 项目","commands":"pwd\n\tls -l\n"}]);
        let stored = json!([{"name":"巡检","dir":"/srv/我的 项目","commands":"pwd\n\tls -l\n"}]);
        assert_eq!(
            send(save(key, &json!([]), input)),
            json!({"type":"groups","key":key,"groups":stored,"request":12,"id":3})
        );
        let demo = json!({"name":"演示","commands":"uptime"});
        let reply = send(save(
            "ops@[host]:22",
            &json!([]),
            Value::Array(vec![demo.clone(); 100]),
        ));
        assert_eq!(reply["groups"].as_array().unwrap().len(), 100);
        assert_eq!(reply["groups"][0]["dir"], "");
        for request in [
            save(key, &stored, Value::Array(vec![demo.clone(); 101])),
            save(
                key,
                &stored,
                json!([demo, {"name":"损坏的分组","commands":" "} ]),
            ),
            save(
                key,
                &stored,
                json!([{"name":tr("缺少命令", "Missing command")}]),
            ),
            save("wrong", &json!([]), json!([])),
            json!({"op":"saveGroups","id":3,"request":12,"key":key,"groups":[]}),
        ] {
            let reply = send(request.clone());
            assert_eq!(reply["type"], "groupsError");
            assert_eq!(reply["key"], request["key"]);
            assert_eq!(reply["request"], request["request"]);
            assert_eq!(reply["id"], request["id"]);
            assert!(reply["text"].as_str().is_some_and(|s| !s.is_empty()));
        }
        drop(send);
        let mut restarted = scratch.client();
        let state = restarted(init.clone());
        assert_eq!(state["groups"][key], stored);
        assert_eq!(state["commands"], json!({}));
        assert_eq!(
            restarted(save(key, &stored, json!([])))["groups"],
            json!([])
        );
        drop(restarted);
        let groups = scratch.client()(init);
        assert!(groups["groups"].get(key).is_none());
        assert_eq!(
            groups["groups"]["ops@[host]:22"].as_array().unwrap().len(),
            100
        );
    }

    #[tokio::test]
    async fn concurrent_group_saves_compare_the_snapshot_before_replacing() {
        let scratch = Scratch::new("conflicting-groups");
        let mut send = scratch.client();
        let key = "dev@[host]:22";
        let save = |id: u64, request: u64, base: &Value, groups: &Value| {
            json!({"op":"saveGroups","id":id,"request":request,"key":key,
                "base":base,"groups":groups})
        };
        let v1 = json!([{"name":"部署","dir":"/srv/staging","commands":"pwd"}]);
        let v2 = json!([{"name":"部署","dir":"/srv/prod","commands":"pwd"}]);
        let v3 = json!([{"name":"部署","dir":"/srv/prod","commands":"ls"}]);
        let empty = json!([]);
        assert_eq!(send(save(1, 10, &empty, &v1))["type"], "groups");
        assert_eq!(send(save(1, 11, &v1, &v2))["type"], "groups");
        let before = fs::read(&scratch.0).unwrap();
        for (request, base, replacement) in [(12, &empty, &v3), (13, &v1, &empty), (14, &v3, &v1)] {
            let reply = send(save(2, request, base, replacement));
            assert_eq!(reply["type"], "groupsError");
            assert_eq!(reply["id"], 2);
            assert_eq!(reply["request"], request);
            assert_eq!(reply["groups"], v2);
            assert_eq!(fs::read(&scratch.0).unwrap(), before);
        }
        assert_eq!(send(save(2, 15, &v2, &v3))["type"], "groups");
        drop(send);
        assert_eq!(scratch.client()(json!({"op":"init"}))["groups"][key], v3);
    }

    #[tokio::test]
    async fn directory_bookmarks_merge_per_account_and_survive_restart() {
        let scratch = Scratch::new("bookmarks");
        let key = "dev@[host]:22";
        let other = "ops@[host]:22";
        {
            let mut db = Store::load(scratch.0.clone()).unwrap();
            for bad in ["", "logs", "/../etc", "/a//b"] {
                assert!(db.set_directory_bookmark(key, bad, true).is_err());
            }
            db.set_directory_bookmark(key, "/var/log", true).unwrap();
            db.set_directory_bookmark(key, "/项目 A", true).unwrap();
            db.set_directory_bookmark(other, "/", true).unwrap();
            db.rename_bookmark(key, "/项目 A", "项目").unwrap();
            db.rename_bookmark(key, "/var/log", "日志").unwrap();
            assert!(db.rename_bookmark(other, "/项目 A", "错误").is_err());
            let snapshot = fs::read(&scratch.0).unwrap();
            assert_eq!(
                db.set_directory_bookmark(key, "/var/log", true).unwrap(),
                ["/项目 A", "/var/log"]
            );
            assert_eq!(fs::read(&scratch.0).unwrap(), snapshot);
            assert_eq!(
                db.set_directory_bookmark(key, "/var/log", false).unwrap(),
                ["/项目 A"]
            );
        }
        {
            let mut send = scratch.client();
            let saved = send(json!({"op":"init"}));
            assert_eq!(saved["directoryBookmarks"][key], json!(["/项目 A"]));
            assert_eq!(saved["bookmarkNames"][key], json!({"/项目 A":"项目"}));
            assert_eq!(saved["directoryBookmarks"][other], json!(["/"]));
            let stale = send(
                json!({"op":"directoryBookmark","id":404,"key":other,"path":"/","saved":false}),
            );
            assert_eq!(stale["type"], "notice");
            send(json!({"op":"remove","profile":{"host":"host","user":"dev","port":22}}));
        }
        let init = scratch.client()(json!({"op":"init"}));
        assert_eq!(init["directoryBookmarks"], json!({other: ["/"]}));
        assert!(init["bookmarkNames"][key].is_null());
    }

    #[tokio::test]
    async fn process_notes_roundtrip_in_legacy_config_without_ssh() {
        let scratch = Scratch::new("notes");
        fs::write(&scratch.0, r#"{"options":{"font":18},"profiles":[]}"#).unwrap();
        let mut send = scratch.client();
        let init = json!({"op":"init"});
        assert_eq!(send(init.clone())["notes"], json!({}));
        let key = r#"["dev@[host]:22",1700000000,123,456]"#;
        let update = |note: &str| json!({"op":"processNote","key":key,"note":note});
        let success = |note: &str| json!({"type":"processNote","key":key,"note":note});
        let han = "字".repeat(50);
        assert_eq!(send(update(&han)), success(&han));
        for bad in [
            "字".repeat(51),
            "🚀".repeat(51),
            "一\n二".into(),
            "一\u{2028}二".into(),
        ] {
            let error = send(update(&bad));
            assert_eq!(error["type"], "noteError");
            assert_eq!(error["key"], key);
            assert!(error["text"].as_str().is_some_and(|s| !s.is_empty()));
        }
        drop(send);
        let mut restarted = scratch.client();
        let state = restarted(init.clone());
        assert_eq!(state["notes"][key], han);
        assert_eq!(state["options"]["font"], 18);
        let emoji = "🚀".repeat(50);
        assert_eq!(restarted(update(&emoji)), success(&emoji));
        assert_eq!(restarted(init.clone())["notes"][key], emoji);
        assert_eq!(restarted(update("　 ")), success(""));
        drop(restarted);
        assert_eq!(scratch.client()(init)["notes"], json!({}));
    }

    #[tokio::test]
    async fn language_is_validated_and_survives_other_settings_changes() {
        let scratch = Scratch::new("language");
        for (options, expected) in [
            (json!({}), "zh-CN"),
            (json!({"language":"en"}), "en"),
            (json!({"font": 17}), "en"),
            (json!({"language":"unknown"}), "zh-CN"),
        ] {
            let mut hub = Hub::new(
                Arc::new(Mutex::new(Store::load(scratch.0.clone()).unwrap())),
                Arc::new(|v| assert_ne!(v["type"], "notice", "{v}")),
                Handle::current(),
            );
            hub.handle(&json!({"op":"options","options":options}).to_string());
            drop(hub);
            assert_eq!(
                Store::load(scratch.0.clone()).unwrap().data.options["language"],
                expected
            );
        }
    }

    #[tokio::test]
    async fn terminal_scrollback_defaults_and_bounds_survive_reload() {
        let scratch = Scratch::new("scrollback");
        let mut hub = Hub::new(
            Arc::new(Mutex::new(Store::load(scratch.0.clone()).unwrap())),
            Arc::new(|v| assert_ne!(v["type"], "notice", "{v}")),
            Handle::current(),
        );
        for (options, expected) in [
            (json!({}), 3000),
            (json!({"scrollback":0}), 100),
            (json!({"scrollback":7000}), 7000),
            (json!({"scrollback":10001}), 10000),
        ] {
            hub.handle(&json!({"op":"options","options":options}).to_string());
            let saved: Value = serde_json::from_slice(&fs::read(&scratch.0).unwrap()).unwrap();
            assert_eq!(saved["options"]["scrollback"], expected);
        }
    }

    #[tokio::test]
    async fn failed_opt_out_stops_recording_and_retries_cleanup_at_shutdown() {
        let scratch = Scratch::new("history-opt-out");
        let path = &scratch.0;
        let storage = Arc::new(Mutex::new(Store::load(path.clone()).unwrap()));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hub = Hub::new(
            storage,
            Arc::new(move |m| tx.send(m).unwrap()),
            Handle::current(),
        );
        let key = "dev@[one]:22";
        hub.handle_value(json!({"op":"options","options":{"keep":true}}));
        hub.record(key, "whoami");
        hub.flush_history().unwrap();
        hub.record(key, "hostname");
        let prior = path.with_extension("prev");
        fs::rename(path, &prior).unwrap();
        fs::create_dir(path).unwrap();
        hub.handle_value(json!({"op":"options","options":{"keep":false}}));
        assert!(!hub.keep_history && hub.history_cleanup_pending);
        let warning = rx.try_iter().find(|m| m["type"] == "notice").unwrap();
        assert_eq!(warning["keep"], false);
        assert!(hub.pending.lock().unwrap().entries.is_empty());
        assert!(hub.flush_history().is_err());
        fs::remove_dir(path).unwrap();
        fs::rename(prior, path).unwrap();
        hub.record(key, "pwd");
        assert!(hub.pending.lock().unwrap().entries.is_empty());
        hub.flush_history().unwrap();
        let disk: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(disk["options"]["keep"], false);
        assert_eq!(disk["commands"], json!({}));
    }

    #[tokio::test]
    async fn removing_a_profile_forgets_pending_history_and_notifies_open_tabs() {
        let scratch = Scratch::new("history-remove");
        let profile = json!({"host":"one","port":22,"user":"dev"});
        let key = "dev@[one]:22";
        fs::write(
            &scratch.0,
            json!({"profiles":[profile],"options":{"keep":true},
            "commands":{(key):["ls"], "ops@[two]:22":["whoami"]}})
            .to_string(),
        )
        .unwrap();
        let storage = Arc::new(Mutex::new(Store::load(scratch.0.clone()).unwrap()));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hub = Hub::new(
            storage,
            Arc::new(move |m| tx.send(m).unwrap()),
            Handle::current(),
        );
        hub.record(key, "pwd");
        hub.handle_value(json!({"op":"remove","profile":profile}));
        hub.flush_history().unwrap();
        let disk: Value = serde_json::from_slice(&fs::read(&scratch.0).unwrap()).unwrap();
        assert_eq!(disk["commands"], json!({"ops@[two]:22":["whoami"]}));
        assert!(
            rx.try_iter()
                .any(|m| m == json!({"type":"historyCleared","key":key}))
        );
    }

    #[tokio::test]
    async fn history_needs_opt_in_and_is_cleared_on_disk() {
        let scratch = Scratch::new("history");
        let path = scratch.0.clone();
        let storage = Arc::new(Mutex::new(Store::load(path.clone()).unwrap()));
        let mut hub = Hub::new(
            storage,
            Arc::new(|v| assert_ne!(v["type"], "notice", "{v}")),
            Handle::current(),
        );
        let key = "user@[example.org]:22";
        let disk = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
        hub.record(key, "ls -l");
        hub.flush_history().unwrap();
        assert!(!path.exists());
        hub.handle(r#"{"op":"options","options":{"keep":true}}"#);
        hub.record(key, "df -h");
        hub.record(key, "ls -l");
        hub.record(key, "df -h");
        hub.record(key, "curl -u api:private example.org");
        assert_eq!(disk()["commands"], json!({}));
        assert_eq!(hub.pending.lock().unwrap().entries[key].len(), 2);
        hub.flush_history().unwrap();
        assert_eq!(disk()["commands"][key], json!(["df -h", "ls -l"]));
        hub.record(key, "hostname");
        hub.handle(&json!({"op":"clearHistory","key":key}).to_string());
        hub.flush_history().unwrap();
        assert_eq!(disk()["commands"], json!({}));
        hub.record(key, "whoami");
        for _ in 0..60 {
            if hub.pending.lock().unwrap().entries.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(hub.storage.lock().unwrap().data.commands[key], ["whoami"]);
        assert_eq!(disk()["commands"][key], json!(["whoami"]));
        hub.record(key, "date");
        hub.handle(r#"{"op":"options","options":{"keep":false}}"#);
        hub.flush_history().unwrap();
        assert_eq!(disk()["commands"], json!({}));
    }

    #[test]
    fn stable_lock_prevents_host_and_history_rollback() {
        let scratch = Scratch::new("exclusive");
        let path = &scratch.0;
        let mut first = Store::load(path.clone()).unwrap();
        first
            .change(|d| {
                d.hosts.insert("host".into(), "old".into());
                d.options = json!({"keep":true});
                d.commands
                    .insert("user@[host]:22".into(), vec!["pwd".into()]);
            })
            .unwrap();
        assert!(Store::load(path.clone()).is_err());
        first
            .change(|d| {
                d.hosts.insert("host".into(), "current".into());
                d.options = json!({"keep":false});
                d.commands.clear();
            })
            .unwrap();
        assert!(Store::load(path.clone()).is_err());
        drop(first);
        let mut next = Store::load(path.clone()).unwrap();
        next.change(|d| d.options["font"] = json!(18)).unwrap();
        assert_eq!(next.data.hosts["host"], "current");
        assert_eq!(next.data.options["keep"], false);
        assert!(next.data.commands.is_empty());
    }

    #[test]
    fn legacy_history_excludes_credentials() {
        let scratch = Scratch::new("private");
        let credentials = [
            "curl -u user:pass https://example.org",
            "curl -sSu'user:pass' example.org",
            "mysql -uroot -pdemo",
            "mysql -p'demo'",
            "docker login server -p demo",
            "git clone https://alice:private@example.org/repo",
            "redis-cli -a demo",
            "export API_KEY=demo",
            "curl -H 'Authorization: Bearer abc' x",
            " echo demo",
            "ls\npwd",
        ];
        for line in credentials {
            assert!(!recordable(line), "{line}");
        }
        let mut commands = credentials.to_vec();
        commands.push("ls -la");
        fs::write(
            &scratch.0,
            json!({"commands":{"key":commands},"options":{"keep":true}}).to_string(),
        )
        .unwrap();
        let db = Store::load(scratch.0.clone()).unwrap();
        assert_eq!(db.data.commands["key"], ["ls -la"]);
        let saved: Value = serde_json::from_slice(&fs::read(&scratch.0).unwrap()).unwrap();
        assert_eq!(saved["commands"]["key"], json!(["ls -la"]));
    }

    #[cfg(unix)]
    #[test]
    fn private_directory_and_config_keep_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("mode");
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let path = &scratch.0;
        crate::store::prepare_data_directory(path.parent().unwrap()).unwrap();
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        let mut db = Store::load(path.clone()).unwrap();
        db.change(|_| {}).unwrap();
        assert_eq!(mode(path), 0o600);
        assert_eq!(mode(&path.with_extension("lock")), 0o600);
        fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
        db.change(|_| {}).unwrap();
        assert_eq!(mode(path), 0o400);
    }
}

use crate::{
    connection::{Connection, Emit, Storage},
    store::Profile,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::runtime::Handle;
use zeroize::Zeroizing;

pub struct Hub {
    plugins: crate::components::Registry,
    sessions: HashMap<u64, Connection>,
    storage: Storage,
    emit: Emit,
    rt: Handle,
}
impl Hub {
    pub fn new(storage: Storage, emit: Emit, rt: Handle) -> Self {
        Self {
            plugins: Default::default(),
            storage,
            emit,
            rt,
            sessions: Default::default(),
        }
    }
    pub fn handle(&mut self, raw: &str) {
        if raw.len() > 14 * 1024 * 1024 {
            (self.emit)(json!({"type":"notice","text":"消息超过 14 MiB，已取消操作"}));
            return;
        }
        let Ok(mut cmd) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        let id = cmd["id"].as_u64().unwrap_or(0);
        let op = cmd["op"].as_str().unwrap_or_default().to_owned();
        if let Err(e) = self.route(&op, id, &mut cmd) {
            if op == "component" {
                (self.emit)(
                    json!({"type":"component","id":id,"tool":cmd["tool"],"action":cmd["action"],"items":[],"ok":false,"text":e.to_string()}),
                );
                return;
            }
            if matches!(op.as_str(), "processNote" | "saveGroups") {
                let key = cmd["key"].as_str().unwrap_or_default();
                let kind = if op == "saveGroups" {
                    "groupsError"
                } else {
                    "noteError"
                };
                (self.emit)(json!({"type":kind,"key":key,"text":format!("{e:#}")}));
                return;
            }
            let kind = match op.as_str() {
                "connect" => "closed",
                "list" | "open" | "save" | "mkdir" | "download" | "upload" => "fileError",
                _ => "notice",
            };
            (self.emit)(json!({"type":kind,"id":id,"op":op,"text":format!("{e:#}")}));
        }
    }
    fn route(&mut self, op: &str, id: u64, cmd: &mut Value) -> Result<()> {
        let emit = self.emit.clone();
        match op {
            "choosePlugins" | "removePlugins" => {
                let registry = self.plugins.clone();
                let storage = self.storage.clone();
                let remove = op == "removePlugins";
                self.rt.spawn_blocking(move || {
                    if let Err(e) = registry.choose(&storage, &emit, remove) {
                        emit(json!({"type":"notice","text":format!("无法加载插件 · {e:#}")}));
                    }
                });
            }
            "init" => {
                if let Err(e) = self.plugins.restore(&self.storage, &emit) {
                    emit(json!({"type":"notice","text":format!("插件未加载 · {e:#}")}));
                }
                let db = self.storage.lock().unwrap();
                emit(json!({
                    "type":"init", "profiles":db.data.profiles, "options":db.data.options,
                    "commands":db.data.commands, "notes":db.data.notes, "groups":db.data.groups
                }));
            }
            "saveGroups" => {
                let raw = cmd["groups"].take();
                let key = cmd["key"].as_str().context("缺少连接标识")?;
                ensure!(
                    raw.as_array()
                        .is_some_and(|items| items.iter().all(Value::is_object)),
                    "命令组列表格式错误"
                );
                let groups = serde_json::from_value(raw)
                    .map_err(|_| anyhow::anyhow!("请检查名称、工作目录和命令格式"))?;
                let reply = {
                    let mut db = self.storage.lock().unwrap();
                    let saved = db.set_groups(key, groups)?;
                    json!({"type":"groups","key":key,"groups":saved})
                };
                emit(reply);
            }
            "processNote" => {
                let key = cmd["key"].as_str().context("缺少进程标识")?;
                let note = cmd["note"].as_str().context("缺少进程备注")?;
                let saved = self.storage.lock().unwrap().set_process_note(key, note)?;
                emit(json!({"type":"processNote","key":key,"note":saved}));
            }
            "options" => {
                let o = &cmd["options"];
                let font = o["font"].as_u64().unwrap_or(15).clamp(11, 26);
                let interval = o["interval"].as_u64().unwrap_or(2).clamp(1, 30);
                let keep = o["keep"] == true;
                self.storage.lock().unwrap().change(|db| {
                    db.options = json!({"font":font,"interval":interval,"keep":keep});
                    if let Some(components) = o["components"].as_array() {
                        db.options["components"] = json!(
                            components
                                .iter()
                                .filter_map(|v| v.as_str())
                                .filter(|v| v.len() <= 40
                                    && v.starts_with("extra-")
                                    && v.bytes().all(|c| c.is_ascii_lowercase()
                                        || c.is_ascii_digit()
                                        || c == b'-'))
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
                    if !keep {
                        db.commands.clear();
                    }
                })?;
            }
            "history" => {
                let key = cmd["key"].as_str().context("缺少连接标识")?;
                let history = cmd["items"]
                    .as_array()
                    .context("缺少命令列表")?
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
                    .take(200)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                self.storage.lock().unwrap().change(|db| {
                    if db.options["keep"] == true && !history.is_empty() {
                        db.commands.insert(key.to_string(), history);
                    } else {
                        db.commands.remove(key);
                    }
                })?;
            }
            "profile" | "remove" => {
                let p: Profile = serde_json::from_value(cmd["profile"].take())?;
                p.validate()?;
                let mut db = self.storage.lock().unwrap();
                db.change(|d| {
                    d.profiles.retain(|x| x.id() != p.id());
                    if op == "profile" {
                        d.profiles.insert(0, p)
                    } else {
                        d.commands.remove(&p.id());
                    }
                })?;
                emit(json!({"type":"profiles","profiles":db.data.profiles}));
            }
            "selectKey" => {
                self.rt.spawn_blocking(move || {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("选择 SSH 私钥文件")
                        .pick_file()
                    {
                        emit(json!({"type":"key","path":path.to_string_lossy()}));
                    }
                });
            }
            "copy" => {
                let text = cmd["text"].as_str().context("无可复制的内容")?;
                arboard::Clipboard::new()?.set_text(text)?;
                emit(json!({"type":"notice","text":"已复制到剪贴板"}));
            }
            "paste" => {
                let text = arboard::Clipboard::new()?
                    .get_text()
                    .context("剪贴板中没有文本")?;
                ensure!(
                    text.len() <= 1024 * 1024,
                    "粘贴内容超过 1 MiB，请使用文件上传"
                );
                emit(json!({"type":"paste","id":id,"text":text}));
            }
            "connect" => {
                ensure!(id != 0 && !self.sessions.contains_key(&id), "会话编号重复");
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
                    Connection::spawn(&self.rt, profile, secret, self.storage.clone(), send, cmd),
                );
            }
            "close" => {
                self.sessions.remove(&id);
            }
            "component" => {
                self.plugins.authorize(cmd)?;
                self.sessions
                    .get_mut(&id)
                    .context("会话未连接")?
                    .dispatch(cmd.clone())?;
            }
            _ => match self.sessions.get_mut(&id) {
                Some(s) => s.dispatch(cmd.take())?,
                None if op == "ack" || op == "resize" => {}
                None => bail!("会话未连接"),
            },
        }
        Ok(())
    }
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
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn groups_are_local_atomic_and_isolated_by_connection() {
        let scratch = Scratch::new("groups");
        fs::write(&scratch.0, r#"{"options":{"keep":false}}"#).unwrap();
        let mut send = scratch.client();
        let init = json!({"op":"init"});
        assert_eq!(send(init.clone())["groups"], json!({}));
        let key = "dev@[2001:db8::1]:2222";
        let save = |key: &str, groups: Value| json!({"op":"saveGroups","key":key,"groups":groups});
        let input = json!([{"name":"  巡检  ","dir":"/srv/我的 项目","commands":"pwd\n\tls -l\n"}]);
        let stored = json!([{"name":"巡检","dir":"/srv/我的 项目","commands":"pwd\n\tls -l\n"}]);
        assert_eq!(
            send(save(key, input)),
            json!({"type":"groups","key":key,"groups":stored})
        );
        let demo = json!({"name":"演示","commands":"uptime"});
        let reply = send(save("ops@[host]:22", Value::Array(vec![demo.clone(); 100])));
        assert_eq!(reply["groups"].as_array().unwrap().len(), 100);
        assert_eq!(reply["groups"][0]["dir"], "");
        for request in [
            save(key, Value::Array(vec![demo.clone(); 101])),
            save(key, json!([demo, {"name":"损坏的分组","commands":" "} ])),
            save(key, json!([{"name":"缺少命令"}])),
            save("wrong", json!([])),
        ] {
            let reply = send(request.clone());
            assert_eq!(reply["type"], "groupsError");
            assert_eq!(reply["key"], request["key"]);
            assert!(reply["text"].as_str().is_some_and(|s| !s.is_empty()));
        }
        drop(send);
        let mut restarted = scratch.client();
        let state = restarted(init.clone());
        assert_eq!(state["groups"][key], stored);
        assert_eq!(state["commands"], json!({}));
        assert_eq!(restarted(save(key, json!([])))["groups"], json!([]));
        let groups = scratch.client()(init);
        assert!(groups["groups"].get(key).is_none());
        assert_eq!(
            groups["groups"]["ops@[host]:22"].as_array().unwrap().len(),
            100
        );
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
        assert_eq!(scratch.client()(init)["notes"], json!({}));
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
        let history =
            json!({"op":"history","key":"user@[example.org]:22","items":["df -h","ls -l"]})
                .to_string();
        hub.handle(&history);
        assert!(Store::load(path.clone()).unwrap().data.commands.is_empty());
        hub.handle(r#"{"op":"options","options":{"keep":true}}"#);
        hub.handle(&history);
        assert_eq!(
            Store::load(path.clone()).unwrap().data.commands["user@[example.org]:22"].len(),
            2
        );
        hub.handle(r#"{"op":"options","options":{"keep":false}}"#);
        assert!(Store::load(path.clone()).unwrap().data.commands.is_empty());
    }
}

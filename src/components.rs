//! Local, explicitly trusted plugin directories. The webview can request
//! only operations declared by a previously approved manifest.
use crate::connection::{Emit, Storage};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Source {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    api: u8,
    id: String,
    tab: String,
    name: String,
    icon: String,
    title: String,
    description: String,
    actions: Vec<String>,
}
struct Plugin {
    meta: Manifest,
    style: String,
    view: String,
    remote: String,
}
#[derive(Default)]
struct Catalog {
    source: Option<Source>,
    plugins: BTreeMap<String, Plugin>,
    restart_required: bool,
}
#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<Catalog>>);

fn read(dir: &Path, name: &str, hash: &mut Sha256) -> Result<String> {
    let path = dir.join(name);
    let attr = path
        .symlink_metadata()
        .with_context(|| format!("插件缺少 {name}"))?;
    ensure!(
        attr.is_file() && attr.len() <= 512 * 1024 && path.canonicalize()?.parent() == Some(dir),
        "插件文件无效或超过 512 KiB"
    );
    let data = fs::read_to_string(&path)?;
    hash.update((data.len() as u64).to_be_bytes());
    hash.update(data.as_bytes());
    Ok(data)
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 30
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
fn scan(path: &Path) -> Result<Catalog> {
    ensure!(path.is_absolute() && path.is_dir(), "请选择本地插件目录");
    let root = path.canonicalize()?;
    let mut dirs = vec![];
    if root.join("plugin.json").is_file() {
        dirs.push(root.clone())
    } else {
        for (i, entry) in fs::read_dir(&root)?.enumerate() {
            ensure!(i < 1024, "目录条目过多，请选择专用插件目录");
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("plugin.json").is_file() {
                let dir = entry.path().canonicalize()?;
                ensure!(dir.parent() == Some(&root), "插件目录不能指向外部路径");
                dirs.push(dir);
            }
        }
    }
    dirs.sort();
    ensure!(
        (1..=32).contains(&dirs.len()),
        "请选含有 plugin.json 的插件文件夹或它们的上级目录（最多 32 个插件）"
    );
    let mut plugins = BTreeMap::new();
    let mut tabs = HashSet::new();
    let mut hash = Sha256::new();
    let mut bytes = 0;
    for dir in dirs {
        let meta: Manifest = serde_json::from_str(&read(&dir, "plugin.json", &mut hash)?)
            .context("无法读取 plugin.json")?;
        ensure!(
            meta.api == 1
                && identifier(&meta.id)
                && identifier(&meta.tab)
                && tabs.insert(meta.tab.clone())
                && meta.icon.bytes().all(|b| b.is_ascii_alphanumeric())
                && meta.icon.len() <= 50
                && [&meta.name, &meta.title, &meta.description]
                    .iter()
                    .all(|v| !v.is_empty() && v.len() <= 250 && !v.chars().any(char::is_control))
                && (1..=32).contains(&meta.actions.len())
                && meta.actions.iter().all(|s| identifier(s)),
            "插件清单不规范、版本不支持或标签重复"
        );
        let view = read(&dir, "view.js", &mut hash)?;
        let style = read(&dir, "view.css", &mut hash)?;
        let remote = read(&dir, "remote.py", &mut hash)?;
        bytes += view.len() + style.len() + remote.len();
        ensure!(bytes <= 8 * 1024 * 1024, "插件目录超过 8 MiB");
        ensure!(
            plugins
                .insert(
                    meta.id.clone(),
                    Plugin {
                        meta,
                        view,
                        style,
                        remote
                    }
                )
                .is_none(),
            "插件 ID 重复"
        );
    }
    Ok(Catalog {
        source: Some(Source {
            path: path.to_owned(),
            sha256: format!("{:x}", hash.finalize()),
        }),
        plugins,
        restart_required: false,
    })
}

impl Registry {
    pub fn restore(&self, storage: &Storage, emit: &Emit) -> Result<()> {
        let source = storage.lock().unwrap().data.plugin_source.clone();
        if let Some(source) = source {
            let catalog = scan(&source.path)?;
            ensure!(
                catalog.source.as_ref().unwrap().sha256 == source.sha256,
                "插件内容已改变，已停用。请重新选择目录并核对来源"
            );
            self.activate(catalog, emit, false);
        }
        Ok(())
    }
    fn activate(&self, catalog: Catalog, emit: &Emit, interactive: bool) {
        let mut current = self.0.lock().unwrap();
        // Do not combine the previous JS runtime with a different set of
        // remote scripts. An already loaded runtime is replaced on restart.
        let changed = current.source.is_some() || current.restart_required;
        *current = catalog;
        if changed {
            current.restart_required = true;
            current.plugins.clear();
        }
        for plugin in current.plugins.values() {
            emit(
                json!({"type":"localPlugin","meta":plugin.meta,"view":plugin.view,"style":plugin.style}),
            );
        }
        emit(
            json!({"type":"pluginDirectory","path":current.source.as_ref().map(|s|&s.path),"interactive":interactive,"changed":changed}),
        );
    }
    pub fn choose(&self, storage: &Storage, emit: &Emit, remove: bool) -> Result<()> {
        ensure!(
            !self.0.lock().unwrap().restart_required,
            "插件目录已更改，请重启 ReefSSH"
        );
        let catalog = if remove {
            Catalog::default()
        } else {
            let Some(path) = rfd::FileDialog::new()
                .set_title("选择插件目录")
                .pick_folder()
            else {
                return Ok(());
            };
            let catalog = scan(&path)?;
            let names = catalog
                .plugins
                .values()
                .map(|p| p.meta.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let message = format!(
                "目录：{}\n插件：{}\nSHA-256：{}\n\n插件代码可以访问终端、连接信息和远端服务器，拥有和应用界面相同的权限。仅加载你已核实的本地源码。目录内容改变后需要重新确认。",
                path.display(),
                names,
                catalog.source.as_ref().unwrap().sha256
            );
            let answer = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title("信任并加载这些插件？")
                .set_description(message)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            if answer != rfd::MessageDialogResult::Yes {
                return Ok(());
            }
            catalog
        };
        storage
            .lock()
            .unwrap()
            .change(|db| db.plugin_source = catalog.source.clone())?;
        self.activate(catalog, emit, true);
        Ok(())
    }
    pub fn authorize(&self, cmd: &mut Value) -> Result<()> {
        let set = self.0.lock().unwrap();
        let plugin = set
            .plugins
            .get(cmd["tool"].as_str().unwrap_or_default())
            .context("插件未加载，请选择已信任的目录")?;
        ensure!(
            plugin
                .meta
                .actions
                .iter()
                .any(|a| cmd["action"] == a.as_str()),
            "插件未声明此操作"
        );
        cmd["remoteSource"] = json!(plugin.remote);
        Ok(())
    }
}

// This trusted event only originates in Registry::activate. Remote messages
// are always data, and never passed to this function as code.
pub fn install_script(data: &Value) -> Result<String> {
    let meta = serde_json::to_string(&data["meta"])?;
    let css = serde_json::to_string(&data["style"])?;
    let body = data["view"].as_str().context("无效的界面脚本")?;
    Ok(format!(
        "window.installLocalPlugin({meta},{css},function(registerPlugin,pluginId){{\n{body}\n}});"
    ))
}
pub fn command(cmd: &Value) -> Result<(String, &str)> {
    let tool = cmd["tool"].as_str().context("缺少插件 ID")?;
    let action = cmd["action"].as_str().context("缺少插件操作")?;
    ensure!(identifier(tool) && identifier(action), "无效的插件操作");
    let code = cmd["remoteSource"].as_str().context("插件未授权")?;
    let mut request = cmd.clone();
    for key in ["id", "op", "remoteSource"] {
        request.as_object_mut().unwrap().remove(key);
    }
    let encoded = STANDARD.encode(serde_json::to_vec(&request)?);
    ensure!(encoded.len() <= 16384, "插件参数过长");
    Ok((
        format!("# REEF_COMPONENT {tool} {action}\npython3 -I -B - '{encoded}'"),
        code,
    ))
}
pub fn response(buf: &[u8]) -> Result<Vec<Value>> {
    let line = buf
        .rsplit(|b| *b == b'\n')
        .find(|line| !line.iter().all(u8::is_ascii_whitespace))
        .unwrap_or_default();
    let mut response: Value = serde_json::from_slice(line).context("插件未返回有效数据")?;
    if response["ok"] != true {
        bail!(
            "{}",
            response["text"]
                .as_str()
                .unwrap_or("插件执行失败")
                .chars()
                .take(768)
                .collect::<String>()
        );
    }
    let items = response["items"].take();
    ensure!(
        items
            .as_array()
            .is_some_and(|list| list.iter().all(Value::is_object)),
        "插件返回格式错误"
    );
    Ok(serde_json::from_value(items)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loaded_plugins_are_scoped_to_a_trusted_snapshot() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("reef-plugins-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let plugin = dir.join("unit");
        fs::create_dir(&plugin)?;
        fs::write(plugin.join("plugin.json"),br#"{"api":1,"id":"unit","tab":"unit","name":"Unit","icon":"Box","title":"Unit","description":"Local","actions":["list"]}"#)?;
        fs::write(plugin.join("view.js"), "registerPlugin({});")?;
        fs::write(plugin.join("view.css"), "")?;
        fs::write(plugin.join("remote.py"), "print('original')")?;
        let initial = scan(&dir)?;
        let mut db = crate::store::Store::load(dir.join("connections.json"))?;
        db.data.plugin_source = initial.source.clone();
        let db = Arc::new(Mutex::new(db));
        let loader = Registry::default();
        let emit: Emit = Arc::new(|_| {});
        loader.restore(&db, &emit)?;
        let mut request =
            json!({"tool":"unit","action":"list","remoteSource":"override","zone":"x'\n"});
        loader.authorize(&mut request)?;
        let (shell, body) = command(&request)?;
        assert_eq!(body, "print('original')");
        assert_eq!(shell.lines().count(), 2);
        assert!(!shell.contains("override"));
        request["action"] = json!("delete");
        assert!(loader.authorize(&mut request).is_err());
        fs::write(plugin.join("remote.py"), "changed")?;
        assert!(Registry::default().restore(&db, &emit).is_err());
        loader.activate(Catalog::default(), &emit, true);
        request["action"] = json!("list");
        assert!(loader.authorize(&mut request).is_err());
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn undeclared_actions_and_untrusted_scripts_are_denied() {
        let registry = Registry::default();
        let mut v = json!({"tool":"demo","action":"list","remoteSource":"injected"});
        assert!(registry.authorize(&mut v).is_err());
        for invalid in ["", "a;echo", "ABC", "tool\n1", "../x"] {
            assert!(!identifier(invalid));
        }
        assert!(response(b"banner\n{\"ok\":true,\"items\":[{\"a\":1}]}\n").is_ok());
        assert!(response(b"{\"ok\":false,\"text\":\"no\"}").is_err());
    }
}

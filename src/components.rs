//! Explicitly trusted native plugins. Only validated declarative views reach
//! the UI. Remote code is retained in the registry and sent only over SSH.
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
    view: View,
    remote: String,
}

// API 2 is a data-only protocol. There is no local interpreter, dynamic
// library loading, command interpolation, or callback into the host.
#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct View {
    pub rows: String,
    pub selector: String,
    pub choices: String,
    pub summary: Vec<Column>,
    pub columns: Vec<Column>,
    pub filters: Vec<Filter>,
    pub reader: String,
    pub commands: Vec<Command>,
    pub sample_key: String,
    pub preserve: Vec<String>,
    pub retain: String,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Column {
    pub key: String,
    pub title: String,
    pub width: u16,
    pub format: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub title: String,
    pub key: String,
    pub values: Vec<String>,
    pub inverse: bool,
    pub positive: Vec<String>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub title: String,
    pub hint: String,
    pub default: String,
    pub choices: Vec<String>,
    pub number: bool,
    pub protect: bool,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Command {
    pub action: String,
    pub title: String,
    pub result: String,
    pub row: bool,
    pub right_click: bool,
    pub when: Option<Filter>,
    pub bind: BTreeMap<String, String>,
    pub fields: Vec<Field>,
    pub confirm: String,
    pub preview: String,
}

fn property(key: &str) -> bool {
    (1..=32).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// A read-only result column may display an item's id. Only the host
// can assign the session id or other routing fields in outbound requests.
fn argument(key: &str) -> bool {
    property(key)
        && !matches!(
            key,
            "op" | "tool" | "action" | "id" | "token" | "remoteSource" | "sshPort"
        )
}

fn validate_view(view: &View, meta: &Manifest) -> Result<()> {
    let allowed = |action: &str| meta.actions.iter().any(|s| s == action);
    ensure!(
        allowed("list")
            && view.commands.len() <= 32
            && view.filters.len() <= 20
            && view.summary.len() <= 8
            && view.columns.len() <= 32
            && (!view.columns.is_empty() || !view.reader.is_empty())
            && view.columns.iter().all(|c| (36..=650).contains(&c.width))
            && view
                .columns
                .iter()
                .chain(&view.summary)
                .all(|c| property(&c.key) && !c.title.is_empty())
            && (view.selector.is_empty() || (argument(&view.selector) && !view.choices.is_empty())),
        "插件视图格式无效"
    );
    for action in &view.commands {
        let mut keys = HashSet::new();
        ensure!(
            allowed(&action.action)
                && !action.title.is_empty()
                && action.action != "list"
                && (action.preview.is_empty()
                    || (allowed(&action.preview)
                        && action.preview != action.action
                        && !action.confirm.is_empty()))
                && matches!(
                    action.result.as_str(),
                    "table" | "sample" | "text" | "notice" | "refresh"
                )
                && (!matches!(action.result.as_str(), "table" | "refresh")
                    || !action.confirm.is_empty())
                && (!action.right_click || (action.row && action.result == "text"))
                && (action.result != "sample"
                    || (action.fields.is_empty()
                        && !action.row
                        && !view.rows.is_empty()
                        && !view.sample_key.is_empty()))
                && action.fields.len() <= 12
                && action
                    .fields
                    .iter()
                    .all(|f| !f.title.is_empty() && f.choices.len() <= 50)
                && action
                    .fields
                    .iter()
                    .map(|f| &f.key)
                    .chain(action.bind.keys())
                    .all(|key| argument(key) && key != &view.selector && keys.insert(key)),
            "插件操作定义无效或未授权"
        );
    }
    Ok(())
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
            meta.api == 2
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
        let definition = read(&dir, "view.json", &mut hash)?;
        let view: View = serde_json::from_str(&definition).context("无法读取原生插件 view.json")?;
        validate_view(&view, &meta).with_context(|| format!("插件 {} 视图无效", meta.name))?;
        let remote = read(&dir, "remote.py", &mut hash)?;
        bytes += definition.len() + remote.len();
        ensure!(bytes <= 8 * 1024 * 1024, "插件目录超过 8 MiB");
        ensure!(
            plugins
                .insert(meta.id.clone(), Plugin { meta, view, remote })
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
        // Pending requests must never run against a replacement snapshot.
        let changed = current.source.is_some() || current.restart_required;
        *current = catalog;
        if changed {
            current.restart_required = true;
            current.plugins.clear();
        }
        for plugin in current.plugins.values() {
            emit(json!({"type":"localPlugin","meta":plugin.meta,"view":plugin.view}));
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
                "目录：{}\n插件：{}\nSHA-256：{}\n\n打开插件会以当前 SSH 账号在服务器上执行目录中的 Python 脚本。请先核对来源，内容改变后需要重新确认。",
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
        fs::write(plugin.join("plugin.json"),br#"{"api":2,"id":"unit","tab":"unit","name":"Unit","icon":"Box","title":"Unit","description":"Local","actions":["list"]}"#)?;
        fs::write(plugin.join("view.json"), r#"{"reader":"content"}"#)?;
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
        fs::write(plugin.join("view.json"), r#"{"reader":"name"}"#)?;
        assert!(Registry::default().restore(&db, &emit).is_err());
        fs::write(plugin.join("view.json"), r#"{"reader":"content"}"#)?;
        fs::write(plugin.join("remote.py"), "changed")?;
        assert!(Registry::default().restore(&db, &emit).is_err());
        loader.activate(Catalog::default(), &emit, true);
        request["action"] = json!("list");
        assert!(loader.authorize(&mut request).is_err());
        drop(db);
        fs::remove_dir_all(dir)?;
        // Optional integration run against a user-supplied checkout. Reading
        // the manifests and serializing the view never starts a remote script.
        if let Some(root) = std::env::var_os("REEFSSH_TEST_PLUGIN_DIRECTORY") {
            let catalog = scan(Path::new(&root))?;
            assert!(!catalog.plugins.is_empty());
            for item in catalog.plugins.values() {
                let view = serde_json::from_value(serde_json::to_value(&item.view)?)?;
                validate_view(&view, &item.meta)?;
            }
        }
        Ok(())
    }
    #[test]
    fn views_cannot_invoke_host_commands_or_override_identity() {
        let meta: Manifest = serde_json::from_value(json!({
            "api":2,"id":"unit","tab":"unit","name":"Unit","icon":"Box",
            "title":"Unit","description":"Local","actions":["list","modify"]
        }))
        .unwrap();
        let table: View = serde_json::from_value(json!({
            "columns":[{"title":"ID","key":"id","width":100}],
            "commands":[{"action":"modify","title":"Edit","result":"table","row":true,
                         "confirm":"Proceed?","bind":{"target":"id"}}]
        }))
        .unwrap();
        assert!(validate_view(&table, &meta).is_ok());
        for command in [
            json!({"action":"modify","result":"text","bind":{"id":"target"}}),
            json!({"action":"modify","result":"text","fields":[{"key":"id","title":"ID"}]}),
            json!({"action":"copy","result":"text"}),
            json!({"action":"modify","result":"table"}),
            json!({"action":"modify","result":"text","bind":{"tool":"name"}}),
            json!({"action":"modify","result":"text","bind":{"op":"name"}}),
        ] {
            let mut view: View =
                serde_json::from_value(json!({"reader":"content","commands":[command]})).unwrap();
            view.commands[0].title = "test".into();
            assert!(validate_view(&view, &meta).is_err());
        }
        assert!(serde_json::from_value::<View>(json!({"reader":"x","script":"bad"})).is_err());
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

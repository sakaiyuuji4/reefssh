//! Explicitly trusted native plugins. Only validated declarative views reach
//! the UI. Remote code is retained in the registry and sent only over SSH.
use crate::connection::{Emit, Storage};
use crate::i18n::tr;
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
    pub live_logs: Vec<Column>,
    pub columns: Vec<Column>,
    pub filters: Vec<Filter>,
    pub reader: String,
    pub block_icons: BTreeMap<String, String>,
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
            && view.live_logs.len() <= 2
            && view.columns.len() <= 32
            && (!view.columns.is_empty() || !view.reader.is_empty())
            && (view.block_icons.is_empty()
                || (property(&view.reader)
                    && view.block_icons.len() <= 64
                    && view
                        .block_icons
                        .iter()
                        .all(|(name, icon)| property(name) && property(icon))))
            && view.columns.iter().all(|c| (36..=650).contains(&c.width))
            && view
                .columns
                .iter()
                .chain(&view.summary)
                .chain(&view.live_logs)
                .all(|c| property(&c.key) && !c.title.is_empty())
            && (view.selector.is_empty() || (argument(&view.selector) && !view.choices.is_empty())),
        tr("插件视图格式无效", "Invalid plugin view format")
    );
    for action in &view.commands {
        // Card offsets refer to an immutable file snapshot. A sampling action
        // could reorder its rows while a user is reading or copying a block.
        ensure!(
            action.result != "sample" || view.block_icons.is_empty(),
            tr(
                "配置卡片不支持定时采样",
                "Configuration cards cannot use periodic sampling."
            )
        );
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
            tr(
                "插件操作定义无效或未授权",
                "Invalid or unauthorized plugin action"
            )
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

// Digest of the external API 2 collection at 0c462e0. No plugin code is
// embedded. Unknown or edited collections still need explicit approval.
const COMPANION_SHA256: &str = "f537942d36dea0be76f517b80e6ff4bdc3693e58f145fe35993f66e9c0a33261";

fn companion_directory(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if dir.ends_with("Contents/MacOS")
        && let Some(bundle) = dir.parent().and_then(Path::parent)
        && bundle.extension().is_some_and(|ext| ext == "app")
    {
        return Some(bundle.parent()?.join("plugins"));
    }
    Some(dir.join("plugins"))
}

fn companion_source(path: PathBuf) -> Result<Option<Source>> {
    let attr = match path.symlink_metadata() {
        Ok(attr) => attr,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        attr.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let linked = attr.is_symlink();
    ensure!(
        attr.is_dir() && !linked,
        tr(
            "自动加载需要独立的 plugins 文件夹",
            "Automatic loading requires a regular plugins folder"
        )
    );
    Ok(Some(Source {
        path,
        sha256: COMPANION_SHA256.to_owned(),
    }))
}

fn read(dir: &Path, name: &str, hash: &mut Sha256) -> Result<String> {
    let path = dir.join(name);
    let attr = path
        .symlink_metadata()
        .with_context(|| crate::trf!("插件缺少 {name}", "Plugin is missing {name}"))?;
    ensure!(
        attr.is_file() && attr.len() <= 512 * 1024 && path.canonicalize()?.parent() == Some(dir),
        tr(
            "插件文件无效或超过 512 KiB",
            "Invalid plugin file or file larger than 512 KiB"
        )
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
    ensure!(
        path.is_absolute() && path.is_dir(),
        tr("请选择本地插件目录", "Select a local plugin folder")
    );
    let root = path.canonicalize()?;
    let mut dirs = vec![];
    if root.join("plugin.json").is_file() {
        dirs.push(root.clone())
    } else {
        for (i, entry) in fs::read_dir(&root)?.enumerate() {
            ensure!(
                i < 1024,
                tr(
                    "目录条目过多，请选择专用插件目录",
                    "Too many entries. Select a folder containing only plugins."
                )
            );
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("plugin.json").is_file() {
                let dir = entry.path().canonicalize()?;
                ensure!(
                    dir.parent() == Some(&root),
                    tr(
                        "插件目录不能指向外部路径",
                        "Plugin folders must stay inside the selected directory"
                    )
                );
                dirs.push(dir);
            }
        }
    }
    dirs.sort();
    ensure!(
        (1..=32).contains(&dirs.len()),
        tr(
            "请选含有 plugin.json 的插件文件夹或它们的上级目录（最多 32 个插件）",
            "Select a folder containing plugin.json or a parent folder with up to 32 plugins"
        )
    );
    let mut plugins = BTreeMap::new();
    let mut tabs = HashSet::new();
    let mut hash = Sha256::new();
    let mut bytes = 0;
    for dir in dirs {
        let meta: Manifest = serde_json::from_str(&read(&dir, "plugin.json", &mut hash)?)
            .context(tr("无法读取 plugin.json", "Could not read plugin.json"))?;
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
            tr(
                "插件清单不规范、版本不支持或标签重复",
                "Invalid manifest, unsupported plugin version or duplicate tab"
            )
        );
        let definition = read(&dir, "view.json", &mut hash)?;
        let view: View = serde_json::from_str(&definition).context(tr(
            "无法读取原生插件 view.json",
            "Could not read the native plugin view.json file",
        ))?;
        validate_view(&view, &meta).with_context(|| {
            crate::trf!("插件 {} 视图无效", "Invalid view for plugin {}", meta.name)
        })?;
        let remote = read(&dir, "remote.py", &mut hash)?;
        bytes += definition.len() + remote.len();
        ensure!(
            bytes <= 8 * 1024 * 1024,
            tr("插件目录超过 8 MiB", "Plugin folder exceeds 8 MiB")
        );
        ensure!(
            plugins
                .insert(meta.id.clone(), Plugin { meta, view, remote })
                .is_none(),
            tr("插件 ID 重复", "Duplicate plugin ID")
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
        self.restore_from(storage, emit, &std::env::current_exe()?)
    }
    pub(crate) fn restore_from(&self, storage: &Storage, emit: &Emit, exe: &Path) -> Result<()> {
        let (manual, disabled) = {
            let db = storage.lock().unwrap();
            (
                db.data.plugin_source.clone(),
                db.data.plugin_autoload_disabled,
            )
        };
        let source = match manual {
            Some(source) => source,
            None if disabled => return Ok(()),
            None => {
                let Some(path) = companion_directory(exe) else {
                    return Ok(());
                };
                let Some(source) = companion_source(path)? else {
                    return Ok(());
                };
                source
            }
        };
        let load = || -> Result<Catalog> {
            let catalog = scan(&source.path)?;
            ensure!(
                catalog.source.as_ref().unwrap().sha256 == source.sha256,
                tr(
                    "插件内容已改变，已停用。请重新选择目录并核对来源",
                    "Plugins disabled because the files changed. Select the folder again and verify the source."
                )
            );
            Ok(catalog)
        };
        let catalog = load().inspect_err(|_| {
            // Leave Disconnect available even when a configured path is missing.
            emit(json!({"type":"pluginDirectory","path":source.path,"interactive":false,"changed":false}));
        })?;
        self.activate(catalog, emit, false);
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
            tr(
                "插件目录已更改，请重启 ReefSSH",
                "Plugin folder changed. Restart ReefSSH."
            )
        );
        let catalog = if remove {
            Catalog::default()
        } else {
            let Some(path) = rfd::FileDialog::new()
                .set_title(tr("选择插件目录", "Select plugin folder"))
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
                .join(tr("、", ", "));
            let message = crate::trf!(
                "目录：{}\n插件：{}\nSHA-256：{}\n\n打开插件会以当前 SSH 账号在服务器上执行目录中的 Python 脚本。请先核对来源，内容改变后需要重新确认。",
                "Folder: {}\nPlugins: {}\nSHA-256: {}\n\nOpening a plugin runs its Python script on the server using your SSH account. Verify the source before continuing. Changes require approval again.",
                path.display(),
                names,
                catalog.source.as_ref().unwrap().sha256
            );
            let answer = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(tr("信任并加载这些插件？", "Trust and load these plugins?"))
                .set_description(message)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            if answer != rfd::MessageDialogResult::Yes {
                return Ok(());
            }
            catalog
        };
        storage.lock().unwrap().change(|db| {
            db.plugin_source = catalog.source.clone();
            db.plugin_autoload_disabled = remove;
        })?;
        self.activate(catalog, emit, true);
        Ok(())
    }
    pub fn authorize(&self, cmd: &mut Value) -> Result<()> {
        let set = self.0.lock().unwrap();
        let plugin = set
            .plugins
            .get(cmd["tool"].as_str().unwrap_or_default())
            .context(tr(
                "插件未加载，请选择已信任的目录",
                "Plugin not loaded. Select a trusted folder.",
            ))?;
        ensure!(
            plugin
                .meta
                .actions
                .iter()
                .any(|a| cmd["action"] == a.as_str()),
            tr(
                "插件未声明此操作",
                "This plugin does not declare the requested action"
            )
        );
        cmd["remoteSource"] = json!(plugin.remote);
        Ok(())
    }
}

pub fn command(cmd: &Value) -> Result<(String, &str)> {
    let tool = cmd["tool"]
        .as_str()
        .context(tr("缺少插件 ID", "Missing plugin ID"))?;
    let action = cmd["action"]
        .as_str()
        .context(tr("缺少插件操作", "Missing plugin action"))?;
    ensure!(
        identifier(tool) && identifier(action),
        tr("无效的插件操作", "Invalid plugin action")
    );
    let code = cmd["remoteSource"]
        .as_str()
        .context(tr("插件未授权", "Plugin not authorized"))?;
    let mut request = cmd.clone();
    for key in ["id", "op", "remoteSource"] {
        request.as_object_mut().unwrap().remove(key);
    }
    let encoded = STANDARD.encode(serde_json::to_vec(&request)?);
    ensure!(
        encoded.len() <= 16384,
        tr("插件参数过长", "Plugin arguments too long")
    );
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
    let mut response: Value = serde_json::from_slice(line)
        .context(tr("插件未返回有效数据", "The plugin returned invalid data"))?;
    if response["ok"] != true {
        bail!(
            "{}",
            response["text"]
                .as_str()
                .unwrap_or(tr("插件执行失败", "Plugin failed"))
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
        tr("插件返回格式错误", "Invalid plugin response format")
    );
    Ok(serde_json::from_value(items)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_cards_cannot_change_their_source_during_sampling() {
        let meta = serde_json::from_value(json!({
            "api":2,"id":"unit","tab":"unit","name":"Unit","icon":"Box",
            "title":"Unit","description":"Local","actions":["list","monitor"]
        }))
        .unwrap();
        let mut view: View = serde_json::from_value(json!({
            "reader":"content","rows":"files","sampleKey":"path",
            "blockIcons":{"server":"Box"},
            "commands":[{"title":"Monitor","action":"monitor","result":"sample"}]
        }))
        .unwrap();
        assert!(validate_view(&view, &meta).is_err());
        view.block_icons.clear();
        assert!(validate_view(&view, &meta).is_ok());
        view.block_icons.insert("server".into(), "Box".into());
        view.commands.clear();
        assert!(validate_view(&view, &meta).is_ok());
    }
    #[test]
    fn portable_search_respects_manual_trust_and_disconnect() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("reef-portable-{}", getrandom::u64().unwrap()));
        let plugins = dir.join("plugins");
        let exe = dir.join("ReefSSH.exe");
        assert_eq!(companion_directory(&exe).as_ref(), Some(&plugins));
        assert_eq!(
            companion_directory(&dir.join("ReefSSH.app/Contents/MacOS/ReefSSH")).as_ref(),
            Some(&plugins)
        );
        fs::create_dir(&dir)?;
        let config = dir.join("connections.json");
        let db = Arc::new(Mutex::new(crate::store::Store::load(config.clone())?));
        let loader = Registry::default();
        let emit: Emit = Arc::new(|_| {});
        loader.restore_from(&db, &emit, &exe)?;
        let plugin = plugins.join("unit");
        fs::create_dir_all(&plugin)?;
        fs::write(plugin.join("plugin.json"),br#"{"api":2,"id":"unit","tab":"unit","name":"Unit","icon":"Box","title":"Unit","description":"Local","actions":["list"]}"#)?;
        fs::write(plugin.join("view.json"), r#"{"reader":"content"}"#)?;
        fs::write(plugin.join("remote.py"), "print('unknown')")?;
        let mut request = json!({"tool":"unit","action":"list"});
        assert!(loader.restore_from(&db, &emit, &exe).is_err());
        assert!(loader.authorize(&mut request).is_err());
        db.lock().unwrap().data.plugin_source = scan(&plugin)?.source;
        loader.restore_from(&db, &emit, &exe)?;
        loader.authorize(&mut request)?;
        loader.choose(&db, &emit, true)?;
        assert!(loader.authorize(&mut request).is_err());
        drop(db);
        let db = Arc::new(Mutex::new(crate::store::Store::load(config)?));
        assert!(db.lock().unwrap().data.plugin_autoload_disabled);
        let reopened = Registry::default();
        reopened.restore_from(&db, &emit, &exe)?;
        assert!(reopened.authorize(&mut request).is_err());
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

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
    fn language_changes_local_diagnostics_only() {
        use crate::i18n::Language;
        let request = json!({"tool":"unit","action":"list","remoteSource":"pass","path":"目录"});
        let remote = json!({"ok":false,"text":"读取失败"}).to_string();
        Language::Chinese.activate();
        let zh = command(&request).unwrap();
        assert_eq!(response(b"{}").unwrap_err().to_string(), "插件执行失败");
        Language::English.activate();
        assert_eq!(response(b"{}").unwrap_err().to_string(), "Plugin failed");
        assert_eq!(
            response(remote.as_bytes()).unwrap_err().to_string(),
            "读取失败"
        );
        assert_eq!(command(&request).unwrap(), zh);
        Language::Chinese.activate();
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

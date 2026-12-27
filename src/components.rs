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
    #[serde(default)]
    runtime: Runtime,
    id: String,
    tab: String,
    name: String,
    icon: String,
    title: String,
    description: String,
    actions: Vec<String>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Runtime {
    #[default]
    Python3,
    Node,
    Sh,
}

impl Runtime {
    fn entry(self) -> &'static str {
        match self {
            Self::Python3 => "remote.py",
            Self::Node => "remote.js",
            Self::Sh => "remote.sh",
        }
    }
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
            "op" | "tool"
                | "action"
                | "id"
                | "token"
                | "remoteSource"
                | "remoteRuntime"
                | "streamId"
                | "terminalId"
                | "sshPort"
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
                && action.preview != "terminal"
                && (action.preview.is_empty()
                    || (allowed(&action.preview)
                        && action.preview != action.action
                        && !action.confirm.is_empty()))
                && matches!(
                    action.result.as_str(),
                    "table" | "sample" | "text" | "notice" | "refresh" | "stream" | "terminal"
                )
                && (action.action == "terminal") == (action.result == "terminal")
                && (action.result != "terminal"
                    || (matches!(meta.runtime, Runtime::Sh)
                        && action.row
                        && action.fields.is_empty()
                        && action.confirm.is_empty()
                        && action.preview.is_empty()
                        && view.selector.is_empty()
                        && action.bind.len() == 2
                        && action.bind.get("target").is_some_and(|s| s == "id")
                        && action.bind.get("name").is_some_and(|s| s == "name")
                        && action.when.as_ref().is_some_and(|f| {
                            f.key == "state"
                                && f.values == ["running"]
                                && !f.inverse
                                && f.positive.is_empty()
                        })))
                && (!matches!(action.result.as_str(), "table" | "refresh")
                    || !action.confirm.is_empty())
                && (!action.right_click
                    || (action.row && matches!(action.result.as_str(), "text" | "stream")))
                && (action.result != "stream"
                    || (matches!(meta.runtime, Runtime::Sh)
                        && action.action == "logs"
                        && action.row
                        && action.confirm.is_empty()
                        && action.preview.is_empty()))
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

// Portable bundles at 673156a (terminal) and 0e196b8 (logs only).
// Manually selected folders always require the exact digest the user approved.
const COMPANION_SHA256: &str = "325512e69948527d499699492ddd71827a26dbeeda1c464601b1406d33ede779";
const PREVIOUS_COMPANION: &str = "46a72660f6e4933c56498567d6b2fb3812de79526621b2ada9454eb9c8c8067d";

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
        let remote = read(&dir, meta.runtime.entry(), &mut hash)?;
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
        let automatic = manual.is_none();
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
            let digest = &catalog.source.as_ref().unwrap().sha256;
            ensure!(
                *digest == source.sha256 || (automatic && digest == PREVIOUS_COMPANION),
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
                "目录：{}\n插件：{}\nSHA-256：{}\n\n插件将以当前 SSH 账号在服务器上执行命令。请核对来源。",
                "Folder: {}\nPlugins: {}\nSHA-256: {}\n\nPlugins run commands on the server as your SSH user. Verify the source.",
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
        if cmd["op"] == "componentTerminal" || cmd["action"] == "terminal" {
            ensure!(
                cmd["op"] == "componentTerminal"
                    && cmd["action"] == "terminal"
                    && cmd["terminalId"].is_u64()
                    && matches!(plugin.meta.runtime, Runtime::Sh)
                    && plugin
                        .view
                        .commands
                        .iter()
                        .any(|c| c.result == "terminal" && c.action == "terminal"),
                tr(
                    "插件不支持交互终端",
                    "The plugin does not support an interactive terminal."
                )
            );
        } else if cmd["op"] == "componentStream" {
            ensure!(
                cmd["streamId"].is_u64()
                    && plugin
                        .view
                        .commands
                        .iter()
                        .any(|c| c.result == "stream" && cmd["action"] == c.action.as_str()),
                tr(
                    "插件不支持实时日志",
                    "The plugin does not support live logs."
                )
            );
            cmd["follow"] = json!(1);
        }
        cmd["remoteSource"] = json!(plugin.remote);
        cmd["remoteRuntime"] = json!(plugin.meta.runtime);
        Ok(())
    }
}

pub(crate) fn terminal_identity(target: &str, name: &str) -> bool {
    target.len() == 64
        && target
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        && name.len() <= 1024
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

// Registry::authorize replaces the script with the trusted snapshot. Keep the
// PTY's stdin available for keystrokes and pass only validated positional data.
pub(crate) fn terminal_command(cmd: &Value) -> Result<String> {
    ensure!(
        cmd["op"] == "componentTerminal"
            && cmd["action"] == "terminal"
            && cmd["terminalId"].is_u64()
            && cmd["remoteRuntime"] == "sh"
            && cmd["tool"].as_str().is_some_and(identifier),
        tr("插件终端未授权", "Plugin terminal not authorized.")
    );
    let code = cmd["remoteSource"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .context(tr("插件未授权", "Plugin not authorized"))?;
    let invalid = tr(
        "无效的容器终端参数",
        "Invalid container terminal parameters.",
    );
    let target = cmd["target"].as_str().context(invalid)?;
    let name = cmd["name"].as_str().context(invalid)?;
    let shell = cmd["shell"].as_str().context(invalid)?;
    let root = cmd["root"].as_u64().context(invalid)?;
    ensure!(
        terminal_identity(target, name) && matches!(shell, "bash" | "sh") && root <= 1,
        invalid
    );
    let quoted = code.replace('\'', "'\\''");
    Ok(format!(
        "sh -c '{quoted}' -- terminal target={target} name={name} shell={shell} root={root}"
    ))
}

pub fn command(cmd: &Value) -> Result<(String, &str)> {
    let tool = cmd["tool"]
        .as_str()
        .context(tr("缺少插件 ID", "Missing plugin ID"))?;
    let action = cmd["action"]
        .as_str()
        .context(tr("缺少插件操作", "Missing plugin action"))?;
    ensure!(
        identifier(tool)
            && identifier(action)
            && action != "terminal"
            && cmd["op"] != "componentTerminal",
        tr("无效的插件操作", "Invalid plugin action")
    );
    let code = cmd["remoteSource"]
        .as_str()
        .context(tr("插件未授权", "Plugin not authorized"))?;
    let mut prefix = format!("# REEF_COMPONENT {tool} {action}\n");
    let runtime = cmd["remoteRuntime"].as_str().unwrap_or("python3");
    let fields =
        cmd.as_object().unwrap().iter().filter(|(key, _)| {
            !matches!(key.as_str(), "id" | "op" | "remoteSource" | "remoteRuntime")
        });
    if runtime == "sh" {
        // Short flags and identifiers only. Never substitute arguments in a script.
        prefix.push_str(&format!("sh -s -- {action}"));
        for (key, value) in fields {
            if !argument(key) {
                continue;
            }
            let value = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => bail!(tr("无效的插件参数", "Invalid plugin parameter.")),
            };
            ensure!(
                value.len() <= 1024
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                tr("无效的插件参数", "Invalid plugin parameter.")
            );
            prefix.push_str(&format!(" {key}={value}"));
        }
    } else {
        let interpreter = match runtime {
            "python3" => "python3 -I -B -",
            "node" => "node -",
            _ => bail!(tr("不支持的插件类型", "Unsupported plugin type.")),
        };
        let args: BTreeMap<_, _> = fields.collect();
        let encoded = STANDARD.encode(serde_json::to_vec(&args)?);
        prefix.push_str(&format!("{interpreter} '{encoded}'"));
    }
    ensure!(
        prefix.len() <= 16 * 1024,
        tr("插件参数过长", "Plugin arguments too long")
    );
    Ok((prefix, code))
}

const LOG_LIMIT: usize = 256 * 1024;
pub(crate) const TEXT_HEADER: &[u8] = b"REEF_TEXT\n";
const ROWS_HEADER: &[u8] = b"REEF_ROWS\n";

// Skip login banners, stopping at the first header so log text stays opaque.
pub(crate) fn shell_payload(mut buf: &[u8]) -> &[u8] {
    let banner = &buf[..buf.len().min(8192)];
    for line in banner.split_inclusive(|b| *b == b'\n') {
        if line == TEXT_HEADER || line == ROWS_HEADER {
            break;
        }
        if !line.ends_with(b"\n") {
            break;
        }
        buf = &buf[line.len()..];
    }
    buf
}

pub fn log_overflow(buf: &[u8]) -> bool {
    buf.len() > LOG_LIMIT
        && shell_payload(buf)
            .strip_prefix(TEXT_HEADER)
            .is_some_and(|log| log.len() > LOG_LIMIT)
}

pub(crate) fn unsafe_char(c: char) -> bool {
    (c.is_control() && !matches!(c, '\t' | '\n'))
        || matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

pub fn shell_response(buf: &[u8]) -> Result<Vec<Value>> {
    let payload = shell_payload(buf);
    if let Some(log) = payload.strip_prefix(TEXT_HEADER) {
        let mut message = String::from_utf8_lossy(&log[..log.len().min(LOG_LIMIT)])
            .replace("\r\n", "\n")
            .replace(unsafe_char, " ");
        if log.len() > LOG_LIMIT || message.len() > LOG_LIMIT {
            message.truncate(message.floor_char_boundary(LOG_LIMIT - 64));
            message.push_str(tr(
                "\n… 日志已截断（256 KiB）",
                "\n… Log truncated (256 KiB)",
            ));
        }
        return Ok(vec![json!({"message":message})]);
    }
    let Some(data) = payload.strip_prefix(ROWS_HEADER) else {
        return response(buf);
    };
    let invalid = tr(
        "插件列表过大或格式异常",
        "Invalid or oversized plugin list.",
    );
    let mut rows = Vec::new();
    let mut ids = HashSet::new();
    for line in data.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        ensure!(rows.len() < 16384, invalid);
        let mut row: Value = serde_json::from_slice(line).context(invalid)?;
        if let Some(id) = row["id"].as_str() {
            ensure!(!id.is_empty() && ids.insert(id.to_owned()), invalid);
        }
        for value in row.as_object_mut().context(invalid)?.values_mut() {
            if let Value::String(s) = value
                && s.contains(unsafe_char)
            {
                *s = s.replace(unsafe_char, "?");
            }
        }
        rows.push(row);
    }
    Ok(rows)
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
    // Move the parsed rows out without deserializing the entire payload again.
    match response["items"].take() {
        Value::Array(items) if items.iter().all(Value::is_object) => Ok(items),
        _ => bail!(tr("插件返回格式错误", "Invalid plugin response format")),
    }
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
        let mut request = json!({"tool":"unit","action":"list","remoteSource":"override","remoteRuntime":"sh","zone":"x'\n"});
        loader.authorize(&mut request)?;
        let (shell, body) = command(&request)?;
        assert!(shell.contains("\npython3 -I -B - "));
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
    fn runtimes_pass_only_data_as_arguments() -> Result<()> {
        let mut request = json!({"remoteRuntime":"sh","remoteSource":"script","tool":"engine","action":"logs","target":"abc","name":"api-1.test","lines":200,"id":"private","op":"component"});
        let (script, source) = command(&request)?;
        assert_eq!(source, "script");
        assert_eq!(
            script,
            "# REEF_COMPONENT engine logs\nsh -s -- logs lines=200 name=api-1.test target=abc"
        );
        for value in ["a b", "a;true", "x\n", "$(true)", "'"] {
            request["name"] = json!(value);
            assert!(command(&request).is_err());
        }
        request["remoteRuntime"] = json!("node");
        let (script, _) = command(&request)?;
        let encoded = script
            .split_once("\nnode - '")
            .unwrap()
            .1
            .strip_suffix('\'')
            .unwrap();
        let args: Value = serde_json::from_slice(&STANDARD.decode(encoded)?)?;
        assert_eq!(
            args,
            json!({"tool":"engine","action":"logs","target":"abc","name":"'","lines":200})
        );
        request["remoteRuntime"] = json!("unknown");
        assert!(command(&request).is_err());
        Ok(())
    }

    #[test]
    fn terminal_requires_declared_row_action_and_uses_the_trusted_script() -> Result<()> {
        let mut meta: Manifest = serde_json::from_value(json!({
            "api":2,"runtime":"sh","id":"engine","tab":"unit","name":"Engine",
            "icon":"Box","title":"Engine","description":"Local","actions":["list","terminal"]
        }))?;
        let mut view: View = serde_json::from_value(json!({
            "columns":[{"key":"name","width":120,"title":"Name"}],
            "commands":[{"action":"terminal","result":"terminal","title":"Terminal","row":true,
                "when":{"key":"state","values":["running"]},"bind":{"target":"id","name":"name"}}]
        }))?;
        validate_view(&view, &meta)?;
        meta.runtime = Runtime::Node;
        assert!(validate_view(&view, &meta).is_err());
        meta.runtime = Runtime::Sh;
        view.commands[0].bind.insert("target".into(), "name".into());
        assert!(validate_view(&view, &meta).is_err());
        view.commands[0].bind.insert("target".into(), "id".into());
        let mut plugin = Plugin {
            meta,
            view,
            remote: "echo 'hello'".into(),
        };
        let when = plugin.view.commands[0].when.take();
        assert!(validate_view(&plugin.view, &plugin.meta).is_err());
        plugin.view.commands[0].when = when;
        let registry = Registry::default();
        registry
            .0
            .lock()
            .unwrap()
            .plugins
            .insert("engine".into(), plugin);
        let id = "ab".repeat(32);
        let mut request = json!({
            "op":"componentTerminal","terminalId":7,"tool":"engine","action":"terminal",
            "target":id,"name":"web-1","shell":"bash","root":0,"remoteSource":"override"
        });
        registry.authorize(&mut request)?;
        assert!(command(&request).is_err());
        assert_eq!(
            terminal_command(&request)?,
            format!(
                r#"sh -c 'echo '\''hello'\''' -- terminal target={id} name=web-1 shell=bash root=0"#
            )
        );
        request["shell"] = json!("sh");
        request["root"] = json!(1);
        assert!(terminal_command(&request)?.ends_with(" shell=sh root=1"));
        for (field, value) in [
            ("op", json!("component")),
            ("op", json!("componentStream")),
            ("action", json!("list")),
            ("terminalId", json!(-1)),
        ] {
            let mut bad = request.clone();
            bad[field] = value;
            assert!(registry.authorize(&mut bad).is_err());
            assert!(terminal_command(&bad).is_err());
        }
        for (field, value) in [
            ("name", json!("app;true")),
            ("target", json!("abc")),
            ("shell", json!("sh -c")),
            ("root", json!(2)),
            ("root", json!("1")),
        ] {
            let mut bad = request.clone();
            bad[field] = value;
            assert!(terminal_command(&bad).is_err());
        }
        registry
            .0
            .lock()
            .unwrap()
            .plugins
            .get_mut("engine")
            .unwrap()
            .view
            .commands
            .clear();
        assert!(registry.authorize(&mut request).is_err());
        Ok(())
    }

    #[test]
    fn command_output_is_bounded_and_sanitized() -> Result<()> {
        let rows =
            shell_response(b"Welcome!\r\nREEF_ROWS\n{\"id\":\"abc\",\"name\":\"app\\u001b\"}\n")?;
        assert_eq!(rows, [json!({"id":"abc","name":"app?"})]);
        assert!(shell_response(b"REEF_ROWS\n{\"id\":\"1\"}\n{\"id\":\"1\"}").is_err());
        assert!(shell_response(b"{\"ok\":false,\"text\":\"failed\"}").is_err());
        let mut log = b"Welcome!\nREEF_TEXT\none\r\ntwo\x1b\xff\nREEF_ROWS\n".to_vec();
        assert!(!log_overflow(&log));
        log.extend("日志".repeat(LOG_LIMIT / 3).as_bytes());
        assert!(log_overflow(&log));
        let data = shell_response(&log)?;
        let text = data[0]["message"].as_str().unwrap();
        assert!(text.starts_with("one\ntwo \u{fffd}\nREEF_ROWS\n"));
        assert!(text.len() <= LOG_LIMIT && text.contains("256 KiB"));
        Ok(())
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
        assert!(response(br#"{"ok":true,"items":[{},null]}"#).is_err());
        assert!(response(br#"{"ok":true,"items":{}}"#).is_err());
        assert!(response(b"{\"ok\":false,\"text\":\"no\"}").is_err());
    }
}

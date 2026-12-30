use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthMethod {
    #[default]
    Password,
    PrivateKey,
    Agent,
    Interactive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerMarker {
    Red,
    Amber,
    Green,
    Cyan,
    Violet,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "StoredProfile")]
pub struct Profile {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<ServerMarker>,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth_method: AuthMethod,
    pub key_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProfile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    group: String,
    #[serde(default)]
    marker: Option<ServerMarker>,
    host: String,
    port: u16,
    user: String,
    #[serde(default)]
    key_path: String,
    #[serde(default, deserialize_with = "explicit_auth_method")]
    auth_method: Option<AuthMethod>,
}

// Only a missing field identifies a legacy profile. Reject null and unknown methods.
fn explicit_auth_method<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AuthMethod>, D::Error> {
    AuthMethod::deserialize(deserializer).map(Some)
}

impl From<StoredProfile> for Profile {
    fn from(p: StoredProfile) -> Self {
        let auth_method = p.auth_method.unwrap_or(if p.key_path.is_empty() {
            AuthMethod::Password
        } else {
            AuthMethod::PrivateKey
        });
        Self {
            name: p.name,
            group: p.group.trim().to_owned(),
            marker: p.marker,
            host: p.host,
            port: p.port,
            user: p.user,
            auth_method,
            key_path: p.key_path,
        }
    }
}

impl Profile {
    pub fn endpoint(&self) -> String {
        format!("[{}]:{}", self.host.to_ascii_lowercase(), self.port)
    }
    pub fn id(&self) -> String {
        format!("{}@{}", self.user, self.endpoint())
    }
    pub fn uses_password(&self) -> bool {
        self.auth_method == AuthMethod::Password && self.key_path.is_empty()
    }
    pub fn validate(&self) -> Result<()> {
        Self::validate_account(&self.user, &self.host, self.port)?;
        ensure!(
            self.group.chars().count() <= 32
                && !self
                    .group
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
            tr(
                "分组名限 32 个字符，不可换行",
                "Use a single line of up to 32 characters for the group."
            )
        );
        ensure!(
            self.name.len() <= 256 && self.key_path.len() <= 4096,
            tr("名称或路径过长", "Name or path too long")
        );
        if self.auth_method == AuthMethod::PrivateKey {
            ensure!(
                !self.key_path.trim().is_empty() && !self.key_path.contains('\0'),
                tr("请选择 SSH 私钥文件", "Select an SSH private key file")
            );
        } else {
            ensure!(
                self.key_path.is_empty(),
                tr(
                    "当前认证方式不使用私钥文件",
                    "This method does not use a private key file"
                )
            );
        }
        Ok(())
    }
    fn validate_account(user: &str, host: &str, port: u16) -> Result<()> {
        ensure!(
            port > 0,
            tr(
                "端口应在 1 到 65535 之间",
                "Enter a port between 1 and 65535"
            )
        );
        ensure!(
            !host.is_empty()
                && host.len() <= 255
                && !host.contains(['/', '\\', '@', '[', ']'])
                && !host.chars().any(|c| c.is_whitespace() || c.is_control()),
            tr(
                "请输入主机名或 IP 地址，无需协议前缀",
                "Enter a hostname or IP address without a protocol prefix"
            )
        );
        ensure!(
            !user.is_empty() && user.len() <= 256 && !user.chars().any(char::is_control),
            tr("请填写用户名", "Enter a username")
        );
        Ok(())
    }
}

// Only the connection ID, boot time, PID and start ticks may enter a note key.
// Keep the same compact representation as JSON.stringify in the client.
fn validate_note_key(key: &str) -> Result<()> {
    ensure!(
        key.len() <= 2048,
        tr("进程标识过长", "Process identifier too long")
    );
    let parts: (String, u64, u32, u64) = serde_json::from_str(key)
        .context(tr("进程标识格式错误", "Invalid process identifier format"))?;
    ensure!(
        parts.2 > 0 && serde_json::to_string(&parts)? == key,
        tr("进程标识无效", "Invalid process identifier")
    );
    validate_connection_key(&parts.0)
}

fn validate_connection_key(key: &str) -> Result<()> {
    let (user, address) = key
        .rsplit_once("@[")
        .context(tr("缺少连接标识", "Missing connection identifier"))?;
    let (host, port) = address.rsplit_once("]:").context(tr(
        "连接标识格式错误",
        "Invalid connection identifier format",
    ))?;
    let number: u16 = port.parse().context(tr("端口无效", "Invalid port"))?;
    ensure!(
        user.trim() == user
            && !user.contains(['\u{2028}', '\u{2029}'])
            && number.to_string() == port,
        tr("连接标识无效", "Invalid connection identifier")
    );
    Profile::validate_account(user, host, number)?;
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandGroup {
    pub name: String,
    #[serde(default)]
    pub dir: String,
    pub commands: String,
}

impl CommandGroup {
    pub(crate) fn normalize(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        let single_line = |c: char| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}');
        ensure!(
            !self.name.is_empty()
                && self.name.chars().count() <= 60
                && self.name.chars().all(single_line),
            tr(
                "名称需为 1 到 60 个字符的单行文本",
                "Enter a single-line name of 1 to 60 characters"
            )
        );
        // Spaces in Linux paths and indentation in scripts are significant.
        ensure!(
            self.dir.is_empty()
                || (self.dir.starts_with('/')
                    && self.dir.chars().count() <= 1024
                    && self.dir.chars().all(single_line)),
            tr(
                "工作目录须留空或填写不超过 1024 个字符的 Linux 绝对路径",
                "Leave the working directory blank or enter an absolute Linux path of up to 1024 characters"
            )
        );
        ensure!(
            !self.commands.trim().is_empty(),
            tr("命令不能为空", "Enter a command")
        );
        ensure!(
            self.commands.len() <= 8192,
            tr(
                "命令的 UTF-8 长度不能超过 8192 字节",
                "Commands cannot exceed 8192 UTF-8 bytes"
            )
        );
        ensure!(
            self.commands
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\n' | '\t')),
            tr(
                "命令中仅允许换行和制表符两种控制字符",
                "Only line breaks and tabs are allowed as control characters in commands"
            )
        );
        Ok(())
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrpPaths {
    pub frpc: String,
    pub frps: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrpPreset {
    pub local: u16,
    pub remote: u16,
    pub to_server: bool,
    pub direct: bool,
}

impl FrpPreset {
    // One click can start the entire list. Match the live session limit.
    pub const LIMIT: usize = 16;
}

impl FrpPaths {
    pub fn get(&self, role: &str) -> Option<&str> {
        let path = match role {
            "frpc" => &self.frpc,
            "frps" => &self.frps,
            _ => return None,
        };
        (!path.is_empty()).then_some(path)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub frp_tools: BTreeMap<String, PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub frp_remote_tools: BTreeMap<String, FrpPaths>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub frp_presets: BTreeMap<String, Vec<FrpPreset>>,
    pub plugin_source: Option<crate::components::Source>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub plugin_autoload_disabled: bool,
    pub download_dir: Option<PathBuf>,
    pub profiles: Vec<Profile>,
    pub hosts: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub encrypted_passwords: BTreeMap<String, String>,
    pub commands: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub directory_bookmarks: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bookmark_names: BTreeMap<String, BTreeMap<String, String>>,
    pub notes: BTreeMap<String, String>,
    pub groups: BTreeMap<String, Vec<CommandGroup>>,
    pub options: serde_json::Value,
}

impl Settings {
    fn clear_bookmark_name(&mut self, key: &str, path: &str) {
        if let Some(names) = self.bookmark_names.get_mut(key) {
            names.remove(path);
            if names.is_empty() {
                self.bookmark_names.remove(key);
            }
        }
    }
}

pub struct Store {
    // A sibling of the atomically replaced JSON. Keep the same inode locked
    // for the entire lifetime of the in-memory host-key and history state.
    _lease: fs::File,
    path: PathBuf,
    pub data: Settings,
    // Cancels pending credential requests when the user forgets or removes a profile.
    pub password_epochs: BTreeMap<String, u64>,
}

pub fn prepare_data_directory(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)?;
    let attrs = fs::symlink_metadata(dir)?;
    ensure!(
        attrs.is_dir(),
        tr(
            "数据目录必须为独立文件夹",
            "The data directory must be a regular folder"
        )
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            attrs.file_attributes() & 0x400 == 0,
            tr(
                "请勿使用重解析点作为数据目录",
                "The data directory cannot be a reparse point"
            )
        );
    }
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

// One policy is used both for newly submitted commands and for old files.
// Keep the command out of history completely: a masked version must never
// be offered for re-execution. A leading space is always an explicit opt-out.
pub fn recordable(command: &str) -> bool {
    if command.is_empty()
        || command.len() > 4096
        || command.starts_with(char::is_whitespace)
        || command
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    let normalized = command.to_ascii_lowercase().replace(['\'', '"', '\\'], "");
    if [
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "authorization",
        "bearer ",
        "private_key",
        "access_key",
        "cookie:",
        "--user",
        "--proxy-user",
        "--oauth",
        "--data-urlencode",
        "--netrc",
        "--pass",
        "--header",
        "--cookie",
        "--proxy-header",
        "--aws-sigv4",
        "--key",
        "--credential",
        "sshpass",
        "mysql_pwd",
        "pgpassword",
        "rediscli_auth",
    ]
    .iter()
    .any(|s| normalized.contains(s))
    {
        return false;
    }
    // Userinfo can appear in a URL nested in an assignment or another flag.
    if normalized.split("://").skip(1).any(|s| {
        s.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    }) {
        return false;
    }
    let mut curl = false;
    let mut database = false;
    for word in normalized.split(|c: char| c.is_whitespace() || "|&;()".contains(c)) {
        let name = word.rsplit('/').next().unwrap_or_default();
        curl |= matches!(name, "curl" | "curl.exe");
        database |= name.starts_with("mysql")
            || name.starts_with("mariadb")
            || matches!(
                name,
                "redis-cli" | "mongo" | "mongosh" | "docker" | "podman"
            );
        if let Some(flags) = word
            .strip_prefix('-')
            .filter(|flags| !flags.starts_with('-'))
        {
            // curl accepts bundled flags and credentials joined to -u.
            if curl && flags.contains(['u', 'b', 'h'])
                || database && (flags.starts_with('p') || flags.starts_with('a'))
            {
                return false;
            }
        }
    }
    true
}

// Used for fresh choices, existing preferences and restored transfer jobs.
// The default location and previously selected folders may not exist yet.
pub(crate) fn check_download_path(path: &Path, data_dir: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        tr("请重新选择下载目录", "Select the download folder again")
    );
    let mut existing = path;
    loop {
        match existing.symlink_metadata() {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                existing = existing.parent().ok_or(e)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let resolved = existing.canonicalize()?;
    let internal = data_dir.canonicalize()?;
    ensure!(
        outside_data_dir(&resolved, &internal),
        tr(
            "请将下载目录设在 ReefSSH 数据目录之外",
            "Choose a download folder outside the ReefSSH data directory."
        )
    );
    Ok(())
}

// Both arguments must be canonical absolute paths.
pub(crate) fn outside_data_dir(resolved: &Path, internal: &Path) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    let (resolved, internal) = (
        PathBuf::from(resolved.to_string_lossy().to_lowercase()),
        PathBuf::from(internal.to_string_lossy().to_lowercase()),
    );
    !resolved.starts_with(internal)
}

// Even the OS default folder may be a network share. Resolve it on a
// blocking worker using an owned snapshot, never through a locked Store.
pub(crate) fn download_path(selected: Option<PathBuf>, data_dir: &Path) -> Result<PathBuf> {
    let path = match selected {
        Some(path) => path,
        None => dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
            .context(tr(
                "未找到下载目录，请在设置中选择文件夹",
                "Download folder not found. Choose a folder in Settings.",
            ))?
            .join("ReefSSH"),
    };
    check_download_path(&path, data_dir)?;
    Ok(path)
}

impl Store {
    pub fn data_dir(&self) -> Result<&Path> {
        self.path
            .parent()
            .context(tr("数据目录无效", "Invalid data directory"))
    }
    pub fn transfer_dir(&self) -> PathBuf {
        self.path.with_file_name("transfers")
    }
    pub fn load(path: PathBuf) -> Result<Self> {
        let lock_path = path.with_extension("lock");
        let mut options = fs::OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Do not share FILE_SHARE_DELETE on the stable lock file.
            options.share_mode(3);
        }
        #[cfg(unix)]
        options.mode(0o600);
        for file in [&lock_path, &path] {
            match fs::symlink_metadata(file) {
                Ok(attrs) => ensure!(
                    attrs.is_file(),
                    tr(
                        "配置或锁文件必须是普通文件",
                        "The configuration and lock files must be regular files"
                    )
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let lease = options.open(&lock_path).context(tr(
            "无法打开配置锁文件",
            "Could not open the configuration lock file",
        ))?;
        lease.try_lock().context(tr(
            "此数据目录已被占用，请在已打开的 ReefSSH 窗口新建会话",
            "This data folder is already in use. Start a session in the open ReefSSH window.",
        ))?;
        #[cfg(unix)]
        {
            lease.set_permissions(fs::Permissions::from_mode(0o600))?;
            if let Ok(meta) = path.symlink_metadata() {
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(meta.permissions().mode() & 0o600),
                )?;
            }
        }
        let mut data: Settings = match fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).context(tr(
                "连接配置损坏，请备份后修复 connections.json",
                "Connection settings are damaged. Back up connections.json before repairing it.",
            ))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e.into()),
        };
        let mut removed = false;
        if !data.encrypted_passwords.is_empty() {
            let accounts: BTreeSet<_> = data
                .profiles
                .iter()
                .filter(|p| p.uses_password())
                .map(Profile::id)
                .collect();
            let before = data.encrypted_passwords.len();
            data.encrypted_passwords
                .retain(|id, _| accounts.contains(id));
            removed = before != data.encrypted_passwords.len();
        }
        let keep = data.options["keep"] == true;
        data.commands.retain(|_, history| {
            let old = history.len();
            history.retain(|cmd| keep && recordable(cmd));
            history.truncate(200);
            removed |= old != history.len();
            !history.is_empty()
        });
        let mut db = Self {
            path,
            data,
            password_epochs: BTreeMap::new(),
            _lease: lease,
        };
        if removed {
            db.change(|_| {})?;
        }
        Ok(db)
    }
    pub fn set_process_note(&mut self, key: &str, note: &str) -> Result<String> {
        validate_note_key(key)?;
        ensure!(
            note.chars().count() <= 50,
            tr(
                "进程备注最多 50 个字符",
                "Process notes cannot exceed 50 characters"
            )
        );
        ensure!(
            !note
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
            tr(
                "进程备注仅支持单行文本",
                "Process notes must fit on a single line"
            )
        );
        let note = if note.trim().is_empty() { "" } else { note };
        self.change(|db| {
            if note.is_empty() {
                db.notes.remove(key);
            } else {
                db.notes.insert(key.to_owned(), note.to_owned());
            }
        })?;
        Ok(note.to_owned())
    }
    pub fn rename_bookmark(&mut self, key: &str, path: &str, name: &str) -> Result<()> {
        let name = name.trim();
        ensure!(
            self.data
                .directory_bookmarks
                .get(key)
                .is_some_and(|items| items.iter().any(|p| p == path)),
            tr("收藏已移除", "Bookmark removed")
        );
        ensure!(
            name.chars().count() <= 64 && !name.chars().any(char::is_control),
            tr("名称最多 64 个字符", "Maximum 64 characters")
        );
        self.change(|db| {
            if name.is_empty() {
                db.clear_bookmark_name(key, path);
            } else {
                db.bookmark_names
                    .entry(key.into())
                    .or_default()
                    .insert(path.into(), name.into());
            }
        })
    }
    pub fn set_directory_bookmark(
        &mut self,
        key: &str,
        path: &str,
        saved: bool,
    ) -> Result<&[String]> {
        validate_connection_key(key)?;
        ensure!(
            path == "/" || crate::files::remote_path(path),
            tr("目录路径无效", "Invalid folder path")
        );
        // Apply one change to the latest list, even if another tab just saved.
        let current = self.data.directory_bookmarks.get(key);
        if current.is_some_and(|paths| paths.iter().any(|p| p == path)) != saved {
            ensure!(
                !saved || current.is_none_or(|paths| paths.len() < 100),
                tr(
                    "每个连接最多收藏 100 个目录",
                    "You can bookmark up to 100 folders per connection."
                )
            );
            self.change(|db| {
                if saved {
                    db.directory_bookmarks
                        .entry(key.into())
                        .or_default()
                        .insert(0, path.into());
                } else if let Some(paths) = db.directory_bookmarks.get_mut(key) {
                    paths.retain(|p| p != path);
                    if paths.is_empty() {
                        db.directory_bookmarks.remove(key);
                    }
                    db.clear_bookmark_name(key, path);
                }
            })?;
        }
        Ok(self
            .data
            .directory_bookmarks
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default())
    }

    pub fn set_groups(
        &mut self,
        key: &str,
        mut groups: Vec<CommandGroup>,
    ) -> Result<&[CommandGroup]> {
        validate_connection_key(key)?;
        ensure!(
            groups.len() <= 100,
            tr(
                "每个连接最多保存 100 个命令组",
                "Each connection can have up to 100 command groups"
            )
        );
        for (i, group) in groups.iter_mut().enumerate() {
            group
                .normalize()
                .with_context(|| crate::trf!("第 {} 个命令组", "Command group {}", i + 1))?;
        }
        self.change(|db| {
            if groups.is_empty() {
                db.groups.remove(key);
            } else {
                db.groups.insert(key.to_owned(), groups);
            }
        })?;
        Ok(self
            .data
            .groups
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default())
    }
    pub fn set_frp_preset(&mut self, key: &str, preset: FrpPreset, save: bool) -> Result<()> {
        ensure!(
            preset.local > 0 && preset.remote > 0,
            tr("端口范围为 1–65535", "Port must be 1–65535")
        );
        let current = self
            .data
            .frp_presets
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if current.contains(&preset) == save {
            return Ok(());
        }
        ensure!(
            !save || current.len() < FrpPreset::LIMIT,
            tr(
                "每个账号最多收藏 16 个映射",
                "Up to 16 favorites per account"
            )
        );
        self.change(|data| {
            if save {
                data.frp_presets
                    .entry(key.to_owned())
                    .or_default()
                    .push(preset);
            } else if let Some(list) = data.frp_presets.get_mut(key) {
                list.retain(|p| *p != preset);
                if list.is_empty() {
                    data.frp_presets.remove(key);
                }
            }
        })
    }

    pub fn change(&mut self, update: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut next = self.data.clone();
        update(&mut next);
        use std::io::Write;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let tmp = self
            .path
            .with_extension(format!("{}.{}.new", std::process::id(), nonce));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            let mode = match self.path.symlink_metadata() {
                Ok(meta) => meta.permissions().mode() & 0o600,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0o600,
                Err(e) => return Err(e.into()),
            };
            options.mode(mode);
        }
        let mut file = options.open(&tmp)?;
        let result = (|| -> Result<()> {
            file.write_all(&serde_json::to_vec(&next)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &self.path)
                .context(tr("无法保存连接配置", "Could not save connection settings"))?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        self.data = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn downloads_cannot_target_internal_directories_even_through_aliases() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("reef-download-{}", getrandom::u64().unwrap()));
        let internal = root.join("data");
        let outside = root.join("data-backup");
        fs::create_dir_all(internal.join("transfers"))?;
        let store = Store::load(internal.join("connections.json"))?;
        let data_dir = store.data_dir()?;
        assert_eq!(download_path(Some(outside.clone()), data_dir)?, outside);
        for path in [
            &internal,
            &internal.join("transfers"),
            &internal.join("WebView/new"),
        ] {
            assert!(download_path(Some(path.to_owned()), data_dir).is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&internal, &outside)?;
            assert!(download_path(Some(outside.join("not-created-yet")), data_dir).is_err());
        }
        drop(store);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn command_groups_count_characters_and_utf8_bytes_separately() {
        let mut group = CommandGroup {
            name: format!("  {}　", "🚀".repeat(60)),
            dir: format!("/{}", "目".repeat(1023)),
            commands: format!("\t{}\n", "字".repeat(2730)),
        };
        group.normalize().unwrap();
        assert_eq!(group.name, "🚀".repeat(60));
        assert_eq!(group.commands.len(), 8192);
        for field in ["name", "dir", "commands"] {
            let mut over = group.clone();
            match field {
                "name" => over.name.push('a'),
                "dir" => over.dir.push('a'),
                _ => over.commands.push('a'),
            }
            assert!(over.normalize().is_err(), "{field}");
        }
        for (name, dir, commands) in [
            ("  ", "", "pwd"),
            ("测试", "relative", "pwd"),
            ("测试", "/tmp\nfoo", "pwd"),
            ("测试", "/", " \t\n"),
            ("测试", "/", "pwd\r\nls"),
            ("测试", "/", "pwd\u{1b}"),
        ] {
            let mut bad = CommandGroup {
                name: name.into(),
                dir: dir.into(),
                commands: commands.into(),
            };
            assert!(bad.normalize().is_err());
        }
    }

    #[test]
    fn process_note_keys_only_identify_a_single_process() {
        for good in [
            json!(["dev@[host]:22", 1, 1, 0]),
            json!(["Alice Smith@[host]:22", 1, 1, 0]),
            json!(["root@[2001:db8::1]:2222", 1700000000, 25, 0]),
        ] {
            validate_note_key(&good.to_string()).unwrap();
        }
        for bad in [
            json!(["dev@[host]:22", 1, 0, 0]),
            json!(["dev@[host]:22", 1, 7, -3]),
            json!(["dev@[host]:22", 1.25, 7, 3]),
            json!(["dev@[host]:22", 1, 7, 3, "cmd --arg"]),
            json!(["user@[host]:22 --arg", 1, 7, 3]),
            json!(["dev @[host]:22", 1, 7, 3]),
            json!(["Alice\nSmith@[host]:22", 1, 7, 3]),
            json!(["Alice\u{2028}Smith@[host]:22", 1, 7, 3]),
            json!(["user@[host]:0", 1, 7, 3]),
            json!(["unrelated", 1, 7, 3]),
        ] {
            assert!(validate_note_key(&bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn profile_auth_method_migrates_legacy_keys_and_preserves_identity() {
        let mut raw = json!({"host":"Test.local","user":"dev","port":22});
        let legacy: Profile = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(legacy.auth_method, AuthMethod::Password);
        raw["keyPath"] = json!("id_ed25519");
        let keyed: Profile = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(keyed.auth_method, AuthMethod::PrivateKey);
        for (name, method, key) in [
            ("password", AuthMethod::Password, ""),
            ("privateKey", AuthMethod::PrivateKey, "id_ed25519"),
            ("agent", AuthMethod::Agent, ""),
            ("interactive", AuthMethod::Interactive, ""),
        ] {
            raw["authMethod"] = json!(name);
            raw["keyPath"] = json!(key);
            let profile: Profile = serde_json::from_value(raw.clone()).unwrap();
            profile.validate().unwrap();
            assert_eq!(profile.id(), legacy.id());
            assert_eq!(profile.auth_method, method);
            assert_eq!(json!(profile)["authMethod"], name);
            raw["keyPath"] = json!(if key.is_empty() { "id_rsa" } else { " " });
            let invalid: Profile = serde_json::from_value(raw.clone()).unwrap();
            assert!(invalid.validate().is_err());
            assert!(!invalid.uses_password());
        }
        for invalid in [json!("unknown"), json!(null)] {
            raw["authMethod"] = invalid;
            assert!(serde_json::from_value::<Profile>(raw.clone()).is_err());
        }
    }

    #[test]
    fn profile_never_serializes_password() {
        let p: Profile = serde_json::from_value(
            json!({"host":"Test.local","user":"dev","port":22,"password":"TOP_SECRET"}),
        )
        .unwrap();
        p.validate().unwrap();
        assert_eq!(p.id(), "dev@[test.local]:22");
        assert!(!serde_json::to_string(&p).unwrap().contains("TOP_SECRET"));
        let mut p = p;
        p.host = "https://test.local".to_string();
        assert!(p.validate().is_err());
        p.host = "::1".to_string();
        p.validate().unwrap();
    }
}

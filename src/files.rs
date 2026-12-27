//! One SFTP worker per connection. All paths sent over SFTP use POSIX separators.
use anyhow::{Context, Result, bail, ensure};
use russh_sftp::{
    client::{SftpSession, error::Error as SftpError, fs::File as RemoteFile},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt, SeekFrom},
    sync::mpsc,
    time::{Duration, timeout},
};

const MAX_TEXT: usize = 2 * 1024 * 1024;
const BOM: &str = "\u{feff}";

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name].as_str().with_context(|| format!("缺少字段 {name}"))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

pub(crate) fn child(dir: &str, name: &str) -> Result<String> {
    ensure!(dir.starts_with('/') && valid_name(name), "无效的文件名");
    Ok(format!("{}/{name}", dir.trim_end_matches('/')))
}

pub(crate) fn parent(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit_once('/')
        .map(|(p, _)| p)
        .filter(|p| !p.is_empty())
        .unwrap_or("/")
}

fn mode_string(mode: u32) -> String {
    let mut out = String::from(match mode & 0o170000 {
        0o040000 => "d",
        0o120000 => "l",
        0o010000 => "p",
        0o020000 => "c",
        0o060000 => "b",
        0o140000 => "s",
        _ => "-",
    });
    for i in (0..3).rev() {
        let bits = (mode >> (3 * i)) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(match (bits & 1 != 0, mode & (0o1000 << i) != 0, i) {
            (true, true, 0) => 't',
            (false, true, 0) => 'T',
            (true, true, _) => 's',
            (false, true, _) => 'S',
            (true, _, _) => 'x',
            _ => '-',
        });
    }
    out
}

// A remote name must become a single local component, never a path,
// alternate data stream or device name. Leave room for conflict suffixes.
pub(crate) fn download_name(path: &str) -> String {
    let raw = path.rsplit('/').next().unwrap_or_default();
    let mut name: String = raw
        .chars()
        .take(255)
        .map(|c| match c {
            '<'
            | '>'
            | ':'
            | '"'
            | '/'
            | '\\'
            | '|'
            | '?'
            | '*'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '_',
            _ if c.is_control() => '_',
            _ => c,
        })
        .collect();
    if name.len() > 228 {
        let keep = name
            .rsplit_once('.')
            .filter(|(stem, ext)| !stem.is_empty() && ext.len() <= 24)
            .map(|(_, ext)| format!(".{ext}"))
            .unwrap_or_default();
        name.truncate(name.floor_char_boundary(228 - keep.len()));
        name.push_str(&keep);
    }
    let name = name.trim_end_matches(['.', ' ']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    if name.is_empty() {
        "download".into()
    } else if device {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn version(path: &str, bytes: &[u8]) -> String {
    let hash = Sha256::new()
        .chain_update(path.as_bytes())
        .chain_update([0])
        .chain_update(bytes)
        .finalize();
    format!("{hash:x}")
}

fn as_text(bytes: &[u8]) -> Result<&str> {
    ensure!(bytes.len() <= MAX_TEXT, "文件大于 2 MiB，请使用下载功能");
    let text = std::str::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("文件不是 UTF-8 文本，请使用下载功能"))?;
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t' | '\u{c}')),
        "二进制文件请使用下载功能"
    );
    Ok(text)
}

// HTML textareas normalise CRLF to LF. Preserve the original BOM and newline convention.
fn edited_bytes(original: &[u8], text: &str) -> Result<Vec<u8>> {
    let before = as_text(original)?;
    let mut result = String::new();
    if before.starts_with(BOM) {
        result.push_str(BOM);
    }
    let before = before.strip_prefix(BOM).unwrap_or(before);
    let lf = text.replace("\r\n", "\n");
    if before.replace("\r\n", "\n") == lf {
        return Ok(original.to_vec());
    }
    if before
        .split_once('\n')
        .is_some_and(|(s, _)| s.ends_with('\r'))
    {
        result.push_str(&lf.replace('\n', "\r\n"));
    } else {
        result.push_str(&lf);
    }
    as_text(result.as_bytes())?;
    Ok(result.into_bytes())
}

async fn read_text(file: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(128 * 1024);
    file.take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    as_text(&bytes)?;
    Ok(bytes)
}

// Apply directory budgets as READDIR replies arrive. A slow webview never
// receives a single unbounded script, even if the server has a huge /tmp.
const BROWSE_ENTRIES: usize = 50_000;
const BROWSE_BYTES: usize = 16 * 1024 * 1024;
const BATCH_ROWS: usize = 256;
const BATCH_BYTES: usize = 128 * 1024;
const TREE_ROWS: usize = 1600;
const TREE_BYTES: usize = 256 * 1024;

async fn tree(sftp: &SftpSession, path: &str) -> Result<(Vec<String>, bool)> {
    ensure!(
        path.starts_with('/') && path.len() <= MAX_PATH_BYTES,
        "目录路径无效"
    );
    let mut names = Vec::new();
    let mut bytes = 0;
    let mut omitted = false;
    let complete = sftp
        .read_dir_batches(path, BROWSE_ENTRIES, BROWSE_BYTES, |entries| {
            for entry in entries {
                if !entry.file_type().is_dir() {
                    continue;
                }
                let name = entry.file_name();
                if !valid_name(&name) || name.len() + path.len() + 1 > MAX_PATH_BYTES {
                    omitted = true;
                    continue;
                }
                bytes += name.len();
                if bytes > TREE_BYTES || names.len() >= TREE_ROWS {
                    return false;
                }
                names.push(name);
            }
            true
        })
        .await?;
    Ok((names, !complete || omitted))
}

async fn list(sftp: &SftpSession, dir: &str, emit: &impl Fn(Value)) -> Result<String> {
    let path = sftp.canonicalize(dir).await.context("找不到该目录")?;
    ensure!(
        path.starts_with('/') && path.len() <= MAX_PATH_BYTES,
        "服务器未返回有效的绝对目录路径"
    );
    let mut entries = Vec::with_capacity(BATCH_ROWS);
    let mut bytes = 0;
    let mut first = true;
    let mut omitted = false;
    let mut send = |entries: &mut Vec<Value>, done: bool, partial: bool| {
        let mut message = json!({
            "type": if done {"files"} else {"fileBatch"},
            "path":path, "first":first, "partial":partial
        });
        message["entries"] = Value::Array(std::mem::take(entries));
        emit(message);
        first = false;
    };
    // READDIR includes lstat information. Resolve symlinks only when opened
    // instead of issuing a separate STAT for every entry in e.g. /usr/bin.
    let complete = sftp
        .read_dir_batches(path.as_str(), BROWSE_ENTRIES, BROWSE_BYTES, |reply| {
            for entry in reply {
                let name = entry.file_name();
                if !valid_name(&name) || name.len() + path.len() + 1 > MAX_PATH_BYTES {
                    omitted = true;
                    continue;
                }
                let cost = name.len() + 160;
                if entries.len() == BATCH_ROWS || bytes + cost > BATCH_BYTES {
                    send(&mut entries, false, false);
                    bytes = 0;
                }
                bytes += cost;
                let attrs = entry.metadata();
                let kind = attrs.file_type();
                entries.push(json!({
                    "name":name, "dir":kind.is_dir(), "link":kind.is_symlink(),
                    "size":attrs.len(), "mtime":attrs.mtime,
                    "mode":attrs.permissions.map(mode_string),
                    "uid":attrs.uid, "gid":attrs.gid
                }));
            }
            true
        })
        .await
        .context("无法读取目录")?;
    send(&mut entries, true, !complete || omitted);
    Ok(path)
}

// Bound each wait, not the total time a large document takes on a slow link.
const SAVE_IDLE: Duration = if cfg!(test) {
    Duration::from_millis(1500)
} else {
    Duration::from_secs(12)
};

#[derive(Debug)]
struct UnconfirmedSave;

impl std::fmt::Display for UnconfirmedSave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("保存结果未知，请先复制草稿，再重新打开核对远程文件")
    }
}

async fn write_text(file: &mut RemoteFile, bytes: &[u8], truncate: bool) -> Result<()> {
    file.seek(SeekFrom::Start(0)).await?;
    let mut pending = bytes;
    while !pending.is_empty() {
        let written = timeout(SAVE_IDLE, file.write(pending))
            .await
            .context("等待写入确认超时")??;
        ensure!(written != 0, "写入没有进展");
        pending = &pending[written..];
    }
    timeout(SAVE_IDLE, file.flush())
        .await
        .context("等待写入确认超时")??;
    if truncate {
        let attrs = FileAttributes {
            size: Some(bytes.len() as u64),
            ..Default::default()
        };
        timeout(SAVE_IDLE, file.set_metadata(attrs))
            .await
            .context("等待文件长度确认超时")??;
        timeout(SAVE_IDLE, file.sync_all())
            .await
            .context("等待文件同步超时")??;
    }
    Ok(())
}

async fn save(sftp: &SftpSession, path: &str, text: &str, token: &str) -> Result<String> {
    ensure!(text.len() <= MAX_TEXT, "内容超过 2 MiB，无法在此保存");
    let real = sftp.canonicalize(path).await.context("文件已移动或删除")?;
    ensure!(
        sftp.metadata(real.as_str()).await?.file_type().is_file(),
        "只能编辑普通文件"
    );
    // Recheck the exact handle that will be updated, without O_TRUNC. This
    // preserves ownership, permissions, hard links and symbolic links.
    let mut file = sftp
        .open_with_flags(real.as_str(), OpenFlags::READ | OpenFlags::WRITE)
        .await
        .context("无法打开文件，请检查写权限")?;
    let attrs = file.metadata().await?;
    ensure!(attrs.file_type().is_file(), "目标已不再是普通文件");
    let original = read_text(&mut file).await?;
    ensure!(
        version(&real, &original) == token && attrs.size == Some(original.len() as u64),
        "远程文件已改变，未覆盖。请先复制编辑内容，重新打开文件后再合并"
    );
    let data = edited_bytes(&original, text)?;
    // An absent acknowledgement can mean the write succeeded. Never replay
    // the old contents over a possible concurrent edit or retry this request.
    let confirmed: Result<()> = async {
        if data != original {
            write_text(&mut file, &data, data.len() < original.len()).await?;
        }
        timeout(SAVE_IDLE, file.close())
            .await
            .context("等待文件关闭确认超时")??;

        // An open handle can survive rename/unlink. Verify the user's path
        // again, including the destination of any symlink in the path.
        ensure!(
            sftp.canonicalize(path).await? == real,
            "保存冲突，原路径已指向其他文件"
        );
        let mut current = sftp.open(path).await.context("无法重新打开原路径")?;
        let attrs = current.metadata().await?;
        ensure!(
            attrs.file_type().is_file()
                && attrs.size == Some(data.len() as u64)
                && read_text(&mut current).await? == data,
            "保存冲突，原路径下的内容已改变"
        );
        timeout(SAVE_IDLE, current.close())
            .await
            .context("等待校验文件关闭超时")??;
        ensure!(
            sftp.canonicalize(path).await? == real,
            "保存冲突，校验期间原路径发生变化"
        );
        Ok(())
    }
    .await;
    confirmed.context(UnconfirmedSave)?;
    Ok(version(&real, &data))
}

// Jobs carry a source path and a destination *directory*. Local upload
// sources are supplied exclusively by the native picker. Download targets
// are taken from the user's local settings by the hub, never from SFTP.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Job {
    Download { path: String, dir: PathBuf },
    Upload { path: PathBuf, dir: String },
}

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 128;
const MAX_PATH_BYTES: usize = 16_384;
const MAX_PENDING_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Queue {
    pending: Vec<(usize, Job)>,
    pending_bytes: usize,
    #[serde(default)]
    local_root: Option<PathBuf>,
    pub destination: String,
    pub count: usize,
    pub skipped: usize,
    pub folders: usize,
}

pub(crate) fn remote_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && path
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(valid_name))
}

fn move_destination(path: &str, target: &str) -> Result<String> {
    ensure!(path != "/", "不能移动根目录");
    ensure!(remote_path(path), "源路径必须是规范的绝对路径");
    ensure!(
        target == "/" || remote_path(target),
        "目标目录必须是规范的绝对路径"
    );
    ensure!(target != parent(path), "源项目已在同一目录中");
    ensure!(
        target != path
            && !target
                .strip_prefix(path)
                .is_some_and(|suffix| suffix.starts_with('/')),
        "不能移动到自身或其子目录"
    );
    let name = path.rsplit('/').next().context("无效的源文件名")?;
    let destination = child(target, name)?;
    ensure!(destination.len() <= MAX_PATH_BYTES, "移动后的路径过长");
    Ok(destination)
}

fn rename_destination(path: &str, name: &str) -> Result<String> {
    ensure!(path != "/", "不能重命名根目录");
    ensure!(remote_path(path), "源路径必须是规范的绝对路径");
    ensure!(valid_name(name), "新名称必须是单个有效的文件名");
    let destination = child(parent(path), name)?;
    ensure!(destination != path, "新名称不能与原名称相同");
    ensure!(destination.len() <= MAX_PATH_BYTES, "重命名后的路径过长");
    Ok(destination)
}

#[derive(Debug)]
struct UnconfirmedMutation(&'static str);

impl std::fmt::Display for UnconfirmedMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}结果未知，请先刷新相关目录核对，勿重复操作", self.0)
    }
}

async fn file_request<T>(
    request: impl Future<Output = Result<T, SftpError>>,
) -> Result<T, SftpError> {
    timeout(SAVE_IDLE, request)
        .await
        .unwrap_or(Err(SftpError::Timeout))
}

fn file_error(action: &str, error: SftpError) -> anyhow::Error {
    let reason = match &error {
        SftpError::Timeout => "等待服务器确认超时",
        SftpError::Status(status) => match status.status_code {
            StatusCode::PermissionDenied => "权限不足，请检查相关目录的访问与写入权限",
            StatusCode::NoSuchFile => "文件或目录不存在，请刷新后重试",
            StatusCode::OpUnsupported => "服务器不支持此操作",
            StatusCode::Failure => {
                let detail = status.error_message.to_ascii_lowercase();
                if [
                    "cross-device",
                    "cross device",
                    "exdev",
                    "different file system",
                    "different filesystem",
                ]
                .iter()
                .any(|s| detail.contains(s))
                {
                    "服务器不支持跨文件系统移动，请选择同一文件系统内的目录"
                } else if detail.contains("file exists") || detail.contains("already exists") {
                    "目标目录已有同名项目，不会覆盖"
                } else if action == "移动" {
                    "请检查目录权限、同名冲突或是否跨文件系统"
                } else {
                    "请检查目录权限、名称和同名冲突"
                }
            }
            _ => "服务器未能完成请求",
        },
        _ => "请检查 SFTP 连接",
    };
    anyhow::Error::new(error).context(format!("{action}失败，{reason}"))
}

async fn mutate<T>(
    action: &'static str,
    request: impl Future<Output = Result<T, SftpError>>,
) -> Result<T> {
    file_request(request).await.map_err(|err| {
        let rejected = matches!(&err, SftpError::Status(s) if matches!(s.status_code,
            StatusCode::PermissionDenied | StatusCode::NoSuchFile | StatusCode::OpUnsupported | StatusCode::Failure));
        let error = file_error(action, err);
        if rejected { error } else { error.context(UnconfirmedMutation(action)) }
    })
}

async fn require_directory(sftp: &SftpSession, dir: &str) -> Result<()> {
    let real = file_request(sftp.canonicalize(dir))
        .await
        .map_err(|e| file_error("检查目录", e))?;
    ensure!(
        real == dir,
        "目录路径经过符号链接或已改变，请打开真实目录后重试"
    );
    let folder = file_request(sftp.symlink_metadata(dir))
        .await
        .map_err(|e| file_error("检查目录", e))?;
    ensure!(folder.file_type().is_dir(), "所选位置必须是文件夹");
    Ok(())
}

async fn require_absent(sftp: &SftpSession, destination: &str) -> Result<()> {
    match file_request(sftp.symlink_metadata(destination)).await {
        Ok(_) => bail!("目标目录已有同名项目，不会覆盖"),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(()),
        Err(e) => Err(file_error("检查目标冲突", e)),
    }
}

async fn create_remote(sftp: &SftpSession, path: &str, directory: bool) -> Result<()> {
    ensure!(remote_path(path), "新建项目必须使用规范的绝对路径");
    require_directory(sftp, parent(path)).await?;
    require_absent(sftp, path).await?;
    let action = if directory {
        "新建文件夹"
    } else {
        "新建文件"
    };
    if directory {
        mutate(action, sftp.create_dir(path)).await?;
    } else {
        // CREATE|EXCLUDE protects against a name appearing between LSTAT and OPEN.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o600);
        let file = mutate(
            action,
            sftp.open_with_flags_and_attributes(path, flags, attrs),
        )
        .await?;
        timeout(SAVE_IDLE, file.close())
            .await
            .context("等待关闭文件超时")
            .and_then(|r| r.context("服务器未确认关闭新文件"))
            .context(UnconfirmedMutation(action))?;
    }
    let attrs = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error("核对新建项目", e))
        .context(UnconfirmedMutation(action))?;
    let verified = if directory {
        attrs.file_type().is_dir()
    } else {
        attrs.file_type().is_file() && attrs.size == Some(0)
    };
    if !verified {
        return Err(anyhow::anyhow!("新建项目已变化").context(UnconfirmedMutation(action)));
    }
    Ok(())
}

async fn relocate(sftp: &SftpSession, path: &str, destination: &str) -> Result<()> {
    let target = parent(destination);
    let action = if target == parent(path) {
        "重命名"
    } else {
        "移动"
    };
    // Canonicalize the containing directories only. LSTAT and RENAME operate
    // on the link itself, including a dangling link, never its referent.
    require_directory(sftp, parent(path)).await?;
    if target != parent(path) {
        require_directory(sftp, target).await?;
    }
    let source = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error("检查源项目", e))?;
    let kind = source.file_type();
    ensure!(!kind.is_other(), "只支持普通文件、目录或符号链接");
    require_absent(sftp, destination).await?;

    // SFTP v3 RENAME rejects existing names. Never use the overwriting
    // posix-rename extension or fall back to copying and unlinking.
    mutate(action, sftp.rename(path, destination)).await?;
    let verify: Result<()> = async {
        let moved = file_request(sftp.symlink_metadata(destination))
            .await
            .map_err(|e| file_error("核对目标项目", e))?;
        ensure!(moved.file_type() == kind, "目标项目类型已变化");
        match file_request(sftp.symlink_metadata(path)).await {
            Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                Ok(())
            }
            Err(e) => Err(file_error("核对源路径", e)),
            Ok(_) => bail!("源路径仍存在项目"),
        }
    }
    .await;
    verify.context(UnconfirmedMutation(action))
}

fn local_name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| valid_name(name))
        .context("请选择有效的 UTF-8 文件或文件夹名称")
}

fn local_link(attrs: &std::fs::Metadata) -> bool {
    // Junctions and other Windows reparse points can escape a folder too.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if attrs.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    attrs.is_symlink()
}

// A fresh directory is reserved before descending. Never merge with an
// existing directory, even if it looks empty: it may be a junction or link.
async fn create_download_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    let clean = download_name(name);
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    builder.mode(0o700);
    for index in 0..=10_000 {
        let target = if index == 0 {
            parent.join(&clean)
        } else {
            parent.join(format!("{clean} ({index})"))
        };
        match builder.create(&target).await {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("无法创建本地文件夹"),
        }
    }
    bail!("下载目录下的同名文件夹过多")
}

impl Job {
    fn path_bytes(&self) -> Result<usize> {
        let (local, remote) = match self {
            Self::Download { path, dir } => (dir, path),
            Self::Upload { path, dir } => (path, dir),
        };
        let bytes = local.to_str().context("本地路径不是有效 UTF-8")?.len();
        ensure!(
            local.is_absolute() && bytes <= MAX_PATH_BYTES,
            "本地路径无效或过长"
        );
        ensure!(remote == "/" || remote_path(remote), "远程路径无效或过长");
        Ok(bytes + remote.len())
    }

    // Active slots are restored independently of Queue::next. Recheck both
    // fresh and restored jobs immediately before opening either endpoint.
    pub async fn validate_parent(&self) -> Result<()> {
        self.path_bytes()?;
        let dir = match self {
            Self::Download { path, dir } => {
                ensure!(remote_path(path), "下载路径无效");
                dir.as_path()
            }
            Self::Upload { path, .. } => {
                local_name(path)?;
                path.parent().context("上传源路径无效")?
            }
        };
        let attrs = fs::symlink_metadata(dir)
            .await
            .context("本地父目录已不可用")?;
        ensure!(
            attrs.is_dir() && !local_link(&attrs) && fs::canonicalize(dir).await? == dir,
            "本地父目录已改变，请核对后重新添加任务"
        );
        Ok(())
    }
}

impl Queue {
    fn new(destination: String) -> Self {
        Self {
            pending: Vec::new(),
            pending_bytes: 0,
            local_root: None,
            destination,
            count: 0,
            skipped: 0,
            folders: 0,
        }
    }

    fn check_size(&self, depth: usize, count: usize, bytes: usize) -> Result<()> {
        ensure!(
            depth <= MAX_DEPTH,
            "文件夹层级超过 {MAX_DEPTH} 层，请分批传输"
        );
        ensure!(
            self.count.saturating_add(count) <= MAX_ENTRIES,
            "单批传输不能超过 {MAX_ENTRIES} 项，请分批传输"
        );
        ensure!(
            self.pending_bytes.saturating_add(bytes) <= MAX_PENDING_BYTES,
            "待处理路径过多，请分批传输"
        );
        Ok(())
    }

    fn push_root(&mut self, job: Job) -> Result<()> {
        let bytes = job.path_bytes()?;
        self.check_size(0, 1, bytes)?;
        self.pending.push((0, job));
        self.pending_bytes += bytes;
        self.count += 1;
        Ok(())
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    // Only the tail is consumed between directory expansions. The saved
    // cursor may shorten a snapshot, never extend it or change its root.
    pub fn apply_cursor(&mut self, remaining: usize, skipped: usize, folders: usize) -> Result<()> {
        ensure!(
            folders == self.folders && skipped >= self.skipped && remaining <= self.pending.len(),
            "传输队列游标无效"
        );
        self.pending.truncate(remaining);
        self.skipped = skipped;
        Ok(())
    }

    pub fn validate_restored<'a>(
        &mut self,
        direction: &str,
        finished: usize,
        active: impl Iterator<Item = &'a Job>,
    ) -> Result<()> {
        ensure!(
            self.count <= MAX_ENTRIES
                && self.folders <= self.count
                && self.skipped <= self.count
                && finished <= self.count
                && self.pending.len() <= self.count,
            "传输记录计数无效"
        );
        let download = match direction {
            "download" => true,
            "upload" => false,
            _ => bail!("传输方向无效"),
        };
        if download {
            let selected = Path::new(&self.destination);
            ensure!(selected.is_absolute(), "下载目录无效");
            // Older manifests stored only the display path.
            if self.local_root.is_none() {
                self.local_root = Some(std::fs::canonicalize(selected)?);
            }
        } else {
            ensure!(
                self.local_root.is_none()
                    && (self.destination == "/" || remote_path(&self.destination)),
                "上传目录无效"
            );
        }
        let validate = |job: &Job| -> Result<usize> {
            let bytes = job.path_bytes()?;
            let local = match job {
                Job::Download { path, dir } if download => {
                    let root = self.local_root.as_ref().context("下载目录丢失")?;
                    ensure!(
                        root.is_absolute() && dir.starts_with(root) && remote_path(path),
                        "下载任务越出原目录"
                    );
                    dir
                }
                Job::Upload { path, dir } if !download => {
                    local_name(path)?;
                    ensure!(
                        self.destination == "/"
                            || dir == &self.destination
                            || dir
                                .strip_prefix(self.destination.as_str())
                                .is_some_and(|rest| rest.starts_with('/')),
                        "上传任务越出目标目录"
                    );
                    path
                }
                _ => bail!("传输项与批次方向不符"),
            };
            ensure!(
                !local.components().any(|part| matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )) && !local.to_string_lossy().contains('\0'),
                "本地路径无效"
            );
            Ok(bytes)
        };
        let mut bytes = 0;
        for (depth, job) in &self.pending {
            ensure!(*depth <= MAX_DEPTH, "传输层级无效");
            bytes += validate(job)?;
            ensure!(bytes <= MAX_PENDING_BYTES, "待处理路径过多");
        }
        let mut known = self.folders + self.skipped + finished + self.pending.len();
        for job in active {
            validate(job)?;
            known += 1;
        }
        ensure!(known == self.count, "传输记录与队列不一致");
        self.pending_bytes = bytes;
        Ok(())
    }
    pub fn label(&self) -> String {
        let first = match self.pending.last().map(|p| &p.1) {
            Some(Job::Download { path, .. }) => path.rsplit('/').next(),
            Some(Job::Upload { path, .. }) => path.file_name().and_then(|p| p.to_str()),
            None => None,
        }
        .unwrap_or("传输");
        if self.count > 1 {
            format!("{first} 等 {} 项", self.count)
        } else {
            first.to_owned()
        }
    }

    fn pop(&mut self) {
        if let Some((_, job)) = self.pending.pop() {
            self.pending_bytes = self
                .pending_bytes
                .saturating_sub(job.path_bytes().unwrap_or(0));
        }
    }

    pub fn skip_current(&mut self) {
        if !self.pending.is_empty() {
            self.pop();
            self.skipped += 1;
        }
    }

    // Advance only after successful I/O. A failed lookup or read_dir can
    // then be retried against the same item on a new SFTP session.
    pub async fn next<F: std::future::Future<Output = Result<()>>>(
        &mut self,
        sftp: &SftpSession,
        paused: impl Fn() -> bool,
        before_create: impl Fn() -> F,
    ) -> Result<Option<Job>> {
        while let Some((depth, job)) = self.pending.last().cloned() {
            ensure!(!paused(), "已暂停");
            job.path_bytes()?;
            self.check_size(depth, 0, 0)?;
            let mut children = Vec::new();
            let mut bytes = 0usize;
            let mut skipped = 0usize;
            match &job {
                Job::Download { path, dir } => {
                    ensure!(remote_path(path), "下载路径无效");
                    ensure!(fs::canonicalize(dir).await? == *dir, "本地下载目录已改变");
                    let attrs = sftp
                        .symlink_metadata(path.as_str())
                        .await
                        .with_context(|| format!("无法读取 {path} 的属性"))?;
                    // Require an explicit POSIX file type, including when
                    // the server omits mode bits from an LSTAT response.
                    let kind = attrs.permissions.unwrap_or_default() & 0o170000;
                    if kind == 0o100000 {
                        self.pop();
                        return Ok(Some(job));
                    }
                    if kind != 0o040000 {
                        self.skip_current();
                        continue;
                    }
                    // Check the remaining queue budget during READDIR. Never
                    // allocate a second complete listing or create a partial
                    // directory when paused or over budget.
                    let mut names = HashSet::new();
                    let mut accepted = Ok(());
                    // Allow for sanitized local names and conflict suffixes.
                    let bound = dir.as_os_str().len() + 256;
                    let complete = sftp
                        .read_dir_batches(
                            path.as_str(),
                            MAX_ENTRIES,
                            MAX_PENDING_BYTES,
                            |mut batch| {
                                accepted = batch.try_for_each(|entry| -> Result<()> {
                                    ensure!(!paused(), "已暂停");
                                    let name = entry.file_name();
                                    if !valid_name(&name) || !names.insert(name.clone()) {
                                        skipped += 1;
                                        return self.check_size(
                                            depth,
                                            children.len() + skipped,
                                            bytes,
                                        );
                                    }
                                    let from = child(path, &name)?;
                                    ensure!(
                                        bound <= MAX_PATH_BYTES && from.len() <= MAX_PATH_BYTES,
                                        "路径过长"
                                    );
                                    bytes += from.len() + bound;
                                    self.check_size(
                                        depth + 1,
                                        children.len() + skipped + 1,
                                        bytes,
                                    )?;
                                    children.push(Job::Download {
                                        path: from,
                                        dir: PathBuf::new(),
                                    });
                                    Ok(())
                                });
                                accepted.is_ok()
                            },
                        )
                        .await
                        .with_context(|| format!("无法读取远程目录 {path}"))?;
                    accepted?;
                    ensure!(complete, "远程目录过大，请分批下载");
                    drop(names);
                    before_create().await?;
                    let target = create_download_dir(dir, path).await?;
                    bytes = 0;
                    for (index, child_job) in children.iter_mut().enumerate() {
                        // The directory now exists. Finish preparing its
                        // checkpoint, yielding periodically to SSH traffic.
                        if index % 512 == 511 {
                            tokio::task::yield_now().await;
                        }
                        if let Job::Download { dir, .. } = child_job {
                            dir.clone_from(&target);
                        }
                        bytes += child_job.path_bytes()?;
                    }
                }
                Job::Upload { path, dir } => {
                    let parent = path.parent().context("上传源路径无效")?;
                    ensure!(
                        fs::canonicalize(parent).await? == parent,
                        "本地上传目录已改变"
                    );
                    let attrs = fs::symlink_metadata(path)
                        .await
                        .with_context(|| format!("无法读取本地文件 {}", path.display()))?;
                    if local_link(&attrs) || (!attrs.is_file() && !attrs.is_dir()) {
                        self.skip_current();
                        continue;
                    }
                    if attrs.is_file() {
                        self.pop();
                        return Ok(Some(job));
                    }
                    let target = child(dir, local_name(path)?)?;
                    ensure!(remote_path(&target), "远程文件夹路径无效或过长");
                    let mut entries = fs::read_dir(path).await.context("无法读取本地文件夹")?;
                    while let Some(entry) = entries.next_entry().await? {
                        ensure!(!paused(), "已暂停");
                        let from = entry.path();
                        if local_name(&from).is_err() {
                            skipped += 1;
                            self.check_size(depth, children.len() + skipped, bytes)?;
                            continue;
                        }
                        let child_job = Job::Upload {
                            path: from,
                            dir: target.clone(),
                        };
                        bytes += child_job.path_bytes()?;
                        self.check_size(depth + 1, children.len() + skipped + 1, bytes)?;
                        children.push(child_job);
                    }
                    before_create().await?;
                    if let Err(e) = sftp.create_dir(target.as_str()).await {
                        // A lost reply can mean that MKDIR actually succeeded.
                        // Do not retry it automatically or merge existing trees.
                        bail!("无法确认创建 {target}，请核对目标目录及权限后再重试 · {e}");
                    }
                }
            }
            self.pop();
            self.folders += 1;
            self.skipped += skipped;
            self.count += children.len() + skipped;
            self.pending_bytes += bytes;
            self.pending
                .extend(children.into_iter().rev().map(|job| (depth + 1, job)));
        }
        Ok(None)
    }
}

pub(crate) async fn prepare(cmd: &Value) -> Result<Option<Queue>> {
    let path = field(cmd, "path")?;
    let mut queue = match field(cmd, "op")? {
        "download" => {
            let destination = field(cmd, "downloadDir")?;
            let dir = Path::new(destination);
            ensure!(dir.is_absolute(), "请选择本地下载目录");
            let mut queue = Queue::new(destination.to_owned());
            let paths = match cmd.get("paths") {
                None => std::slice::from_ref(&cmd["path"]),
                Some(v) => v.as_array().context("下载列表无效")?.as_slice(),
            };
            ensure!(
                !paths.is_empty() && paths.len() <= MAX_ENTRIES,
                "下载列表为空或过大"
            );
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder
                .create(dir)
                .await
                .context("无法创建下载目录，请在设置中重新选择")?;
            let dir = fs::canonicalize(dir).await.context("无法访问下载目录")?;
            queue.local_root = Some(dir.clone());
            ensure!(fs::metadata(&dir).await?.is_dir(), "下载位置不是文件夹");
            let mut seen = HashSet::new();
            for (index, v) in paths.iter().enumerate() {
                if index % 512 == 511 {
                    tokio::task::yield_now().await;
                }
                let source = v.as_str().context("下载路径无效")?;
                ensure!(remote_path(source), "下载路径无效");
                if seen.insert(source) {
                    queue.push_root(Job::Download {
                        path: source.to_owned(),
                        dir: dir.clone(),
                    })?;
                }
            }
            queue
        }
        "upload" => {
            ensure!(path == "/" || remote_path(path), "上传目录无效");
            let folders = cmd["folders"] == true;
            #[cfg(test)]
            let selection = crate::integration_tests::pick_upload_fixture(cmd, folders);
            #[cfg(not(test))]
            let selection = tokio::task::spawn_blocking(move || {
                let dialog = rfd::FileDialog::new();
                if folders {
                    dialog.set_title("选择要上传的文件夹").pick_folders()
                } else {
                    dialog.set_title("选择要上传的文件").pick_files()
                }
            })
            .await?;
            let Some(paths) = selection.filter(|v| !v.is_empty()) else {
                return Ok(None);
            };
            ensure!(
                paths.len() <= MAX_ENTRIES,
                "单批上传不能超过 {MAX_ENTRIES} 项"
            );
            let mut queue = Queue::new(path.to_owned());
            // Multi-select normally returns siblings. Canonicalize their
            // parent once per group, then recheck it again at transfer time.
            let mut cached_parent: Option<(PathBuf, PathBuf)> = None;
            for (index, local) in paths.into_iter().enumerate() {
                if index % 512 == 511 {
                    tokio::task::yield_now().await;
                }
                ensure!(local.is_absolute(), "上传路径无效");
                let parent = local.parent().context("不可上传文件系统根目录")?;
                if cached_parent
                    .as_ref()
                    .is_none_or(|(previous, _)| previous != parent)
                {
                    cached_parent = Some((parent.to_owned(), fs::canonicalize(parent).await?));
                }
                let source = cached_parent.as_ref().unwrap().1.join(local_name(&local)?);
                queue.push_root(Job::Upload {
                    path: source,
                    dir: path.to_owned(),
                })?;
            }
            queue
        }
        _ => bail!("无效的传输类型"),
    };
    queue.pending.reverse();
    Ok(Some(queue))
}

// A preview is a cursor, not an open SFTP handle. Static pages keep the
// original byte boundary. Live pages remember at most the last 64 bytes to
// distinguish an append from a rotation when the metadata changes.
#[derive(Clone)]
struct Preview {
    path: String,
    mode: String,
    token: u64,
    end: u64,
    next: u64,
    more: bool,
    stamp: (Option<u32>, Option<u32>, Option<u32>),
    anchor: zeroize::Zeroizing<Vec<u8>>,
}

impl Preview {
    fn new(path: &str, mode: &str, token: u64) -> Self {
        Self {
            path: path.to_owned(),
            mode: mode.to_owned(),
            token,
            end: 0,
            next: 0,
            more: false,
            stamp: (None, None, None),
            anchor: Default::default(),
        }
    }

    fn response(&self, text: &str, reset: bool) -> Value {
        json!({
            "type":"preview", "path":self.path, "mode":self.mode, "token":self.token,
            "text":text, "next":self.next, "more":self.more, "reset":reset
        })
    }

    fn unchanged(&self, attrs: &FileAttributes) -> bool {
        attrs.size == Some(self.end) && self.stamp == (attrs.mtime, attrs.uid, attrs.gid)
    }

    fn remember(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let suffix = &bytes[bytes.len().saturating_sub(64)..];
        let discard = (self.anchor.len() + suffix.len()).saturating_sub(64);
        self.anchor.drain(..discard);
        self.anchor.extend_from_slice(suffix);
    }

    async fn read(
        &mut self,
        file: &mut (impl AsyncRead + AsyncSeek + Unpin),
        attrs: &FileAttributes,
        start: bool,
    ) -> Result<(String, bool)> {
        ensure!(attrs.file_type().is_file(), "只能预览普通文件");
        let size = attrs.size.context("服务器未返回预览文件大小")?;
        if self.mode != "live" {
            let reverse = self.mode == "tail";
            if start {
                self.end = size;
                self.next = if reverse { size } else { 0 };
            }
            ensure!(size >= self.end, "文件已截断，请重新打开预览");
            let page = crate::preview::page(file, self.next, self.end, reverse, 10).await?;
            self.next = page.next;
            self.more = page.more;
            return Ok((page.text, false));
        }

        let mut reset = !start && size < self.end;
        if !start && !reset && !self.unchanged(attrs) && !self.anchor.is_empty() {
            let mut previous = [0u8; 64];
            let len = self.anchor.len();
            file.seek(SeekFrom::Start(self.next - len as u64)).await?;
            file.read_exact(&mut previous[..len])
                .await
                .context("无法核对日志尾部")?;
            reset = previous[..len] != self.anchor[..];
        }
        let reverse = start || reset;
        let (offset, count) = if reverse {
            self.anchor.clear();
            (size, 20)
        } else {
            (self.next, 200)
        };
        let (page, consumed_end) =
            crate::preview::live_page(file, offset, size, reverse, count).await?;
        self.end = size;
        self.stamp = (attrs.mtime, attrs.uid, attrs.gid);
        // Keep a split trailing UTF-8 code point for the next append. Older
        // lines preceding the initial tail are not pending live updates.
        self.next = consumed_end;
        self.more = !reverse && page.more;
        self.remember(&page.text);
        Ok((page.text, reset))
    }
}

async fn preview(
    sftp: &SftpSession,
    current: &mut Option<Preview>,
    path: &str,
    cmd: &Value,
) -> Result<Value> {
    let mode = field(cmd, "mode")?;
    let token = cmd["token"].as_u64().context("无效的预览编号")?;
    let start = cmd["start"] == true;
    ensure!(remote_path(path), "请选择有效的文件路径");
    ensure!(matches!(mode, "head" | "tail" | "live"), "无效的预览模式");
    if start {
        *current = None;
    } else {
        let previous = current.as_ref().context("请重新打开文件预览")?;
        ensure!(
            previous.path == path && previous.mode == mode && previous.token == token,
            "预览已切换，请重新打开文件"
        );
        if mode != "live" && !previous.more {
            return Ok(previous.response("", false));
        }
    }
    let attrs = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error("检查预览文件", e))?;
    ensure!(
        attrs.file_type().is_file(),
        "只能预览普通文件，请勿选择目录、链接或设备"
    );
    // An idle live poll uses just one LSTAT. Do not repeatedly open the
    // file or fetch a partial final character while waiting for new bytes.
    if let Some(previous) = current.as_ref()
        && mode == "live"
        && !previous.more
        && previous.unchanged(&attrs)
    {
        return Ok(previous.response("", false));
    }
    let mut cursor = current
        .clone()
        .unwrap_or_else(|| Preview::new(path, mode, token));
    let mut file = file_request(sftp.open(path))
        .await
        .map_err(|e| file_error("打开预览文件", e))?;
    let result = timeout(SAVE_IDLE, async {
        // The handle can refer to a newer log than the one seen by LSTAT.
        let attrs = file
            .metadata()
            .await
            .map_err(|e| file_error("检查预览文件", e))?;
        cursor.read(&mut file, &attrs, start).await
    })
    .await;
    // Always close, including on decoding failures and timeouts, and only
    // advance the cursor after a successful read and a confirmed close.
    timeout(SAVE_IDLE, file.close())
        .await
        .map_err(|_| file_error("关闭预览文件", SftpError::Timeout))?
        .context("服务器未确认关闭预览文件")?;
    let (text, reset) = result.map_err(|_| file_error("读取预览文件", SftpError::Timeout))??;
    let response = cursor.response(&text, reset);
    *current = Some(cursor);
    Ok(response)
}

pub async fn run<F: Future<Output = Result<SftpSession>>>(
    sftp: SftpSession,
    mut rx: mpsc::Receiver<Value>,
    emit: impl Fn(Value) + Send + Sync + 'static,
    reopen: impl Fn() -> F,
) {
    let mut channel = Some(sftp);
    let mut preview_cursor = None;
    let mut cwd = String::from("/");
    let mut next = Some(json!({"op":"list", "path":"."}));
    while let Some(cmd) = next {
        let op = cmd["op"].as_str().unwrap_or_default();
        let result: Result<()> = async {
            let path = field(&cmd, "path")?;
            ensure!(!path.contains('\0'), "无效的路径");
            if channel.is_none() {
                channel = Some(reopen().await.context("无法重新建立 SFTP 通道")?);
            }
            let sftp = channel.as_ref().context("SFTP 通道不可用")?;
            if op == "tree" {
                let (names, partial) = tree(sftp, path).await?;
                emit(json!({"type":"tree","path":path,"names":names,"partial":partial}));
                return Ok(());
            }
            if op == "list" {
                let dir = if path == ".." { parent(&cwd) } else { path };
                ensure!(dir == "." || dir.starts_with('/'), "目录请输入绝对路径");
                cwd = list(sftp, dir, &emit).await?;
                return Ok(());
            }
            ensure!(path.starts_with('/'), "文件路径必须是绝对路径");
            match op {
                "preview" => emit(preview(sftp, &mut preview_cursor, path, &cmd).await?),
                "open" => {
                    let attrs = sftp.metadata(path).await?;
                    if attrs.file_type().is_dir() {
                        cwd = list(sftp, path, &emit).await?;
                    } else {
                        ensure!(attrs.file_type().is_file(), "只能编辑普通文件");
                        ensure!(attrs.size.unwrap_or_default() <= MAX_TEXT as u64,
                            "文件大于 2 MiB，请使用下载功能");
                        let real = sftp.canonicalize(path).await?;
                        let mut file = sftp.open(real.as_str()).await?;
                        let bytes = read_text(&mut file).await?;
                        file.close().await.context("关闭文件时服务器未确认句柄")?;
                        let txt = as_text(&bytes)?;
                        emit(json!({
                            "type":"editor","path":path,
                            "text":txt.strip_prefix(BOM).unwrap_or(txt),"token":version(&real, &bytes)
                        }));
                    }
                }
                "save" => {
                    let token = save(sftp, path, field(&cmd, "text")?, field(&cmd, "token")?).await?;
                    emit(json!({"type":"saved","path":path,"token":token}));
                }
                "move" | "rename" => {
                    let destination = if op == "move" {
                        move_destination(path, field(&cmd, "target")?)?
                    } else {
                        rename_destination(path, field(&cmd, "name")?)?
                    };
                    relocate(sftp, path, &destination).await?;
                    if let Some(suffix) = cwd.strip_prefix(path)
                        && (suffix.is_empty() || suffix.starts_with('/'))
                    {
                        cwd = format!("{destination}{suffix}");
                    }
                    if op == "move" {
                        emit(json!({"type":"moved","path":path,"target":cmd["target"],"destination":destination}));
                    } else {
                        emit(json!({"type":"renamed","path":path,"destination":destination}));
                    }
                }
                "createFile" | "mkdir" => {
                    create_remote(sftp, path, op == "mkdir").await?;
                    if op == "mkdir" && cmd["manualRefresh"] != true {
                        cwd = list(sftp, parent(path), &emit).await.context("目录已创建，刷新失败")?;
                    } else {
                        emit(json!({"type":"created","op":op,"path":path}));
                    }
                }
                "permissions" | "chmod" => emit(crate::permissions::handle(sftp, &cmd).await?),
                _ => bail!("未知的文件操作"),
            }
            Ok(())
        }.await;
        if let Err(err) = result {
            let unconfirmed = err.is::<UnconfirmedSave>()
                || err.is::<UnconfirmedMutation>()
                || err.is::<crate::permissions::Unconfirmed>();
            let denied = matches!(err.downcast_ref::<SftpError>(),
                Some(SftpError::Status(status)) if status.status_code == StatusCode::PermissionDenied)
                || err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
            let text = if denied && matches!(op, "list" | "open" | "tree" | "preview") {
                "权限不足，无法访问该文件或目录，请检查当前登录账号的读取和目录访问权限".to_owned()
            } else {
                format!("{err:#}")
            };
            let mut message = json!({
                "type":"fileError", "op":op, "path":cmd["path"],
                "unconfirmed":unconfirmed, "text":text
            });
            if op == "move" {
                message["target"] = cmd["target"].clone();
            } else if op == "preview" {
                message["mode"] = cmd["mode"].clone();
                message["token"] = cmd["token"].clone();
            }
            emit(message);
            // Quarantine the failed channel. Keep the current directory and
            // queued requests, and reopen lazily for the next operation.
            if (unconfirmed || crate::stream::retryable(&err))
                && let Some(old) = channel.take()
            {
                let _ = timeout(Duration::from_secs(1), old.close()).await;
            }
        }
        next = rx.recv().await;
    }
    if let Some(sftp) = channel {
        let _ = sftp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_preview(
        view: &mut Preview,
        bytes: &[u8],
        start: bool,
        mtime: u32,
    ) -> (String, bool) {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o100644);
        attrs.size = Some(bytes.len() as u64);
        attrs.mtime = Some(mtime);
        view.read(&mut std::io::Cursor::new(bytes), &attrs, start)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn live_preview_resumes_split_unicode_and_resets_only_after_rotation() {
        let mut view = Preview::new("/log", "live", 1);
        let full = "开头\r\n未换行".as_bytes();
        let cut = &full[..full.len() - 1];
        assert_eq!(
            read_preview(&mut view, cut, true, 1).await,
            ("开头\r\n未换".into(), false)
        );
        assert!(!view.more);
        assert_eq!(
            read_preview(&mut view, full, false, 1).await,
            ("行".into(), false)
        );
        assert_eq!(view.next as usize, full.len());
        let rotated = "轮转\r\n替换了";
        assert_eq!(rotated.len(), full.len());
        assert_eq!(
            read_preview(&mut view, rotated.as_bytes(), false, 2).await,
            (rotated.into(), true)
        );
        assert_eq!(
            read_preview(&mut view, b"", false, 2).await,
            (String::new(), true)
        );
        assert_eq!(view.next, 0);
        assert_eq!(
            read_preview(&mut view, b"first", false, 2).await,
            ("first".into(), false)
        );
    }

    #[tokio::test]
    async fn live_preview_batches_catch_up_without_replaying_old_lines() {
        let mut view = Preview::new("/log", "live", 2);
        let old = "日志\n".repeat(30);
        assert_eq!(
            read_preview(&mut view, old.as_bytes(), true, 1).await.0,
            "日志\n".repeat(20)
        );
        assert!(!view.more);
        let appended = format!("{old}{}end", "abc\n".repeat(201));
        let first = read_preview(&mut view, appended.as_bytes(), false, 2).await;
        assert_eq!(first, ("abc\n".repeat(200), false));
        assert!(view.more);
        assert_eq!(
            read_preview(&mut view, appended.as_bytes(), false, 2).await,
            ("abc\nend".into(), false)
        );
        assert!(!view.more);
        assert_eq!(view.next as usize, appended.len());
        assert_eq!(view.anchor.len(), 64);
    }

    #[test]
    fn moves_retain_the_basename_and_reject_ambiguous_paths() {
        assert_eq!(
            move_destination("/tmp/中文 名.txt", "/").unwrap(),
            "/中文 名.txt"
        );
        assert_eq!(move_destination("/tmp/a", "/tmp/ab").unwrap(), "/tmp/ab/a");
        for (path, target) in [
            ("/", "/tmp"),
            ("/bin", "/"),
            ("/tmp/a", "/tmp"),
            ("/tmp/a", "/tmp/a"),
            ("/tmp/a", "/tmp/a/sub"),
            ("tmp/a", "/dst"),
            ("/tmp/../a", "/dst"),
            ("/tmp/a/", "/dst"),
            ("/tmp/a", "dst"),
            ("/tmp/a", "/dst/.."),
            ("/tmp/a", "/dst/."),
            ("/tmp/a", "//dst"),
            ("/tmp/a", "/dst\0"),
        ] {
            assert!(
                move_destination(path, target).is_err(),
                "{path} -> {target}"
            );
        }
        let long = format!("/{}", "a".repeat(MAX_PATH_BYTES - 1));
        assert!(move_destination("/tmp/file", &long).is_err());
    }

    #[test]
    fn rename_stays_in_the_source_directory() {
        assert_eq!(
            rename_destination("/a/old", "新名字.md").unwrap(),
            "/a/新名字.md"
        );
        assert_eq!(rename_destination("/old", ".new").unwrap(), "/.new");
        for name in ["", ".", "..", "x/y", "/x", "../x", "x\0", "old"] {
            assert!(rename_destination("/a/old", name).is_err());
        }
        assert!(rename_destination("/", "new").is_err());
        assert!(rename_destination("/a/../old", "new").is_err());
    }

    #[test]
    fn names_are_not_paths() {
        assert_eq!(child("/", "中文 名称").unwrap(), "/中文 名称");
        assert_eq!(child("/tmp/", "a.txt").unwrap(), "/tmp/a.txt");
        for name in ["", ".", "..", "/etc", "a/b", "a\0b"] {
            assert!(child("/tmp", name).is_err());
        }
        assert_eq!(parent("/root"), "/");
        assert_eq!(parent("/a/b///"), "/a");
        assert_eq!(parent("/"), "/");
    }

    #[test]
    fn windows_names() {
        assert_eq!(download_name("/etc/config.json"), "config.json");
        assert_eq!(download_name("/etc/.bashrc"), ".bashrc");
        assert_eq!(download_name("/tmp/C:\\evil:ads"), "C__evil_ads");
        assert_eq!(download_name("/tmp/..."), "download");
        assert_eq!(download_name("/tmp/COM3.txt. "), "_COM3.txt");
        assert_eq!(download_name("/tmp/nuL "), "_nuL");
    }

    #[test]
    fn linux_modes() {
        assert_eq!(mode_string(0o100644), "-rw-r--r--");
        assert_eq!(mode_string(0o041777), "drwxrwxrwt");
        assert_eq!(mode_string(0o104755), "-rwsr-xr-x");
        assert_eq!(mode_string(0o120777), "lrwxrwxrwx");
    }

    #[test]
    fn editor_roundtrip_and_conflicts() {
        let source = "\u{feff}中文\r\nline2\r\n".as_bytes();
        let changed = edited_bytes(source, "改动\nline2\n").unwrap();
        assert_eq!(changed, "\u{feff}改动\r\nline2\r\n".as_bytes());
        assert_eq!(edited_bytes(source, "中文\nline2\n").unwrap(), source);
        assert_ne!(version("/a", source), version("/a", &changed));
        assert_ne!(version("/a", source), version("/b", source));
        assert!(as_text(&[0xff]).is_err());
        assert!(as_text(b"abc\0def").is_err());
        assert!(as_text(&vec![b'a'; MAX_TEXT + 1]).is_err());
    }

    #[test]
    fn download_names_are_portable_and_bounded() {
        let name = download_name(&format!("/{}.txt", "界".repeat(110)));
        assert!(name.len() <= 228 && name.ends_with(".txt"));
        assert_eq!(download_name(r"/folder/..\bad:name"), ".._bad_name");
        assert_eq!(download_name("/a/COM¹.txt"), "_COM¹.txt");
        assert_eq!(download_name("/a/CONOUT$.txt"), "_CONOUT$.txt");
        for path in ["", "/", "relative", "/a/../b", "/a//b", "/a/.", "/a\0b"] {
            assert!(!remote_path(path), "{path}");
        }
        assert!(remote_path("/目录/文件.txt"));
    }

    #[tokio::test]
    async fn batches_keep_order_roundtrip_and_never_merge_downloads() {
        let root = std::env::temp_dir().join(format!(
            "reefssh-batch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cmd = json!({"op":"download","downloadDir":root,
            "path":"/tmp/report","paths":["/tmp/report","/tmp/notes.txt","/tmp/report"]});
        let queue = prepare(&cmd).await.unwrap().unwrap();
        let mut restored: Queue =
            serde_json::from_slice(&serde_json::to_vec(&queue).unwrap()).unwrap();
        assert_eq!(restored.pending_len(), 2);
        assert_eq!(restored.count, 2);
        assert!(
            matches!(restored.pending.last(), Some((_, Job::Download {path,..})) if path=="/tmp/report")
        );
        restored.skip_current();
        assert_eq!(restored.skipped, 1);
        assert!(
            matches!(restored.pending.last(), Some((_, Job::Download {path,..})) if path=="/tmp/notes.txt")
        );
        assert!(restored.check_size(MAX_DEPTH + 1, 1, 1).is_err());
        assert!(restored.check_size(1, MAX_ENTRIES, 1).is_err());
        assert!(restored.check_size(1, 1, MAX_PENDING_BYTES).is_err());
        let one = create_download_dir(&root, "/tmp/report").await.unwrap();
        let two = create_download_dir(&root, "/tmp/report").await.unwrap();
        assert_eq!(one, root.join("report"));
        assert_eq!(two, root.join("report (1)"));
        fs::remove_dir(one).await.unwrap();
        fs::remove_dir(two).await.unwrap();
        fs::remove_dir(root).await.unwrap();
    }
}

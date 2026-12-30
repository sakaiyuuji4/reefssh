//! One SFTP worker per connection. All paths sent over SFTP use POSIX separators.
use crate::i18n::tr;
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
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncWriteExt},
    sync::mpsc,
    time::{Duration, timeout},
};

const MAX_TEXT: usize = 2 * 1024 * 1024;
const BOM: &str = "\u{feff}";

mod segment;
mod tail;
mod usage;
pub(crate) use segment::replace_remote;

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .with_context(|| crate::trf!("缺少字段 {name}", "Missing field {name}"))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

pub(crate) fn child(dir: &str, name: &str) -> Result<String> {
    ensure!(
        dir.starts_with('/') && valid_name(name),
        tr("无效的文件名", "Invalid file name")
    );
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

pub(crate) fn version(path: &str, bytes: &[u8]) -> String {
    let hash = Sha256::new()
        .chain_update(path.as_bytes())
        .chain_update([0])
        .chain_update(bytes)
        .finalize();
    format!("{hash:x}")
}

fn as_text(bytes: &[u8]) -> Result<&str> {
    ensure!(
        bytes.len() <= MAX_TEXT,
        tr(
            "文件大于 2 MiB，请使用下载功能",
            "This file exceeds 2 MiB. Download it to continue."
        )
    );
    crate::preview::check_bytes(bytes)?;
    let text = std::str::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(tr(
            "文件不是 UTF-8 文本，请使用下载功能",
            "This file is not UTF-8 text. Download it to continue."
        ))
    })?;
    ensure!(
        !crate::preview::has_controls(text),
        tr(
            "文件含控制字符，请使用预览",
            "This file contains control characters. Use Preview."
        )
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
    let mut reader = file.take(MAX_TEXT as u64 + 1);
    while reader.limit() > 0 {
        bytes.reserve(1);
        if timeout(SAVE_IDLE, reader.read_buf(&mut bytes)).await?? == 0 {
            break;
        }
    }
    as_text(&bytes)?;
    Ok(bytes)
}

// Apply directory budgets as READDIR replies arrive. A slow UI never
// receives a single unbounded script, even if the server has a huge /tmp.
const BROWSE_ENTRIES: usize = 50_000;
const BROWSE_BYTES: usize = 16 * 1024 * 1024;
const BATCH_ROWS: usize = 256;
const BATCH_BYTES: usize = 128 * 1024;
const TREE_ROWS: usize = 1600;
const TREE_BYTES: usize = 256 * 1024;

async fn tree(sftp: &SftpSession, path: &str) -> Result<(Vec<String>, bool, bool)> {
    ensure!(
        path.starts_with('/') && path.len() <= MAX_PATH_BYTES,
        tr("目录路径无效", "Invalid directory path")
    );
    let mut names = Vec::new();
    let mut bytes = 0;
    let mut omitted = false;
    let mut invalid_encoding = false;
    let complete = sftp
        .read_dir_batches(path, BROWSE_ENTRIES, BROWSE_BYTES, |entries| {
            for entry in entries {
                if !entry.file_type().is_dir() {
                    continue;
                }
                let name = entry.file_name();
                if !valid_name(&name) || name.len() + path.len() + 1 > MAX_PATH_BYTES {
                    invalid_encoding |= name.contains('\0');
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
    Ok((names, !complete || omitted, invalid_encoding))
}

async fn list(sftp: &SftpSession, dir: &str, emit: &impl Fn(Value)) -> Result<String> {
    let path = sftp
        .canonicalize(dir)
        .await
        .context(tr("找不到该目录", "Directory not found"))?;
    ensure!(
        path.starts_with('/') && path.len() <= MAX_PATH_BYTES,
        tr(
            "服务器未返回有效的绝对目录路径",
            "The server did not return a valid absolute directory path."
        )
    );
    let mut entries = Vec::with_capacity(BATCH_ROWS);
    let mut bytes = 0;
    let mut first = true;
    let mut omitted = false;
    let mut invalid_encoding = false;
    let mut send = |entries: &mut Vec<Value>, done: bool, partial: bool, invalid: bool| {
        let mut message = json!({
            "type": if done {"files"} else {"fileBatch"},
            "path":path, "first":first, "partial":partial, "invalidEncoding":invalid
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
                    invalid_encoding |= name.contains('\0');
                    omitted = true;
                    continue;
                }
                let cost = name.len() + 160;
                if entries.len() == BATCH_ROWS || bytes + cost > BATCH_BYTES {
                    send(&mut entries, false, false, false);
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
        .context(tr("无法读取目录", "Could not read the directory."))?;
    send(&mut entries, true, !complete || omitted, invalid_encoding);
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
        f.write_str(tr("保存结果未知，请先复制草稿，再重新打开核对远程文件", "Save not confirmed. Copy your draft, then reopen the remote file and check its contents."))
    }
}

async fn save(
    session: &crate::connection::Session,
    sftp: &SftpSession,
    path: &str,
    cmd: &Value,
) -> Result<Value> {
    let text = field(cmd, "text")?;
    let token = field(cmd, "token")?;
    let as_copy = cmd["asCopy"] == true;
    let block_edit = cmd.get("blockEdit");
    ensure!(
        block_edit.is_none_or(Value::is_u64),
        tr("无效的分块编辑编号", "Invalid block edit ID.")
    );
    ensure!(
        text.len() <= MAX_TEXT,
        tr(
            "内容超过 2 MiB，无法在此保存",
            "Content over 2 MiB cannot be saved in the editor."
        )
    );
    let real = file_request(sftp.canonicalize(path))
        .await
        .context(tr("文件已移动或删除", "The file was moved or deleted."))?;
    let mut file = file_request(sftp.open(real.as_str())).await?;
    let attrs = file_request(file.metadata()).await?;
    ensure!(
        attrs.file_type().is_file(),
        tr("只能编辑普通文件", "Only regular files can be edited.")
    );
    let original = segment::read_document(&mut file, attrs.size).await?;
    timeout(SAVE_IDLE, file.close()).await??;
    // A card was loaded by its configured path (possibly a sites-enabled
    // symlink). Only the version key differs; publish to the verified target.
    let version_path = if block_edit.is_some() { path } else { &real };
    ensure!(
        version(version_path, &original) == token && attrs.size == Some(original.len() as u64),
        tr(
            "远程文件已改变，未覆盖。请先复制编辑内容，重新打开文件后再合并",
            "The remote file changed and was not overwritten. Copy your edits, then reopen the file and merge your changes."
        )
    );
    let normalized;
    let data = if block_edit.is_some() {
        // The card editor already spliced the complete source. Normalizing
        // the entire file here would change unrelated lines and the BOM.
        as_text(text.as_bytes())?;
        text.as_bytes()
    } else {
        normalized = edited_bytes(&original, text)?;
        normalized.as_slice()
    };
    if as_copy || data != original {
        let expected = Sha256::digest(&original).into();
        ensure!(
            file_request(sftp.canonicalize(path)).await? == real,
            tr(
                "保存冲突，文件路径已改变",
                "Save conflict. The file path changed."
            )
        );
        let mut source = data;
        if let segment::Published::Copy(copy) =
            segment::save_document(session, sftp, &real, &expected, &mut source, as_copy).await?
        {
            return Ok(
                json!({"type":"savedCopy","op":"save","path":path,"token":token,"copyPath":copy}),
            );
        }
    }
    let confirmed: Result<()> = async {
        let check = tr(
            "保存冲突，原路径下的内容已改变",
            "Save conflict. The contents at the original path changed.",
        );
        ensure!(file_request(sftp.canonicalize(path)).await? == real, check);
        let mut current = file_request(sftp.open(path)).await?;
        ensure!(
            segment::read_document(&mut current, Some(data.len() as u64)).await? == data,
            check
        );
        timeout(SAVE_IDLE, current.close()).await??;
        ensure!(file_request(sftp.canonicalize(path)).await? == real, check);
        Ok(())
    }
    .await;
    confirmed.context(UnconfirmedSave)?;
    Ok(json!({"type":"saved","path":path,"token":version(version_path, data)}))
}

// Jobs carry a source path and a destination *directory*. Local upload
// sources are supplied exclusively by the native picker. Download targets
// are taken from the user's local settings by the hub, never from SFTP.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Job {
    Download {
        path: String,
        dir: PathBuf,
    },
    Upload {
        path: PathBuf,
        dir: String,
        #[serde(default)]
        source: UploadSource,
    },
}

mod upload_source;
pub(crate) use upload_source::UploadSource;

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 128;
const MAX_PATH_BYTES: usize = 16_384;
const MAX_PENDING_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Queue {
    pending: Vec<(usize, Job)>,
    // Every expansion pushes one contiguous tail. Its generation is the
    // monotonically increasing number of entries discovered so far.
    #[serde(skip)]
    generations: Vec<usize>,
    pending_bytes: usize,
    #[serde(default)]
    local_root: Option<PathBuf>,
    pub destination: String,
    pub count: usize,
    pub skipped: usize,
    pub folders: usize,
}

// Between checkpoints the traversal can only pop from the tail, then
// append newly discovered jobs. Never rewrite the common prefix.
#[derive(Serialize, Deserialize)]
pub(crate) struct QueueDelta {
    prefix: usize,
    tail: Vec<(usize, Job)>,
    pub count: usize,
    pub folders: usize,
    pub skipped: usize,
}

impl QueueDelta {
    pub fn remaining(&self) -> usize {
        self.prefix + self.tail.len()
    }
}

pub(crate) fn remote_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && path
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(valid_name))
}

fn move_destination(path: &str, target: &str) -> Result<String> {
    ensure!(
        path != "/",
        tr("不能移动根目录", "Cannot move the root directory.")
    );
    ensure!(
        remote_path(path),
        tr(
            "源路径必须是规范的绝对路径",
            "Use a normalized absolute source path."
        )
    );
    ensure!(
        target == "/" || remote_path(target),
        tr(
            "目标目录必须是规范的绝对路径",
            "Use a normalized absolute destination path."
        )
    );
    ensure!(
        target != parent(path),
        tr(
            "源项目已在同一目录中",
            "This item is already in that directory."
        )
    );
    ensure!(
        target != path
            && !target
                .strip_prefix(path)
                .is_some_and(|suffix| suffix.starts_with('/')),
        tr(
            "不能移动到自身或其子目录",
            "Cannot move a folder into itself or a subfolder."
        )
    );
    let name = path
        .rsplit('/')
        .next()
        .context(tr("无效的源文件名", "Invalid source file name"))?;
    let destination = child(target, name)?;
    ensure!(
        destination.len() <= MAX_PATH_BYTES,
        tr("移动后的路径过长", "The destination path is too long.")
    );
    Ok(destination)
}

fn rename_destination(path: &str, name: &str) -> Result<String> {
    ensure!(
        path != "/",
        tr("不能重命名根目录", "Cannot rename the root directory.")
    );
    ensure!(
        remote_path(path),
        tr(
            "源路径必须是规范的绝对路径",
            "Use a normalized absolute source path."
        )
    );
    ensure!(
        valid_name(name),
        tr("新名称必须是单个有效的文件名", "Enter one valid file name.")
    );
    let destination = child(parent(path), name)?;
    ensure!(
        destination != path,
        tr("新名称不能与原名称相同", "Enter a different name.")
    );
    ensure!(
        destination.len() <= MAX_PATH_BYTES,
        tr("重命名后的路径过长", "The new path is too long.")
    );
    Ok(destination)
}

#[derive(Debug, Clone, Copy)]
enum FileAction {
    Move,
    CheckDirectory,
    CheckConflict,
    CreateDirectory,
    CreateFile,
    VerifyCreated,
    Rename,
    CheckSource,
    VerifyDestination,
    VerifySource,
    CheckPreview,
    OpenPreview,
    ClosePreview,
    ReadPreview,
}

impl std::fmt::Display for FileAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Move => tr("移动", "Move"),
            Self::CheckDirectory => tr("检查目录", "Directory check"),
            Self::CheckConflict => tr("检查目标冲突", "Destination check"),
            Self::CreateDirectory => tr("新建文件夹", "Folder creation"),
            Self::CreateFile => tr("新建文件", "File creation"),
            Self::VerifyCreated => tr("核对新建项目", "New item verification"),
            Self::Rename => tr("重命名", "Rename"),
            Self::CheckSource => tr("检查源项目", "Source check"),
            Self::VerifyDestination => tr("核对目标项目", "Destination verification"),
            Self::VerifySource => tr("核对源路径", "Source path verification"),
            Self::CheckPreview => tr("检查预览文件", "Preview file check"),
            Self::OpenPreview => tr("打开预览文件", "Opening preview"),
            Self::ClosePreview => tr("关闭预览文件", "Closing preview"),
            Self::ReadPreview => tr("读取预览文件", "Reading preview"),
        })
    }
}

#[derive(Debug)]
struct UnconfirmedMutation(FileAction);

impl std::fmt::Display for UnconfirmedMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::trf!(
            "{}结果未知，请先刷新相关目录核对，勿重复操作",
            "{} not confirmed. Refresh and check the affected folders before trying again.",
            self.0
        ))
    }
}

async fn file_request<T>(
    request: impl Future<Output = Result<T, SftpError>>,
) -> Result<T, SftpError> {
    timeout(SAVE_IDLE, request)
        .await
        .unwrap_or(Err(SftpError::Timeout))
}

// Multiple reads in flight on one handle, yielded in file order. A server
// may return fewer bytes than requested even before EOF.
fn read_blocks<'a>(
    file: &'a RemoteFile,
    range: std::ops::Range<u64>,
    block: usize,
    window: usize,
    early_eof: &'static str,
) -> impl iced::futures::Stream<Item = Result<Vec<u8>>> + 'a {
    use iced::futures::{StreamExt, stream};
    let end = range.end;
    stream::iter(range.step_by(block))
        .map(move |start| async move {
            let len = (end - start).min(block as u64) as usize;
            let mut bytes = file_request(file.read_at(start, len)).await?;
            let short_read = || std::io::Error::new(std::io::ErrorKind::UnexpectedEof, early_eof);
            while bytes.len() < len {
                ensure!(!bytes.is_empty(), short_read());
                let at = start + bytes.len() as u64;
                let more = file_request(file.read_at(at, len - bytes.len())).await?;
                ensure!(!more.is_empty(), short_read());
                bytes.extend_from_slice(&more);
            }
            Ok(bytes)
        })
        .buffered(window)
}

fn file_error(action: FileAction, error: SftpError) -> anyhow::Error {
    let reason = match &error {
        SftpError::Timeout => tr(
            "等待服务器确认超时",
            "Timed out waiting for server confirmation.",
        ),
        SftpError::Status(status) => match status.status_code {
            StatusCode::PermissionDenied => tr(
                "权限不足，请检查相关目录的访问与写入权限",
                "Permission denied. Check access and write permissions for the affected directories.",
            ),
            StatusCode::NoSuchFile => tr(
                "文件或目录不存在，请刷新后重试",
                "File or directory not found. Refresh and try again.",
            ),
            StatusCode::OpUnsupported => tr(
                "服务器不支持此操作",
                "The server does not support this operation.",
            ),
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
                    tr(
                        "服务器不支持跨文件系统移动，请选择同一文件系统内的目录",
                        "The server cannot move items across file systems. Choose a directory on the same file system.",
                    )
                } else if detail.contains("file exists") || detail.contains("already exists") {
                    tr(
                        "目标目录已有同名项目，不会覆盖",
                        "A file or folder with this name already exists. Nothing was overwritten.",
                    )
                } else if matches!(action, FileAction::Move) {
                    tr(
                        "请检查目录权限、同名冲突或是否跨文件系统",
                        "Check directory permissions, name conflicts and file system boundaries.",
                    )
                } else {
                    tr(
                        "请检查目录权限、名称和同名冲突",
                        "Check directory permissions and look for an invalid or duplicate name.",
                    )
                }
            }
            _ => tr(
                "服务器未能完成请求",
                "The server could not complete the request.",
            ),
        },
        _ => tr("请检查 SFTP 连接", "Check your SFTP connection."),
    };
    anyhow::Error::new(error).context(crate::trf!(
        "{action}失败，{reason}",
        "{action} failed. {reason}"
    ))
}

async fn mutate<T>(
    action: FileAction,
    request: impl Future<Output = Result<T, SftpError>>,
) -> Result<T> {
    file_request(request).await.map_err(|err| {
        let rejected = matches!(&err, SftpError::Status(s) if matches!(s.status_code,
            StatusCode::PermissionDenied | StatusCode::NoSuchFile | StatusCode::OpUnsupported | StatusCode::Failure));
        let error = file_error(action, err);
        if rejected { error } else { error.context(UnconfirmedMutation(action)) }
    })
}

pub(crate) async fn require_directory(sftp: &SftpSession, dir: &str) -> Result<()> {
    let real = file_request(sftp.canonicalize(dir))
        .await
        .map_err(|e| file_error(FileAction::CheckDirectory, e))?;
    ensure!(
        real == dir,
        tr(
            "目录路径经过符号链接或已改变，请打开真实目录后重试",
            "The directory path contains a symlink or has changed. Open the actual directory and try again."
        )
    );
    let folder = file_request(sftp.symlink_metadata(dir))
        .await
        .map_err(|e| file_error(FileAction::CheckDirectory, e))?;
    ensure!(
        folder.file_type().is_dir(),
        tr(
            "所选位置必须是文件夹",
            "Select a folder as the destination."
        )
    );
    Ok(())
}

async fn require_absent(sftp: &SftpSession, destination: &str) -> Result<()> {
    match file_request(sftp.symlink_metadata(destination)).await {
        Ok(_) => bail!(tr(
            "目标目录已有同名项目，不会覆盖",
            "A file or folder with this name already exists. Nothing was overwritten."
        )),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(()),
        Err(e) => Err(file_error(FileAction::CheckConflict, e)),
    }
}

async fn create_remote(sftp: &SftpSession, path: &str, directory: bool) -> Result<()> {
    ensure!(
        remote_path(path),
        tr(
            "新建项目必须使用规范的绝对路径",
            "Use a normalized absolute path for the new item."
        )
    );
    require_directory(sftp, parent(path)).await?;
    require_absent(sftp, path).await?;
    let action = if directory {
        FileAction::CreateDirectory
    } else {
        FileAction::CreateFile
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
            .context(tr("等待关闭文件超时", "Timed out closing the file."))
            .and_then(|r| {
                r.context(tr(
                    "服务器未确认关闭新文件",
                    "The server did not confirm closing the new file.",
                ))
            })
            .context(UnconfirmedMutation(action))?;
    }
    let attrs = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error(FileAction::VerifyCreated, e))
        .context(UnconfirmedMutation(action))?;
    let verified = if directory {
        attrs.file_type().is_dir()
    } else {
        attrs.file_type().is_file() && attrs.size == Some(0)
    };
    if !verified {
        return Err(
            anyhow::anyhow!(tr("新建项目已变化", "The new item changed."))
                .context(UnconfirmedMutation(action)),
        );
    }
    Ok(())
}

async fn relocate(sftp: &SftpSession, path: &str, destination: &str) -> Result<()> {
    let target = parent(destination);
    let action = if target == parent(path) {
        FileAction::Rename
    } else {
        FileAction::Move
    };
    // Canonicalize the containing directories only. LSTAT and RENAME operate
    // on the link itself, including a dangling link, never its referent.
    require_directory(sftp, parent(path)).await?;
    if target != parent(path) {
        require_directory(sftp, target).await?;
    }
    let source = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error(FileAction::CheckSource, e))?;
    let kind = source.file_type();
    ensure!(
        !kind.is_other(),
        tr(
            "只支持普通文件、目录或符号链接",
            "Only regular files, directories and symbolic links are supported."
        )
    );
    require_absent(sftp, destination).await?;

    // SFTP v3 RENAME rejects existing names. Never use the overwriting
    // posix-rename extension or fall back to copying and unlinking.
    mutate(action, sftp.rename(path, destination)).await?;
    let verify: Result<()> = async {
        let moved = file_request(sftp.symlink_metadata(destination))
            .await
            .map_err(|e| file_error(FileAction::VerifyDestination, e))?;
        ensure!(
            moved.file_type() == kind,
            tr(
                "目标项目类型已变化",
                "The item type at the destination changed."
            )
        );
        match file_request(sftp.symlink_metadata(path)).await {
            Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                Ok(())
            }
            Err(e) => Err(file_error(FileAction::VerifySource, e)),
            Ok(_) => bail!(tr(
                "源路径仍存在项目",
                "An item still exists at the source path."
            )),
        }
    }
    .await;
    verify.context(UnconfirmedMutation(action))
}

fn local_name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| valid_name(name))
        .context(tr(
            "请选择有效的 UTF-8 文件或文件夹名称",
            "Choose a valid UTF-8 file or folder name.",
        ))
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
async fn create_download_dir(
    parent: &Path,
    name: &str,
    paused: impl Fn() -> bool,
) -> Result<PathBuf> {
    let clean = download_name(name);
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    builder.mode(0o700);
    for index in 0..=10_000 {
        ensure!(!paused(), tr("已暂停", "Paused"));
        let target = if index == 0 {
            parent.join(&clean)
        } else {
            parent.join(format!("{clean} ({index})"))
        };
        match builder.create(&target).await {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e)
                    .context(tr("无法创建本地文件夹", "Could not create a local folder."));
            }
        }
    }
    bail!(tr(
        "下载目录下的同名文件夹过多",
        "Too many folders with this name in the download directory."
    ))
}

impl Job {
    fn path_bytes(&self) -> Result<usize> {
        let (local, remote) = match self {
            Self::Download { path, dir } => (dir, path),
            Self::Upload { path, dir, .. } => (path, dir),
        };
        let bytes = local
            .to_str()
            .context(tr(
                "本地路径不是有效 UTF-8",
                "The local path is not valid UTF-8.",
            ))?
            .len();
        ensure!(
            local.is_absolute() && bytes <= MAX_PATH_BYTES,
            tr("本地路径无效或过长", "Invalid or overly long local path.")
        );
        ensure!(
            remote == "/" || remote_path(remote),
            tr("远程路径无效或过长", "Invalid or overly long remote path.")
        );
        Ok(bytes + remote.len())
    }

    // Active slots are restored independently of Queue::next. Recheck both
    // fresh and restored jobs immediately before opening either endpoint.
    pub async fn validate_parent(&self) -> Result<()> {
        self.path_bytes()?;
        let dir = match self {
            Self::Download { path, dir } => {
                ensure!(
                    remote_path(path),
                    tr("下载路径无效", "Invalid download path")
                );
                dir.as_path()
            }
            Self::Upload { path, .. } => {
                local_name(path)?;
                path.parent()
                    .context(tr("上传源路径无效", "Invalid upload source path"))?
            }
        };
        let attrs = fs::symlink_metadata(dir).await.context(tr(
            "本地父目录已不可用",
            "The local parent directory is no longer available.",
        ))?;
        ensure!(
            attrs.is_dir() && !local_link(&attrs) && fs::canonicalize(dir).await? == dir,
            tr(
                "本地父目录已改变，请核对后重新添加任务",
                "The local parent directory changed. Check it and add the transfer again."
            )
        );
        Ok(())
    }
}

impl Queue {
    fn new(destination: String) -> Self {
        Self {
            pending: Vec::new(),
            generations: Vec::new(),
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
            crate::trf!(
                "文件夹层级超过 {MAX_DEPTH} 层，请分批传输",
                "The folder tree exceeds {MAX_DEPTH} levels. Transfer it in smaller batches."
            )
        );
        ensure!(
            self.count.saturating_add(count) <= MAX_ENTRIES,
            crate::trf!(
                "单批传输不能超过 {MAX_ENTRIES} 项，请分批传输",
                "The limit is {MAX_ENTRIES} items per batch. Split the transfer."
            )
        );
        ensure!(
            self.pending_bytes.saturating_add(bytes) <= MAX_PENDING_BYTES,
            tr(
                "待处理路径过多，请分批传输",
                "Too many pending paths. Split the transfer."
            )
        );
        Ok(())
    }

    fn push_root(&mut self, job: Job) -> Result<()> {
        let bytes = job.path_bytes()?;
        self.check_size(0, 1, bytes)?;
        self.pending.push((0, job));
        self.generations.push(0);
        self.pending_bytes += bytes;
        self.count += 1;
        Ok(())
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn delta(&self, since: usize, space: u64) -> Option<QueueDelta> {
        let prefix = self
            .generations
            .partition_point(|generation| *generation <= since);
        let tail = &self.pending[prefix..];
        // Allow for JSON escaping and the upload identity without first
        // serializing or cloning a tail that would exceed the file budget.
        let mut bound = 256;
        for (_, job) in tail {
            bound += 512 + job.path_bytes().ok()? as u64 * 6;
            if bound > space {
                return None;
            }
        }
        (bound <= space).then(|| QueueDelta {
            prefix,
            tail: tail.to_vec(),
            count: self.count,
            folders: self.folders,
            skipped: self.skipped,
        })
    }

    // Replay only while loading. validate_restored checks all paths, slot
    // counts and the final byte budget before the queue can run.
    pub fn replay(&mut self, delta: QueueDelta) -> Result<()> {
        ensure!(
            delta.prefix <= self.pending.len()
                && delta.count <= MAX_ENTRIES
                && delta.count >= self.count
                && delta.tail.len() <= delta.count - self.count
                && delta.remaining() <= delta.count
                && delta.folders > self.folders
                && delta.folders <= delta.count
                && delta.skipped >= self.skipped
                && delta.skipped <= delta.count,
            tr("传输记录的增量无效", "Invalid transfer queue update")
        );
        self.pending.truncate(delta.prefix);
        self.pending.extend(delta.tail);
        self.count = delta.count;
        self.folders = delta.folders;
        self.skipped = delta.skipped;
        Ok(())
    }

    // Only the tail is consumed between directory expansions. The saved
    // cursor may shorten a snapshot, never extend it or change its root.
    pub fn apply_cursor(&mut self, remaining: usize, skipped: usize, folders: usize) -> Result<()> {
        ensure!(
            folders == self.folders && skipped >= self.skipped && remaining <= self.pending.len(),
            tr("传输队列游标无效", "Invalid transfer queue position")
        );
        self.pending.truncate(remaining);
        self.generations.truncate(remaining);
        self.skipped = skipped;
        Ok(())
    }

    pub fn validate_restored<'a>(
        &mut self,
        direction: &str,
        finished: usize,
        active: impl Iterator<Item = &'a Job>,
        data_dir: &Path,
    ) -> Result<()> {
        ensure!(
            self.count <= MAX_ENTRIES
                && self.folders <= self.count
                && self.skipped <= self.count
                && finished <= self.count
                && self.pending.len() <= self.count,
            tr("传输记录计数无效", "Invalid transfer record count")
        );
        let download = match direction {
            "download" => true,
            "upload" => false,
            _ => bail!(tr("传输方向无效", "Invalid transfer direction")),
        };
        let internal = if download {
            let selected = Path::new(&self.destination);
            crate::store::check_download_path(selected, data_dir)?;
            // Older manifests stored only the display path.
            if self.local_root.is_none() {
                self.local_root = Some(std::fs::canonicalize(selected)?);
            }
            if let Some(root) = &self.local_root {
                crate::store::check_download_path(root, data_dir)?;
            }
            Some(data_dir.canonicalize()?)
        } else {
            ensure!(
                self.local_root.is_none()
                    && (self.destination == "/" || remote_path(&self.destination)),
                tr("上传目录无效", "Invalid upload directory")
            );
            None
        };
        let validate = |job: &Job| -> Result<usize> {
            let bytes = job.path_bytes()?;
            let local = match job {
                Job::Download { path, dir } if download => {
                    let root = self
                        .local_root
                        .as_ref()
                        .context(tr("下载目录丢失", "Download directory missing"))?;
                    ensure!(
                        root.is_absolute() && dir.starts_with(root) && remote_path(path),
                        tr(
                            "下载任务越出原目录",
                            "The download would leave its original directory."
                        )
                    );
                    // Each job must still resolve to its canonical path on
                    // use. Compare the stored child path as well, since its
                    // root can be an ancestor of the application directory.
                    ensure!(
                        dir == root
                            || internal
                                .as_ref()
                                .is_some_and(|data| crate::store::outside_data_dir(dir, data)),
                        tr(
                            "下载目标位于应用数据目录内",
                            "The download target is inside the application data directory."
                        )
                    );
                    dir
                }
                Job::Upload { path, dir, source } if !download => {
                    source.validate()?;
                    local_name(path)?;
                    ensure!(
                        self.destination == "/"
                            || dir == &self.destination
                            || dir
                                .strip_prefix(self.destination.as_str())
                                .is_some_and(|rest| rest.starts_with('/')),
                        tr(
                            "上传任务越出目标目录",
                            "The upload would leave its destination directory."
                        )
                    );
                    path
                }
                _ => bail!(tr(
                    "传输项与批次方向不符",
                    "A transfer item has the wrong direction for this batch."
                )),
            };
            ensure!(
                !local.components().any(|part| matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )) && !local.to_string_lossy().contains('\0'),
                tr("本地路径无效", "Invalid local path")
            );
            Ok(bytes)
        };
        let mut bytes = 0;
        for (depth, job) in &self.pending {
            ensure!(
                *depth <= MAX_DEPTH,
                tr("传输层级无效", "Invalid transfer depth")
            );
            bytes += validate(job)?;
            ensure!(
                bytes <= MAX_PENDING_BYTES,
                tr("待处理路径过多", "Too many pending paths")
            );
        }
        let mut known = self.folders + self.skipped + finished + self.pending.len();
        for job in active {
            validate(job)?;
            if let Job::Upload { source, .. } = job {
                source.require_kind(false)?;
            }
            known += 1;
        }
        ensure!(
            known == self.count,
            tr(
                "传输记录与队列不一致",
                "The transfer record does not match the queue."
            )
        );
        self.pending_bytes = bytes;
        self.generations.resize(self.pending.len(), 0);
        Ok(())
    }
    pub fn label(&self) -> String {
        let first = match self.pending.last().map(|p| &p.1) {
            Some(Job::Download { path, .. }) => path.rsplit('/').next(),
            Some(Job::Upload { path, .. }) => path.file_name().and_then(|p| p.to_str()),
            None => None,
        }
        .unwrap_or(tr("传输", "Transfer"));
        if self.count > 1 {
            crate::trf!("{first} 等 {} 项", "{first} · {} items", self.count)
        } else {
            first.to_owned()
        }
    }

    fn pop(&mut self) {
        if let Some((_, job)) = self.pending.pop() {
            self.generations.pop();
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
            ensure!(!paused(), tr("已暂停", "Paused"));
            job.path_bytes()?;
            self.check_size(depth, 0, 0)?;
            let mut children = Vec::new();
            let mut bytes = 0usize;
            let mut skipped = 0usize;
            match &job {
                Job::Download { path, dir } => {
                    ensure!(
                        remote_path(path),
                        tr("下载路径无效", "Invalid download path")
                    );
                    ensure!(
                        fs::canonicalize(dir).await? == *dir,
                        tr(
                            "本地下载目录已改变",
                            "The local download directory changed."
                        )
                    );
                    let attrs = sftp
                        .symlink_metadata(path.as_str())
                        .await
                        .with_context(|| {
                            crate::trf!(
                                "无法读取 {path} 的属性",
                                "Could not read attributes for {path}"
                            )
                        })?;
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
                                    ensure!(!paused(), tr("已暂停", "Paused"));
                                    let name = entry.file_name();
                                    ensure!(!name.contains('\0'), tr(
                                        "目录含非 UTF-8 文件名，无法安全下载",
                                        "Folder contains a non-UTF-8 name and cannot be downloaded safely."
                                    ));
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
                                        tr("路径过长", "Path too long")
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
                        .with_context(|| {
                            crate::trf!(
                                "无法读取远程目录 {path}",
                                "Could not read remote directory {path}"
                            )
                        })?;
                    accepted?;
                    ensure!(
                        complete,
                        tr(
                            "远程目录过大，请分批下载",
                            "The remote directory is too large. Download it in smaller batches."
                        )
                    );
                    drop(names);
                    before_create().await?;
                    // A large remote listing and its checkpoint can take a
                    // while. Recheck the local parent before creating anything.
                    job.validate_parent().await?;
                    let target = create_download_dir(dir, path, &paused).await?;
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
                Job::Upload { path, dir, source } => {
                    job.validate_parent().await?;
                    source.verify_path(path).await?;
                    if source.is_file() {
                        self.pop();
                        return Ok(Some(job));
                    }
                    let target = child(dir, local_name(path)?)?;
                    ensure!(
                        remote_path(&target),
                        tr(
                            "远程文件夹路径无效或过长",
                            "Invalid or overly long remote folder path."
                        )
                    );
                    let mut entries = fs::read_dir(path)
                        .await
                        .context(tr("无法读取本地文件夹", "Could not read the local folder."))?;
                    while let Some(entry) = entries.next_entry().await? {
                        ensure!(!paused(), tr("已暂停", "Paused"));
                        let from = entry.path();
                        if local_name(&from).is_err() {
                            skipped += 1;
                            self.check_size(depth, children.len() + skipped, bytes)?;
                            continue;
                        }
                        let Some(source) = UploadSource::capture(&from).await? else {
                            skipped += 1;
                            self.check_size(depth, children.len() + skipped, bytes)?;
                            continue;
                        };
                        let child_job = Job::Upload {
                            path: from,
                            dir: target.clone(),
                            source,
                        };
                        bytes += child_job.path_bytes()?;
                        self.check_size(depth + 1, children.len() + skipped + 1, bytes)?;
                        children.push(child_job);
                    }
                    // Stop if the directory changed while enumerating names.
                    job.validate_parent().await?;
                    source.verify_path(path).await?;
                    before_create().await?;
                    require_directory(sftp, dir).await?;
                    ensure!(!paused(), tr("已暂停", "Paused"));
                    if let Err(e) = sftp.create_dir(target.as_str()).await {
                        // A lost reply can mean that MKDIR actually succeeded.
                        // Do not retry it automatically or merge existing trees.
                        bail!(crate::trf!(
                            "无法确认创建 {target}，请核对目标目录及权限后再重试 · {e}",
                            "Could not confirm creation of {target}. Check the destination and its permissions before trying again. {e}"
                        ));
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
            self.generations.resize(self.pending.len(), self.count);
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
            ensure!(
                dir.is_absolute(),
                tr("请选择本地下载目录", "Select a local download directory.")
            );
            let mut queue = Queue::new(destination.to_owned());
            let paths = match cmd.get("paths") {
                None => std::slice::from_ref(&cmd["path"]),
                Some(v) => v
                    .as_array()
                    .context(tr("下载列表无效", "Invalid download list"))?
                    .as_slice(),
            };
            ensure!(
                !paths.is_empty() && paths.len() <= MAX_ENTRIES,
                tr("下载列表为空或过大", "Download list empty or too large")
            );
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(dir).await.context(tr(
                "无法创建下载目录，请在设置中重新选择",
                "Could not create the download directory. Choose another one in Settings.",
            ))?;
            let dir = fs::canonicalize(dir).await.context(tr(
                "无法访问下载目录",
                "Could not access the download directory.",
            ))?;
            queue.local_root = Some(dir.clone());
            ensure!(
                fs::metadata(&dir).await?.is_dir(),
                tr(
                    "下载位置不是文件夹",
                    "The download location is not a folder."
                )
            );
            let mut seen = HashSet::new();
            for (index, v) in paths.iter().enumerate() {
                if index % 512 == 511 {
                    tokio::task::yield_now().await;
                }
                let source = v
                    .as_str()
                    .context(tr("下载路径无效", "Invalid download path"))?;
                ensure!(
                    remote_path(source),
                    tr("下载路径无效", "Invalid download path")
                );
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
            ensure!(
                path == "/" || remote_path(path),
                tr("上传目录无效", "Invalid upload directory")
            );
            let folders = cmd["folders"] == true;
            #[cfg(test)]
            let selection = crate::integration_tests::pick_upload_fixture(cmd, folders);
            #[cfg(not(test))]
            let selection = tokio::task::spawn_blocking(move || {
                let dialog = rfd::FileDialog::new();
                if folders {
                    dialog
                        .set_title(tr("选择要上传的文件夹", "Choose folders to upload"))
                        .pick_folders()
                } else {
                    dialog
                        .set_title(tr("选择要上传的文件", "Choose files to upload"))
                        .pick_files()
                }
            })
            .await?;
            let Some(paths) = selection.filter(|v| !v.is_empty()) else {
                return Ok(None);
            };
            ensure!(
                paths.len() <= MAX_ENTRIES,
                crate::trf!(
                    "单批上传不能超过 {MAX_ENTRIES} 项",
                    "Upload up to {MAX_ENTRIES} items per batch."
                )
            );
            let mut queue = Queue::new(path.to_owned());
            // Multi-select normally returns siblings. Canonicalize their
            // parent once per group, then recheck it again at transfer time.
            let mut cached_parent: Option<(PathBuf, PathBuf)> = None;
            for (index, local) in paths.into_iter().enumerate() {
                if index % 512 == 511 {
                    tokio::task::yield_now().await;
                }
                ensure!(
                    local.is_absolute(),
                    tr("上传路径无效", "Invalid upload path")
                );
                let parent = local.parent().context(tr(
                    "不可上传文件系统根目录",
                    "Cannot upload a file system root.",
                ))?;
                let canonical = match &cached_parent {
                    Some((previous, canonical)) if previous == parent => canonical,
                    _ => {
                        &cached_parent
                            .insert((parent.to_owned(), fs::canonicalize(parent).await?))
                            .1
                    }
                };
                let source = canonical.join(local_name(&local)?);
                let selected = UploadSource::selection(&source, folders).await?;
                queue.push_root(Job::Upload {
                    path: source,
                    dir: path.to_owned(),
                    source: selected,
                })?;
            }
            queue
        }
        _ => bail!(tr("无效的传输类型", "Invalid transfer type")),
    };
    queue.pending.reverse();
    Ok(Some(queue))
}

// A live append is a byte window, independent of the number of newlines.
// Include the rotation check in the same read as the first new bytes.
const LIVE_WINDOW: usize = 256 * 1024;

trait PreviewSource: AsyncRead + AsyncSeek + Unpin {
    async fn live_bytes(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>>;
}

impl PreviewSource for RemoteFile {
    async fn live_bytes(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>> {
        use iced::futures::StreamExt;
        let mut data = Vec::with_capacity((range.end - range.start) as usize);
        let chunks = read_blocks(
            self,
            range,
            32 * 1024,
            4,
            tr(
                "读取时日志已变短，请刷新",
                "Log shortened during read. Refresh to retry.",
            ),
        );
        tokio::pin!(chunks);
        while let Some(chunk) = chunks.next().await {
            data.extend_from_slice(&chunk?);
        }
        Ok(data)
    }
}

// A preview is a cursor, not an open SFTP handle. Static pages keep the
// original byte boundary. Live pages remember at most the last 64 bytes to
// distinguish an append from a rotation between reads.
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
    verify_anchor: bool,
    rotation_misses: u8,
    lines: segment::Lines,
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
            verify_anchor: false,
            rotation_misses: 0,
            lines: Default::default(),
        }
    }

    fn response(&self, text: String, reset: bool) -> Value {
        let offset = if self.mode == "tail" {
            self.next
        } else {
            self.next.saturating_sub(text.len() as u64)
        };
        let mut response = json!({
            "type":"preview", "path":self.path, "mode":self.mode, "token":self.token,
            "offset":offset, "editable":self.mode != "live" && self.lines.editable,
            "next":self.next, "more":self.more, "reset":reset
        });
        response["text"] = text.into();
        response
    }

    fn wait_for_rotation(&mut self, error: &anyhow::Error) -> bool {
        // During rename/create the path may disappear or an in-flight read
        // may hit EOF. Let the viewer's idle tick retry without blocking SFTP.
        if self.mode != "live" || self.rotation_misses >= 5 {
            return false;
        }
        let missing = matches!(error.downcast_ref::<SftpError>(),
            Some(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile);
        if !missing
            && !error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof)
        {
            return false;
        }
        self.rotation_misses += 1;
        self.more = false;
        true
    }

    fn unchanged(&self, attrs: &FileAttributes) -> bool {
        !self.verify_anchor
            && self.rotation_misses == 0
            && attrs.size == Some(self.end)
            && self.stamp == (attrs.mtime, attrs.uid, attrs.gid)
    }

    fn remember(&mut self, bytes: &[u8]) {
        let suffix = &bytes[bytes.len().saturating_sub(64)..];
        let discard = (self.anchor.len() + suffix.len()).saturating_sub(64);
        self.anchor.drain(..discard);
        self.anchor.extend_from_slice(suffix);
    }

    async fn read(
        &mut self,
        file: &mut impl PreviewSource,
        attrs: &FileAttributes,
        start: bool,
    ) -> Result<(String, bool)> {
        ensure!(
            attrs.file_type().is_file(),
            tr("只能预览普通文件", "Only regular files can be previewed.")
        );
        let size = attrs.size.context(tr(
            "服务器未返回预览文件大小",
            "The server did not return the file size for the preview.",
        ))?;
        if self.mode != "live" {
            let reverse = self.mode == "tail";
            if start {
                self.end = size;
                self.next = if reverse { size } else { 0 };
                self.stamp = (attrs.mtime, attrs.uid, attrs.gid);
                self.lines = segment::Lines::new();
            }
            ensure!(
                size >= self.end,
                tr(
                    "文件已截断，请重新打开预览",
                    "The file was truncated. Reopen the preview."
                )
            );
            let page = crate::preview::page(file, self.next, self.end, reverse, 10).await?;
            self.lines.editable = self.lines.editable
                && self.unchanged(attrs)
                && !crate::preview::has_controls(&page.text);
            let offset = if reverse { page.next } else { self.next };
            self.lines.record(offset, &page.text, reverse);
            self.next = page.next;
            self.more = page.more;
            return Ok((page.text, false));
        }

        let mut reset = !start && (size < self.end || self.rotation_misses > 0);
        let mut text = String::new();
        if !start && !reset {
            // Catch-up reads already fetch new bytes. Include the anchor in
            // that same request even if size and second-resolution mtime match.
            let overlap = self.anchor.len();
            let from = self.next - overlap as u64;
            let end = from.saturating_add(LIVE_WINDOW as u64).min(size);
            let data = file.live_bytes(from..end).await?;
            reset = overlap > 0 && data[..overlap] != self.anchor[..];
            if !reset {
                text = crate::preview::live_text(&data[overlap..])?.to_owned();
                // Re-read at most three incomplete UTF-8 bytes next time.
                self.next += text.len() as u64;
                self.more = end < size;
            }
        }
        if start || reset {
            let (page, consumed) = crate::preview::live_page(file, size, size, true, 20).await?;
            self.anchor.clear();
            self.next = consumed;
            self.more = false;
            text = page.text;
        }
        self.end = size;
        self.stamp = (attrs.mtime, attrs.uid, attrs.gid);
        self.verify_anchor = false;
        self.rotation_misses = 0;
        self.remember(text.as_bytes());
        Ok((text, reset))
    }
}

async fn preview(
    sftp: &SftpSession,
    current: &mut Option<Preview>,
    path: &str,
    cmd: &Value,
) -> Result<Value> {
    let mode = field(cmd, "mode")?;
    let token = cmd["token"]
        .as_u64()
        .context(tr("无效的预览编号", "Invalid preview ID"))?;
    let start = cmd["start"] == true;
    ensure!(
        remote_path(path),
        tr("请选择有效的文件路径", "Choose a valid file path.")
    );
    ensure!(
        matches!(mode, "head" | "tail" | "live"),
        tr("无效的预览模式", "Invalid preview mode")
    );
    if start {
        *current = None;
    } else {
        let previous = current
            .as_ref()
            .context(tr("请重新打开文件预览", "Reopen the file preview."))?;
        ensure!(
            previous.path == path && previous.mode == mode && previous.token == token,
            tr(
                "预览已切换，请重新打开文件",
                "The active preview changed. Reopen the file."
            )
        );
        if mode != "live" && !previous.more {
            return Ok(previous.response(String::new(), false));
        }
    }
    let result = preview_page(sftp, current, path, mode, token, start).await;
    if let Err(error) = &result
        && let Some(previous) = current
        && previous.wait_for_rotation(error)
    {
        return Ok(previous.response(String::new(), false));
    }
    result
}

async fn preview_page(
    sftp: &SftpSession,
    current: &mut Option<Preview>,
    path: &str,
    mode: &str,
    token: u64,
    start: bool,
) -> Result<Value> {
    let attrs = file_request(sftp.symlink_metadata(path))
        .await
        .map_err(|e| file_error(FileAction::CheckPreview, e))?;
    ensure!(
        attrs.file_type().is_file(),
        tr(
            "只能预览普通文件，请勿选择目录、链接或设备",
            "Select a regular file. Folders, links and devices cannot be previewed."
        )
    );
    // An idle live poll uses just one LSTAT. Do not repeatedly open the
    // file or fetch a partial final character while waiting for new bytes.
    if let Some(previous) = current.as_ref()
        && mode == "live"
        && !previous.more
        && previous.unchanged(&attrs)
    {
        return Ok(previous.response(String::new(), false));
    }
    let mut cursor = current
        .clone()
        .unwrap_or_else(|| Preview::new(path, mode, token));
    let mut file = file_request(sftp.open(path))
        .await
        .map_err(|e| file_error(FileAction::OpenPreview, e))?;
    let result = timeout(SAVE_IDLE, async {
        // The handle can refer to a newer log than the one seen by LSTAT.
        let attrs = file
            .metadata()
            .await
            .map_err(|e| file_error(FileAction::CheckPreview, e))?;
        cursor.read(&mut file, &attrs, start).await
    })
    .await;
    // Always close, including on decoding failures and timeouts, and only
    // advance the cursor after a successful read and a confirmed close.
    timeout(SAVE_IDLE, file.close())
        .await
        .map_err(|_| file_error(FileAction::ClosePreview, SftpError::Timeout))?
        .context(tr(
            "服务器未确认关闭预览文件",
            "The server did not confirm closing the preview file.",
        ))?;
    let (text, reset) =
        result.map_err(|_| file_error(FileAction::ReadPreview, SftpError::Timeout))??;
    let mut response = cursor.response(text, reset);
    // Retry a stopped tail only for a confirmed rotation. Some servers emit
    // stderr and immediately exit on an unsupported -F. Never loop on that.
    let rotated = reset && current.as_ref().is_some_and(|p| p.verify_anchor);
    if (start || rotated) && tail::eligible(&cursor) {
        response["tailReady"] = true.into();
    }
    *current = Some(cursor);
    Ok(response)
}

pub async fn run<F: Future<Output = Result<SftpSession>>>(
    mut channel: Option<SftpSession>,
    mut rx: mpsc::Receiver<Value>,
    dispatch: crate::connection::Emit,
    reopen: impl Fn() -> F,
    session: &std::sync::Arc<crate::connection::Session>,
) {
    let mut edits = segment::Edits::default();
    let mut preview_cursor = None;
    let mut follower = tail::Follower::default();
    let mut analysis = None;
    let mut cwd = String::from("/");
    // The initial failure has already been reported. Keep the receiver alive
    // and wait for an explicit request instead of retrying in a loop.
    let mut initial = channel.is_some().then(|| json!({"op":"list", "path":"."}));
    loop {
        let cmd = if let Some(cmd) = initial.take() {
            cmd
        } else if let Some(cmd) = follower
            .next_command(&mut rx, session, &mut preview_cursor, &dispatch)
            .await
        {
            cmd
        } else {
            break;
        };
        let op = cmd["op"].as_str().unwrap_or_default();
        if matches!(op, "directoryUsage" | "cancelUsage") {
            drop(analysis.take());
            if op == "directoryUsage" {
                let session = session.clone();
                let emit = dispatch.clone();
                let (stop, cancel) = tokio::sync::oneshot::channel();
                analysis = Some(stop);
                tokio::spawn(async move {
                    let path = cmd["path"].as_str().unwrap_or_default();
                    let mut reply =
                        json!({"type":"directoryUsage","path":path,"token":cmd["token"]});
                    match usage::measure(&session, path, cancel).await {
                        Ok(bytes) => reply["bytes"] = bytes.into(),
                        Err(e) => reply["text"] = e.to_string().into(),
                    }
                    emit(reply);
                });
            }
            continue;
        }
        if matches!(op, "saveSegment" | "cancelSegment") {
            edits.handle(session, &dispatch, preview_cursor.as_ref(), cmd);
            continue;
        }
        let emit = |mut event: Value| {
            if op == "save"
                && let Some(id) = cmd["blockEdit"].as_u64()
            {
                event["blockEdit"] = id.into();
            }
            dispatch(event);
        };
        let result: Result<()> = async {
            let path = field(&cmd, "path")?;
            ensure!(!path.contains('\0'), tr("无效的路径", "Invalid path"));
            if op == "checkDirectory" {
                if cwd == path
                    && let Some((pid, target)) = crate::connection::shell_directory(session).await
                    && cmd["pid"] == pid && target != cwd
                {
                    emit(json!({"type":"cdTarget","token":cmd["token"],"from":cwd,"path":target}));
                }
                return Ok(());
            }
            if channel.is_none() {
                channel = Some(reopen().await.context(tr("无法重新建立 SFTP 通道", "Could not reopen the SFTP channel."))?);
            }
            let sftp = channel.as_ref().context(tr("SFTP 通道不可用", "SFTP channel unavailable"))?;
            if op == "tree" {
                let (names, partial, invalid) = tree(sftp, path).await?;
                emit(json!({"type":"tree","path":path,"names":names,"partial":partial,"invalidEncoding":invalid}));
                return Ok(());
            }
            if op == "list" {
                let dir = if path == ".." { parent(&cwd) } else { path };
                ensure!(dir == "." || dir.starts_with('/'), tr("目录请输入绝对路径", "Enter an absolute directory path."));
                cwd = list(sftp, dir, &emit).await?;
                return Ok(());
            }
            ensure!(path.starts_with('/'), tr("文件路径必须是绝对路径", "Enter an absolute file path."));
            match op {
                "preview" => emit(preview(sftp, &mut preview_cursor, path, &cmd).await?),
                "open" => {
                    let attrs = sftp.metadata(path).await?;
                    if attrs.file_type().is_dir() {
                        cwd = list(sftp, path, &|mut reply| {
                            reply["openId"] = cmd["openId"].clone();
                            emit(reply);
                        }).await?;
                    } else {
                        ensure!(attrs.file_type().is_file(), tr("只能编辑普通文件", "Only regular files can be edited."));
                        ensure!(attrs.size.unwrap_or_default() <= MAX_TEXT as u64,
                            tr("文件大于 2 MiB，请使用下载功能", "This file exceeds 2 MiB. Download it to continue."));
                        let real = sftp.canonicalize(path).await?;
                        let mut file = sftp.open(real.as_str()).await?;
                        let bytes = segment::read_document(&mut file, attrs.size).await?;
                        file.close().await.context(tr("关闭文件时服务器未确认句柄", "The server did not confirm closing the file handle."))?;
                        let txt = as_text(&bytes)?;
                        emit(json!({
                            "type":"editor","path":path,"openId":cmd["openId"],
                            "text":txt.strip_prefix(BOM).unwrap_or(txt),"token":version(&real, &bytes)
                        }));
                    }
                }
                "save" => emit(save(session, sftp, path, &cmd).await?),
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
                        cwd = list(sftp, parent(path), &emit).await.context(tr("目录已创建，刷新失败", "Directory created, but the listing could not be refreshed."))?;
                    } else {
                        emit(json!({"type":"created","op":op,"path":path}));
                    }
                }
                "permissions" | "chmod" => emit(crate::permissions::handle(sftp, &cmd).await?),
                _ => bail!(tr("未知的文件操作", "Unknown file operation")),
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
                tr("权限不足，无法访问该文件或目录，请检查当前登录账号的读取和目录访问权限", "Permission denied. Check your account's read and directory access permissions.").to_owned()
            } else {
                format!("{err:#}")
            };
            let mut message = json!({
                "type":"fileError", "op":op, "path":cmd["path"],
                "unconfirmed":unconfirmed, "text":text
            });
            if err.is::<crate::preview::BinaryFile>() {
                message["binary"] = json!(true);
            }
            if op == "save" {
                message["token"] = cmd["token"].clone();
                message["copyAvailable"] = json!(err.is::<segment::CopyAvailable>());
            } else if op == "open" {
                message["openId"] = cmd["openId"].clone();
            } else if op == "move" {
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
    }
    if let Some(sftp) = channel {
        let _ = sftp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn editor_read_uses_an_idle_deadline() -> Result<()> {
        let (mut rx, mut tx) = tokio::io::duplex(8);
        let writer = tokio::spawn(async move {
            for b in b"abc" {
                tokio::time::sleep(SAVE_IDLE / 2).await;
                tx.write_all(&[*b]).await.unwrap();
            }
        });
        assert_eq!(read_text(&mut rx).await?, b"abc");
        writer.await?;
        let (mut stalled, _open) = tokio::io::duplex(8);
        assert!(
            read_text(&mut stalled)
                .await
                .unwrap_err()
                .is::<tokio::time::error::Elapsed>()
        );
        Ok(())
    }

    #[test]
    fn sftp_invalid_filename_bytes_do_not_alias_a_literal_replacement_character() {
        // A complete SSH_FXP_NAME payload, including the request id and two
        // entries whose filenames would collide under lossy UTF-8 conversion.
        let mut bytes = vec![0, 0, 0, 1, 0, 0, 0, 2];
        let valid = "a\u{fffd}.log";
        for raw in [b"a\xff.log".as_slice(), valid.as_bytes()] {
            bytes.extend_from_slice(&(raw.len() as u32).to_be_bytes());
            bytes.extend_from_slice(raw);
            bytes.extend_from_slice(&[0; 8]); // empty longname and attributes
        }
        let packet: russh_sftp::protocol::Name =
            russh_sftp::de::from_bytes(&mut bytes.into()).unwrap();
        let bad = &packet.files[0].filename;
        let good = &packet.files[1].filename;
        assert!(!valid_name(bad));
        assert!(child("/srv", bad).is_err());
        assert_eq!(good, valid);
        assert_eq!(child("/srv", good).unwrap(), format!("/srv/{valid}"));
    }

    #[test]
    fn localized_move_errors_preserve_the_cause_and_uncertainty() {
        use crate::i18n::Language;
        let action = FileAction::Move;
        let uncertain = UnconfirmedMutation(action);
        assert!(uncertain.to_string().starts_with("移动结果未知"));
        Language::English.activate();
        let timeout = file_error(action, SftpError::Timeout).context(uncertain);
        let details = format!("{timeout:#}");
        Language::Chinese.activate();
        assert!(details.starts_with("Move not confirmed"));
        assert!(details.contains("Timed out"));
        assert!(timeout.is::<UnconfirmedMutation>());
        assert!(crate::stream::retryable(&timeout));
    }

    impl PreviewSource for std::io::Cursor<&[u8]> {
        async fn live_bytes(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>> {
            Ok(self.get_ref()[range.start as usize..range.end as usize].to_vec())
        }
    }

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
        let dense = "abc\n".repeat((LIVE_WINDOW - 64) / 4 - 1);
        // Split inside the emoji after enough short lines to fill the window.
        let appended = format!("{old}{dense}xy🐚中文\nend");
        let first = read_preview(&mut view, appended.as_bytes(), false, 2).await;
        assert_eq!(first, (format!("{dense}xy"), false));
        assert!(view.more);
        assert_eq!(
            read_preview(&mut view, appended.as_bytes(), false, 2).await,
            ("🐚中文\nend".into(), false)
        );
        assert!(!view.more);
        assert_eq!(view.next as usize, appended.len());
        assert_eq!(view.anchor.len(), 64);
    }

    #[tokio::test]
    async fn live_rotation_retries_are_bounded_and_dont_hide_other_failures() {
        let mut view = Preview::new("/log", "live", 3);
        read_preview(&mut view, b"old\n", true, 1).await;
        view.more = true;
        let short = std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into();
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied).into();
        assert!(!view.wait_for_rotation(&denied));
        assert!(!Preview::new("/log", "head", 4).wait_for_rotation(&short));
        for _ in 0..5 {
            assert!(view.wait_for_rotation(&short));
            assert!(!view.more);
            assert_eq!(view.next, 4);
        }
        assert!(!view.wait_for_rotation(&short));
        assert_eq!(
            read_preview(&mut view, b"new\n", false, 1).await,
            ("new\n".into(), true)
        );
        assert_eq!(view.rotation_misses, 0);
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
    async fn uploads_bind_picker_type_and_recheck_the_actual_opened_file() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("reefssh-picker-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&dir).await?;
        let path = dir.join("selection.txt");
        fs::write(&path, b"selected").await?;
        let first = UploadSource::selection(&path, false).await?;
        assert!(UploadSource::selection(&path, true).await.is_err());
        first.verify_file(&fs::File::open(&path).await?).await?;
        let mut q = Queue::new("/".to_owned());
        q.push_root(Job::Upload {
            path: path.clone(),
            dir: "/".to_owned(),
            source: first,
        })?;
        let raw = serde_json::to_vec(&q)?;
        let mut restored: Queue = serde_json::from_slice(&raw)?;
        restored.validate_restored("upload", 0, std::iter::empty(), &dir)?;
        let Job::Upload { source, .. } = &restored.pending[0].1 else {
            unreachable!()
        };

        let original = dir.join("original");
        fs::rename(&path, &original).await?;
        fs::create_dir(&path).await?;
        let child = path.join("private.txt");
        fs::write(&child, b"not selected").await?;
        assert!(source.verify_path(&path).await.is_err());
        assert!(UploadSource::selection(&path, false).await.is_err());
        assert!(UploadSource::selection(&path, true).await.is_ok());
        fs::remove_file(child).await?;
        fs::remove_dir(&path).await?;

        fs::write(&path, b"replaced").await?;
        assert!(source.verify_path(&path).await.is_err());
        assert!(
            source
                .verify_file(&fs::File::open(&path).await?)
                .await
                .is_err()
        );
        let mut old: Value = serde_json::from_slice(&raw)?;
        old["pending"][0][1]["Upload"]
            .as_object_mut()
            .unwrap()
            .remove("source");
        let mut legacy: Queue = serde_json::from_value(old)?;
        assert!(
            legacy
                .validate_restored("upload", 0, std::iter::empty(), &dir)
                .is_err()
        );
        fs::remove_file(path).await?;
        fs::remove_file(original).await?;
        fs::remove_dir(dir).await?;
        Ok(())
    }

    #[test]
    fn queue_delta_keeps_new_descendants_without_rewriting_the_prefix() -> Result<()> {
        let dir = std::env::temp_dir().canonicalize()?;
        let job = |i| Job::Download {
            path: format!("/file-{i}"),
            dir: dir.clone(),
        };
        let mut q = Queue::new(dir.to_string_lossy().into_owned());
        for i in 0..256 {
            q.push_root(job(i))?;
        }
        let mut restored = q.clone();
        q.pop();
        q.folders += 1;
        q.count += 2;
        q.pending.extend([(1, job(256)), (1, job(257))]);
        q.generations.resize(q.pending.len(), q.count);
        let delta = q.delta(256, 4096).unwrap();
        assert_eq!((delta.prefix, delta.tail.len()), (255, 2));
        restored.replay(delta)?;
        let data = dir.join(format!("reefssh-queue-{:016x}", getrandom::u64().unwrap()));
        std::fs::create_dir(&data)?;
        let valid = restored.validate_restored("download", 0, std::iter::empty(), &data);
        let blocked = q.validate_restored("download", 0, std::iter::empty(), &dir);
        std::fs::remove_dir(data)?;
        valid?;
        assert!(blocked.is_err());
        assert_eq!(
            serde_json::to_value(&restored.pending)?,
            serde_json::to_value(&q.pending)?
        );
        let mut invalid = q.delta(256, 4096).unwrap();
        invalid.prefix = usize::MAX;
        assert!(restored.replay(invalid).is_err());
        Ok(())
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
        let one = create_download_dir(&root, "/tmp/report", || false)
            .await
            .unwrap();
        let retried = std::cell::Cell::new(false);
        assert!(
            create_download_dir(&root, "/tmp/report", || retried.replace(true))
                .await
                .is_err()
        );
        let two = create_download_dir(&root, "/tmp/report", || false)
            .await
            .unwrap();
        assert_eq!(one, root.join("report"));
        assert_eq!(two, root.join("report (1)"));
        fs::remove_dir(one).await.unwrap();
        fs::remove_dir(two).await.unwrap();
        fs::remove_dir(root).await.unwrap();
    }
}

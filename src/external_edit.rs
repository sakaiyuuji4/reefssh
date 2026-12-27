//! One explicitly started, connection-scoped external editor. Only the client
//! chooses the editor and its local file name. Remote names are never launched.
use crate::{connection::Emit, i18n::tr};
use anyhow::{Context, Result, ensure};
use russh_sftp::client::SftpSession;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::Metadata,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::mpsc,
    time::{sleep, timeout},
};

const LIMIT: u64 = 256 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(400);
type Hash = [u8; 32];

struct Request {
    path: String,
    token: u64,
}

impl Request {
    fn parse(cmd: &Value) -> Self {
        Self {
            path: cmd["path"].as_str().unwrap_or_default().into(),
            token: cmd["token"].as_u64().unwrap_or_default(),
        }
    }

    fn message(&self, status: &str) -> Value {
        json!({"type":"externalEdit", "path":self.path, "token":self.token, "status":status})
    }

    fn stop(&self, cmd: Option<Value>, emit: &Emit) -> bool {
        let Some(cmd) = cmd else { return true };
        if cmd["path"] == self.path && cmd["token"] == self.token {
            return cmd["op"] == "externalStop";
        }
        if cmd["op"] == "externalEdit" {
            let mut msg = Self::parse(&cmd).message("error");
            msg["text"] = json!(tr(
                "请先停止当前文件同步",
                "Stop the current file sync first."
            ));
            emit(msg);
        }
        false
    }

    fn stop_pending(&self, rx: &mut mpsc::Receiver<Value>, emit: &Emit) -> bool {
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    if self.stop(Some(cmd), emit) {
                        return true;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => return false,
                Err(mpsc::error::TryRecvError::Disconnected) => return true,
            }
        }
    }
}

fn check_size(size: u64) -> Result<()> {
    ensure!(
        size <= LIMIT,
        tr(
            "外部编辑仅支持 256 MiB 以内的文本",
            "External editing supports text up to 256 MiB."
        )
    );
    Ok(())
}

// Persist only UTF-8 text. Carry an incomplete code point to the next read
// instead of decoding chunks lossily, and keep original BOM and line endings.
async fn snapshot(
    source: &mut (impl AsyncRead + Unpin),
    dest: &mut (impl tokio::io::AsyncWrite + Unpin),
    expected: u64,
) -> Result<Hash> {
    check_size(expected)?;
    let invalid = tr("仅支持 UTF-8 文本", "Only UTF-8 text is supported.");
    let changed = tr("文件在读取时已改变", "The file changed during the read.");
    let mut buf = zeroize::Zeroizing::new(vec![0_u8; 64 * 1024]);
    let mut digest = Sha256::new();
    let mut carry = 0;
    let mut count = 0;
    loop {
        let n = timeout(IDLE, source.read(&mut buf[carry..]))
            .await
            .context(tr("读取文件超时", "File read timed out."))??;
        if n == 0 {
            break;
        }
        count += n as u64;
        ensure!(count <= expected, changed);
        let end = n + carry;
        let valid = match std::str::from_utf8(&buf[..end]) {
            Ok(_) => end,
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => anyhow::bail!(invalid),
        };
        crate::preview::check_bytes(&buf[..valid])?;
        dest.write_all(&buf[..valid]).await?;
        digest.update(&buf[..valid]);
        buf.copy_within(valid..end, 0);
        carry = end - valid;
    }
    ensure!(carry == 0, invalid);
    ensure!(count == expected, changed);
    dest.flush().await?;
    Ok(digest.finalize().into())
}

// Reopen by name on every save: many editors replace the inode atomically.
#[derive(Copy, Clone, PartialEq, Eq)]
struct Stamp {
    length: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

fn regular(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn stamp(meta: &Metadata) -> Result<Stamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let invalid = tr(
        "临时文件不能是链接或目录",
        "The temporary file must not be a link or folder.",
    );
    ensure!(regular(meta) && meta.is_file(), invalid);
    #[cfg(unix)]
    ensure!(meta.nlink() == 1, invalid);
    check_size(meta.len())?;
    Ok(Stamp {
        length: meta.len(),
        modified: meta.modified()?,
        created: meta.created().ok(),
        #[cfg(unix)]
        inode: meta.ino(),
    })
}

struct Draft {
    dir: PathBuf,
    path: PathBuf,
    clean: Option<Stamp>,
    keep: bool,
}

fn private_file() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.create_new(true).read(true).write(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts
}

impl Draft {
    async fn create() -> Result<Self> {
        #[cfg(all(windows, not(test)))]
        let parent = dirs::data_local_dir()
            .context(tr("找不到用户目录", "User folder not found."))?
            .join("Temp");
        #[cfg(any(not(windows), test))]
        let parent = fs::canonicalize(std::env::temp_dir()).await?;
        #[cfg(all(windows, not(test)))]
        {
            let meta = fs::symlink_metadata(&parent).await?;
            ensure!(
                meta.is_dir() && regular(&meta),
                tr("临时目录无效", "Invalid temporary folder.")
            );
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| {
            anyhow::anyhow!(tr(
                "无法生成临时目录名",
                "Could not generate a temporary folder name."
            ))
        })?;
        let random = u128::from_ne_bytes(random);
        let dir = parent.join(format!("reef-edit-{random:032x}"));
        #[cfg(unix)]
        fs::DirBuilder::new().mode(0o700).create(&dir).await?;
        #[cfg(not(unix))]
        fs::create_dir(&dir).await?;
        Ok(Self {
            path: dir.join("document.txt"),
            dir,
            clean: None,
            keep: false,
        })
    }

    async fn current(&self) -> Result<Stamp> {
        let folder = fs::symlink_metadata(&self.dir).await?;
        ensure!(
            folder.is_dir() && regular(&folder),
            tr("临时目录已改变", "The temporary folder changed.")
        );
        stamp(&fs::symlink_metadata(&self.path).await?)
    }

    async fn open_stable(&self, stable: Stamp) -> Result<Option<File>> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        #[cfg(target_os = "macos")]
        options.custom_flags(0x104); // O_NOFOLLOW | O_NONBLOCK
        #[cfg(target_os = "linux")]
        options.custom_flags(0o404000); // O_NOFOLLOW | O_NONBLOCK
        let input = options.open(&self.path).await?;
        if stamp(&input.metadata().await?)? != stable {
            return Ok(None);
        }
        Ok(Some(input))
    }

    async fn matches(&self, stable: Stamp, digest: Hash) -> Result<bool> {
        if self.current().await? != stable {
            return Ok(false);
        }
        let Some(mut input) = self.open_stable(stable).await? else {
            return Ok(false);
        };
        let observed = snapshot(&mut input, &mut tokio::io::sink(), stable.length).await;
        Ok(self.current().await? == stable
            && stamp(&input.metadata().await?)? == stable
            && observed? == digest)
    }

    async fn read_changed(&self, stable: Stamp) -> Result<Option<(File, Hash)>> {
        let Some(mut input) = self.open_stable(stable).await? else {
            return Ok(None);
        };
        // Upload a private, immutable snapshot, not the file the editor may
        // already be rewriting for its next save.
        let target = self.dir.join("snapshot.tmp");
        let mut opts = private_file();
        #[cfg(windows)]
        opts.custom_flags(0x0400_0000).share_mode(0); // FILE_FLAG_DELETE_ON_CLOSE
        let mut output = opts.open(&target).await?;
        #[cfg(unix)]
        fs::remove_file(target).await?;
        let result = snapshot(&mut input, &mut output, stable.length).await;
        if self.current().await? != stable || stamp(&input.metadata().await?)? != stable {
            return Ok(None);
        }
        let hash = result?;
        output.rewind().await?;
        Ok(Some((output, hash)))
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        // Cancellation can happen even in the middle of an upload. Never
        // unlink an edited draft merely because the SSH session went away.
        if self.keep
            || !self
                .dir
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && regular(&m))
        {
            return;
        }
        if let Some(clean) = self.clean
            && self
                .path
                .symlink_metadata()
                .ok()
                .and_then(|m| stamp(&m).ok())
                != Some(clean)
        {
            return;
        }
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

async fn download(sftp: &SftpSession, path: &str, draft: &mut Draft) -> Result<Hash> {
    let invalid = tr(
        "请选择普通文件，不能是链接",
        "Choose a regular file, not a link.",
    );
    ensure!(path.starts_with('/') && !path.contains('\0'), invalid);
    let attrs = sftp.symlink_metadata(path).await?;
    ensure!(
        attrs.file_type().is_file() && sftp.canonicalize(path).await? == path,
        invalid
    );
    let size = attrs.size.context(invalid)?;
    check_size(size)?;
    let mut source = sftp.open(path).await?;
    let same = |now: &russh_sftp::protocol::FileAttributes| {
        now.file_type().is_file()
            && now.size == attrs.size
            && now.mtime == attrs.mtime
            && now.uid == attrs.uid
            && now.gid == attrs.gid
    };
    let changed = tr(
        "远程文件已改变，请重新打开",
        "The remote file changed. Reopen it.",
    );
    ensure!(same(&source.metadata().await?), changed);
    let mut local = private_file().open(&draft.path).await?;
    let hash = snapshot(&mut source, &mut local, size).await?;
    timeout(IDLE, source.close())
        .await
        .context(tr("等待关闭超时", "Timed out closing the file."))??;
    ensure!(
        same(&sftp.symlink_metadata(path).await?) && sftp.canonicalize(path).await? == path,
        changed
    );
    local.sync_all().await?;
    drop(local);
    draft.clean = Some(draft.current().await?);
    Ok(hash)
}

#[cfg(all(windows, not(test)))]
async fn launch(path: &Path) -> Result<()> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, length: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: the array is writable for the number of WCHARs passed here.
    let size = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        size > 0 && size < buffer.len(),
        tr("找不到系统目录", "Windows system directory not found.")
    );
    let editor = PathBuf::from(OsString::from_wide(&buffer[..size])).join("notepad.exe");
    tokio::process::Command::new(editor)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: never allocate a console
        .arg(path)
        .spawn()?;
    Ok(())
}

#[cfg(all(target_os = "macos", not(test)))]
async fn launch(path: &Path) -> Result<()> {
    // Force TextEdit and a .txt extension. Never dispatch to a file-type handler.
    let status = timeout(
        IDLE,
        tokio::process::Command::new("/usr/bin/open")
            .arg("-e")
            .arg(path)
            .status(),
    )
    .await??;
    ensure!(
        status.success(),
        tr("无法启动文本编辑", "Could not launch TextEdit.")
    );
    Ok(())
}

#[cfg(all(not(any(windows, target_os = "macos")), not(test)))]
async fn launch(_: &Path) -> Result<()> {
    anyhow::bail!(tr(
        "此平台暂不支持外部编辑",
        "External editing is not supported on this platform."
    ))
}

#[cfg(test)]
async fn launch(_: &Path) -> Result<()> {
    Ok(())
}

async fn watch(
    session: &crate::connection::Session,
    rx: &mut mpsc::Receiver<Value>,
    emit: &Emit,
    req: &Request,
    sftp: &SftpSession,
    draft: &mut Draft,
    mut remote_hash: Hash,
) -> Result<()> {
    let mut previous = None;
    let mut syncing = false;
    let mut misses = 0;
    loop {
        tokio::select! {
            biased;
            cmd = rx.recv() => {
                if req.stop(cmd, emit) {
                    break;
                }
                continue;
            }
            _ = sleep(POLL) => {}
        }
        let current = match draft.current().await {
            Ok(now) => now,
            // Some editors briefly unlink or lock the file during a save.
            Err(e)
                if misses < 6
                    && e.downcast_ref::<std::io::Error>().is_some_and(|io| {
                        matches!(io.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied)
                            || io.raw_os_error() == Some(32)
                    }) =>
            {
                misses += 1;
                previous = None;
                continue;
            }
            Err(e) => return Err(e),
        };
        misses = 0;
        if draft.clean == Some(current) {
            previous = None;
            continue;
        }
        if previous.replace(current) != Some(current) {
            continue;
        }
        let Some((mut file, hash)) = draft.read_changed(current).await? else {
            previous = None;
            continue;
        };
        if hash != remote_hash {
            // A stop may have arrived while snapshotting up to 256 MiB.
            // Once an upload starts, wait for its commit outcome as usual.
            if req.stop_pending(rx, emit) {
                break;
            }
            draft.keep = true;
            if !syncing {
                emit(req.message("saving"));
                syncing = true;
            }
            let saved =
                crate::files::replace_remote(session, sftp, &req.path, &remote_hash, &mut file)
                    .await?;
            ensure!(
                saved == hash,
                tr("同步内容校验失败", "Synced content did not match.")
            );
            remote_hash = saved;
        }
        // A second save can arrive during the upload, including an atomic
        // editor rename. Do not announce an older version as synchronized.
        drop(file);
        if syncing {
            let latest = draft.current().await.ok();
            if latest != Some(current) {
                draft.clean = None;
                previous = latest;
                continue;
            }
            if !draft.matches(current, remote_hash).await.unwrap_or(false) {
                draft.clean = None;
                previous = None;
                continue;
            }
            syncing = false;
            emit(req.message("saved"));
        }
        draft.clean = Some(current);
        draft.keep = false;
        previous = None;
    }
    draft.keep = true;
    if let Some(clean) = draft.clean {
        draft.keep = !draft.matches(clean, remote_hash).await.unwrap_or(false);
    }
    Ok(())
}

async fn edit<F: Future<Output = Result<SftpSession>>>(
    session: &crate::connection::Session,
    rx: &mut mpsc::Receiver<Value>,
    emit: &Emit,
    req: &Request,
    reopen: &impl Fn() -> F,
) -> Result<()> {
    let mut draft = Draft::create().await?;
    let (sftp, original) = {
        let open = async {
            let sftp = reopen().await?;
            let hash = download(&sftp, &req.path, &mut draft).await?;
            Ok::<_, anyhow::Error>((sftp, hash))
        };
        tokio::pin!(open);
        loop {
            tokio::select! {
                biased;
                cmd = rx.recv() => if req.stop(cmd, emit) {
                    emit(req.message("stopped"));
                    return Ok(());
                },
                result = &mut open => break result?,
            }
        }
    };
    launch(&draft.path).await.context(tr(
        "无法启动本地编辑器",
        "Could not start the local editor.",
    ))?;
    // Keep this path in the local UI so a transport failure (which can
    // cancel this worker before it emits an error) can point to the draft.
    let mut ready = req.message("watching");
    ready["localPath"] = json!(draft.path.to_string_lossy());
    emit(ready);
    let result = watch(session, rx, emit, req, &sftp, &mut draft, original).await;
    let _ = sftp.close().await;
    let mut msg = req.message(if result.is_err() { "error" } else { "stopped" });
    if result.is_err() || draft.keep {
        draft.keep = true;
        let reason = result.err().map(|e| format!("{e:#}\n")).unwrap_or_default();
        if fs::symlink_metadata(&draft.path)
            .await
            .is_ok_and(|m| m.is_file() && regular(&m))
        {
            msg["text"] = json!(crate::trf!(
                "{reason}本地副本保留在 {}",
                "{reason}Local copy kept at {}",
                draft.path.display()
            ));
            msg["localPath"] = json!(draft.path.to_string_lossy());
        } else {
            msg["text"] = json!(crate::trf!(
                "{reason}本地副本不可用，同步已停止",
                "{reason}Local copy unavailable. Sync stopped."
            ));
        }
    }
    drop(draft);
    emit(msg);
    Ok(())
}

pub async fn run<F: Future<Output = Result<SftpSession>>>(
    session: &crate::connection::Session,
    mut rx: mpsc::Receiver<Value>,
    emit: Emit,
    reopen: impl Fn() -> F,
) {
    while let Some(cmd) = rx.recv().await {
        if cmd["op"] != "externalEdit" {
            continue;
        }
        let req = Request::parse(&cmd);
        emit(req.message("opening"));
        if let Err(e) = edit(session, &mut rx, &emit, &req, &reopen).await {
            let mut msg = req.message("error");
            msg["text"] = json!(crate::trf!(
                "无法编辑全文 · {e:#}",
                "Could not edit the file. {e:#}"
            ));
            emit(msg);
        }
    }
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_queued_during_snapshot_only_applies_to_the_matching_edit() {
        let req = Request {
            path: "/file".into(),
            token: 2,
        };
        let emit: Emit = std::sync::Arc::new(|_| {});
        let (tx, mut rx) = mpsc::channel(4);
        let stop = |token| json!({"op":"externalStop","path":"/file","token":token});
        tx.try_send(stop(1)).unwrap();
        assert!(!req.stop_pending(&mut rx, &emit));
        tx.try_send(stop(1)).unwrap();
        tx.try_send(stop(2)).unwrap();
        assert!(req.stop_pending(&mut rx, &emit));
        drop(tx);
        assert!(req.stop_pending(&mut rx, &emit));
    }

    #[tokio::test]
    async fn preserves_split_utf8_bom_and_original_line_endings() -> Result<()> {
        let draft = Draft::create().await?;
        let mut dest = private_file().open(&draft.path).await?;
        let text = format!("\u{feff}{}🙂\r\n最后一行", "x".repeat(64 * 1024 - 4));
        let hash = snapshot(&mut text.as_bytes(), &mut dest, text.len() as u64).await?;
        drop(dest);
        assert_eq!(hash, <[u8; 32]>::from(Sha256::digest(text.as_bytes())));
        assert_eq!(fs::read(&draft.path).await?, text.as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&draft.dir).await?.permissions().mode() & 0o077,
                0
            );
            assert_eq!(
                fs::metadata(&draft.path).await?.permissions().mode() & 0o077,
                0
            );
        }
        let folder = draft.dir.clone();
        drop(draft);
        assert!(!folder.exists());
        Ok(())
    }

    #[tokio::test]
    async fn rejects_binary_partial_and_changed_downloads() -> Result<()> {
        let draft = Draft::create().await?;
        let mut dest = private_file().open(&draft.path).await?;
        let mut late_binary = vec![b'x'; 128 * 1024];
        late_binary.push(1);
        for (mut input, len) in [
            (late_binary.as_slice(), late_binary.len() as u64),
            (&b"binary\0"[..], 7),
            (b"\xff", 1),
            (b"\xe4\xbd", 2),
            (b"x", 2),
            (b"x", 0),
            (b"", LIMIT + 1),
        ] {
            assert!(snapshot(&mut input, &mut dest, len).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn uploading_a_snapshot_does_not_lose_a_later_save_on_disconnect() -> Result<()> {
        let mut draft = Draft::create().await?;
        let mut dest = private_file().open(&draft.path).await?;
        snapshot(&mut b"original".as_slice(), &mut dest, 8).await?;
        drop(dest);
        draft.clean = Some(draft.current().await?);
        fs::write(&draft.path, b"new").await?;
        let stamp = draft.current().await?;
        let (mut snapshot, _) = draft.read_changed(stamp).await?.unwrap();
        fs::write(&draft.path, b"latest draft").await?;
        let mut bytes = Vec::new();
        snapshot.read_to_end(&mut bytes).await?;
        assert_eq!(bytes, b"new");
        drop(snapshot);
        assert!(draft.read_changed(stamp).await?.is_none());
        let path = draft.path.clone();
        let dir = draft.dir.clone();
        drop(draft);
        assert_eq!(fs::read(&path).await?, b"latest draft");
        fs::remove_file(path).await?;
        fs::remove_dir(dir).await?;
        Ok(())
    }
}

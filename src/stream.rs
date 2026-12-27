//! Restartable SFTP copies. Downloads append only contiguous bytes. Uploads
//! verify any bytes beyond the last durable contiguous acknowledgement.
//! A checkpoint never contains file bytes or an arbitrary writable temp path.
use crate::i18n::tr;
use crate::{
    files::{Job, child, download_name},
    transfer::Control,
};
use anyhow::{Context, Result, bail, ensure};
use iced::futures::{StreamExt, stream::FuturesOrdered};
use russh_sftp::{
    client::{Config, SftpSession, error::Error as SftpError, fs::File as RemoteFile},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::Metadata,
    io::{self, ErrorKind, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    fs::{self, File},
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt},
    time::timeout,
};

const BLOCK: usize = 32 * 1024;
// At most 128 KiB in flight per file, without opening extra SSH channels.
const WINDOW: usize = 4;
const UPLOAD_CHECKPOINT: u64 = 8 * 1024 * 1024;
const SAMPLE: usize = 4096;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

pub fn config() -> Config {
    Config {
        // Keep ordinary cursor-based writes serialized. Only the positional
        // transfer path below tracks gaps after out-of-order acknowledgements.
        max_concurrent_writes: 1,
        request_timeout_secs: 20,
        ..Default::default()
    }
}

fn block_size(ctl: &Control, download: bool) -> usize {
    if download {
        ctl.download_block().clamp(512, BLOCK)
    } else {
        BLOCK
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Resume {
    // Random basename only, always resolved under the destination from Job.
    nonce: Option<[u8; 16]>,
    source: Option<[u8; 32]>,
    local_temp: Option<[u8; 32]>,
    #[serde(default)]
    confirmed: u64,
}

impl Resume {
    pub(crate) fn validate(&self, download: bool) -> Result<()> {
        ensure!(
            self.nonce.is_some() == self.source.is_some()
                && self.local_temp.is_some() == (download && self.nonce.is_some())
                && (self.confirmed == 0 || (!download && self.nonce.is_some())),
            tr("续传标识无效", "Invalid resume ID")
        );
        Ok(())
    }

    pub(crate) fn temporary(&self, job: &Job) -> Option<String> {
        let nonce = self.nonce?;
        let name = format!(".reefssh-{:032x}.part", u128::from_be_bytes(nonce));
        Some(match job {
            Job::Download { dir, .. } => dir.join(name).display().to_string(),
            Job::Upload { dir, .. } => child(dir, &name).ok()?,
        })
    }

    fn prepare(&self, source: [u8; 32]) -> Result<(Self, String)> {
        let mut nonce = [0u8; 16];
        if let Some(saved) = self.nonce {
            ensure!(
                self.source == Some(source),
                tr(
                    "源文件或目标目录已改变，请重新添加任务",
                    "The source file or destination directory changed. Add the transfer again."
                )
            );
            nonce = saved;
        } else {
            getrandom::fill(&mut nonce).map_err(|_| {
                anyhow::anyhow!(tr(
                    "无法生成临时文件名",
                    "Could not generate a temporary file name."
                ))
            })?;
        }
        let name = format!(".reefssh-{:032x}.part", u128::from_be_bytes(nonce));
        Ok((
            Self {
                nonce: Some(nonce),
                source: Some(source),
                local_temp: self.local_temp,
                confirmed: self.confirmed,
            },
            name,
        ))
    }
}

fn local_file(attrs: &Metadata) -> Result<()> {
    ensure!(
        attrs.is_file(),
        tr(
            "只支持普通文件，不能传输链接或设备",
            "Select a regular file. Links and devices cannot be transferred."
        )
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            attrs.file_attributes() & 0x400 == 0,
            tr(
                "不支持 Windows 重解析点",
                "Windows reparse points are unsupported."
            )
        );
    }
    Ok(())
}

fn remote_file(attrs: &FileAttributes) -> Result<u64> {
    ensure!(
        attrs.file_type().is_file(),
        tr(
            "只能传输普通文件，不能传输链接或设备",
            "Select a regular file. Links and devices cannot be transferred."
        )
    );
    attrs.size.context(tr(
        "服务器未返回文件大小",
        "The server did not return the file size.",
    ))
}

// Preflight with lstat before opening, then inspect the opened handle too.
// Keep resumptions append-only even if a file changes during the checks.
async fn open_local(path: &Path, destination: bool, create: bool) -> Result<File> {
    if !create {
        local_file(&fs::symlink_metadata(path).await?)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).append(destination).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT | FILE_SHARE_READ (no writers/deleters).
        opts.custom_flags(0x0020_0000).share_mode(1);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        #[cfg(target_os = "macos")]
        opts.custom_flags(0x100); // O_NOFOLLOW
        #[cfg(target_os = "linux")]
        opts.custom_flags(0o400000); // O_NOFOLLOW
    }
    let file = fs::OpenOptions::from(opts).open(path).await?;
    let attrs = file.metadata().await?;
    local_file(&attrs)?;
    #[cfg(unix)]
    if destination {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            attrs.nlink() == 1,
            tr(
                "临时文件存在其他硬链接，已停止下载",
                "Download stopped. The temporary file has other hard links."
            )
        );
        ensure!(
            attrs.mode() & 0o077 == 0,
            tr(
                "下载临时文件权限过宽，已停止续传",
                "Cannot resume the download. The temporary file permissions are too broad."
            )
        );
    }
    Ok(file)
}

fn local_identity(attrs: &Metadata) -> [u8; 32] {
    let mut h = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        h.update(attrs.dev().to_le_bytes());
        h.update(attrs.ino().to_le_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        h.update(attrs.creation_time().to_le_bytes());
    }
    h.finalize().into()
}

fn upload_stamp(path: &Path, target: &str, attrs: &Metadata) -> Result<[u8; 32]> {
    local_file(attrs)?;
    let mut h = Sha256::new();
    h.update(b"upload\0");
    h.update(path.as_os_str().as_encoded_bytes());
    h.update([0]);
    h.update(target.as_bytes());
    h.update(attrs.len().to_le_bytes());
    h.update(format!("{:?}", attrs.modified()?));
    h.update(local_identity(attrs));
    Ok(h.finalize().into())
}

fn download_stamp(path: &str, dir: &Path, attrs: &FileAttributes) -> Result<[u8; 32]> {
    let mut h = Sha256::new();
    h.update(b"download\0");
    h.update(path.as_bytes());
    h.update([0]);
    h.update(dir.as_os_str().as_encoded_bytes());
    h.update(remote_file(attrs)?.to_le_bytes());
    h.update(format!(
        "{:?}:{:?}:{:?}:{:?}",
        attrs.mtime, attrs.uid, attrs.gid, attrs.permissions
    ));
    Ok(h.finalize().into())
}

// Probe the start, middle and seam. Small partials are compared in full.
// Cost stays bounded for large transfers, including over metered links.
fn probes(offset: u64, block: usize) -> Vec<(u64, usize)> {
    let sample = block.min(SAMPLE);
    let window = sample as u64;
    if offset == 0 {
        vec![]
    } else if offset <= 3 * window {
        vec![(0, offset as usize)]
    } else {
        vec![
            (0, sample),
            ((offset - window) / 2, sample),
            (offset - window, sample),
        ]
    }
}

async fn check_partial(
    local: &mut (impl AsyncRead + AsyncSeek + Unpin),
    remote: &mut (impl AsyncRead + AsyncSeek + Unpin),
    offset: u64,
    total: u64,
    ctl: &Control,
    download: bool,
) -> Result<()> {
    ensure!(
        offset <= total,
        tr(
            "临时文件长度已超过源文件，请重新添加任务",
            "The temporary file is larger than the source. Add the transfer again."
        )
    );
    if offset == 0 {
        return Ok(());
    }
    let mut a = vec![0; SAMPLE * 3];
    let mut b = vec![0; SAMPLE * 3];
    for (at, n) in probes(offset, block_size(ctl, download)) {
        ctl.checkpoint().await?;
        if download {
            ctl.acquire(n).await?;
        }
        local.seek(SeekFrom::Start(at)).await?;
        remote.seek(SeekFrom::Start(at)).await?;
        local.read_exact(&mut a[..n]).await?;
        remote.read_exact(&mut b[..n]).await?;
        ensure!(
            a[..n] == b[..n],
            tr(
                "临时文件与源文件不符，请重新添加任务",
                "The temporary file differs from the source. Add the transfer again."
            )
        );
    }
    local.seek(SeekFrom::Start(offset)).await?;
    remote.seek(SeekFrom::Start(offset)).await?;
    Ok(())
}

async fn read_block(remote: &RemoteFile, at: u64, len: usize, ctl: &Control) -> Result<Vec<u8>> {
    // Charge before issuing any request. All pending reads for this task
    // share the same limiter, including those for other files in the batch.
    ctl.acquire(len).await?;
    let mut data = Vec::new();
    while data.len() < len {
        ctl.checkpoint().await?;
        let next = remote
            .read_at(at + data.len() as u64, len - data.len())
            .await?;
        ensure!(
            !next.is_empty(),
            tr(
                "源文件提前结束，已停止传输",
                "Transfer stopped. The source file ended early."
            )
        );
        if data.is_empty() {
            data = next;
        } else {
            data.extend_from_slice(&next);
        }
    }
    Ok(data)
}

async fn next_reply<T>(
    pending: &mut FuturesOrdered<impl Future<Output = Result<T>>>,
    ctl: &Control,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = ctl.wait_for_pause() => bail!(tr("已暂停", "Paused")),
        reply = pending.next() => reply.context(tr("缺少传输请求", "Missing transfer request."))?,
    }
}

async fn copy_download(
    source: &RemoteFile,
    output: &mut File,
    name: &str,
    mut done: u64,
    total: u64,
    ctl: &Control,
) -> Result<()> {
    let mut scheduled = done;
    let mut pending = FuturesOrdered::new();
    let mut last = Instant::now();
    ctl.progress(name, done, total);
    while done < total {
        ctl.checkpoint().await?;
        let block = block_size(ctl, true);
        let window = if block < BLOCK { 1 } else { WINDOW };
        while scheduled < total && pending.len() < window {
            let len = (total - scheduled).min(block as u64) as usize;
            pending.push_back(read_block(source, scheduled, len, ctl));
            scheduled += len as u64;
        }
        // Later replies may arrive first. Never append past an earlier gap.
        let bytes = next_reply(&mut pending, ctl).await?;
        ctl.checkpoint().await?;
        timeout(WRITE_TIMEOUT, output.write_all(&bytes)).await??;
        done += bytes.len() as u64;
        if last.elapsed() >= Duration::from_millis(100) {
            ctl.progress(name, done, total);
            last = Instant::now();
        }
    }
    timeout(WRITE_TIMEOUT, output.flush()).await??;
    ctl.checkpoint().await?;
    Ok(())
}

// A later positional write can extend a file over a failed write. Its length
// alone cannot certify a resume point. Check the whole unconfirmed tail,
// not just three probes. Never truncate through a path reopened on retry.
async fn verify_upload_prefix(
    local: &mut File,
    remote: &mut RemoteFile,
    confirmed: u64,
    offset: u64,
    total: u64,
    ctl: &Control,
) -> Result<()> {
    ensure!(
        confirmed <= offset
            && offset <= total
            && offset - confirmed <= UPLOAD_CHECKPOINT + (WINDOW * BLOCK) as u64,
        tr(
            "上传临时文件长度异常，请重新添加任务",
            "Unexpected temporary upload length. Add the transfer again."
        )
    );
    check_partial(local, remote, confirmed, total, ctl, false).await?;
    if confirmed == offset {
        return Ok(());
    }
    let mut remaining = offset - confirmed;
    let mut a = vec![0; BLOCK];
    let mut b = vec![0; BLOCK];
    while remaining > 0 {
        ctl.checkpoint().await?;
        let n = remaining.min(BLOCK as u64) as usize;
        local.read_exact(&mut a[..n]).await?;
        remote.read_exact(&mut b[..n]).await?;
        ensure!(
            a[..n] == b[..n],
            tr(
                "上传临时文件内容不完整，请重新添加任务",
                "The temporary upload contains a gap or changed bytes. Add the transfer again."
            )
        );
        remaining -= n as u64;
    }
    Ok(())
}

async fn copy_upload(
    source: &mut File,
    output: &RemoteFile,
    name: &str,
    total: u64,
    ctl: &Control,
    resume: &mut Resume,
    append: bool,
) -> Result<()> {
    // APPEND may ignore the offset, so only a fresh, exclusively created
    // temporary file is eligible for concurrent writes.
    let window = if append { 1 } else { WINDOW };
    let block = BLOCK.min(output.write_limit());
    ensure!(
        block != 0,
        tr("服务器写入限制无效", "Invalid server write limit.")
    );
    let mut done = resume.confirmed;
    let mut scheduled = done;
    let mut pending = FuturesOrdered::new();
    let mut last = Instant::now();
    ctl.progress(name, done, total);
    while done < total {
        while scheduled < total && pending.len() < window {
            ctl.checkpoint().await?;
            let at = scheduled;
            let len = (total - at).min(block as u64) as usize;
            let mut bytes = vec![0; len];
            source.read_exact(&mut bytes).await?;
            pending.push_back(async move {
                ctl.checkpoint().await?;
                output.write_at(at, bytes).await?;
                Ok::<_, anyhow::Error>(at + len as u64)
            });
            scheduled += len as u64;
        }
        done = next_reply(&mut pending, ctl).await?;
        if done - resume.confirmed >= UPLOAD_CHECKPOINT {
            resume.confirmed = done;
            ctl.persist(resume).await?;
        }
        if last.elapsed() >= Duration::from_millis(100) {
            ctl.progress(name, done, total);
            last = Instant::now();
        }
    }
    ctl.checkpoint().await
}

fn candidate(dir: &Path, name: &str, index: u32) -> PathBuf {
    if index == 0 {
        return dir.join(name);
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or(name);
    dir.join(format!("{stem} ({index}){}", &name[stem.len()..]))
}

// Windows rename replaces existing files. MoveFileW without any replacement
// flags instead publishes in the same directory or fails on a name collision.
#[cfg(windows)]
async fn move_new(temp: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    // Both paths share the canonicalized (verbatim) download directory, so
    // the extended-length prefix survives conversion to native UTF-16.
    let encode = |path: &Path| -> io::Result<Vec<u16>> {
        let mut words: Vec<u16> = path.as_os_str().encode_wide().collect();
        if words.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }
        words.push(0);
        Ok(words)
    };
    let from = encode(temp)?;
    let to = encode(target)?;
    tokio::task::spawn_blocking(move || {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
        }
        // SAFETY: The two NUL-terminated UTF-16 buffers remain alive and
        // immutable for the entire synchronous call. No pointer is retained.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(80 | 183) => Err(ErrorKind::AlreadyExists.into()),
                _ => Err(err),
            };
        }
        Ok(())
    })
    .await?
}

#[cfg(not(windows))]
async fn move_new(temp: &Path, target: &Path) -> io::Result<()> {
    fs::hard_link(temp, target).await?;
    let _ = fs::remove_file(temp).await;
    Ok(())
}

async fn publish_local(
    temp: &Path,
    dir: &Path,
    name: &str,
    id: [u8; 32],
    total: u64,
) -> Result<PathBuf> {
    let attrs = fs::symlink_metadata(temp).await?;
    local_file(&attrs)?;
    ensure!(
        local_identity(&attrs) == id && attrs.len() == total,
        tr("下载临时文件已改变", "The temporary download file changed.")
    );
    for i in 0..10_000 {
        let target = candidate(dir, name, i);
        match move_new(temp, &target).await {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e)
                if e.kind() == ErrorKind::PermissionDenied
                    && fs::symlink_metadata(&target).await.is_ok() =>
            {
                continue;
            }
            Err(e) => {
                return Err(e).context(tr(
                    "无法保存下载文件，请检查目标目录权限",
                    "Could not save the download. Check destination directory permissions.",
                ));
            }
        }
    }
    bail!(tr(
        "同名文件过多，请更换下载目录",
        "Too many files with this name. Choose another download directory."
    ))
}

async fn download(
    sftp: &SftpSession,
    path: &str,
    dir: &Path,
    ctl: &Control,
    resume: &mut Resume,
) -> Result<()> {
    ensure!(
        path.starts_with('/') && !path.contains('\0'),
        tr("远程路径无效", "Invalid remote path")
    );
    let actual = fs::canonicalize(dir)
        .await
        .context(tr("下载目录不可用", "Download directory unavailable"))?;
    ensure!(
        actual == dir,
        tr(
            "本地下载目录已改变，请核对后重新添加",
            "The local download directory changed. Check it and add the transfer again."
        )
    );
    let dir = actual;
    let name = download_name(path);
    let attrs = sftp.symlink_metadata(path).await?;
    let total = remote_file(&attrs)?;
    let stamp = download_stamp(path, &dir, &attrs)?;
    let (state, suffix) = resume.prepare(stamp)?;
    let temp = dir.join(suffix);
    let mut src = sftp.open(path).await?;
    ensure!(
        download_stamp(path, &dir, &src.metadata().await?)? == stamp,
        tr("下载源已改变", "The download source changed.")
    );
    let mut dst = open_local(&temp, true, resume.nonce.is_none())
        .await
        .with_context(|| {
            if resume.nonce.is_some() {
                tr("无法打开下载临时文件，若上次已完成请先核对目标文件", "Could not open the temporary file. Check whether the download already finished.")
            } else {
                tr("无法创建下载临时文件", "Could not create the temporary download file.")
            }
        })?;
    let partial = dst.metadata().await?;
    let id = local_identity(&partial);
    ensure!(
        resume.nonce.is_none() || resume.local_temp == Some(id),
        tr(
            "下载临时文件已替换，请重新添加任务",
            "The temporary download file was replaced. Add the transfer again."
        )
    );
    *resume = Resume {
        local_temp: Some(id),
        ..state
    };
    ctl.persist(resume).await?;
    let offset = partial.len();
    ensure!(
        offset == 0 || attrs.mtime.is_some(),
        tr(
            "服务器未提供修改时间，无法校验断点",
            "The server did not provide a modification time. Cannot verify the resume point."
        )
    );
    check_partial(&mut dst, &mut src, offset, total, ctl, true).await?;
    copy_download(&src, &mut dst, &name, offset, total, ctl).await?;
    dst.sync_all().await?;
    ctl.checkpoint().await?;
    ensure!(
        dst.metadata().await?.len() == total,
        tr("下载文件长度校验失败", "Downloaded file size mismatch")
    );
    ensure!(
        download_stamp(path, &dir, &src.metadata().await?)? == stamp,
        tr("下载源已改变", "The download source changed.")
    );
    src.close().await?;
    ensure!(
        download_stamp(path, &dir, &sftp.symlink_metadata(path).await?)? == stamp,
        tr("下载源已替换", "The download source was replaced.")
    );
    drop(dst);
    let target = publish_local(&temp, &dir, &name, id, total).await?;
    let final_name = target.file_name().and_then(|n| n.to_str()).unwrap_or(&name);
    ctl.progress(final_name, total, total);
    Ok(())
}

async fn reject_existing(sftp: &SftpSession, target: &str) -> Result<()> {
    match sftp.symlink_metadata(target).await {
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => bail!(tr(
            "服务器上已有同名文件或链接，上传不会覆盖",
            "A file or link with this name exists on the server. Nothing was overwritten."
        )),
    }
}

async fn open_upload(sftp: &SftpSession, temp: &str, create: bool) -> Result<RemoteFile> {
    if !create {
        remote_file(&sftp.symlink_metadata(temp).await?)?;
    }
    let flags = if create {
        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE
    } else {
        OpenFlags::READ | OpenFlags::WRITE | OpenFlags::APPEND
    };
    Ok(sftp
        .open_with_flags_and_attributes(
            temp,
            flags,
            FileAttributes {
                permissions: Some(0o600),
                ..Default::default()
            },
        )
        .await?)
}

fn upload_size(attrs: &FileAttributes) -> Result<u64> {
    let size = remote_file(attrs)?;
    ensure!(
        attrs.permissions.is_some_and(|mode| mode & 0o077 == 0),
        tr(
            "服务器没有为临时文件设置仅本人可读写权限，已停止上传",
            "Upload stopped. The server did not restrict the temporary file to its owner."
        )
    );
    Ok(size)
}

#[derive(Debug)]
pub(crate) struct UnconfirmedUpload(pub String);

impl std::fmt::Display for UnconfirmedUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

async fn upload(
    sftp: &SftpSession,
    path: &Path,
    dir: &str,
    source: &crate::files::UploadSource,
    ctl: &Control,
    resume: &mut Resume,
) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .context(tr("本地文件名无效", "Invalid local file name"))?;
    let target = child(dir, name)?;
    let mut src = open_local(path, false, false).await?;
    source.verify_file(&src).await?;
    let attrs = src.metadata().await?;
    let total = attrs.len();
    let stamp = upload_stamp(path, &target, &attrs)?;
    let (state, suffix) = resume.prepare(stamp)?;
    let temp = child(dir, &suffix)?;
    reject_existing(sftp, &target).await.with_context(|| {
        crate::trf!(
            "请先核对远端目标 {target}",
            "Check the remote destination {target} first."
        )
    })?;
    let append = resume.nonce.is_some();
    crate::files::require_directory(sftp, dir).await?;
    ctl.checkpoint().await?;
    let mut dst = open_upload(sftp, &temp, !append).await?;
    *resume = state;
    if !append {
        ctl.persist(resume).await?;
    }
    let offset = upload_size(&dst.metadata().await?)?;
    verify_upload_prefix(&mut src, &mut dst, resume.confirmed, offset, total, ctl).await?;
    if resume.confirmed != offset {
        resume.confirmed = offset;
        ctl.persist(resume).await?;
    }
    copy_upload(&mut src, &dst, name, total, ctl, resume, append).await?;
    timeout(WRITE_TIMEOUT, dst.flush()).await??;
    ensure!(
        upload_size(&dst.metadata().await?)? == total,
        tr("上传文件长度校验失败", "Uploaded file size mismatch")
    );
    timeout(WRITE_TIMEOUT, dst.close()).await??;
    ctl.checkpoint().await?;
    ensure!(
        upload_stamp(path, &target, &src.metadata().await?)? == stamp,
        tr("上传源已改变", "The upload source changed.")
    );
    ensure!(
        upload_stamp(path, &target, &fs::symlink_metadata(path).await?)? == stamp,
        tr("上传源已替换", "The upload source was replaced.")
    );
    ensure!(
        upload_size(&sftp.symlink_metadata(temp.as_str()).await?)? == total,
        tr("上传临时文件已改变", "The temporary upload file changed.")
    );
    reject_existing(sftp, &target).await?;
    crate::files::require_directory(sftp, dir).await?;
    ctl.checkpoint().await?;
    // Standard SFTP v3 RENAME rejects existing destinations. Never opt into
    // the replacing posix-rename@openssh.com extension.
    sftp.rename(temp.as_str(), target.as_str())
        .await
        .map_err(|e| {
            // A timeout after RENAME is not safe to retry. Keep its diagnostic
            // without exposing the transport error as a retryable source.
            anyhow::Error::msg(UnconfirmedUpload(crate::trf!(
                "无法确认上传结果，请先核对目标文件 {target}。不会自动重试发布 · {e}",
                "Upload not confirmed. Check {target} first. Finalizing the upload will not be retried automatically. {e}"
            )))
        })?;
    ctl.progress(name, total, total);
    Ok(())
}

pub async fn run(sftp: &SftpSession, job: &Job, ctl: &Control, resume: &mut Resume) -> Result<()> {
    ctl.checkpoint().await?;
    job.validate_parent().await?;
    match job {
        Job::Download { path, dir } => download(sftp, path, dir, ctl, resume).await,
        Job::Upload { path, dir, source } => upload(sftp, path, dir, source, ctl, resume).await,
    }
}

// High-level SFTP file reads and writes stringify the underlying errors
// into io::ErrorKind::Other. Match only known transport failures.
fn sftp_disconnected(message: &str) -> bool {
    matches!(message, "session closed" | "sender dropped" | "Timeout")
        || [
            "SendError: ",
            "RecvError: ",
            "I/O: ",
            "No connection: ",
            "Connection lost: ",
        ]
        .iter()
        .any(|prefix| message.starts_with(prefix))
}

pub fn retryable(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        if let Some(err) = cause.downcast_ref::<SftpError>() {
            return match err {
                SftpError::Status(status) => matches!(
                    status.status_code,
                    StatusCode::NoConnection | StatusCode::ConnectionLost
                ),
                SftpError::Timeout | SftpError::IO(_) => true,
                SftpError::UnexpectedBehavior(message) => sftp_disconnected(message),
                _ => false,
            };
        }
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            if io.kind() == ErrorKind::Other {
                return sftp_disconnected(&io.to_string());
            }
            return matches!(
                io.kind(),
                ErrorKind::ConnectionAborted
                    | ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::NotConnected
                    | ErrorKind::NetworkDown
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
                    | ErrorKind::Interrupted
                    | ErrorKind::UnexpectedEof
            );
        }
        cause.is::<tokio::time::error::Elapsed>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_refuses_public_partial_files_and_names_the_recovery_path() {
        let mut attrs = FileAttributes {
            permissions: Some(0o100600),
            size: Some(32),
            ..Default::default()
        };
        assert_eq!(upload_size(&attrs).unwrap(), 32);
        attrs.permissions = Some(0o100644);
        assert!(upload_size(&attrs).is_err());
        let (state, name) = Resume::default().prepare([3; 32]).unwrap();
        assert!(state.validate(false).is_ok());
        assert!(state.validate(true).is_err());
        let job = Job::Upload {
            path: "a".into(),
            dir: "/data".into(),
            source: Default::default(),
        };
        assert_eq!(state.temporary(&job), Some(format!("/data/{name}")));
    }

    #[test]
    fn confirmed_upload_prefix_survives_restore_but_never_applies_to_downloads() {
        let (mut upload, _) = Resume::default().prepare([7; 32]).unwrap();
        upload.confirmed = UPLOAD_CHECKPOINT;
        let restored: Resume =
            serde_json::from_value(serde_json::to_value(&upload).unwrap()).unwrap();
        restored.validate(false).unwrap();
        assert_eq!(
            restored.prepare([7; 32]).unwrap().0.confirmed,
            UPLOAD_CHECKPOINT
        );

        upload.local_temp = Some([4; 32]);
        assert!(upload.validate(true).is_err());
        let mut legacy = serde_json::to_value(&upload).unwrap();
        legacy.as_object_mut().unwrap().remove("confirmed");
        let restored: Resume = serde_json::from_value(legacy).unwrap();
        restored.validate(true).unwrap();
        assert_eq!(restored.confirmed, 0);
    }

    #[test]
    fn checkpoints_are_bound_to_one_source_and_destination() {
        let attrs = FileAttributes {
            size: Some(1024),
            mtime: Some(1700000400),
            permissions: Some(0o100644),
            ..Default::default()
        };
        let dir = Path::new("downloads");
        let stamp = download_stamp("/src/a", dir, &attrs).unwrap();
        let (state, temp) = Resume::default().prepare(stamp).unwrap();
        let saved = serde_json::to_string(&state).unwrap();
        let restored: Resume = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.prepare(stamp).unwrap().1, temp);
        assert!(!saved.contains("/src/"));
        assert!(
            restored
                .prepare(download_stamp("/src/b", dir, &attrs).unwrap())
                .is_err()
        );
        assert!(
            restored
                .prepare(download_stamp("/src/a", Path::new("elsewhere"), &attrs).unwrap())
                .is_err()
        );
        let mut changed = attrs;
        changed.mtime = Some(1700000401);
        assert!(
            restored
                .prepare(download_stamp("/src/a", dir, &changed).unwrap())
                .is_err()
        );
        changed.permissions = Some(0o120777);
        assert!(download_stamp("/src/a", dir, &changed).is_err());
    }

    #[test]
    fn bounded_partial_validation_always_includes_the_seam() {
        for len in [1u64, 9000, 12288, 12289, 1 << 32, 1 << 44] {
            let checks = probes(len, BLOCK);
            assert_eq!(checks[0].0, 0);
            assert!(checks.iter().map(|p| p.1).sum::<usize>() <= 3 * SAMPLE);
            let &(last, n) = checks.last().unwrap();
            assert_eq!(last + n as u64, len);
        }
        assert!(probes(0, BLOCK).is_empty());
        assert_eq!(probes(65536, 512).last(), Some(&(65024, 512)));
        assert!(download_name(&"界".repeat(150)).len() <= 230);
        assert_eq!(
            candidate(Path::new("d"), "报告.log", 3),
            Path::new("d").join("报告 (3).log")
        );
        assert_eq!(
            candidate(Path::new("d"), ".bashrc", 1),
            Path::new("d").join(".bashrc (1)")
        );
    }

    #[test]
    fn only_disconnects_and_temporary_io_errors_are_retryable() {
        assert!(retryable(
            &anyhow::Error::from(io::Error::from(ErrorKind::BrokenPipe)).context("写入远端")
        ));
        assert!(retryable(&SftpError::Timeout.into()));
        assert!(retryable(&io::Error::other("session closed").into()));
        assert!(!retryable(
            &io::Error::other("Permission denied: forbidden").into()
        ));
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::AlreadyExists,
            ErrorKind::NotFound,
        ] {
            assert!(!retryable(&io::Error::from(kind).into()));
        }
        assert!(!retryable(&anyhow::anyhow!("取消")));
    }

    #[tokio::test]
    async fn publish_never_replaces_an_existing_file() -> Result<()> {
        let (_, nonce) = Resume::default().prepare([1; 32])?;
        let root = std::env::temp_dir().join(nonce);
        fs::create_dir(&root).await?;
        let final_path = root.join("report.txt");
        let temp = root.join(".pending");
        fs::write(&final_path, b"original").await?;
        {
            let mut initial = open_local(&temp, true, true).await?;
            initial.write_all(b"part").await?;
            initial.flush().await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    initial.metadata().await?.permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        {
            let mut local = open_local(&temp, true, false).await?;
            local.seek(SeekFrom::Start(0)).await?;
            local.write_all(b"ial").await?;
            local.flush().await?;
            local.sync_all().await?;
        }
        let id = local_identity(&fs::metadata(&temp).await?);
        assert!(
            publish_local(&temp, &root, "report.txt", id, 8)
                .await
                .is_err()
        );
        let published = publish_local(&temp, &root, "report.txt", id, 7).await?;
        assert_eq!(published, root.join("report (1).txt"));
        assert_eq!(fs::read(&final_path).await?, b"original");
        assert_eq!(fs::read(&published).await?, b"partial");
        assert!(!temp.exists());
        fs::remove_file(published).await?;
        fs::remove_file(final_path).await?;
        fs::remove_dir(root).await?;
        Ok(())
    }
}

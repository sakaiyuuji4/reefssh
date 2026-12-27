//! A preview keeps line fingerprints, not an open handle or another text cache.
//! Small equal-length edits use one byte range. Larger edits and resizes use a staged splice.
use super::*;
use std::collections::VecDeque;

type Hash = [u8; 32];

#[derive(Clone, Default)]
pub(super) struct Lines {
    pub(super) editable: bool,
    seen: VecDeque<(u64, Hash)>,
}

impl Lines {
    pub(super) fn new() -> Self {
        Self {
            editable: true,
            seen: VecDeque::new(),
        }
    }

    pub(super) fn record(&mut self, mut offset: u64, text: &str, reverse: bool) {
        // Retain at least the UI's 2,000 visible lines; one page has at most ten.
        const KEEP: usize = 2000;
        if !self.editable {
            return;
        }
        for (i, line) in text.split_inclusive('\n').enumerate() {
            let record = (offset, Sha256::digest(line.as_bytes()).into());
            if reverse {
                self.seen.insert(i, record);
                if self.seen.len() > KEEP {
                    self.seen.pop_back();
                }
            } else {
                self.seen.push_back(record);
                if self.seen.len() > KEEP {
                    self.seen.pop_front();
                }
            }
            offset += line.len() as u64;
        }
    }

    fn matches(&self, mut offset: u64, original: &str, size: u64) -> bool {
        if !self.editable || offset > size || original.len() as u64 > size - offset {
            return false;
        }
        if original.is_empty() {
            return size == 0;
        }
        let mut seen = self.seen.iter().skip_while(move |(pos, _)| *pos < offset);
        for line in original.split_inclusive('\n') {
            let digest: Hash = Sha256::digest(line.as_bytes()).into();
            if seen.next() != Some(&(offset, digest)) {
                return false;
            }
            offset += line.len() as u64;
        }
        true
    }
}

fn conflict() -> &'static str {
    tr(
        "远程文件已改变，请刷新预览后再编辑",
        "Remote file changed. Refresh before editing.",
    )
}

fn replacement(original: &str, text: &str, at_start: bool, has_suffix: bool) -> Result<Vec<u8>> {
    as_text(text.as_bytes())?;
    let mut data = String::new();
    let mut text = text;
    if at_start && original.starts_with(BOM) {
        data.push_str(BOM);
        text = text.strip_prefix(BOM).unwrap_or(text);
    }
    let crlf = original.contains("\r\n")
        && original
            .split_inclusive('\n')
            .all(|line| !line.ends_with('\n') || line.ends_with("\r\n"));
    if crlf {
        data.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    } else {
        data.push_str(text);
    }
    // A nonempty replacement must not consume the first line outside the edit.
    if has_suffix && !text.is_empty() && !text.ends_with('\n') {
        data.push_str(if original.ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        });
    }
    as_text(data.as_bytes())?;
    Ok(data.into_bytes())
}

async fn io<T>(op: impl Future<Output = std::io::Result<T>>) -> Result<T> {
    Ok(timeout(SAVE_IDLE, op).await.context(tr(
        "等待文件读写确认超时",
        "Timed out waiting for file I/O.",
    ))??)
}

async fn regular(sftp: &SftpSession, path: &str) -> Result<FileAttributes> {
    ensure!(remote_path(path), tr("文件路径无效", "Invalid file path."));
    let attrs = file_request(sftp.symlink_metadata(path)).await?;
    ensure!(
        attrs.file_type().is_file()
            && attrs.size.is_some()
            && file_request(sftp.canonicalize(path)).await? == path,
        tr(
            "只能编辑真实路径下的普通文件，不能编辑链接",
            "Edit regular files at their real path, not symlinks."
        )
    );
    Ok(attrs)
}

fn same_access(a: &FileAttributes, b: &FileAttributes) -> bool {
    a.file_type().is_file() && a.permissions == b.permissions && a.uid == b.uid && a.gid == b.gid
}

fn unchanged(a: &FileAttributes, b: &FileAttributes) -> bool {
    same_access(a, b) && a.size == b.size && a.mtime == b.mtime
}

async fn writable(sftp: &SftpSession, path: &str, attrs: &FileAttributes) -> Result<RemoteFile> {
    let file = file_request(sftp.open_with_flags(path, OpenFlags::READ | OpenFlags::WRITE))
        .await
        .context(tr(
            "无法打开文件，请检查写权限",
            "Check file write permissions.",
        ))?;
    ensure!(
        unchanged(&file_request(file.metadata()).await?, attrs),
        conflict()
    );
    Ok(file)
}

async fn match_bytes(file: &mut RemoteFile, offset: u64, expected: &[u8]) -> Result<()> {
    io(file.seek(SeekFrom::Start(offset))).await?;
    let mut buf = vec![0; expected.len().clamp(1, 32 * 1024)];
    for chunk in expected.chunks(buf.len()) {
        io(file.read_exact(&mut buf[..chunk.len()])).await?;
        ensure!(&buf[..chunk.len()] == chunk, conflict());
    }
    Ok(())
}

async fn write(file: &mut RemoteFile, data: &[u8]) -> Result<()> {
    for chunk in data.chunks(32 * 1024) {
        io(file.write_all(chunk)).await?;
    }
    Ok(())
}

async fn finish(mut file: RemoteFile) -> Result<()> {
    io(file.flush()).await?;
    file_request(file.sync_all()).await?;
    io(file.close()).await
}

pub(super) async fn save(
    sftp: &SftpSession,
    cursor: Option<&Preview>,
    path: &str,
    cmd: &Value,
) -> Result<()> {
    let invalid = tr(
        "预览片段已失效，请刷新",
        "Stale preview segment. Refresh the file.",
    );
    let cursor = cursor.context(invalid)?;
    let offset = cmd["offset"].as_u64().context(invalid)?;
    let original = field(cmd, "original")?;
    ensure!(
        path == cursor.path
            && cmd["token"].as_u64() == Some(cursor.token)
            && matches!(cursor.mode.as_str(), "head" | "tail")
            && original.len() <= MAX_TEXT
            && cursor.lines.matches(offset, original, cursor.end),
        invalid
    );
    let data = replacement(
        original,
        field(cmd, "text")?,
        offset == 0,
        offset + (original.len() as u64) < cursor.end,
    )?;
    let original = original.as_bytes();
    let attrs = regular(sftp, path).await?;
    ensure!(cursor.unchanged(&attrs), conflict());
    let mut file = writable(sftp, path, &attrs).await?;
    match_bytes(&mut file, offset, original).await?;
    if data == original {
        return io(file.close()).await;
    }
    // Avoid leaving a partially patched range if a later write fails.
    if data.len() != original.len() || data.len() > 32 * 1024 {
        let source = Source::Splice {
            file,
            offset,
            original,
            data: &data,
        };
        return staged(sftp, path, &attrs, source).await.map(|_| ());
    }
    ensure!(unchanged(&regular(sftp, path).await?, &attrs), conflict());
    io(file.seek(SeekFrom::Start(offset))).await?;
    let confirmed: Result<()> = async {
        write(&mut file, &data).await?;
        finish(file).await?;
        let after = regular(sftp, path).await?;
        ensure!(
            same_access(&after, &attrs) && after.size == attrs.size,
            conflict()
        );
        let mut check = file_request(sftp.open(path)).await?;
        match_bytes(&mut check, offset, &data).await?;
        io(check.close()).await?;
        ensure!(unchanged(&regular(sftp, path).await?, &after), conflict());
        Ok(())
    }
    .await;
    confirmed.context(UnconfirmedSave)
}

enum Source<'a> {
    Whole {
        expected: Hash,
        reader: &'a mut (dyn AsyncRead + Unpin + Send),
    },
    Splice {
        file: RemoteFile,
        offset: u64,
        original: &'a [u8],
        data: &'a [u8],
    },
}

pub(crate) async fn replace_remote(
    sftp: &SftpSession,
    path: &str,
    expected_sha256: &Hash,
    data: &mut (impl AsyncRead + Unpin + Send),
) -> Result<Hash> {
    let attrs = regular(sftp, path).await?;
    // Directory write access alone must not bypass a read-only target.
    io(writable(sftp, path, &attrs).await?.close()).await?;
    staged(
        sftp,
        path,
        &attrs,
        Source::Whole {
            expected: *expected_sha256,
            reader: data,
        },
    )
    .await
}

// Stream untouched bytes through a bounded buffer. Hash the outgoing file and,
// when splicing, the corresponding bytes of the original in the same pass.
async fn pump(
    from: &mut (impl AsyncRead + Unpin + ?Sized),
    mut to: Option<&mut RemoteFile>,
    hash: &mut Sha256,
    mut original: Option<&mut Sha256>,
) -> Result<u64> {
    let mut buf = vec![0u8; 32 * 1024];
    let mut total = 0;
    loop {
        let n = io(from.read(&mut buf)).await?;
        if n == 0 {
            return Ok(total);
        }
        let data = &buf[..n];
        if let Some(out) = to.as_deref_mut() {
            write(out, data).await?;
        }
        hash.update(data);
        if let Some(old) = original.as_deref_mut() {
            old.update(data);
        }
        total += n as u64;
    }
}

async fn stage_contents(
    source: Source<'_>,
    temp: &mut RemoteFile,
    old_len: u64,
) -> Result<(Hash, Hash, u64)> {
    let mut new = Sha256::new();
    let (expected, len) = match source {
        Source::Whole { expected, reader } => {
            (expected, pump(reader, Some(temp), &mut new, None).await?)
        }
        Source::Splice {
            mut file,
            offset,
            original,
            data,
        } => {
            let mut old = Sha256::new();
            io(file.seek(SeekFrom::Start(0))).await?;
            let n = pump(
                &mut (&mut file).take(offset),
                Some(temp),
                &mut new,
                Some(&mut old),
            )
            .await?;
            ensure!(n == offset, conflict());
            match_bytes(&mut file, offset, original).await?;
            old.update(original);
            write(temp, data).await?;
            new.update(data);
            let tail = old_len - offset - original.len() as u64;
            let n = pump(
                &mut (&mut file).take(tail),
                Some(temp),
                &mut new,
                Some(&mut old),
            )
            .await?;
            io(file.close()).await?;
            ensure!(n == tail, conflict());
            (old.finalize().into(), offset + data.len() as u64 + tail)
        }
    };
    io(temp.flush()).await?;
    Ok((expected, new.finalize().into(), len))
}

async fn verify(
    sftp: &SftpSession,
    path: &str,
    meta: &FileAttributes,
    len: u64,
    expected: &Hash,
) -> Result<FileAttributes> {
    let before = regular(sftp, path).await?;
    ensure!(
        same_access(&before, meta) && before.size == Some(len),
        conflict()
    );
    let mut file = file_request(sftp.open(path)).await?;
    ensure!(
        unchanged(&before, &file_request(file.metadata()).await?),
        conflict()
    );
    let mut digest = Sha256::new();
    let n = pump(&mut (&mut file).take(len), None, &mut digest, None).await?;
    io(file.close()).await?;
    let hash: Hash = digest.finalize().into();
    ensure!(
        n == len && hash == *expected && unchanged(&regular(sftp, path).await?, &before),
        conflict()
    );
    Ok(before)
}

fn sibling(path: &str, ext: &str) -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| {
        anyhow::anyhow!(tr(
            "无法创建临时文件名",
            "Cannot create a temporary filename."
        ))
    })?;
    child(
        parent(path),
        &format!(".reefssh-{:032x}.{ext}", u128::from_be_bytes(bytes)),
    )
}

async fn match_access(file: &RemoteFile, original: &FileAttributes) -> Result<()> {
    let mode = original.permissions.context(conflict())?;
    ensure!(
        mode & 0o7000 == 0 && original.uid.is_some() && original.gid.is_some(),
        tr(
            "无法安全保留文件权限，已取消保存",
            "Cannot safely preserve file permissions."
        )
    );
    let actual = file_request(file.metadata()).await?;
    if actual.uid != original.uid || actual.gid != original.gid {
        let mut owner = FileAttributes::empty();
        owner.uid = original.uid;
        owner.gid = original.gid;
        file_request(file.set_metadata(owner)).await.context(tr(
            "无法保留文件归属，已取消保存",
            "Cannot preserve ownership. Save cancelled.",
        ))?;
    }
    let mut permissions = FileAttributes::empty();
    permissions.permissions = Some(mode & 0o777);
    file_request(file.set_metadata(permissions)).await?;
    ensure!(
        same_access(&file_request(file.metadata()).await?, original),
        conflict()
    );
    Ok(())
}

async fn staged(
    sftp: &SftpSession,
    path: &str,
    attrs: &FileAttributes,
    source: Source<'_>,
) -> Result<Hash> {
    let temp = sibling(path, "part")?;
    let old_len = attrs.size.context(conflict())?;
    let mut private = FileAttributes::empty();
    private.permissions = Some(0o600);
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let mut file = file_request(sftp.open_with_flags_and_attributes(temp.as_str(), flags, private))
        .await
        .context(tr(
            "无法创建临时文件，请检查目录写权限",
            "Cannot create a temporary file. Check directory permissions.",
        ))?;
    let mut published = false;
    let result = async {
        let (old, new, len) = stage_contents(source, &mut file, old_len).await?;
        match_access(&file, attrs).await?;
        finish(file).await?;
        let ready = verify(sftp, &temp, attrs, len, &new).await?;
        let current = verify(sftp, path, attrs, old_len, &old).await?;
        ensure!(
            unchanged(attrs, &current) && unchanged(&regular(sftp, &temp).await?, &ready),
            conflict()
        );

        // Only an unadvertised extension permits a v3 fallback. A timeout may
        // mean the replacement already happened; never replay that request.
        if file_request(sftp.posix_rename(&temp, path))
            .await
            .context(UnconfirmedSave)?
        {
            published = true;
            verify(sftp, path, attrs, len, &new)
                .await
                .context(UnconfirmedSave)?;
        } else {
            let backup = sibling(path, "bak")?;
            let recovery = || {
                crate::trf!(
                    "请核对原文件及备份路径 {backup}",
                    "Check the original file and backup path {backup}"
                )
            };
            require_absent(sftp, &backup).await?;
            file_request(sftp.rename(path, backup.as_str()))
                .await
                .with_context(recovery)
                .context(UnconfirmedSave)?;
            // Standard v3 renames do not replace a competing file. Only roll
            // back into a vacant name, leaving the backup for manual recovery
            // if any writer has claimed the old path in the meantime.
            let swap: Result<()> = async {
                let moved = regular(sftp, &backup).await?;
                ensure!(unchanged(attrs, &moved), conflict());
                file_request(sftp.rename(temp.as_str(), path)).await?;
                Ok(())
            }
            .await;
            if let Err(error) = swap {
                if require_absent(sftp, path).await.is_ok()
                    && file_request(sftp.rename(backup.as_str(), path))
                        .await
                        .is_ok()
                {
                    return Err(error.context(tr(
                        "替换失败，已恢复原文件",
                        "Replacement failed. Original file restored.",
                    )));
                }
                return Err(error.context(recovery()).context(UnconfirmedSave));
            }
            published = true;
            let check: Result<()> = async {
                verify(sftp, path, attrs, len, &new).await?;
                let previous = verify(sftp, &backup, attrs, old_len, &old).await?;
                ensure!(unchanged(attrs, &previous), conflict());
                file_request(sftp.remove_file(backup.as_str())).await?;
                Ok(())
            }
            .await;
            check.with_context(recovery).context(UnconfirmedSave)?;
        }
        Ok(new)
    }
    .await;
    if result.is_err() && !published {
        let _ = file_request(sftp.remove_file(temp)).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_lines_have_to_match_the_loaded_bytes_and_exact_offsets() {
        let mut lines = Lines::new();
        lines.record(7, "end", true);
        lines.record(0, "甲\r\nb\n", true);
        assert!(lines.matches(5, "b\nend", 10));
        assert!(lines.matches(0, "甲\r\n", 10));
        assert!(!lines.matches(0, "甲\n", 10));
        assert!(!lines.matches(5, "d\n", 10));
        assert!(!lines.matches(8, "nd", 10));
        assert!(!lines.matches(7, "", 10));
        assert!(!lines.matches(u64::MAX, "abc", 10));
        assert!(Lines::new().matches(0, "", 0));
        assert!(!Lines::default().matches(0, "", 0));
    }

    #[test]
    fn splice_respects_bom_newline_style_deletion_and_suffix() {
        let edit =
            |a, b, first, rest| String::from_utf8(replacement(a, b, first, rest).unwrap()).unwrap();
        assert_eq!(edit("\u{feff}a\r\n", "新\n", true, true), "\u{feff}新\r\n");
        assert_eq!(edit("\u{feff}a\n", "", true, true), BOM);
        assert_eq!(edit("old\r\n", "", false, true), "");
        assert_eq!(edit("old\r\n", "new", false, true), "new\r\n");
        assert_eq!(edit("a\r\nb\n", "x\r\ny\n", false, true), "x\r\ny\n");
        assert_eq!(edit("tail", "new", false, false), "new");
        assert!(replacement("a", "x\0y", false, false).is_err());
    }
}

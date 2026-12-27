//! A preview keeps line fingerprints, not an open handle or another text cache.
//! All edits upload just the replacement bytes. The remote helper builds the
//! new inode and checks both names on either side of a single atomic exchange.
use super::*;
use crate::connection::Emit;
use crate::connection::Session;
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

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

async fn finish(mut file: RemoteFile) -> Result<()> {
    io(file.flush()).await?;
    file_request(file.sync_all()).await?;
    io(file.close()).await
}

// Keep slow splices off the directory browser. Dropping the connection also
// drops this set, so it cannot publish to a later session after reconnect.
#[derive(Default)]
pub(super) struct Edits {
    tasks: tokio::task::JoinSet<()>,
    current: Option<Arc<Control>>,
}

const PREPARING: u8 = 0;
const CANCELED: u8 = 1;
const COMMITTING: u8 = 2;
const DONE: u8 = 3;
struct Control {
    state: AtomicU8,
    path: String,
    token: u64,
    report: bool,
    emit: Emit,
}
impl Control {
    fn check(&self) -> Result<()> {
        ensure!(
            self.state.load(Ordering::Acquire) != CANCELED,
            tr("已取消保存，草稿已保留", "Save canceled. Draft kept.")
        );
        Ok(())
    }
    fn progress(&self, phase: &str) {
        if self.report {
            (self.emit)(
                json!({"type":"segmentProgress","path":self.path,"token":self.token,"phase":phase}),
            );
        }
    }
}

impl Edits {
    pub(super) fn handle(
        &mut self,
        session: &Arc<Session>,
        emit: &Emit,
        cursor: Option<&Preview>,
        cmd: Value,
    ) {
        while self.tasks.try_join_next().is_some() {}
        let path = cmd["path"].as_str().unwrap_or_default();
        let token = cmd["token"].as_u64().unwrap_or(0);
        if cmd["op"] == "cancelSegment" {
            if let Some(active) = &self.current
                && active.token == token
                && active.path == path
            {
                let _ = active.state.compare_exchange(
                    PREPARING,
                    CANCELED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            return;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|c| c.state.load(Ordering::Acquire) != DONE)
        {
            emit(
                json!({"type":"fileError","path":path,"op":"saveSegment","token":token,"text":tr("正在保存其他片段","Another edit is being saved.")}),
            );
            return;
        }
        let ctl = Arc::new(Control {
            state: AtomicU8::new(PREPARING),
            path: path.to_owned(),
            token,
            emit: emit.clone(),
            report: cmd["progress"] == true,
        });
        self.current = Some(ctl.clone());
        let session = session.clone();
        let cursor = cursor.cloned();
        self.tasks.spawn(async move {
            let result:Result<()> = async {
                ctl.check()?;
                let sftp=timeout(SAVE_IDLE,crate::connection::open_sftp(&session)).await??;
                let result=save(&session,&sftp,cursor.as_ref(),&ctl,&cmd).await;
                let _=timeout(Duration::from_secs(1),sftp.close()).await;
                result
            }.await;
            ctl.state.store(DONE,Ordering::Release);
            let event=match result {
                Ok(())=>json!({"type":"segmentSaved","path":ctl.path,"token":token}),
                Err(err)=>{
                    let denied=matches!(err.downcast_ref::<SftpError>(),Some(SftpError::Status(s)) if s.status_code == StatusCode::PermissionDenied)
                        ||err.downcast_ref::<std::io::Error>().is_some_and(|e|e.kind()==std::io::ErrorKind::PermissionDenied);
                    let unconfirmed=err.is::<UnconfirmedSave>();
                    let text=if denied && !unconfirmed {tr("权限不足，请检查文件与所在目录的读写权限","Permission denied. Check the file and folder permissions.").to_owned()}else{format!("{err:#}")};
                    json!({"type":"fileError","op":"saveSegment","path":ctl.path,"token":token,"text":text,"unconfirmed":unconfirmed})
                }
            };
            (ctl.emit)(event);
        });
    }
}

async fn save(
    session: &Session,
    sftp: &SftpSession,
    cursor: Option<&Preview>,
    ctl: &Control,
    cmd: &Value,
) -> Result<()> {
    let path = ctl.path.as_str();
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
    io(file.close()).await?;
    publish(
        session,
        sftp,
        path,
        &attrs,
        Edit {
            offset,
            removed: original.len() as u64,
            expected: Sha256::digest(original).into(),
        },
        &mut data.as_slice(),
        Some(ctl),
    )
    .await
    .map(|_| ())
}

struct Edit {
    offset: u64,
    removed: u64,
    expected: Hash,
}

pub(crate) async fn replace_remote(
    session: &Session,
    sftp: &SftpSession,
    path: &str,
    expected_sha256: &Hash,
    data: &mut (impl AsyncRead + Unpin + Send),
) -> Result<Hash> {
    let attrs = regular(sftp, path).await?;
    // Directory write access alone must not bypass a read-only target.
    io(writable(sftp, path, &attrs).await?.close()).await?;
    publish(
        session,
        sftp,
        path,
        &attrs,
        Edit {
            offset: 0,
            removed: attrs.size.context(conflict())?,
            expected: *expected_sha256,
        },
        data,
        None,
    )
    .await
}

fn unavailable() -> &'static str {
    tr(
        "服务器不支持安全保存，请保留草稿。需要 SSH 命令、Python 3、Linux 文件租约和原子交换",
        "Safe save unavailable. Keep your draft. Requires SSH exec, Python 3, Linux file leases and atomic exchange.",
    )
}

async fn reply(stream: &mut (impl AsyncRead + Unpin), expected: u8) -> Result<()> {
    // Heartbeats permit long local disk copies without an unbounded network wait.
    for _ in 0..600 {
        match io(stream.read_u8()).await? {
            b'.' => continue,
            b'B' => bail!(tr(
                "文件正在使用，请关闭占用程序后重试",
                "File in use. Close the other program and try again."
            )),
            b'C' => bail!(tr(
                "保存冲突，远程文件已改变",
                "Save conflict. The remote file changed."
            )),
            b'D' => bail!(tr(
                "权限不足或无法保留原文件权限",
                "Insufficient permissions or file permissions cannot be preserved."
            )),
            b'U' => bail!(unavailable()),
            b'E' => bail!(tr(
                "服务器写入失败，请检查剩余空间和文件状态",
                "Remote write failed. Check free space and the file."
            )),
            value if value == expected => return Ok(()),
            _ => bail!(tr("无法确认远端保存状态", "Invalid remote save response.")),
        }
    }
    bail!(tr("保存超时", "Save timed out."))
}

fn digest_text(hash: &Hash) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(64);
    for byte in hash {
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

async fn publish(
    session: &Session,
    sftp: &SftpSession,
    path: &str,
    attrs: &FileAttributes,
    edit: Edit,
    source: &mut (impl AsyncRead + Unpin + Send),
    ctl: Option<&Control>,
) -> Result<Hash> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!(unavailable()))?;
    let stem = format!(".reefssh-{:032x}", u128::from_be_bytes(nonce));
    let temp = child(parent(path), &format!("{stem}.part"))?;
    let backup = child(parent(path), &format!("{stem}.bak"))?;
    // No pathname, file content, or other user input is interpolated into shell code.
    // The SFTP-only, random patch name also proves that both channels see the same directory.
    let command = format!(
        "# REEFSSH_SAFE_SAVE_V1\npython3 -I -B -S -c '{}'",
        include_str!("publish.py").replace('\'', "'\\''")
    );
    let mut stream = timeout(SAVE_IDLE, async {
        let channel = session.channel_open_session().await?;
        channel.exec(true, command).await?;
        Ok::<_, russh::Error>(channel.into_stream())
    })
    .await
    .context(unavailable())?
    .context(unavailable())?;
    reply(&mut stream, b'R').await.context(unavailable())?;
    let mut private = FileAttributes::empty();
    private.permissions = Some(0o600);
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let mut file = file_request(sftp.open_with_flags_and_attributes(temp.as_str(), flags, private))
        .await
        .context(tr(
            "无法创建临时文件，请检查目录写权限",
            "Cannot create a temporary file. Check directory permissions.",
        ))?;
    let result = async {
        let mut hash = Sha256::new();
        let mut len = 0u64;
        let mut buf = vec![0; 32 * 1024];
        loop {
            if let Some(c) = ctl {
                c.check()?;
            }
            let n = io(source.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            io(file.write_all(&buf[..n])).await?;
            hash.update(&buf[..n]);
            len += n as u64;
        }
        finish(file).await?;
        if let Some(c) = ctl {
            c.check()?;
            c.progress("building");
        }
        let hash: Hash = hash.finalize().into();
        let request = json!({
            "path":path,"stem":stem,"size":attrs.size,"mode":attrs.permissions,"uid":attrs.uid,
            "gid":attrs.gid,"mtime":attrs.mtime,
            "offset":edit.offset,"remove":edit.removed,"length":len,
            "expected":digest_text(&edit.expected),"digest":digest_text(&hash)
        });
        io(stream.write_all(format!("{request}\n").as_bytes())).await?;
        reply(&mut stream, b'P').await?;
        ensure!(unchanged(attrs, &regular(sftp, path).await?), conflict());
        if let Some(c) = ctl {
            if c.state
                .compare_exchange(PREPARING, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                c.check()?;
            }
            c.progress("committing");
        }
        // The old path is never moved away. A lost acknowledgement after
        // exchange leaves a complete file at path and the old inode at backup.
        let commit = async {
            io(stream.write_all(b"commit\n")).await?;
            reply(&mut stream, b'X').await?;
            let current = regular(sftp, path).await?;
            let new_len = attrs.size.context(conflict())? - edit.removed + len;
            ensure!(
                same_access(&current, attrs)
                    && current.size == Some(new_len)
                    && unchanged(attrs, &regular(sftp, &backup).await?),
                conflict()
            );
            io(stream.write_all(b"finish\n")).await?;
            reply(&mut stream, b'S').await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        commit
            .with_context(|| {
                crate::trf!(
                    "请核对原路径和可能保留的备份 {backup}",
                    "Check the original path and any retained backup at {backup}"
                )
            })
            .context(UnconfirmedSave)?;
        Ok(hash)
    }
    .await;
    // The helper never stores the previous contents under the .part name.
    let _ = file_request(sftp.remove_file(temp)).await;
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

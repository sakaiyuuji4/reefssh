//! A preview keeps line fingerprints, not an open handle or another text cache.
//! Only an exchange can tell us what we actually displaced. SFTP-only
//! servers support a separate, explicitly requested private copy.
use super::*;
use crate::connection::Emit;
use crate::connection::Session;
use iced::futures::StreamExt;
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

type Hash = [u8; 32];

mod sftp;

#[derive(Debug)]
pub(super) struct CopyAvailable;

impl std::fmt::Display for CopyAvailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr(
            "服务器不支持安全替换，原文件未改动。可另存副本。",
            "The server cannot safely replace this file. Save a copy instead.",
        ))
    }
}

pub(super) enum Published {
    Original(Hash),
    Copy(String),
}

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

pub(super) async fn read_document(file: &mut RemoteFile, size: Option<u64>) -> Result<Vec<u8>> {
    // Streams and virtual files may report zero or no size. Keep reading
    // those sequentially and only pipeline known, bounded ranges.
    let len = size.unwrap_or_default();
    if len <= sftp::BLOCK as u64 || len > MAX_TEXT as u64 {
        return read_text(file).await;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let chunks = sftp::blocks(file, 0..len, sftp::BLOCK);
    tokio::pin!(chunks);
    while let Some(chunk) = chunks.next().await {
        bytes.extend_from_slice(&chunk?);
    }
    ensure!(
        file_request(file.read_at(len, 1)).await?.is_empty(),
        conflict()
    );
    as_text(&bytes)?;
    Ok(bytes)
}

async fn match_bytes(file: &RemoteFile, offset: u64, expected: &[u8]) -> Result<()> {
    let end = offset
        .checked_add(expected.len() as u64)
        .context(conflict())?;
    let chunks = sftp::blocks(file, offset..end, sftp::BLOCK);
    tokio::pin!(chunks);
    for expected in expected.chunks(sftp::BLOCK) {
        ensure!(
            chunks.next().await.context(conflict())?? == expected,
            conflict()
        );
    }
    Ok(())
}

async fn finish(mut file: RemoteFile) -> Result<()> {
    io(file.flush()).await?;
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
    canceled: tokio::sync::Notify,
    path: String,
    token: u64,
    report: bool,
    emit: Emit,
}
impl Control {
    fn cancel(&self) {
        if self
            .state
            .compare_exchange(PREPARING, CANCELED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            // One waiter. Keep a permit if it has not started waiting yet.
            self.canceled.notify_one();
        }
    }

    async fn wait_prepared(&self, stream: &mut (impl AsyncRead + Unpin)) -> Result<()> {
        // Heartbeats can keep a remote build alive for minutes. Only the
        // preparation wait is interruptible, never the commit acknowledgement.
        tokio::select! {
            biased;
            _ = self.canceled.notified() => self.check(),
            result = reply(stream, b"P") => result.map(|_| ()),
        }
    }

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
                active.cancel();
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
            canceled: tokio::sync::Notify::new(),
            path: path.to_owned(),
            token,
            emit: emit.clone(),
            report: cmd["progress"] == true,
        });
        self.current = Some(ctl.clone());
        let session = session.clone();
        let cursor = cursor.cloned();
        self.tasks.spawn(async move {
            let result:Result<Published> = async {
                ctl.check()?;
                let sftp=timeout(SAVE_IDLE,crate::connection::open_sftp(&session)).await??;
                let result=save(&session,&sftp,cursor.as_ref(),&ctl,&cmd).await;
                let _=timeout(Duration::from_secs(1),sftp.close()).await;
                result
            }.await;
            ctl.state.store(DONE,Ordering::Release);
            let event=match result {
                Ok(Published::Original(_))=>json!({"type":"segmentSaved","path":ctl.path,"token":token}),
                Ok(Published::Copy(copy))=>json!({"type":"savedCopy","op":"saveSegment","path":ctl.path,"token":token,"copyPath":copy}),
                Err(err)=>{
                    let denied=matches!(err.downcast_ref::<SftpError>(),Some(SftpError::Status(s)) if s.status_code == StatusCode::PermissionDenied)
                        ||err.downcast_ref::<std::io::Error>().is_some_and(|e|e.kind()==std::io::ErrorKind::PermissionDenied);
                    let unconfirmed=err.is::<UnconfirmedSave>();
                    let text=if denied && !unconfirmed {tr("权限不足，请检查文件与所在目录的读写权限","Permission denied. Check the file and folder permissions.").to_owned()}else{format!("{err:#}")};
                    json!({"type":"fileError","op":"saveSegment","path":ctl.path,"token":token,"text":text,"unconfirmed":unconfirmed,"copyAvailable":err.is::<CopyAvailable>()})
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
) -> Result<Published> {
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
    let copy = cmd["asCopy"] == true;
    if !copy {
        let file = writable(sftp, path, &attrs).await?;
        match_bytes(&file, offset, original).await?;
        io(file.close()).await?;
        if data == original {
            return Ok(Published::Original(Sha256::digest(original).into()));
        }
    }
    publish(
        session,
        sftp,
        path,
        &attrs,
        Edit {
            copy,
            offset,
            removed: original.len() as u64,
            expected: Sha256::digest(original).into(),
        },
        &mut data.as_slice(),
        Some(ctl),
    )
    .await
}

struct Edit {
    copy: bool,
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
    match save_document(session, sftp, path, expected_sha256, data, false).await? {
        Published::Original(hash) => Ok(hash),
        Published::Copy(_) => bail!(unavailable()),
    }
}

pub(super) async fn save_document(
    session: &Session,
    sftp: &SftpSession,
    path: &str,
    expected_sha256: &Hash,
    data: &mut (impl AsyncRead + Unpin + Send),
    copy: bool,
) -> Result<Published> {
    let attrs = regular(sftp, path).await?;
    // Directory write access alone must not bypass a read-only target.
    if !copy {
        io(writable(sftp, path, &attrs).await?.close()).await?;
    }
    publish(
        session,
        sftp,
        path,
        &attrs,
        Edit {
            copy,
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
        "无法安全替换文件，已保留草稿",
        "Cannot safely replace the file. Draft kept.",
    )
}

async fn reply(stream: &mut (impl AsyncRead + Unpin), expected: &[u8]) -> Result<u8> {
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
            b'U' if expected == b"X" => bail!(CopyAvailable),
            b'E' => bail!(tr(
                "服务器写入失败，请检查剩余空间和文件状态",
                "Remote write failed. Check free space and the file."
            )),
            value if expected.contains(&value) => return Ok(value),
            _ => bail!(tr("无法确认远端保存状态", "Invalid remote save response.")),
        }
    }
    bail!(tr("保存超时", "Save timed out."))
}

struct Save<'a> {
    session: &'a Session,
    sftp: &'a SftpSession,
    path: &'a str,
    attrs: &'a FileAttributes,
    edit: Edit,
    ctl: Option<&'a Control>,
    stem: String,
    temp: String,
    backup: String,
}

impl Save<'_> {
    fn check(&self) -> Result<()> {
        self.ctl.map_or(Ok(()), Control::check)
    }

    fn building(&self) -> Result<()> {
        self.check()?;
        if let Some(c) = self.ctl {
            c.progress("building");
        }
        Ok(())
    }

    fn begin_commit(&self) -> Result<()> {
        if let Some(c) = self.ctl {
            if c.state
                .compare_exchange(PREPARING, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                c.check()?;
            }
            c.progress("committing");
        }
        Ok(())
    }

    fn confirmed<T>(&self, result: Result<T>) -> Result<T> {
        if result.as_ref().is_err_and(|e| e.is::<CopyAvailable>()) {
            return result;
        }
        let backup = &self.backup;
        result
            .with_context(|| {
                crate::trf!(
                    "请核对原路径和可能保留的备份 {backup}",
                    "Check the original path and any retained backup at {backup}"
                )
            })
            .context(UnconfirmedSave)
    }

    async fn create(&self, path: &str) -> Result<RemoteFile> {
        let mut private = FileAttributes::empty();
        private.permissions = Some(0o600);
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        file_request(
            self.sftp
                .open_with_flags_and_attributes(path, flags, private),
        )
        .await
        .context(tr(
            "无法创建临时文件，请检查目录写权限",
            "Cannot create a temporary file. Check directory permissions.",
        ))
    }

    async fn upload(
        &self,
        file: &mut RemoteFile,
        source: &mut (impl AsyncRead + Unpin + Send),
    ) -> Result<(Hash, u64)> {
        let mut hash = Sha256::new();
        let mut len = 0u64;
        let mut buf = vec![0; 32 * 1024];
        loop {
            self.check()?;
            let n = io(source.read(&mut buf)).await?;
            if n == 0 {
                break;
            }
            io(file.write_all(&buf[..n])).await?;
            hash.update(&buf[..n]);
            len += n as u64;
        }
        Ok((hash.finalize().into(), len))
    }

    // Send all variable data over stdin. The shell parses only the fixed script.
    async fn command(
        &self,
        name: &str,
        script: &str,
    ) -> Result<impl AsyncRead + tokio::io::AsyncWrite + Unpin + Send + use<>> {
        let command = format!("# {name}\nsh -c '{}'", script.replace('\'', "'\\''"));
        use russh::ChannelMsg;
        timeout(SAVE_IDLE, async {
            let mut channel = self.session.channel_open_session().await?;
            channel.exec(true, command).await?;
            // into_stream discards a denied exec request. Inspect the initial
            // reply directly so SFTP-only accounts don't wait for a timeout.
            loop {
                match channel.wait().await {
                    Some(
                        ChannelMsg::Success
                        | ChannelMsg::WindowAdjusted { .. }
                        | ChannelMsg::ExtendedData { .. },
                    ) => continue,
                    Some(ChannelMsg::Data { data }) if data.as_ref() == b"R" => {
                        return Ok(channel.into_stream());
                    }
                    _ => {
                        let _ = channel.close().await;
                        bail!(CopyAvailable)
                    }
                }
            }
        })
        .await?
    }

    async fn via_shell(
        &self,
        mut stream: impl AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
        mut file: RemoteFile,
        source: &mut (impl AsyncRead + Unpin + Send),
    ) -> Result<Hash> {
        let (hash, len) = self.upload(&mut file, source).await?;
        finish(file).await?;
        self.building()?;
        let attrs = self.attrs;
        let size = attrs.size.context(conflict())?;
        let request = format!(
            "{}\n{} {size} {} {} {:o} {} {} {} {len} {:x} {:x}\n",
            self.path,
            self.stem,
            attrs.uid.context(conflict())?,
            attrs.gid.context(conflict())?,
            attrs.permissions.context(conflict())? & 0o777,
            attrs.mtime.context(conflict())?,
            self.edit.offset,
            self.edit.removed,
            sha2::digest::Output::<Sha256>::from(self.edit.expected),
            sha2::digest::Output::<Sha256>::from(hash)
        );
        io(stream.write_all(request.as_bytes())).await?;
        if let Some(ctl) = self.ctl {
            ctl.wait_prepared(&mut stream).await?;
        } else {
            reply(&mut stream, b"P").await?;
        }
        ensure!(
            unchanged(attrs, &regular(self.sftp, self.path).await?),
            conflict()
        );
        self.begin_commit()?;
        self.confirmed(
            async {
                io(stream.write_all(b"commit\n")).await?;
                reply(&mut stream, b"X").await?;
                let current = regular(self.sftp, self.path).await?;
                let backup = regular(self.sftp, &self.backup).await?;
                ensure!(
                    same_access(&current, attrs)
                        && current.size == Some(size - self.edit.removed + len)
                        && unchanged(attrs, &backup),
                    conflict()
                );
                io(stream.write_all(b"finish\n")).await?;
                reply(&mut stream, b"S").await?;
                Ok(hash)
            }
            .await,
        )
    }
}

async fn publish(
    session: &Session,
    sftp: &SftpSession,
    path: &str,
    attrs: &FileAttributes,
    edit: Edit,
    source: &mut (impl AsyncRead + Unpin + Send),
    ctl: Option<&Control>,
) -> Result<Published> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!(unavailable()))?;
    let stem = format!(".reefssh-{:032x}", u128::from_be_bytes(nonce));
    let temp = if edit.copy {
        let base = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_start_matches('.');
        let base = base
            .get(..base.len().min(200))
            .filter(|s| !s.is_empty())
            .unwrap_or("file");
        child(parent(path), &format!("{base}{stem}.copy"))?
    } else {
        child(parent(path), &format!("{stem}.part"))?
    };
    let backup = child(parent(path), &format!("{stem}.bak"))?;
    let save = Save {
        session,
        sftp,
        path,
        attrs,
        edit,
        ctl,
        stem,
        temp,
        backup,
    };
    let size = attrs.size.context(conflict())?;
    ensure!(
        save.edit.offset <= size && save.edit.removed <= size - save.edit.offset,
        conflict()
    );
    save.check()?;
    if save.edit.copy {
        let file = save.create(&save.temp).await?;
        return match save.via_sftp(file, source).await {
            Ok(()) => Ok(Published::Copy(save.temp)),
            Err(err) => {
                let _ = file_request(sftp.remove_file(save.temp.as_str())).await;
                Err(err)
            }
        };
    }
    ensure!(
        attrs.permissions.unwrap_or_default() & 0o7000 == 0,
        tr(
            "文件有特殊权限，未替换原文件",
            "Special file permissions. The original was left intact."
        )
    );

    // Only probe while nothing has been sent. After an uncertain write or
    // rename, never retry the operation using another mechanism.
    ensure!(
        !path.contains(['\n', '\r'])
            && attrs.uid.is_some()
            && attrs.gid.is_some()
            && attrs.mtime.is_some()
            && attrs.permissions.is_some()
            && size <= i64::MAX as u64,
        CopyAvailable
    );
    let stream = save
        .command("REEFSSH_SAFE_SAVE_V2", include_str!("publish.sh"))
        .await?;
    save.check()?;
    let file = save.create(&save.temp).await?;
    let result = save.via_shell(stream, file, source).await;
    let _ = file_request(sftp.remove_file(save.temp)).await;
    result.map(Published::Original)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_interrupts_a_live_build_but_never_a_commit() {
        let ctl = Control {
            state: AtomicU8::new(PREPARING),
            canceled: tokio::sync::Notify::new(),
            path: "/file".into(),
            token: 1,
            report: false,
            emit: Arc::new(|_| {}),
        };
        let (mut client, mut server) = tokio::io::duplex(8);
        server.write_all(b".").await.unwrap();
        let waiting = ctl.wait_prepared(&mut client);
        tokio::pin!(waiting);
        assert!(iced::futures::poll!(&mut waiting).is_pending());
        ctl.cancel();
        assert!(matches!(
            iced::futures::poll!(&mut waiting),
            std::task::Poll::Ready(Err(_))
        ));

        ctl.state.store(COMMITTING, Ordering::Release);
        ctl.cancel();
        assert_eq!(ctl.state.load(Ordering::Acquire), COMMITTING);
    }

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

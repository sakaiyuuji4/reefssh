//! One user selection is one task. Each task has an independent download
//! limiter. Its checkpoint is scoped to the authenticated account & host key.
use crate::i18n::tr;
use crate::{
    connection::{Emit, Session},
    files::{self, Job, Queue, QueueDelta},
    stream::{self, Resume},
};
use anyhow::{Context, Result, bail, ensure};
use russh_sftp::client::SftpSession;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{Notify, Semaphore, mpsc},
    task::{Id, JoinError, JoinSet},
    time::{sleep, timeout},
};

const MAX_LIMIT: u64 = 1024 * 1024;
const PARALLEL: usize = 3;
const MAX_DOWNLOADS: usize = 16;

pub(crate) fn download_count(value: &Value) -> usize {
    value.as_u64().unwrap_or(4).clamp(1, MAX_DOWNLOADS as u64) as usize
}
const MAX_TASKS: usize = 128;
const MAX_QUEUE: u64 = 128 * 1024 * 1024;
const MAX_RECORD: u64 = 1024 * 1024;
const MAX_RESTORE: u64 = 256 * 1024 * 1024;
const SNAPSHOT_FOLDERS: usize = 4096;

pub fn directory(root: &Path, account: &str, fingerprint: &str) -> PathBuf {
    let digest = Sha256::digest(format!("{account}\0{fingerprint}"));
    root.join(format!("{digest:x}"))
}

#[derive(Serialize, Deserialize, Clone)]
struct Slot {
    id: usize,
    job: Job,
    resume: Resume,
}

#[derive(Serialize, Deserialize)]
struct Batch {
    key: String,
    label: String,
    direction: String,
    limit: u64,
    retries: u64,
    #[serde(default)]
    parallel: Option<usize>,
    finished: usize,
    // Read the legacy inline queue once, but never duplicate it in new
    // manifests. Ordinary progress advances only a compact cursor.
    #[serde(default, skip_serializing)]
    queue: Option<Queue>,
    #[serde(default)]
    cursor: Option<Cursor>,
    #[serde(default)]
    expanding: bool,
    slots: Vec<Slot>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    alternate: bool,
    hash: [u8; 32],
    folders: usize,
    remaining: usize,
    skipped: usize,
    // Only this prefix is committed. A missing length identifies an older
    // one-piece snapshot which cannot be appended to until after a swap.
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    count: usize,
    #[serde(default)]
    base_folders: usize,
}

enum QueueWrite {
    Snapshot(Queue),
    Append(QueueDelta),
}

fn queue_path(path: &Path, alternate: bool) -> PathBuf {
    path.with_extension(if alternate { "q1" } else { "q0" })
}

fn secure_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).context(tr(
        "无法创建本地传输记录目录",
        "Could not create the local transfer records directory.",
    ))?;
    for dir in [
        path.parent()
            .context(tr("缺少传输路径", "Transfer path missing"))?,
        path,
    ] {
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir(),
            tr(
                "传输目录不能是符号链接",
                "The transfer directory cannot be a symlink."
            )
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                tr(
                    "传输目录不能是重解析点",
                    "The transfer directory cannot be a reparse point."
                )
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode();
            if mode & 0o077 != 0
                && (dir == path || dir.file_name().is_some_and(|name| name == "transfers"))
            {
                fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700))?;
            }
        }
    }
    Ok(())
}

fn secure_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        #[cfg(target_os = "macos")]
        options.custom_flags(0x100 | 0x4); // O_NOFOLLOW | O_NONBLOCK
        #[cfg(target_os = "linux")]
        options.custom_flags(0o400000 | 0o4000);
    }
    options
}

fn regular(file: &File) -> Result<u64> {
    let attrs = file.metadata()?;
    ensure!(
        attrs.is_file(),
        tr(
            "记录不是普通文件",
            "The transfer record is not a regular file."
        )
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            attrs.file_attributes() & 0x400 == 0,
            tr(
                "记录不能是重解析点",
                "The transfer record cannot be a reparse point."
            )
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            attrs.nlink() == 1,
            tr(
                "记录不能有硬链接",
                "The transfer record cannot have hard links."
            )
        );
    }
    Ok(attrs.len())
}

fn lease(path: &Path) -> Result<Option<File>> {
    let key = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context(tr("传输标识无效", "Invalid transfer ID"))?;
    ensure!(
        key.len() == 32
            && key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        tr("传输标识无效", "Invalid transfer ID")
    );
    let file = secure_options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    regular(&file)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn read_record(path: &Path, limit: u64, budget: &mut u64, committed: u64) -> Result<Vec<u8>> {
    let file = secure_options().read(true).open(path)?;
    let actual = regular(&file)?;
    let len = if committed == 0 { actual } else { committed };
    ensure!(
        actual <= limit && len <= actual && len <= *budget,
        tr("传输记录过大", "Transfer record too large")
    );
    *budget -= len;
    let mut buf = Vec::with_capacity(len as usize);
    file.take(if committed == 0 { len + 1 } else { len })
        .read_to_end(&mut buf)?;
    ensure!(
        buf.len() as u64 == len,
        tr(
            "传输记录读取期间已改变",
            "The transfer record changed while being read."
        )
    );
    Ok(buf)
}

fn extend_digest(previous: [u8; 32], line: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(previous)
        .chain_update(b"\n")
        .chain_update(line)
        .finalize()
        .into()
}

fn append_queue(path: &Path, cursor: &mut Cursor, delta: QueueDelta) -> Result<()> {
    let line = serde_json::to_vec(&delta)?;
    let end = cursor.bytes + line.len() as u64 + 1;
    ensure!(
        end <= MAX_QUEUE,
        tr("传输记录过大", "Transfer record too large")
    );
    let mut file = secure_options()
        .write(true)
        .open(queue_path(path, cursor.alternate))?;
    let length = regular(&file)?;
    ensure!(
        length >= cursor.bytes,
        tr("传输记录不完整", "Incomplete transfer record")
    );
    // Discard only an earlier uncommitted tail. A crash during write or
    // before manifest publication leaves the previous prefix recoverable.
    if length != cursor.bytes {
        file.set_len(cursor.bytes)?;
    }
    file.seek(SeekFrom::Start(cursor.bytes))?;
    file.write_all(b"\n")?;
    file.write_all(&line)?;
    file.sync_all()?;
    cursor.hash = extend_digest(cursor.hash, &line);
    cursor.bytes = end;
    cursor.count = delta.count;
    cursor.folders = delta.folders;
    cursor.skipped = delta.skipped;
    cursor.remaining = delta.remaining();
    Ok(())
}

fn restore_queue(raw: &[u8], cursor: &Cursor) -> Result<Queue> {
    // Legacy snapshots may include line breaks; they have no journal.
    let mut lines = raw.split(|b| cursor.bytes != 0 && *b == b'\n');
    let first = lines.next().unwrap_or_default();
    let mut hash = Sha256::digest(first).into();
    let mut queue: Queue = serde_json::from_slice(first)?;
    for (idx, line) in lines.enumerate() {
        ensure!(
            idx < SNAPSHOT_FOLDERS,
            tr("传输记录过长", "Transfer journal too long")
        );
        hash = extend_digest(hash, line);
        queue.replay(serde_json::from_slice(line)?)?;
    }
    ensure!(
        hash == cursor.hash && (cursor.bytes == 0 || cursor.count == queue.count),
        tr(
            "传输队列损坏或与断点不匹配",
            "The transfer queue is corrupt or does not match the resume point."
        )
    );
    queue.apply_cursor(cursor.remaining, cursor.skipped, cursor.folders)?;
    Ok(queue)
}

fn atomic_write(path: &Path, bytes: &[u8], limit: u64) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= limit,
        tr("传输记录过大", "Transfer record too large")
    );
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| {
        anyhow::anyhow!(tr(
            "无法生成临时记录名称",
            "Could not generate a temporary record name."
        ))
    })?;
    let tmp = path.with_extension(format!("new-{:032x}", u128::from_be_bytes(nonce)));
    let mut file = secure_options().write(true).create_new(true).open(&tmp)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.context(tr(
        "无法保存传输记录",
        "Could not save the transfer record.",
    ))
}

#[derive(Default)]
struct View {
    state: &'static str,
    interrupted: bool,
    text: String,
    name: String,
    done: u64,
    total: u64,
    last: Option<Instant>,
}

impl View {
    fn progress(&mut self, name: &str, done: u64, total: u64, now: Instant) -> bool {
        let recent = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_millis(150));
        // Tiny files can finish in bursts. Preserve the final name and size
        // for completion, pause and error events without flooding the UI.
        if !recent || done == total {
            name.clone_into(&mut self.name);
            self.done = done;
            self.total = total;
        }
        if !recent {
            self.last = Some(now);
        }
        !recent
    }
}

struct Task {
    // A second tab/process must not resume a task while we hold this lease.
    _lease: File,
    path: PathBuf,
    emit: Emit,
    data: Mutex<(Batch, View)>,
    // Serializes checkpoint writes and removal. Once removed, even a
    // previously queued blocking writer must leave the record alone.
    removed: Mutex<bool>,
    stop: AtomicBool,
    paused: Notify,
    limit: AtomicU64,
    gate: tokio::sync::Mutex<()>,
}

impl Task {
    fn load(path: PathBuf, lease: File, mut batch: Batch, emit: Emit) -> Result<Arc<Self>> {
        ensure!(
            path.file_stem().and_then(|s| s.to_str()) == Some(batch.key.as_str()),
            tr(
                "传输记录与标识不一致",
                "The transfer record does not match its ID."
            )
        );
        let width = batch.parallel.unwrap_or(PARALLEL);
        ensure!(
            (1..=MAX_DOWNLOADS).contains(&width)
                && (batch.direction == "download" || width == PARALLEL)
                && batch.limit <= MAX_LIMIT
                && batch.retries <= 6
                && batch.slots.len() <= width
                && batch.label.len() <= 16384,
            tr("传输记录无效", "Invalid transfer record")
        );
        let mut seen = [false; MAX_DOWNLOADS];
        for slot in &batch.slots {
            ensure!(
                slot.id < width && !seen[slot.id],
                tr("传输槽位重复或无效", "Invalid or duplicate transfer slot")
            );
            seen[slot.id] = true;
            slot.resume.validate(batch.direction == "download")?;
        }
        batch
            .queue
            .as_mut()
            .context(tr("缺少传输队列", "Transfer queue missing"))?
            .validate_restored(
                &batch.direction,
                batch.finished,
                batch.slots.iter().map(|slot| &slot.job),
                // <application data>/transfers/<account>/<batch>.json
                path.ancestors()
                    .nth(3)
                    .context(tr("传输路径无效", "Invalid transfer path"))?,
            )?;
        let task = Self {
            _lease: lease,
            path,
            emit,
            stop: AtomicBool::new(false),
            paused: Notify::new(),
            gate: Default::default(),
            removed: Default::default(),
            limit: AtomicU64::new(batch.limit),
            data: Mutex::new((batch, View::default())),
        };
        Ok(Arc::new(task))
    }

    // A worker may have unwound while taking jobs out of the queue. The
    // surviving view can still be displayed and the record can be forgotten.
    fn data(&self) -> std::sync::MutexGuard<'_, (Batch, View)> {
        self.data.lock().unwrap_or_else(|poisoned| {
            let mut data = poisoned.into_inner();
            data.1.interrupted = true;
            data
        })
    }

    // All writers take their snapshot *after* acquiring the writer lock.
    // Never hold the UI/progress mutex during serialization or disk I/O.
    fn save_sync(&self) -> Result<()> {
        let removed = self
            .removed
            .lock()
            .map_err(|_| anyhow::anyhow!(interrupted()))?;
        if *removed {
            return Ok(());
        }
        let (mut record, snapshot) = {
            let data = self.data();
            ensure!(!data.1.interrupted, interrupted());
            let b = &data.0;
            if b.queue.is_none() && !b.expanding {
                return Ok(());
            }
            let mut cursor = b.cursor.clone();
            let mut snapshot = None;
            if let Some(q) = &b.queue {
                if cursor.as_ref().is_none_or(|c| c.folders != q.folders) {
                    let delta = cursor
                        .as_ref()
                        .filter(|c| {
                            c.bytes != 0
                                && q.pending_len() >= 64
                                && q.folders.saturating_sub(c.base_folders) < SNAPSHOT_FOLDERS
                        })
                        .and_then(|c| q.delta(c.count, MAX_QUEUE.saturating_sub(c.bytes)));
                    snapshot = Some(match delta {
                        Some(change) => QueueWrite::Append(change),
                        None => QueueWrite::Snapshot(q.clone()),
                    });
                } else if let Some(c) = cursor.as_mut() {
                    c.remaining = q.pending_len();
                    c.skipped = q.skipped;
                }
            }
            (
                Batch {
                    key: b.key.clone(),
                    label: b.label.clone(),
                    direction: b.direction.clone(),
                    limit: b.limit,
                    retries: b.retries,
                    parallel: b.parallel,
                    finished: b.finished,
                    slots: b.slots.clone(),
                    queue: None,
                    cursor,
                    expanding: b.expanding,
                },
                snapshot,
            )
        };
        if let Some(QueueWrite::Append(change)) = snapshot {
            let cursor = record
                .cursor
                .as_mut()
                .context(tr("缺少队列快照", "Queue snapshot missing"))?;
            append_queue(&self.path, cursor, change)?;
        } else if let Some(QueueWrite::Snapshot(q)) = snapshot {
            // Publish the new queue in the inactive slot first. A crash or
            // failed manifest write still leaves the previous pair intact.
            let alternate = record.cursor.as_ref().is_some_and(|c| !c.alternate);
            let bytes = serde_json::to_vec(&q)?;
            atomic_write(&queue_path(&self.path, alternate), &bytes, MAX_QUEUE)?;
            record.cursor = Some(Cursor {
                alternate,
                hash: Sha256::digest(&bytes).into(),
                folders: q.folders,
                remaining: q.pending_len(),
                skipped: q.skipped,
                bytes: bytes.len() as u64,
                count: q.count,
                base_folders: q.folders,
            });
        }
        ensure!(
            record.cursor.is_some(),
            tr("缺少队列快照", "Queue snapshot missing")
        );
        atomic_write(&self.path, &serde_json::to_vec(&record)?, MAX_RECORD)?;
        self.data().0.cursor = record.cursor;
        Ok(())
    }

    async fn save(self: &Arc<Self>) -> Result<()> {
        let task = self.clone();
        tokio::task::spawn_blocking(move || task.save_sync()).await?
    }

    fn pause(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.paused.notify_waiters();
    }

    async fn wait_for_pause(&self) {
        // Register first so a pause between the check and await isn't lost.
        let signal = self.paused.notified();
        if !self.stop.load(std::sync::atomic::Ordering::Acquire) {
            signal.await;
        }
    }

    async fn before_create(self: &Arc<Self>) -> Result<()> {
        ensure!(!self.stop.load(Relaxed), tr("已暂停", "Paused"));
        {
            let mut d = self.data.lock().unwrap();
            if d.0.expanding {
                return Ok(());
            }
            d.0.expanding = true;
        }
        self.save().await
    }

    fn publish(&self, (b, v): &(Batch, View)) {
        let q = b.queue.as_ref();
        (self.emit)(json!({
            "type":"transferTask","key":b.key,"direction":b.direction,"label":b.label,
            "interrupted":v.interrupted || (v.state == "waiting" && b.expanding),
            "state":v.state,"text":v.text,"done":v.done,"total":v.total,"name":v.name,
            "limit":b.limit,"finished":b.finished,
            "activeFiles":b.slots.len(),
            "remaining":b.slots.len()+q.map_or(0,Queue::pending_len),
            "destination":q.map(|q|q.destination.as_str()).unwrap_or_default(),
        }));
    }

    fn notify(&self, state: &'static str, text: &str) {
        let mut d = self.data();
        d.1.state = state;
        d.1.text = text.to_owned();
        if matches!(state, "paused" | "waiting" | "failed") {
            let paths =
                d.0.slots
                    .iter()
                    .filter_map(|slot| slot.resume.temporary(&slot.job))
                    .collect::<Vec<_>>();
            if !paths.is_empty() {
                let side = if d.0.direction == "download" {
                    tr("本地", "local")
                } else {
                    tr("远端", "remote")
                };
                d.1.text.push_str(&crate::trf!(
                    " · 请保留{}临时文件以便续传：{}",
                    " · Keep these {} temporary files to resume · {}",
                    side,
                    paths.join(tr("、", ", "))
                ));
            }
        }
        self.publish(&d);
    }

    async fn change_limit(self: &Arc<Self>, limit: u64) -> Result<()> {
        {
            let mut d = self.data();
            ensure!(!d.1.interrupted, interrupted());
            ensure!(
                d.0.direction == "download" && limit <= MAX_LIMIT,
                tr("下载速度超出范围", "Download speed out of range")
            );
            d.0.limit = limit;
            self.limit.store(limit, Relaxed);
        }
        self.save().await?;
        self.publish(&self.data());
        Ok(())
    }

    async fn remove(self: &Arc<Self>) -> Result<()> {
        let task = self.clone();
        tokio::task::spawn_blocking(move || task.remove_sync()).await?
    }

    fn remove_sync(&self) -> Result<()> {
        let mut removed = self.removed.lock().unwrap_or_else(|e| e.into_inner());
        if *removed {
            return Ok(());
        }
        fs::remove_file(&self.path).context(tr(
            "无法移除传输记录",
            "Could not remove the transfer record.",
        ))?;
        *removed = true;
        for alternate in [false, true] {
            let _ = fs::remove_file(queue_path(&self.path, alternate));
        }
        let _ = fs::remove_file(self.path.with_extension("lock"));
        Ok(())
    }
}

pub struct Control {
    task: Arc<Task>,
    slot: usize,
}

impl Control {
    pub(crate) async fn wait_for_pause(&self) {
        self.task.wait_for_pause().await
    }
    pub async fn checkpoint(&self) -> Result<()> {
        ensure!(!self.task.stop.load(Relaxed), tr("已暂停", "Paused"));
        Ok(())
    }

    pub fn download_block(&self) -> usize {
        match self.task.limit.load(Relaxed) {
            0 => 32768,
            limit => (limit as usize * 256).clamp(512, 32768),
        }
    }

    // Charge before the read, including partial-file verification. A new
    // limit takes effect during a wait, even at very low rates.
    pub async fn acquire(&self, bytes: usize) -> Result<()> {
        self.checkpoint().await?;
        if self.task.limit.load(Relaxed) == 0 {
            return Ok(());
        }
        let _turn = self.task.gate.lock().await;
        let mut left = bytes as f64;
        while left > 0.0 {
            self.checkpoint().await?;
            let rate = self.task.limit.load(Relaxed) as f64 * 1024.0;
            if rate == 0.0 {
                break;
            }
            let start = Instant::now();
            sleep(Duration::from_secs_f64((left / rate).min(0.08))).await;
            left -= start.elapsed().as_secs_f64() * rate;
        }
        self.checkpoint().await
    }

    pub async fn persist(&self, resume: &Resume) -> Result<()> {
        {
            let mut d = self.task.data.lock().unwrap();
            d.0.slots
                .iter_mut()
                .find(|s| s.id == self.slot)
                .context(tr("找不到传输项", "Transfer item not found"))?
                .resume = resume.clone();
        }
        self.task.save().await
    }

    pub fn progress(&self, name: &str, done: u64, total: u64) {
        let mut d = self.task.data.lock().unwrap();
        if d.1.progress(name, done, total, Instant::now()) {
            self.task.publish(&d);
        }
    }
}

async fn open(session: &Session) -> Result<SftpSession> {
    timeout(Duration::from_secs(20), async {
        let channel = session.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        Ok(SftpSession::new_with_config(channel.into_stream(), stream::config()).await?)
    })
    .await?
}

async fn copy(task: &Arc<Task>, sftp: &SftpSession, mut slot: Slot) -> Result<()> {
    let ctl = Control {
        task: task.clone(),
        slot: slot.id,
    };
    stream::run(sftp, &slot.job, &ctl, &mut slot.resume).await?;
    {
        let mut d = task.data.lock().unwrap();
        d.0.slots.retain(|s| s.id != slot.id);
        d.0.finished += 1;
    }
    task.save().await
}

fn batch_result(results: impl IntoIterator<Item = Result<()>>) -> Result<()> {
    let mut errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        return Ok(());
    }
    // Retry the batch only if every unfinished file can safely be retried.
    if errors.len() == 1 || errors.iter().all(stream::retryable) {
        return Err(errors.swap_remove(0));
    }
    errors.sort_by_key(|e| (!e.is::<stream::UnconfirmedUpload>(), stream::retryable(e)));
    let text = errors
        .iter()
        .map(|e| format!("{e:#}"))
        .collect::<Vec<_>>()
        .join(" · ");
    if errors[0].is::<stream::UnconfirmedUpload>() {
        return Err(anyhow::Error::msg(stream::UnconfirmedUpload(text)));
    }
    Err(anyhow::Error::msg(text))
}

// Wait for sibling files to reach their own checkpoint on errors. The next
// attempt opens a fresh channel and processes only the unfinished items.
async fn run_batch(task: &Arc<Task>, session: &Session) -> Result<()> {
    let width = task.data.lock().unwrap().0.parallel.unwrap_or(PARALLEL);
    if task.data.lock().unwrap().0.cursor.is_none() {
        task.save().await?;
    }
    let sftp = open(session).await?;
    let upload_dir = {
        let data = task.data.lock().unwrap();
        data.0
            .queue
            .as_ref()
            .filter(|_| data.0.direction == "upload")
            .map(|q| q.destination.clone())
    };
    if let Some(dir) = upload_dir {
        files::require_directory(&sftp, &dir).await?;
    }
    loop {
        ensure!(!task.stop.load(Relaxed), tr("已暂停", "Paused"));
        let mut pending = {
            let d = task.data.lock().unwrap();
            if d.0.slots.is_empty() && d.0.queue.as_ref().is_some_and(|q| q.pending_len() == 0) {
                return Ok(());
            }
            d.0.slots.clone()
        };
        if pending.is_empty() {
            let mut q = task
                .data
                .lock()
                .unwrap()
                .0
                .queue
                .take()
                .context(tr("缺少传输队列", "Transfer queue missing"))?;
            let result: Result<()> = async {
                for id in 0..width {
                    let Some(job) = q
                        .next(&sftp, || task.stop.load(Relaxed), || task.before_create())
                        .await?
                    else {
                        break;
                    };
                    pending.push(Slot {
                        id,
                        job,
                        resume: Resume::default(),
                    });
                }
                Ok(())
            }
            .await;
            {
                let mut d = task.data.lock().unwrap();
                d.0.queue = Some(q);
                d.0.expanding = false;
                d.0.slots = pending.clone();
            }
            task.save().await?;
            result?;
        }
        if pending.is_empty() {
            return Ok(());
        }
        let copies = pending.into_iter().map(|slot| copy(task, &sftp, slot));
        batch_result(iced::futures::future::join_all(copies).await)?;
    }
}

async fn drive(task: Arc<Task>, session: Arc<Session>, channels: Arc<Semaphore>) -> Result<()> {
    let retries = task.data.lock().unwrap().0.retries;
    for attempt in 0..=retries {
        // Keep one position in Tokio's FIFO queue while waiting. Renewing a
        // timed acquire lost that position and woke every queued task often.
        let permit = tokio::select! {
            biased;
            _ = task.wait_for_pause() => bail!(tr("已暂停", "Paused")),
            permit = channels.acquire() => permit?,
        };
        task.notify("working", tr("正在传输", "Transferring"));
        let result = run_batch(&task, &session).await;
        drop(permit);
        match result {
            Err(e) if attempt < retries && stream::retryable(&e) => {
                let delay = 1u64 << attempt;
                task.notify(
                    "retrying",
                    &crate::trf!(
                        "连接中断，{delay} 秒后重试（{}/{retries}）",
                        "Connection lost. Retrying in {delay}s ({}/{retries}).",
                        attempt + 1
                    ),
                );
                tokio::select! {
                    _ = task.wait_for_pause() => bail!(tr("已暂停", "Paused")),
                    _ = sleep(Duration::from_secs(delay)) => {}
                }
            }
            other => return other,
        }
    }
    unreachable!()
}
fn restore_one(path: &Path, emit: &Emit, budget: &mut u64) -> Result<Option<Arc<Task>>> {
    // Obtain the lease before opening the manifest, including on reconnect.
    let Some(lease) = lease(path)? else {
        return Ok(None);
    };
    if !path.exists() {
        return Ok(None);
    }
    let bytes = read_record(path, MAX_QUEUE, budget, 0)?;
    let mut batch: Batch = serde_json::from_slice(&bytes)?;
    if let Some(cursor) = batch.cursor.as_ref() {
        ensure!(
            batch.queue.is_none() && bytes.len() as u64 <= MAX_RECORD,
            tr(
                "重复或过大的传输记录",
                "Duplicate or oversized transfer record"
            )
        );
        let raw = read_record(
            &queue_path(path, cursor.alternate),
            MAX_QUEUE,
            budget,
            cursor.bytes,
        )?;
        batch.queue = Some(restore_queue(&raw, cursor)?);
    }
    Task::load(path.to_owned(), lease, batch, emit.clone()).map(Some)
}

fn restore(dir: &Path, emit: &Emit) -> Result<HashMap<String, Arc<Task>>> {
    let mut tasks = HashMap::new();
    if !dir.exists() {
        return Ok(tasks);
    }
    secure_dir(dir)?;
    let mut budget = MAX_RESTORE;
    let mut scanned = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") || !entry.file_type()?.is_file() {
            continue;
        }
        scanned += 1;
        if tasks.len() >= MAX_TASKS || scanned > MAX_TASKS * 2 || budget == 0 {
            emit(
                json!({"type":"notice","text":tr("传输记录较多，已限制本次恢复数量，请先处理已加载任务", "Only some transfers could be restored. Finish the loaded transfers first.")}),
            );
            break;
        }
        match restore_one(&path, emit, &mut budget) {
            Ok(Some(task)) => {
                let (key, uncertain) = {
                    let d = task.data.lock().unwrap();
                    (d.0.key.clone(), d.0.expanding)
                };
                let message = if uncertain {
                    tr(
                        "上次创建文件夹时中断，请核对目标目录，移除记录后重新添加任务",
                        "Folder creation was interrupted. Check the destination, remove the record and add the transfer again.",
                    )
                } else {
                    tr(
                        "有未完成的传输，请核对源和目标后继续",
                        "Unfinished transfer. Check the source and destination before resuming.",
                    )
                };
                task.notify("waiting", message);
                tasks.insert(key, task);
            }
            Ok(None) => {}
            Err(_) => emit(
                json!({"type":"notice","text":tr("旧版或异常传输记录未恢复，已保留原文件，请重新选择", "An old or invalid transfer was not restored. The original file was kept. Select the source again.")}),
            ),
        }
    }
    Ok(tasks)
}

async fn prepare(mut cmd: Value, dir: PathBuf, emit: Emit) -> Result<Option<Arc<Task>>> {
    if cmd["op"] == "download" {
        let selected = serde_json::from_value(cmd["downloadDir"].take())?;
        // <application data>/transfers/<account>. Check before files::prepare
        // creates any directories, then Task::load checks the resolved root.
        let data_dir = dir
            .ancestors()
            .nth(2)
            .context(tr("传输路径无效", "Invalid transfer path"))?
            .to_owned();
        let path =
            tokio::task::spawn_blocking(move || crate::store::download_path(selected, &data_dir))
                .await??;
        cmd["downloadDir"] = json!(path);
    }
    let Some(queue) = files::prepare(&cmd).await? else {
        return Ok(None);
    };
    let label = queue.label();
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| {
        anyhow::anyhow!(tr("无法生成任务编号", "Could not generate a transfer ID."))
    })?;
    let key = format!("{:032x}", u128::from_be_bytes(bytes));
    let batch = Batch {
        key,
        label,
        direction: cmd["op"]
            .as_str()
            .context(tr("缺少传输方向", "Transfer direction missing"))?
            .to_owned(),
        limit: cmd["limit"].as_u64().unwrap_or_default(),
        retries: cmd["retries"].as_u64().unwrap_or(3),
        parallel: (cmd["op"] == "download").then(|| download_count(&cmd["downloadCount"])),
        finished: 0,
        queue: Some(queue),
        slots: Vec::new(),
        cursor: None,
        expanding: false,
    };
    tokio::task::spawn_blocking(move || {
        secure_dir(&dir)?;
        let path = dir.join(&batch.key).with_extension("json");
        let lease = lease(&path)?.context(tr("任务编号已存在", "Transfer ID already exists"))?;
        ensure!(
            !path.exists(),
            tr("任务编号已存在", "Transfer ID already exists")
        );
        let task = Task::load(path, lease, batch, emit)?;
        task.save_sync()?;
        Ok(Some(task))
    })
    .await?
}

fn interrupted() -> &'static str {
    tr(
        "传输意外中断，已保留记录。请重连后核对源和目标。",
        "Transfer interrupted. The record was kept. Reconnect and check the source and destination.",
    )
}

struct Manager {
    channels: Arc<Semaphore>,
    tasks: HashMap<String, Arc<Task>>,
    workers: JoinSet<Result<()>>,
    keys: HashMap<Id, String>,
}

impl Manager {
    fn new(tasks: HashMap<String, Arc<Task>>) -> Self {
        Self {
            channels: Arc::new(Semaphore::new(PARALLEL)),
            tasks,
            workers: JoinSet::new(),
            keys: HashMap::new(),
        }
    }

    fn start(&mut self, task: Arc<Task>, session: &Arc<Session>) {
        task.stop.store(false, Relaxed);
        task.notify(
            "working",
            tr("等待传输通道", "Waiting for a transfer channel"),
        );
        let key = task.data().0.key.clone();
        self.tasks.insert(key.clone(), task.clone());
        let worker = self
            .workers
            .spawn(drive(task, session.clone(), self.channels.clone()));
        self.keys.insert(worker.id(), key);
    }

    async fn command(&mut self, cmd: &Value, session: &Arc<Session>) -> Result<()> {
        let key = cmd["key"]
            .as_str()
            .context(tr("缺少传输任务编号", "Transfer ID missing"))?;
        let task = self
            .tasks
            .get(key)
            .context(tr("传输任务已经结束", "This transfer has already ended."))?
            .clone();
        let running = matches!(task.data().1.state, "working" | "retrying");
        match cmd["action"].as_str().unwrap_or_default() {
            "pause" if running => task.pause(),
            "limit" => {
                task.change_limit(
                    cmd["limit"]
                        .as_u64()
                        .context(tr("限速值无效", "Invalid speed limit"))?,
                )
                .await?
            }
            "resume" if !running => {
                ensure!(!task.data().1.interrupted, interrupted());
                ensure!(
                    !task.data().0.expanding,
                    tr(
                        "上次创建文件夹时中断，请核对目标目录，移除记录后重新添加任务",
                        "Folder creation was interrupted. Check the destination, remove the record and add the transfer again."
                    )
                );
                self.start(task, session);
            }
            "forget" if !running => {
                task.remove().await?;
                task.notify("removed", tr("已移除记录", "Record removed"));
                self.tasks.remove(key);
            }
            _ => bail!(tr(
                "请等待任务状态更新",
                "Wait for the transfer status to update."
            )),
        }
        Ok(())
    }

    async fn finish(&mut self, joined: Result<(Id, Result<()>), JoinError>) {
        let (id, result) = match joined {
            Ok(done) => done,
            Err(error) => (error.id(), Err(error.into())),
        };
        let Some(key) = self.keys.remove(&id) else {
            return;
        };
        let Some(task) = self.tasks.get(&key) else {
            return;
        };
        // A panic or cancellation can leave the in-memory queue incomplete.
        // Keep the last committed checkpoint until a fresh restore validates it.
        if result.as_ref().is_err_and(|e| e.is::<JoinError>())
            || task.data.is_poisoned()
            || task.removed.is_poisoned()
        {
            task.data().1.interrupted = true;
            task.notify("failed", interrupted());
            return;
        }
        match result {
            Ok(()) => {
                let mut text = {
                    let d = task.data();
                    let q = d.0.queue.as_ref().unwrap();
                    let mut label = crate::trf!(
                        "{}完成 · {} 个文件，{} 个文件夹",
                        "{} complete · Files {} · Folders {}",
                        if d.0.direction == "download" {
                            tr("下载", "Download")
                        } else {
                            tr("上传", "Upload")
                        },
                        d.0.finished,
                        q.folders
                    );
                    if q.skipped > 0 {
                        label.push_str(&crate::trf!(" · 已跳过 {} 项", " · Skipped {}", q.skipped))
                    }
                    label
                };
                if task.remove().await.is_err() {
                    text.push_str(tr(
                        " · 本地记录清理失败",
                        " · Could not remove the local record",
                    ))
                }
                task.notify("complete", &text);
                self.tasks.remove(&key);
            }
            Err(e) if task.stop.load(Relaxed) && !e.is::<stream::UnconfirmedUpload>() => task
                .notify(
                    "paused",
                    tr("传输已暂停，可继续", "Transfer paused. You can resume it."),
                ),
            Err(e) => task.notify(
                "failed",
                &crate::trf!("传输失败 · {e:#}", "Transfer failed · {e:#}"),
            ),
        }
    }
}

pub async fn serve(session: Arc<Session>, mut rx: mpsc::Receiver<Value>, emit: Emit, dir: PathBuf) {
    let report = |err: anyhow::Error| emit(json!({"type":"notice","text":format!("{err:#}")}));
    let recover_dir = dir.clone();
    let recover_emit = emit.clone();
    let tasks = tokio::task::spawn_blocking(move || restore(&recover_dir, &recover_emit))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|res| res)
        .unwrap_or_else(|e| {
            report(e);
            HashMap::new()
        });
    let mut manager = Manager::new(tasks);
    let mut pickers = JoinSet::new();
    // Dropping this future aborts both JoinSets. Unfinished manifests remain
    // on disk and will never run automatically after login.
    loop {
        tokio::select! {
            cmd=rx.recv()=>{
                let Some(cmd)=cmd else{return};
                if cmd["op"]=="transferControl" {
                    if let Err(e)=manager.command(&cmd,&session).await{report(e)}
                }else if manager.tasks.len()+pickers.len()>=MAX_TASKS{
                    report(anyhow::anyhow!(tr("待处理任务过多，请先完成部分传输", "Too many pending transfers. Finish some first.")));
                }else{
                    pickers.spawn(prepare(cmd,dir.clone(),emit.clone()));
                }
            },
            Some(result)=pickers.join_next()=>match result {
                Ok(Ok(Some(task)))=>manager.start(task,&session),
                Ok(Ok(None))=>{},
                Ok(Err(e))=>report(e),
                Err(e)=>report(e.into()),
            },
            Some(result)=manager.workers.join_next_with_id()=>manager.finish(result).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_retries_only_when_every_failure_is_transient() {
        let timeout = || Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
        assert!(batch_result([Ok(()), Ok(()), Ok(())]).is_ok());
        let retry = batch_result([timeout(), Ok(()), timeout()]).unwrap_err();
        assert!(stream::retryable(&retry));
        let denied = Err(anyhow::anyhow!("access denied"));
        let failure = batch_result([timeout(), denied, Ok(())]).unwrap_err();
        assert!(!stream::retryable(&failure));
        assert!(failure.to_string().starts_with("access denied"));
    }

    #[test]
    fn unconfirmed_uploads_survive_sibling_errors_in_any_slot() {
        let unknown = |path: &str| {
            Err(anyhow::Error::msg(stream::UnconfirmedUpload(
                path.to_owned(),
            )))
        };
        for slot in 0..PARALLEL {
            let mut results = [
                Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into()),
                unknown("/data/one"),
                unknown("/data/two"),
            ];
            results.swap(0, slot);
            let failure = batch_result(results).unwrap_err();
            assert!(failure.is::<stream::UnconfirmedUpload>());
            assert!(!stream::retryable(&failure));
            assert!(failure.to_string().contains("/data/one"));
            assert!(failure.to_string().contains("/data/two"));
        }
    }

    #[test]
    fn tiny_files_share_a_progress_interval_and_keep_the_final_name() {
        let now = Instant::now();
        let mut view = View::default();
        assert!(view.progress("start", 0, 1, now));
        for i in 0..1000 {
            assert!(!view.progress("small", i, i, now));
        }
        assert!(!view.progress("report (2).txt", 7, 7, now + Duration::from_millis(149)));
        assert_eq!(view.name, "report (2).txt");
        assert_eq!((view.done, view.total), (7, 7));
        assert!(view.progress("next", 0, 10, now + Duration::from_millis(150)));
    }

    #[tokio::test]
    async fn pause_wakes_a_waiter_without_interrupting_the_next_attempt() -> Result<()> {
        let (_root, task) = fixture().await?;
        let waiter = task.wait_for_pause();
        tokio::pin!(waiter);
        tokio::select! {
            biased;
            _ = &mut waiter => panic!("unexpected pause"),
            _ = std::future::ready(()) => {}
        }
        task.pause();
        timeout(Duration::from_secs(1), waiter).await?;
        timeout(Duration::from_secs(1), task.wait_for_pause()).await?;
        task.stop.store(false, Relaxed);
        tokio::select! {
            biased;
            _ = task.wait_for_pause() => panic!("stale pause"),
            _ = std::future::ready(()) => {}
        }
        Ok(())
    }

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    async fn fixture() -> Result<(Scratch, Arc<Task>)> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        let path = std::env::temp_dir().join(format!(
            "reefssh-record-{:032x}",
            u128::from_be_bytes(random)
        ));
        fs::create_dir(&path)?;
        let root = Scratch(path);
        fs::create_dir(root.0.join("settings"))?;
        let cmd = json!({"op":"download","downloadDir":root.0.join("downloads"),
            "path":"/a","paths":["/a","/b","/c"]});
        let task = prepare(
            cmd,
            root.0.join("settings/transfers/host"),
            Arc::new(|_| {}),
        )
        .await?
        .unwrap();
        Ok((root, task))
    }

    #[tokio::test]
    async fn worker_abort_or_panic_keeps_only_the_committed_checkpoint() -> Result<()> {
        for panic in [false, true] {
            let (_root, task) = fixture().await?;
            let key = task.data().0.key.clone();
            let before = fs::read(&task.path)?;
            let mut manager = Manager::new(HashMap::from([(key.clone(), task.clone())]));
            task.notify("working", "");
            let running = task.clone();
            let worker = manager.workers.spawn(async move {
                if panic {
                    let mut data = running.data();
                    data.0.queue.take();
                    panic!("worker failed with the queue checked out");
                }
                std::future::pending().await
            });
            manager.keys.insert(worker.id(), key);
            if !panic {
                worker.abort();
            }
            let result = manager.workers.join_next_with_id().await.unwrap();
            assert_eq!(result.as_ref().unwrap_err().is_panic(), panic);
            manager.finish(result).await;
            assert!(manager.keys.is_empty());
            assert_eq!(task.data().1.state, "failed");
            assert!(task.data().1.interrupted);
            assert!(task.change_limit(32).await.is_err());
            assert!(task.save().await.is_err());
            assert_eq!(fs::read(&task.path)?, before);
            task.remove().await?;
            assert!(!task.path.exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_late_checkpoint_cannot_recreate_a_removed_record() -> Result<()> {
        let (_root, task) = fixture().await?;
        let late_writer = task.clone();
        task.remove().await?;
        late_writer.save().await?;
        for path in [
            task.path.clone(),
            queue_path(&task.path, false),
            queue_path(&task.path, true),
        ] {
            assert!(!path.exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn download_rejects_internal_path_before_creating_it() -> Result<()> {
        let (root, task) = fixture().await?;
        let internal = root.0.join("settings/not-created");
        let cmd = json!({"op":"download","downloadDir":internal,"path":"/a"});
        let result = prepare(
            cmd,
            root.0.join("settings/transfers/host"),
            task.emit.clone(),
        )
        .await;
        assert!(result.is_err());
        assert!(!internal.exists());
        Ok(())
    }

    #[tokio::test]
    async fn restore_uses_lease_and_small_cursor_then_swaps_snapshots() -> Result<()> {
        let (_root, task) = fixture().await?;
        let emit = task.emit.clone();
        let path = task.path.clone();
        let first = queue_path(&path, false);
        let second = queue_path(&path, true);
        let raw = fs::read(&first)?;
        let mut budget = MAX_RESTORE;
        assert!(restore_one(&path, &emit, &mut budget)?.is_none());
        assert_eq!(budget, MAX_RESTORE);
        task.data
            .lock()
            .unwrap()
            .0
            .queue
            .as_mut()
            .unwrap()
            .skip_current();
        task.save().await?;
        assert_eq!(fs::read(&first)?, raw);
        assert!(!second.exists());
        let manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert!(manifest.get("queue").is_none());
        assert_eq!(manifest["cursor"]["remaining"], 2);
        // An interrupted queue write before the manifest swap must leave
        // the previous record recoverable.
        atomic_write(&second, b"incomplete", MAX_QUEUE)?;
        drop(task);
        let task = restore_one(&path, &emit, &mut budget)?.unwrap();
        {
            let mut data = task.data.lock().unwrap();
            let q = data.0.queue.as_mut().unwrap();
            assert_eq!((q.pending_len(), q.skipped), (2, 1));
            // Simulate a newly consumed empty folder.
            q.skip_current();
            q.skipped -= 1;
            q.folders += 1;
        }
        task.save().await?;
        let manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(manifest["cursor"]["alternate"], true);
        assert_eq!(fs::read(&first)?, raw);
        drop(task);
        let task = restore_one(&path, &emit, &mut budget)?.unwrap();
        assert_eq!(
            task.data
                .lock()
                .unwrap()
                .0
                .queue
                .as_ref()
                .unwrap()
                .pending_len(),
            1
        );
        drop(task);
        fs::write(&second, raw)?;
        assert!(restore_one(&path, &emit, &mut budget).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn large_queue_recovers_only_the_committed_prefix_of_each_journal() -> Result<()> {
        let (root, previous) = fixture().await?;
        previous.remove().await?;
        let paths = (0..10_000).map(|i| format!("/sub-{i}")).collect::<Vec<_>>();
        let cmd = json!({"op":"download","downloadDir":root.0.join("downloads"),
            "path":"/sub-0", "paths":paths});
        let task = prepare(
            cmd,
            root.0.join("settings/transfers/host"),
            previous.emit.clone(),
        )
        .await?
        .unwrap();
        let path = task.path.clone();
        let emit = task.emit.clone();
        let first = queue_path(&path, false);
        let len = fs::metadata(&first)?.len();
        let advance = |task: &Task| {
            let mut data = task.data.lock().unwrap();
            let q = data.0.queue.as_mut().unwrap();
            // Three folders consumed, each with one completed child.
            for _ in 0..3 {
                q.skip_current();
            }
            q.skipped -= 3;
            q.folders += 3;
            q.count += 3;
            data.0.finished += 3;
        };
        advance(&task);
        task.save().await?;
        let durable = fs::metadata(&first)?.len();
        assert!((len + 1..len + 256).contains(&durable));
        assert!(!queue_path(&path, true).exists());
        secure_options()
            .append(true)
            .open(&first)?
            .write_all(b"\n{partial")?;
        drop(task);
        let mut budget = MAX_RESTORE;
        let task = restore_one(&path, &emit, &mut budget)?.unwrap();
        assert_eq!(
            task.data
                .lock()
                .unwrap()
                .0
                .queue
                .as_ref()
                .unwrap()
                .pending_len(),
            9997
        );
        advance(&task);
        task.save().await?;
        drop(task);
        let task = restore_one(&path, &emit, &mut budget)?.unwrap();
        let data = task.data.lock().unwrap();
        let q = data.0.queue.as_ref().unwrap();
        assert_eq!(
            (q.pending_len(), q.folders, q.count, data.0.finished),
            (9994, 6, 10_006, 6)
        );
        drop(data);
        drop(task);
        // A truncated *committed* tail cannot silently replay older jobs.
        secure_options()
            .write(true)
            .open(&first)?
            .set_len(durable)?;
        assert!(restore_one(&path, &emit, &mut budget).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn malformed_or_ambiguous_checkpoints_do_not_replay() -> Result<()> {
        let (root, task) = fixture().await?;
        let path = task.path.clone();
        let emit = task.emit.clone();
        let before = fs::read(&path)?;
        task.data.lock().unwrap().0.queue.take();
        task.before_create().await?;
        drop(task);
        let mut budget = MAX_RESTORE;
        let restored = restore_one(&path, &emit, &mut budget)?.unwrap();
        assert!(restored.data.lock().unwrap().0.expanding);
        drop(restored);
        let dir = fs::canonicalize(root.0.join("downloads"))?;
        let slot = Slot {
            id: 0,
            job: Job::Download {
                dir,
                path: "/a".into(),
            },
            resume: Resume::default(),
        };
        let mut b: Batch = serde_json::from_slice(&before)?;
        b.cursor.as_mut().unwrap().remaining = 1;
        b.slots = vec![slot.clone(), slot];
        fs::write(&path, serde_json::to_vec(&b)?)?;
        assert!(restore_one(&path, &emit, &mut budget).is_err());
        b.slots[1].id = 1;
        b.direction = "upload".into();
        fs::write(&path, serde_json::to_vec(&b)?)?;
        assert!(restore_one(&path, &emit, &mut budget).is_err());
        b.direction = "download".into();
        b.cursor.as_mut().unwrap().remaining = usize::MAX;
        fs::write(&path, serde_json::to_vec(&b)?)?;
        assert!(restore_one(&path, &emit, &mut budget).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn private_modes_and_parent_link_recheck() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (root, task) = fixture().await?;
        for path in [
            task.path.clone(),
            queue_path(&task.path, false),
            task.path.with_extension("lock"),
        ] {
            assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
        }
        for path in [
            root.0.join("settings/transfers"),
            root.0.join("settings/transfers/host"),
            root.0.join("downloads"),
        ] {
            assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o700);
        }
        let dir = fs::canonicalize(root.0.join("downloads"))?;
        let download = Job::Download {
            dir: dir.clone(),
            path: "/data".into(),
        };
        let upload = Job::Upload {
            path: dir.join("source.txt"),
            dir: "/data".into(),
            source: Default::default(),
        };
        download.validate_parent().await?;
        upload.validate_parent().await?;
        let moved = dir.with_file_name("moved");
        fs::rename(&dir, &moved)?;
        symlink(&moved, &dir)?;
        assert!(download.validate_parent().await.is_err());
        assert!(upload.validate_parent().await.is_err());
        Ok(())
    }
    #[test]
    fn resume_is_scoped_to_verified_server_and_user() {
        let base = Path::new("test");
        let dir = directory(base, "a@[host]:22", "AA");
        assert_ne!(dir, directory(base, "a@[host]:22", "BB"));
        assert_ne!(dir, directory(base, "b@[host]:22", "AA"));
        assert_eq!(dir.parent(), Some(base));
    }
}

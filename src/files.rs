//! One SFTP worker per connection. All paths sent over SFTP use POSIX separators.
use anyhow::{Context, Result, bail, ensure};
use russh_sftp::{
    client::{SftpSession, fs::File as RemoteFile},
    protocol::{FileAttributes, OpenFlags},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt, SeekFrom},
    sync::mpsc,
};

const MAX_TEXT: usize = 2 * 1024 * 1024;
const BOM: &str = "\u{feff}";

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name].as_str().with_context(|| format!("缺少字段 {name}"))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

fn child(dir: &str, name: &str) -> Result<String> {
    ensure!(dir.starts_with('/') && valid_name(name), "无效的文件名");
    Ok(format!("{}/{name}", dir.trim_end_matches('/')))
}

fn parent(path: &str) -> &str {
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

// Never pass a remote path, alternate data stream or device name to the save dialog.
fn download_name(path: &str) -> String {
    let raw = path.rsplit('/').next().unwrap_or_default();
    let name: String = raw
        .chars()
        .take(120)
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
    let name = name.trim_end_matches(['.', ' ']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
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

async fn transfer(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    name: &str,
    total: u64,
    emit: &impl Fn(Value),
) -> Result<()> {
    let progress =
        |done: u64| emit(json!({"type":"transfer","name":name,"done":done,"total":total}));
    let mut last = Instant::now();
    let mut done = 0u64;
    let mut buffer = vec![0; 128 * 1024];
    progress(done);
    loop {
        let n = from.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(done <= total, "源文件在传输中变大，请刷新后重试");
        to.write_all(&buffer[..n]).await?;
        if last.elapsed() >= Duration::from_millis(120) {
            progress(done);
            last = Instant::now();
        }
    }
    ensure!(done == total, "源文件在传输中变小，请刷新后重试");
    to.flush().await?;
    progress(done);
    Ok(())
}

async fn list(sftp: &SftpSession, dir: &str, emit: &impl Fn(Value)) -> Result<String> {
    let path = sftp.canonicalize(dir).await.context("找不到该目录")?;
    ensure!(path.starts_with('/'), "服务器未返回绝对目录路径");
    // READDIR includes lstat information. Resolve symlinks only when opened
    // instead of issuing a separate STAT for every entry in e.g. /usr/bin.
    let entries = sftp
        .read_dir(path.as_str())
        .await
        .context("无法读取目录")?
        .filter_map(|entry| {
            let name = entry.file_name();
            if !valid_name(&name) {
                return None;
            }
            let attrs = entry.metadata();
            let kind = attrs.file_type();
            Some(json!({
                "name":name, "dir":kind.is_dir(), "link":kind.is_symlink(),
                "size":attrs.len(), "mtime":attrs.mtime,
                "mode":attrs.permissions.map(mode_string),
                "uid":attrs.uid, "gid":attrs.gid
            }))
        })
        .collect::<Vec<_>>();
    emit(json!({"type":"files","path":path,"entries":entries}));
    Ok(path)
}

async fn write_text(file: &mut RemoteFile, bytes: &[u8], truncate: bool) -> Result<()> {
    file.seek(SeekFrom::Start(0)).await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    if truncate {
        file.set_metadata(FileAttributes {
            size: Some(bytes.len() as u64),
            ..Default::default()
        })
        .await?;
        file.sync_all().await?;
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
    if data != original {
        if let Err(err) = write_text(&mut file, &data, data.len() < original.len()).await {
            // SFTP v3 has no conditional replace. Keep the old bytes in memory
            // and attempt to restore them if the connection is still usable.
            if let Err(restore) = write_text(&mut file, &original, true).await {
                bail!("写入失败，无法确认恢复结果，请检查远程文件。{err}（恢复时出错：{restore}）");
            }
            bail!("写入失败，已回写原内容。{err}");
        }
        file.seek(SeekFrom::Start(0)).await?;
        ensure!(
            read_text(&mut file).await? == data,
            "保存后校验失败，请检查远程文件"
        );
    }
    file.close()
        .await
        .context("服务器未确认保存，请检查远程文件")?;
    Ok(version(&real, &data))
}

async fn upload(sftp: &SftpSession, dir: &str, emit: &impl Fn(Value)) -> Result<bool> {
    let selection = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new().set_title("选择文件上传").pick_file()
    })
    .await?;
    let Some(path) = selection else {
        emit(json!({"type":"notice","text":"已取消上传"}));
        return Ok(false);
    };
    upload_file(sftp, dir, &path, emit).await?;
    Ok(true)
}

async fn upload_file(
    sftp: &SftpSession,
    dir: &str,
    path: &Path,
    emit: &impl Fn(Value),
) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("文件名无效")?;
    let target = child(dir, name)?;
    let mut source = fs::File::open(path).await?;
    let attrs = source.metadata().await?;
    ensure!(attrs.is_file(), "请选择普通文件");
    let mut remote = sftp
        .open_with_flags_and_attributes(
            target.as_str(),
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            FileAttributes {
                permissions: Some(0o600),
                ..Default::default()
            },
        )
        .await
        .context("无法创建文件，请检查目录权限或是否存在同名文件。上传不会覆盖原文件")?;
    let result: Result<()> = async {
        transfer(&mut source, &mut remote, name, attrs.len(), emit).await?;
        remote.close().await?;
        Ok(())
    }
    .await;
    if let Err(err) = result {
        if sftp.remove_file(target.as_str()).await.is_err() {
            bail!("上传中断，请检查未完成的文件 {target}。{err}");
        }
        return Err(err);
    }
    emit(json!({"type":"notice","text":format!("已上传 {name}")}));
    Ok(())
}

async fn download(sftp: &SftpSession, path: &str, emit: &impl Fn(Value)) -> Result<()> {
    ensure!(
        sftp.metadata(path).await?.file_type().is_file(),
        "只能下载普通文件"
    );
    let name = download_name(path);
    let suggested = name.clone();
    let choice = tokio::task::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("将远程文件另存为")
            .set_file_name(suggested)
            .save_file()
    })
    .await?;
    let Some(target) = choice else {
        emit(json!({"type":"notice","text":"已取消下载"}));
        return Ok(());
    };
    download_file(sftp, path, &target, emit).await
}

async fn download_file(
    sftp: &SftpSession,
    path: &str,
    target: &Path,
    emit: &impl Fn(Value),
) -> Result<()> {
    let mut remote = sftp.open(path).await?;
    let attrs = remote.metadata().await?;
    ensure!(attrs.file_type().is_file(), "只能下载普通文件");
    let size = attrs.size.context("服务器没有返回文件大小")?;
    let name = download_name(path);

    // Commit only after reaching EOF and checking length. An interrupted transfer
    // must not truncate a previous file selected in the save dialog.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let staged = target.with_file_name(format!(".harbor-{}-{nonce}.part", std::process::id()));
    let mut local = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .await?;
    let result: Result<()> = async {
        transfer(&mut remote, &mut local, &name, size, emit).await?;
        local.sync_all().await?;
        drop(local);
        fs::rename(&staged, target).await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(staged).await;
    }
    result?;
    emit(json!({"type":"notice","text":format!("已下载到 {}", target.display())}));
    Ok(())
}

pub async fn run(
    sftp: SftpSession,
    mut rx: mpsc::Receiver<Value>,
    emit: impl Fn(Value) + Send + Sync + 'static,
) {
    let mut cwd = String::from("/");
    let mut next = Some(json!({"op":"list", "path":"."}));
    while let Some(cmd) = next {
        let op = cmd["op"].as_str().unwrap_or_default();
        let result: Result<()> = async {
            let path = field(&cmd, "path")?;
            ensure!(!path.contains('\0'), "无效的路径");
            if op == "tree" {
                ensure!(path.starts_with('/'),"不是绝对目录");
                let names:Vec<String>=sftp.read_dir(path).await?.filter_map(|e|{
                    let name=e.file_name();
                    (e.metadata().file_type().is_dir() && valid_name(&name)).then_some(name)
                }).collect();
                emit(json!({"type":"tree","path":path,"names":names}));
                return Ok(());
            }
            if op == "list" {
                let dir = if path == ".." { parent(&cwd) } else { path };
                ensure!(dir == "." || dir.starts_with('/'), "目录请输入绝对路径");
                cwd = list(&sftp, dir, &emit).await?;
                return Ok(());
            }
            ensure!(path.starts_with('/'), "文件路径必须是绝对路径");
            match op {
                "open" => {
                    let attrs = sftp.metadata(path).await?;
                    if attrs.file_type().is_dir() {
                        cwd = list(&sftp, path, &emit).await?;
                    } else {
                        ensure!(attrs.file_type().is_file(), "只能编辑普通文件");
                        ensure!(attrs.size.unwrap_or_default() <= MAX_TEXT as u64,
                            "文件大于 2 MiB，请使用下载功能");
                        let real = sftp.canonicalize(path).await?;
                        let mut file = sftp.open(real.as_str()).await?;
                        let bytes = read_text(&mut file).await?;
                        let txt = as_text(&bytes)?;
                        emit(json!({
                            "type":"editor","path":path,
                            "text":txt.strip_prefix(BOM).unwrap_or(txt),"token":version(&real, &bytes)
                        }));
                    }
                }
                "save" => {
                    let token = save(&sftp, path, field(&cmd, "text")?, field(&cmd, "token")?).await?;
                    emit(json!({"type":"saved","path":path,"token":token}));
                }
                "download" => download(&sftp, path, &emit).await?,
                "upload" => {
                    if upload(&sftp, path, &emit).await? {
                        cwd = list(&sftp, path, &emit).await.context("上传已完成，刷新目录失败")?;
                    }
                }
                "mkdir" => {
                    ensure!(valid_name(path.rsplit('/').next().unwrap_or_default()), "目录名无效");
                    sftp.create_dir(path).await.context("无法创建文件夹，请检查权限或是否存在重名")?;
                    cwd = list(&sftp, parent(path), &emit).await.context("目录已创建，刷新失败")?;
                }
                _ => bail!("未知的文件操作"),
            }
            Ok(())
        }.await;
        if let Err(err) = result {
            emit(json!({"type":"fileError","op":op,"text":format!("{err:#}")}));
        }
        next = rx.recv().await;
    }
    let _ = sftp.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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

    #[tokio::test]
    async fn stream_length_and_progress() {
        let events = Mutex::new(Vec::new());
        let emit = |v| events.lock().unwrap().push(v);
        let bytes = vec![9; 370_000];
        let mut out = Vec::new();
        transfer(&mut bytes.as_slice(), &mut out, "sample", 370_000, &emit)
            .await
            .unwrap();
        assert_eq!(bytes, out);
        assert_eq!(events.lock().unwrap().last().unwrap()["done"], 370_000);
        assert!(
            transfer(
                &mut bytes.as_slice(),
                &mut Vec::new(),
                "sample",
                370_001,
                &emit
            )
            .await
            .is_err()
        );
        assert!(
            transfer(
                &mut bytes.as_slice(),
                &mut Vec::new(),
                "sample",
                369_999,
                &emit
            )
            .await
            .is_err()
        );
    }
}

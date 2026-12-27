//! Release metadata and assets come from the fixed public repository. Never
//! use a URL, destination path or command line supplied by a release.
use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufWriter},
    process::{Child, ChildStdout, Command},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/sakaiyuuji4/reefssh/releases/latest";
const DOWNLOAD: &str = "https://github.com/sakaiyuuji4/reefssh/releases/download";
const MAX_METADATA: u64 = 1024 * 1024;
const MAX_ASSET: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Asset {
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) sha256: [u8; 32],
}

#[derive(Debug, Clone)]
pub(crate) struct Release {
    pub(crate) version: String,
    pub(crate) notes: String,
    pub(crate) full: Asset,
    pub(crate) delta: Option<Asset>,
}

#[derive(Deserialize)]
struct Metadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<RemoteAsset>,
}

#[derive(Deserialize)]
struct RemoteAsset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn version(raw: &str) -> Option<[u64; 3]> {
    let mut parts = raw.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(numbers)
}

fn names(target: &str) -> (String, String) {
    let (installer, patch) = if cfg!(windows) {
        ("Windows-x64-Setup.exe", "Windows-x64.delta")
    } else {
        ("macOS-universal.dmg", "macOS-universal.delta")
    };
    (
        format!("ReefSSH-v{target}-{installer}"),
        format!("ReefSSH-v{CURRENT}-to-v{target}-{patch}"),
    )
}

fn find(assets: &[RemoteAsset], name: String) -> Option<Asset> {
    let mut matches = assets.iter().filter(|a| a.name == name);
    let asset = matches.next()?;
    if matches.next().is_some()
        || asset.state != "uploaded"
        || !(1..=MAX_ASSET).contains(&asset.size)
    {
        return None;
    }
    let hex = asset.digest.as_deref()?.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut sha256 = [0; 32];
    for (i, byte) in sha256.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(Asset {
        name,
        size: asset.size,
        sha256,
    })
}

fn parse(raw: &[u8]) -> Result<Option<Release>> {
    let invalid = tr("GitHub 版本信息无效", "Invalid GitHub release metadata");
    let info: Metadata = serde_json::from_slice(raw).context(invalid)?;
    if info.draft || info.prerelease {
        return Ok(None);
    }
    let target = info.tag_name.strip_prefix('v').context(invalid)?;
    if version(target).context(invalid)? <= version(CURRENT).context(invalid)? {
        return Ok(None);
    }
    let (installer, patch) = names(target);
    let full = find(&info.assets, installer).context(tr(
        "找不到可校验的安装包，请稍后重试",
        "No verifiable installer is available. Try again later.",
    ))?;
    let delta = find(&info.assets, patch).filter(|a| a.size < full.size);
    let notes = info
        .body
        .as_deref()
        .unwrap_or_default()
        .trim()
        .chars()
        .filter_map(|c| match c {
            '\n' => Some('\n'),
            '\t' => Some(' '),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => None,
            c if c.is_control() => None,
            _ => Some(c),
        })
        .take(4096)
        .collect();
    Ok(Some(Release {
        version: target.to_owned(),
        notes,
        full,
        delta,
    }))
}

fn asset_url(asset: &Asset) -> Result<String> {
    let invalid = tr("更新文件信息无效", "Invalid update asset");
    let target = asset
        .name
        .strip_prefix("ReefSSH-v")
        .and_then(|s| s.rsplit("-to-v").next())
        .and_then(|s| s.split_once('-'))
        .map(|(version, _)| version)
        .context(invalid)?;
    let (full, delta) = names(target);
    ensure!(
        (1..=MAX_ASSET).contains(&asset.size)
            && version(target).context(invalid)? > version(CURRENT).context(invalid)?
            && (asset.name == full || asset.name == delta),
        invalid
    );
    Ok(format!("{DOWNLOAD}/v{target}/{}", asset.name))
}

#[cfg(windows)]
fn curl() -> Result<Command> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, length: u32) -> u32;
    }
    let mut buf = vec![0u16; 32768];
    // SAFETY: buf holds exactly the number of writable WCHARs passed here.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(
        n > 0 && n < buf.len(),
        tr("找不到系统目录", "Windows system directory not found.")
    );
    let mut cmd = Command::new(PathBuf::from(OsString::from_wide(&buf[..n])).join("curl.exe"));
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok(cmd)
}

#[cfg(not(windows))]
fn curl() -> Result<Command> {
    ensure!(
        cfg!(target_os = "macos"),
        tr(
            "此系统暂不支持更新",
            "Updates are unavailable on this platform."
        )
    );
    Ok(Command::new("/usr/bin/curl"))
}

fn request(url: &str, limit: u64) -> Result<(Child, ChildStdout)> {
    let mut cmd = curl()?;
    // -q must be first. Ignore user curl configuration. GitHub release
    // assets redirect to HTTPS storage, the metadata endpoint must not.
    cmd.args([
        "-q",
        "--silent",
        "--fail",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--connect-timeout",
        "10",
        "--location",
        "--user-agent",
        concat!("ReefSSH/", env!("CARGO_PKG_VERSION")),
    ]);
    if url == API {
        cmd.args([
            "--max-redirs",
            "0",
            "--max-time",
            "25",
            "--header",
            "Accept: application/vnd.github+json",
        ]);
    } else {
        cmd.args(["--max-redirs", "4", "--max-time", "600"]);
    }
    let mut child = cmd
        .arg("--max-filesize")
        .arg(limit.to_string())
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context(tr(
            "无法启动系统 curl",
            "Could not start the system curl utility",
        ))?;
    let reader = child
        .stdout
        .take()
        .context(tr("无法读取下载内容", "Could not read the download"))?;
    Ok((child, reader))
}

async fn finish(mut child: Child) -> Result<()> {
    let failed = tr(
        "无法从 GitHub 下载更新，请检查网络后重试",
        "Could not download the update from GitHub. Check your connection and try again.",
    );
    ensure!(child.wait().await.context(failed)?.success(), failed);
    Ok(())
}

pub(crate) async fn check() -> Result<Option<Release>> {
    let (child, input) = request(API, MAX_METADATA)?;
    let mut bytes = Vec::new();
    input
        .take(MAX_METADATA + 1)
        .read_to_end(&mut bytes)
        .await
        .context(tr("无法读取版本信息", "Could not read release metadata"))?;
    ensure!(
        bytes.len() as u64 <= MAX_METADATA,
        tr("版本信息过大", "Release metadata is too large")
    );
    finish(child).await?;
    parse(&bytes)
}

struct Pending(Option<PathBuf>);

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

async fn save(asset: &Asset, path: &Path, mut input: impl AsyncRead + Unpin) -> Result<Pending> {
    let path = path.to_owned();
    let failed = tr("无法保存更新文件", "Could not save the update file");
    // Register cleanup in the same blocking operation as create_new so a
    // cancellation during open cannot leave an unowned partial download.
    let (pending, file) = tokio::task::spawn_blocking(move || {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok::<_, std::io::Error>((Pending(Some(path)), file))
    })
    .await
    .context(failed)?
    .context(failed)?;
    let mut out = BufWriter::with_capacity(128 * 1024, tokio::fs::File::from_std(file));
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = input
            .read(&mut buf)
            .await
            .context(tr("读取更新文件失败", "Could not read the update file"))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(
            size <= asset.size,
            tr("更新文件过大", "Update file exceeds its advertised size")
        );
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).await.context(failed)?;
    }
    ensure!(
        size == asset.size && <[u8; 32]>::from(hash.finalize()) == asset.sha256,
        tr(
            "更新文件大小或 SHA-256 校验失败",
            "Update file size or SHA-256 verification failed"
        )
    );
    out.flush().await.context(failed)?;
    out.get_ref().sync_all().await.context(failed)?;
    Ok(pending)
}

pub(super) async fn fetch(asset: &Asset, path: &Path) -> Result<()> {
    let (child, input) = request(&asset_url(asset)?, asset.size)?;
    let mut pending = save(asset, path, input).await?;
    finish(child).await?;
    pending.0 = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn metadata() -> Value {
        let (full, delta) = names("99.10.0");
        let asset = |name: String, size: u64| {
            json!({
                "name": name, "state":"uploaded", "size":size,
                "digest":format!("sha256:{}", "1b".repeat(32)),
                "browser_download_url":"https://other.invalid/ignored"
            })
        };
        json!({
            "tag_name":"v99.10.0", "draft":false, "prerelease":false,
            "body":"Release notes", "assets":[asset(full, 1000), asset(delta, 50)]
        })
    }

    #[test]
    fn stable_releases_use_numeric_versions_and_exact_names() {
        assert!(version("1.10.0") > version("1.9.99"));
        for bad in [
            "",
            "+1.2.3",
            "1.2",
            "01.2.3",
            "1.2.3-rc1",
            "1.2.3.4",
            "1.2.3/",
        ] {
            assert_eq!(version(bad), None, "{bad}");
        }
        let mut info = metadata();
        let release = parse(&serde_json::to_vec(&info).unwrap()).unwrap().unwrap();
        assert_eq!(release.version, "99.10.0");
        assert_eq!(release.notes, "Release notes");
        for mut a in [release.full, release.delta.unwrap()] {
            assert_eq!(a.sha256, [0x1b; 32]);
            assert_eq!(
                asset_url(&a).unwrap(),
                format!("{DOWNLOAD}/v99.10.0/{}", a.name)
            );
            a.name.push_str("?unexpected");
            assert!(asset_url(&a).is_err());
        }
        for flag in ["draft", "prerelease"] {
            info[flag] = json!(true);
            assert!(
                parse(&serde_json::to_vec(&info).unwrap())
                    .unwrap()
                    .is_none()
            );
            info[flag] = json!(false);
        }
        info["tag_name"] = json!(format!("v{CURRENT}"));
        assert!(
            parse(&serde_json::to_vec(&info).unwrap())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn release_notes_retain_lines_but_drop_controls_and_limit_characters() -> Result<()> {
        let mut info = metadata();
        info["body"] = json!(format!("一\r\n二\t\u{202e}三\0{}", "🐚".repeat(5000)));
        let notes = parse(&serde_json::to_vec(&info)?)?.unwrap().notes;
        assert!(notes.starts_with("一\n二 三🐚"));
        assert_eq!(notes.chars().count(), 4096);
        Ok(())
    }

    #[test]
    fn require_a_verified_installer_and_skip_invalid_or_larger_patches() -> Result<()> {
        for (field, value) in [
            ("name", json!("unrelated")),
            ("size", json!(0)),
            ("size", json!(MAX_ASSET + 1)),
            ("state", json!("starter")),
            ("digest", Value::Null),
            ("digest", json!(format!("sha256:{}", "+1".repeat(32)))),
        ] {
            let mut info = metadata();
            info["assets"][1][field] = value.clone();
            assert!(parse(&serde_json::to_vec(&info)?)?.unwrap().delta.is_none());
            info["assets"][0][field] = value;
            assert!(parse(&serde_json::to_vec(&info)?).is_err());
        }
        let mut info = metadata();
        info["assets"][1]["size"] = json!(1000);
        assert!(parse(&serde_json::to_vec(&info)?)?.unwrap().delta.is_none());
        let duplicate = info["assets"][0].clone();
        info["assets"].as_array_mut().unwrap().push(duplicate);
        assert!(parse(&serde_json::to_vec(&info)?).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_or_invalid_streams_remove_only_the_new_file() -> Result<()> {
        let path =
            std::env::temp_dir().join(format!("reef-update-{:016x}", getrandom::u64().unwrap()));
        let body = vec![42; 150_000];
        let mut asset = Asset {
            name: names("99.10.0").0,
            size: body.len() as u64,
            sha256: Sha256::digest(&body).into(),
        };
        let (mut tx, rx) = tokio::io::duplex(1);
        let mut waiting = Box::pin(save(&asset, &path, rx));
        tokio::select! {
            _ = &mut waiting => panic!("expected a pending download"),
            result = tx.write_all(b"ab") => result?,
        }
        assert!(path.exists());
        drop(waiting);
        assert!(!path.exists());
        for bad in [vec![42; 149_999], vec![42; 150_001], vec![41; 150_000]] {
            assert!(save(&asset, &path, &bad[..]).await.is_err());
            assert!(!path.exists());
        }
        let pending = save(&asset, &path, &body[..]).await?;
        asset.sha256 = [0; 32];
        assert!(save(&asset, &path, &body[..]).await.is_err());
        assert_eq!(fs::read(&path)?, body);
        // Even verified bytes remain provisional until curl exits successfully.
        drop(pending);
        assert!(!path.exists());
        Ok(())
    }
}

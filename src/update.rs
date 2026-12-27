//! Only run on request. The running app is a read-only baseline for a patch.
//! The platform installer owns discovery, elevation and rollback.
mod delta;
mod download;

use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
#[cfg(test)]
pub(crate) use download::Asset;
pub(crate) use download::{Release, check};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
struct Staging {
    dir: PathBuf,
    handed_off: AtomicBool,
}

impl Staging {
    fn create() -> Result<Self> {
        let nonce = getrandom::u64().map_err(|_| anyhow::anyhow!("No system entropy"))?;
        let dir = std::env::temp_dir().join(format!("ReefSSH-update-{nonce:016x}"));
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        Ok(Self {
            dir,
            handed_off: AtomicBool::new(false),
        })
    }

    fn target(&self) -> PathBuf {
        self.dir.join(if cfg!(windows) {
            "ReefSSH-Setup.exe"
        } else {
            "ReefSSH.dmg"
        })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Never recursively delete a temp directory. On success the installer
        // (or mounted image) must outlive this process in the OS temp folder.
        let _ = fs::remove_file(self.dir.join("update.delta"));
        if !self.handed_off.load(Ordering::Relaxed) {
            let _ = fs::remove_file(self.target());
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Installer {
    // Windows prevents other writers or renames until the installer is started.
    locked: Option<File>,
    staging: Staging,
    #[cfg(windows)]
    scope: Option<&'static str>,
}

#[cfg(windows)]
fn installed_scope(base: &Path) -> Option<&'static str> {
    let marker = base.parent()?.join("ReefSSH.install");
    if !fs::symlink_metadata(&marker).ok()?.is_file() || marker.metadata().ok()?.len() > 16 {
        return None;
    }
    match fs::read_to_string(marker)
        .ok()?
        .trim_start_matches('\u{feff}')
        .trim()
    {
        "all" => Some("all"),
        "current" => Some("current"),
        _ => None,
    }
}

impl Installer {
    fn ready(staging: Staging, base: &Path, full: &download::Asset, patched: bool) -> Result<Self> {
        let path = staging.target();
        if patched {
            let patch = staging.dir.join("update.delta");
            // macOS uses a read-only uncompressed image made from the same
            // signed bundles. Its target digest is in the verified patch.
            delta::apply(base, &patch, &path, cfg!(windows).then_some(&full.sha256)).context(
                tr(
                    "增量包与本机版本不匹配或已损坏",
                    "Incompatible or damaged patch",
                ),
            )?;
            fs::remove_file(patch)?;
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ
        }
        ensure!(
            fs::symlink_metadata(&path)?.is_file(),
            "Invalid update file"
        );
        let locked = options.open(&path)?;
        if cfg!(windows) || !patched {
            use sha2::{Digest, Sha256};
            let mut digest = Sha256::new();
            let count = std::io::copy(&mut &locked, &mut digest)?;
            ensure!(
                count == full.size && digest.finalize()[..] == full.sha256,
                tr("安装包校验失败", "Installer verification failed")
            );
        }
        Ok(Self {
            locked: Some(locked),
            staging,
            #[cfg(windows)]
            scope: installed_scope(base),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            locked: None,
            staging: Staging::create().unwrap(),
            #[cfg(windows)]
            scope: None,
        }
    }
}

pub(crate) async fn prepare(release: Release, use_delta: bool) -> Result<Installer> {
    let staging = tokio::task::spawn_blocking(Staging::create).await??;
    if use_delta {
        let patch = release.delta.as_ref().context("No matching delta")?;
        download::fetch(patch, &staging.dir.join("update.delta")).await?;
    } else {
        download::fetch(&release.full, &staging.target()).await?;
    }
    tokio::task::spawn_blocking(move || {
        Installer::ready(staging, &std::env::current_exe()?, &release.full, use_delta)
    })
    .await?
}

pub(crate) fn launch(installer: &Installer) -> Result<()> {
    let staging = &installer.staging;
    ensure!(
        installer.locked.is_some() && !staging.handed_off.load(Ordering::Relaxed),
        tr("更新文件不可用", "Update unavailable")
    );
    #[cfg(windows)]
    let mut command = {
        let mut cmd = Command::new(staging.target());
        if let Some(scope) = installer.scope {
            cmd.args(["--upgrade", scope]);
        }
        cmd
    };
    #[cfg(not(windows))]
    let mut command = {
        ensure!(cfg!(target_os = "macos"), "Unsupported platform");
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg(staging.target());
        cmd
    };
    command
        .current_dir(&staging.dir)
        .spawn()
        .context(tr("无法启动安装器", "Unable to start installer"))?;
    staging.handed_off.store(true, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn preparation_rejects_corruption_and_cleans_only_its_own_files() -> Result<()> {
        let stage = Staging::create()?;
        let path = stage.target();
        let user_file = stage.dir.join("personal");
        fs::write(&user_file, "keep")?;
        fs::write(&path, "edit")?;
        let full = Asset {
            name: "test".into(),
            size: 4,
            sha256: Sha256::digest(b"test").into(),
        };
        assert!(Installer::ready(stage, &user_file, &full, false).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(&user_file)?, "keep");
        fs::remove_file(&user_file)?;
        fs::remove_dir(user_file.parent().unwrap())?;

        let stage = Staging::create()?;
        let path = stage.target();
        fs::write(&path, "test")?;
        let installer = Installer::ready(stage, &user_file, &full, false)?;
        assert!(path.exists());
        drop(installer);
        assert!(!path.parent().unwrap().exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn only_known_installation_scopes_can_be_passed_to_setup() -> Result<()> {
        let stage = Staging::create()?;
        let base = stage.dir.join("ReefSSH.exe");
        let marker = stage.dir.join("ReefSSH.install");
        assert_eq!(installed_scope(&base), None);
        for (value, scope) in [
            ("current", Some("current")),
            ("all", Some("all")),
            ("all --arg", None),
        ] {
            fs::write(&marker, value)?;
            assert_eq!(installed_scope(&base), scope);
        }
        fs::remove_file(marker)?;
        Ok(())
    }
}

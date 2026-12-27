#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod components;
mod connection;
mod credentials;
mod external_edit;
mod files;
mod hub;
mod i18n;
#[cfg(test)]
mod integration_tests;
mod metrics;
#[cfg(all(test, windows))]
mod password_tests;
#[cfg(test)]
mod perf_tests;
mod permissions;
mod preview;
mod store;
mod stream;
mod transfer;
mod update;

mod native;

use anyhow::{Context, Result};
use i18n::{Language, tr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn run() -> Result<()> {
    // macOS app bundles can be read-only and may be moved between launches.
    #[cfg(target_os = "macos")]
    let dir = dirs::data_local_dir()
        .context(tr(
            "找不到本地应用支持目录",
            "Cannot locate Application Support",
        ))?
        .join("ReefSSH");
    #[cfg(not(target_os = "macos"))]
    let dir = {
        let exe = std::env::current_exe()?;
        let parent = exe
            .parent()
            .context(tr("程序路径无效", "Invalid application path"))?;
        if parent.join("ReefSSH.install").is_file() {
            dirs::data_local_dir()
                .context(tr(
                    "找不到用户的本地数据目录",
                    "Cannot locate the user data directory",
                ))?
                .join("ReefSSH")
        } else {
            parent.join("HarborData")
        }
    };
    store::prepare_data_directory(&dir).context(tr(
        "无法创建 ReefSSH 数据目录，请检查写入权限",
        "Cannot create the ReefSSH data folder. Check write permissions.",
    ))?;
    let store = Arc::new(Mutex::new(store::Store::load(
        dir.join("connections.json"),
    )?));
    Language::from_code(store.lock().unwrap().data.options["language"].as_str()).activate();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?;
    let result = {
        let _guard = runtime.enter();
        native::run(store, runtime.handle().clone())
    };
    runtime.shutdown_timeout(Duration::from_millis(400));
    result
}

fn main() {
    if let Err(e) = run() {
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("ReefSSH")
            .set_description(crate::trf!("启动失败\n{e:#}", "Startup failed\n{e:#}"))
            .show();
    }
}

//! Manual checks and downloads belong to the app, not the settings dialog.
use super::{App, Close, Msg as AppMsg, Prompt, Settings, Task, Value, json, tr};
use crate::update::{self, Installer, Release};
use std::sync::Arc;

pub(super) fn install_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr("退出并打开安装映像", "Quit and open disk image")
    } else {
        tr("退出并安装", "Quit and install")
    }
}

pub(super) fn install_notice(has_sessions: bool) -> String {
    let mut notice = if cfg!(target_os = "macos") {
        tr(
            "ReefSSH 将退出。请在打开的安装映像中运行安装器。",
            "ReefSSH will quit. Run the installer in the disk image that opens.",
        )
    } else {
        tr(
            "安装更新将退出 ReefSSH。",
            "ReefSSH will quit to install the update.",
        )
    }
    .to_owned();
    if has_sessions {
        notice.push_str(tr(
            "所有 SSH 会话都将断开。",
            " All SSH sessions will disconnect.",
        ));
    }
    notice
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Package {
    Delta,
    Full,
}

pub(super) fn package_size(release: &Release, package: Package) -> String {
    let count = match (&release.delta, package) {
        (Some(delta), Package::Delta) => delta.size,
        _ => release.full.size,
    };
    if count < 1024 {
        format!("{count} B")
    } else if count < 1024 * 1024 {
        format!("{:.1} KiB", count as f64 / 1024.)
    } else {
        format!("{:.1} MiB", count as f64 / (1024. * 1024.))
    }
}

#[derive(Clone)]
pub(super) enum Msg {
    Check,
    Checked(Result<Option<Arc<Release>>, String>, bool),
    Download(Package),
    Prepared(Result<Arc<Installer>, String>),
    Install,
}

#[derive(Default)]
pub(super) enum Updates {
    #[default]
    Idle,
    Checking,
    Current,
    CheckFailed(String),
    Offer(Arc<Release>, Stage),
}

pub(super) enum Stage {
    Available,
    Preparing(Package),
    Failed(Package, String),
    Ready {
        installer: Arc<Installer>,
        request: Option<u64>,
        error: Option<String>,
    },
    Launched,
}

impl Updates {
    pub(super) fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Offer(
                    _,
                    Stage::Preparing(_)
                        | Stage::Ready {
                            request: Some(_),
                            ..
                        }
                        | Stage::Launched
                )
        )
    }

    pub(super) fn package(&self) -> Option<Package> {
        match self {
            Self::Offer(release, Stage::Available) if release.delta.is_some() => {
                Some(Package::Delta)
            }
            Self::Offer(_, Stage::Available | Stage::Failed(..)) => Some(Package::Full),
            _ => None,
        }
    }

    pub(super) fn cancel_exit(&mut self) {
        if let Self::Offer(_, Stage::Ready { request, .. }) = self {
            *request = None;
        }
    }
}

impl App {
    pub(super) fn restore_settings(&mut self) {
        self.prompt_id = self.next();
        self.prompt = Some(Prompt::Prefs);
        self.focus("dismiss-focus");
    }

    pub(super) fn cancel_update_exit(&mut self) {
        if matches!(self.checking, Some((Close::Install, ..))) {
            self.checking = None;
        }
        self.updates.cancel_exit();
    }

    pub(super) fn handle_update(&mut self, msg: Msg) {
        let settings_open = matches!(self.prompt, Some(Prompt::Prefs));
        match msg {
            Msg::Check if settings_open && !self.updates.busy() && self.checking.is_none() => {
                self.updates = Updates::Checking;
                self.tasks.push(Task::perform(update::check(), |result| {
                    // Check the same installation marker as main, off the UI thread.
                    let portable = cfg!(windows)
                        && std::env::current_exe()
                            .is_ok_and(|exe| !exe.with_file_name("ReefSSH.install").is_file());
                    AppMsg::Update(Msg::Checked(
                        result
                            .map(|release| release.map(Arc::new))
                            .map_err(|e| e.to_string()),
                        portable,
                    ))
                }));
            }
            Msg::Checked(result, portable) if matches!(self.updates, Updates::Checking) => {
                self.portable = portable;
                self.updates = match result {
                    Ok(Some(release)) => Updates::Offer(release, Stage::Available),
                    Ok(None) => Updates::Current,
                    Err(error) => Updates::CheckFailed(error),
                };
            }
            Msg::Download(package) if settings_open && self.updates.package() == Some(package) => {
                let Updates::Offer(release, stage) = &mut self.updates else {
                    return;
                };
                *stage = Stage::Preparing(package);
                self.tasks.push(Task::perform(
                    update::prepare((**release).clone(), package == Package::Delta),
                    |result| {
                        AppMsg::Update(Msg::Prepared(
                            result.map(Arc::new).map_err(|e| e.to_string()),
                        ))
                    },
                ));
            }
            Msg::Prepared(result) => {
                if let Updates::Offer(_, stage) = &mut self.updates
                    && let Stage::Preparing(package) = *stage
                {
                    *stage = match result {
                        Ok(installer) => Stage::Ready {
                            installer,
                            request: None,
                            error: None,
                        },
                        Err(error) => Stage::Failed(package, error),
                    };
                }
            }
            Msg::Install
                if settings_open
                    && matches!(
                        self.updates,
                        Updates::Offer(_, Stage::Ready { request: None, .. })
                    ) =>
            {
                if self.settings != Settings::from_options(&self.init["options"]) {
                    self.error = tr(
                        "请先保存或取消设置修改，再安装更新。",
                        "Save or discard your settings changes before installing.",
                    )
                    .into();
                    return;
                }
                self.request_close(Close::Install);
            }
            _ => {}
        }
    }

    pub(super) fn prepare_update_exit(&mut self) {
        let id = self.next();
        if let Updates::Offer(_, Stage::Ready { request, error, .. }) = &mut self.updates
            && request.is_none()
        {
            if self
                .tx
                .send(json!({"op":"prepareUpdateExit","request":id}))
                .is_ok()
            {
                *request = Some(id);
                *error = None;
            } else {
                *error = Some(
                    tr(
                        "后台已停止，无法确认保存结果。更新已暂停。",
                        "The backend stopped before confirming the save. Update paused.",
                    )
                    .into(),
                );
            }
        }
    }

    pub(super) fn finish_update_exit(
        &mut self,
        event: &Value,
        launch: impl FnOnce(&Installer) -> anyhow::Result<()>,
    ) {
        let Updates::Offer(_, stage) = &mut self.updates else {
            return;
        };
        let Stage::Ready {
            request,
            installer,
            error,
        } = stage
        else {
            return;
        };
        if request.is_none() || *request != event["request"].as_u64() {
            return;
        }
        *request = None;
        if event["type"] == "updateExitFailed" {
            let reason = super::val(event, "text");
            *error = Some(crate::trf!(
                "保存失败，未启动安装器。{reason}",
                "Could not save. Installer not started. {reason}"
            ));
        } else if event["type"] == "updateExitReady" {
            match launch(installer) {
                Ok(()) => {
                    *stage = Stage::Launched;
                    self.tasks.push(iced::exit());
                }
                Err(e) => {
                    *error = Some(if cfg!(target_os = "macos") {
                        crate::trf!(
                            "无法打开安装映像。{e}",
                            "Could not open the disk image. {e}"
                        )
                    } else {
                        crate::trf!("安装器启动失败。{e}", "Could not start the installer. {e}")
                    })
                }
            }
        }
    }
}

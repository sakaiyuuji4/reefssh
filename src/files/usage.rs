use super::*;
use russh::ChannelMsg;

fn command(path: &str) -> Result<String> {
    ensure!(
        path == "/" || remote_path(path),
        tr("无效目录", "Invalid directory")
    );
    let path = path.replace('\'', "'\\''");
    Ok(format!(
        "# REEFSSH_USAGE\np='{path}'\n[ -d \"$p\" ] && [ ! -L \"$p\" ] || exit 2\nLC_ALL=C exec du -sk \"$p\""
    ))
}

pub(super) async fn measure(
    session: &crate::connection::Session,
    path: &str,
    mut cancel: tokio::sync::oneshot::Receiver<()>,
) -> Result<u64> {
    let script = command(path)?;
    let mut channel = tokio::select! {
        _ = &mut cancel => bail!("Cancelled"),
        channel = session.channel_open_session() => channel?,
    };
    channel.exec(true, script).await?;
    let mut output: Vec<u8> = Vec::new();
    let mut status = None;
    let mut denied = false;
    loop {
        let msg = tokio::select! {
            _ = &mut cancel => {
                tail::close(channel).await;
                bail!("Cancelled");
            }
            msg = channel.wait() => match msg { Some(msg) => msg, None => break },
        };
        match msg {
            ChannelMsg::Data { data } => output.extend(data.iter().take(64 - output.len())),
            ChannelMsg::ExtendedData { data, .. } => {
                denied |= String::from_utf8_lossy(&data).contains("Permission denied");
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close | ChannelMsg::Failure => break,
            _ => {}
        }
    }
    ensure!(
        !denied,
        tr(
            "权限不足，无法完整统计",
            "Permission denied. Incomplete scan."
        )
    );
    ensure!(
        status != Some(127),
        tr("服务器缺少 du 命令", "du is unavailable")
    );
    ensure!(
        status == Some(0),
        tr(
            "无法完整统计目录占用",
            "Could not measure the entire directory"
        )
    );
    let (kb, _) = std::str::from_utf8(
        output
            .split_inclusive(|b| b.is_ascii_whitespace())
            .next()
            .unwrap_or_default(),
    )?
    .split_once(char::is_whitespace)
    .context(tr("无效的统计结果", "Invalid disk usage"))?;
    kb.parse::<u64>()?
        .checked_mul(1024)
        .context(tr("目录大小超出范围", "Directory size overflow"))
}

#[test]
fn only_absolute_directories_are_quoted_as_one_argument() {
    assert!(
        command("/srv/a'b $(id)")
            .unwrap()
            .contains("p='/srv/a'\\''b $(id)'")
    );
    for path in ["-a", "/a/../b", "/a\0b", ""] {
        assert!(command(path).is_err());
    }
}

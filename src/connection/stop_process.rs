use super::{Session, probe_output};
use crate::i18n::tr;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use tokio::time::{Duration, timeout};

// Keep the stat check and signal in one shell, with no intervening SSH round
// trip. As in metrics.rs, field 22 is token 20 after the last ") " in stat.
// Reject multiline names rather than interpreting a partial record.
const STOP: &str = r#"export LC_ALL=C
set -f
reply() { printf '__REEFSSH_STOP__ %s\n' "$1"; exit 0; }
read_stat() {
    IFS= read -r stat && ! IFS= read -r extra
}
if ! read_stat 2>/dev/null < "/proc/$pid/stat"; then
    [ -r /proc/self/stat ] || reply UNAVAILABLE
    [ -d "/proc/$pid" ] || reply GONE
    [ -r "/proc/$pid/stat" ] || reply DENIED
    reply UNAVAILABLE
fi
case "$stat" in "$pid ("*") "*) ;; *) reply UNAVAILABLE ;; esac
IFS=' '
set -- ${stat##*") "}
[ "$#" -ge 20 ] || reply UNAVAILABLE
case "$1" in Z|X|x) reply GONE ;; esac
[ "${20}" = "$start" ] || reply CHANGED
if command kill -TERM "$pid" 2>/dev/null; then reply SENT; fi
[ -d "/proc/$pid" ] || reply GONE
reply DENIED
"#;

fn command(cmd: &Value) -> Result<String> {
    let invalid = tr(
        "进程标识无效，请刷新列表",
        "Invalid process identity. Refresh the list.",
    );
    ensure!(cmd["op"] == "stopProcess", invalid);
    // Linux pid_t is signed. Reject group selectors, init and overflow before
    // formatting either field. The monitor uses u64::MAX for missing ticks.
    let pid = cmd["pid"]
        .as_u64()
        .filter(|p| (2..=i32::MAX as u64).contains(p))
        .context(invalid)?;
    let start = cmd["start"]
        .as_u64()
        .filter(|s| (1..u64::MAX).contains(s))
        .context(invalid)?;
    Ok(format!(
        "# REEFSSH_STOP_V1\npid={pid} start={start}\n{STOP}"
    ))
}

fn response(output: &[u8]) -> Result<()> {
    match output {
        b"__REEFSSH_STOP__ SENT\n" => Ok(()),
        b"__REEFSSH_STOP__ GONE\n" => bail!(tr("进程已退出", "The process has exited.")),
        b"__REEFSSH_STOP__ CHANGED\n" => bail!(tr(
            "PID 已指向其他进程，未发送信号",
            "The PID now identifies another process. No signal sent."
        )),
        b"__REEFSSH_STOP__ DENIED\n" => bail!(tr(
            "权限不足，无法向该进程发送信号",
            "Permission denied sending a signal to this process."
        )),
        b"__REEFSSH_STOP__ UNAVAILABLE\n" => bail!(tr(
            "无法核对进程启动时间，未发送信号",
            "Could not verify the process start time. No signal sent."
        )),
        _ => bail!(tr(
            "未确认是否已发送信号，请刷新进程列表",
            "Signal delivery unconfirmed. Refresh the process list."
        )),
    }
}

pub(super) async fn stop(session: &Session, cmd: &Value) -> Result<()> {
    let script = command(cmd)?;
    match timeout(Duration::from_secs(5), probe_output(session, &script)).await {
        Ok(bytes) => response(bytes.as_deref().unwrap_or_default()),
        Err(_) => bail!(tr(
            "等待超时，信号发送结果未知，请刷新进程列表",
            "Timed out. Signal delivery unknown. Refresh the process list."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_group_selectors_init_overflow_and_non_integer_inputs() {
        let request = json!({"op":"stopProcess","pid":42,"start":9876});
        for bad in [
            json!(null),
            json!(true),
            json!(-1),
            json!(0),
            json!(42.0),
            json!(u64::MAX),
            json!("42"),
            json!("42; echo unsafe"),
        ] {
            for field in ["pid", "start"] {
                let mut cmd = request.clone();
                cmd[field] = bad.clone();
                assert!(command(&cmd).is_err(), "{cmd}");
            }
        }
        for pid in [1, i32::MAX as u64 + 1] {
            assert!(command(&json!({"op":"stopProcess","pid":pid,"start":1})).is_err());
        }
        assert!(command(&json!({"op":"stopProcess","pid":2})).is_err());
        assert!(command(&json!({"op":"other","pid":2,"start":1})).is_err());
    }

    #[test]
    fn only_decimal_identifiers_enter_the_fixed_script() {
        let cmd = json!({"op":"stopProcess","pid":2,"start":9007199254740993_u64,
            "name":"$(echo unsafe)","signal":"KILL"});
        let script = command(&cmd).unwrap();
        assert_eq!(
            script,
            format!("# REEFSSH_STOP_V1\npid=2 start=9007199254740993\n{STOP}")
        );
        assert_eq!(script.matches("kill -TERM \"$pid\"").count(), 1);
    }

    #[test]
    fn only_a_single_complete_sent_reply_confirms_delivery() {
        assert!(response(b"__REEFSSH_STOP__ SENT\n").is_ok());
        for text in [
            "",
            "SENT\n",
            "__REEFSSH_STOP__ SENT",
            "__REEFSSH_STOP__ SENT\n__REEFSSH_STOP__ SENT\n",
            "__REEFSSH_STOP__ GONE\n",
            "__REEFSSH_STOP__ CHANGED\n",
            "__REEFSSH_STOP__ DENIED\n",
            "__REEFSSH_STOP__ UNAVAILABLE\n",
        ] {
            assert!(response(text.as_bytes()).is_err(), "{text:?}");
        }
    }
}

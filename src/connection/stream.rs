use super::{Emit, Session, WAIT};
use crate::{components, i18n::tr};
use anyhow::{Context, Result, bail, ensure};
use russh::{Channel, ChannelMsg, Sig, client};
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, mpsc::Receiver},
    time::{Duration, Instant, sleep_until, timeout},
};

const FRAME: usize = 32 * 1024;
const INTERVAL: Duration = Duration::from_millis(80);

#[derive(Default)]
struct Log {
    bytes: Vec<u8>,
    started: bool,
    dirty: bool,
}

impl Log {
    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.bytes.extend_from_slice(data);
        if !self.started {
            let Some(body) =
                components::shell_payload(&self.bytes).strip_prefix(components::TEXT_HEADER)
            else {
                ensure!(
                    self.bytes.len() < 8192,
                    tr("日志响应头无效", "Invalid log header")
                );
                return Ok(());
            };
            let offset = self.bytes.len() - body.len();
            self.bytes.drain(..offset);
            self.started = true;
        }
        // Even a silent container must transition from connecting to live.
        self.dirty = true;
        Ok(())
    }

    fn take(&mut self, done: bool) -> String {
        self.dirty = false;
        if !self.started {
            return String::new();
        }
        let mut end = self.bytes.len();
        if !done {
            // A packet can end inside a UTF-8 character or between CR and LF.
            if self.bytes.ends_with(b"\r") {
                end -= 1;
            } else {
                for n in 1..=end.min(3) {
                    if std::str::from_utf8(&self.bytes[end - n..])
                        .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
                    {
                        end -= n;
                        break;
                    }
                }
            }
        }
        // The viewer joins partial rows before decoding ANSI. Replacing ESC or
        // BEL here would turn control sequences into visible log content.
        let text = String::from_utf8_lossy(&self.bytes[..end]).replace("\r\n", "\n");
        self.bytes.drain(..end);
        text
    }

    fn finish(&self, status: Option<u32>) -> Result<()> {
        if !self.started && !self.bytes.is_empty() {
            components::response(&self.bytes)?;
        }
        ensure!(
            self.started && status == Some(0),
            tr("日志流异常结束", "Log stream failed")
        );
        Ok(())
    }
}

// A single credit is shared only with this stream. A slow view applies SSH
// backpressure on its own channel while control messages remain selectable.
async fn control(rx: &mut Receiver<Value>, id: u64, credit: &Notify) -> Option<Value> {
    while let Some(cmd) = rx.recv().await {
        if cmd["op"] == "componentStream" {
            return Some(cmd);
        }
        if cmd["streamId"] == id {
            match cmd["op"].as_str() {
                Some("stopStream") => break,
                Some("streamAck") => credit.notify_one(),
                _ => {}
            }
        }
    }
    None
}

async fn follow(
    channel: &mut Channel<client::Msg>,
    id: u64,
    log: &mut Log,
    credit: &Notify,
    emit: &Emit,
) -> Result<()> {
    let mut status = None;
    let deadline = Instant::now() + WAIT;
    let mut next = Instant::now() + INTERVAL;
    loop {
        tokio::select! {
            biased;
            _ = sleep_until(deadline), if !log.started => {
                bail!(tr("等待日志超时", "Timed out waiting for logs"));
            }
            _ = sleep_until(next), if log.dirty => {
                let text = log.take(false);
                credit.notified().await;
                emit(json!({"type":"streamData","streamId":id,"text":text,"done":false}));
                next = Instant::now() + INTERVAL;
            }
            msg = channel.wait(), if log.bytes.len() < FRAME => match msg {
                Some(ChannelMsg::Data { data }) => log.append(&data)?,
                Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status),
                Some(ChannelMsg::ExitSignal { .. } | ChannelMsg::Failure) => return log.finish(None),
                Some(ChannelMsg::Close) | None => return log.finish(status),
                _ => {}
            },
        }
    }
}

pub(super) async fn serve(session: &Session, mut rx: Receiver<Value>, emit: &Emit) {
    let mut pending = None;
    loop {
        let cmd = match pending.take() {
            Some(cmd) => cmd,
            None => match rx.recv().await {
                Some(cmd) => cmd,
                None => return,
            },
        };
        let Some(id) = cmd["streamId"]
            .as_u64()
            .filter(|_| cmd["op"] == "componentStream")
        else {
            continue;
        };
        // Keep the confirmation future alive until we have a channel to close.
        // Queued stops and replacements take priority over sending exec.
        let mut channel = timeout(WAIT, session.channel_open_session()).await;
        let mut log = Log::default();
        let credit = Notify::new();
        credit.notify_one();
        let run = async {
            let (script, source) = components::command(&cmd)?;
            let Ok(Ok(ch)) = &mut channel else {
                bail!(tr("无法打开日志通道", "Could not open the log channel"));
            };
            let open = async {
                ch.exec(true, script).await?;
                ch.data(source.as_bytes()).await?;
                ch.eof().await
            };
            timeout(WAIT, open)
                .await
                .context(tr("日志通道启动超时", "Log channel timed out"))??;
            follow(ch, id, &mut log, &credit, emit).await
        };
        tokio::select! {
            biased;
            replacement = control(&mut rx, id, &credit) => pending = replacement,
            result = run => {
                let mut event = json!({"type":"streamData","streamId":id,"text":log.take(true),"done":true});
                if let Err(err) = &result {
                    event["error"] = json!(err.to_string());
                }
                emit(event);
                if result.is_ok() {
                    continue;
                }
            }
        }
        if let Ok(Ok(ch)) = channel {
            // A quiet follower may never write again to notice a closed pipe.
            let _ = timeout(Duration::from_millis(500), async {
                let _ = ch.signal(Sig::TERM).await;
                ch.close().await
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_header_and_unicode_at_every_byte_boundary() {
        let bytes = "banner\r\nREEF_TEXT\n\x1b[32m日志🐳\x1b[0m\r\nREEF_TEXT\n尾\x1b".as_bytes();
        for split in 0..=bytes.len() {
            let mut log = Log::default();
            log.append(&bytes[..split]).unwrap();
            let mut text = log.take(false);
            log.append(&bytes[split..]).unwrap();
            log.finish(Some(0)).unwrap();
            text.push_str(&log.take(true));
            assert_eq!(text, "\x1b[32m日志🐳\x1b[0m\nREEF_TEXT\n尾\x1b", "{split}");
        }
    }

    #[test]
    fn silent_container_reports_ready_only_once() {
        let mut log = Log::default();
        log.append(b"REEF_").unwrap();
        assert!(!log.dirty);
        log.append(b"TEXT\n").unwrap();
        assert!(log.dirty);
        assert!(log.take(false).is_empty());
        assert!(!log.dirty);
    }

    #[test]
    fn errors_and_incomplete_sequences_are_finalized_once() {
        let mut log = Log::default();
        log.append(b"banner\n{\"ok\":false,\"text\":\"changed\"}\n")
            .unwrap();
        assert_eq!(log.finish(Some(0)).unwrap_err().to_string(), "changed");
        assert!(log.take(true).is_empty());
        assert!(log.append(&[0; 8192]).is_err());

        let mut log = Log::default();
        log.append(b"REEF_TEXT\n\xffx\xe4\xb8").unwrap();
        assert_eq!(log.take(false), "\u{fffd}x");
        assert!(log.finish(Some(1)).is_err());
        assert_eq!(log.take(true), "\u{fffd}");
        assert!(log.take(true).is_empty());
    }

    #[tokio::test]
    async fn stale_commands_ignored_and_ack_credit_never_accumulates() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(5);
        let credit = Notify::new();
        for (op, id) in [
            ("stopStream", 1),
            ("streamAck", 2),
            ("streamAck", 2),
            ("componentStream", 3),
        ] {
            tx.try_send(json!({"op":op,"streamId":id})).unwrap();
        }
        let next = control(&mut rx, 2, &credit).await.unwrap();
        assert_eq!(next["streamId"], 3);
        credit.notified().await;
        tx.try_send(json!({"op":"streamAck","streamId":2})).unwrap();
        tx.try_send(json!({"op":"stopStream","streamId":3}))
            .unwrap();
        assert!(control(&mut rx, 3, &credit).await.is_none());
        tokio::select! {
            biased;
            _ = credit.notified() => panic!("unexpected credit"),
            _ = std::future::ready(()) => {}
        }
    }
}

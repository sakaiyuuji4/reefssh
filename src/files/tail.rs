//! Follow the already validated live preview over a separate SSH channel.
//! SFTP remains the source of truth at startup and after a failed handoff.
use super::{LIVE_WINDOW, Preview};
use crate::connection::{Emit, Session};
use russh::{Channel, ChannelMsg, Sig, client};
use serde_json::{Value, json};
use tokio::{
    sync::mpsc::Receiver,
    time::{Duration, Instant, sleep_until, timeout},
};

const STARTUP: Duration = Duration::from_secs(4);
const INTERVAL: Duration = Duration::from_millis(125);
const CATCH_UP: Duration = Duration::from_millis(64);
const HEADER: &[u8] = b"REEF_TAIL_V1\n";

pub(super) fn eligible(cursor: &Preview) -> bool {
    cursor.mode == "live"
        && !cursor.more
        && super::remote_path(&cursor.path)
        && !cursor.path.chars().any(char::is_control)
}

fn command() -> String {
    let script = include_str!("tail.sh").replace('\'', "'\\''");
    format!("# REEFSSH_FILE_TAIL_V1\nsh -c '{script}'")
}

struct Active {
    token: u64,
    id: u64,
    channel: Channel<client::Msg>,
    expected: Vec<u8>,
    bytes: Vec<u8>,
    dirty: bool,
    deadline: Instant,
    last_frame: Instant,
    unacked: usize,
}

impl Active {
    async fn start(session: &Session, cursor: &Preview, id: u64) -> Option<Self> {
        // tail -c +N uses a one-based byte offset. Replay a short overlap so
        // rotation between SFTP and exec cannot splice unrelated files together.
        let offset = cursor.next - cursor.anchor.len() as u64 + 1;
        let input = format!("{offset}\n{}\n", cursor.path);
        let channel = timeout(STARTUP, session.channel_open_session())
            .await
            .ok()?
            .ok()?;
        let setup = async {
            channel.exec(true, command()).await?;
            channel.data(input.as_bytes()).await
        };
        if !matches!(timeout(STARTUP, setup).await, Ok(Ok(()))) {
            close(channel).await;
            return None;
        }
        Some(Self {
            token: cursor.token,
            id,
            channel,
            expected: [HEADER, &cursor.anchor[..]].concat(),
            bytes: Vec::new(),
            dirty: false,
            deadline: Instant::now() + STARTUP,
            last_frame: Instant::now(),
            unacked: 0,
        })
    }

    async fn frame(&mut self) -> Option<String> {
        // Keep timers and partial packets across select! cancellation by
        // file commands. An idle follower only waits for the SSH channel.
        loop {
            // Only a full buffer can accelerate delivery. Keep one frame in
            // flight and cap catch-up at about 16 updates per second.
            let full = self.bytes.len() >= LIVE_WINDOW;
            let interval = if full { CATCH_UP } else { INTERVAL };
            tokio::select! {
                biased;
                _ = sleep_until(self.deadline), if !self.expected.is_empty() => return None,
                _ = sleep_until(self.last_frame + interval), if self.dirty => {
                    self.dirty = self.bytes.len() > LIVE_WINDOW;
                    let end = self.bytes.len().min(LIVE_WINDOW);
                    let text = crate::preview::live_text(&self.bytes[..end]).ok()?.to_owned();
                    if !text.is_empty() {
                        self.last_frame = Instant::now();
                        return Some(text);
                    }
                }
                msg = self.channel.wait(), if !full => match msg? {
                    ChannelMsg::Data { data } => {
                        let n = self.expected.len().min(data.len());
                        if data[..n] != self.expected[..n] {
                            return None;
                        }
                        self.expected.drain(..n);
                        self.bytes.extend_from_slice(&data[n..]);
                        self.dirty |= data.len() > n;
                    }
                    ChannelMsg::Success | ChannelMsg::WindowAdjusted { .. } => {}
                    // Check stderr (rotation/truncation) via SFTP immediately.
                    // An empty replacement may never produce another byte.
                    _ => return None,
                },
            }
        }
    }
}

pub(super) async fn close(channel: Channel<client::Msg>) {
    let _ = timeout(Duration::from_millis(500), async {
        let _ = channel.eof().await;
        let _ = channel.signal(Sig::TERM).await;
        channel.close().await
    })
    .await;
}

#[derive(Default)]
pub(super) struct Follower(Option<Active>);

impl Follower {
    async fn stop(&mut self) {
        if let Some(active) = self.0.take() {
            close(active.channel).await;
        }
    }

    pub(super) async fn next_command(
        &mut self,
        rx: &mut Receiver<Value>,
        session: &Session,
        cursor: &mut Option<Preview>,
        emit: &Emit,
    ) -> Option<Value> {
        loop {
            let cmd = if let Some(active) = &mut self.0 {
                tokio::select! {
                    biased;
                    cmd = rx.recv() => cmd,
                    text = active.frame(), if active.unacked == 0 => {
                        let mut event = json!({"type":"fileTail","token":active.token,"streamId":active.id});
                        if let Some(text) = text {
                            active.unacked = text.len();
                            event["text"] = text.into();
                        } else {
                            event["done"] = true.into();
                            self.stop().await;
                        }
                        emit(event);
                        continue;
                    }
                }
            } else {
                rx.recv().await
            };
            let Some(cmd) = cmd else {
                self.stop().await;
                return None;
            };
            if cmd["op"] != "fileTail" {
                if cmd["op"] == "preview" {
                    self.stop().await;
                }
                return Some(cmd);
            }
            let (Some(token), Some(id)) = (cmd["token"].as_u64(), cmd["streamId"].as_u64()) else {
                continue;
            };
            if cmd["action"] == "start" {
                let Some(p) = cursor.as_mut().filter(|p| p.token == token && eligible(p)) else {
                    emit(json!({"type":"fileTail","token":token,"streamId":id,"done":true}));
                    continue;
                };
                self.stop().await;
                p.verify_anchor = true;
                self.0 = Active::start(session, p, id).await;
                if self.0.is_none() {
                    emit(json!({"type":"fileTail","token":token,"streamId":id,"done":true}));
                }
            } else if let Some(active) = &mut self.0
                && (token, id) == (active.token, active.id)
            {
                if cmd["action"] == "stop" {
                    self.stop().await;
                } else if cmd["action"] == "ack"
                    && let Some(p) = cursor.as_mut()
                    && active.unacked > 0
                {
                    // A pause or a hidden tab may discard a queued frame.
                    // Advance only once the viewer has actually appended it.
                    let n = std::mem::take(&mut active.unacked);
                    p.next += n as u64;
                    p.end = p.next;
                    p.remember(&active.bytes[..n]);
                    active.bytes.drain(..n);
                }
            }
        }
    }
}

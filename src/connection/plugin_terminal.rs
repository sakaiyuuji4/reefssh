//! One plugin PTY per SSH session. Replacing or closing it drops a dedicated
//! stop sender, independent of both the input queue and output credit.
use super::{Emit, STARTUP_BYTES, Session, WAIT, dimensions, terminal_output};
use crate::{components, i18n::tr};
use anyhow::{Context, Result, bail, ensure};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, client};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    time::{Duration, timeout},
};

enum Input {
    Data(String),
    Resize(u32, u32),
}

struct Active {
    id: u64,
    input: mpsc::Sender<Input>,
    credit: Arc<Semaphore>,
    _stop: oneshot::Sender<()>,
}

pub(super) struct Request {
    id: u64,
    command: String,
    size: (u32, u32),
    input: mpsc::Receiver<Input>,
    credit: Arc<Semaphore>,
    stop: oneshot::Receiver<()>,
}

pub(super) struct Controller {
    requests: mpsc::Sender<Request>,
    active: Option<Active>,
}

pub(super) fn channel() -> (Controller, mpsc::Receiver<Request>) {
    let (requests, rx) = mpsc::channel(4);
    (
        Controller {
            requests,
            active: None,
        },
        rx,
    )
}

impl Controller {
    pub(super) fn close(&mut self) {
        self.active = None;
    }

    pub(super) fn dispatch(&mut self, mut cmd: Value) -> Result<()> {
        let id = cmd["terminalId"]
            .as_u64()
            .context(tr("缺少终端编号", "Missing terminal ID"))?;
        if cmd["op"] == "componentTerminal" {
            let command = components::terminal_command(&cmd)?;
            let (input, rx) = mpsc::channel(256);
            let (stop, cancelled) = oneshot::channel();
            let credit = Arc::new(Semaphore::new(1));
            self.requests
                .try_send(Request {
                    id,
                    command,
                    size: dimensions(&cmd),
                    input: rx,
                    credit: credit.clone(),
                    stop: cancelled,
                })
                .map_err(|_| {
                    anyhow::anyhow!(tr(
                        "无法打开插件终端，请稍后重试",
                        "Cannot open the plugin terminal. Try again later."
                    ))
                })?;
            self.active = Some(Active {
                id,
                input,
                credit,
                _stop: stop,
            });
            return Ok(());
        }
        let Some(active) = self.active.as_ref().filter(|a| a.id == id) else {
            return Ok(());
        };
        let input = match cmd["op"].as_str() {
            Some("terminalClose") => {
                self.close();
                return Ok(());
            }
            Some("terminalAck") => {
                if active.credit.available_permits() == 0 {
                    active.credit.add_permits(1);
                }
                return Ok(());
            }
            Some("terminalResize") => {
                let (cols, rows) = dimensions(&cmd);
                Input::Resize(cols, rows)
            }
            Some("terminalInput") => {
                let Value::String(data) = cmd["data"].take() else {
                    bail!(tr("终端输入无效", "Invalid terminal input"));
                };
                Input::Data(data)
            }
            _ => bail!(tr("未知操作", "Unknown action")),
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = active.input.try_send(input) {
            bail!(tr("插件终端输入过快", "Plugin terminal input queue full"));
        }
        Ok(())
    }
}

async fn accepted(read: &mut ChannelReadHalf, startup: &mut Vec<u8>) -> Result<()> {
    loop {
        match read.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                ensure!(
                    startup.len() + data.len() <= STARTUP_BYTES,
                    tr(
                        "终端启动输出过大",
                        "Terminal startup output exceeded the limit"
                    )
                );
                startup.extend_from_slice(&data);
            }
            Some(ChannelMsg::WindowAdjusted { .. } | ChannelMsg::XonXoff { .. }) => {}
            _ => bail!(tr(
                "服务器拒绝启动插件终端",
                "The server refused to start the plugin terminal."
            )),
        }
    }
}

async fn send_input(
    write: &ChannelWriteHalf<client::Msg>,
    mut input: mpsc::Receiver<Input>,
) -> Result<()> {
    while let Some(cmd) = input.recv().await {
        match cmd {
            Input::Data(data) => write.data_bytes(data).await?,
            Input::Resize(cols, rows) => write.window_change(cols, rows, 0, 0).await?,
        }
    }
    Ok(())
}

async fn output(
    read: &mut ChannelReadHalf,
    id: u64,
    startup: Vec<u8>,
    credit: &Semaphore,
    emit: &Emit,
) -> Result<()> {
    let send = |bytes: &[u8]| {
        let mut event = terminal_output(bytes);
        event["type"] = json!("terminalData");
        event["terminalId"] = json!(id);
        emit(event);
    };
    if !startup.is_empty() {
        credit.acquire().await?.forget();
        send(&startup);
    }
    drop(startup);
    let mut drain = async || -> Result<Option<ChannelMsg>> {
        loop {
            match read.wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    credit.acquire().await?.forget();
                    send(&data);
                }
                Some(ChannelMsg::Close) | None => return Ok(None),
                Some(
                    end @ (ChannelMsg::Eof
                    | ChannelMsg::ExitStatus { .. }
                    | ChannelMsg::ExitSignal { .. }),
                ) => return Ok(Some(end)),
                Some(ChannelMsg::Failure) => bail!(tr(
                    "插件终端异常退出",
                    "Plugin terminal terminated unexpectedly."
                )),
                _ => {}
            }
        }
    };
    // Exit status and EOF can arrive in either order. Drain final diagnostics
    // under the same credit, but don't wait forever for a peer expecting close.
    let Some(first) = drain().await? else {
        return Ok(());
    };
    let last = timeout(Duration::from_secs(1), drain())
        .await
        .unwrap_or(Ok(None))?;
    let status = if matches!(first, ChannelMsg::Eof) {
        last
    } else {
        Some(first)
    };
    match status {
        Some(ChannelMsg::ExitStatus { exit_status }) if exit_status != 0 => bail!(crate::trf!(
            "插件终端退出，状态码 {exit_status}",
            "Plugin terminal exited with status {exit_status}"
        )),
        Some(ChannelMsg::ExitSignal { .. }) => bail!(tr(
            "插件终端异常退出",
            "Plugin terminal terminated unexpectedly."
        )),
        _ => Ok(()),
    }
}

async fn run(session: &Session, request: Request, emit: &Emit) -> Result<()> {
    let Request {
        id,
        command,
        size: (cols, rows),
        input,
        credit,
        mut stop,
    } = request;
    if input.is_closed() {
        return Ok(());
    }
    // Finish opening first so that a cancellation can close the exact channel
    // even if the user dismissed the terminal during the SSH round trip.
    let (mut read, write) = timeout(WAIT, session.channel_open_session())
        .await
        .context(tr(
            "打开插件终端超时",
            "Timed out opening the plugin terminal",
        ))?
        .context(tr(
            "无法打开插件终端通道",
            "Could not open the plugin terminal channel.",
        ))?
        .split();
    let run = async {
        let mut startup = Vec::new();
        timeout(WAIT, async {
            write
                .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
                .await?;
            accepted(&mut read, &mut startup).await?;
            write.exec(true, command).await?;
            accepted(&mut read, &mut startup).await
        })
        .await
        .context(tr(
            "启动插件终端超时",
            "Timed out starting the plugin terminal",
        ))??;
        emit(json!({"type":"terminalReady","terminalId":id}));
        tokio::select! {
            result = output(&mut read, id, startup, &credit, emit) => result,
            result = send_input(&write, input) => result,
        }
    };
    let result = tokio::select! {
        biased;
        _ = &mut stop => Ok(()),
        result = run => result,
    };
    let _ = timeout(Duration::from_millis(500), write.close()).await;
    result
}

pub(super) async fn serve(session: &Session, mut requests: mpsc::Receiver<Request>, emit: &Emit) {
    while let Some(request) = requests.recv().await {
        let mut event = json!({"type":"terminalClosed","terminalId":request.id});
        if let Err(error) = run(session, request, emit).await {
            event["error"] = json!(error.to_string());
        }
        emit(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: u64) -> Value {
        json!({
            "op":"componentTerminal","terminalId":id,"tool":"docker","action":"terminal",
            "target":"a".repeat(64),"name":"web","shell":"sh","root":0,
            "cols":92,"rows":36,"remoteRuntime":"sh","remoteSource":"echo fixture"
        })
    }

    #[tokio::test]
    async fn replacement_isolates_input_size_credit_and_close() -> Result<()> {
        let (mut controller, mut rx) = channel();
        controller.dispatch(request(1))?;
        let mut first = rx.recv().await.unwrap();
        controller.dispatch(request(2))?;
        assert_eq!(
            first.stop.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        let next = rx.recv().await.unwrap();
        assert_eq!(next.size, (92, 36));
        next.credit.try_acquire()?.forget();
        for op in [
            "terminalInput",
            "terminalResize",
            "terminalAck",
            "terminalClose",
        ] {
            controller.dispatch(json!({"op":op,"terminalId":1,"data":"stale"}))?;
        }
        assert_eq!(next.credit.available_permits(), 0);
        assert!(next.input.is_empty());
        for _ in 0..2 {
            controller.dispatch(json!({"op":"terminalAck","terminalId":2}))?;
        }
        assert_eq!(next.credit.available_permits(), 1);
        for _ in 0..next.input.capacity() {
            controller.dispatch(json!({"op":"terminalInput","terminalId":2,"data":"x"}))?;
        }
        controller.dispatch(json!({"op":"terminalClose","terminalId":2}))?;
        assert!(next.input.is_closed());
        assert!(next.stop.await.is_err());
        Ok(())
    }
}

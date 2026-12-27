// Modified for ReefSSH: enforce the local packet limit before allocation.
pub mod error;
pub mod fs;
mod handler;
pub mod rawsession;
pub(crate) mod runtime;
mod session;

pub use handler::Handler;
pub use rawsession::RawSftpSession;
pub use session::SftpSession;

use bytes::Bytes;
use tokio::{
    io::{self, AsyncRead, AsyncWrite, AsyncWriteExt},
    select,
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::{error::Error, protocol::Packet, utils::read_packet};

macro_rules! into_wrap {
    ($handler:expr) => {
        match $handler.await {
            Err(error) => Err(error.into()),
            Ok(()) => Ok(()),
        }
    };
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Maximum size of a single packet in bytes. Default: 256 KiB.
    pub max_packet_len: u32,
    /// Maximum number of concurrent in-flight write requests. Default: 8.
    pub max_concurrent_writes: usize,
    /// Timeout in seconds for each request. Default: 10.
    pub request_timeout_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_packet_len: 262144,
            max_concurrent_writes: 8,
            request_timeout_secs: 10,
        }
    }
}

async fn execute_handler<H>(bytes: &mut Bytes, handler: &mut H) -> Result<(), error::Error>
where
    H: Handler + Send,
{
    match Packet::try_from(bytes)? {
        Packet::Version(p) => into_wrap!(handler.version(p)),
        Packet::Status(p) => into_wrap!(handler.status(p)),
        Packet::Handle(p) => into_wrap!(handler.handle(p)),
        Packet::Data(p) => into_wrap!(handler.data(p)),
        Packet::Name(p) => into_wrap!(handler.name(p)),
        Packet::Attrs(p) => into_wrap!(handler.attrs(p)),
        Packet::ExtendedReply(p) => into_wrap!(handler.extended_reply(p)),
        _ => Err(error::Error::UnexpectedBehavior(
            "A packet was received that could not be processed.".to_owned(),
        )),
    }
}

/// Run processing stream as SFTP client. Is a simple handler of incoming
/// and outgoing packets. Can be used for non-standard implementations
pub fn run<S, H>(stream: S, handler: H) -> mpsc::UnboundedSender<Bytes>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: Handler + Send + 'static,
{
    run_with_limit(stream, handler, Config::default().max_packet_len)
}

fn run_with_limit<S, H>(
    stream: S,
    mut handler: H,
    max_packet_len: u32,
) -> mpsc::UnboundedSender<Bytes>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: Handler + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
    let (mut rd, mut wr) = io::split(stream);

    let rc = CancellationToken::new();
    let wc = rc.clone();
    {
        runtime::spawn(async move {
            loop {
                select! {
                    result = read_packet(&mut rd, max_packet_len) => {
                        match result {
                            Err(Error::UnexpectedEof) => break,
                            // A partial or oversized frame leaves the stream
                            // out of sync. Never parse its body as a new header.
                            Err(err) => {
                                warn!("{}", err);
                                break;
                            }
                            Ok(mut bytes) => {
                                if let Err(err) = execute_handler(&mut bytes, &mut handler).await {
                                    warn!("{}", err);
                                }
                            }
                        }
                    },
                    _ = rc.cancelled() => break,
                }
            }

            rc.cancel();
            debug!("read half of sftp stream ended");
        });
    }

    runtime::spawn(async move {
        // Reader failure must also interrupt a blocked write or shutdown.
        // An ordinary queued close still drains all packets before it.
        let write = async {
            while let Some(data) = rx.recv().await {
                if data.is_empty() {
                    let _ = wr.shutdown().await;
                    break;
                }
                if wr.write_all(&data).await.is_err() {
                    break;
                }
            }
        };
        select! {
            biased;
            _ = wc.cancelled() => {}
            _ = write => {}
        }

        wc.cancel();
        debug!("write half of sftp stream ended");
    });

    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::{io::AsyncReadExt, time::timeout};

    struct IgnoreReplies;

    impl Handler for IgnoreReplies {
        type Error = error::Error;
    }

    #[tokio::test]
    async fn reader_eof_cancels_a_blocked_write() {
        let (client, mut peer) = io::duplex(1);
        let tx = run(client, IgnoreReplies);
        tx.send(Bytes::from_static(b"abc")).unwrap();
        // With only one byte of capacity, consuming 'a' proves the write
        // started but cannot finish. Leave the peer's read half open.
        assert_eq!(peer.read_u8().await.unwrap(), b'a');
        peer.shutdown().await.unwrap();
        timeout(Duration::from_secs(2), tx.closed())
            .await
            .expect("writer stayed blocked after the reader reached EOF");
    }

    #[tokio::test]
    async fn queued_close_drains_prior_writes() {
        let (client, mut peer) = io::duplex(1);
        let tx = run(client, IgnoreReplies);
        tx.send(Bytes::from_static(b"abc")).unwrap();
        tx.send(Bytes::new()).unwrap();
        let mut data = Vec::new();
        timeout(Duration::from_secs(2), peer.read_to_end(&mut data))
            .await
            .expect("queued close did not shut down the stream")
            .unwrap();
        assert_eq!(data, b"abc");
    }
}

//! TCP forwarding over the existing SSH connection, with loopback endpoints.
use super::*;

enum Incoming {
    Local(TcpListener),
    Server(mpsc::Receiver<Link>),
}

enum Peer {
    Local(TcpStream, u16),
    Server(Link),
}

impl Incoming {
    async fn accept(&mut self) -> Result<Peer> {
        match self {
            Self::Local(listener) => {
                let (socket, addr) = listener.accept().await?;
                Ok(Peer::Local(socket, addr.port()))
            }
            Self::Server(rx) => Ok(Peer::Server(
                rx.recv().await.context("SSH listener closed")?,
            )),
        }
    }
}

async fn connect(peer: Peer, session: &Session, map: Mapping) -> Result<(TcpStream, Link)> {
    Ok(match peer {
        Peer::Local(socket, port) => (
            socket,
            session
                .channel_open_direct_tcpip(LOOP, map.remote.into(), LOOP, port.into())
                .await?,
        ),
        Peer::Server(link) => (TcpStream::connect((LOOP, map.local)).await?, link),
    })
}

// Allow a TCP client to half-close its request and still read the response.
async fn relay(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    bytes: &AtomicU64,
) -> Result<()> {
    let mut buf = vec![0; 16384];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            to.shutdown().await?;
            return Ok(());
        }
        to.write_all(&buf[..n]).await?;
        bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

pub(super) async fn run(
    pair: &mut Pair,
    session: &Arc<Session>,
    forwards: &Forwards,
    map: Mapping,
    visible: watch::Receiver<bool>,
    emit: &Emit,
) -> Result<()> {
    let mut incoming = if map.to_server {
        let port = u32::from(map.remote);
        let ssh = session.clone();
        // A successful fixed-port request has an empty SSH reply. Keep the
        // requested port for cancellation even if Stop races the reply.
        pair.registration = Some(Box::pin(async move {
            ssh.tcpip_forward(LOOP, port).await.map(|_| port)
        }));
        timeout(START, pair.registered_port())
            .await
            .context(tr("监听超时", "Listener timed out"))??;
        let (tx, rx) = mpsc::channel(8);
        forwards
            .0
            .lock()
            .unwrap()
            .insert(port, Listener::Direct(tx));
        Incoming::Server(rx)
    } else {
        Incoming::Local(
            TcpListener::bind((LOOP, map.local))
                .await
                .context(tr("本机端口不可用", "Local port unavailable"))?,
        )
    };
    emit(json!({"type":"frp","mapping":map.id,"state":"running"}));
    let counters = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let rates = traffic(map.id, visible, &counters[0], &counters[1], emit);
    tokio::pin!(rates);
    let mut clients = JoinSet::new();
    let mut unavailable = false;
    loop {
        tokio::select! {
            result = &mut rates => return result,
            Some(result) = clients.join_next() => {
                let failed = !matches!(result, Ok(true));
                if failed != unavailable {
                    unavailable = failed;
                    let warning = if failed { tr("无法连接目标，请检查服务和转发权限", "Check target service and SSH forwarding permissions") } else { "" };
                    emit(json!({"type":"frp","mapping":map.id,"state":"warning","error":warning}));
                }
            }
            peer = incoming.accept(), if clients.len() < 32 => {
                let peer = peer?;
                let ssh = session.clone();
                let bytes = counters.clone();
                clients.spawn(async move {
                    let Ok(Ok((socket, link))) = timeout(START, connect(peer, &ssh, map)).await else {
                        return false;
                    };
                    let _ = socket.set_nodelay(true);
                    let (a,b) = socket.into_split();
                    let (c,d) = tokio::io::split(link.into_stream());
                    let _ = tokio::try_join!(relay(a,d,&bytes[0]),relay(c,b,&bytes[1]));
                    true
                });
            }
        }
    }
}

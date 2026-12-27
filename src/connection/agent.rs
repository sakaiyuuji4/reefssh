use super::{Server, WAIT};
use crate::i18n::tr;
use anyhow::{Context, Result, bail, ensure};
use russh::{
    MethodKind,
    client::{self, AuthResult},
    keys::{
        self, HashAlg,
        agent::{
            AgentIdentity,
            client::{AgentClient, AgentStream},
        },
    },
};
use tokio::time::{Duration, timeout};

const MAX_IDENTITIES: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) async fn authenticate(session: &mut client::Handle<Server>, user: &str) -> Result<()> {
    // Windows shells may export a Unix socket for Git or WSL. Only open
    // the local Windows OpenSSH pipe, never a remote UNC pipe.
    #[cfg(windows)]
    let connect = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent");
    #[cfg(unix)]
    let connect = AgentClient::connect_env();
    let agent = timeout(CONNECT_TIMEOUT, connect)
        .await
        .context(tr("SSH Agent 连接超时", "SSH agent connection timed out"))?
        .context(if cfg!(windows) {
            tr(
                "无法连接 SSH Agent，请检查 OpenSSH 身份验证代理服务",
                "Cannot connect to the OpenSSH Authentication Agent service.",
            )
        } else {
            tr(
                "无法连接 SSH Agent，请检查 SSH_AUTH_SOCK",
                "Cannot connect to the SSH agent. Check SSH_AUTH_SOCK.",
            )
        })?;
    timeout(WAIT, authenticate_with(session, user, agent))
        .await
        .context(tr("SSH Agent 登录超时", "SSH agent login timed out"))?
}

async fn authenticate_with<H: client::Handler, S: AgentStream + Send + Unpin>(
    session: &mut client::Handle<H>,
    user: &str,
    mut agent: AgentClient<S>,
) -> Result<()> {
    if let Some(binding) = session.agent_session_binding() {
        // Older agents reject this optional OpenSSH extension. A bound
        // session is always direct, never forwarded.
        match agent.bind_session(binding, false).await {
            Ok(()) | Err(keys::Error::AgentFailure) => {}
            Err(error) => {
                return Err(error).context(tr(
                    "SSH Agent 会话绑定失败",
                    "Failed to bind the SSH agent session.",
                ));
            }
        }
    }
    let mut identities = agent.request_identities().await.context(tr(
        "无法读取 SSH Agent 密钥列表",
        "Cannot list SSH agent identities.",
    ))?;
    ensure!(
        !identities.is_empty(),
        tr("SSH Agent 未加载密钥", "No keys loaded in the SSH agent.")
    );
    let limited = identities.len() > MAX_IDENTITIES;
    identities.truncate(MAX_IDENTITIES);
    // Without server-sig-algs, try SHA-256. Skip explicitly legacy RSA
    // identities instead of requesting SHA-1.
    let is_rsa = |id: &AgentIdentity| match id {
        AgentIdentity::PublicKey { key, .. } => key.algorithm().is_rsa(),
        AgentIdentity::Certificate { certificate, .. } => certificate.algorithm().is_rsa(),
    };
    let rsa_hash = if identities.iter().any(is_rsa) {
        session
            .best_supported_rsa_hash()
            .await
            .context(tr("RSA 签名算法协商失败", "RSA negotiation failed."))?
            .unwrap_or(Some(HashAlg::Sha256))
    } else {
        None
    };
    let mut attempted = false;
    for identity in identities {
        let hash = if is_rsa(&identity) {
            let Some(hash) = rsa_hash else { continue };
            Some(hash)
        } else {
            None
        };
        attempted = true;
        let auth = match identity {
            AgentIdentity::PublicKey { key, .. } => {
                session
                    .authenticate_publickey_with(user, key, hash, &mut agent)
                    .await
            }
            AgentIdentity::Certificate { certificate, .. } => {
                session
                    .authenticate_certificate_with(user, certificate, hash, &mut agent)
                    .await
            }
        }
        .context(tr("SSH Agent 签名失败", "SSH agent signing failed."))?;
        match auth {
            AuthResult::Success => return Ok(()),
            AuthResult::Failure {
                partial_success: true,
                ..
            } => bail!(tr(
                "服务器要求额外身份验证",
                "The server requires additional authentication."
            )),
            AuthResult::Failure {
                remaining_methods, ..
            } => ensure!(
                remaining_methods.contains(&MethodKind::PublicKey),
                tr(
                    "服务器未允许公钥登录或已断开连接",
                    "The server disallowed public key authentication or disconnected."
                )
            ),
        }
    }
    ensure!(
        !limited,
        tr(
            "SSH Agent 前 5 个身份均不可用，请指定私钥",
            "None of the first 5 SSH agent identities worked. Select a private key."
        )
    );
    ensure!(
        attempted,
        tr(
            "服务器不支持 RSA SHA-2 签名",
            "The server does not support RSA SHA-2 signatures."
        )
    );
    bail!(tr(
        "服务器拒绝了 SSH Agent 的密钥",
        "The server rejected the SSH agent keys."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{
        keys::{PrivateKey, PublicKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair},
        server::{self, Auth},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::duplex;

    struct PinnedHost(PublicKey);

    impl client::Handler for PinnedHost {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(key.public_key().key_data() == self.0.key_data())
        }
    }

    struct Login {
        expected: PublicKey,
        attempts: Arc<AtomicUsize>,
    }

    impl server::Handler for Login {
        type Error = russh::Error;

        async fn auth_publickey(
            &mut self,
            user: &str,
            key: server::VerifiedPublicKey<'_>,
        ) -> Result<Auth, Self::Error> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Ok(match user {
                "tester" if key.public_key.key_data() == self.expected.key_data() => Auth::Accept,
                "mfa" => Auth::Reject {
                    proceed_with_methods: None,
                    partial_success: true,
                },
                _ => Auth::reject(),
            })
        }
    }

    fn test_key(seed: u8) -> PrivateKey {
        Ed25519Keypair::from_seed(&[seed; 32]).into()
    }

    // Two in-memory duplex pairs. No network, environment or local agent.
    async fn login(user: &str, count: usize) -> (bool, usize) {
        let (stream, peer) = duplex(65536);
        keys::agent::server::serve(iced::futures::stream::iter([Ok(peer)]), ())
            .await
            .unwrap();
        let mut agent = AgentClient::connect(stream);
        for i in 0..count {
            agent.add_identity(&test_key(i as u8), &[]).await.unwrap();
        }
        let host = test_key(255);
        let pin = PinnedHost(host.public_key().clone());
        let attempts = Arc::new(AtomicUsize::new(0));
        let handler = Login {
            expected: test_key(0).public_key().clone(),
            attempts: attempts.clone(),
        };
        let mut config = server::Config::default();
        config.keys.push(host);
        config.auth_rejection_time = Duration::ZERO;
        let (stream, peer) = duplex(65536);
        let (_server, mut client) = tokio::try_join!(
            server::run_stream(Arc::new(config), peer, handler),
            client::connect_stream(Arc::default(), stream, pin)
        )
        .unwrap();
        let accepted = authenticate_with(&mut client, user, agent).await.is_ok();
        (accepted, attempts.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn signs_using_only_the_in_memory_agent() {
        assert_eq!(timeout(WAIT, login("tester", 1)).await.unwrap(), (true, 1));
    }

    #[tokio::test]
    async fn empty_agent_sends_no_login_request() {
        assert_eq!(timeout(WAIT, login("tester", 0)).await.unwrap(), (false, 0));
    }

    #[tokio::test]
    async fn partial_authentication_stops_without_trying_another_key() {
        assert_eq!(timeout(WAIT, login("mfa", 2)).await.unwrap(), (false, 1));
    }

    #[tokio::test]
    async fn stops_after_the_identity_limit() {
        assert_eq!(
            timeout(WAIT, login("other", MAX_IDENTITIES + 1))
                .await
                .unwrap(),
            (false, MAX_IDENTITIES)
        );
    }
}

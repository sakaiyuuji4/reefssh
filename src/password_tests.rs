//! Windows-only integration test for the real SSH client and password store.
//! The in-process server authenticates only, with no PTY or file service.
use crate::{hub::Hub, store::Store};
use russh::{
    keys::ssh_key::private::Ed25519Keypair,
    server::{self, Auth, Server as _},
};
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, runtime::Handle, sync::mpsc, time::timeout};
use zeroize::Zeroizing;

struct Scratch(PathBuf);

#[tokio::test]
async fn only_the_verified_profile_can_reuse_a_password_after_restart() {
    use crate::{connection::Emit, credentials::Credential, store::Profile};
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".build")
        .join(format!("auth-test-{:016x}", getrandom::u64().unwrap()));
    fs::create_dir_all(&dir).unwrap();
    let scratch = Scratch(dir);
    let path = scratch.0.join("connections.json");
    let p = Profile {
        host: "node.invalid".into(),
        port: 22,
        user: "demo".into(),
        name: "Work".into(),
        group: String::new(),
        marker: None,
        auth_method: crate::store::AuthMethod::Password,
        key_path: String::new(),
    };
    let emit: Emit = Arc::new(|_| {});
    let db = Arc::new(Mutex::new(Store::load(path.clone()).unwrap()));
    db.lock()
        .unwrap()
        .change(|data| {
            data.profiles.push(p.clone());
            data.hosts.insert(p.endpoint(), "original".into());
        })
        .unwrap();
    let record = Credential::snapshot(&db, &p, "original").unwrap();
    let password = Zeroizing::new(format!("restart-{}", getrandom::u64().unwrap()));
    let older = crate::credentials::PasswordGrant::capture(&db, &p.id());
    record.save(&db, &emit, password.clone()).await.unwrap();
    assert!(!older.allows(&Credential::snapshot(&db, &p, "original").unwrap()));
    drop(db);
    let db = Arc::new(Mutex::new(Store::load(path).unwrap()));
    assert!(Credential::snapshot(&db, &p, "replacement").is_none());
    let mut renamed = p.clone();
    renamed.name = "Renamed".into();
    renamed.group = "Testing".into();
    renamed.marker = Some(crate::store::ServerMarker::Green);
    let restored = Credential::snapshot(&db, &renamed, "original").unwrap();
    assert!(restored.load(&db).await.unwrap().as_deref() == Some(&*password));
    let mut wrong = p.clone();
    wrong.user = "other".into();
    let old = db.lock().unwrap().data.encrypted_passwords[&p.id()].clone();
    db.lock()
        .unwrap()
        .change(|data| {
            data.profiles.push(wrong.clone());
            data.encrypted_passwords.insert(wrong.id(), old);
        })
        .unwrap();
    assert!(
        Credential::snapshot(&db, &wrong, "original")
            .unwrap()
            .load(&db)
            .await
            .is_err()
    );
    db.lock().unwrap().forget_password(&wrong.id()).unwrap();
    assert!(restored.load(&db).await.unwrap().is_some());
    db.lock().unwrap().forget_password(&p.id()).unwrap();
    assert!(restored.save(&db, &emit, password).await.is_err());
    assert!(db.lock().unwrap().data.encrypted_passwords.is_empty());
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Remove only files created in this test's private directory.
        for name in ["connections.json", "connections.lock"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

enum Observation {
    Auth(Option<usize>, bool),
    Ui(Value),
}

#[derive(Clone)]
struct LoginServer {
    current: Arc<AtomicUsize>,
    requires_factor: Arc<AtomicBool>,
    disconnect_once: Arc<AtomicBool>,
    passwords: Arc<[String; 2]>,
    events: mpsc::UnboundedSender<Observation>,
}

impl server::Server for LoginServer {
    type Handler = Self;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self {
        self.clone()
    }
}

impl server::Handler for LoginServer {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.disconnect_once.swap(false, Ordering::SeqCst) {
            return Err(russh::Error::Disconnect);
        }
        let supplied = self.passwords.iter().position(|p| p == password);
        let accepted = user == "tester" && supplied == Some(self.current.load(Ordering::SeqCst));
        // Never include a password in test messages, including failures.
        let _ = self.events.send(Observation::Auth(supplied, accepted));
        Ok(if accepted && self.requires_factor.load(Ordering::SeqCst) {
            Auth::Reject {
                proceed_with_methods: None,
                partial_success: true,
            }
        } else if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }
}

struct Events {
    rx: mpsc::UnboundedReceiver<Observation>,
    attempts: Vec<(Option<usize>, bool)>,
    private: Vec<String>,
}

impl Events {
    async fn expect(&mut self, kind: &str) -> Value {
        timeout(Duration::from_secs(12), async {
            loop {
                match self.rx.recv().await.expect("event channel closed") {
                    Observation::Auth(index, accepted) => self.attempts.push((index, accepted)),
                    Observation::Ui(msg) => {
                        let text = msg.to_string();
                        assert!(self.private.iter().all(|s| !text.contains(s)));
                        assert!(msg.get("encryptedPasswords").is_none());
                        assert!(msg.get("encrypted_passwords").is_none());
                        if msg["type"] == kind {
                            return msg;
                        }
                        // A successful automatic login or clearing a stale
                        // password can refresh the saved-profile indicators.
                        assert_eq!(
                            msg["type"].as_str(),
                            Some("savedPasswords"),
                            "waiting for {kind}"
                        );
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {kind}"))
    }
}

#[tokio::test]
async fn remembered_password_reconnects_recovers_and_can_be_forgotten() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".build");
    fs::create_dir_all(&root).unwrap();
    let dir = root.join(format!("auth-test-{:016x}", getrandom::u64().unwrap()));
    fs::create_dir(&dir).unwrap();
    let scratch = Scratch(dir);
    let path = scratch.0.join("connections.json");
    let db = Arc::new(Mutex::new(Store::load(path.clone()).unwrap()));
    let secrets = Arc::new(std::array::from_fn::<_, 2, _>(|_| {
        format!("test-{:016x}", getrandom::u64().unwrap())
    }));
    let (tx, rx) = mpsc::unbounded_channel();
    let mut events = Events {
        rx,
        attempts: vec![],
        private: secrets.to_vec(),
    };
    let current = Arc::new(AtomicUsize::new(0));
    let requires_factor = Arc::new(AtomicBool::new(false));
    let disconnect_once = Arc::new(AtomicBool::new(false));
    let mut listener_handler = LoginServer {
        current: current.clone(),
        requires_factor: requires_factor.clone(),
        disconnect_once: disconnect_once.clone(),
        passwords: secrets.clone(),
        events: tx.clone(),
    };
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *seed).unwrap();
    let mut config = server::Config::default();
    config.keys.push(Ed25519Keypair::from_seed(&seed).into());
    config.auth_rejection_time = Duration::ZERO;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        listener_handler
            .run_on_socket(Arc::new(config), &listener)
            .await
    });

    let mut hub = Hub::new(
        db.clone(),
        Arc::new(move |msg| {
            let _ = tx.send(Observation::Ui(msg));
        }),
        Handle::current(),
    );
    let profile = json!({"host":"127.0.0.1","port":port,"user":"tester"});
    let key = format!("tester@[127.0.0.1]:{port}");
    let mut send = |cmd: Value| hub.handle(&cmd.to_string());
    let saved = || {
        db.lock()
            .unwrap()
            .data
            .encrypted_passwords
            .get(&key)
            .cloned()
    };
    let check_disk = || {
        let raw = fs::read_to_string(&path).unwrap();
        assert!(secrets.iter().all(|p| !raw.contains(p)));
        let persisted: crate::store::Settings = serde_json::from_str(&raw).unwrap();
        assert!(persisted.encrypted_passwords.get(&key) == saved().as_ref());
    };
    send(json!({"op":"profile","profile":profile}));
    events.expect("profiles").await;
    send(json!({"op":"connect","id":1,"profile":profile,
        "password":secrets[0],"rememberPassword":true}));
    events.expect("hostKey").await;
    assert!(events.attempts.is_empty());
    send(json!({"op":"trust","id":1,"accept":true}));
    let saved_event = events.expect("savedPasswords").await;
    assert!(saved_event["savedPasswords"] == json!([key]));
    let encrypted = saved().expect("authenticated password was not saved");
    assert!(!encrypted.is_empty() && !saved_event.to_string().contains(&encrypted));
    events.private.push(encrypted);
    check_disk();
    // The test server deliberately rejects all session channels after auth.
    events.expect("closed").await;
    assert_eq!(events.attempts, [(Some(0), true)]);

    let quick = |id| json!({"op":"connect","id":id,"profile":profile,"quick":true});
    // Losing the connection before the authentication reply must not clear a
    // good password or request another one on a dead connection.
    let before = saved();
    disconnect_once.store(true, Ordering::SeqCst);
    send(quick(10));
    events.expect("closed").await;
    assert!(!disconnect_once.load(Ordering::SeqCst));
    assert!(saved() == before);
    check_disk();

    send(quick(2));
    events.expect("closed").await;
    assert_eq!(events.attempts, [(Some(0), true), (Some(0), true)]);

    current.store(1, Ordering::SeqCst);
    send(quick(3));
    let prompt = events.expect("needSecret").await;
    assert!(prompt["reason"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(events.attempts[2..], [(Some(0), false)]);
    assert!(saved().is_none());
    check_disk();
    send(json!({"op":"provideSecret","id":3,"password":secrets[1],"rememberPassword":true}));
    let refreshed = events.expect("savedPasswords").await;
    assert!(refreshed["savedPasswords"] == json!([key]));
    let replacement = saved().expect("replacement password was not saved");
    assert!(!replacement.is_empty() && !refreshed.to_string().contains(&replacement));
    events.private.push(replacement);
    events.expect("closed").await;
    assert_eq!(events.attempts[3..], [(Some(1), true)]);
    check_disk();

    // Partial success means the password was accepted. Do not erase it or
    // prompt the user to type the same password again.
    requires_factor.store(true, Ordering::SeqCst);
    let before = saved();
    send(quick(5));
    let ended = events.expect("closed").await;
    let reason = ended["text"].as_str().unwrap();
    assert!(reason.contains("其他认证") || reason.contains("another authentication"));
    assert!(saved() == before);
    check_disk();
    requires_factor.store(false, Ordering::SeqCst);

    // No yield between commands. On this single-thread runtime the worker
    // cannot start the handshake until the forget command has completed.
    send(json!({"op":"connect","id":6,"profile":profile,
        "password":secrets[1],"rememberPassword":true}));
    send(json!({"op":"forgetPassword","profile":profile}));
    assert!(events.expect("savedPasswords").await["savedPasswords"] == json!([]));
    assert!(saved().is_none());
    events.expect("notice").await;
    events.expect("closed").await;
    assert_eq!(events.attempts[4..], [(Some(1), true), (Some(1), true)]);
    assert!(saved().is_none());
    check_disk();
    send(quick(4));
    events.expect("needSecret").await;
    assert_eq!(
        events.attempts.len(),
        6,
        "sent a password after forgetting it"
    );
    send(json!({"op":"provideSecret","id":4,"password":secrets[1],"rememberPassword":false}));
    events.expect("closed").await;
    assert_eq!(events.attempts[6..], [(Some(1), true)]);
    assert!(saved().is_none());
    check_disk();

    // The same revocation must apply when consent comes from a quick login
    // prompt, even if there was no password on disk yet.
    send(quick(7));
    events.expect("needSecret").await;
    send(json!({"op":"provideSecret","id":7,"password":secrets[1],"rememberPassword":true}));
    send(json!({"op":"forgetPassword","profile":profile}));
    events.expect("savedPasswords").await;
    events.expect("notice").await;
    events.expect("closed").await;
    assert!(saved().is_none());
    check_disk();

    // Changing the profile twice before auth finishes must revoke the first
    // grant even though the profile once again accepts password logins.
    send(json!({"op":"connect","id":8,"profile":profile,
        "password":secrets[1],"rememberPassword":true}));
    let mut agent = profile.clone();
    agent["authMethod"] = json!("agent");
    send(json!({"op":"editProfile","previous":profile,"profile":agent}));
    events.expect("profiles").await;
    send(json!({"op":"profile","profile":profile,"onlyIfMissing":true}));
    assert_eq!(
        db.lock().unwrap().data.profiles[0].auth_method,
        crate::store::AuthMethod::Agent
    );
    send(json!({"op":"editProfile","previous":agent,"profile":profile}));
    events.expect("profiles").await;
    events.expect("notice").await;
    events.expect("closed").await;
    assert!(saved().is_none());
    check_disk();

    send(json!({"op":"connect","id":9,"profile":profile,
        "password":secrets[1],"rememberPassword":true}));
    send(json!({"op":"remove","profile":profile}));
    send(json!({"op":"profile","profile":profile}));
    events.expect("profiles").await;
    events.expect("historyCleared").await;
    events.expect("profiles").await;
    events.expect("notice").await;
    events.expect("closed").await;
    assert!(saved().is_none());
    check_disk();
    task.abort();
    let _ = task.await;
}

//! Loopback integration tests. See tests/README.md for the Node fixture setup.
//! Drive the same JSON API as the desktop client without opening any windows.
use crate::{hub::Hub, store::Store};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    runtime::Handle,
    sync::mpsc,
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(15);
const PASSWORD: &str = "local-test-42";

mod direct;
mod live;
mod queue;
mod safe_save;
#[path = "integration_tests/stream.rs"]
mod stream_tests;

// Each test creates its own directory and Node server. Never load a real
// connection store or the user's SSH keys, even if the test runs in parallel.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        // This test exclusively created one fresh directory directly under
        // .build. It may now contain nested downloads or partial transfers.
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".build");
        if self.0.parent() == Some(base.as_path())
            && self
                .0
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("ssh-test-"))
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[derive(Deserialize)]
struct Endpoint {
    port: u16,
    fingerprint: String,
}

type Control = Lines<BufReader<ChildStdout>>;

async fn endpoint(control: &mut Control) -> Endpoint {
    let line = timeout(WAIT, control.next_line())
        .await
        .expect("fixture startup timed out")
        .unwrap()
        .expect("SSH fixture stopped, see tests/README.md");
    serde_json::from_str(&line).unwrap()
}

struct Harness {
    hub: Hub,
    storage: crate::connection::Storage,
    rx: mpsc::UnboundedReceiver<Value>,
    pending: VecDeque<Value>,
    child: Child,
    control: Control,
    server: Endpoint,
    id: u64,
    scratch: Scratch,
}

impl Harness {
    async fn new() -> Self {
        Self::with_observer(|_| {}).await
    }

    async fn with_observer(observe: impl Fn(&Value) + Send + Sync + 'static) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        // Windows can reuse a PID while a previous run's files are still locked.
        let name = format!(
            "ssh-test-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        );
        let dir = root.join(".build").join(&name);
        fs::create_dir(&dir).expect("prepare the Node fixture as described in tests/README.md");
        let scratch = Scratch(dir);
        let mut fixture = Command::new("node");
        // A GUI-launched test runner may have no console for Node to inherit.
        #[cfg(windows)]
        fixture.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = fixture
            .arg(root.join("tests/fixture.cjs"))
            .arg(name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("Node.js required for ignored integration tests");
        let mut control = BufReader::new(child.stdout.take().unwrap()).lines();
        let server = endpoint(&mut control).await;
        fs::create_dir(scratch.0.join("settings")).unwrap();
        let mut store = Store::load(scratch.0.join("settings/connections.json")).unwrap();
        store.data.download_dir = Some(scratch.0.join("downloads"));
        let storage = Arc::new(Mutex::new(store));
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = Hub::new(
            storage.clone(),
            Arc::new(move |msg| {
                observe(&msg);
                let _ = tx.send(msg);
            }),
            Handle::current(),
        );
        Self {
            hub,
            storage,
            rx,
            pending: VecDeque::new(),
            child,
            control,
            server,
            id: 0,
            scratch,
        }
    }

    async fn rotate(&mut self) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"rotate\n")
            .await
            .unwrap();
        let next = endpoint(&mut self.control).await;
        assert_eq!(next.port, self.server.port);
        assert_ne!(next.fingerprint, self.server.fingerprint);
        self.server = next;
    }

    fn send(&mut self, mut cmd: Value) {
        cmd["id"] = json!(self.id);
        self.hub.handle(&cmd.to_string());
    }

    fn connect(&mut self, password: &str, use_key: bool) {
        if self.id != 0 {
            self.send(json!({"op":"close"}));
            self.pending.clear();
        }
        self.id += 1;
        let key = self.scratch.0.join("dev.key");
        let key_path = if use_key { key.to_str().unwrap() } else { "" };
        self.send(json!({
            "op":"connect", "password":password, "cols":91, "rows":33, "interval":1,
            "profile":{"host":"127.0.0.1","port":self.server.port,"user":"dev","keyPath":key_path}
        }));
    }

    // PTY output, monitoring and SFTP are concurrent, so preserve any
    // out-of-order messages. Return terminal credits as soon as data arrives.
    async fn event(&mut self, kind: &str) -> Value {
        if let Some(i) = self.pending.iter().position(|v| v["type"] == kind) {
            return self.pending.remove(i).unwrap();
        }
        timeout(WAIT, async {
            loop {
                let event = self.rx.recv().await.expect("hub stopped");
                if event["id"] != self.id {
                    continue;
                }
                if event["type"] == "output" && event["ack"] == true {
                    self.send(json!({"op":"ack"}));
                }
                if event["type"] == kind {
                    return event;
                }
                match event["type"].as_str() {
                    Some("output" | "metrics" | "lightMetrics" | "files") => {
                        self.pending.push_back(event)
                    }
                    _ => panic!("waiting for {kind}, got {event}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {kind}"))
    }

    async fn trust(&mut self, previous: Option<&str>, accept: bool) {
        let key = self.event("hostKey").await;
        assert_eq!(key["host"], format!("[127.0.0.1]:{}", self.server.port));
        assert_eq!(key["algorithm"], "ssh-ed25519");
        assert_eq!(key["fingerprint"], self.server.fingerprint);
        assert_eq!(key["previous"], json!(previous));
        self.send(json!({"op":"trust","accept":accept}));
        self.event(if accept { "ready" } else { "closed" }).await;
    }

    async fn shell(&mut self, command: &str, result: &str) {
        self.send(json!({"op":"input","data":format!("{command}\r")}));
        self.output_until(&format!("\r\n{result}\r\n")).await;
    }

    async fn output_until(&mut self, expected: &str) -> String {
        let mut output = Vec::new();
        loop {
            let chunk = self.event("output").await;
            if let Some(text) = chunk["text"].as_str() {
                output.extend_from_slice(text.as_bytes());
            } else {
                output.extend(STANDARD.decode(chunk["base64"].as_str().unwrap()).unwrap());
            }
            let text = String::from_utf8_lossy(&output);
            if text.contains(expected) {
                return text.into_owned();
            }
            assert!(output.len() < 65536, "unexpectedly long response");
        }
    }

    async fn request(&mut self, cmd: Value, kind: &str) -> Value {
        self.send(cmd);
        self.event(kind).await
    }

    async fn requests(&mut self) -> Value {
        self.fixture("requests").await
    }

    async fn fixture(&mut self, command: &str) -> Value {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{command}\n").as_bytes())
            .await
            .unwrap();
        let line = timeout(WAIT, self.control.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    async fn preview(&mut self, mode: &str, token: u32, start: bool) -> Value {
        let path = "/tmp/foo.txt";
        let mut cmd = json!({"op":"preview","path":path,"mode":mode,"token":token});
        if start {
            cmd["start"] = json!(true);
        }
        let reply = self.request(cmd, "preview").await;
        assert_eq!(reply["path"], path);
        assert_eq!(reply["mode"], mode);
        assert_eq!(reply["token"], token);
        reply
    }

    async fn tail_state(&mut self, active: bool) -> Value {
        timeout(WAIT, async {
            loop {
                let state = self.fixture("tail-state").await;
                if state["active"] == active {
                    return state;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("tail channel did not change state")
    }

    async fn transfer_until(&mut self, state: &str, min_done: u64) -> Value {
        self.transfer_event("download", state, min_done).await
    }

    async fn transfer_event(&mut self, direction: &str, state: &str, min_done: u64) -> Value {
        timeout(WAIT, async {
            loop {
                let event = self.event("transferTask").await;
                assert_eq!(event["direction"], direction, "{event}");
                if event["state"] == state && event["done"].as_u64().unwrap_or(0) >= min_done {
                    return event;
                }
                assert!(
                    !matches!(
                        event["state"].as_str(),
                        Some("failed" | "removed" | "complete")
                    ),
                    "expected {state} with >= {min_done} bytes, got {event}"
                );
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {state} with >= {min_done} bytes"))
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn first_contact_and_host_key_change() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, false).await;
    // Declining first contact must not pin that host.
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let old = h.server.fingerprint.clone();
    h.rotate().await;
    h.connect(PASSWORD, false);
    h.trust(Some(&old), false).await;
    // Declining a rotation must preserve the original trusted key.
    h.connect(PASSWORD, false);
    h.trust(Some(&old), true).await;
    h.connect(PASSWORD, false);
    h.event("ready").await;
    let saved = fs::read_to_string(h.scratch.0.join("settings/connections.json")).unwrap();
    assert!(!saved.contains(PASSWORD));
    let db: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(
        db["hosts"][format!("[127.0.0.1]:{}", h.server.port)],
        h.server.fingerprint
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn cd_follows_the_same_shell_and_directory_without_rewriting_input() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let home = h.event("files").await["path"].clone();
    let welcome = h.output_until("$ ").await;
    let prompt = welcome.rsplit_once("\r\n").unwrap().1;
    h.send(json!({"op":"command","command":"cd 资料","follow":1}));
    let origin = h.event("cdOrigin").await;
    assert_eq!(origin["token"], 1);
    assert_eq!(origin["pid"], 123);
    assert_eq!(origin["path"], home);
    assert_eq!(h.output_until(prompt).await, format!("cd 资料\r\n{prompt}"));

    // Stale directory or shell identity must not produce an earlier target.
    let check = |token: u64, pid: u32, path: &str| json!({"op":"checkDirectory","token":token,"pid":pid,"path":path});
    h.send(check(2, 123, "/tmp"));
    h.send(check(3, 999, "/home/dev"));
    let target = h.request(check(1, 123, "/home/dev"), "cdTarget").await;
    assert_eq!(target["token"], 1);
    assert_eq!(target["from"], home);
    assert_eq!(target["path"], "/home/dev/资料");
    let list = json!({"op":"list","path":target["path"]});
    assert_eq!(
        h.request(list.clone(), "files").await["path"],
        target["path"]
    );

    h.send(json!({"op":"command","command":"cd /missing","follow":4}));
    assert_eq!(h.event("cdOrigin").await["path"], target["path"]);
    assert!(h.output_until(prompt).await.contains("no such directory"));
    h.send(check(4, 123, "/home/dev/资料"));
    // The file queue is ordered. A spurious cdTarget before this reply fails event().
    assert_eq!(h.request(list, "files").await["path"], target["path"]);

    assert_eq!(h.fixture("reject-cwd-once").await["armed"], true);
    h.send(json!({"op":"command","command":"cd ..","follow":5}));
    assert_eq!(h.output_until(prompt).await, format!("cd ..\r\n{prompt}"));
    h.shell("pwd", "/home/dev").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn duplicate_ssh_tabs_can_disconnect_and_reconnect_independently() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.shell("echo original", "original").await;
    let original = h.id;
    let profile = json!({"host":"127.0.0.1","port":h.server.port,"user":"dev","keyPath":""});
    // Like the tab menu, open a fresh transport without closing the other tab.
    for fresh in [original + 1, original + 2] {
        h.id = fresh;
        h.pending.clear();
        h.send(json!({"op":"connect","quick":true,"profile":profile,"password":""}));
        h.event("needSecret").await;
        h.send(json!({"op":"provideSecret","password":PASSWORD,"rememberPassword":false}));
        h.event("ready").await;
        h.shell("echo duplicate", "duplicate").await;
        h.send(json!({"op":"close"}));
        h.id = original;
        h.pending.clear();
        h.shell("echo still-here", "still-here").await;
    }
    h.send(json!({"op":"close"}));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn auto_reconnect_distinguishes_broken_transport_from_auth_failure_and_shell_exit() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.send(json!({"op":"input","data":"exit\r"}));
    assert_eq!(h.event("closed").await["networkLost"], false);
    h.connect("wrong-password", false);
    assert_eq!(h.event("closed").await["networkLost"], false);
    h.connect(PASSWORD, false);
    h.event("ready").await;
    h.event("files").await;
    h.child.kill().await.unwrap();
    assert_eq!(h.event("closed").await["networkLost"], true);
    h.connect(PASSWORD, false);
    assert_eq!(h.event("closed").await["networkLost"], true);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn password_and_ed25519_login() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.shell("whoami", "dev").await;
    h.connect("wrong-password", false);
    let denied = h.event("closed").await;
    assert!(
        denied["text"].as_str().unwrap().contains("登录失败"),
        "{denied}"
    );
    h.connect("", true);
    h.event("ready").await;
    h.shell("pwd", "/home/dev").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn interactive_login_prompts_after_trust_and_never_reuses_answers() {
    const OTP: &str = "00127635";
    const CONFIRM: &str = "fixture-confirm";
    const WRONG: &str = "fixture-invalid-code";

    async fn answer(h: &mut Harness, question: &str, secret: &str) {
        let prompt = h.event("needSecret").await;
        assert!(prompt["reason"].as_str().unwrap().contains(question));
        assert_ne!(prompt["echo"], true);
        // Even a stale "remember" flag must not persist an interactive reply.
        h.send(json!({"op":"provideSecret","password":secret,"rememberPassword":true}));
    }

    let events = Arc::new(Mutex::new(String::new()));
    let log = events.clone();
    let mut h = Harness::with_observer(move |msg| {
        log.lock().unwrap().push_str(&msg.to_string());
    })
    .await;
    let profile = json!({
        "host":"127.0.0.1","port":h.server.port,"user":"mfa","authMethod":"interactive"
    });
    h.send(json!({"op":"profile","profile":profile}));
    let saved = timeout(WAIT, h.rx.recv()).await.unwrap().unwrap();
    assert_eq!(saved["type"], "profiles");
    let profile = &saved["profiles"][0];
    assert_eq!(profile["authMethod"], "interactive");
    let start = |h: &mut Harness, quick: bool| {
        if h.id != 0 {
            h.send(json!({"op":"close"}));
            h.pending.clear();
        }
        h.id += 1;
        h.send(json!({"op":"connect","profile":profile,"quick":quick,"password":""}));
    };

    start(&mut h, false);
    let key = h.event("hostKey").await;
    assert_eq!(key["fingerprint"], h.server.fingerprint);
    h.send(json!({"op":"trust","accept":true}));
    answer(&mut h, "Password", PASSWORD).await;
    answer(&mut h, "验证码", OTP).await;
    answer(&mut h, "Confirmation code", CONFIRM).await;
    h.event("ready").await;
    h.shell("echo interactive", "interactive").await;

    start(&mut h, true);
    answer(&mut h, "Password", PASSWORD).await;
    answer(&mut h, "验证码", WRONG).await;
    h.event("closed").await;

    start(&mut h, true);
    answer(&mut h, "Password", PASSWORD).await;
    h.event("needSecret").await;
    start(&mut h, true); // Cancel mid-round and reconnect with a fresh challenge.
    answer(&mut h, "Password", PASSWORD).await;
    answer(&mut h, "验证码", OTP).await;
    answer(&mut h, "Confirmation code", CONFIRM).await;
    h.event("ready").await;
    h.send(json!({"op":"close"}));

    let config = fs::read_to_string(h.scratch.0.join("settings/connections.json")).unwrap();
    let db: Value = serde_json::from_str(&config).unwrap();
    assert!(db.get("encrypted_passwords").is_none());
    let events = events.lock().unwrap();
    for secret in [PASSWORD, OTP, CONFIRM, WRONG] {
        assert!(!config.contains(secret) && !events.contains(secret));
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn pty_resize_and_monitoring() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.shell("stty size", "33 91").await;
    h.send(json!({"op":"resize","cols":128,"rows":48}));
    h.shell("stty size", "48 128").await;
    h.shell("echo 你好，SSH", "你好，SSH").await;
    let first = h.event("metrics").await;
    let next = h.event("metrics").await;
    let data = &next["data"];
    assert_eq!(data["cores"], 4);
    assert!(data["latency"].is_number());
    assert!(data["cpu"].as_f64().unwrap() > 0.0);
    assert_eq!(first["data"]["nets"][0]["rx"], 0.0);
    assert_eq!(data["nets"][0]["name"], "eth0");
    assert!(data["nets"][0]["rx"].as_f64().unwrap() > 0.0);
    assert!(data["nets"][1]["tx"].as_f64().unwrap() > 0.0);
    assert!(
        data["processes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["command"] == "nginx" && p["cpu"] == 23.0)
    );
    h.send(json!({"op":"input","data":"exit\r"}));
    h.event("closed").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn process_view_loads_arguments_only_on_demand() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let baseline = h.event("metrics").await;
    assert_eq!(baseline["data"]["detailed"], false);
    assert!(
        baseline["data"]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["cmdline"].is_null())
    );

    for enabled in [true, false] {
        h.send(json!({"op":"processView","enabled":enabled}));
        // The last sample may have been in flight at the time of the toggle.
        let frame = timeout(WAIT, async {
            loop {
                let sample = h.event("metrics").await;
                if sample["data"]["detailed"] == enabled {
                    break sample;
                }
            }
        })
        .await
        .expect("did not receive the requested process view");
        let jobs = frame["data"]["processes"].as_array().unwrap();
        let job = |pid: u32| jobs.iter().find(|p| p["pid"] == pid).unwrap();
        let node = job(4316);
        assert_eq!(node["command"], "node");
        assert_eq!(node["ppid"], 1);
        assert_eq!(node["start"], 50110);
        assert!(node["elapsed"].as_f64().unwrap() > 900_000.0);
        assert_eq!(node["rss"], 143822 * 4096);
        assert_eq!(node["threads"], 12);
        assert_eq!(node["vms"], 2_864_709_632_u64);
        assert_eq!(job(7983)["ppid"], 7982);
        assert!(job(7983)["cmdline"].is_null());
        assert!(!frame.to_string().contains("fixture-only-"));
        if enabled {
            assert_eq!(
                node["cmdline"],
                "/usr/bin/node /srv/apps/api/server.js --port 8080 --token ***"
            );
            assert_eq!(
                job(1442)["cmdline"],
                "/usr/bin/python3 /srv/apps/jobs/报表生成.py --password=***"
            );
        } else {
            assert!(jobs.iter().all(|p| p["cmdline"].is_null()));
        }
    }
    let saved = fs::read_to_string(h.scratch.0.join("settings/connections.json")).unwrap();
    assert!(!saved.contains("fixture-only-"));
    assert!(!saved.contains("server.js"));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn unregistered_plugin_cannot_execute_code() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let reply = h
        .request(
            json!({"op":"component","tool":"external","action":"list","remoteSource":"unexpected"}),
            "component",
        )
        .await;
    assert_eq!(reply["ok"], false);
    assert!(reply["text"].as_str().unwrap().contains("插件未加载"));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_save_rechecks_replaced_path_and_retargeted_link() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    for (path, expected) in [
        ("/tmp/editor-replaced", "other contents\n"),
        // The new symlink target already contains the exact proposed bytes.
        // A content-only check would incorrectly report success.
        ("/tmp/editor-link", "draft contents\n"),
    ] {
        let open = json!({"op":"open","path":path});
        let before = h.request(open.clone(), "editor").await;
        assert_eq!(before["text"], "base\n");
        let error = h
            .request(
                json!({"op":"save","path":path,"token":before["token"],"text":"draft contents\n"}),
                "fileError",
            )
            .await;
        assert_eq!(error["op"], "save");
        assert_eq!(error["path"], path);
        assert_eq!(error["unconfirmed"], true);
        assert!(
            error["text"].as_str().unwrap().contains("保存冲突"),
            "{error}"
        );
        assert_eq!(h.request(open, "editor").await["text"], expected);
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_lost_write_ack_unblocks_editor_and_reopens_browser() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    h.request(json!({"op":"list","path":"/tmp"}), "files").await;
    let path = "/tmp/editor-timeout";
    let open = json!({"op":"open","path":path});
    let before = h.request(open.clone(), "editor").await;
    h.send(json!({"op":"save","path":path,"token":before["token"],"text":"draft contents\n"}));
    // Queue another operation before the lost acknowledgement times out.
    h.send(open);
    let error = timeout(Duration::from_secs(6), h.event("fileError"))
        .await
        .expect("missing SFTP acknowledgement blocked the editor");
    assert_eq!(error["op"], "save");
    assert_eq!(error["unconfirmed"], true);
    assert!(
        error["text"].as_str().unwrap().contains("保存结果未知"),
        "{error}"
    );
    // No rollback, no replay, and no spurious home listing after reopening.
    assert_eq!(h.event("editor").await["text"], "draft contents\n");
    let parent = h.request(json!({"op":"list","path":".."}), "files").await;
    assert_eq!(parent["path"], "/");
    assert_eq!(h.requests().await["sftp"], 2);
    h.shell("whoami", "dev").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_move_validates_paths_and_never_overwrites() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let source = "/home/dev/app.toml";
    let scripts = "/home/dev/scripts";
    let open = |path: &str| json!({"op":"open","path":path});
    let relocate = |path: &str, target: &str| json!({"op":"move","path":path,"target":target});
    for (path, target, reason) in [
        (source, "/home/dev/logs", "同名"),
        (source, "/home/dev/.config", "权限"),
        (source, "/tmp/move/other-volume", "跨文件系统"),
        (source, "/home/dev", "同一目录"),
        ("/home/dev/Projects", "/home/dev/Projects/demo", "子目录"),
        (source, "/home/dev/missing", "不存在"),
        (source, "/home/dev/note.txt", "文件夹"),
        (source, "/tmp/move/alias", "符号链接"),
        (source, "scripts", "绝对路径"),
        (source, "/home/dev/../dev/scripts", "绝对路径"),
        (source, "/home/dev//scripts", "绝对路径"),
        ("app.toml", scripts, "绝对路径"),
        ("/", scripts, "根目录"),
    ] {
        let error = h.request(relocate(path, target), "fileError").await;
        assert_eq!(error["op"], "move");
        assert_eq!(error["path"], path);
        assert_eq!(error["target"], target);
        assert_eq!(error["unconfirmed"], false, "{error}");
        assert!(error["text"].as_str().unwrap().contains(reason), "{error}");
    }
    let original = "[server]\nport = 8080\n";
    assert_eq!(h.request(open(source), "editor").await["text"], original);
    let conflict = h.request(open("/home/dev/logs/app.toml"), "editor").await;
    assert_eq!(conflict["text"], "[server]\nport = 9000\n");
    let moved = h.request(relocate(source, scripts), "moved").await;
    assert_eq!(moved["path"], source);
    assert_eq!(moved["target"], scripts);
    assert_eq!(moved["destination"], "/home/dev/scripts/app.toml");
    h.request(open(source), "fileError").await;
    let doc = h
        .request(open("/home/dev/scripts/app.toml"), "editor")
        .await;
    assert_eq!(doc["text"], original);

    // Moving a directory preserves its children. A dangling link moves as a
    // link, without reading or requiring the existence of its referent.
    h.request(relocate("/home/dev/资料", scripts), "moved")
        .await;
    let file = open("/home/dev/scripts/资料/中文 文件.txt");
    assert_eq!(h.request(file, "editor").await["text"], "测试内容\n");
    h.request(open("/home/dev/资料"), "fileError").await;
    h.request(relocate("/tmp/mixed/link", scripts), "moved")
        .await;
    let listing = h
        .request(json!({"op":"list","path":scripts}), "files")
        .await;
    assert!(
        listing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["name"] == "link" && item["link"] == true)
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_move_lost_ack_has_unknown_result_and_reopens_channel() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let path = "/tmp/move/timeout.txt";
    let target = "/home/dev/scripts";
    h.send(json!({"op":"move","path":path,"target":target}));
    h.send(json!({"op":"open","path":"/home/dev/scripts/timeout.txt"}));
    let error = timeout(Duration::from_secs(6), h.event("fileError"))
        .await
        .expect("missing RENAME acknowledgement blocked file browsing");
    assert_eq!(error["op"], "move");
    assert_eq!(error["path"], path);
    assert_eq!(error["target"], target);
    assert_eq!(error["unconfirmed"], true, "{error}");
    assert_eq!(h.event("editor").await["text"], "moved once\n");
    assert_eq!(h.requests().await["sftp"], 2);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_create_and_rename_are_exclusive_and_preserve_contents() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let path = "/home/dev/新建 文档.txt";
    let create = |path: &str| json!({"op":"createFile","path":path});
    let open = |path: &str| json!({"op":"open","path":path});
    let rename = |path: &str, name: &str| json!({"op":"rename","path":path,"name":name});
    assert_eq!(h.request(create(path), "created").await["path"], path);
    let doc = h.request(open(path), "editor").await;
    assert_eq!(doc["text"], "");
    let mode = h
        .request(json!({"op":"permissions","path":path}), "permissions")
        .await;
    assert_eq!(mode["mode"], 0o600);
    h.request(
        json!({"op":"save","path":path,"text":"保留内容","token":doc["token"]}),
        "saved",
    )
    .await;
    let race = "/tmp/move/create-race.txt";
    for (cmd, reason) in [
        (create(path), "同名"),
        (create(race), "同名"),
        (create("/home/dev/.config/blocked.txt"), "权限"),
        (rename(path, "app.toml"), "同名"),
        (rename(path, "scripts/other.txt"), "文件名"),
        (rename(path, "../other.txt"), "文件名"),
        (
            rename("/home/dev/.config/readonly.txt", "blocked.txt"),
            "权限",
        ),
    ] {
        let error = h.request(cmd.clone(), "fileError").await;
        assert_eq!(error["op"], cmd["op"]);
        assert_eq!(error["path"], cmd["path"]);
        assert_eq!(error["unconfirmed"], false, "{error}");
        assert!(error["text"].as_str().unwrap().contains(reason), "{error}");
    }
    assert_eq!(
        h.request(open(race), "editor").await["text"],
        "other writer\n"
    );
    let conflict = h.request(open("/home/dev/app.toml"), "editor").await;
    assert_eq!(conflict["text"], "[server]\nport = 8080\n");
    let done = h.request(rename(path, "完成 文档.txt"), "renamed").await;
    let new = "/home/dev/完成 文档.txt";
    assert_eq!(done["path"], path);
    assert_eq!(done["destination"], new);
    h.request(open(path), "fileError").await;
    assert_eq!(h.request(open(new), "editor").await["text"], "保留内容");

    // Relative navigation must follow the new path of a renamed ancestor.
    h.request(open("/home/dev/Projects/demo"), "files").await;
    h.request(rename("/home/dev/Projects", "项目"), "renamed")
        .await;
    let parent = h.request(json!({"op":"list","path":".."}), "files").await;
    assert_eq!(parent["path"], "/home/dev/项目");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_permissions_preserve_file_type_check_previous_and_reject_links() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let read = |path: &str| json!({"op":"permissions","path":path});
    let path = "/home/dev/app.toml";
    let folder = "/home/dev/scripts";
    let change = |path: &str, previous: u32, mode: u32| {
        json!({
            "op":"chmod","path":path,"previous":previous,"mode":mode,
            "kind":if path==folder {"directory"} else {"file"},"uid":1000,"gid":1000
        })
    };
    for (item, old, new) in [(path, 0o644, 0o640), (folder, 0o755, 0o750)] {
        let initial = h.request(read(item), "permissions").await;
        assert_eq!(initial["mode"], old);
        let changed = h.request(change(item, old, new), "chmod").await;
        assert_eq!(changed["path"], item);
        assert_eq!(changed["uid"], 1000);
        assert_eq!(changed["gid"], 1000);
        assert_eq!(changed["mode"], new);
        assert_eq!(h.request(read(item), "permissions").await["mode"], new);
    }
    let denied = "/home/dev/.config/readonly.txt";
    let mut replaced = change(path, 0o640, 0o600);
    replaced["uid"] = json!(999);
    for (cmd, reason) in [
        (replaced, "类型或归属已变化"),
        (change(folder, 0o750, 0o2750), "特殊权限位"),
        (change(path, 0o644, 0o600), "权限已变化"),
        (change(path, 0o640, 0o10000), "权限值"),
        (change(denied, 0o644, 0o600), "权限不足"),
        (change("/tmp/editor-link", 0o777, 0o600), "符号链接"),
        (read("/tmp/move/alias"), "符号链接"),
        (read("/tmp/move/alias/app.toml"), "符号链接"),
    ] {
        let error = h.request(cmd.clone(), "fileError").await;
        assert_eq!(error["op"], cmd["op"]);
        assert_eq!(error["path"], cmd["path"]);
        assert_eq!(error["unconfirmed"], false, "{error}");
        assert!(error["text"].as_str().unwrap().contains(reason), "{error}");
    }
    assert_eq!(h.request(read(path), "permissions").await["mode"], 0o640);
    assert_eq!(h.request(read(denied), "permissions").await["mode"], 0o644);
    let listing = h
        .request(json!({"op":"list","path":"/home/dev"}), "files")
        .await;
    for (name, expected) in [("app.toml", "-rw-r-----"), ("scripts", "drwxr-x---")] {
        let entry = listing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap();
        assert_eq!(entry["mode"], expected);
    }

    let lost = "/tmp/move/mode-timeout.txt";
    let error = timeout(
        Duration::from_secs(6),
        h.request(change(lost, 0o644, 0o600), "fileError"),
    )
    .await
    .expect("missing SETSTAT acknowledgement blocked file browsing");
    assert_eq!(error["op"], "chmod");
    assert_eq!(error["unconfirmed"], true, "{error}");
    assert_eq!(h.request(read(lost), "permissions").await["mode"], 0o600);
}

fn log_lines(start: usize, end: usize) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for line in start..=end {
        writeln!(text, "line {line}").unwrap();
    }
    text
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_head_and_tail_page_within_the_original_file_size() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let full_size = log_lines(1, 12345).len();
    for (mode, token, start, first, last) in [
        ("head", 1, true, 1, 10),
        ("head", 1, false, 11, 20),
        ("tail", 2, true, 12336, 12345),
        ("tail", 2, false, 12326, 12335),
    ] {
        let page = h.preview(mode, token, start).await;
        let offset = if mode == "head" { last } else { first - 1 };
        assert_eq!(page["text"], log_lines(first, last));
        assert_eq!(page["offset"], log_lines(1, first - 1).len());
        assert_eq!(page["next"], log_lines(1, offset).len());
        assert_eq!(page["more"], true);
        assert_eq!(page["reset"], false);
    }
    // Four pages together must cost less than one complete download.
    let bytes = h.fixture("preview-reads").await["bytes"].as_u64().unwrap();
    assert!(bytes > 0 && bytes < full_size as u64, "read {bytes} bytes");

    assert_eq!(h.fixture("truncate-preview").await["lines"], 25);
    let head = h.preview("head", 3, true).await;
    assert_eq!(head["text"], log_lines(1, 10));
    assert_eq!(h.fixture("append").await["lines"], 27);
    assert_eq!(h.preview("head", 3, false).await["text"], log_lines(11, 20));
    let end = h.preview("head", 3, false).await;
    assert_eq!(end["text"], log_lines(21, 25));
    assert_eq!(end["next"], log_lines(1, 25).len());
    assert_eq!(end["more"], false);
    let tail = h.preview("tail", 4, true).await;
    assert_eq!(tail["text"], log_lines(18, 27));
    assert_eq!(h.fixture("append").await["lines"], 29);
    assert_eq!(h.preview("tail", 4, false).await["text"], log_lines(8, 17));
    let begin = h.preview("tail", 4, false).await;
    assert_eq!(begin["text"], log_lines(1, 7));
    assert_eq!(begin["next"], 0);
    assert_eq!(begin["more"], false);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_edits_only_the_visible_lines() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let initial = h.fixture("edit-snapshot").await;
    let mut expected = initial["text"].as_str().unwrap().to_owned();
    assert!(expected.starts_with('\u{feff}') && expected.ends_with("行 24"));
    for (token, mode, original, text, replacement) in [
        (1, "head", "行 4\r\n", "行 7\n", "行 7\r\n"),
        (
            2,
            "tail",
            "行 16\r\n",
            "两行\n新增内容\n",
            "两行\r\n新增内容\r\n",
        ),
        (3, "tail", "两行\r\n新增内容\r\n", "短\n", "短\r\n"),
        (
            4,
            "head",
            "\u{feff}行 1\r\n",
            "新标题\n",
            "\u{feff}新标题\r\n",
        ),
    ] {
        let page = h
            .request(
                json!({
                    "op":"preview","path":EDIT_FILE,"mode":mode,"token":token,"start":true
                }),
                "preview",
            )
            .await;
        let offset = expected.find(original).unwrap();
        assert_eq!(page["editable"], true, "{page}");
        let page_offset = page["offset"].as_u64().unwrap() as usize;
        assert_eq!(
            page["text"].as_str().unwrap().find(original),
            Some(offset - page_offset)
        );
        let event = h
            .request(
                json!({
                    "op":"saveSegment","path":EDIT_FILE,"token":token,
                    "offset":offset,"original":original,"text":text
                }),
                "segmentSaved",
            )
            .await;
        assert_eq!(event["path"], EDIT_FILE);
        assert_eq!(event["token"], token);
        expected.replace_range(offset..offset + original.len(), replacement);
        let disk = h.fixture("edit-snapshot").await;
        assert_eq!(
            disk["text"], expected,
            "edit {token} changed unrelated bytes"
        );
        assert_eq!(disk["mode"], 0o100640);
        assert_eq!(disk["names"], json!([EDIT_FILE]));
        assert_eq!(disk["writes"], json!([]), "never patch a live inode");
    }
}

const EDIT_FILE: &str = "/tmp/edit/config.yaml";

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_publish_failure_preserves_original_and_removes_staging() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let original = h.fixture("edit-snapshot").await;
    let page = h
        .request(
            json!({
                "op":"preview","path":EDIT_FILE,"mode":"head","token":42,"start":true
            }),
            "preview",
        )
        .await;
    assert_eq!(h.fixture("edit-reject").await["armed"], true);
    let error = h
        .request(
            json!({
                "op":"saveSegment","path":EDIT_FILE,"token":42,"offset":page["offset"],
                "original":page["text"],"text":"replacement\n"
            }),
            "fileError",
        )
        .await;
    assert_eq!(error["op"], "saveSegment");
    assert_eq!(h.fixture("edit-armed").await["armed"], false, "{error}");
    assert_eq!(h.fixture("edit-snapshot").await, original);
}

// The test-only editor adapter never starts a GUI. Verify the locally
// generated path before simulating either an in-place or atomic editor save.
async fn external_event(h: &mut Harness, status: &str) -> Value {
    let reply = h.event("externalEdit").await;
    assert_eq!(reply["path"], EDIT_FILE);
    assert_eq!(reply["token"], 41);
    assert_eq!(reply["status"], status, "{reply}");
    reply
}

async fn start_local_editor(h: &mut Harness) -> PathBuf {
    h.send(json!({"op":"externalEdit","path":EDIT_FILE,"token":41}));
    external_event(h, "opening").await;
    let ready = external_event(h, "watching").await;
    let path = PathBuf::from(ready["localPath"].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "document.txt");
    assert!(path.symlink_metadata().unwrap().is_file());
    let dir = path.parent().unwrap();
    assert!(dir.symlink_metadata().unwrap().is_dir());
    assert_eq!(
        dir.parent().unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
    let name = dir
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("reef-edit-")
        .unwrap();
    assert_eq!(name.len(), 32);
    assert!(name.bytes().all(|b| b.is_ascii_hexdigit()));
    path
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_external_editor_syncs_multiple_saves_and_cleans_up() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let initial = h.fixture("edit-snapshot").await;
    let local = start_local_editor(&mut h).await;
    assert_eq!(fs::read_to_string(&local).unwrap(), initial["text"]);
    for (atomic, contents) in [
        (false, "version: 2\n名称: 变更\n"),
        (true, "version: 3\n名称: 替换\n"),
    ] {
        if atomic {
            let next = local.with_extension("tmp");
            fs::write(&next, contents).unwrap();
            fs::rename(next, &local).unwrap();
        } else {
            fs::write(&local, contents).unwrap();
        }
        external_event(&mut h, "saving").await;
        external_event(&mut h, "saved").await;
        let disk = h.fixture("edit-snapshot").await;
        assert_eq!(disk["text"], contents);
        assert_eq!(disk["mode"], 0o100640);
        assert_eq!(disk["names"], json!([EDIT_FILE]));
    }
    h.send(json!({"op":"externalStop","path":EDIT_FILE,"token":41}));
    external_event(&mut h, "stopped").await;
    assert!(!local.exists(), "clean temporary copy left behind");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_external_editor_keeps_unsynced_draft_on_remote_conflict() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let local = start_local_editor(&mut h).await;
    let other = h.fixture("edit-concurrent").await;
    fs::write(&local, "my draft\n").unwrap();
    external_event(&mut h, "saving").await;
    let error = external_event(&mut h, "error").await;
    assert_eq!(error["localPath"], json!(local));
    assert_eq!(fs::read_to_string(&local).unwrap(), "my draft\n");
    fs::remove_file(&local).unwrap();
    fs::remove_dir(local.parent().unwrap()).unwrap();
    assert_eq!(h.fixture("edit-snapshot").await, other);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_rejects_unread_stale_and_concurrently_edited_lines() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let initial = h.fixture("edit-snapshot").await;
    let contents = initial["text"].as_str().unwrap();
    for (token, original, stale) in [
        (1, "行 17\r\n", false),
        (2, "行 4\r\n", true),
        (3, "行 4\r\n", false),
    ] {
        h.request(
            json!({
                "op":"preview","path":EDIT_FILE,"mode":"head","token":token,"start":true
            }),
            "preview",
        )
        .await;
        let expected = if token == 3 {
            h.fixture("edit-concurrent").await
        } else {
            initial.clone()
        };
        let requested = if stale { token - 1 } else { token };
        let error = h
            .request(
                json!({
                    "op":"saveSegment","path":EDIT_FILE,"token":requested,
                    "offset":contents.find(original).unwrap(),"original":original,"text":"修改\n"
                }),
                "fileError",
            )
            .await;
        assert_eq!(error["op"], "saveSegment");
        assert_eq!(error["token"], requested);
        assert_eq!(h.fixture("edit-snapshot").await, expected);
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn file_tail_streams_bursts_without_sftp_and_recovers_after_exit() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let initial = h.preview("live", 8, true).await;
    assert_eq!(initial["tailReady"], true);
    let before = h.fixture("preview-reads").await;
    // Write during the handoff and send a forged path that must be ignored.
    h.fixture("append").await;
    h.send(json!({"op":"fileTail","action":"start","token":8,"streamId":1,"path":"/tmp/other"}));
    let first = h.event("fileTail").await;
    assert_eq!(first["text"], log_lines(12346, 12347));
    let ack = json!({"op":"fileTail","action":"ack","token":8,"streamId":1});
    h.send(ack.clone());
    let expected = log_lines(12348, 112347);
    let mut all = String::with_capacity(expected.len());
    let start = std::time::Instant::now();
    for _ in 0..5 {
        h.fixture("append-burst").await;
    }
    let mut frames = 0;
    while all.len() < expected.len() {
        let event = h.event("fileTail").await;
        let chunk = event["text"].as_str().unwrap();
        assert!(!chunk.is_empty() && chunk.len() <= 256 * 1024);
        all.push_str(chunk);
        frames += 1;
        h.send(ack.clone());
    }
    let elapsed = start.elapsed();
    assert_eq!(all, expected);
    assert_eq!(h.fixture("preview-reads").await, before);
    eprintln!(
        "100000 live rows over SSH in {frames} batches ({elapsed:?} including fixture writes), no additional SFTP requests"
    );
    h.fixture("tail-drop").await;
    assert_eq!(h.event("fileTail").await["done"], true);
    h.fixture("append").await;
    assert_eq!(
        h.preview("live", 8, false).await["text"],
        log_lines(112348, 112349)
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn file_tail_carries_split_utf8_across_batches_and_sftp_fallback() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.preview("live", 8, true).await;
    h.send(json!({"op":"fileTail","action":"start","token":8,"streamId":1}));
    h.tail_state(true).await;
    let ack = json!({"op":"fileTail","action":"ack","token":8,"streamId":1});
    for via_sftp in [false, true] {
        h.fixture("tail-prefix").await;
        assert_eq!(h.event("fileTail").await["text"], "中");
        h.send(ack.clone());
        if via_sftp {
            h.fixture("tail-drop").await;
            assert_eq!(h.event("fileTail").await["done"], true);
            h.tail_state(false).await;
            h.fixture("tail-suffix").await;
            assert_eq!(h.preview("live", 8, false).await["text"], "文日志 🐳\r\n");
        } else {
            h.fixture("tail-suffix").await;
            assert_eq!(h.event("fileTail").await["text"], "文日志 🐳\r\n");
            h.send(ack.clone());
        }
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn file_tail_stops_replays_unacknowledged_data_and_resyncs_rotated_logs() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.preview("live", 8, true).await;
    let control = |id, action| json!({"op":"fileTail","action":action,"token":8,"streamId":id});
    h.send(control(1, "start"));
    h.tail_state(true).await;
    h.fixture("append").await;
    assert_eq!(h.event("fileTail").await["text"], log_lines(12346, 12347));
    h.send(control(1, "stop"));
    assert_eq!(h.tail_state(false).await["stops"], 1);
    h.send(control(2, "start"));
    h.send(control(1, "stop"));
    assert_eq!(h.event("fileTail").await["text"], log_lines(12346, 12347));
    h.send(control(2, "ack"));
    h.fixture("rotate-preview").await;
    let end = h.event("fileTail").await;
    assert_eq!(end["done"], true);
    let page = h.preview("live", 8, false).await;
    assert_eq!(page["reset"], true);
    assert_eq!(page["tailReady"], true);
    assert_eq!(
        page["text"],
        log_lines(12328, 12347).replace("line", "roll")
    );
    h.tail_state(false).await;
    h.send(control(3, "start"));
    h.tail_state(true).await;
    h.send(control(3, "stop"));
    assert_eq!(h.tail_state(false).await["stops"], 3);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn file_tail_clears_rotated_empty_log_without_waiting_for_new_output() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    assert_eq!(h.preview("live", 8, true).await["tailReady"], true);
    let start = |id| json!({"op":"fileTail","action":"start","token":8,"streamId":id});
    h.send(start(1));
    h.tail_state(true).await;
    // The new file is empty. Only a rotation notice on stderr is sent.
    h.fixture("clear-preview").await;
    let end = timeout(Duration::from_secs(3), h.event("fileTail"))
        .await
        .expect("waiting for stdout from an empty log");
    assert_eq!(end["done"], true);
    h.tail_state(false).await;
    let empty = h.preview("live", 8, false).await;
    assert_eq!(empty["text"], "");
    assert_eq!(empty["reset"], true);
    assert_eq!(empty["next"], 0);
    assert_eq!(empty["tailReady"], true);

    h.send(start(2));
    h.tail_state(true).await;
    h.fixture("append").await;
    assert_eq!(h.event("fileTail").await["text"], log_lines(1, 2));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn file_tail_rejects_static_previews_and_falls_back_on_denied_exec_or_bad_overlap() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let start = |token| json!({"op":"fileTail","action":"start","token":token,"streamId":1});
    assert_ne!(h.preview("head", 1, true).await["tailReady"], true);
    assert_eq!(h.request(start(1), "fileTail").await["done"], true);
    assert_eq!(h.tail_state(false).await["starts"], 0);
    h.preview("live", 2, true).await;
    h.fixture("rotate-preview").await;
    assert_eq!(h.request(start(2), "fileTail").await["done"], true);
    assert_eq!(h.preview("live", 2, false).await["reset"], true);
    h.fixture("tail-reject").await;
    assert_eq!(h.request(start(2), "fileTail").await["done"], true);
    h.fixture("append").await;
    let fallback = h.preview("live", 2, false).await;
    assert_eq!(fallback["text"], log_lines(12346, 12347));
    assert_ne!(fallback["tailReady"], true);
    assert_eq!(h.tail_state(false).await["starts"], 2);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_live_dense_log_batches() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.preview("live", 8, true).await;
    let before = h.fixture("preview-reads").await;
    let mut pages = 0;
    let mut elapsed = Duration::ZERO;
    let mut lines = 12345;
    for _ in 0..5 {
        let end = lines + 20_000;
        assert_eq!(h.fixture("append-burst").await["lines"], end);
        let start = std::time::Instant::now();
        let mut text = String::new();
        loop {
            let page = h.preview("live", 8, false).await;
            assert_eq!(page["reset"], false);
            let chunk = page["text"].as_str().unwrap();
            assert!(!chunk.is_empty());
            text.push_str(chunk);
            pages += 1;
            if page["more"] == false {
                break;
            }
        }
        elapsed += start.elapsed();
        assert_eq!(text, log_lines(lines + 1, end));
        lines = end;
    }
    let after = h.fixture("preview-reads").await;
    let delta = |key: &str| after[key].as_u64().unwrap() - before[key].as_u64().unwrap();
    let bytes = delta("bytes");
    let reads = delta("reads");
    eprintln!(
        "100000 live rows: {pages} replies, {reads} SFTP reads, {bytes} bytes, {elapsed:?} reading"
    );
    assert_eq!(pages, 5);
    assert_eq!(delta("opens"), 5);
    assert!(reads <= 40, "more than eight 32 KiB reads per batch");
    assert_eq!(bytes, log_lines(12346, lines).len() as u64 + 5 * 64);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_live_rechecks_overlap_between_batches_even_with_identical_metadata() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.preview("live", 8, true).await;
    h.fixture("append-burst").await;
    h.fixture("append-burst").await;
    let first = h.preview("live", 8, false).await;
    assert_eq!(first["more"], true);
    assert_eq!(first["reset"], false);
    h.fixture("rotate-same-stamp").await;
    let rotated = h.preview("live", 8, false).await;
    assert_eq!(rotated["reset"], true);
    assert_eq!(rotated["more"], false);
    assert_eq!(
        rotated["text"],
        log_lines(52326, 52345).replace("line", "roll")
    );
    h.fixture("append").await;
    assert_eq!(
        h.preview("live", 8, false).await["text"],
        log_lines(52346, 52347)
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_live_tolerates_a_rotation_gap_only_after_opening_the_file() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.fixture("preview-missing-once").await;
    let open = json!({"op":"preview","path":"/tmp/foo.txt","mode":"live","token":7,"start":true});
    assert_eq!(h.request(open, "fileError").await["token"], 7);

    let initial = h.preview("live", 8, true).await;
    h.fixture("preview-missing-once").await;
    let gap = h.preview("live", 8, false).await;
    assert_eq!(gap["text"], "");
    assert_eq!(gap["next"], initial["next"]);
    assert_eq!(gap["reset"], false);
    assert_eq!(gap["more"], false);
    h.fixture("rotate-same-stamp").await;
    let rotated = h.preview("live", 8, false).await;
    assert_eq!(rotated["reset"], true);
    assert_eq!(
        rotated["text"],
        log_lines(12326, 12345).replace("line", "roll")
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_live_handles_append_truncation_and_same_size_rotation() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let initial = h.preview("live", 8, true).await;
    assert_eq!(initial["text"], log_lines(12326, 12345));
    assert_eq!(initial["next"], log_lines(1, 12345).len());
    assert_eq!(initial["more"], false);
    assert_eq!(initial["reset"], false);
    let before = h.fixture("preview-reads").await;
    let idle = h.preview("live", 8, false).await;
    assert_eq!(idle["text"], "");
    assert_eq!(idle["next"], initial["next"]);
    assert_eq!(idle["more"], false);
    assert_eq!(idle["reset"], false);
    let after = h.fixture("preview-reads").await;
    assert_eq!(after["stats"], before["stats"].as_u64().unwrap() + 1);
    assert_eq!(after["opens"], before["opens"]);
    assert_eq!(after["reads"], before["reads"]);

    assert_eq!(h.fixture("append").await["lines"], 12347);
    let appended = h.preview("live", 8, false).await;
    assert_eq!(appended["text"], log_lines(12346, 12347));
    assert_eq!(appended["next"], log_lines(1, 12347).len());
    assert_eq!(appended["reset"], false);
    assert_eq!(h.preview("live", 8, false).await["text"], "");
    assert_eq!(h.fixture("truncate-preview").await["lines"], 25);
    let shorter = h.preview("live", 8, false).await;
    assert_eq!(shorter["reset"], true);
    assert_eq!(shorter["text"], log_lines(6, 25));
    assert_eq!(shorter["next"], log_lines(1, 25).len());
    assert_eq!(h.fixture("rotate-preview").await["lines"], 25);
    let rotated = h.preview("live", 8, false).await;
    assert_eq!(rotated["reset"], true);
    assert_eq!(rotated["text"], log_lines(6, 25).replace("line", "roll"));
    assert_eq!(rotated["next"], shorter["next"]);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_preview_isolates_cursors_and_rejects_unreadable_input() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let log = "/tmp/foo.txt";
    h.preview("head", 1, true).await;
    h.preview("tail", 2, true).await;
    for (path, mode, token) in [
        (log, "head", 1),
        (log, "tail", 1),
        (log, "head", 2),
        ("/home/dev/note.txt", "tail", 2),
    ] {
        let cmd = json!({"op":"preview","path":path,"mode":mode,"token":token});
        let error = h.request(cmd, "fileError").await;
        assert_eq!(error["op"], "preview");
        assert_eq!(error["path"], path);
        assert_eq!(error["mode"], mode);
        assert_eq!(error["token"], token);
    }
    // Stale callbacks must not consume any of the current preview's bytes.
    assert_eq!(
        h.preview("tail", 2, false).await["text"],
        log_lines(12326, 12335)
    );
    h.fixture("truncate-preview").await;
    let stale = json!({"op":"preview","path":log,"mode":"tail","token":2});
    let error = h.request(stale, "fileError").await;
    assert!(error["text"].as_str().unwrap().contains("截断"), "{error}");
    for (path, reason) in [
        ("/tmp/denied.txt", "权限"),
        ("/home/dev/data.bin", "二进制"),
        ("/home/dev", "普通文件"),
        ("/tmp/mixed/pipe", "普通文件"),
        ("/tmp/editor-link", "普通文件"),
    ] {
        let cmd = json!({"op":"preview","path":path,"mode":"head","token":3,"start":true});
        let error = h.request(cmd, "fileError").await;
        assert_eq!(error["op"], "preview");
        assert_eq!(error["path"], path);
        assert_eq!(error["mode"], "head");
        assert_eq!(error["token"], 3);
        assert!(error["text"].as_str().unwrap().contains(reason), "{error}");
        assert_eq!(error["binary"] == true, path == "/home/dev/data.bin");
    }
    let colored = h
        .request(
            json!({
                "op":"preview","path":"/tmp/colored.log","mode":"head","token":4,"start":true
            }),
            "preview",
        )
        .await;
    assert_eq!(colored["text"], "\x1b[32m服务已启动\x1b[0m\n普通日志\n");
    assert_eq!(colored["editable"], false);
    h.shell("whoami", "dev").await;
}

#[tokio::test]
async fn sftp_enforces_packet_limit_before_reading_body() {
    use russh_sftp::client::{Config, RawSftpSession};
    use tokio::io::AsyncReadExt;

    let (stream, mut peer) = tokio::io::duplex(1024);
    let config = Config {
        max_packet_len: 256,
        ..Config::default()
    };
    let session = RawSftpSession::new_with_config(stream, config);
    peer.write_u32(257).await.unwrap();
    // Only a length prefix was sent. A reader waiting for any payload would hang.
    let error = timeout(Duration::from_secs(2), peer.read_u8())
        .await
        .expect("oversized frame must close the channel")
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    drop(session);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_opaque_handles_survive_open_write_close_and_readdir() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let open = json!({"op":"open","path":"/tmp/opaque"});
    let mut doc = Value::Null;
    // At handle 128 the old UTF-8 conversion corrupted the low byte.
    for _ in 0..136 {
        doc = h.request(open.clone(), "editor").await;
        assert_eq!(doc["text"], "unchanged\n");
    }
    let saved = h
        .request(
            json!({
                "op":"save","path":"/tmp/opaque","text":"new\n","token":doc["token"]
            }),
            "saved",
        )
        .await;
    let read_back = h.request(open, "editor").await;
    assert_eq!(read_back["token"], saved["token"]);
    assert_eq!(read_back["text"], "new\n");
    let tree = h
        .request(json!({"op":"tree","path":"/home/dev"}), "tree")
        .await;
    assert!(
        tree["names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == "Projects")
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_streams_bounded_pages_and_closes_early_stops() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let tree = h
        .request(json!({"op":"tree","path":"/tmp/large-tree"}), "tree")
        .await;
    assert_eq!(tree["names"].as_array().unwrap().len(), 1600);
    assert_eq!(tree["partial"], true);
    for (path, count, partial) in [("/tmp/limit", 50_000, true), ("/tmp/pages", 605, false)] {
        h.send(json!({"op":"list","path":path}));
        let mut offset = 0;
        while offset < count {
            let last = count - offset <= 256;
            let batch = h.event(if last { "files" } else { "fileBatch" }).await;
            assert_eq!(batch["path"], path);
            assert_eq!(batch["first"], offset == 0);
            assert_eq!(batch["partial"], last && partial);
            let items = batch["entries"].as_array().unwrap();
            assert_eq!(items.len(), (count - offset).min(256));
            for item in items {
                assert_eq!(item["name"], format!("folder-{offset}"));
                offset += 1;
            }
        }
        assert_eq!(offset, count);
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn sftp_unicode_and_conflicting_edits() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let home = h.event("files").await;
    assert_eq!(home["path"], "/home/dev");
    assert!(
        home["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "note.txt" && e["mode"] == "-rw-r--r--")
    );
    h.request(json!({"op":"list","path":"/missing"}), "fileError")
        .await;
    h.request(
        json!({"op":"open","path":"/home/dev/data.bin"}),
        "fileError",
    )
    .await;
    let folder = h
        .request(json!({"op":"open","path":"/home/dev/资料"}), "files")
        .await;
    assert_eq!(folder["path"], "/home/dev/资料");
    let doc = h
        .request(
            json!({"op":"open","path":"/home/dev/资料/中文 文件.txt"}),
            "editor",
        )
        .await;
    assert_eq!(doc["text"], "测试内容\n");
    let back = h.request(json!({"op":"list","path":".."}), "files").await;
    assert_eq!(back["path"], home["path"]);
    let made = h
        .request(json!({"op":"mkdir","path":"/home/dev/测试"}), "files")
        .await;
    assert!(
        made["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["dir"] == true && e["name"] == "测试")
    );
    let path = "/home/dev/note.txt";
    let open = json!({"op":"open","path":path});
    let old = h.request(open.clone(), "editor").await;
    let change = |text: &str, version: &Value| json!({"op":"save","path":path,"text":text,"token":version["token"]});
    let updated = h.request(change("短", &old), "saved").await;
    assert_ne!(updated["token"], old["token"]);
    let conflict = h.request(change("stale", &old), "fileError").await;
    assert_eq!(conflict["op"], "save");
    assert_eq!(h.request(open.clone(), "editor").await["text"], "短");
    h.shell("cat note.txt", "短").await;
    let empty = h.request(change("", &updated), "saved").await;
    assert_eq!(h.request(open.clone(), "editor").await["text"], "");
    let larger = "长行 text\n".repeat(12000);
    h.request(change(&larger, &empty), "saved").await;
    assert_eq!(h.request(open, "editor").await["text"], larger);
}

// Compiled only in the test harness. A test may pick a direct child of its
// own .build/ssh-test-<pid>-*/outbox, never credentials or other local paths.
pub(super) fn pick_upload_fixture(cmd: &Value, folders: bool) -> Option<Vec<PathBuf>> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".build")
        .canonicalize()
        .ok()?;
    let source = PathBuf::from(cmd["fixtureUpload"].as_str()?)
        .canonicalize()
        .ok()?;
    let outbox = source.parent()?;
    let fixture = outbox.parent()?;
    let prefix = format!("ssh-test-{}-", std::process::id());
    (fixture.parent()? == base
        && fixture.file_name()?.to_str()?.starts_with(&prefix)
        && outbox.ends_with("outbox")
        && source.is_dir() == folders)
        .then(|| {
            if cmd["fixtureSwapToDirectory"] == true && !folders {
                fs::rename(&source, source.with_extension("previous")).unwrap();
                fs::create_dir(&source).unwrap();
                fs::write(source.join("private.txt"), "unselected").unwrap();
            }
            vec![source]
        })
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn upload_folder_resumes_after_interruption_and_pause() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await; // consume initial home listing
    let folder = h.scratch.0.join("outbox").join("项目");
    fs::create_dir_all(folder.join("配置")).unwrap();
    fs::create_dir(folder.join("空目录")).unwrap();
    let payload = (0..16384)
        .map(|i| format!("第 {i} 行: upload resume fixture\n"))
        .collect::<String>();
    fs::write(folder.join("配置/记录.txt"), &payload).unwrap();
    h.send(json!({"op":"upload","path":"/tmp/upload","folders":true,"fixtureUpload":folder}));
    let retry = h.transfer_event("upload", "retrying", 0).await;
    let key = retry["key"].as_str().unwrap();
    h.send(json!({"op":"transferControl","key":key,"action":"pause"}));
    assert_eq!(h.transfer_event("upload", "paused", 0).await["key"], key);

    // Only the partial file should be visible until the rename succeeds.
    let list = json!({"op":"list","path":"/tmp/upload/项目/配置"});
    let paused = h.request(list.clone(), "files").await;
    let entries = paused["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0]["name"].as_str().unwrap().ends_with(".part"));
    assert_eq!(entries[0]["mode"], "-rw-------");
    let size = entries[0]["size"].as_u64().unwrap();
    assert!((256 * 1024..payload.len() as u64).contains(&size));
    h.send(json!({"op":"transferControl","key":key,"action":"resume"}));
    let complete = h.transfer_event("upload", "complete", 0).await;
    assert_eq!(complete["key"], key);
    assert_eq!(complete["finished"], 1);
    assert_eq!(complete["remaining"], 0);
    let done = h.request(list, "files").await;
    assert_eq!(done["entries"].as_array().unwrap().len(), 1);
    assert_eq!(done["entries"][0]["name"], "记录.txt");
    let text = h
        .request(
            json!({"op":"open","path":"/tmp/upload/项目/配置/记录.txt"}),
            "editor",
        )
        .await;
    assert!(
        text["text"].as_str() == Some(payload.as_str()),
        "uploaded bytes differ"
    );
    let empty = h
        .request(
            json!({"op":"list","path":"/tmp/upload/项目/空目录"}),
            "files",
        )
        .await;
    assert_eq!(empty["entries"], json!([]));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn upload_rejects_conflicts_without_modifying_remote_file() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let outbox = h.scratch.0.join("outbox");
    fs::create_dir(&outbox).unwrap();
    let source = outbox.join("note.txt");
    fs::write(&source, "local replacement").unwrap();
    let open = json!({"op":"open","path":"/home/dev/note.txt"});
    let original = h.request(open.clone(), "editor").await;
    h.send(json!({"op":"upload","path":"/home/dev","folders":false,"fixtureUpload":source}));
    let failed = h.transfer_event("upload", "failed", 0).await;
    assert_eq!(failed["finished"], 0);
    assert!(
        failed["text"].as_str().unwrap().contains("同名"),
        "{failed}"
    );
    let key = failed["key"].as_str().unwrap();
    h.send(json!({"op":"transferControl","key":key,"action":"forget"}));
    assert_eq!(h.transfer_event("upload", "removed", 0).await["key"], key);
    let unchanged = h.request(open, "editor").await;
    assert_eq!(unchanged["text"], original["text"]);
    assert_eq!(unchanged["token"], original["token"]);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn directory_usage_rejects_partial_totals() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    for path in ["/tmp", "/restricted"] {
        let m = h
            .request(
                json!({"op":"directoryUsage","path":path,"token":3}),
                "directoryUsage",
            )
            .await;
        assert_eq!(m["path"], path);
        assert_eq!(m["token"], 3);
        if path == "/tmp" {
            assert_eq!(m["bytes"], 1572864);
        } else {
            assert!(m["bytes"].is_null() && m["text"].is_string());
        }
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn download_folder_respects_parallel_file_setting() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    for (setting, width) in [(None, 4), (Some(1), 1), (Some(16), 16)] {
        if let Some(n) = setting {
            h.send(json!({"op":"options","options":{"downloadCount":n}}));
        }
        let name = format!("parallel-{width}");
        let path = format!("/tmp/{name}");
        h.send(json!({"op":"download","path":path,"paths":[path]}));
        let mut peak = 0;
        loop {
            let e = h.event("transferTask").await;
            peak = peak.max(e["activeFiles"].as_u64().unwrap_or(0));
            assert_ne!(e["state"], "failed", "{e}");
            if e["state"] == "complete" {
                break;
            }
        }
        assert_eq!(peak, width);
        for i in 0..16 {
            assert_eq!(
                fs::read_to_string(
                    h.scratch
                        .0
                        .join("downloads")
                        .join(&name)
                        .join(i.to_string())
                )
                .unwrap(),
                format!("file-{i}")
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn download_batch_keeps_folders_and_existing_files() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let dir = h.scratch.0.join("downloads");
    fs::create_dir_all(dir.join("Projects")).unwrap();
    fs::write(dir.join("data.bin"), b"local").unwrap();
    let spoof = h.scratch.0.join("redirect");
    let first = "/home/dev/data.bin";
    h.send(json!({
        "op":"download","path":first,"downloadDir":spoof,
        "paths":[first,"/home/dev/Projects","/home/dev/资料","/tmp/mixed",first]
    }));
    let done = h.transfer_until("complete", 0).await;
    assert_eq!(done["destination"], json!(dir));
    assert_eq!(done["remaining"], 0);
    assert!(
        !spoof.exists(),
        "the client must ignore a supplied downloadDir"
    );
    assert_eq!(fs::read(dir.join("data.bin")).unwrap(), b"local");
    assert_eq!(
        fs::read(dir.join("data (1).bin")).unwrap(),
        [255, 0, 7, 8, 9]
    );
    assert!(!dir.join("data (2).bin").exists());
    assert_eq!(fs::read_dir(dir.join("Projects")).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(dir.join("Projects (1)/demo/main.rs")).unwrap(),
        "fn main() {}\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("资料/中文 文件.txt")).unwrap(),
        "测试内容\n"
    );
    let mixed = dir.join("mixed");
    assert!(mixed.join("empty").is_dir());
    assert_eq!(fs::read(mixed.join("_NUL.txt")).unwrap(), b"reserved name");
    assert_eq!(
        fs::read(mixed.join(".._outside.txt")).unwrap(),
        b"one component"
    );
    assert!(!dir.join("outside.txt").exists());
    assert!(!mixed.join("link").exists());
    assert!(!mixed.join("pipe").exists());
}

const TRANSFER_SIZE: u64 = 512 * 1024;

fn assert_binary_download(dir: &std::path::Path, name: &str) {
    // A successful single download leaves no intermediate or duplicate files.
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    let bytes = fs::read(dir.join(name)).unwrap();
    assert_eq!(bytes.len() as u64, TRANSFER_SIZE);
    assert!(bytes.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn download_limit_pause_and_resume() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.send(json!({"op":"options","options":{"downloadLimit":128,"retries":3}}));
    let start = tokio::time::Instant::now();
    h.send(json!({"op":"download","path":"/tmp/paced.bin"}));
    let running = h.transfer_until("working", TRANSFER_SIZE / 2).await;
    assert_eq!(running["total"], TRANSFER_SIZE);
    assert_eq!(running["limit"], 128);
    // At 128 KiB/s half the file takes 2 s. Allow a full second of burst credit.
    assert!(
        start.elapsed() >= Duration::from_millis(800),
        "unthrottled: {running}"
    );
    let key = running["key"].as_str().unwrap();
    h.send(json!({"op":"transferControl","key":key,"action":"pause"}));
    let paused = h.transfer_until("paused", 0).await;
    assert_eq!(paused["key"], key);
    let dir = h.scratch.0.join("downloads");
    // Let a write already in flight finish before checking the on-disk offset.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let partial = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    assert_eq!(partial.extension().unwrap(), "part");
    let offset = fs::metadata(&partial).unwrap().len();
    assert!((1..TRANSFER_SIZE).contains(&offset));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(fs::metadata(&partial).unwrap().len(), offset);
    assert!(!dir.join("paced.bin").exists());
    h.send(json!({"op":"transferControl","key":key,"action":"limit","limit":0}));
    h.send(json!({"op":"transferControl","key":key,"action":"resume"}));
    let done = h.transfer_until("complete", 0).await;
    assert_eq!(done["key"], key);
    assert_eq!(done["limit"], 0);
    assert_binary_download(&dir, "paced.bin");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn independent_downloads_resume_only_on_request_after_reconnect() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let dir = h.scratch.0.join("downloads");
    let download = json!({"op":"download","path":"/tmp/paced.bin"});
    h.send(json!({"op":"options","options":{"downloadLimit":16}}));
    h.send(download.clone());
    let first = h.transfer_until("working", 1).await;
    let key = first["key"].as_str().unwrap();
    assert_eq!(first["limit"], 16);

    // The same source in another batch can finish while the first is still
    // throttled. At 16 KiB/s the first would take 32 s, longer than WAIT.
    h.send(json!({"op":"options","options":{"downloadLimit":0}}));
    h.send(download);
    let second = h.transfer_until("complete", TRANSFER_SIZE).await;
    assert_ne!(second["key"], key);
    assert_eq!(second["limit"], 0);
    assert_eq!(second["name"], "paced.bin");
    h.send(json!({"op":"transferControl","key":key,"action":"pause"}));
    let paused = h.transfer_until("paused", 1).await;
    assert_eq!(paused["key"], key);
    assert_eq!(paused["limit"], 16);
    let partial = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "part"))
        .expect("paused batch should retain its partial file");

    // A local file can appear in the next available slot during the pause.
    fs::write(dir.join("paced (1).bin"), b"local file").unwrap();
    h.connect(PASSWORD, false); // closes the previous session and uses a fresh ID
    h.event("ready").await;
    let restored = h.event("transferTask").await;
    assert_eq!(restored["state"], "waiting");
    assert_eq!(restored["key"], key);
    assert_eq!(restored["limit"], 16);
    assert_eq!(restored["remaining"], 1);
    let offset = fs::metadata(&partial).unwrap().len();
    assert!((1..TRANSFER_SIZE).contains(&offset));
    let unlimited = h
        .request(
            json!({"op":"transferControl","key":key,"action":"limit","limit":0}),
            "transferTask",
        )
        .await;
    assert_eq!(unlimited["state"], "waiting");
    assert_eq!(unlimited["limit"], 0);
    assert!(
        timeout(Duration::from_millis(150), h.event("transferTask"))
            .await
            .is_err(),
        "a restored task must wait for explicit resume"
    );
    assert_eq!(fs::metadata(&partial).unwrap().len(), offset);

    h.send(json!({"op":"transferControl","key":key,"action":"resume"}));
    let resumed = h.transfer_until("working", 1).await;
    assert_eq!(resumed["done"], offset, "must resume at the saved offset");
    let done = h.transfer_until("complete", TRANSFER_SIZE).await;
    assert_eq!(done["key"], key);
    assert_eq!(done["name"], "paced (2).bin");
    assert_eq!(done["remaining"], 0);
    assert_eq!(fs::read(dir.join("paced (1).bin")).unwrap(), b"local file");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    for name in ["paced.bin", "paced (2).bin"] {
        let bytes = fs::read(dir.join(name)).unwrap();
        assert_eq!(bytes.len() as u64, TRANSFER_SIZE);
        assert!(bytes.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn download_retries_read_error_from_partial_offset() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.send(json!({"op":"options","options":{"downloadLimit":0,"retries":3}}));
    h.send(json!({"op":"download","path":"/tmp/retry.bin","paths":["/tmp/retry.bin"]}));
    let retry = h.transfer_until("retrying", 0).await;
    // This fixture rejects attempts to re-download the first half in full.
    let done = h.transfer_until("complete", 0).await;
    assert_eq!(done["key"], retry["key"]);
    assert_eq!(done["remaining"], 0);
    assert_binary_download(&h.scratch.0.join("downloads"), "retry.bin");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn low_load_defers_files_and_ignores_monitor_churn() {
    let mut h = Harness::new().await;
    h.send(json!({"op":"options","options":{"lowLoad":true}}));
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let light = h.event("lightMetrics").await;
    assert_eq!(light["load"], "0.12 / 0.34 / 0.56");
    assert!(light["latency"].is_u64());
    for n in 0..40 {
        h.send(json!({"op":"interval","interval":1+n%2}));
        h.send(json!({"op":"processView","enabled":n%2==1}));
    }
    h.send(json!({"op":"options","options":{"lowLoad":true}}));
    h.shell("whoami", "dev").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(h.requests().await, json!({"light":1,"full":0,"sftp":0}));

    h.send(json!({"op":"options","options":{"lowLoad":false}}));
    let normal = h.event("metrics").await;
    assert_eq!(normal["data"]["detailed"], false);
    assert!(normal["data"]["processes"].is_array());
    h.event("files").await;
    let before = h.requests().await;
    assert_eq!(before["sftp"], 1);
    assert!(before["full"].as_u64().unwrap() >= 1);
    h.send(json!({"op":"options","options":{"lowLoad":true}}));
    h.shell("pwd", "/home/dev").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(h.requests().await, before);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn terminal_resize_and_input_survive_a_stalled_renderer() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;

    // An SSH channel transports bytes, not write boundaries. A burst of
    // character echoes may be coalesced into far fewer than 32 data packets.
    // Wait for a reply before sending the next byte and withhold every ACK.
    timeout(WAIT, async {
        for _ in 0..32 {
            h.send(json!({"op":"input","data":"x"}));
            loop {
                let event = h.rx.recv().await.unwrap();
                if event["type"] == "output" && event["ack"] == true {
                    break;
                }
            }
        }
    })
    .await
    .expect("the test must fill the terminal output window");
    // Finish the echoed line while there are no free display credits.
    h.send(json!({"op":"input","data":"\r"}));
    tokio::time::sleep(Duration::from_millis(120)).await;
    h.send(json!({"op":"resize","cols":113,"rows":41}));
    h.send(json!({"op":"input","data":"probe-input\r"}));
    let size = timeout(Duration::from_secs(3), h.control.next_line())
        .await
        .expect("input was blocked by the full display window")
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&size).unwrap(),
        json!([41, 113])
    );
    while let Ok(event) = h.rx.try_recv() {
        assert_ne!(event["type"], "output", "output must remain throttled");
    }
    h.send(json!({"op":"ack"}));
    timeout(WAIT, async {
        while h.rx.recv().await.unwrap()["type"] != "output" {}
    })
    .await
    .expect("the pending output must resume after an ACK");
}

async fn plugin_harness() -> Harness {
    use sha2::{Digest, Sha256};
    let mut h = Harness::new().await;
    let path = h.scratch.0.join("unitlogs");
    fs::create_dir(&path).unwrap();
    let manifest = json!({"api":2,"id":"unitlogs","tab":"unitlogs","name":"Logs",
        "runtime":"sh","icon":"Box","title":"Logs","description":"Fixture","actions":["list","logs","terminal"]});
    let view = json!({"columns":[{"key":"name","title":"Name","width":120}],
        "commands":[{"action":"logs","title":"Logs","result":"stream","row":true,
            "rightClick":true,"bind":{"target":"id","name":"name"}},
            {"action":"terminal","title":"Terminal","result":"terminal","row":true,
             "when":{"key":"state","values":["running"]},"bind":{"target":"id","name":"name"}}]});
    let mut hash = Sha256::new();
    for (file, data) in [
        ("plugin.json", manifest.to_string()),
        ("view.json", view.to_string()),
        ("remote.sh", "# unitlogs fixture\n".to_owned()),
    ] {
        hash.update((data.len() as u64).to_be_bytes());
        hash.update(data.as_bytes());
        fs::write(path.join(file), data).unwrap();
    }
    h.storage.lock().unwrap().data.plugin_source = Some(crate::components::Source {
        path,
        sha256: format!("{:x}", hash.finalize()),
    });
    h.send(json!({"op":"init"}));
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn plugin_terminal_uses_a_separate_pty_and_credit() {
    let mut h = plugin_harness().await;
    let open = |id, root| {
        json!({"op":"componentTerminal","terminalId":id,"tool":"unitlogs",
        "action":"terminal","target":"a".repeat(64),"name":"api","shell":"sh","root":root,
        "cols":96,"rows":42,"remoteSource":"untrusted"})
    };
    let rejected = h.request(open(1, 1), "terminalClosed").await;
    assert_eq!(rejected["terminalId"], 1);
    assert!(rejected["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(
        h.request(open(2, 0), "terminalReady").await["terminalId"],
        2
    );
    let banner = h.event("terminalData").await;
    assert_eq!(banner["terminalId"], 2);
    assert_eq!(banner["text"], "容器 42 96");
    assert_eq!(banner["ack"], true);

    // Withhold the only credit. Input and resize still reach the plugin,
    // and the primary PTY retains its original dimensions and own credits.
    h.send(json!({"op":"terminalResize","terminalId":2,"cols":120,"rows":48}));
    h.send(json!({"op":"terminalInput","terminalId":2,"data":"pwd\r"}));
    let line = timeout(WAIT, h.control.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!([48, 120, "pwd\r"])
    );
    h.shell("stty size", "33 91").await;
    h.send(json!({"op":"terminalAck","terminalId":2}));
    let binary = h.event("terminalData").await;
    assert_eq!(binary["base64"], STANDARD.encode([0xff, 0]));
    assert_eq!(binary["terminalId"], 2);

    let closed = h
        .request(
            json!({"op":"terminalClose","terminalId":2}),
            "terminalClosed",
        )
        .await;
    assert_eq!(closed["terminalId"], 2);
    assert!(closed["error"].is_null());
    let line = timeout(WAIT, h.control.next_line()).await.unwrap().unwrap();
    assert_eq!(line.as_deref(), Some("terminal-closed"));
    h.shell("whoami", "dev").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn plugin_terminal_drains_after_exit_and_finishes_on_eof_alone() {
    let mut h = plugin_harness().await;
    for (id, input) in [(1, "fail\r"), (2, "eof\r")] {
        let open = json!({"op":"componentTerminal","terminalId":id,"tool":"unitlogs",
            "action":"terminal","target":"a".repeat(64),"name":"api","shell":"sh","root":0});
        h.request(open, "terminalReady").await;
        h.event("terminalData").await;
        let ack = json!({"op":"terminalAck","terminalId":id});
        h.send(ack.clone());
        h.send(json!({"op":"terminalInput","terminalId":id,"data":input}));
        if input == "fail\r" {
            assert_eq!(h.event("terminalData").await["text"], "最后一行诊断\r\n");
            h.send(ack);
        }
        let closed = h.event("terminalClosed").await;
        assert_eq!(closed["terminalId"], id);
        if input == "fail\r" {
            assert!(closed["error"].as_str().unwrap().contains("19"));
        } else {
            assert!(closed["error"].is_null());
        }
        h.shell("whoami", "dev").await;
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn plugin_stream_delivers_utf8_and_closes_without_ending_the_terminal() {
    let mut h = plugin_harness().await;
    let cmd = json!({"op":"componentStream","streamId":1,"tool":"unitlogs","action":"logs",
        "name":"api","target":"abc","lines":200});
    let frame = h.request(cmd, "streamData").await;
    assert_eq!(frame["streamId"], 1);
    assert_eq!(frame["done"], false, "{frame}");
    assert_eq!(frame["text"], "容器启动 🐳\n");
    h.send(json!({"op":"streamAck","streamId":1}));
    h.send(json!({"op":"stopStream","streamId":1}));
    let closed = timeout(WAIT, h.control.next_line()).await.unwrap().unwrap();
    assert_eq!(closed.as_deref(), Some("stream-closed"));
    h.shell("echo still-connected", "still-connected").await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn stop_process_verifies_identity_and_never_writes_to_the_pty() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.output_until("$ ").await;
    for (pid, start, ok) in [
        (4316, 50110, true),
        (4316, 50111, false), // PID reused
        (7401, 67521, false), // permission denied
        (9999, 12345, false), // gone
        (2482, 50000, false), // identity unavailable
        (0, 12345, false),    // invalid, rejected locally
    ] {
        let cmd = json!({"op":"stopProcess","pid":pid,"start":start});
        let reply = h.request(cmd, "processStop").await;
        assert_eq!(reply["pid"], pid);
        assert_eq!(reply["start"], start);
        assert_eq!(reply["ok"], ok, "{reply}");
        if !ok {
            assert!(!reply["text"].as_str().unwrap().is_empty());
        }
    }
    assert_eq!(h.requests().await["stop"], 5);
    h.send(json!({"op":"input","data":"pwd\r"}));
    assert!(
        h.output_until("$ ")
            .await
            .starts_with("pwd\r\n/home/dev\r\n")
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn monitor_visibility_and_frame_backpressure_are_independent_of_terminal_ack() {
    let mut h = Harness::new().await;
    h.id = 1;
    h.send(json!({
        "op":"connect","password":PASSWORD,"monitor":"summary","interval":1,
        "profile":{"host":"127.0.0.1","port":h.server.port,"user":"dev"}
    }));
    h.trust(None, true).await;
    let summary = h.event("metrics").await;
    assert_eq!(summary["monitor"], "summary");
    assert_eq!(summary["frame"], 1);
    assert_eq!(summary["data"]["summary"], true);
    assert_eq!(summary["data"]["processCount"], 8);
    assert!(summary["data"]["processes"].as_array().unwrap().len() <= 42);

    // While frame 1 is unacknowledged, coalesce several changes. A terminal
    // credit and an out-of-order monitor acknowledgement cannot open the gate.
    h.send(json!({"op":"ack"}));
    h.send(json!({"op":"ack","frame":2}));
    h.send(json!({"op":"processView","monitor":"full","enabled":true}));
    h.send(json!({"op":"processView","monitor":"background","enabled":false}));
    h.shell("pwd", "/home/dev").await;
    assert!(
        timeout(Duration::from_millis(300), h.event("metrics"))
            .await
            .is_err(),
        "a second full frame was delivered without a matching acknowledgement"
    );
    h.send(json!({"op":"ack","frame":1}));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let requests = h.requests().await;
    assert_eq!(requests["light"], 0, "hidden sessions should not poll load");
    assert_eq!(requests["full"], 1, "only the initial summary should run");
    h.send(json!({"op":"processView","monitor":"network","enabled":true}));
    let network = h.event("metrics").await;
    assert_eq!(network["monitor"], "network");
    assert_eq!(network["frame"], 2);
    assert_eq!(network["data"]["processCount"], 0);
    assert_eq!(network["data"]["detailed"], false);
    assert!(!network["data"]["nets"].as_array().unwrap().is_empty());
    h.send(json!({"op":"processView","monitor":"full","enabled":true}));
    h.send(json!({"op":"ack","frame":network["frame"]}));
    let full = h.event("metrics").await;
    assert_eq!(full["monitor"], "full");
    assert_eq!(full["data"]["detailed"], true);
    assert_eq!(full["data"]["summary"], false);
    assert_eq!(full["data"]["processCount"], 8);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn quick_connect_prompts_after_trust_and_only_for_required_secrets() {
    fn quick(h: &mut Harness, key: &str) {
        if h.id != 0 {
            h.send(json!({"op":"close"}));
            h.pending.clear();
        }
        h.id += 1;
        h.send(json!({"op":"connect","quick":true,
            "profile":{"host":"127.0.0.1","port":h.server.port,"user":"dev","keyPath":key}
        }));
    }
    let mut h = Harness::new().await;
    quick(&mut h, "");
    h.event("hostKey").await;
    h.send(json!({"op":"trust","accept":true}));
    h.event("needSecret").await;
    h.send(json!({"op":"provideSecret","password":PASSWORD}));
    h.event("ready").await;
    h.shell("whoami", "dev").await;

    // Cancelling one prompt must not stall or authenticate the next session.
    quick(&mut h, "");
    h.event("needSecret").await;
    let path = h.scratch.0.join("dev.key");
    quick(&mut h, path.to_str().unwrap());
    h.event("ready").await;

    let key = russh::keys::load_secret_key(&path, None).unwrap();
    let mut pem = Vec::new();
    let pass = "loopback-only-test-phrase";
    russh::keys::encode_pkcs8_pem_encrypted(&key, pass.as_bytes(), 10, &mut pem).unwrap();
    let locked = h.scratch.0.join("encrypted.key");
    fs::write(&locked, pem).unwrap();
    quick(&mut h, locked.to_str().unwrap());
    h.event("needSecret").await;
    h.send(json!({"op":"provideSecret","password":pass}));
    h.event("ready").await;
    let config = fs::read_to_string(h.scratch.0.join("settings/connections.json")).unwrap();
    assert!(!config.contains(PASSWORD) && !config.contains(pass));
    let missing = h.scratch.0.join("missing.key");
    quick(&mut h, missing.to_str().unwrap());
    h.event("closed").await;
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn saved_password_requires_opt_in_valid_login_matching_identity_and_host_key() {
    fn connect(h: &mut Harness, profile: &Value, manual: Option<(&str, bool)>) {
        if h.id != 0 {
            h.send(json!({"op":"close"}));
            h.pending.clear();
        }
        h.id += 1;
        let mut cmd = json!({"op":"connect","profile":profile,"quick":manual.is_none()});
        if let Some((password, remember)) = manual {
            cmd["password"] = json!(password);
            cmd["rememberPassword"] = json!(remember);
        }
        h.send(cmd);
    }

    // Global replies have no session id. Ignore trailing PTY and monitor output.
    async fn global(h: &mut Harness, cmd: Value, kind: &str) -> Value {
        h.send(cmd);
        timeout(WAIT, async {
            loop {
                let reply = h.rx.recv().await.expect("hub stopped");
                if reply.get("id").is_none() {
                    assert_eq!(reply["type"], kind);
                    return reply;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for global {kind}"))
    }

    const REJECTED: &str = "loopback-invalid-password";
    let events = Arc::new(Mutex::new(String::new()));
    let log = events.clone();
    let mut h = Harness::with_observer(move |msg| {
        log.lock().unwrap().push_str(&msg.to_string());
    })
    .await;
    let profile = json!({
        "host":"127.0.0.1","port":h.server.port,"user":"dev","keyPath":"","name":"Loopback"
    });
    let key = format!("dev@[127.0.0.1]:{}", h.server.port);
    let config = h.scratch.0.join("settings/connections.json");
    let stored = || {
        let raw = fs::read_to_string(&config).unwrap();
        assert!(!raw.contains(PASSWORD) && !raw.contains(REJECTED));
        let db: Value = serde_json::from_str(&raw).unwrap();
        db.get("encrypted_passwords").map(|map| {
            assert_eq!(map.as_object().unwrap().len(), 1);
            let encrypted = map[&key].as_str().unwrap();
            assert!(!encrypted.is_empty() && encrypted != STANDARD.encode(PASSWORD));
            encrypted.to_owned()
        })
    };

    global(
        &mut h,
        json!({"op":"profile","profile":profile}),
        "profiles",
    )
    .await;
    connect(&mut h, &profile, Some((PASSWORD, false)));
    h.trust(None, true).await;
    assert!(stored().is_none());

    connect(&mut h, &profile, None);
    h.event("needSecret").await;
    h.send(json!({"op":"provideSecret","password":PASSWORD,"rememberPassword":true}));
    assert_eq!(
        h.event("savedPasswords").await["savedPasswords"],
        json!([key])
    );
    h.event("ready").await;
    let first = stored().expect("prompted password was not saved");
    let init = global(&mut h, json!({"op":"init"}), "init").await;
    assert_eq!(init["savedPasswords"], json!([key]));

    // A quick connection sends no password and must not prompt on a pinned host.
    connect(&mut h, &profile, None);
    h.event("ready").await;
    h.shell("whoami", "dev").await;
    let mut other = profile.clone();
    other["user"] = json!("other");
    global(&mut h, json!({"op":"profile","profile":other}), "profiles").await;
    connect(&mut h, &other, None);
    h.event("needSecret").await;
    assert!(stored().is_some());

    // Accepting a replacement key must never replay the old password.
    let previous = h.server.fingerprint.clone();
    h.rotate().await;
    connect(&mut h, &profile, None);
    let changed = h.event("hostKey").await;
    assert_eq!(changed["previous"], previous);
    assert_eq!(changed["fingerprint"], h.server.fingerprint);
    h.send(json!({"op":"trust","accept":true}));
    assert_eq!(h.event("savedPasswords").await["savedPasswords"], json!([]));
    h.event("needSecret").await;
    assert!(stored().is_none());
    h.send(json!({"op":"provideSecret","password":REJECTED,"rememberPassword":true}));
    h.event("closed").await;
    assert!(stored().is_none());

    connect(&mut h, &profile, Some((PASSWORD, true)));
    assert_eq!(
        h.event("savedPasswords").await["savedPasswords"],
        json!([key])
    );
    h.event("ready").await;
    let second = stored().expect("manually entered password was not saved");
    connect(&mut h, &profile, None);
    h.event("ready").await;
    let forgotten = global(
        &mut h,
        json!({"op":"forgetPassword","profile":profile}),
        "savedPasswords",
    )
    .await;
    assert_eq!(forgotten["savedPasswords"], json!([]));
    assert!(stored().is_none());
    connect(&mut h, &profile, None);
    h.event("needSecret").await;

    // Removing a profile while its prompt is open must prevent a late save.
    global(&mut h, json!({"op":"remove","profile":profile}), "profiles").await;
    h.send(json!({"op":"provideSecret","password":PASSWORD,"rememberPassword":true}));
    h.event("notice").await;
    h.event("ready").await;
    assert!(stored().is_none());

    // Inspect every outgoing UI message, including events skipped by event().
    let sent = events.lock().unwrap();
    for secret in [PASSWORD, REJECTED, first.as_str(), second.as_str()] {
        assert!(!sent.contains(secret), "credential exposed to the UI");
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn frp_slow_discovery_does_not_block_stop_or_duplicate_ssh_probes() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.fixture("frp-hold").await;
    let detect = json!({"op":"frp","action":"detect"});
    h.send(detect.clone());
    let started = timeout(WAIT, h.control.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(started, r#"{"detecting":true}"#);
    h.send(detect);
    h.send(json!({"op":"frp","action":"stop","mapping":1}));
    let reply = timeout(Duration::from_secs(2), h.event("frp"))
        .await
        .expect("stop blocked on discovery");
    assert_eq!(reply["state"], "stopped");
    assert_eq!(h.fixture("frp-release").await, json!({}));
    assert_eq!(h.event("frp").await["state"], "detected");
}

#[tokio::test]
#[ignore = "requires Node, ssh2 and REEFSSH_TEST_FRP_DIR with the official frpc and frps binaries"]
async fn frp_live_bidirectional_tcp_over_loopback_ssh() {
    use tokio::{
        io::AsyncReadExt,
        net::{TcpListener, TcpStream},
    };
    let Some(dir) = std::env::var_os("REEFSSH_TEST_FRP_DIR") else {
        eprintln!("Skipping real FRP processes: REEFSSH_TEST_FRP_DIR is unset");
        return;
    };
    let mut h = Harness::new().await;
    for role in ["frpc", "frps"] {
        let path = PathBuf::from(&dir).join(format!("{role}{}", std::env::consts::EXE_SUFFIX));
        h.storage
            .lock()
            .unwrap()
            .data
            .frp_tools
            .insert(role.into(), path);
    }
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let result = h
        .request(json!({"op":"frp","action":"detect"}), "frp")
        .await;
    assert_eq!(result["tools"]["frpc"], "/test/frpc");
    let custom = json!({"frpc":"","frps":"/manual tools/frps"});
    let save = |paths: &Value| json!({"op":"frp","action":"savePaths","paths":paths});
    let saved = h.request(save(&custom), "frpPaths").await;
    let key = format!("dev@[127.0.0.1]:{}", h.server.port);
    assert_eq!(saved["key"], key);
    assert_eq!(saved["paths"], custom);
    for bad in [
        "/missing/frps",
        "relative/frps",
        "/wrong/frpc",
        "/multiple\nlines/frps",
    ] {
        let result = h.request(save(&json!({"frpc":"","frps":bad})), "frp").await;
        assert_eq!(result["state"], "saveError", "{result}");
    }
    let read_settings = || -> crate::store::Settings {
        serde_json::from_slice(&fs::read(h.scratch.0.join("settings/connections.json")).unwrap())
            .unwrap()
    };
    let stored = read_settings();
    assert_eq!(stored.frp_remote_tools.len(), 1);
    assert_eq!(json!(stored.frp_remote_tools[&key]), custom);
    h.connect(PASSWORD, false);
    // Manual paths are visible on ready, before the automatic probe runs.
    assert_eq!(h.event("ready").await["frpPaths"], custom);
    let detected = h
        .request(json!({"op":"frp","action":"detect"}), "frp")
        .await;
    assert_eq!(detected["tools"]["frps"], "/test/frps");
    async fn wait_for(h: &mut Harness, status: &str) -> Value {
        timeout(Duration::from_secs(24), async {
            loop {
                let reply = h.event("frp").await;
                assert_ne!(reply["state"], "error", "{reply}");
                if reply["state"] == status {
                    return reply;
                }
            }
        })
        .await
        .expect("FRP state timeout")
    }
    let addr = "127.0.0.1";
    let a = TcpListener::bind((addr, 0)).await.unwrap();
    let b = TcpListener::bind((addr, 0)).await.unwrap();
    let local = a.local_addr().unwrap().port();
    let remote = b.local_addr().unwrap().port();
    drop((a, b));
    for direction in [true, false] {
        let (source, listener) = if direction {
            (local, remote)
        } else {
            (remote, local)
        };
        let target = TcpListener::bind((addr, source)).await.unwrap();
        h.send(json!({"op":"frp","action":"start","mapping":1,"local":local,"remote":remote,"toServer":direction}));
        wait_for(&mut h, "running").await;
        timeout(Duration::from_secs(5), async {
            let mut user = TcpStream::connect((addr, listener)).await.unwrap();
            let (mut service, _) = target.accept().await.unwrap();
            let mut data = [0; 4096];
            user.write_all(&[42; 4096]).await.unwrap();
            service.read_exact(&mut data).await.unwrap();
            assert_eq!(data, [42; 4096]);
            service.write_all(b"response").await.unwrap();
            user.read_exact(&mut data[..8]).await.unwrap();
            assert_eq!(&data[..8], b"response");
        })
        .await
        .expect("FRP TCP transfer timed out");
        let sample = wait_for(&mut h, "traffic").await;
        assert!(
            sample["up"].as_f64().unwrap() > 0. && sample["down"].as_f64().unwrap() > 0.,
            "{sample}"
        );
        eprintln!(
            "FRP toServer={direction} measured {} / {} kb/s",
            sample["up"], sample["down"]
        );
        if direction {
            // Hidden panels must keep forwarding without sending traffic frames.
            h.send(json!({"op":"frp","action":"observe","visible":false}));
            timeout(Duration::from_secs(5), async {
                let mut user = TcpStream::connect((addr, listener)).await.unwrap();
                let (mut service, _) = target.accept().await.unwrap();
                user.write_all(b"hidden").await.unwrap();
                let mut data = [0; 6];
                service.read_exact(&mut data).await.unwrap();
                assert_eq!(&data, b"hidden");
            })
            .await
            .expect("Background mapping stopped");
            assert!(
                timeout(Duration::from_millis(1250), wait_for(&mut h, "traffic"))
                    .await
                    .is_err()
            );
            h.send(json!({"op":"frp","action":"observe","visible":true}));
        }
        h.send(json!({"op":"frp","action":"stop","mapping":1}));
        wait_for(&mut h, "stopped").await;
        assert!(TcpStream::connect((addr, listener)).await.is_err());
    }
    // Closing the SSH tab skips the explicit stop request. Check the remote
    // listener while the fixture is still alive, before reconnecting.
    h.send(json!({"op":"frp","action":"start","mapping":2,"local":local,"remote":remote,"toServer":true}));
    wait_for(&mut h, "running").await;
    h.send(json!({"op":"close"}));
    timeout(Duration::from_secs(5), async {
        while TcpListener::bind((addr, remote)).await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("FRP listener survived SSH disconnect");
    h.connect(PASSWORD, false);
    h.event("ready").await;
    let cleared = json!({"frpc":"","frps":""});
    assert_eq!(
        h.request(save(&cleared), "frpPaths").await["paths"],
        cleared
    );
    assert!(h.storage.lock().unwrap().data.frp_remote_tools.is_empty());
    h.connect(PASSWORD, false);
    assert!(h.event("ready").await["frpPaths"].is_null());
}

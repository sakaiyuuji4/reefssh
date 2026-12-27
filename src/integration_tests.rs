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
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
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
static RUN: AtomicU64 = AtomicU64::new(0);

// Each test creates its own directory and Node server. Never load a real
// connection store or the user's SSH keys, even if the test runs in parallel.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        for name in ["dev.key", "connections.json", "connections.new"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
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
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let name = format!(
            "ssh-test-{}-{}",
            std::process::id(),
            RUN.fetch_add(1, Ordering::Relaxed)
        );
        let dir = root.join(".build").join(&name);
        fs::create_dir(&dir).expect("prepare the Node fixture as described in tests/README.md");
        let scratch = Scratch(dir);
        let mut child = Command::new("node")
            .arg(root.join("tests/fixture.cjs"))
            .arg(name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("Node.js required for ignored integration tests");
        let mut control = BufReader::new(child.stdout.take().unwrap()).lines();
        let server = endpoint(&mut control).await;
        let store = Store::load(scratch.0.join("connections.json")).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = Hub::new(
            Arc::new(Mutex::new(store)),
            Arc::new(move |msg| {
                let _ = tx.send(msg);
            }),
            Handle::current(),
        );
        Self {
            hub,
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
                if event["ack"] == true {
                    self.send(json!({"op":"ack"}));
                }
                if event["type"] == kind {
                    return event;
                }
                match event["type"].as_str() {
                    Some("output" | "metrics" | "files") => self.pending.push_back(event),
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
        let expected = format!("\r\n{result}\r\n");
        let mut output = Vec::new();
        loop {
            let chunk = self.event("output").await;
            output.extend(STANDARD.decode(chunk["base64"].as_str().unwrap()).unwrap());
            if String::from_utf8_lossy(&output).contains(&expected) {
                break;
            }
            assert!(output.len() < 65536, "unexpectedly long response");
        }
    }

    async fn request(&mut self, cmd: Value, kind: &str) -> Value {
        self.send(cmd);
        self.event(kind).await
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
    let saved = fs::read_to_string(h.scratch.0.join("connections.json")).unwrap();
    assert!(!saved.contains(PASSWORD));
    let db: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(
        db["hosts"][format!("[127.0.0.1]:{}", h.server.port)],
        h.server.fingerprint
    );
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
    let saved = fs::read_to_string(h.scratch.0.join("connections.json")).unwrap();
    assert!(!saved.contains("fixture-only-"));
    assert!(!saved.contains("server.js"));
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn component_actions_and_stale_targets() {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    let docker_id = "ca8ef003ca3e13b4d26415ac01127af7e57f80f80e625f288e0590af699620cb";
    for (tool, target, name, running, stopped) in [
        ("pm2", "1", "api", "online", "stopped"),
        ("docker", docker_id, "web", "running", "exited"),
    ] {
        let request = |action: &str, id: &str, expected: &str| json!({"op":"component","tool":tool,"action":action,"target":id,"name":expected});
        let list = request("list", "", "");
        let initial = h.request(list.clone(), "component").await;
        assert_eq!(initial["ok"], true, "{initial}");
        assert_eq!(initial["tool"], tool);
        assert_eq!(initial["action"], "list");
        let rows = initial["items"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["id"], target);
        assert_eq!(rows[0]["name"], name);
        assert_eq!(rows[0]["state"], running);

        // A different name or a different ID must fail without changing any row.
        for stale in [
            request("stop", target, "renamed"),
            request("stop", rows[1]["id"].as_str().unwrap(), name),
        ] {
            let error = h.request(stale, "component").await;
            assert_eq!(error["tool"], tool);
            assert_eq!(error["action"], "stop");
            assert_eq!(error["ok"], false);
            assert_eq!(error["items"], json!([]));
            assert!(error["text"].as_str().unwrap().contains("目标"), "{error}");
        }
        assert_eq!(
            h.request(list.clone(), "component").await["items"],
            initial["items"]
        );

        let mut previous_pid = 0;
        for action in ["stop", "start", "restart"] {
            let reply = h.request(request(action, target, name), "component").await;
            assert_eq!(reply["tool"], tool);
            assert_eq!(reply["action"], action);
            assert_eq!(reply["ok"], true, "{reply}");
            let updated = reply["items"].as_array().unwrap();
            assert_eq!(&updated[1..], &rows[1..]);
            let item = &updated[0];
            let stop = action == "stop";
            assert_eq!(item["id"], target);
            assert_eq!(item["name"], name);
            assert_eq!(item["state"], if stop { stopped } else { running });
            if tool == "pm2" {
                let pid = item["pid"].as_u64().unwrap();
                assert_eq!(pid == 0, stop);
                assert_eq!(item["uptime"], 0);
                if stop {
                    assert_eq!(item["rss"], 0);
                    assert_eq!(item["cpu"], 0.0);
                } else {
                    assert_ne!(pid, previous_pid);
                    previous_pid = pid;
                }
                if action == "restart" {
                    assert_eq!(item["restarts"], rows[0]["restarts"].as_u64().unwrap() + 1);
                }
            } else {
                assert_eq!(item["ports"], "0.0.0.0:8080->80/tcp");
                assert_ne!(item["detail"], rows[0]["detail"]);
            }
            let refreshed = h.request(list.clone(), "component").await;
            assert_eq!(refreshed["items"], reply["items"]);
        }
    }
    h.shell("whoami", "dev").await;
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

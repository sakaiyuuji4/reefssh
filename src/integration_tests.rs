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
        let mut store = Store::load(scratch.0.join("connections.json")).unwrap();
        store.data.download_dir = Some(scratch.0.join("downloads"));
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
    h.child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"requests\n")
        .await
        .unwrap();
    let line = timeout(WAIT, h.control.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["sftp"], 2);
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
        .then_some(vec![source])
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
    async fn requests(h: &mut Harness) -> Value {
        h.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"requests\n")
            .await
            .unwrap();
        let reply = timeout(WAIT, h.control.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(&reply).unwrap()
    }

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
    assert_eq!(requests(&mut h).await, json!({"light":1,"full":0,"sftp":0}));

    h.send(json!({"op":"options","options":{"lowLoad":false}}));
    let normal = h.event("metrics").await;
    assert_eq!(normal["data"]["detailed"], false);
    assert!(normal["data"]["processes"].is_array());
    h.event("files").await;
    let before = requests(&mut h).await;
    assert_eq!(before["sftp"], 1);
    assert!(before["full"].as_u64().unwrap() >= 1);
    h.send(json!({"op":"options","options":{"lowLoad":true}}));
    h.shell("pwd", "/home/dev").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(requests(&mut h).await, before);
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
    let light = h.event("lightMetrics").await;
    assert_eq!(light["monitor"], "background");
    assert_eq!(light["frame"], 2);
    h.send(json!({"op":"ack","frame":2}));
    assert!(
        timeout(Duration::from_millis(1200), h.event("lightMetrics"))
            .await
            .is_err(),
        "hidden sessions should not keep polling at the foreground rate"
    );
    h.send(json!({"op":"processView","monitor":"network","enabled":true}));
    let network = h.event("metrics").await;
    assert_eq!(network["monitor"], "network");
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
    let config = fs::read_to_string(h.scratch.0.join("connections.json")).unwrap();
    assert!(!config.contains(PASSWORD) && !config.contains(pass));
    let missing = h.scratch.0.join("missing.key");
    quick(&mut h, missing.to_str().unwrap());
    h.event("closed").await;
}

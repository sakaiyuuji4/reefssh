use super::*;

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn cancel_before_publish_keeps_the_file_and_browser_available() {
    let mut h = with_fault("slow").await;
    h.event("files").await;
    let original = h.fixture("edit-snapshot").await;
    let page = h
        .request(
            json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":17,"start":true}),
            "preview",
        )
        .await;
    let state = h
        .request(
            json!({"op":"saveSegment","path":EDIT_FILE,"token":17,"offset":0,
        "original":page["text"],"text":"cancelled","progress":true}),
            "segmentProgress",
        )
        .await;
    assert_eq!(state["phase"], "building");
    h.send(json!({"op":"cancelSegment","path":EDIT_FILE,"token":17}));
    h.send(json!({"op":"list","path":"/home/dev"}));
    let error = h.event("fileError").await;
    assert!(
        error["text"].as_str().unwrap().contains("已取消保存"),
        "{error}"
    );
    assert_eq!(h.event("files").await["path"], "/home/dev");
    assert_eq!(h.fixture("edit-snapshot").await, original);
}

async fn with_fault(fault: &str) -> Harness {
    let mut h = Harness::new().await;
    // Even the browser's first pooled SFTP channel must see the right VERSION.
    assert_eq!(h.fixture(&format!("fault:{fault}")).await["armed"], true);
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h
}

async fn edit(h: &mut Harness, text: &str, event: &str) -> Value {
    let page = h
        .request(
            json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":42,"start":true}),
            "preview",
        )
        .await;
    h.fixture("edit-reset").await;
    h.request(
        json!({"op":"saveSegment","path":EDIT_FILE,"token":42,"offset":page["offset"],
        "original":page["text"],"text":text}),
        event,
    )
    .await
}

async fn assert_native_file(h: &mut Harness, expected: &str) {
    let disk = h.fixture("edit-snapshot").await;
    assert_eq!(disk["text"], expected);
    assert_eq!(disk["mode"], 0o100640);
    assert_eq!(disk["uid"], 1000);
    assert_eq!(disk["gid"], 1001, "staging files start in group 1000");
    assert_eq!(disk["names"], json!([EDIT_FILE]));
    assert_eq!(disk["writes"], json!([]), "never patch a live inode");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn fallback_splices_only_the_selected_lines_with_or_without_openssh_extensions() {
    for fault in ["sftp-only", "sftp-only-no-hardlink", "bare-linux"] {
        let mut h = with_fault(fault).await;
        let initial = h.fixture("edit-snapshot").await;
        let page = h
            .request(
                json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":7,"start":true}),
                "preview",
            )
            .await;
        let original = "行 4\r\n";
        let offset = page["text"].as_str().unwrap().find(original).unwrap();
        h.request(
            json!({"op":"saveSegment","path":EDIT_FILE,"token":7,"offset":offset,
                "original":original,"text":"替换\n追加\n"}),
            "segmentSaved",
        )
        .await;
        let expected = initial["text"]
            .as_str()
            .unwrap()
            .replacen(original, "替换\r\n追加\r\n", 1);
        assert_native_file(&mut h, &expected).await;
        // No remote splice helper: SFTP carries the complete staged file.
        let traffic = h.fixture("edit-traffic").await;
        assert_eq!(traffic["write"], expected.len(), "{fault}");
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn sftp_only_saves_inline_and_external_edits_without_exec() {
    let mut h = with_fault("sftp-only").await;
    let doc = h
        .request(json!({"op":"open","path":EDIT_FILE}), "editor")
        .await;
    let saved = h
        .request(
            json!({"op":"save","path":EDIT_FILE,"token":doc["token"],"text":"名称: 内置\n"}),
            "saved",
        )
        .await;
    assert_ne!(doc["token"], saved["token"]);
    assert_native_file(&mut h, "\u{feff}名称: 内置\r\n").await;

    let local = start_local_editor(&mut h).await;
    let content = "名称: 外部编辑器\n".repeat(4096);
    fs::write(&local, &content).unwrap();
    external_event(&mut h, "saving").await;
    external_event(&mut h, "saved").await;
    h.send(json!({"op":"externalStop","path":EDIT_FILE,"token":41}));
    external_event(&mut h, "stopped").await;
    assert!(!local.exists());
    assert_native_file(&mut h, &content).await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn sftp_only_handles_failed_writes_and_conflicts_on_both_sides_of_rename() {
    for fault in [
        "sftp-only-write-error",
        "sftp-only-conflict",
        "sftp-only-late-conflict",
    ] {
        let mut h = with_fault(fault).await;
        let initial = h.fixture("edit-snapshot").await;
        let original = initial["text"].as_str().unwrap();
        let concurrent = original.replacen("行 4\r\n", "行 9\r\n", 1);
        let replacement = if fault == "sftp-only-write-error" {
            "x".repeat(16 * 1024)
        } else {
            "replacement\n".to_owned()
        };
        let error = edit(&mut h, &replacement, "fileError").await;
        assert_eq!(error["op"], "saveSegment");
        let sent = h.fixture("edit-traffic").await["write"].as_u64().unwrap();
        assert!(sent > 0);
        match fault {
            "sftp-only-write-error" => {
                assert!(sent > 8192, "server accepted only the first 8192 bytes");
                assert_native_file(&mut h, original).await;
            }
            "sftp-only-conflict" => assert_native_file(&mut h, &concurrent).await,
            _ => {
                assert_eq!(error["unconfirmed"], true, "{error}");
                let disk = h.fixture("edit-snapshot").await;
                assert!(disk["text"].as_str().unwrap().contains("replacement"));
                assert_eq!(disk["writes"], json!([]));
                assert_eq!(h.fixture("edit-backup").await["text"], concurrent);
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn never_lose_the_original_path_or_report_a_racing_write_as_saved() {
    for fault in [
        "concurrent",
        "lost-before",
        "lost-after",
        "unsupported",
        "write-error",
    ] {
        let mut h = with_fault(fault).await;
        let original = h.fixture("edit-snapshot").await["text"]
            .as_str()
            .unwrap()
            .to_string();
        let replacement = if fault == "write-error" {
            "b".repeat(24575) + "\n"
        } else {
            "replacement\n".to_owned()
        };
        let event = edit(&mut h, &replacement, "fileError").await;
        assert_eq!(event["op"], "saveSegment");
        let disk = h.fixture("edit-snapshot").await;
        let observed = disk["text"].as_str().unwrap();
        match fault {
            "concurrent" => assert_eq!(observed, original + "concurrent append\n"),
            "lost-after" => {
                assert_eq!(event["unconfirmed"], true);
                assert!(observed.contains("replacement"));
                assert_eq!(h.fixture("edit-backup").await["text"], original);
            }
            _ => assert_eq!(observed, original, "{fault}"),
        }
        if fault == "write-error" {
            assert!(h.fixture("edit-traffic").await["write"].as_u64().unwrap() > 8192);
        }
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn splice_1mib_sends_only_the_selected_range() {
    let mut h = with_fault("large").await;
    let page = h
        .request(
            json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":7,"start":true}),
            "preview",
        )
        .await;
    assert!(page["text"].as_str().unwrap().starts_with("a\n"));
    h.fixture("edit-reset").await;
    h.request(json!({"op":"saveSegment","path":EDIT_FILE,"token":7,"offset":0,"original":"a\n","text":"ab\n"}),"segmentSaved").await;
    let traffic = h.fixture("edit-traffic").await;
    eprintln!("1 MiB splice SFTP payload {traffic}");
    assert_eq!(traffic["length"], 1048577);
    assert_eq!(traffic["write"], 3);
    assert!(traffic["read"].as_u64().unwrap() <= 32768);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn repeated_editor_save_never_acknowledges_stale_snapshot() {
    let mut h = with_fault("slow").await;
    let local = start_local_editor(&mut h).await;
    fs::write(&local, "first\n").unwrap();
    external_event(&mut h, "saving").await;
    fs::write(&local, "second edit\n").unwrap();
    external_event(&mut h, "saved").await;
    assert_eq!(h.fixture("edit-snapshot").await["text"], "second edit\n");
    h.send(json!({"op":"externalStop","path":EDIT_FILE,"token":41}));
    external_event(&mut h, "stopped").await;
    assert!(!local.exists());
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn forget_while_handshaking_revokes_the_first_login_request() {
    let mut h = Harness::new().await;
    let profile = json!({"host":"127.0.0.1","port":h.server.port,"user":"dev","keyPath":"","name":"Loopback"});
    let config = h.scratch.0.join("settings/connections.json");
    let stored = || {
        serde_json::from_str::<Value>(&fs::read_to_string(&config).unwrap())
            .unwrap()
            .get("encrypted_passwords")
            .is_some()
    };
    h.send(json!({"op":"profile","profile":profile}));
    h.id = 1;
    let connect =
        json!({"op":"connect","password":PASSWORD,"profile":profile,"rememberPassword":true});
    h.send(connect.clone());
    h.event("hostKey").await;
    h.send(json!({"op":"trust","accept":true}));
    h.event("savedPasswords").await;
    h.event("ready").await;
    assert!(stored());
    h.send(json!({"op":"close"}));
    h.pending.clear();
    h.id = 2;
    h.send(connect);
    h.send(json!({"op":"forgetPassword","profile":profile}));
    assert!(!stored());
    let warning = h.event("notice").await;
    assert!(warning["text"].as_str().unwrap().contains("未保存密码"));
    h.event("ready").await;
    assert!(!stored());
}

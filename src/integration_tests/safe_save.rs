use super::*;

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn cancel_before_publish_keeps_the_file_and_browser_available() {
    // The server keeps the channel alive but never signals that it is
    // ready to commit. Cancellation must wake the client independently.
    let mut h = with_fault("hold-prepare").await;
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
async fn unsupported_replacement_offers_an_explicit_private_copy_without_overwrite() {
    for fault in [
        "sftp-only",
        "sftp-only-no-hardlink",
        "bare-linux",
        "exchange-unavailable",
    ] {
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
        let mut cmd = json!({"op":"saveSegment","path":EDIT_FILE,"token":7,"offset":offset,
            "original":original,"text":"替换\n追加\n"});
        let denied = h.request(cmd.clone(), "fileError").await;
        assert_eq!(denied["copyAvailable"], true, "{fault}: {denied}");
        assert_eq!(denied["unconfirmed"], false);
        assert_eq!(initial, h.fixture("edit-snapshot").await);
        cmd["asCopy"] = json!(true);
        let saved = h.request(cmd, "savedCopy").await;
        let copy = h.fixture("edit-copy").await;
        assert_eq!(saved["copyPath"], copy["path"]);
        assert_eq!(copy["mode"], 0o100600);
        let source = initial["text"].as_str().unwrap();
        assert_eq!(
            copy["text"],
            source.replacen(original, "替换\r\n追加\r\n", 1)
        );
        let disk = h.fixture("edit-snapshot").await;
        assert_eq!(disk["text"], source);
        assert_eq!(disk["writes"], json!([]));
        assert_eq!(disk["names"].as_array().unwrap().len(), 2);
    }
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn block_saves_preserve_exact_source_and_reject_stale_or_invalid_changes() {
    let mut h = with_fault("").await;
    let before = h.fixture("edit-snapshot").await;
    let original = before["text"].as_str().unwrap();
    let source = original.replacen("行 2\r\n", "改动\n", 1);
    let token = crate::files::version(EDIT_FILE, original.as_bytes());
    let mut cmd = json!({"op":"save","path":EDIT_FILE,"blockEdit":41,
        "token":token,"text":source});
    let saved = h.request(cmd.clone(), "saved").await;
    assert_eq!(saved["blockEdit"], 41);
    assert_eq!(
        saved["token"],
        crate::files::version(EDIT_FILE, source.as_bytes())
    );
    assert_eq!(h.fixture("edit-snapshot").await["text"], source);

    cmd["blockEdit"] = json!(42);
    cmd["text"] = json!(original);
    let conflict = h.request(cmd.clone(), "fileError").await;
    assert_eq!(conflict["blockEdit"], 42);
    assert_eq!(conflict["token"], token);
    cmd["token"] = saved["token"].clone();
    cmd["text"] = json!("bad\0text");
    let invalid = h.request(cmd, "fileError").await;
    assert_eq!(invalid["blockEdit"], 42);
    assert_eq!(invalid["binary"], true);
    assert_eq!(h.fixture("edit-snapshot").await["text"], source);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn block_copy_uses_the_link_path_for_its_version_only() {
    let mut h = with_fault("sftp-only").await;
    let path = "/tmp/editor-link";
    let text = "server {\r\n    listen 80;\n}\r\n";
    let token = crate::files::version(path, b"base\n");
    let mut cmd = json!({"op":"save","path":path,"token":token,"text":text,
        "asCopy":true,"blockEdit":u64::MAX});
    let copy = h.request(cmd.clone(), "savedCopy").await;
    assert_eq!(copy["blockEdit"], u64::MAX);
    assert_eq!(copy["token"], token);
    assert_eq!(copy["path"], path);
    let disk = h.fixture("edit-copy").await;
    assert_eq!(disk["path"], copy["copyPath"]);
    assert_eq!(disk["text"], text);
    assert_eq!(disk["mode"], 0o100600);

    // The standard whole-document editor still binds to the real path.
    cmd.as_object_mut().unwrap().remove("blockEdit");
    let error = h.request(cmd, "fileError").await;
    assert!(error.get("blockEdit").is_none());
    assert_eq!(error["token"], token);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn sftp_only_editor_copies_but_external_sync_keeps_the_local_draft() {
    let mut h = with_fault("sftp-only").await;
    let before = h.fixture("edit-snapshot").await;
    let doc = h
        .request(json!({"op":"open","path":EDIT_FILE}), "editor")
        .await;
    let mut cmd = json!({"op":"save","path":EDIT_FILE,"token":doc["token"],"text":"名称: 内置\n"});
    let denied = h.request(cmd.clone(), "fileError").await;
    assert_eq!(denied["copyAvailable"], true);
    assert_eq!(denied["token"], doc["token"]);
    cmd["asCopy"] = json!(true);
    let saved = h.request(cmd, "savedCopy").await;
    assert_eq!(saved["token"], doc["token"]);
    assert_eq!(
        h.fixture("edit-copy").await["text"],
        "\u{feff}名称: 内置\r\n"
    );
    let local = start_local_editor(&mut h).await;
    fs::write(&local, "unsynced draft\n").unwrap();
    external_event(&mut h, "saving").await;
    let err = external_event(&mut h, "error").await;
    assert_eq!(err["localPath"], json!(local));
    assert_eq!(fs::read_to_string(&local).unwrap(), "unsynced draft\n");
    fs::remove_file(&local).unwrap();
    fs::remove_dir(local.parent().unwrap()).unwrap();
    assert_eq!(h.fixture("edit-snapshot").await["text"], before["text"]);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn failed_copy_never_leaves_a_partial_file_or_changes_the_original() {
    let mut h = with_fault("sftp-only-write-error").await;
    let original = h.fixture("edit-snapshot").await;
    let page = h
        .request(
            json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":7,"start":true}),
            "preview",
        )
        .await;
    let error = h
        .request(
            json!({"op":"saveSegment","path":EDIT_FILE,"token":7,"offset":0,
        "original":page["text"],"text":"x".repeat(16*1024),"asCopy":true}),
            "fileError",
        )
        .await;
    assert_eq!(error["op"], "saveSegment");
    assert!(h.fixture("edit-traffic").await["write"].as_u64().unwrap() > 8192);
    assert_native_file(&mut h, original["text"].as_str().unwrap()).await;
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn editor_open_joins_pipelined_blocks_after_a_short_reply() {
    let mut h = with_fault("editor-window").await;
    let opened = h
        .request(json!({"op":"open","path":EDIT_FILE,"openId":3}), "editor")
        .await;
    let text = "0123456789abcdef\n".repeat(16384);
    assert_eq!(opened["text"], text);
    let traffic = h.fixture("edit-traffic").await;
    assert_eq!(traffic["read"], text.len());
    assert_eq!(traffic["readRequests"], 10);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn sftp_copy_reads_source_and_copy_once_with_out_of_order_short_reads() {
    let mut h = with_fault("sftp-only-window").await;
    h.request(
        json!({"op":"preview","path":EDIT_FILE,"mode":"head","token":7,"start":true}),
        "preview",
    )
    .await;
    h.fixture("edit-reset").await;
    h.request(
        json!({"op":"saveSegment","path":EDIT_FILE,"token":7,"offset":0,
       "original":"a\n","text":"bc\n","asCopy":true}),
        "savedCopy",
    )
    .await;
    let disk = h.fixture("edit-copy").await;
    assert!(disk["text"].as_str().unwrap().starts_with("bc\na\n"));
    assert_eq!(disk["size"], 1048577);
    let traffic = h.fixture("edit-traffic").await;
    eprintln!("1 MiB SFTP-only copy {traffic}");
    assert_eq!(traffic["length"], 1048576);
    assert_eq!(traffic["write"], 1048577);
    assert_eq!(traffic["read"], 2097153);
    // Includes one intentionally short reply. Never retry an entire window.
    assert_eq!(traffic["readRequests"], 67);
    assert_eq!(traffic["writeRequests"], 33);
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn heartbeat_keeps_the_save_alive_past_the_idle_limit() {
    let mut h = with_fault("heartbeat").await;
    edit(&mut h, "completed\n", "segmentSaved").await;
    assert!(
        h.fixture("edit-snapshot").await["text"]
            .as_str()
            .unwrap()
            .contains("completed")
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build"]
async fn replacement_after_final_check_is_preserved_and_reported() {
    let mut h = with_fault("exchange-race").await;
    let before = h.fixture("edit-snapshot").await;
    let concurrent = before["text"]
        .as_str()
        .unwrap()
        .replacen("行 4\r\n", "行 9\r\n", 1);
    assert_ne!(concurrent, before["text"]);
    let err = edit(&mut h, "my change\n", "fileError").await;
    assert_eq!(err["unconfirmed"], true);
    assert!(err["text"].as_str().unwrap().contains(".bak"));
    assert_eq!(h.fixture("edit-backup").await["text"], concurrent);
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
    assert_eq!(traffic["read"], 2);
    assert_eq!(traffic["readRequests"], 1);
    assert_eq!(traffic["writeRequests"], 1);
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

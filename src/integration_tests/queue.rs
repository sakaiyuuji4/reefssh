use super::*;

async fn upload_fixture() -> (Harness, PathBuf) {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let out = h.scratch.0.join("outbox");
    fs::create_dir(&out).unwrap();
    let path = out.join("choice.txt");
    fs::write(&path, "selected").unwrap();
    (h, path)
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn a_selected_file_cannot_expand_into_an_unselected_directory() {
    let (mut h, source) = upload_fixture().await;
    h.send(json!({"op":"upload","path":"/home/dev","folders":false,
        "fixtureUpload":source,"fixtureSwapToDirectory":true}));
    let err = h.event("notice").await;
    assert!(
        err["text"].as_str().unwrap().contains("上传源已改变"),
        "{err}"
    );
    assert!(source.join("private.txt").is_file());
    let after = h
        .request(json!({"op":"list","path":"/home/dev"}), "files")
        .await;
    assert!(
        after["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["name"] != "choice.txt")
    );
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn upload_stops_when_the_destination_resolves_elsewhere() {
    let (mut h, source) = upload_fixture().await;
    h.send(json!({"op":"upload","path":"/tmp/editor-link","folders":false,"fixtureUpload":source}));
    let failed = h.transfer_event("upload", "failed", 0).await;
    assert_eq!(failed["finished"], 0);
    assert!(
        failed["text"].as_str().unwrap().contains("符号链接"),
        "{failed}"
    );
    h.send(json!({"op":"transferControl","key":failed["key"],"action":"resume"}));
    let resumed = h.transfer_event("upload", "failed", 0).await;
    assert_eq!(resumed["finished"], 0);
    assert!(
        resumed["text"].as_str().unwrap().contains("符号链接"),
        "{resumed}"
    );
}

use super::*;

async fn upload_window(dir: &str, len: usize) -> (Harness, Vec<u8>) {
    let mut h = Harness::new().await;
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    h.event("files").await;
    let outbox = h.scratch.0.join("outbox");
    fs::create_dir(&outbox).unwrap();
    let source = outbox.join("window.bin");
    let payload = (0..len).map(|i| (1 + i % 251) as u8).collect::<Vec<_>>();
    fs::write(&source, &payload).unwrap();
    h.send(json!({"op":"options","options":{"downloadLimit":0,"retries":1}}));
    h.send(json!({"op":"upload","path":dir,"folders":false,"fixtureUpload":source}));
    (h, payload)
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn pipelined_transfer_orders_replies_and_fills_short_reads() {
    // The fixture withholds the first four acknowledgements and read
    // replies until the whole window is issued. No timing assumptions.
    let (mut h, payload) = upload_window("/var/log", 4 * 32768 + 17).await;
    h.transfer_event("upload", "complete", 0).await;
    h.send(json!({"op":"download","path":"/var/log/window.bin"}));
    h.transfer_until("complete", 0).await;
    let received = fs::read(h.scratch.0.join("downloads/window.bin")).unwrap();
    assert!(received == payload, "out-of-order or incomplete transfer");
}

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn pipelined_write_gap_is_never_published_on_retry() {
    let (mut h, _) = upload_window("/boot/grub2", 4 * 32768).await;
    h.transfer_event("upload", "retrying", 0).await;
    let failure = h.transfer_event("upload", "failed", 0).await;
    assert_eq!(failure["finished"], 0);
    assert!(
        failure["text"].as_str().unwrap().contains("不完整"),
        "{failure}"
    );
    let files = h
        .request(json!({"op":"list","path":"/boot/grub2"}), "files")
        .await;
    let rows = files["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["name"].as_str().unwrap().ends_with(".part"));
    assert_eq!(rows[0]["size"], 4 * 32768);
}

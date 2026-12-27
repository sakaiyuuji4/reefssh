use super::*;

#[tokio::test]
#[ignore = "requires Node and ssh2 in .build, see tests/README.md"]
async fn refresh_reopens_after_first_sftp_denial_without_reconnecting_ssh() {
    let mut h = Harness::new().await;
    assert_eq!(h.fixture("reject-sftp-once").await["armed"], true);
    h.connect(PASSWORD, false);
    h.trust(None, true).await;
    assert_eq!(h.event("fileError").await["op"], "init");
    h.shell("whoami", "dev").await;
    assert_eq!(h.requests().await["sftp"], 1);
    h.send(json!({"op":"options","options":{"lowLoad":true}}));
    let denied = h
        .request(
            json!({"op":"open","path":"/tmp/move/alias","openId":21}),
            "fileError",
        )
        .await;
    assert_eq!(denied["openId"], 21);
    assert_eq!(denied["path"], "/tmp/move/alias");
    assert_eq!(h.requests().await["sftp"], 1);
    h.send(json!({"op":"options","options":{"lowLoad":false}}));
    let home = h.request(json!({"op":"list","path":"."}), "files").await;
    assert_eq!(home["path"], "/home/dev");
    let link = h
        .request(
            json!({"op":"open","path":"/tmp/move/alias","openId":22}),
            "files",
        )
        .await;
    assert_eq!(link["path"], "/home/dev/scripts");
    assert_eq!(link["openId"], 22);
    let missing = h
        .request(
            json!({"op":"open","path":"/tmp/missing-retry","openId":23}),
            "fileError",
        )
        .await;
    assert_eq!(missing["openId"], 23);
    assert_eq!(h.requests().await["sftp"], 2);
}

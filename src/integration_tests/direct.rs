use super::*;
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
};

#[tokio::test]
#[ignore = "requires Node and ssh2"]
async fn frp_direct_both_ssh_directions_support_multiple_clients_without_tools() {
    let addr = "127.0.0.1";
    for direction in [false, true] {
        let mut h = Harness::new().await;
        let source = TcpListener::bind((addr, 0)).await.unwrap();
        let service = source.local_addr().unwrap().port();
        let listener = TcpListener::bind((addr, 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fs::write(
            h.scratch.0.join("direct.json"),
            json!({"service":service,"listener":listener}).to_string(),
        )
        .unwrap();
        h.connect(PASSWORD, false);
        h.trust(None, true).await;
        let (local, remote) = if direction {
            (service, listener)
        } else {
            (listener, service)
        };
        h.send(json!({"op":"frp","action":"start","direct":true,"mapping":1,"toServer":direction,"local":local,"remote":remote}));
        async fn state(h: &mut Harness, expected: &str) {
            loop {
                let event = h.event("frp").await;
                if event["mapping"] == 1 && event["state"] != "traffic" {
                    assert_eq!(event["state"], expected, "{event}");
                    break;
                }
            }
        }
        state(&mut h, "running").await;
        timeout(Duration::from_secs(5), async {
            let mut active = vec![];
            for i in 1..=3 {
                let mut user = TcpStream::connect((addr, listener)).await.unwrap();
                user.write_all(&[i; 64]).await.unwrap();
                let (mut target, _) = source.accept().await.unwrap();
                let mut buf = [0; 64];
                target.read_exact(&mut buf).await.unwrap();
                assert_eq!(buf, [i; 64]);
                target.write_all(&[i + 1; 64]).await.unwrap();
                user.read_exact(&mut buf).await.unwrap();
                assert_eq!(buf, [i + 1; 64]);
                active.push((user, target));
            }
            h.send(json!({"op":"frp","action":"stop","mapping":1}));
            state(&mut h, "stopped").await;
            assert!(TcpStream::connect((addr, listener)).await.is_err());
            for (mut user, _) in active {
                assert!(!matches!(user.read(&mut [0; 1]).await, Ok(1)));
            }
        })
        .await
        .expect("direct forwarding or its cleanup stalled");
    }
}

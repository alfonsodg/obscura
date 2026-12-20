//! `GET /health` answers on the HTTP control plane, next to the /json
//! discovery endpoints, so a supervisor can probe a server without opening a
//! WebSocket.

use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test(flavor = "current_thread")]
async fn health_endpoint_reports_ok() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    tokio::task::LocalSet::new()
        .run_until(async {
            let server = tokio::task::spawn_local(async move {
                obscura_cdp::server::start_with_host_and_security(
                    port, "127.0.0.1", None, false, None, false, None,
                )
                .await
                .unwrap();
            });

            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            let response = loop {
                match probe(port).await {
                    Some(response) => break response,
                    None => {
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "the server never answered GET /health"
                        );
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            };
            server.abort();

            let (head, body) = response
                .split_once("\r\n\r\n")
                .expect("a complete HTTP response");
            assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
            let payload: Value = serde_json::from_str(body).expect("a JSON body");
            assert_eq!(payload["status"], "ok");
        })
        .await;
}

/// One raw `GET /health`. `None` means the server was not reachable yet, so
/// the caller retries until the deadline.
async fn probe(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    stream
        .write_all(
            format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .ok()?;
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes))
        .await
        .ok()?
        .ok()?;
    String::from_utf8(bytes).ok()
}

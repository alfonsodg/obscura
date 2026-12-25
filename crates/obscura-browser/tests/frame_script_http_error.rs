//! Issue #40: a frame's classic external script answered with HTTP 4xx or 5xx
//! must not run, as on the top-level document path. The frame's other scripts
//! and its load still proceed.

use std::sync::Arc;

use obscura_browser::{BrowserContext, Page};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FRAME_HTML: &str = r#"<!doctype html><html><body>
<script>globalThis.__ran = [];</script>
<script src="/e404.js"></script>
<script src="/e500.js"></script>
<script src="/ok.js"></script>
</body></html>"#;

const PARENT_HTML: &str =
    "<!doctype html><title>parent</title><body><iframe src=\"/frame.html\"></iframe></body>";

async fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut raw = vec![0u8; 4096];
                let n = stream.read(&mut raw).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&raw[..n]).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (status, ctype, body) = match path.as_str() {
                    "/" => ("200 OK", "text/html", PARENT_HTML),
                    "/frame.html" => ("200 OK", "text/html", FRAME_HTML),
                    "/e404.js" => ("404 Not Found", "text/javascript", "__ran.push('404');"),
                    "/e500.js" => ("500 Internal Server Error", "text/javascript", "__ran.push('500');"),
                    "/ok.js" => ("200 OK", "text/javascript", "__ran.push('ok');"),
                    _ => ("404 Not Found", "text/html", ""),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    origin
}

#[tokio::test(flavor = "current_thread")]
async fn frame_scripts_answered_with_http_errors_do_not_run() {
    let origin = start().await;
    let mut page = Page::new(
        "frame-script-http-error".into(),
        Arc::new(BrowserContext::with_storage_and_network(
            "frame-script-http-error".into(),
            None,
            false,
            None,
            None,
            true,
        )),
    );
    page.navigate(&format!("{origin}/")).await.unwrap();
    page.settle(500).await;

    assert_eq!(page.frames.len(), 1, "the document must own one frame realm");
    let ran = page
        .evaluate_in_frame(0, "globalThis.__ran")
        .expect("frame run log");
    assert_eq!(ran, json!(["ok"]), "only the 200 script may run in the frame");
}

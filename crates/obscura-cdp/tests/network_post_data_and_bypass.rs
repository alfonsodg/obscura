//! Network.getRequestPostData returns the body a page sent from script, and
//! Network.setBypassServiceWorker is accepted (#53, upstream #2030 and #2031).

use obscura_cdp::dispatch::{dispatch, CdpContext};
use obscura_cdp::types::{CdpRequest, CdpResponse};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let request = String::from_utf8_lossy(&buf).to_string();
                let (content_type, body) = if request.starts_with("POST ") {
                    ("application/json", "{}".to_string())
                } else {
                    ("text/html", r#"<script>
fetch('/submit', {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify({a: 1, b: 'caf\u00e9'})});
fetch('/bin', {method: 'POST', body: new Uint8Array([0, 255, 254, 1])});
fetch('/plain');
</script>"#.to_string())
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/")
}

async fn send(ctx: &mut CdpContext, method: &str, params: Value, session: Option<&str>) -> CdpResponse {
    dispatch(
        &CdpRequest { id: 1, method: method.into(), params, session_id: session.map(str::to_string) },
        ctx,
    )
    .await
}

fn request_event(ctx: &CdpContext, path: &str) -> Value {
    ctx.pending_events
        .iter()
        .find(|e| e.method == "Network.requestWillBeSent" && e.params["request"]["url"].as_str().is_some_and(|u| u.ends_with(path)))
        .unwrap_or_else(|| panic!("no requestWillBeSent for {path}"))
        .params
        .clone()
}

#[tokio::test(flavor = "current_thread")]
async fn get_request_post_data_returns_the_script_request_body() {
    std::env::set_var("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    let base = serve().await;
    let mut ctx = CdpContext::new();
    let page_id = ctx.create_page();
    let session = "session-1";
    ctx.sessions.insert(session.to_string(), page_id);
    let nav = send(&mut ctx, "Page.navigate", json!({"url": base, "waitUntil": "networkidle0"}), Some(session)).await;
    assert!(nav.error.is_none(), "{:?}", nav.error);

    let submit = request_event(&ctx, "/submit");
    assert_eq!(submit["request"]["hasPostData"], json!(true));
    assert_eq!(submit["request"]["postData"], json!("{\"a\":1,\"b\":\"café\"}"));
    let id = submit["requestId"].as_str().unwrap();
    let reply = send(&mut ctx, "Network.getRequestPostData", json!({"requestId": id}), Some(session)).await;
    assert!(reply.error.is_none(), "{:?}", reply.error);
    let result = reply.result.unwrap();
    assert_eq!(result["postData"], json!("{\"a\":1,\"b\":\"café\"}"));
    assert_eq!(result["base64Encoded"], json!(false));

    let bin = request_event(&ctx, "/bin");
    assert_eq!(bin["request"]["hasPostData"], json!(true));
    assert!(bin["request"].get("postData").is_none(), "non-UTF-8 body is not inlined");
    let reply = send(&mut ctx, "Network.getRequestPostData", json!({"requestId": bin["requestId"]}), Some(session)).await;
    let result = reply.result.expect("binary body is returned");
    assert_eq!(result["base64Encoded"], json!(true));
    assert_eq!(result["postData"], json!("AP/+AQ=="));

    let plain = request_event(&ctx, "/plain");
    assert!(plain["request"].get("hasPostData").is_none());
    let reply = send(&mut ctx, "Network.getRequestPostData", json!({"requestId": plain["requestId"]}), Some(session)).await;
    assert!(reply.error.expect("GET has no body").message.contains("No post data"));
}

#[tokio::test(flavor = "current_thread")]
async fn get_request_post_data_validates_its_arguments() {
    let mut ctx = CdpContext::new();
    let missing = send(&mut ctx, "Network.getRequestPostData", json!({}), None).await;
    assert!(missing.error.is_some());
    let unknown = send(&mut ctx, "Network.getRequestPostData", json!({"requestId": "nope"}), None).await;
    assert!(unknown.error.expect("unknown id").message.contains("No post data"));
}

#[tokio::test(flavor = "current_thread")]
async fn set_bypass_service_worker_is_accepted() {
    let mut ctx = CdpContext::new();
    let page_id = ctx.create_page();
    ctx.sessions.insert("session-1".into(), page_id);
    for session in [None, Some("session-1")] {
        for bypass in [true, false] {
            let reply = send(&mut ctx, "Network.setBypassServiceWorker", json!({"bypass": bypass}), session).await;
            assert!(reply.error.is_none(), "{:?}", reply.error);
            assert_eq!(reply.result, Some(json!({})));
        }
    }
}

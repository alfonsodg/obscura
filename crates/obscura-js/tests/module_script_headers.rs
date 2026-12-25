//! Issue #40: a module fetched by dynamic `import()` must carry the browser's
//! script subresource headers, as classic dynamic scripts do.

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use obscura_js::runtime::ObscuraJsRuntime;
use obscura_net::{CookieJar, ObscuraHttpClient};

const USER_AGENT: &str = "ObscuraModuleHeaderTest/1.0";

fn spawn_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stream.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            captured.lock().unwrap().push(String::from_utf8_lossy(&buffer).into_owned());
            let body = "export default 7;";
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            let _ = stream.shutdown(Shutdown::Write);
        }
    });
    (origin, requests)
}

fn header(request: &str, name: &str) -> Option<String> {
    request
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_string())
}

#[tokio::test(flavor = "current_thread")]
async fn a_dynamic_import_is_fetched_with_browser_script_headers() {
    let (origin, requests) = spawn_server();
    let document_url = format!("{origin}/page");
    let mut runtime = ObscuraJsRuntime::with_base_url(&document_url);
    runtime.set_dom(obscura_dom::parse_html("<!doctype html><html><body></body></html>"));
    runtime.set_url(&document_url);
    let client = ObscuraHttpClient::with_full_options(Arc::new(CookieJar::new()), None, true);
    client.set_user_agent(USER_AGENT).await;
    runtime.set_http_client(Arc::new(client));
    runtime.run_page_init();

    runtime
        .load_inline_module(
            &format!(r#"globalThis.__imported = (await import("{origin}/mod.js")).default;"#),
            &document_url,
            5_000,
        )
        .await
        .expect("module evaluation");
    assert_eq!(runtime.evaluate("__imported").unwrap(), serde_json::json!(7));

    let logged = requests.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "expected one request: {logged:?}");
    let request = &logged[0];
    assert_eq!(header(request, "accept").as_deref(), Some("*/*"), "{request}");
    assert_eq!(header(request, "referer").as_deref(), Some(document_url.as_str()), "{request}");
    assert_eq!(header(request, "sec-fetch-dest").as_deref(), Some("script"), "{request}");
    assert_eq!(header(request, "sec-fetch-mode").as_deref(), Some("cors"), "{request}");
    assert_eq!(header(request, "sec-fetch-site").as_deref(), Some("same-origin"), "{request}");
    assert_eq!(header(request, "user-agent").as_deref(), Some(USER_AGENT), "{request}");
}

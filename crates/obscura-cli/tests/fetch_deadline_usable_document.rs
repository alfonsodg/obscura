//! `obscura fetch` must return a usable document when the page deadline
//! expires with load-delaying dynamic scripts still pending (issue #40).
//!
//! The page returns the document at its navigation deadline, but `run_fetch`
//! also wrapped the navigation in its own timer with the same value, so the
//! CLI timer could fire first and report a timeout for a page that had
//! already answered with its document.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;
use std::time::Duration;

const REAL_CONTENT: &str = "Real content that must survive the fetch deadline. ";

/// Read the request line and return its path.
fn request_path(stream: &mut TcpStream) -> Option<String> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 1024];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") && raw.len() < 65_536 {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let request = String::from_utf8_lossy(&raw);
    request.lines().next()?.split_whitespace().nth(1).map(str::to_string)
}

/// Serve a usable document whose dynamic script `/never` is never answered.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
    let origin = format!("http://{}", listener.local_addr().expect("local address"));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                let Some(path) = request_path(&mut stream) else { return };
                if path == "/never" {
                    // Keep the script in the load-event delay set past the deadline.
                    thread::sleep(Duration::from_secs(60));
                    return;
                }
                let body = format!(
                    "<!doctype html><title>usable</title><main id=content>{}</main>\
                     <script>var s = document.createElement('script'); s.src = '/never'; \
                     document.head.appendChild(s);</script>",
                    REAL_CONTENT.repeat(40)
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    origin
}

#[test]
fn fetch_returns_the_usable_document_at_its_deadline() {
    let origin = serve();
    for _ in 0..3 {
        let output = Command::new(env!("CARGO_BIN_EXE_obscura"))
            .args(["fetch", &format!("{origin}/"), "--timeout", "2", "--dump", "text", "--quiet"])
            .env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1")
            .output()
            .expect("run obscura fetch");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "fetch failed at its deadline: {stderr}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("must survive the fetch deadline"),
            "fetch must print the usable document"
        );
    }
}

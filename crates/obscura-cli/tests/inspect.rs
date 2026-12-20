//! `obscura inspect` prints a diagnostics report for one page.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Inspect fixture</title></head><body>
<header><h1>Heading</h1></header>
<nav><a href="/a">first</a><a href="/b"><img src="/i.png" alt="icon"></a></nav>
<main><p>Body text</p><img src="/i.png"><form><input name="q"></form></main>
<footer>End</footer></body></html>"#;

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_obscura"));
    for name in [
        "OBSCURA_ALLOW_PRIVATE_NETWORK",
        "OBSCURA_PROXY",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env_remove(name);
    }
    command.env("OBSCURA_STEALTH", "0");
    command
}

/// Serves the fixture page on `/` and 404 everywhere else, and returns the
/// address to request.
fn spawn_fixture() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
    let address = listener.local_addr().expect("fixture address").to_string();
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        for stream in listener.incoming() {
            if Instant::now() > deadline {
                break;
            }
            if let Ok(mut stream) = stream {
                serve(&mut stream);
            }
        }
    });
    address
}

fn serve(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut request = [0_u8; 4096];
    let count = stream.read(&mut request).unwrap_or(0);
    let head = String::from_utf8_lossy(&request[..count]);
    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let (status, body) = if path == "/" {
        ("200 OK", PAGE)
    } else {
        ("404 Not Found", "")
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// The value printed after `label`, with the surrounding spaces removed.
fn field<'a>(report: &'a str, label: &str) -> &'a str {
    report
        .lines()
        .find_map(|line| line.trim().strip_prefix(label))
        .unwrap_or_else(|| panic!("{label} is missing from the report:\n{report}"))
        .trim()
}

#[test]
fn inspect_reports_the_page_structure() {
    let address = spawn_fixture();
    let output = cli()
        .args(["--allow-private-network", "inspect", &format!("http://{address}/")])
        .output()
        .expect("run obscura inspect");

    assert!(
        output.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("a UTF-8 report");

    assert!(field(&report, "Status:").starts_with("ok"), "{report}");
    assert_eq!(field(&report, "HTTP:"), "200");
    assert_eq!(field(&report, "Title:"), "Inspect fixture");

    assert_eq!(field(&report, "Elements:"), "18");
    assert_eq!(field(&report, "Scripts:"), "0");
    assert_eq!(field(&report, "Styles:"), "0");
    assert_eq!(field(&report, "Images:"), "2");
    assert_eq!(field(&report, "Links:"), "2");
    assert_eq!(field(&report, "Forms:"), "1");
    assert_eq!(field(&report, "Inputs:"), "1");
    assert_eq!(field(&report, "Iframes:"), "0");

    assert!(report.contains("[x] doctype"), "{report}");
    assert!(report.contains("[x] h1"), "{report}");
    assert!(report.contains("[x] footer"), "{report}");
    assert!(report.contains("[x] viewport"), "{report}");
    assert!(report.contains("[x] charset: utf-8"), "{report}");

    assert_eq!(field(&report, "images without alt:"), "1");
    assert_eq!(field(&report, "links without text:"), "0");

    assert!(report.contains("== JavaScript errors (0) =="), "{report}");
    assert!(report.contains("== Console ("), "{report}");
    assert!(report.contains("== Summary =="), "{report}");
}

// A page that cannot be reached is what the report is for: the command still
// prints every section and exits successfully.
#[test]
fn inspect_reports_a_failed_navigation_without_failing() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a port to close");
    let address = listener.local_addr().expect("closed port address").to_string();
    drop(listener);

    let output = cli()
        .args([
            "--allow-private-network",
            "inspect",
            &format!("http://{address}/"),
            "--timeout",
            "5",
        ])
        .output()
        .expect("run obscura inspect");

    assert!(
        output.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("a UTF-8 report");

    assert!(
        !field(&report, "Status:").starts_with("ok"),
        "a refused connection must not read as a successful navigation:\n{report}"
    );
    assert!(report.contains("== DOM =="), "{report}");
    assert!(report.contains("== Summary =="), "{report}");
}

//! `obscura inspect <URL>`: a one-page diagnostics report.

use std::sync::Arc;
use std::time::{Duration, Instant};

use obscura_browser::lifecycle::WaitUntil;
use obscura_browser::{BrowserContext, Page};
use obscura_net::StealthPlatform;

/// Everything the report needs from the command line.
pub(crate) struct InspectOptions {
    pub url: String,
    pub timeout_secs: u64,
    pub proxy: Option<String>,
    pub user_agent: Option<String>,
    pub storage_dir: Option<std::path::PathBuf>,
    pub stealth: bool,
    pub platform: StealthPlatform,
    pub allow_private_network: bool,
    pub obey_robots: bool,
}

/// Reads one page and prints a section per diagnostic. A failed navigation is
/// reported in the output instead of failing the command: the point of the
/// report is to show what the engine saw.
pub(crate) async fn run_inspect(options: InspectOptions) -> anyhow::Result<()> {
    let mut context = BrowserContext::with_storage_and_network(
        "inspect".to_string(),
        options.proxy.clone(),
        options.stealth,
        options.user_agent.clone(),
        options.storage_dir.clone(),
        options.allow_private_network,
    );
    context.obey_robots = options.obey_robots;
    // A local user inspecting their own files is the intended case; only the
    // network-facing servers keep file:// off.
    context.set_allow_file_access(true);
    context.stealth_platform = options.platform;
    let context = Arc::new(context);

    let mut page = Page::new("inspect-page".to_string(), context.clone());
    page.set_navigation_timeout(Duration::from_secs(options.timeout_secs));
    // The console section is only useful when the runtime buffers messages.
    page.set_console_messages_enabled(true);

    // Process-level backstop. A synchronous hang inside a Rust op invoked from
    // page JS cannot be cancelled by tokio and outlives the V8 watchdog, so the
    // process exits on its own if the whole inspection overruns.
    let hard = Duration::from_secs(options.timeout_secs.saturating_add(15));
    std::thread::spawn(move || {
        std::thread::sleep(hard);
        eprintln!("obscura: hard timeout exceeded ({}s); forcing exit", hard.as_secs());
        std::process::exit(124);
    });

    eprintln!("Inspecting {}...", options.url);

    let started = Instant::now();
    let navigation = tokio::time::timeout(
        Duration::from_secs(options.timeout_secs),
        page.navigate_with_wait(&options.url, WaitUntil::Load),
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis();

    let status = page
        .network_events
        .iter()
        .find(|event| event.resource_type == "Document")
        .or_else(|| page.network_events.first())
        .map(|event| event.status)
        .unwrap_or(0);

    let stats = read_stats(&mut page);
    let console = page.take_pending_console_messages();

    println!("== Navigation ==");
    match &navigation {
        Ok(Ok(())) => println!("  Status:    ok ({} ms)", elapsed_ms),
        Ok(Err(error)) => println!("  Status:    failed ({})", error),
        Err(_) => println!("  Status:    timed out after {}s", options.timeout_secs),
    }
    println!("  URL:       {}", page.url_string());
    println!("  HTTP:      {}", status);
    println!("  Title:     {}", page.title);
    println!();

    println!("== DOM ==");
    for (label, key) in [
        ("Elements", "elements"),
        ("Scripts", "scripts"),
        ("Styles", "styles"),
        ("Images", "images"),
        ("Links", "links"),
        ("Forms", "forms"),
        ("Inputs", "inputs"),
        ("Iframes", "iframes"),
    ] {
        println!("  {:<10} {}", format!("{label}:"), count(&stats, key));
    }
    println!();

    println!("== Semantic HTML ==");
    for (label, key) in [
        ("doctype", "doctype"),
        ("head", "hasHead"),
        ("body", "hasBody"),
        ("title", "hasTitle"),
        ("h1", "hasH1"),
        ("header", "hasHeader"),
        ("nav", "hasNav"),
        ("main", "hasMain"),
        ("footer", "hasFooter"),
    ] {
        println!("  {} {}", mark(flag(&stats, key)), label);
    }
    println!();

    println!("== Meta ==");
    println!("  {} viewport", mark(flag(&stats, "metaViewport")));
    println!(
        "  {} charset: {}",
        mark(stats["charset"].is_string()),
        text(&stats, "charset", "missing")
    );
    println!(
        "  {} description: {}",
        mark(stats["metaDescription"].is_string()),
        text(&stats, "metaDescription", "missing")
    );
    println!(
        "  {} og:title: {}",
        mark(stats["metaOgTitle"].is_string()),
        text(&stats, "metaOgTitle", "missing")
    );
    println!();

    let images_without_alt = count(&stats, "imagesWithoutAlt") as usize;
    let links_without_text = count(&stats, "linksWithoutText") as usize;
    println!("== Accessibility ==");
    println!("  images without alt:   {}", images_without_alt);
    println!("  links without text:   {}", links_without_text);
    println!();

    let errors = stats["jsErrors"].as_array().cloned().unwrap_or_default();
    println!("== JavaScript errors ({}) ==", errors.len());
    for error in errors.iter().take(10) {
        println!("  - {}", error["msg"].as_str().unwrap_or("?"));
        let source = error["src"].as_str().unwrap_or("");
        if !source.is_empty() {
            println!("    at {}", source);
        }
    }
    if errors.len() > 10 {
        println!("  ... and {} more", errors.len() - 10);
    }
    println!();

    println!("== Console ({}) ==", console.len());
    for line in console.iter().skip(console.len().saturating_sub(10)) {
        println!("  {}", line);
    }
    println!();

    let issues = errors.len()
        + images_without_alt
        + links_without_text
        + usize::from(!flag(&stats, "hasH1"))
        + usize::from(!flag(&stats, "metaViewport"));
    println!("== Summary ==");
    println!(
        "  load: {} ms | elements: {} | js errors: {} | console: {} | issues: {}",
        elapsed_ms,
        count(&stats, "elements"),
        errors.len(),
        console.len(),
        issues
    );

    context.save_storage();
    Ok(())
}

/// Evaluates the page statistics in one call and returns them as JSON. An
/// unusable result (no runtime, a failed navigation) reads as an empty object
/// so every section still prints.
fn read_stats(page: &mut Page) -> serde_json::Value {
    let raw = page.evaluate(STATS_JS);
    raw.as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn count(stats: &serde_json::Value, key: &str) -> u64 {
    stats[key].as_u64().unwrap_or(0)
}

fn flag(stats: &serde_json::Value, key: &str) -> bool {
    stats[key].as_bool().unwrap_or(false)
}

fn text<'a>(stats: &'a serde_json::Value, key: &str, fallback: &'a str) -> &'a str {
    stats[key].as_str().unwrap_or(fallback)
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "[x]"
    } else {
        "[ ]"
    }
}

const STATS_JS: &str = r#"(function () {
    var description = document.querySelector('meta[name=description]');
    var ogTitle = document.querySelector('meta[property="og:title"]');
    var charset = document.querySelector('meta[charset]');
    var stats = {
        elements: document.querySelectorAll('*').length,
        scripts: document.querySelectorAll('script').length,
        styles: document.querySelectorAll('style,link[rel=stylesheet]').length,
        images: document.querySelectorAll('img').length,
        links: document.querySelectorAll('a').length,
        forms: document.querySelectorAll('form').length,
        inputs: document.querySelectorAll('input,textarea,select').length,
        iframes: document.querySelectorAll('iframe').length,
        doctype: !!document.doctype,
        hasHead: !!document.head,
        hasBody: !!document.body,
        hasTitle: !!document.title,
        hasH1: !!document.querySelector('h1'),
        hasHeader: !!document.querySelector('header'),
        hasNav: !!document.querySelector('nav'),
        hasMain: !!document.querySelector('main'),
        hasFooter: !!document.querySelector('footer'),
        metaViewport: !!document.querySelector('meta[name=viewport]'),
        metaDescription: description ? String(description.getAttribute('content') || '').substring(0, 100) : null,
        metaOgTitle: ogTitle ? ogTitle.getAttribute('content') : null,
        charset: charset ? charset.getAttribute('charset') : null,
        imagesWithoutAlt: document.querySelectorAll('img:not([alt])').length,
        linksWithoutText: Array.prototype.filter.call(document.querySelectorAll('a'), function (link) {
            return !link.textContent.trim() && !link.querySelector('img');
        }).length,
        jsErrors: (globalThis.__obscura_errors || []).map(function (error) {
            return { msg: String(error.msg || ''), src: String(error.src || '').substring(0, 80) };
        })
    };
    return JSON.stringify(stats);
})()"#;

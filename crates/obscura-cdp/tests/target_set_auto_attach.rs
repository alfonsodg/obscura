//! `Target.createTarget` attaches a session only for a browser-level
//! `Target.setAutoAttach` subscriber, as Chrome does (#53, upstream #2032).

use obscura_cdp::dispatch::{dispatch, CdpContext};
use obscura_cdp::types::{CdpRequest, CdpResponse};
use serde_json::{json, Value};

async fn send(ctx: &mut CdpContext, method: &str, params: Value, session: Option<&str>) -> CdpResponse {
    dispatch(
        &CdpRequest { id: 1, method: method.into(), params, session_id: session.map(str::to_string) },
        ctx,
    )
    .await
}

async fn ok(ctx: &mut CdpContext, method: &str, params: Value, session: Option<&str>) -> Value {
    let resp = send(ctx, method, params, session).await;
    assert!(resp.error.is_none(), "{method} failed: {:?}", resp.error);
    resp.result.unwrap_or_else(|| json!({}))
}

fn attached_events(ctx: &CdpContext) -> Vec<Value> {
    ctx.pending_events
        .iter()
        .filter(|e| e.method == "Target.attachedToTarget" && e.params["targetInfo"]["type"] == "page")
        .map(|e| e.params.clone())
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn create_target_does_not_attach_without_auto_attach() {
    let mut ctx = CdpContext::new();
    let created = ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    assert!(attached_events(&ctx).is_empty(), "no unsolicited Target.attachedToTarget");
    assert!(ctx.sessions.is_empty());
    let targets = ok(&mut ctx, "Target.getTargets", json!({}), None).await;
    assert_eq!(targets["targetInfos"][0]["attached"], json!(false));

    let session = ok(&mut ctx, "Target.attachToTarget", json!({"targetId": created["targetId"], "flatten": true}), None).await;
    assert_eq!(ctx.sessions.len(), 1, "explicit attach opens exactly one session");
    assert!(session["sessionId"].is_string());
    let targets = ok(&mut ctx, "Target.getTargets", json!({}), None).await;
    assert_eq!(targets["targetInfos"][0]["attached"], json!(true));
}

#[tokio::test(flavor = "current_thread")]
async fn browser_level_auto_attach_attaches_new_and_existing_pages() {
    let mut ctx = CdpContext::new();
    let early = ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    ok(&mut ctx, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}), None).await;
    let events = attached_events(&ctx);
    assert_eq!(events.len(), 1, "existing page is attached when the subscription starts");
    assert_eq!(events[0]["targetInfo"]["targetId"], early["targetId"]);
    ctx.pending_events.clear();

    let late = ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    let events = attached_events(&ctx);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["targetInfo"]["targetId"], late["targetId"]);
    let session = events[0]["sessionId"].as_str().unwrap();
    assert_eq!(ctx.sessions.get(session), late["targetId"].as_str().map(str::to_string).as_ref());
    ctx.pending_events.clear();

    // Repeating the call does not attach the same pages again.
    ok(&mut ctx, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}), None).await;
    assert!(attached_events(&ctx).is_empty());

    ok(&mut ctx, "Target.setAutoAttach", json!({"autoAttach": false, "waitForDebuggerOnStart": false}), None).await;
    ctx.pending_events.clear();
    ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    assert!(attached_events(&ctx).is_empty(), "unsubscribed");
}

#[tokio::test(flavor = "current_thread")]
async fn filter_excluding_pages_and_tabs_prevents_attach() {
    let mut ctx = CdpContext::new();
    ok(
        &mut ctx,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true,
               "filter": [{"type": "page", "exclude": true}, {"type": "tab", "exclude": true}, {}]}),
        None,
    )
    .await;
    ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    assert!(attached_events(&ctx).is_empty());
}

// Puppeteer subscribes at browser level with pages excluded and tabs
// included, then expects each tab to bring its page. Obscura has no tab
// targets, so the page stands in for its tab and must still attach; without
// it `browser.newPage()` waits forever.
#[tokio::test(flavor = "current_thread")]
async fn puppeteer_tab_filter_attaches_the_page() {
    let mut ctx = CdpContext::new();
    ok(
        &mut ctx,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": [{"type": "page", "exclude": true}, {}]}),
        None,
    )
    .await;
    let created = ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    let events = attached_events(&ctx);
    assert_eq!(events.len(), 1, "the page attaches in place of its tab");
    assert_eq!(events[0]["targetInfo"]["targetId"], created["targetId"]);
}

#[tokio::test(flavor = "current_thread")]
async fn browser_session_subscription_reports_on_that_session() {
    let mut ctx = CdpContext::new();
    let browser = ok(&mut ctx, "Target.attachToBrowserTarget", json!({}), None).await;
    let browser_session = browser["sessionId"].as_str().unwrap().to_string();
    ok(&mut ctx, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}), Some(&browser_session)).await;
    ctx.pending_events.clear();
    ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), Some(&browser_session)).await;
    let event = ctx.pending_events.iter().find(|e| e.method == "Target.attachedToTarget").expect("attached event");
    assert_eq!(event.session_id.as_deref(), Some(browser_session.as_str()));
}

#[tokio::test(flavor = "current_thread")]
async fn page_level_auto_attach_is_accepted_without_attaching_pages() {
    let mut ctx = CdpContext::new();
    let created = ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    let attached = ok(&mut ctx, "Target.attachToTarget", json!({"targetId": created["targetId"], "flatten": true}), None).await;
    let session = attached["sessionId"].as_str().unwrap().to_string();
    ctx.pending_events.clear();
    ok(&mut ctx, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}), Some(&session)).await;
    ok(&mut ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    assert!(attached_events(&ctx).is_empty());
    let missing = send(&mut ctx, "Target.setAutoAttach", json!({}), None).await;
    assert!(missing.error.is_some(), "autoAttach is required");
}

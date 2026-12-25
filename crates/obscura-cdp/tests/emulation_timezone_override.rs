//! `Emulation.setTimezoneOverride` applies to `Date` and `Intl.DateTimeFormat`
//! of the target it was sent on. Other targets keep the process zone (#52).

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

async fn open(ctx: &mut CdpContext) -> String {
    let created = ok(ctx, "Target.createTarget", json!({"url": "about:blank"}), None).await;
    let target = created["targetId"].as_str().unwrap().to_string();
    let attached = ok(ctx, "Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await;
    attached["sessionId"].as_str().unwrap().to_string()
}

async fn eval(ctx: &mut CdpContext, session: &str, expression: &str) -> Value {
    let result = ok(
        ctx,
        "Runtime.evaluate",
        json!({"expression": expression, "returnByValue": true}),
        Some(session),
    )
    .await;
    result["result"]["value"].clone()
}

const PROBE: &str = "JSON.stringify({\
  winter: new Date('2024-01-15T12:00:00Z').getTimezoneOffset(),\
  summer: new Date('2024-07-15T12:00:00Z').getTimezoneOffset(),\
  zone: Intl.DateTimeFormat().resolvedOptions().timeZone,\
  hour: new Date('2024-01-15T12:00:00Z').getHours(),\
  str: new Date('2024-01-15T12:00:00Z').toString(),\
  local: new Date(2024, 0, 15, 9, 0).toISOString(),\
  parsed: new Date('2024-01-15T09:00:00').toISOString(),\
  fmt: new Intl.DateTimeFormat('en-US', {hour: 'numeric', hour12: false}).format(new Date('2024-01-15T12:00:00Z')),\
  locale: new Date('2024-01-15T12:00:00Z').toLocaleString('en-US')\
})";

async fn probe(ctx: &mut CdpContext, session: &str) -> Value {
    let text = eval(ctx, session, PROBE).await;
    serde_json::from_str(text.as_str().expect("probe returned a string")).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn override_applies_to_one_target_and_not_to_another() {
    // Before any isolate starts, as the CLI does at startup.
    unsafe { std::env::set_var("TZ", "Europe/Berlin") };
    let mut ctx = CdpContext::new();
    let overridden = open(&mut ctx).await;
    let untouched = open(&mut ctx).await;

    ok(&mut ctx, "Emulation.setTimezoneOverride", json!({"timezoneId": "America/New_York"}), Some(&overridden)).await;

    let ny = probe(&mut ctx, &overridden).await;
    assert_eq!(ny["winter"], json!(300));
    assert_eq!(ny["summer"], json!(240));
    assert_eq!(ny["zone"], json!("America/New_York"));
    assert_eq!(ny["hour"], json!(7));
    assert_eq!(ny["str"], json!("Mon Jan 15 2024 07:00:00 GMT-0500 (Eastern Standard Time)"));
    assert_eq!(ny["local"], json!("2024-01-15T14:00:00.000Z"));
    assert_eq!(ny["parsed"], json!("2024-01-15T14:00:00.000Z"));
    assert_eq!(ny["fmt"], json!("07"));
    assert_eq!(ny["locale"], json!("1/15/2024, 7:00:00 AM"));

    let berlin = probe(&mut ctx, &untouched).await;
    assert_eq!(berlin["winter"], json!(-60));
    assert_eq!(berlin["summer"], json!(-120));
    assert_eq!(berlin["zone"], json!("Europe/Berlin"));
    assert_eq!(berlin["hour"], json!(13));
    assert_eq!(berlin["local"], json!("2024-01-15T08:00:00.000Z"));
}

#[tokio::test(flavor = "current_thread")]
async fn override_survives_navigation_and_clears_with_empty_id() {
    unsafe { std::env::set_var("TZ", "Europe/Berlin") };
    let mut ctx = CdpContext::new();
    let session = open(&mut ctx).await;
    ok(&mut ctx, "Emulation.setTimezoneOverride", json!({"timezoneId": "Asia/Tokyo"}), Some(&session)).await;
    assert_eq!(probe(&mut ctx, &session).await["winter"], json!(-540));

    ok(&mut ctx, "Page.navigate", json!({"url": "data:text/html,<p>next</p>"}), Some(&session)).await;
    let after = probe(&mut ctx, &session).await;
    assert_eq!(after["winter"], json!(-540));
    assert_eq!(after["zone"], json!("Asia/Tokyo"));

    ok(&mut ctx, "Emulation.setTimezoneOverride", json!({"timezoneId": ""}), Some(&session)).await;
    let cleared = probe(&mut ctx, &session).await;
    assert_eq!(cleared["winter"], json!(-60));
    assert_eq!(cleared["zone"], json!("Europe/Berlin"));
}

#[tokio::test(flavor = "current_thread")]
async fn date_setters_and_constructor_use_the_override_zone() {
    let mut ctx = CdpContext::new();
    let session = open(&mut ctx).await;
    ok(&mut ctx, "Emulation.setTimezoneOverride", json!({"timezoneId": "America/New_York"}), Some(&session)).await;
    let value = eval(
        &mut ctx,
        &session,
        "(function(){ const d = new Date('2024-07-04T12:00:00Z'); d.setHours(0, 30); \
         const e = new Date(Date.UTC(2024, 2, 9, 12)); e.setDate(e.getDate() + 1); \
         return [d.toISOString(), e.toISOString(), d instanceof Date, Date.name, typeof Date.now(), \
                 Object.prototype.toString.call(d), String(Date).includes('[native code]')].join('|'); })()",
    )
    .await;
    // Jul 4 00:30 EDT is 04:30Z. Mar 9 07:00 EST + 1 day crosses the DST jump on Mar 10, 07:00 EDT = 11:00Z.
    assert_eq!(value, json!("2024-07-04T04:30:00.000Z|2024-03-10T11:00:00.000Z|true|Date|number|[object Date]|true"));
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_zone_is_rejected_and_leaves_the_page_unchanged() {
    unsafe { std::env::set_var("TZ", "Europe/Berlin") };
    let mut ctx = CdpContext::new();
    let session = open(&mut ctx).await;
    for bad in ["Not/AZone", "Mars/Olympus", "GMT+99"] {
        let resp = send(&mut ctx, "Emulation.setTimezoneOverride", json!({"timezoneId": bad}), Some(&session)).await;
        let error = resp.error.unwrap_or_else(|| panic!("{bad} must be rejected"));
        assert!(error.message.contains("Invalid timezone id"), "{}", error.message);
    }
    let missing = send(&mut ctx, "Emulation.setTimezoneOverride", json!({}), Some(&session)).await;
    assert!(missing.error.is_some(), "timezoneId is required");
    assert_eq!(probe(&mut ctx, &session).await["zone"], json!("Europe/Berlin"));
}

use obscura_js::runtime::ObscuraJsRuntime;
use serde_json::json;

#[tokio::test]
async fn service_worker_ready_stays_pending_without_an_active_registration() {
    let mut rt = ObscuraJsRuntime::new();
    rt.set_dom(obscura_dom::parse_html("<body></body>"));
    rt.run_page_init();
    rt.evaluate(r#"(() => {
        globalThis.state = 'pending';
        navigator.serviceWorker.ready.then(registration => {
            state = 'resolved:' + typeof registration;
            registration.unregister();
        }, () => { state = 'rejected'; });
    })()"#).unwrap();
    rt.run_event_loop_bounded(30).await.unwrap();
    assert_eq!(rt.evaluate(r#"[state, navigator.serviceWorker.ready === navigator.serviceWorker.ready,
        navigator.serviceWorker.controller]"#).unwrap(), json!(["pending", true, null]));
}

async fn run(rt: &mut ObscuraJsRuntime, script: &str) -> serde_json::Value {
    rt.evaluate(script).unwrap();
    rt.run_event_loop_bounded(30).await.unwrap();
    rt.evaluate("globalThis.out").unwrap()
}

fn runtime_at(url: &str) -> ObscuraJsRuntime {
    let mut rt = ObscuraJsRuntime::new();
    rt.set_dom(obscura_dom::parse_html("<body></body>"));
    rt.set_url(url);
    rt.run_page_init();
    rt
}

#[tokio::test]
async fn register_resolves_a_registration_with_scope_and_idle_workers() {
    let mut rt = runtime_at("https://example.test/app/index.html");
    let out = run(&mut rt, r#"(() => {
        globalThis.out = 'pending';
        navigator.serviceWorker.register('/sw.js').then(r => {
            out = [r.scope, r.installing, r.waiting, r.active, typeof r.update,
                typeof r.unregister, typeof r.addEventListener, r.updateViaCache,
                r instanceof ServiceWorkerRegistration];
        }, e => { out = 'rejected:' + e; });
    })()"#).await;
    assert_eq!(out, json!(["https://example.test/", null, null, null, "function", "function", "function", "imports", true]));
}

#[tokio::test]
async fn register_honours_scope_option_and_rejects_cross_origin_scripts() {
    let mut rt = runtime_at("https://example.test/app/index.html");
    let out = run(&mut rt, r#"(() => {
        globalThis.out = [];
        navigator.serviceWorker.register('/app/sw.js', { scope: '/app/' }).then(r => out.push(r.scope));
        navigator.serviceWorker.register('https://other.test/sw.js').then(
            () => out.push('resolved'), e => out.push(e.name));
        navigator.serviceWorker.register('http://[bad').then(
            () => out.push('resolved'), e => out.push(e.name));
    })()"#).await;
    let mut seen: Vec<String> = serde_json::from_value(out).unwrap();
    seen.sort();
    assert_eq!(seen, ["SecurityError", "TypeError", "https://example.test/app/"]);
}

#[tokio::test]
async fn registrations_are_listed_and_unregister_removes_them() {
    let mut rt = runtime_at("https://example.test/app/index.html");
    let out = run(&mut rt, r#"(() => {
        globalThis.out = null;
        (async () => {
            const sw = navigator.serviceWorker;
            const before = (await sw.getRegistrations()).length;
            const reg = await sw.register('/sw.js');
            const listed = (await sw.getRegistrations()).map(r => r.scope);
            const found = await sw.getRegistration();
            const same = found === reg;
            const missing = await sw.getRegistration('https://other.test/');
            const updated = (await reg.update()) === reg;
            const removed = await reg.unregister();
            const after = (await sw.getRegistrations()).length;
            out = [before, listed, same, missing === undefined, updated, removed, after];
        })().catch(e => { out = 'err:' + e; });
    })()"#).await;
    assert_eq!(out, json!([0, ["https://example.test/"], true, true, true, true, 0]));
}

#[tokio::test]
async fn ready_stays_pending_after_register_because_no_worker_activates() {
    let mut rt = runtime_at("https://example.test/");
    let out = run(&mut rt, r#"(() => {
        globalThis.out = 'pending';
        navigator.serviceWorker.register('/sw.js');
        navigator.serviceWorker.ready.then(() => { out = 'resolved'; });
    })()"#).await;
    assert_eq!(out, json!("pending"));
}

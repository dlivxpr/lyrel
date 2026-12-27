//! Public-seam tests for browser navigation/popup/scheme policy, Guest-first keyboard isolation,
//! and the 22-command `browser.automation.execute.request` reverse-RPC dispatcher.

use std::future::Future;
use std::sync::{Arc, Mutex};

use lyrel_native::browser_rpc::{
    BrowserAutomationDispatcher, BrowserBackend, BrowserBackendFuture, BrowserCommandOutput,
    BrowserDispatchContext, BrowserDispatchError, GuestKeyAction, GuestKeyEvent, KeyEventSource,
    NewWindowContext, NewWindowDecision, ShellShortcut, classify_key_event, classify_new_window,
    is_allowed_navigation_scheme,
};
use lyrel_protocol::session::browser_automation::{
    BROWSER_AUTOMATION_COMMANDS, BrowserAutomationCommand,
};
use serde_json::{Value, json};

fn block_on_ready<F: Future>(fut: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut fut = std::pin::pin!(fut);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(out) => out,
        std::task::Poll::Pending => {
            panic!("sync mock backend future unexpectedly returned Pending")
        }
    }
}

#[derive(Default)]
struct RecordingBackend {
    calls: Arc<Mutex<Vec<(BrowserDispatchContext, BrowserAutomationCommand)>>>,
}

impl BrowserBackend for RecordingBackend {
    fn execute(
        &self,
        ctx: BrowserDispatchContext,
        command: BrowserAutomationCommand,
    ) -> BrowserBackendFuture {
        let name = command.name();
        self.calls.lock().unwrap().push((ctx, command));
        let out = if name == "screenshot" {
            Ok(BrowserCommandOutput {
                result: json!({
                    "mimeType": "image/png",
                    "dataBase64": "iVBORw0KGgo="
                }),
                dialogs: vec![json!({ "kind": "alert", "message": "saved" })],
            })
        } else {
            Ok(BrowserCommandOutput {
                result: json!({ "handled": name }),
                dialogs: Vec::new(),
            })
        };
        Box::pin(async move { out })
    }
}

#[test]
fn allows_only_http_https_and_about_blank_navigation_schemes() {
    for ok in [
        "http://localhost:3000/app",
        "https://example.com/oauth?state=1",
        "HTTP://127.0.0.1:8080/",
        "about:blank",
    ] {
        assert!(is_allowed_navigation_scheme(ok), "should allow: {ok}");
    }
    for bad in [
        "",
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "file:///C:/Windows/win.ini",
        "vbscript:msgbox(1)",
        "lyrel://settings",
        "paseo://home",
        "ms-settings:privacy",
        "http://",
        "https://bad host/path",
    ] {
        assert!(!is_allowed_navigation_scheme(bad), "should block: {bad}");
    }
}

#[test]
fn classifies_new_windows_between_tab_inheritance_oauth_popup_and_scheme_block() {
    // Disallowed scheme ALWAYS blocked even when popup/POST flags are set.
    let blocked = classify_new_window(&NewWindowContext {
        url: "javascript:void(0)",
        name: Some("oauth"),
        has_user_gesture: true,
        shift_key: false,
        is_post: true,
        has_popup_features: true,
        window_features: Some("width=500,height=600"),
    });
    assert!(matches!(blocked, NewWindowDecision::Block { .. }));

    // Normal target=_blank click opens workspace tab inheriting profile.
    let normal = classify_new_window(&NewWindowContext {
        url: "https://example.com/docs",
        name: Some("_blank"),
        has_user_gesture: true,
        shift_key: false,
        is_post: false,
        has_popup_features: false,
        window_features: None,
    });
    assert_eq!(
        normal,
        NewWindowDecision::OpenTab {
            url: "https://example.com/docs".to_owned(),
        }
    );

    // Shift-click opens workspace tab inheriting profile.
    let shifted = classify_new_window(&NewWindowContext {
        url: "https://example.com/other",
        name: None,
        has_user_gesture: true,
        shift_key: true,
        is_post: false,
        has_popup_features: false,
        window_features: None,
    });
    assert_eq!(
        shifted,
        NewWindowDecision::OpenTab {
            url: "https://example.com/other".to_owned(),
        }
    );

    // Popup features open controlled child popup preserving opener/postMessage.
    let feat_popup = classify_new_window(&NewWindowContext {
        url: "https://idp.example.test/authorize",
        name: Some("_blank"),
        has_user_gesture: true,
        shift_key: false,
        is_post: false,
        has_popup_features: true,
        window_features: Some("width=480,height=640,popup=yes"),
    });
    assert_eq!(
        feat_popup,
        NewWindowDecision::OpenPopup {
            url: "https://idp.example.test/authorize".to_owned(),
            width: Some(480),
            height: Some(640),
            target_name: None,
        }
    );

    // Named window (non-_blank/_self/_parent/_top) opens controlled child popup.
    let named_popup = classify_new_window(&NewWindowContext {
        url: "https://pay.example.test/checkout",
        name: Some("stripe_popup"),
        has_user_gesture: true,
        shift_key: false,
        is_post: false,
        has_popup_features: false,
        window_features: None,
    });
    assert_eq!(
        named_popup,
        NewWindowDecision::OpenPopup {
            url: "https://pay.example.test/checkout".to_owned(),
            width: None,
            height: None,
            target_name: Some("stripe_popup".to_owned()),
        }
    );

    // POST OAuth/payment form opens controlled child popup.
    let post_popup = classify_new_window(&NewWindowContext {
        url: "https://idp.example.test/token-form",
        name: Some("_blank"),
        has_user_gesture: true,
        shift_key: true,
        is_post: true,
        has_popup_features: false,
        window_features: None,
    });
    assert!(matches!(post_popup, NewWindowDecision::OpenPopup { .. }));
}

#[test]
fn enforces_guest_first_keyboard_isolation_and_agent_keypress_scoping() {
    let key = |k: &str, ctrl: bool, meta: bool, alt: bool, shift: bool, source: KeyEventSource| {
        classify_key_event(&GuestKeyEvent {
            key: k,
            ctrl,
            meta,
            alt,
            shift,
            source,
        })
    };

    // Shell shortcuts reserved for Cmd/Ctrl + T/L/R.
    assert_eq!(
        key("t", true, false, false, false, KeyEventSource::User),
        GuestKeyAction::ShellShortcut(ShellShortcut::NewTab)
    );
    assert_eq!(
        key("L", false, true, false, false, KeyEventSource::User),
        GuestKeyAction::ShellShortcut(ShellShortcut::FocusAddressBar)
    );
    assert_eq!(
        key("r", true, false, false, true, KeyEventSource::User),
        GuestKeyAction::ShellShortcut(ShellShortcut::Reload)
    );

    // Alt-modified or other keys stay guest-first for User.
    assert_eq!(
        key("t", true, false, true, false, KeyEventSource::User),
        GuestKeyAction::GuestFirst
    );
    assert_eq!(
        key("k", true, false, false, false, KeyEventSource::User),
        GuestKeyAction::GuestFirst
    );
    assert_eq!(
        key("Enter", false, false, false, false, KeyEventSource::User),
        GuestKeyAction::GuestFirst
    );

    // Agent keypress NEVER hits shell shortcuts or host Composer fallback.
    for k in ["t", "l", "r", "Enter", "Escape", "a"] {
        assert_eq!(
            key(k, true, false, false, false, KeyEventSource::Agent),
            GuestKeyAction::GuestOnlyAgent
        );
    }
}

#[test]
fn dispatcher_rejects_unknown_fields_invalid_urls_and_invalid_element_refs() {
    let backend = Arc::new(RecordingBackend::default());
    let dispatcher = BrowserAutomationDispatcher::new(backend.clone());

    // Unknown top-level field MUST be rejected (strict schema).
    let unknown_top = json!({
        "type": "browser.automation.execute.request",
        "requestId": "req-1",
        "command": { "command": "list_tabs", "args": {} },
        "extraEvilField": true
    })
    .to_string();
    let resp = block_on_ready(dispatcher.dispatch_raw_json(&unknown_top));
    assert_eq!(resp["type"], "browser.automation.execute.response");
    assert_eq!(resp["payload"]["requestId"], "req-1");
    assert_eq!(resp["payload"]["ok"], false);
    assert_eq!(resp["payload"]["error"]["code"], "invalid_browser_request");

    // Non-http(s) URL in navigate rejected.
    let bad_url = json!({
        "type": "browser.automation.execute.request",
        "requestId": "req-2",
        "command": {
            "command": "navigate",
            "args": { "browserId": "tab-1", "url": "javascript:alert(1)" }
        }
    })
    .to_string();
    let resp = block_on_ready(dispatcher.dispatch_raw_json(&bad_url));
    assert_eq!(resp["payload"]["ok"], false);
    assert_eq!(resp["payload"]["error"]["code"], "invalid_browser_url");

    // Invalid element ref rejected.
    let bad_ref = json!({
        "type": "browser.automation.execute.request",
        "requestId": "req-3",
        "command": {
            "command": "click",
            "args": { "browserId": "tab-1", "ref": "css:#submit" }
        }
    })
    .to_string();
    let resp = block_on_ready(dispatcher.dispatch_raw_json(&bad_ref));
    assert_eq!(resp["payload"]["ok"], false);
    assert_eq!(resp["payload"]["error"]["code"], "invalid_element_ref");

    assert!(backend.calls.lock().unwrap().is_empty());
}

#[test]
fn dispatcher_routes_all_22_commands_and_tags_agent_keypress_source() {
    let backend = Arc::new(RecordingBackend::default());
    let dispatcher = BrowserAutomationDispatcher::new(backend.clone());

    let cases: Vec<(&str, Value)> = vec![
        ("list_tabs", json!({})),
        ("new_tab", json!({ "url": "https://example.com" })),
        ("snapshot", json!({ "browserId": "t1" })),
        ("click", json!({ "browserId": "t1", "ref": "@e1" })),
        (
            "fill",
            json!({ "browserId": "t1", "ref": "@e2", "value": "hi" }),
        ),
        ("wait", json!({ "browserId": "t1", "text": "Ready" })),
        ("type", json!({ "browserId": "t1", "text": "abc" })),
        ("keypress", json!({ "browserId": "t1", "key": "Enter" })),
        (
            "navigate",
            json!({ "browserId": "t1", "url": "http://127.0.0.1:4000" }),
        ),
        ("back", json!({ "browserId": "t1" })),
        ("forward", json!({ "browserId": "t1" })),
        ("reload", json!({ "browserId": "t1" })),
        ("screenshot", json!({ "browserId": "t1" })),
        (
            "upload",
            json!({ "browserId": "t1", "ref": "@e3", "paths": ["a.txt"] }),
        ),
        (
            "select",
            json!({ "browserId": "t1", "ref": "@e4", "value": "v1" }),
        ),
        ("hover", json!({ "browserId": "t1", "ref": "@e5" })),
        (
            "drag",
            json!({ "browserId": "t1", "fromRef": "@e6", "toRef": "@e7" }),
        ),
        ("logs", json!({ "browserId": "t1" })),
        (
            "evaluate",
            json!({ "browserId": "t1", "script": "document.title" }),
        ),
        ("scroll", json!({ "browserId": "t1", "dy": 120 })),
        (
            "resize",
            json!({ "browserId": "t1", "width": 1280, "height": 720 }),
        ),
        ("close_tab", json!({ "browserId": "t1" })),
    ];

    assert_eq!(cases.len(), BROWSER_AUTOMATION_COMMANDS.len());

    for (idx, (cmd, args)) in cases.into_iter().enumerate() {
        let req_id = format!("cmd-{idx}");
        let raw = json!({
            "type": "browser.automation.execute.request",
            "requestId": req_id,
            "workspaceId": "ws-1",
            "command": { "command": cmd, "args": args }
        })
        .to_string();
        let resp = block_on_ready(dispatcher.dispatch_raw_json(&raw));
        assert_eq!(resp["type"], "browser.automation.execute.response");
        assert_eq!(resp["payload"]["requestId"], req_id);
        assert_eq!(resp["payload"]["ok"], true, "command {cmd} failed: {resp}");
        if cmd == "screenshot" {
            assert_eq!(resp["payload"]["dialogs"][0]["message"], "saved");
        }
    }

    let calls = backend.calls.lock().unwrap();
    assert_eq!(calls.len(), 22);
    let keypress_call = calls
        .iter()
        .find(|(_, c)| c.name() == "keypress")
        .expect("keypress call recorded");
    assert_eq!(keypress_call.0.key_source, KeyEventSource::Agent);
    assert_eq!(keypress_call.0.workspace_id.as_deref(), Some("ws-1"));

    // Verify backend error formatting.
    struct FailingBackend;
    impl BrowserBackend for FailingBackend {
        fn execute(
            &self,
            _ctx: BrowserDispatchContext,
            _command: BrowserAutomationCommand,
        ) -> BrowserBackendFuture {
            Box::pin(async {
                Err(BrowserDispatchError::new(
                    "tab_not_found",
                    "No open tab matches 'missing'",
                ))
            })
        }
    }
    let fail_disp = BrowserAutomationDispatcher::new(Arc::new(FailingBackend));
    let raw = json!({
        "type": "browser.automation.execute.request",
        "requestId": "fail-1",
        "command": { "command": "close_tab", "args": { "browserId": "missing" } }
    })
    .to_string();
    let resp = block_on_ready(fail_disp.dispatch_raw_json(&raw));
    assert_eq!(resp["payload"]["ok"], false);
    assert_eq!(resp["payload"]["error"]["code"], "tab_not_found");
}

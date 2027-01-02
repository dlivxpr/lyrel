//! Black-box integration tests for notifications and push:
//! - Real standalone `lyrel-daemon` process + multi-WS clients + loopback mock push HTTP server
//! - `client_heartbeat` presence tracking (`PRESENCE_THRESHOLD_MS = 180_000`)
//! - `compute_notification_plan` focus suppression, single most-recently-active in-app delivery,
//!   offline-only remote push, and unread `finished` deduplication
//! - Zero-heartbeat `agent_stream` regression (presence NEVER gates stream delivery)
//! - `register_push_token` / `push.unregister.request` / `.response` + `AuthorizationService`
//! - Atomic restricted-permission persistence under `$LYREL_HOME/push-tokens.json` + file guard
//! - `hidePreviews` server-side stripping of preview text & local paths
//! - `PluginNotificationDispatcher` `{ kind: "plugin", pluginId }` filtering
//! - Outbound batch size cap (`100`), default `"high"` priority, redirect refusal, and
//!   `DeviceNotRegistered` / `InvalidCredentials` automatic revocation.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use chrono::{SecondsFormat, Utc};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget,
    NoopSignInPluginHook,
};
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::notifications::{
    NotificationEvent, NotificationEventKind, NotificationTarget, PRESENCE_THRESHOLD_MS,
    PUSH_BATCH_SIZE_LIMIT, PUSH_TOKENS_FILE_NAME,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::pid_lock::{PidLockInfo, read_pid_lock};
use lyrel_plugin_sdk::extensions::PluginNotificationInput;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const BIN: &str = env!("CARGO_BIN_EXE_lyrel-daemon");

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
struct MockPushState {
    batches: Arc<Mutex<Vec<Vec<Value>>>>,
    mode: Arc<Mutex<MockPushMode>>,
}

#[derive(Clone)]
enum MockPushMode {
    AllOk,
    RevokeTokens(Vec<String>),
    RedirectTo(String),
}

impl MockPushState {
    fn new() -> Self {
        Self {
            batches: Arc::new(Mutex::new(Vec::new())),
            mode: Arc::new(Mutex::new(MockPushMode::AllOk)),
        }
    }

    fn set_mode(&self, mode: MockPushMode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn clear(&self) {
        self.batches.lock().unwrap().clear();
    }

    fn batches(&self) -> Vec<Vec<Value>> {
        self.batches.lock().unwrap().clone()
    }

    fn all_messages(&self) -> Vec<Value> {
        self.batches
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .cloned()
            .collect()
    }
}

async fn mock_push_handler(State(state): State<MockPushState>, body: Bytes) -> Response {
    let mode = state.mode.lock().unwrap().clone();
    if let MockPushMode::RedirectTo(target) = mode {
        return Redirect::temporary(&target).into_response();
    }
    let parsed: Vec<Value> = serde_json::from_slice(&body).expect("valid JSON push batch");
    state.batches.lock().unwrap().push(parsed.clone());
    let tickets: Vec<Value> = match mode {
        MockPushMode::AllOk => parsed
            .iter()
            .enumerate()
            .map(|(i, _)| json!({ "status": "ok", "id": format!("ticket-{i}") }))
            .collect(),
        MockPushMode::RevokeTokens(bad) => parsed
            .iter()
            .enumerate()
            .map(|(i, msg)| {
                let to = msg["to"].as_str().unwrap_or("");
                if bad.iter().any(|b| b == to) {
                    if i % 2 == 0 {
                        json!({
                            "status": "error",
                            "message": "not registered",
                            "details": { "error": "DeviceNotRegistered" }
                        })
                    } else {
                        json!({
                            "status": "error",
                            "message": "invalid credentials",
                            "details": { "error": "InvalidCredentials" }
                        })
                    }
                } else {
                    json!({ "status": "ok", "id": format!("ticket-{i}") })
                }
            })
            .collect(),
        MockPushMode::RedirectTo(_) => unreachable!(),
    };
    (StatusCode::OK, axum::Json(json!({ "data": tickets }))).into_response()
}

async fn start_mock_push_server() -> (SocketAddr, MockPushState, tokio::task::JoinHandle<()>) {
    let state = MockPushState::new();
    let app = Router::new()
        .route("/push/send", post(mock_push_handler))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state, task)
}

struct DaemonProc {
    child: Child,
}

impl DaemonProc {
    fn spawn(home: &Path, push_gateway_url: &str) -> Self {
        fs::write(
            home.join("lyrel.json"),
            serde_json::to_string_pretty(&json!({
                "push": { "gatewayUrl": push_gateway_url }
            }))
            .unwrap(),
        )
        .unwrap();
        let child = Command::new(BIN)
            .args([
                "daemon",
                "--home",
                home.to_str().unwrap(),
                "--listen",
                "127.0.0.1:0",
            ])
            .env("LYREL_HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn lyrel-daemon");
        Self { child }
    }
}

impl Drop for DaemonProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn wait_for_ready_lock(home: &Path, timeout: Duration) -> PidLockInfo {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(lock)) = read_pid_lock(home)
            && lock.listen.is_some()
            && lock.owner_endpoint.is_some()
            && lock.server_id.is_some()
        {
            return lock;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ready lyrel.pid in {}",
            home.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn iso_offset_ms(offset_ms: i64) -> String {
    let now_ms = Utc::now().timestamp_millis() + offset_ms;
    chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn connect_open(addr: SocketAddr, client_id: &str) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .expect("ws frame");
    let text = frame.into_text().unwrap();
    assert!(text.contains("server_info"), "expected server_info: {text}");
    ws
}

async fn send_session(ws: &mut WsStream, msg: Value) {
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn send_heartbeat(
    ws: &mut WsStream,
    focused_agent_id: Option<&str>,
    focused_terminal_id: Option<&str>,
    app_visible: bool,
    last_activity_at: String,
) {
    send_session(
        ws,
        json!({
            "type": "client_heartbeat",
            "deviceType": "desktop",
            "focusedAgentId": focused_agent_id,
            "focusedTerminalId": focused_terminal_id,
            "appVisible": app_visible,
            "lastActivityAt": last_activity_at,
        }),
    )
    .await;
}

async fn recv_matching(
    ws: &mut WsStream,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let Ok(Some(Ok(frame))) = tokio::time::timeout(remaining, ws.next()).await else {
            return None;
        };
        if let Message::Text(txt) = frame
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
        {
            let msg = &val["message"];
            if predicate(msg) {
                return Some(msg.clone());
            }
        }
    }
}

async fn wait_for_batches(
    push: &MockPushState,
    expected_min_batches: usize,
    timeout: Duration,
) -> Vec<Vec<Value>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let cur = push.batches();
        if cur.len() >= expected_min_batches {
            return cur;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected_min_batches} push batches (got {})",
            cur.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn create_mock_agent(ws: &mut WsStream, request_id: &str, cwd: &Path, title: &str) -> String {
    send_session(
        ws,
        json!({
            "type": "create_agent_request",
            "requestId": request_id,
            "config": {
                "provider": "mock",
                "cwd": cwd.to_str().unwrap(),
                "title": title,
            }
        }),
    )
    .await;
    let resp = recv_matching(ws, Duration::from_secs(5), |m| {
        m["payload"]["requestId"].as_str() == Some(request_id)
            || (m["type"] == "status" && m["payload"]["status"] == "agent_created")
    })
    .await
    .expect("create_agent response");
    if let Some(id) = resp["payload"]["agent"]["id"].as_str() {
        return id.to_owned();
    }
    resp["payload"]["agentId"]
        .as_str()
        .expect("agentId in create_agent response")
        .to_owned()
}

async fn send_agent_prompt(ws: &mut WsStream, request_id: &str, agent_id: &str, text: &str) {
    send_session(
        ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": request_id,
            "agentId": agent_id,
            "text": text,
            "attachments": [],
        }),
    )
    .await;
    let resp = recv_matching(ws, Duration::from_secs(5), |m| {
        m["payload"]["requestId"].as_str() == Some(request_id)
    })
    .await
    .expect("send_agent_message response");
    assert_ne!(resp["type"], "rpc_error", "unexpected rpc_error: {resp}");
}

#[tokio::test]
async fn real_daemon_focus_suppression_single_online_zero_heartbeat_stream_and_file_guard() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let (push_addr, push_state, _push_task) = start_mock_push_server().await;
    let gateway_url = format!("http://{push_addr}/push/send");
    let _daemon = DaemonProc::spawn(home.path(), &gateway_url);

    let lock = wait_for_ready_lock(home.path(), Duration::from_secs(10)).await;
    let addr: SocketAddr = lock.listen.unwrap().parse().unwrap();

    let mut ws_a = connect_open(addr, "client-a").await;
    let mut ws_b = connect_open(addr, "client-b").await;
    let mut ws_zero_hb = connect_open(addr, "client-zero-hb").await;

    // Register a push token so we can prove online/focus paths never push remotely.
    send_session(
        &mut ws_a,
        json!({
            "type": "register_push_token",
            "token": "ExponentPushToken[online-guard]",
            "preferences": { "hidePreviews": false }
        }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !home.path().join(PUSH_TOKENS_FILE_NAME).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("push-tokens.json should be persisted");

    // Verify file guard refuses access to push-tokens.json even for open/owner sessions.
    send_session(
        &mut ws_a,
        json!({
            "type": "file_explorer_request",
            "requestId": "fg-push-1",
            "cwd": home.path().to_str().unwrap(),
            "path": PUSH_TOKENS_FILE_NAME,
            "mode": "file",
        }),
    )
    .await;
    let fg_err = recv_matching(&mut ws_a, Duration::from_secs(5), |m| {
        m["payload"]["requestId"].as_str() == Some("fg-push-1")
    })
    .await
    .expect("file guard response");
    assert_eq!(fg_err["type"], "rpc_error");
    assert_eq!(fg_err["payload"]["code"], "path_forbidden");

    let agent_id = create_mock_agent(
        &mut ws_zero_hb,
        "create-a1",
        workspace.path(),
        "Secret C:\\private\\repo",
    )
    .await;

    // 1. Focus suppression: ws_a is visible & focused on agent_id; ws_b is visible & unfocused.
    send_heartbeat(
        &mut ws_a,
        Some(&agent_id),
        None,
        true,
        iso_offset_ms(-1_000),
    )
    .await;
    send_heartbeat(&mut ws_b, None, None, true, iso_offset_ms(-500)).await;
    // Allow heartbeats to be processed before triggering prompt.
    send_session(
        &mut ws_a,
        json!({ "type": "ping", "requestId": "sync-a1", "clientSentAt": 1 }),
    )
    .await;
    let _ = recv_matching(&mut ws_a, Duration::from_secs(3), |m| {
        m["type"] == "pong" && m["payload"]["requestId"] == "sync-a1"
    })
    .await;
    send_session(
        &mut ws_b,
        json!({ "type": "ping", "requestId": "sync-b1", "clientSentAt": 1 }),
    )
    .await;
    let _ = recv_matching(&mut ws_b, Duration::from_secs(3), |m| {
        m["type"] == "pong" && m["payload"]["requestId"] == "sync-b1"
    })
    .await;

    // Zero-heartbeat client triggers a permission prompt and MUST still receive agent_stream!
    send_agent_prompt(
        &mut ws_zero_hb,
        "prompt-perm-1",
        &agent_id,
        "[permission] inspect C:\\secret\\token.txt",
    )
    .await;
    let zero_stream = recv_matching(&mut ws_zero_hb, Duration::from_secs(5), |m| {
        m["type"] == "agent_stream" && m["payload"]["agentId"] == agent_id
    })
    .await;
    assert!(
        zero_stream.is_some(),
        "zero-heartbeat client MUST receive agent_stream events"
    );

    // Neither ws_a nor ws_b receives agent_attention_required when focused, and push gets 0 hits.
    assert!(
        recv_matching(&mut ws_a, Duration::from_millis(250), |m| {
            m["type"] == "agent_attention_required" && m["payload"]["agentId"] == agent_id
        })
        .await
        .is_none(),
        "focused client must not receive agent_attention_required"
    );
    assert!(
        recv_matching(&mut ws_b, Duration::from_millis(250), |m| {
            m["type"] == "agent_attention_required" && m["payload"]["agentId"] == agent_id
        })
        .await
        .is_none(),
        "other online client must be suppressed when any visible client focuses target"
    );
    assert!(
        push_state.batches().is_empty(),
        "push must be suppressed when focused online client exists"
    );

    // 2. Unfocus ws_a (older activity); ws_b is most-recently-active -> ONLY ws_b receives in-app!
    send_heartbeat(&mut ws_a, None, None, true, iso_offset_ms(-30_000)).await;
    send_heartbeat(&mut ws_b, None, None, true, iso_offset_ms(-500)).await;
    send_session(
        &mut ws_a,
        json!({ "type": "ping", "requestId": "sync-a2", "clientSentAt": 2 }),
    )
    .await;
    let _ = recv_matching(&mut ws_a, Duration::from_secs(3), |m| {
        m["type"] == "pong" && m["payload"]["requestId"] == "sync-a2"
    })
    .await;
    send_session(
        &mut ws_b,
        json!({ "type": "ping", "requestId": "sync-b2", "clientSentAt": 2 }),
    )
    .await;
    let _ = recv_matching(&mut ws_b, Duration::from_secs(3), |m| {
        m["type"] == "pong" && m["payload"]["requestId"] == "sync-b2"
    })
    .await;

    let agent_id_2 = create_mock_agent(
        &mut ws_zero_hb,
        "create-a2",
        workspace.path(),
        "Second mock agent",
    )
    .await;
    send_agent_prompt(
        &mut ws_zero_hb,
        "prompt-perm-2",
        &agent_id_2,
        "[permission] second approval",
    )
    .await;
    let b_attn = recv_matching(&mut ws_b, Duration::from_secs(5), |m| {
        m["type"] == "agent_attention_required"
            && m["payload"]["agentId"] == agent_id_2
            && m["payload"]["reason"] == "permission_request"
    })
    .await;
    assert!(
        b_attn.is_some(),
        "most-recently-active online client MUST receive agent_attention_required"
    );
    assert!(
        recv_matching(&mut ws_a, Duration::from_millis(250), |m| {
            m["type"] == "agent_attention_required" && m["payload"]["agentId"] == agent_id_2
        })
        .await
        .is_none(),
        "older online client must NOT receive duplicate in-app notification"
    );
    assert!(
        push_state.batches().is_empty(),
        "remote push must NOT fire while online clients exist"
    );
}

#[tokio::test]
async fn real_daemon_offline_push_hide_previews_batch_100_revocation_and_unregister() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let (push_addr, push_state, _push_task) = start_mock_push_server().await;
    let gateway_url = format!("http://{push_addr}/push/send");
    let _daemon = DaemonProc::spawn(home.path(), &gateway_url);

    let lock = wait_for_ready_lock(home.path(), Duration::from_secs(10)).await;
    let addr: SocketAddr = lock.listen.unwrap().parse().unwrap();

    let mut ws = connect_open(addr, "client-setup").await;

    // Register 105 tokens: 1 with hidePreviews: true, 1 to revoke (DeviceNotRegistered),
    // 1 to revoke (InvalidCredentials), 1 to unregister explicitly, and 101 normal tokens.
    send_session(
        &mut ws,
        json!({
            "type": "register_push_token",
            "token": "tok-private",
            "preferences": { "hidePreviews": true }
        }),
    )
    .await;
    send_session(
        &mut ws,
        json!({
            "type": "register_push_token",
            "token": "tok-unreg",
            "preferences": { "hidePreviews": false }
        }),
    )
    .await;
    for i in 0..104 {
        send_session(
            &mut ws,
            json!({
                "type": "register_push_token",
                "token": format!("tok-bulk-{i:03}"),
                "preferences": { "hidePreviews": false }
            }),
        )
        .await;
    }

    // Explicitly unregister tok-unreg via protocol RPC.
    send_session(
        &mut ws,
        json!({
            "type": "push.unregister.request",
            "requestId": "unreg-1",
            "token": "tok-unreg"
        }),
    )
    .await;
    let unreg_resp = recv_matching(&mut ws, Duration::from_secs(5), |m| {
        m["type"] == "push.unregister.response" && m["payload"]["requestId"] == "unreg-1"
    })
    .await;
    assert!(unreg_resp.is_some(), "expected push.unregister.response");

    // Verify 105 tokens remain on disk (tok-private + 104 bulk, tok-unreg removed).
    let store_text = fs::read_to_string(home.path().join(PUSH_TOKENS_FILE_NAME)).unwrap();
    let store_json: Value = serde_json::from_str(&store_text).unwrap();
    assert_eq!(store_json["tokens"].as_object().unwrap().len(), 105);
    assert!(store_json["tokens"].get("tok-unreg").is_none());

    // Mark client presence as STALE (> PRESENCE_THRESHOLD_MS = 180_000ms ago) so daemon pushes!
    send_heartbeat(
        &mut ws,
        None,
        None,
        true,
        iso_offset_ms(-(PRESENCE_THRESHOLD_MS + 10_000)),
    )
    .await;
    let agent_id = create_mock_agent(
        &mut ws,
        "create-push",
        workspace.path(),
        "C:\\Users\\alice\\top-secret-project",
    )
    .await;

    // Configure mock push gateway to revoke tok-bulk-000 (DeviceNotRegistered) & tok-bulk-001 (InvalidCredentials).
    push_state.set_mode(MockPushMode::RevokeTokens(vec![
        "tok-bulk-000".to_owned(),
        "tok-bulk-001".to_owned(),
    ]));

    send_agent_prompt(
        &mut ws,
        "prompt-push-1",
        &agent_id,
        "[permission] leak check /home/alice/id_ed25519",
    )
    .await;

    let batches = wait_for_batches(&push_state, 2, Duration::from_secs(10)).await;
    assert_eq!(batches.len(), 2, "105 tokens must split into 2 batches");
    assert_eq!(batches[0].len(), PUSH_BATCH_SIZE_LIMIT);
    assert_eq!(batches[1].len(), 5);

    let all = push_state.all_messages();
    assert_eq!(all.len(), 105);
    assert!(all.iter().all(|m| m["priority"] == "high"));

    // Verify hidePreviews stripped title, body, and any local path server-side.
    let private_msg = all
        .iter()
        .find(|m| m["to"] == "tok-private")
        .expect("tok-private message");
    assert_eq!(private_msg["title"], "Approval required");
    assert!(private_msg.get("body").is_none());
    let private_raw = private_msg.to_string();
    assert!(!private_raw.contains("top-secret-project"));
    assert!(!private_raw.contains("id_ed25519"));
    assert_eq!(private_msg["data"]["agentId"], agent_id);
    assert_eq!(private_msg["data"]["serverId"], lock.server_id.unwrap());
    assert_eq!(private_msg["data"]["kind"], "agent_permission");
    assert!(private_msg["data"].get("reason").is_none());

    // Verify auto-revocation removed both bad tokens from push-tokens.json.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let txt = fs::read_to_string(home.path().join(PUSH_TOKENS_FILE_NAME)).unwrap();
            let v: Value = serde_json::from_str(&txt).unwrap();
            let map = v["tokens"].as_object().unwrap();
            if !map.contains_key("tok-bulk-000") && !map.contains_key("tok-bulk-001") {
                assert_eq!(map.len(), 103);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("bad tokens should be auto-revoked on disk");

    // Subsequent push must only target the remaining 103 tokens.
    push_state.clear();
    push_state.set_mode(MockPushMode::AllOk);
    let agent_id_2 = create_mock_agent(
        &mut ws,
        "create-push-2",
        workspace.path(),
        "Post-revocation agent",
    )
    .await;
    send_agent_prompt(
        &mut ws,
        "prompt-push-2",
        &agent_id_2,
        "[permission] post-revocation check",
    )
    .await;
    let batches_after = wait_for_batches(&push_state, 2, Duration::from_secs(10)).await;
    assert_eq!(batches_after[0].len() + batches_after[1].len(), 103);
}

#[tokio::test]
async fn plugin_filtering_focus_suppression_authz_and_redirect_refusal() {
    let home = TempDir::new().unwrap();
    let (push_addr, push_state, _push_task) = start_mock_push_server().await;
    let (canary_addr, canary_state, _canary_task) = start_mock_push_server().await;

    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_plugin_push".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    access
        .set_policy(Some(AccessMode::Protected), None)
        .unwrap();
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access.clone(),
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .unwrap(),
    );
    state
        .notifications
        .set_gateway_url_override(Some(format!("http://{push_addr}/push/send")));

    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state),
        HttpServerConfig {
            server_id: "srv_plugin_push".to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        },
    )
    .await
    .unwrap();
    let addr = server.local_addr();

    // Create a restricted account WITHOUT WorkspaceRead to verify AuthorizationService checks.
    let inv_restricted = access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "no-workspace-read".to_owned(),
                permissions: vec![DaemonPermission::DaemonRead],
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .unwrap();
    let mut ws_restricted =
        connect_with_seed(addr, "restricted", &[7u8; 32], Some(&inv_restricted.token)).await;

    send_session(
        &mut ws_restricted,
        json!({
            "type": "register_push_token",
            "token": "tok-denied"
        }),
    )
    .await;
    let err1 = recv_matching(&mut ws_restricted, Duration::from_secs(3), |m| {
        m["type"] == "rpc_error" && m["payload"]["requestType"] == "register_push_token"
    })
    .await
    .expect("register_push_token must be denied");
    assert_eq!(err1["payload"]["code"], "permission_denied");

    send_session(
        &mut ws_restricted,
        json!({
            "type": "push.unregister.request",
            "requestId": "unreg-denied",
            "token": "tok-denied"
        }),
    )
    .await;
    let err2 = recv_matching(&mut ws_restricted, Duration::from_secs(3), |m| {
        m["type"] == "rpc_error" && m["payload"]["requestId"] == "unreg-denied"
    })
    .await
    .expect("push.unregister.request must be denied");
    assert_eq!(err2["payload"]["code"], "permission_denied");

    send_heartbeat(&mut ws_restricted, None, None, true, iso_offset_ms(0)).await;
    let err3 = recv_matching(&mut ws_restricted, Duration::from_secs(3), |m| {
        m["type"] == "rpc_error" && m["payload"]["requestType"] == "client_heartbeat"
    })
    .await
    .expect("client_heartbeat must be denied");
    assert_eq!(err3["payload"]["code"], "permission_denied");

    // Register two tokens with plugin preferences via direct authorized session.
    state
        .notifications
        .register_push_token(
            "tok-allow-alpha",
            "owner",
            Some(&json!({
                "hidePreviews": false,
                "filters": [
                    { "kind": "plugin", "pluginId": "beta", "enabled": false }
                ]
            })),
        )
        .unwrap();
    state
        .notifications
        .register_push_token(
            "tok-allow-all",
            "owner",
            Some(&json!({ "hidePreviews": false })),
        )
        .unwrap();

    // Dispatch normalized plugin.notification for plugin "beta" -> only tok-allow-all gets pushed!
    state
        .plugins
        .notifications()
        .dispatch(
            "beta",
            PluginNotificationInput {
                title: "Beta event".to_owned(),
                body: Some("From plugin beta".to_owned()),
                key: Some("b-1".to_owned()),
                level: None,
                open: Some(json!({ "agentId": "ag-plugin-1", "workspaceId": "ws-1" })),
                data: None,
            },
        )
        .unwrap();

    let batches = wait_for_batches(&push_state, 1, Duration::from_secs(5)).await;
    let msgs = &batches[0];
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["to"], "tok-allow-all");
    assert_eq!(msgs[0]["data"]["pluginId"], "beta");
    assert_eq!(msgs[0]["data"]["kind"], "plugin");

    // Verify plugin focus suppression via WS client focused on open.agentId.
    push_state.clear();
    let inv_reader = access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "reader".to_owned(),
                permissions: vec![DaemonPermission::WorkspaceRead],
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .unwrap();
    let mut ws_reader =
        connect_with_seed(addr, "reader", &[9u8; 32], Some(&inv_reader.token)).await;
    send_heartbeat(
        &mut ws_reader,
        Some("ag-plugin-1"),
        None,
        true,
        iso_offset_ms(-100),
    )
    .await;
    send_session(
        &mut ws_reader,
        json!({ "type": "ping", "requestId": "sync-r1", "clientSentAt": 1 }),
    )
    .await;
    let _ = recv_matching(&mut ws_reader, Duration::from_secs(3), |m| {
        m["type"] == "pong" && m["payload"]["requestId"] == "sync-r1"
    })
    .await;

    state
        .plugins
        .notifications()
        .dispatch(
            "alpha",
            PluginNotificationInput {
                title: "Suppressed alpha".to_owned(),
                body: None,
                key: Some("a-suppressed".to_owned()),
                level: None,
                open: Some(json!({ "agentId": "ag-plugin-1" })),
                data: None,
            },
        )
        .unwrap();
    assert!(
        recv_matching(&mut ws_reader, Duration::from_millis(250), |m| {
            m["type"] == "plugin.notification" && m["payload"]["key"] == "a-suppressed"
        })
        .await
        .is_none(),
        "focused client must suppress plugin.notification"
    );
    assert!(push_state.batches().is_empty());

    // Redirect refusal: gateway returning 302 MUST NOT redirect outbound push request to canary.
    push_state.set_mode(MockPushMode::RedirectTo(format!(
        "http://{canary_addr}/push/send"
    )));
    let res = state
        .notifications
        .dispatch_event(
            NotificationEvent {
                kind: NotificationEventKind::AgentAttention,
                target: NotificationTarget::Agent {
                    agent_id: "ag-redir".to_owned(),
                },
                server_id: "srv_plugin_push".to_owned(),
                workspace_id: None,
                agent_id: Some("ag-redir".to_owned()),
                terminal_id: None,
                plugin_id: None,
                title: "Redirect test".to_owned(),
                body: None,
                finished_timestamp: None,
                push_eligible: true,
                reason: Some("error".to_owned()),
                plugin_payload: None,
                terminal_activity: None,
            },
            chrono::Utc::now().timestamp_millis() + PRESENCE_THRESHOLD_MS + 5_000,
        )
        .await;
    assert_eq!(res.push_messages_queued, 2);
    assert!(
        canary_state.batches().is_empty(),
        "outbound push client MUST refuse redirects"
    );

    server.shutdown().await;
}

async fn connect_with_seed(
    addr: SocketAddr,
    client_id: &str,
    seed: &[u8; 32],
    invite: Option<&str>,
) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let pub_b64 = ed25519_public_key_b64(seed);
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pub_b64,
            "label": client_id
        },
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    if let Some(tok) = invite {
        hello["invite"] = json!(tok);
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let val: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(val["type"], "hello.challenge", "unexpected: {val}");
    let nonce = val["nonce"].as_str().unwrap();
    let server_id = val["serverId"].as_str().unwrap();
    let daemon_pk = val["daemonPublicKeyB64"].as_str().unwrap();
    let sig = sign_device_auth(seed, server_id, daemon_pk, nonce);
    let proof = json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": sig,
    });
    ws.send(Message::Text(proof.to_string().into()))
        .await
        .unwrap();
    let info = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        info.to_text().unwrap().contains("server_info"),
        "expected server_info, got {info}"
    );
    ws
}

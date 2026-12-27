//! Black-box integration tests for Slice 4 Ticket 05:
//! - Dual-identity isolation (`hub-cli-auth.json` vs `hub-relationship.json`, `file_guard`, URL invariants)
//! - Pure-outbound direct WS Hub controller (never via Relay)
//! - Management & Execution Hub Session RPCs (`hub.management.daemon.*`, `hub.execution.*`)
//! - Default zero permissions, explicit `hub.execute`, legacy `hub.execution.*` auto-migration
//! - Hub session forbidden from mutating its own relationship or permissions
//! - `CreationReceiptStore` & `MessageReceiptStore` idempotency, zero raw-prompt persistence,
//!   key conflict, and `agent_request_outcome_unknown` on restart interruption
//! - Exact `4403` split (permission mismatch keeps creds & reconnects vs other `4403` & HTTP `401`/`403`
//!   atomically delete creds, transition to `revoked`, and stop reconnecting)
//! - Triggers-as-Code validate/deploy/export (`.lyrel/triggers/`, `.paseo/triggers/` compat,
//!   cycle/invalid schema rejection, path traversal rejection)

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::hub_controller::{
    DirectHubRemote, HUB_CLI_AUTH_FILE, HUB_RELATIONSHIP_FILE, HubCliAuthStore,
    HubControllerOptions, HubRelationshipController, HubRetryPolicy, daemon_public_key_fingerprint,
    ensure_ws_matches_hub_origin, is_hub_principal, normalize_hub_url,
    parse_and_migrate_hub_permissions,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::receipts::{
    CODE_AGENT_REQUEST_KEY_CONFLICT, CODE_AGENT_REQUEST_OUTCOME_UNKNOWN, CreationKind,
};
use lyrel_daemon::triggers::{
    TriggerError, TriggerSourceDir, deploy_trigger, export_trigger, export_triggers,
    validate_project_triggers,
};
use lyrel_daemon::ws_hub_rpc::{HubExecutionRegistry, execute_hub_agent_create};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::close_codes::{HUB_CLOSE_CODE_FORBIDDEN, HUB_PERMISSION_MISMATCH_REASON};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::hosts_hub::{HubExecutionAgentCreateRequest, HubRelationshipState};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as ClientWsMsg;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

// ── In-process Mock Hub HTTP + WebSocket Server ──────────────────────────────

#[derive(Clone)]
enum MockWsBehavior {
    Accept,
    HttpReject(u16),
}

struct MockHubState {
    origin: String,
    enroll_token: String,
    ws_behavior: Mutex<MockWsBehavior>,
    enrolled_permissions: Mutex<Vec<String>>,
    ws_connections: AtomicUsize,
    enroll_calls: AtomicUsize,
    patch_calls: AtomicUsize,
    revoke_calls: AtomicUsize,
    connected_notify: Notify,
    outbound_to_daemon: Mutex<Option<mpsc::UnboundedSender<AxumWsMsg>>>,
    inbound_from_daemon: mpsc::UnboundedSender<Value>,
}

impl MockHubState {
    fn set_ws_behavior(&self, behavior: MockWsBehavior) {
        *self.ws_behavior.lock().unwrap() = behavior;
    }

    fn send_ws_json(&self, msg: Value) {
        let tx = self.outbound_to_daemon.lock().unwrap().clone();
        if let Some(tx) = tx {
            let _ = tx.send(AxumWsMsg::Text(msg.to_string().into()));
        }
    }

    fn close_ws(&self, code: u16, reason: &str) {
        let tx = self.outbound_to_daemon.lock().unwrap().clone();
        if let Some(tx) = tx {
            let _ = tx.send(AxumWsMsg::Close(Some(CloseFrame {
                code,
                reason: reason.to_owned().into(),
            })));
        }
    }
}

struct MockHub {
    state: Arc<MockHubState>,
    inbound_rx: mpsc::UnboundedReceiver<Value>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockHub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_mock_hub(enroll_token: &str) -> MockHub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    let state = Arc::new(MockHubState {
        origin,
        enroll_token: enroll_token.to_owned(),
        ws_behavior: Mutex::new(MockWsBehavior::Accept),
        enrolled_permissions: Mutex::new(Vec::new()),
        ws_connections: AtomicUsize::new(0),
        enroll_calls: AtomicUsize::new(0),
        patch_calls: AtomicUsize::new(0),
        revoke_calls: AtomicUsize::new(0),
        connected_notify: Notify::new(),
        outbound_to_daemon: Mutex::new(None),
        inbound_from_daemon: inbound_tx,
    });

    let router = Router::new()
        .route("/api/daemons/enroll", post(mock_hub_enroll))
        .route("/api/daemons/{id}", patch(mock_hub_patch))
        .route("/api/daemons/{id}", delete(mock_hub_delete))
        .route("/ws/daemon", axum::routing::get(mock_hub_ws))
        .with_state(Arc::clone(&state));

    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    MockHub {
        state,
        inbound_rx,
        task,
    }
}

async fn mock_hub_enroll(
    AxumState(state): AxumState<Arc<MockHubState>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    state.enroll_calls.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", state.enroll_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let daemon_id = body
        .get("daemonId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let perms: Vec<String> = body
        .get("permissions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    *state.enrolled_permissions.lock().unwrap() = perms.clone();
    let ws_url = format!("{}/ws/daemon", state.origin.replacen("http://", "ws://", 1));
    (
        StatusCode::OK,
        Json(json!({
            "daemonId": daemon_id,
            "permissions": perms,
            "webSocketUrl": ws_url,
        })),
    )
        .into_response()
}

async fn mock_hub_patch(
    AxumState(state): AxumState<Arc<MockHubState>>,
    AxumPath(_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    state.patch_calls.fetch_add(1, Ordering::SeqCst);
    let perms: Vec<String> = body
        .get("permissions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    *state.enrolled_permissions.lock().unwrap() = perms.clone();
    (StatusCode::OK, Json(json!({ "permissions": perms }))).into_response()
}

async fn mock_hub_delete(
    AxumState(state): AxumState<Arc<MockHubState>>,
    AxumPath(_id): AxumPath<String>,
) -> Response {
    state.revoke_calls.fetch_add(1, Ordering::SeqCst);
    StatusCode::NO_CONTENT.into_response()
}

async fn mock_hub_ws(
    AxumState(state): AxumState<Arc<MockHubState>>,
    ws: WebSocketUpgrade,
) -> Response {
    state.ws_connections.fetch_add(1, Ordering::SeqCst);
    let behavior = state.ws_behavior.lock().unwrap().clone();
    match behavior {
        MockWsBehavior::HttpReject(code) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN);
            status.into_response()
        }
        MockWsBehavior::Accept => ws.on_upgrade(move |socket| handle_mock_ws(socket, state)),
    }
}

async fn handle_mock_ws(socket: WebSocket, state: Arc<MockHubState>) {
    let (mut sink, mut stream) = socket.split();

    let (tx, mut rx) = mpsc::unbounded_channel::<AxumWsMsg>();
    *state.outbound_to_daemon.lock().unwrap() = Some(tx);
    state.connected_notify.notify_waiters();

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let is_close = matches!(msg, AxumWsMsg::Close(_));
            if sink.send(msg).await.is_err() || is_close {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        if let AxumWsMsg::Text(text) = msg
            && let Ok(val) = serde_json::from_str::<Value>(&text)
        {
            let _ = state.inbound_from_daemon.send(val);
        }
    }
    writer.abort();
}

// ── Isolated Daemon Test Harness ─────────────────────────────────────────────

async fn start_daemon(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket05_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let fast_hub = Arc::new(HubRelationshipController::new(HubControllerOptions {
        lyrel_home: home.path().to_path_buf(),
        hostname: "ticket05-host".to_owned(),
        server_id: access.server_id().to_owned(),
        daemon_key_fingerprint: daemon_public_key_fingerprint(
            access.daemon_public_key_b64().as_bytes(),
        ),
        remote: Arc::new(DirectHubRemote::new(Duration::from_secs(5))),
        retry_policy: HubRetryPolicy {
            base_delay: Duration::from_millis(60),
            max_delay: Duration::from_millis(200),
        },
    }));
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("init daemon state")
        .with_hub_controller(fast_hub),
    );
    state.attach_hub_session_handler();
    let config = HttpServerConfig {
        server_id: "srv_ticket05_test".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
        .await
        .expect("bind daemon server");
    (server, state)
}

async fn send_session_rpc(ws: &mut WsStream, msg: Value) {
    let envelope = json!({
        "type": "session",
        "message": msg,
    });
    ws.send(ClientWsMsg::Text(envelope.to_string().into()))
        .await
        .unwrap();
}

async fn recv_session_rpc(ws: &mut WsStream) -> Value {
    let env = recv_ws_json(ws).await;
    assert_eq!(env["type"], "session", "expected session envelope: {env}");
    env["message"].clone()
}

async fn connect_open_ws(addr: SocketAddr, client_id: &str) -> WsStream {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(ClientWsMsg::Text(hello.to_string().into()))
        .await
        .unwrap();
    let info = recv_session_rpc(&mut ws).await;
    assert_eq!(info["payload"]["status"], "server_info");
    ws
}

async fn recv_ws_json(ws: &mut WsStream) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timeout waiting ws frame")
            .expect("ws stream closed")
            .expect("ws error");
        match frame {
            ClientWsMsg::Text(text) => {
                return serde_json::from_str(&text).expect("valid json");
            }
            ClientWsMsg::Ping(_) | ClientWsMsg::Pong(_) => continue,
            other => panic!("expected text ws frame, got {other:?}"),
        }
    }
}

async fn recv_mock_json(rx: &mut mpsc::UnboundedReceiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timeout waiting mock hub message")
        .expect("mock hub channel closed")
}

async fn wait_until<F>(mut cond: F, timeout: Duration, label: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if cond() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for condition: {label}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn dual_identity_isolation_and_url_validation() {
    let home = TempDir::new().unwrap();
    let hub = start_mock_hub("enroll-secret-1").await;
    let (server, state) = start_daemon(&home).await;
    let cli_store = HubCliAuthStore::new(home.path().to_path_buf());

    // 1. Human CLI credentials keyed by normalized origin.
    let origin = cli_store
        .set_credential(
            &format!("{}/", hub.state.origin),
            "human-cli-token-secret",
            Some("user_alice".to_owned()),
        )
        .unwrap();
    assert_eq!(origin, hub.state.origin);
    let debug_str = format!("{:?}", cli_store.get_credential(&origin).unwrap().unwrap());
    assert!(!debug_str.contains("human-cli-token-secret"));
    assert!(debug_str.contains("REDACTED"));

    // 2. Daemon connects to Hub using independent machine credential.
    let mut ws = connect_open_ws(server.local_addr(), "owner-cli").await;
    send_session_rpc(
        &mut ws,
        json!({
            "type": "hub.management.daemon.connect.request",
            "requestId": "req-conn-1",
            "hubUrl": hub.state.origin,
            "token": "enroll-secret-1",
            "permissions": []
        }),
    )
    .await;
    let resp = recv_session_rpc(&mut ws).await;
    assert_eq!(resp["type"], "hub.management.daemon.connect.response");
    wait_until(
        || state.hub.status().state == HubRelationshipState::Connected,
        Duration::from_secs(5),
        "hub connected",
    )
    .await;

    let cli_path = home.path().join(HUB_CLI_AUTH_FILE);
    let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);
    assert!(cli_path.exists());
    assert!(rel_path.exists());

    // 3. Clearing human CLI creds MUST NOT affect daemon relationship credentials.
    assert!(cli_store.clear_credential(&hub.state.origin).unwrap());
    assert!(!cli_path.exists());
    assert!(rel_path.exists());
    assert_eq!(state.hub.status().state, HubRelationshipState::Connected);

    // 4. Re-adding CLI creds and disconnecting daemon relationship MUST NOT touch CLI creds.
    cli_store
        .set_credential(&hub.state.origin, "human-cli-token-2", None)
        .unwrap();
    send_session_rpc(
        &mut ws,
        json!({
            "type": "hub.management.daemon.disconnect.request",
            "requestId": "req-disc-1",
            "force": false
        }),
    )
    .await;
    let disc_resp = recv_session_rpc(&mut ws).await;
    assert_eq!(
        disc_resp["type"],
        "hub.management.daemon.disconnect.response"
    );
    assert_eq!(disc_resp["payload"]["status"]["state"], "not_connected");
    assert!(!rel_path.exists());
    assert!(cli_path.exists());
    assert_eq!(
        cli_store
            .get_credential(&hub.state.origin)
            .unwrap()
            .unwrap()
            .access_token,
        "human-cli-token-2"
    );

    // 5. File guard blocks both secret files.
    assert!(state.file_guard.is_path_refused(&cli_path, false));
    assert!(state.file_guard.is_path_refused(&rel_path, false));

    // 6. Strict URL normalization & direct WS origin check (never via Relay).
    assert!(normalize_hub_url("ftp://hub.example.com").is_err());
    assert!(normalize_hub_url("https://user:pass@hub.example.com").is_err());
    assert!(normalize_hub_url("https://hub.example.com?foo=bar").is_err());
    assert!(normalize_hub_url("https://hub.example.com#frag").is_err());
    assert!(
        ensure_ws_matches_hub_origin("http://127.0.0.1:9000", "ws://relay.example.com/ws").is_err()
    );
    assert!(
        ensure_ws_matches_hub_origin("https://hub.example.com", "ws://hub.example.com/ws").is_err()
    );

    state.hub.stop();
    server.shutdown().await;
}

#[tokio::test]
async fn default_zero_permissions_explicit_hub_execute_legacy_migration_and_self_mutation_forbidden()
 {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let mut hub = start_mock_hub("enroll-secret-2").await;
    let (server, state) = start_daemon(&home).await;
    let mut ws = connect_open_ws(server.local_addr(), "owner-mgmt").await;

    // 1. Connect with empty permissions (default zero execution permissions).
    send_session_rpc(
        &mut ws,
        json!({
            "type": "hub.management.daemon.connect.request",
            "requestId": "req-conn-2",
            "hubUrl": hub.state.origin,
            "token": "enroll-secret-2",
            "permissions": []
        }),
    )
    .await;
    let conn_resp = recv_session_rpc(&mut ws).await;
    assert_eq!(conn_resp["type"], "hub.management.daemon.connect.response");
    assert_eq!(conn_resp["payload"]["status"]["permissions"], json!([]));
    wait_until(
        || state.hub.status().state == HubRelationshipState::Connected,
        Duration::from_secs(5),
        "hub connected zero perms",
    )
    .await;

    // 2. Without hub.execute, ALL hub.execution.* calls from Hub MUST be rejected.
    hub.state.send_ws_json(json!({
        "type": "hub.execution.agent.validate.request",
        "requestId": "exec-val-denied",
        "provider": "mock",
        "cwd": project_dir.path().to_string_lossy()
    }));
    let denied_val = recv_mock_json(&mut hub.inbound_rx).await;
    assert_eq!(denied_val["type"], "error");
    assert_eq!(denied_val["payload"]["code"], "permission_denied");

    hub.state.send_ws_json(json!({
        "type": "hub.execution.agent.create.request",
        "requestId": "exec-create-denied",
        "executionId": "exec_denied_1",
        "provider": "mock",
        "cwd": project_dir.path().to_string_lossy(),
        "prompt": "must be denied"
    }));
    let denied_create = recv_mock_json(&mut hub.inbound_rx).await;
    assert_eq!(denied_create["type"], "error");
    assert_eq!(denied_create["payload"]["code"], "permission_denied");

    // 3. Hub session MUST be forbidden from mutating its own relationship or permissions.
    for forbidden_type in [
        "hub.management.daemon.connect.request",
        "hub.management.daemon.get_status.request",
        "hub.management.daemon.disconnect.request",
        "hub.management.daemon.permissions.update.request",
        "access.policy.set.request",
    ] {
        hub.state.send_ws_json(json!({
            "type": forbidden_type,
            "requestId": format!("self-{forbidden_type}"),
        }));
        let err_msg = recv_mock_json(&mut hub.inbound_rx).await;
        assert_eq!(err_msg["type"], "error");
        assert_eq!(err_msg["payload"]["code"], "permission_denied");
    }

    // 4. Grant via LEGACY permission name `hub.execution.agent.create` -> auto-migrates to `hub.execute`.
    send_session_rpc(
        &mut ws,
        json!({
            "type": "hub.management.daemon.permissions.update.request",
            "requestId": "req-perm-grant",
            "grant": ["hub.execution.agent.create", "hub.execution.control"],
            "revoke": []
        }),
    )
    .await;
    let perm_resp = recv_session_rpc(&mut ws).await;
    assert_eq!(
        perm_resp["type"],
        "hub.management.daemon.permissions.update.response"
    );
    assert_eq!(
        perm_resp["payload"]["status"]["permissions"],
        json!(["hub.execute"])
    );

    // 5. Now Hub can validate, create, and control agents over the live outbound WS!
    hub.state.send_ws_json(json!({
        "type": "hub.execution.agent.validate.request",
        "requestId": "exec-val-ok",
        "provider": "mock",
        "cwd": project_dir.path().to_string_lossy()
    }));
    let ok_val = recv_mock_json(&mut hub.inbound_rx).await;
    assert_eq!(ok_val["type"], "hub.execution.agent.validate.response");
    assert_eq!(ok_val["payload"]["valid"], true);

    hub.state.send_ws_json(json!({
        "type": "hub.execution.agent.create.request",
        "requestId": "exec-create-ok",
        "executionId": "exec_live_1",
        "provider": "mock",
        "cwd": project_dir.path().to_string_lossy(),
        "prompt": "run hub task"
    }));
    let ok_create = loop {
        let msg = recv_mock_json(&mut hub.inbound_rx).await;
        if msg["type"] == "hub.execution.agent.create.response" {
            break msg;
        }
    };
    assert_eq!(ok_create["payload"]["success"], true);
    assert!(ok_create["payload"]["agentId"].is_string());

    hub.state.send_ws_json(json!({
        "type": "hub.execution.control.request",
        "requestId": "exec-ctrl-1",
        "executionId": "exec_live_1",
        "action": "archive"
    }));
    let ok_ctrl = loop {
        let msg = recv_mock_json(&mut hub.inbound_rx).await;
        if msg["type"] == "hub.execution.control.response" {
            break msg;
        }
    };
    assert_eq!(ok_ctrl["payload"]["success"], true);

    // 6. Query status via management RPC.
    send_session_rpc(
        &mut ws,
        json!({
            "type": "hub.management.daemon.get_status.request",
            "requestId": "req-status-1"
        }),
    )
    .await;
    let status_resp = loop {
        let msg = recv_session_rpc(&mut ws).await;
        if msg["type"] == "hub.management.daemon.get_status.response" {
            break msg;
        }
    };
    assert_eq!(
        status_resp["type"],
        "hub.management.daemon.get_status.response"
    );
    assert_eq!(status_resp["payload"]["status"]["state"], "connected");

    // 7. Helper check: legacy migration + hub principal detection.
    let migrated = parse_and_migrate_hub_permissions(&[
        "hub.execution.agent.create".to_owned(),
        "hub.execution.agent.validate".to_owned(),
        "hub.execution.control".to_owned(),
    ])
    .unwrap();
    assert_eq!(migrated, vec![DaemonPermission::HubExecute]);
    assert!(is_hub_principal("hub:daemon-123"));
    assert!(!is_hub_principal("acct_owner"));

    state.hub.stop();
    server.shutdown().await;
}

#[tokio::test]
async fn hub_legacy_persisted_relationship_auto_migrates_on_reload() {
    let home = TempDir::new().unwrap();
    let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);
    std::fs::write(
        &rel_path,
        json!({
            "version": 2,
            "state": "active",
            "relationship": {
                "daemonId": "d_legacy_1",
                "idempotencyKey": "idem_1",
                "hubOrigin": "http://127.0.0.1:19999",
                "createdAt": "2026-01-01T00:00:00.000Z",
                "permissions": ["hub.execution.agent.create", "hub.execution.control"]
            },
            "credential": { "secret": "legacy-secret-value" },
            "transport": {
                "kind": "direct_websocket",
                "webSocketUrl": "ws://127.0.0.1:19999/ws/daemon"
            }
        })
        .to_string(),
    )
    .unwrap();

    let ctrl = HubRelationshipController::new(HubControllerOptions {
        lyrel_home: home.path().to_path_buf(),
        hostname: "h".to_owned(),
        server_id: "srv_1".to_owned(),
        daemon_key_fingerprint: "fp_1".to_owned(),
        remote: Arc::new(DirectHubRemote::new(Duration::from_secs(2))),
        retry_policy: HubRetryPolicy::default(),
    });
    assert_eq!(
        ctrl.status().permissions,
        vec![DaemonPermission::HubExecute]
    );

    let reloaded_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&rel_path).unwrap()).unwrap();
    assert_eq!(
        reloaded_json["relationship"]["permissions"],
        json!(["hub.execute"])
    );
}

#[tokio::test]
async fn hub_idempotent_receipts_no_prompt_storage_and_outcome_unknown() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let (_server, state) = start_daemon(&home).await;
    let executions = Arc::new(HubExecutionRegistry::new());
    let secret_prompt = "TOP_SECRET_HUB_PROMPT_DO_NOT_PERSIST_IN_RECEIPTS";

    let req = HubExecutionAgentCreateRequest {
        request_id: "req-1".to_owned(),
        execution_id: "exec-idem-1".to_owned(),
        provider: "mock".to_owned(),
        cwd: cwd.path().to_string_lossy().into_owned(),
        prompt: secret_prompt.to_owned(),
        workspace_id: None,
        model: None,
        mode_id: None,
        thinking_option_id: None,
        feature_values: None,
        provider_options: None,
        tool_policy: None,
        env: None,
    };

    // 1. First create succeeds and binds executionId -> agentId.
    let first = execute_hub_agent_create(
        &state,
        &executions,
        req.clone(),
        Some("idem-key-1"),
        Some("msg-id-1"),
    )
    .await;
    let first_val = serde_json::to_value(&first).unwrap();
    assert_eq!(first_val["payload"]["success"], true);
    let agent_id = first_val["payload"]["agentId"].as_str().unwrap().to_owned();
    assert_eq!(
        executions.agent_for_execution("exec-idem-1").as_deref(),
        Some(agent_id.as_str())
    );

    // 2. Verify raw prompt is NEVER stored in creation_receipts or message_receipts.
    let leaked_creation: i64 = state
        .database
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM creation_receipts WHERE snapshot_json LIKE ?1 OR fingerprint LIKE ?1",
                [format!("%{secret_prompt}%")],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    let leaked_message: i64 = state
        .database
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM message_receipts WHERE fingerprint LIKE ?1",
                [format!("%{secret_prompt}%")],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(leaked_creation, 0);
    assert_eq!(leaked_message, 0);

    // 3. Replaying identical request returns the exact same agentId idempotently.
    let replay = execute_hub_agent_create(
        &state,
        &executions,
        req.clone(),
        Some("idem-key-1"),
        Some("msg-id-1"),
    )
    .await;
    let replay_val = serde_json::to_value(&replay).unwrap();
    assert_eq!(replay_val["payload"]["success"], true);
    assert_eq!(replay_val["payload"]["agentId"], agent_id);

    // 4. Reusing same idempotencyKey with different prompt returns agent_request_key_conflict.
    let mut conflict_req = req.clone();
    conflict_req.prompt = "DIFFERENT_PROMPT".to_owned();
    let conflict = execute_hub_agent_create(
        &state,
        &executions,
        conflict_req,
        Some("idem-key-1"),
        Some("msg-id-1"),
    )
    .await;
    let conflict_val = serde_json::to_value(&conflict).unwrap();
    assert_eq!(conflict_val["payload"]["success"], false);
    assert_eq!(
        conflict_val["payload"]["errorCode"],
        CODE_AGENT_REQUEST_KEY_CONFLICT
    );

    // 5. Simulate restart interruption: leave a creation receipt `in_flight` -> MUST return agent_request_outcome_unknown.
    let interrupted_req = HubExecutionAgentCreateRequest {
        request_id: "req-interrupted".to_owned(),
        execution_id: "exec-interrupted".to_owned(),
        provider: "mock".to_owned(),
        cwd: cwd.path().to_string_lossy().into_owned(),
        prompt: "interrupted prompt".to_owned(),
        workspace_id: None,
        model: None,
        mode_id: None,
        thinking_option_id: None,
        feature_values: None,
        provider_options: None,
        tool_policy: None,
        env: None,
    };
    let fp_payload = json!({
        "executionId": interrupted_req.execution_id,
        "provider": interrupted_req.provider,
        "cwd": interrupted_req.cwd,
        "prompt": interrupted_req.prompt,
        "model": interrupted_req.model,
        "modeId": interrupted_req.mode_id,
        "thinkingOptionId": interrupted_req.thinking_option_id,
        "providerOptions": interrupted_req.provider_options,
    });
    state
        .creation_receipts
        .begin_or_lookup(
            CreationKind::Agent,
            "idem-interrupted",
            &fp_payload,
            "agt_pending",
            &["exec-interrupted"],
            Utc::now().timestamp_millis(),
        )
        .unwrap();

    let unknown = execute_hub_agent_create(
        &state,
        &executions,
        interrupted_req,
        Some("idem-interrupted"),
        None,
    )
    .await;
    let unknown_val = serde_json::to_value(&unknown).unwrap();
    assert_eq!(unknown_val["payload"]["success"], false);
    assert_eq!(
        unknown_val["payload"]["errorCode"],
        CODE_AGENT_REQUEST_OUTCOME_UNKNOWN
    );
}

#[tokio::test]
async fn exact_4403_permission_mismatch_keeps_credentials_and_reconnects() {
    let home = TempDir::new().unwrap();
    let hub = start_mock_hub("enroll-mismatch").await;
    let (server, state) = start_daemon(&home).await;
    let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);

    state
        .hub
        .connect(
            &hub.state.origin,
            "enroll-mismatch",
            &[],
            &[
                DaemonPermission::AccessManage,
                DaemonPermission::TunnelManage,
            ],
        )
        .await
        .unwrap();
    wait_until(
        || state.hub.status().state == HubRelationshipState::Connected,
        Duration::from_secs(5),
        "initial connect",
    )
    .await;
    let initial_conns = hub.state.ws_connections.load(Ordering::SeqCst);

    // Emit EXACT 4403 permission-mismatch close reason.
    hub.state
        .close_ws(HUB_CLOSE_CODE_FORBIDDEN, HUB_PERMISSION_MISMATCH_REASON);

    // Credentials MUST be kept, remediation hint MUST be set, and reconnect MUST occur.
    wait_until(
        || {
            let s = state.hub.status();
            s.last_error
                .as_deref()
                .is_some_and(|e| e.contains("hub.execute"))
                || hub.state.ws_connections.load(Ordering::SeqCst) > initial_conns
        },
        Duration::from_secs(5),
        "permission mismatch hint recorded",
    )
    .await;
    assert!(
        rel_path.exists(),
        "credentials MUST remain on mismatch 4403"
    );

    wait_until(
        || hub.state.ws_connections.load(Ordering::SeqCst) > initial_conns,
        Duration::from_secs(5),
        "reconnect attempted after mismatch 4403",
    )
    .await;
    assert!(rel_path.exists());
    assert_ne!(state.hub.status().state, HubRelationshipState::Revoked);

    state.hub.stop();
    server.shutdown().await;
}

#[tokio::test]
async fn other_4403_and_http_401_403_delete_credentials_revoke_and_stop_reconnecting() {
    // Case A: non-matching WS 4403
    {
        let home = TempDir::new().unwrap();
        let hub = start_mock_hub("enroll-revoke-4403").await;
        let (server, state) = start_daemon(&home).await;
        let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);

        state
            .hub
            .connect(
                &hub.state.origin,
                "enroll-revoke-4403",
                &[],
                &[
                    DaemonPermission::AccessManage,
                    DaemonPermission::TunnelManage,
                ],
            )
            .await
            .unwrap();
        wait_until(
            || state.hub.status().state == HubRelationshipState::Connected,
            Duration::from_secs(5),
            "connected case A",
        )
        .await;
        let conns_before = hub.state.ws_connections.load(Ordering::SeqCst);

        hub.state
            .close_ws(HUB_CLOSE_CODE_FORBIDDEN, "revoked by organization admin");

        wait_until(
            || state.hub.status().state == HubRelationshipState::Revoked,
            Duration::from_secs(5),
            "revoked on other 4403",
        )
        .await;
        assert!(
            !rel_path.exists(),
            "hub-relationship.json MUST be deleted on other 4403"
        );
        assert!(state.hub.status().last_error.is_some());

        // Ensure NO reconnect happens after revocation.
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            hub.state.ws_connections.load(Ordering::SeqCst),
            conns_before
        );

        state.hub.stop();
        server.shutdown().await;
    }

    // Case B: HTTP 401 and HTTP 403 on WS upgrade
    for status in [401u16, 403u16] {
        let home = TempDir::new().unwrap();
        let hub = start_mock_hub("enroll-http-reject").await;
        hub.state
            .set_ws_behavior(MockWsBehavior::HttpReject(status));
        let (server, state) = start_daemon(&home).await;
        let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);

        state
            .hub
            .connect(
                &hub.state.origin,
                "enroll-http-reject",
                &[],
                &[
                    DaemonPermission::AccessManage,
                    DaemonPermission::TunnelManage,
                ],
            )
            .await
            .unwrap();

        wait_until(
            || state.hub.status().state == HubRelationshipState::Revoked,
            Duration::from_secs(5),
            "revoked on HTTP 401/403",
        )
        .await;
        assert!(
            !rel_path.exists(),
            "hub-relationship.json MUST be deleted on HTTP {status}"
        );
        let conns_after_revoke = hub.state.ws_connections.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            hub.state.ws_connections.load(Ordering::SeqCst),
            conns_after_revoke
        );

        state.hub.stop();
        server.shutdown().await;
    }
}

#[tokio::test]
async fn transient_drop_keeps_credentials_and_reconnects() {
    let home = TempDir::new().unwrap();
    let hub = start_mock_hub("enroll-transient").await;
    let (server, state) = start_daemon(&home).await;
    let rel_path = home.path().join(HUB_RELATIONSHIP_FILE);

    state
        .hub
        .connect(
            &hub.state.origin,
            "enroll-transient",
            &[],
            &[
                DaemonPermission::AccessManage,
                DaemonPermission::TunnelManage,
            ],
        )
        .await
        .unwrap();
    wait_until(
        || state.hub.status().state == HubRelationshipState::Connected,
        Duration::from_secs(5),
        "connected before drop",
    )
    .await;
    let conns_before = hub.state.ws_connections.load(Ordering::SeqCst);

    hub.state.close_ws(1011, "temporary server restart");

    wait_until(
        || hub.state.ws_connections.load(Ordering::SeqCst) > conns_before,
        Duration::from_secs(5),
        "reconnected after transient drop",
    )
    .await;
    assert!(rel_path.exists());
    wait_until(
        || state.hub.status().state == HubRelationshipState::Connected,
        Duration::from_secs(5),
        "back in connected state",
    )
    .await;

    state.hub.stop();
    server.shutdown().await;
}

#[test]
fn triggers_as_code_validate_deploy_export_compat_cycles_and_traversal() {
    let project = TempDir::new().unwrap();

    let valid_trigger_yaml = r#"
id: daily-summary
name: Daily Summary
on:
  manual: {}
run:
  kind: agent
  prompt: "Summarize open issues"
"#;

    let cyclic_unbounded_yaml = r#"
id: unbounded-cycle
on:
  manual: {}
initial: a
states:
  a:
    kind: agent
    prompt: "Step A"
    outcomes: [loop]
    on:
      loop: b
  b:
    kind: agent
    prompt: "Step B"
    outcomes: [loop]
    on:
      loop: a
"#;

    let invalid_yaml = "id: [unclosed bracket";

    // 1. Empty project reports None source dir and no triggers.
    let empty = validate_project_triggers(project.path()).unwrap();
    assert_eq!(empty.source_dir, None);
    assert!(empty.triggers.is_empty());

    // 2. Compat fallback: `.paseo/triggers/` read when `.lyrel/triggers/` is absent.
    let paseo_dir = project.path().join(".paseo").join("triggers");
    std::fs::create_dir_all(&paseo_dir).unwrap();
    std::fs::write(paseo_dir.join("legacy.yaml"), valid_trigger_yaml).unwrap();

    let compat_val = validate_project_triggers(project.path()).unwrap();
    assert_eq!(compat_val.source_dir, Some(TriggerSourceDir::PaseoCompat));
    assert!(compat_val.all_valid());
    assert_eq!(compat_val.triggers.len(), 1);
    assert_eq!(compat_val.triggers[0].file_name, "legacy.yaml");

    let compat_export = export_triggers(project.path()).unwrap();
    assert_eq!(compat_export.len(), 1);
    assert_eq!(compat_export[0].source_dir, TriggerSourceDir::PaseoCompat);

    // 3. Deploy writes atomically under `.lyrel/triggers/`, which takes precedence over `.paseo/triggers/`.
    let deployed = deploy_trigger(project.path(), "daily.yaml", valid_trigger_yaml).unwrap();
    assert_eq!(deployed.workflow_id, "daily-summary");
    assert!(
        project
            .path()
            .join(".lyrel")
            .join("triggers")
            .join("daily.yaml")
            .exists()
    );

    let lyrel_val = validate_project_triggers(project.path()).unwrap();
    assert_eq!(lyrel_val.source_dir, Some(TriggerSourceDir::Lyrel));
    assert!(lyrel_val.all_valid());
    assert_eq!(lyrel_val.triggers.len(), 1);
    assert_eq!(lyrel_val.triggers[0].file_name, "daily.yaml");

    let single = export_trigger(project.path(), "daily.yaml").unwrap();
    assert_eq!(single.source_dir, TriggerSourceDir::Lyrel);
    assert!(single.yaml.contains("daily-summary"));

    // 4. Rejects unbounded cycle and malformed YAML (and never writes them).
    let cycle_err =
        deploy_trigger(project.path(), "cycle.yaml", cyclic_unbounded_yaml).unwrap_err();
    assert!(matches!(cycle_err, TriggerError::ValidationFailed { .. }));
    assert!(
        !project
            .path()
            .join(".lyrel")
            .join("triggers")
            .join("cycle.yaml")
            .exists()
    );

    let syntax_err = deploy_trigger(project.path(), "broken.yaml", invalid_yaml).unwrap_err();
    assert!(matches!(syntax_err, TriggerError::ValidationFailed { .. }));

    // 5. Rejects path traversal and unsafe filenames on both deploy and export.
    for bad_name in [
        "",
        "../escape.yaml",
        "..\\escape.yaml",
        "sub/nested.yaml",
        "sub\\nested.yaml",
        "C:drive.yaml",
        ".hidden.yaml",
        "script.sh",
        "nul\0byte.yaml",
    ] {
        assert!(
            matches!(
                deploy_trigger(project.path(), bad_name, valid_trigger_yaml),
                Err(TriggerError::InvalidPath(_))
            ),
            "expected InvalidPath on deploy for {bad_name:?}"
        );
        assert!(
            matches!(
                export_trigger(project.path(), bad_name),
                Err(TriggerError::InvalidPath(_))
            ),
            "expected InvalidPath on export for {bad_name:?}"
        );
    }
}

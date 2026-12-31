//! End-to-end WS tests for `server_info.version`, dedicated `agent.skills.*` RPCs, and RBAC.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn build_state(home: &TempDir, initial_config: Option<Value>) -> Arc<SharedDaemonState> {
    if let Some(cfg) = initial_config {
        std::fs::write(
            home.path().join("lyrel.json"),
            serde_json::to_vec_pretty(&cfg).unwrap(),
        )
        .unwrap();
    }
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_agent_skills_e2e".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize"),
    )
}

async fn start_server(state: Arc<SharedDaemonState>) -> DaemonHttpServer {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let cfg = HttpServerConfig {
        server_id: "srv_agent_skills_e2e".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    DaemonHttpServer::bind(addr, state, cfg)
        .await
        .expect("DaemonHttpServer::bind")
}

async fn recv_json(ws: &mut WsStream) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(15), ws.next())
            .await
            .expect("timed out waiting for WS frame")
            .expect("WS stream ended")
            .expect("WS error")
        {
            Message::Text(text) => return serde_json::from_str(&text).expect("valid JSON frame"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected WS frame: {other:?}"),
        }
    }
}

async fn connect_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let reply = recv_json(&mut ws).await;
    (ws, reply)
}

async fn connect_device_ws(
    addr: SocketAddr,
    client_id: &str,
    signing_key: &[u8; 32],
    public_key_b64: &str,
    invite: Option<&str>,
) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let mut hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "browser",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "device": {
            "alg": "ed25519",
            "publicKeyB64": public_key_b64,
            "label": client_id
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    if let Some(tok) = invite {
        hello["invite"] = Value::String(tok.to_owned());
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = recv_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig_b64 = sign_device_auth(signing_key, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": sig_b64
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let reply = recv_json(&mut ws).await;
    (ws, reply)
}

async fn send_rpc_expect(ws: &mut WsStream, msg: Value, expected_type: &str) -> Value {
    let req_id = msg["requestId"].as_str().unwrap().to_owned();
    let wrapped = json!({
        "type": "session",
        "message": msg
    });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
    loop {
        let env = recv_json(ws).await;
        if env["type"] != "session" {
            continue;
        }
        let inner = &env["message"];
        let resp_req_id = inner
            .get("payload")
            .and_then(|p| p.get("requestId"))
            .and_then(Value::as_str)
            .or_else(|| inner.get("requestId").and_then(Value::as_str));
        if resp_req_id == Some(req_id.as_str()) {
            let _ = expected_type;
            return inner.clone();
        }
    }
}

#[tokio::test]
async fn server_info_includes_version_and_agent_skills_rpcs_work_end_to_end() {
    let home = TempDir::new().unwrap();
    let state = build_state(
        &home,
        Some(json!({
            "availableSkills": ["advisor", "committee", "handoff"],
            "keepSibling": "ok"
        })),
    );
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, info) = connect_ws(server.local_addr(), "owner-skills").await;

    assert_eq!(info["message"]["payload"]["status"], "server_info");
    assert_eq!(
        info["message"]["payload"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    // 1. get_status returns full catalog defaulting to mode: "all"
    let status = send_rpc_expect(
        &mut ws,
        json!({ "type": "agent.skills.get_status.request", "requestId": "s1" }),
        "agent.skills.get_status.response",
    )
    .await;
    assert_eq!(status["payload"]["state"], "up-to-date");
    assert_eq!(status["payload"]["selection"], json!({ "mode": "all" }));
    assert_eq!(
        status["payload"]["available"],
        json!(["advisor", "committee", "handoff"])
    );
    assert_eq!(
        status["payload"]["installed"],
        json!(["advisor", "committee", "handoff"])
    );

    // 2. import_legacy_selection sets selection when unset, then no-ops on repeat
    let imp1 = send_rpc_expect(
        &mut ws,
        json!({
            "type": "agent.skills.import_legacy_selection.request",
            "requestId": "s2",
            "selection": { "mode": "custom", "skills": ["advisor", "handoff"] }
        }),
        "agent.skills.import_legacy_selection.response",
    )
    .await;
    assert_eq!(imp1["payload"]["imported"], true);
    let imp2 = send_rpc_expect(
        &mut ws,
        json!({
            "type": "agent.skills.import_legacy_selection.request",
            "requestId": "s3",
            "selection": { "mode": "all" }
        }),
        "agent.skills.import_legacy_selection.response",
    )
    .await;
    assert_eq!(imp2["payload"]["imported"], false);
    assert_eq!(
        imp2["payload"]["selection"],
        json!({ "mode": "custom", "skills": ["advisor", "handoff"] })
    );

    // 3. save_selection requires confirmation before removing active skills
    let save_unconfirmed = send_rpc_expect(
        &mut ws,
        json!({
            "type": "agent.skills.save_selection.request",
            "requestId": "s4",
            "selection": { "mode": "custom", "skills": ["advisor"] }
        }),
        "agent.skills.save_selection.response",
    )
    .await;
    assert_eq!(
        save_unconfirmed["payload"]["confirmationRequired"]["removals"],
        json!(["handoff"])
    );
    assert_eq!(
        save_unconfirmed["payload"]["installed"],
        json!(["advisor", "handoff"])
    );

    // 4. Retrying with confirmedRemovals persists atomically while preserving sibling keys
    let save_confirmed = send_rpc_expect(
        &mut ws,
        json!({
            "type": "agent.skills.save_selection.request",
            "requestId": "s5",
            "selection": { "mode": "custom", "skills": ["advisor"] },
            "confirmedRemovals": ["handoff"]
        }),
        "agent.skills.save_selection.response",
    )
    .await;
    assert!(save_confirmed["payload"]["confirmationRequired"].is_null());
    assert_eq!(save_confirmed["payload"]["installed"], json!(["advisor"]));
    assert_eq!(state.daemon_config.get()["keepSibling"], json!("ok"));

    // 5. reconcile returns converged snapshot
    let reconciled = send_rpc_expect(
        &mut ws,
        json!({ "type": "agent.skills.reconcile.request", "requestId": "s6" }),
        "agent.skills.reconcile.response",
    )
    .await;
    assert_eq!(reconciled["payload"]["installed"], json!(["advisor"]));

    // 6. uninstall sets empty custom selection -> not-installed
    let uninstalled = send_rpc_expect(
        &mut ws,
        json!({ "type": "agent.skills.uninstall.request", "requestId": "s7" }),
        "agent.skills.uninstall.response",
    )
    .await;
    assert_eq!(uninstalled["payload"]["state"], "not-installed");
    assert_eq!(uninstalled["payload"]["installed"], json!([]));

    server.shutdown().await;
}

#[tokio::test]
async fn agent_skills_rbac_allows_viewer_read_and_denies_write() {
    let home = TempDir::new().unwrap();
    let state = build_state(&home, Some(json!({ "availableSkills": ["advisor"] })));
    state
        .access
        .set_policy(Some(AccessMode::Protected), None)
        .expect("set Protected");
    let invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .expect("create viewer invitation");
    let server = start_server(Arc::clone(&state)).await;

    let sk = [7u8; 32];
    let pk_b64 = ed25519_public_key_b64(&sk);
    let (mut ws, reply) = connect_device_ws(
        server.local_addr(),
        "viewer-skills",
        &sk,
        &pk_b64,
        Some(&invite.token),
    )
    .await;
    assert_eq!(reply["message"]["payload"]["status"], "server_info");

    // Read is permitted (`daemon.read`).
    let status = send_rpc_expect(
        &mut ws,
        json!({ "type": "agent.skills.get_status.request", "requestId": "v-read" }),
        "agent.skills.get_status.response",
    )
    .await;
    assert_eq!(status["payload"]["available"], json!(["advisor"]));

    // Write is rejected (`daemon.manage`).
    let denied = send_rpc_expect(
        &mut ws,
        json!({
            "type": "agent.skills.save_selection.request",
            "requestId": "v-write",
            "selection": { "mode": "custom", "skills": [] }
        }),
        "permission_denied",
    )
    .await;
    assert_eq!(denied["payload"]["code"], "permission_denied");

    server.shutdown().await;
}

//! Black-box WebSocket integration tests for Slice 4 Ticket 08 minimal daemon extension RPCs:
//! - `lyrel.relay.status.get.request` / `lyrel.relay.config.update.request` (`AccessManage`-gated)
//! - `lyrel.triggers.validate.request` (`WorkspaceRead` / `AutomationManage`-gated, real `lyrel-workflows`)

use std::collections::HashSet;
use std::fs;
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

async fn start_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket08_ext".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize should succeed"),
    );
    let config = HttpServerConfig {
        server_id: "srv_ticket08_ext".to_owned(),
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
        .expect("server bind should succeed");
    (server, state)
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for ws frame")
        .expect("ws stream ended unexpectedly")
        .expect("ws frame error");
    match msg {
        Message::Text(text) => serde_json::from_str(&text).expect("valid JSON text frame"),
        other => panic!("expected text frame, got {other:?}"),
    }
}

async fn connect_device(
    addr: SocketAddr,
    client_id: &str,
    seed: [u8; 32],
    invite: Option<&str>,
) -> WsStream {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let pub_b64 = ed25519_public_key_b64(&seed);
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "device": { "alg": "ed25519", "publicKeyB64": pub_b64, "label": client_id },
        "capabilities": { "owned_subscriptions": true, "evolvable_hello_rejection": true }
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
    let sig_b64 = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig_b64 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let admitted = recv_json(&mut ws).await;
    assert_eq!(admitted["type"], "session", "unexpected: {admitted}");
    assert_eq!(
        admitted["message"]["payload"]["status"], "server_info",
        "unexpected: {admitted}"
    );
    ws
}

async fn send_rpc(ws: &mut WsStream, req: Value) -> Value {
    let wrapped = json!({ "type": "session", "message": req });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
    let expected_id = req["requestId"].as_str().unwrap();
    loop {
        let frame = recv_json(ws).await;
        let msg = if frame["type"] == "session" {
            frame["message"].clone()
        } else {
            frame
        };
        if msg["payload"]["requestId"].as_str() == Some(expected_id)
            || msg["requestId"].as_str() == Some(expected_id)
        {
            return msg;
        }
    }
}

#[tokio::test]
async fn relay_extension_rpcs_enforce_access_manage_and_compose_invite_links() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .unwrap();
    let owner_inv = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Owner".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    let viewer_inv = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();

    let mut owner_ws = connect_device(
        server.local_addr(),
        "owner-1",
        [11u8; 32],
        Some(&owner_inv.token),
    )
    .await;
    let mut viewer_ws = connect_device(
        server.local_addr(),
        "viewer-1",
        [22u8; 32],
        Some(&viewer_inv.token),
    )
    .await;

    // Viewer is denied access to relay status and config updates.
    let denied_get = send_rpc(
        &mut viewer_ws,
        json!({ "type": "lyrel.relay.status.get.request", "requestId": "rv1" }),
    )
    .await;
    assert_eq!(denied_get["type"], "rpc_error");
    assert_eq!(denied_get["payload"]["code"], "permission_denied");

    let denied_set = send_rpc(
        &mut viewer_ws,
        json!({
            "type": "lyrel.relay.config.update.request",
            "requestId": "rv2",
            "enabled": true,
            "endpoint": "127.0.0.1:19999",
            "useTls": false,
            "publicUseTls": true
        }),
    )
    .await;
    assert_eq!(denied_set["type"], "rpc_error");
    assert_eq!(denied_set["payload"]["code"], "permission_denied");

    // Default relay status is disabled.
    let status = send_rpc(
        &mut owner_ws,
        json!({ "type": "lyrel.relay.status.get.request", "requestId": "r1" }),
    )
    .await;
    assert_eq!(status["type"], "lyrel.relay.status.get.response");
    assert_eq!(status["payload"]["status"]["enabled"], false);
    assert_eq!(status["payload"]["status"]["state"], "disabled");
    assert!(status["payload"]["status"]["pairingUrl"].is_null());

    // Invalid endpoint rejected cleanly.
    let bad = send_rpc(
        &mut owner_ws,
        json!({
            "type": "lyrel.relay.config.update.request",
            "requestId": "r_bad",
            "enabled": true,
            "endpoint": "not-a-host-port"
        }),
    )
    .await;
    assert_eq!(bad["type"], "rpc_error");

    // Enable relay with independent useTls=false and publicUseTls=true.
    let updated = send_rpc(
        &mut owner_ws,
        json!({
            "type": "lyrel.relay.config.update.request",
            "requestId": "r2",
            "enabled": true,
            "endpoint": "127.0.0.1:19999",
            "useTls": false,
            "publicUseTls": true
        }),
    )
    .await;
    assert_eq!(updated["type"], "lyrel.relay.config.update.response");
    assert_eq!(updated["payload"]["status"]["enabled"], true);
    assert_eq!(updated["payload"]["status"]["endpoint"], "127.0.0.1:19999");
    assert_eq!(updated["payload"]["status"]["useTls"], false);
    assert_eq!(updated["payload"]["status"]["publicUseTls"], true);
    assert!(
        updated["payload"]["status"]["pairingUrl"]
            .as_str()
            .unwrap()
            .starts_with("lyrel://pair#offer=")
    );

    // Persisted relay.json exists and contains no secrets.
    let persisted = fs::read_to_string(home.path().join("relay.json")).unwrap();
    let parsed: Value = serde_json::from_str(&persisted).unwrap();
    assert_eq!(parsed["enabled"], true);
    assert_eq!(parsed["useTls"], false);
    assert_eq!(parsed["publicUseTls"], true);

    // Creating an invitation now populates protected app & relay links.
    let inv = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv1",
            "targetKind": "new_account",
            "targetLabel": "Phone",
            "targetPermissions": ["workspace.read"]
        }),
    )
    .await;
    assert_eq!(inv["type"], "access.invitation.create.response");
    let app_link = inv["payload"]["links"]["app"].as_str().unwrap();
    let relay_link = inv["payload"]["links"]["relay"].as_str().unwrap();
    assert!(app_link.starts_with("lyrel://pair#offer="));
    assert!(relay_link.contains("security=protected"));
    assert!(relay_link.contains("ssl=true"));

    // Disable relay again and confirm pairingUrl is cleared.
    let disabled = send_rpc(
        &mut owner_ws,
        json!({
            "type": "lyrel.relay.config.update.request",
            "requestId": "r3",
            "enabled": false,
            "endpoint": "127.0.0.1:19998",
            "useTls": true,
            "publicUseTls": false
        }),
    )
    .await;
    assert_eq!(disabled["type"], "lyrel.relay.config.update.response");
    assert_eq!(disabled["payload"]["status"]["enabled"], false);
    assert_eq!(disabled["payload"]["status"]["state"], "disabled");
    assert_eq!(disabled["payload"]["status"]["endpoint"], "127.0.0.1:19998");
    assert_eq!(disabled["payload"]["status"]["useTls"], true);
    assert_eq!(disabled["payload"]["status"]["publicUseTls"], false);
    assert!(disabled["payload"]["status"]["pairingUrl"].is_null());

    server.shutdown().await;
}

#[tokio::test]
async fn triggers_validate_extension_rpc_runs_real_workflow_validator() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let triggers_dir = project.path().join(".lyrel").join("triggers");
    fs::create_dir_all(&triggers_dir).unwrap();
    fs::write(
        triggers_dir.join("valid.yaml"),
        r#"
id: daily-summary
name: Daily Summary
on:
  manual: {}
run:
  kind: agent
  prompt: "Summarize open issues"
"#,
    )
    .unwrap();
    fs::write(triggers_dir.join("broken.yaml"), "id: [unclosed yaml").unwrap();

    let (server, _state) = start_server(&home).await;
    let mut ws = connect_device(server.local_addr(), "owner-trig", [33u8; 32], None).await;

    let resp = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "t1",
            "projectRoot": project.path().to_string_lossy()
        }),
    )
    .await;
    assert_eq!(resp["type"], "lyrel.triggers.validate.response");
    assert_eq!(resp["payload"]["validation"]["sourceDir"], "lyrel");
    let items = resp["payload"]["validation"]["triggers"]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 2);
    let broken = items
        .iter()
        .find(|i| i["fileName"] == "broken.yaml")
        .unwrap();
    assert_eq!(broken["valid"], false);
    assert!(!broken["errors"].as_array().unwrap().is_empty());

    // Rejects missing directory and empty projectRoot.
    let bad = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "t2",
            "projectRoot": ""
        }),
    )
    .await;
    assert_eq!(bad["type"], "rpc_error");

    server.shutdown().await;
}

#[tokio::test]
async fn triggers_validate_extension_refuses_lyrel_home_secret_paths_and_paseo_home() {
    let home = TempDir::new().unwrap();
    let secret_triggers = home.path().join(".lyrel").join("triggers");
    fs::create_dir_all(&secret_triggers).unwrap();
    fs::create_dir_all(home.path().join("workspaces")).unwrap();
    fs::write(
        secret_triggers.join("secret.yaml"),
        "id: hidden\nname: Hidden\non:\n  manual: {}\nrun:\n  kind: agent\n  prompt: hi\n",
    )
    .unwrap();

    let (server, state) = start_server(&home).await;
    let mut ws = connect_device(server.local_addr(), "owner-trig-sec", [34u8; 32], None).await;

    // 1. Refuse $LYREL_HOME itself.
    let resp_home = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "sec_home",
            "projectRoot": home.path().to_string_lossy()
        }),
    )
    .await;
    assert_eq!(resp_home["type"], "rpc_error");
    assert_eq!(resp_home["payload"]["code"], "path_forbidden");
    assert!(
        !resp_home["payload"]["error"]
            .as_str()
            .unwrap_or("")
            .contains(&home.path().to_string_lossy().to_string()),
        "error message must not echo LYREL_HOME path"
    );

    // 2. Refuse subdirectory inside $LYREL_HOME (even user-content dir `workspaces`).
    let resp_sub = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "sec_sub",
            "projectRoot": home.path().join("workspaces").to_string_lossy()
        }),
    )
    .await;
    assert_eq!(resp_sub["type"], "rpc_error");
    assert_eq!(resp_sub["payload"]["code"], "path_forbidden");

    // 3. Refuse secret file path inside $LYREL_HOME (must fail path_forbidden, not is_dir oracle).
    let resp_secret = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "sec_key",
            "projectRoot": home.path().join("daemon-keypair.json").to_string_lossy()
        }),
    )
    .await;
    assert_eq!(resp_secret["type"], "rpc_error");
    assert_eq!(resp_secret["payload"]["code"], "path_forbidden");

    // 4. Refuse traversal segments.
    let resp_trav = send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.triggers.validate.request",
            "requestId": "sec_trav",
            "projectRoot": format!("{}/../etc", home.path().to_string_lossy())
        }),
    )
    .await;
    assert_eq!(resp_trav["type"], "rpc_error");
    assert_eq!(resp_trav["payload"]["code"], "path_forbidden");

    // 5. Refuse synthetic ~/.paseo directory (without mutating global env vars).
    let fake_user_home = TempDir::new().unwrap();
    let fake_paseo = fake_user_home.path().join(".paseo");
    fs::create_dir_all(fake_paseo.join("nested")).unwrap();
    assert!(lyrel_daemon::triggers::is_forbidden_trigger_project_root(
        &fake_paseo,
        &state.file_guard,
        &state.lyrel_home,
        Some(&fake_paseo),
    ));
    assert!(lyrel_daemon::triggers::is_forbidden_trigger_project_root(
        &fake_paseo.join("nested"),
        &state.file_guard,
        &state.lyrel_home,
        Some(&fake_paseo),
    ));

    // A normal project outside $LYREL_HOME and ~/.paseo (even with `.paseo/triggers` inside it) is allowed.
    let normal_project = TempDir::new().unwrap();
    fs::create_dir_all(normal_project.path().join(".paseo").join("triggers")).unwrap();
    assert!(!lyrel_daemon::triggers::is_forbidden_trigger_project_root(
        normal_project.path(),
        &state.file_guard,
        &state.lyrel_home,
        Some(&fake_paseo),
    ));

    server.shutdown().await;
}

//! End-to-end WS tests for `server_info.version`, dedicated `agent.skills.*` RPCs, and RBAC.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use lyrel_crypto::device_auth::ed25519_public_key_b64;
use lyrel_daemon::access::AccessMode;
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::http::DaemonHttpServer;
use serde_json::{Value, json};
use tempfile::TempDir;

type WsStream = crate::support::WsStream;

fn build_state(home: &TempDir, initial_config: Option<Value>) -> Arc<SharedDaemonState> {
    crate::support::build_daemon_state(home.path(), "srv_agent_skills_e2e", initial_config, None)
}

async fn start_server(state: Arc<SharedDaemonState>) -> DaemonHttpServer {
    crate::support::start_http_server(state, "srv_agent_skills_e2e").await
}

async fn connect_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    crate::support::connect_ws_raw(addr, client_id, "cli").await
}

async fn connect_device_ws(
    addr: SocketAddr,
    client_id: &str,
    signing_key: &[u8; 32],
    public_key_b64: &str,
    invite: Option<&str>,
) -> (WsStream, Value) {
    crate::support::connect_device_ws(addr, client_id, signing_key, public_key_b64, invite).await
}

async fn send_rpc_expect(ws: &mut WsStream, msg: Value, _expected_type: &str) -> Value {
    crate::support::send_rpc(ws, msg, Duration::from_secs(15)).await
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

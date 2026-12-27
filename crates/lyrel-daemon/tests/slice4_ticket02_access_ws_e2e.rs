//! Black-box WebSocket integration tests for Slice 4 Ticket 02:
//! all 14 inbound / 15 outbound `Access` Session RPCs, centralized permission matrix,
//! one-way `relay_requires_auth` latch, pairing invitations (`InviteLinks`, `invite_used`,
//! zero plaintext token persistence), `access.accounts.list` live `observe` pushes,
//! avatar upload/get validation, `access.session.set_scope`, and real-time revocation bus (`4401`).

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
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
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::DaemonPermission;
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
        "srv_ticket02_test".to_owned(),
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
        server_id: "srv_ticket02_test".to_owned(),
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
        .expect("bind server");
    (server, state)
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("timeout waiting ws frame")
        .expect("ws stream ended")
        .expect("ws frame error");
    serde_json::from_str(&frame.into_text().expect("text frame")).expect("valid json")
}

async fn connect_open(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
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
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let info = recv_json(&mut ws).await;
    assert_eq!(info["type"], "session");
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    (ws, info["message"]["payload"].clone())
}

async fn connect_with_device(
    addr: SocketAddr,
    client_id: &str,
    seed: &[u8; 32],
    invite: Option<&str>,
) -> Result<(WsStream, Value), (u16, String, Option<Value>)> {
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
            "label": client_id,
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    if let Some(tok) = invite {
        hello["invite"] = json!(tok);
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = recv_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig = sign_device_auth(seed, server_id, daemon_pk, nonce);
    let proof = json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": sig,
    });
    ws.send(Message::Text(proof.to_string().into()))
        .await
        .unwrap();

    let mut last_rejected = None;
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("timeout waiting admission")
            .expect("stream closed unexpectedly");
        match frame.expect("ws frame err") {
            Message::Text(txt) => {
                let val: Value = serde_json::from_str(&txt).unwrap();
                if val["type"] == "hello.rejected" {
                    last_rejected = Some(val);
                    continue;
                }
                if val["type"] == "session" && val["message"]["payload"]["status"] == "server_info"
                {
                    return Ok((ws, val["message"]["payload"].clone()));
                }
                panic!("unexpected admission frame: {val}");
            }
            Message::Close(Some(cf)) => {
                return Err((cf.code.into(), cf.reason.to_string(), last_rejected));
            }
            Message::Close(None) => return Err((1005, String::new(), last_rejected)),
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

async fn send_rpc(ws: &mut WsStream, msg: Value) -> Value {
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    recv_json(ws).await
}

async fn send_rpc_matching(
    ws: &mut WsStream,
    msg: Value,
    expected_request_id: &str,
    pushes: &mut Vec<Value>,
) -> Value {
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    loop {
        let frame = recv_json(ws).await;
        if frame["message"]["payload"]["requestId"] == expected_request_id {
            return frame;
        }
        pushes.push(frame);
    }
}

/// Minimal valid 1x1 PNG encoded as canonical base64.
fn tiny_png_1x1_b64() -> String {
    let png: [u8; 69] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    STANDARD.encode(png)
}

#[tokio::test]
async fn access_status_policy_one_way_relay_lock_and_feature_flag() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    let (mut ws, info) = connect_open(server.local_addr(), "owner-policy").await;

    assert_eq!(info["features"]["daemonAccounts"], json!(true));
    assert!(info["sessionId"].as_str().is_some_and(|s| !s.is_empty()));

    let status = send_rpc(
        &mut ws,
        json!({ "type": "access.status.get.request", "requestId": "st-1" }),
    )
    .await;
    assert_eq!(status["message"]["type"], "access.status.get.response");
    assert_eq!(status["message"]["payload"]["policy"]["mode"], "open");
    assert_eq!(
        status["message"]["payload"]["policy"]["relayRequiresAuth"],
        false
    );
    assert_eq!(
        status["message"]["payload"]["currentAccount"]["id"],
        "owner"
    );
    assert_eq!(
        status["message"]["payload"]["currentAccount"]["permissions"]
            .as_array()
            .unwrap()
            .len(),
        9
    );

    // Enable relay_requires_auth while keeping open mode.
    let set1 = send_rpc(
        &mut ws,
        json!({
            "type": "access.policy.set.request",
            "requestId": "pol-1",
            "relayRequiresAuth": true,
        }),
    )
    .await;
    assert_eq!(set1["message"]["type"], "access.policy.set.response");
    assert_eq!(set1["message"]["payload"]["policy"]["mode"], "open");
    assert_eq!(
        set1["message"]["payload"]["policy"]["relayRequiresAuth"],
        true
    );

    // Attempt to turn relay_requires_auth back off -> one-way latch keeps it true.
    let set2 = send_rpc(
        &mut ws,
        json!({
            "type": "access.policy.set.request",
            "requestId": "pol-2",
            "relayRequiresAuth": false,
        }),
    )
    .await;
    assert_eq!(
        set2["message"]["payload"]["policy"]["relayRequiresAuth"],
        true
    );

    // Switching to protected mode also enforces relayRequiresAuth: true.
    let set3 = send_rpc(
        &mut ws,
        json!({
            "type": "access.policy.set.request",
            "requestId": "pol-3",
            "mode": "protected",
            "relayRequiresAuth": false,
        }),
    )
    .await;
    assert_eq!(set3["message"]["payload"]["policy"]["mode"], "protected");
    assert_eq!(
        set3["message"]["payload"]["policy"]["relayRequiresAuth"],
        true
    );
    assert_eq!(
        state.access.get_policy().unwrap().mode,
        AccessMode::Protected
    );
    assert!(state.access.get_policy().unwrap().relay_requires_auth);

    server.shutdown().await;
}

#[tokio::test]
async fn invitation_lifecycle_invite_links_no_plaintext_in_db_and_invite_used() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-inv").await;

    // Create a Viewer invitation expanded into explicit grants (no role name stored).
    let viewer_perms: Vec<DaemonPermission> = PermissionPreset::Viewer.expand();
    let created = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv-c1",
            "targetKind": "new_account",
            "targetLabel": "Viewer Tablet",
            "targetPermissions": viewer_perms,
            "expiresInMs": 60_000,
        }),
    )
    .await;
    assert_eq!(
        created["message"]["type"],
        "access.invitation.create.response"
    );
    let token = created["message"]["payload"]["token"]
        .as_str()
        .expect("token returned once")
        .to_owned();
    let inv_id = created["message"]["payload"]["invitation"]["id"]
        .as_str()
        .expect("invitation id")
        .to_owned();
    // Bound to 127.0.0.1 -> `direct` link MUST be omitted.
    assert!(created["message"]["payload"]["links"]["direct"].is_null());

    // Plaintext invite token must NEVER exist in SQLite DB.
    let db_bytes = std::fs::read(home.path().join("lyrel.db")).unwrap();
    assert!(
        !db_bytes.windows(token.len()).any(|w| w == token.as_bytes()),
        "plaintext invitation token leaked into SQLite database"
    );

    // List invitations -> contains summary without token.
    let listed = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.list.request",
            "requestId": "inv-l1",
        }),
    )
    .await;
    assert_eq!(listed["message"]["type"], "access.invitation.list.response");
    let invs = listed["message"]["payload"]["invitations"]
        .as_array()
        .unwrap();
    assert_eq!(invs.len(), 1);
    assert_eq!(invs[0]["id"], inv_id);
    assert!(invs[0].get("token").is_none());

    // First redemption succeeds with explicit Viewer grants.
    let viewer_seed = [0x11u8; 32];
    let (_viewer_ws, viewer_info) = connect_with_device(
        server.local_addr(),
        "viewer-tablet",
        &viewer_seed,
        Some(&token),
    )
    .await
    .expect("first invite redemption should succeed");
    assert_eq!(
        viewer_info["permissions"],
        json!(["daemon.read", "workspace.read"])
    );

    // Second redemption fails with `invite_used`.
    let other_seed = [0x12u8; 32];
    let (code, _reason, rejected) =
        connect_with_device(server.local_addr(), "replay-dev", &other_seed, Some(&token))
            .await
            .expect_err("duplicate invite redemption must fail");
    assert_eq!(code, DaemonCloseCode::DaemonAuthFailed.code());
    assert_eq!(rejected.unwrap()["reason"], "invite_used");

    // Revoking an unredeemed invitation also marks `consumed_at` and yields `invite_used`.
    let created2 = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv-c2",
            "targetKind": "new_account",
            "targetLabel": "Cancelled Dev",
            "targetPermissions": PermissionPreset::Operator.expand(),
            "expiresInMs": 60_000,
        }),
    )
    .await;
    let tok2 = created2["message"]["payload"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let inv2_id = created2["message"]["payload"]["invitation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let revoked = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.revoke.request",
            "requestId": "inv-r2",
            "invitationId": inv2_id,
        }),
    )
    .await;
    assert_eq!(
        revoked["message"]["type"],
        "access.invitation.revoke.response"
    );
    assert_eq!(revoked["message"]["payload"]["revoked"], true);

    let (code2, _r2, rejected2) =
        connect_with_device(server.local_addr(), "late-dev", &[0x13u8; 32], Some(&tok2))
            .await
            .expect_err("revoked invite redemption must fail");
    assert_eq!(code2, DaemonCloseCode::DaemonAuthFailed.code());
    assert_eq!(rejected2.unwrap()["reason"], "invite_used");

    // Verify no role names are stored in accounts table.
    let stored_perms: Vec<String> = state
        .database
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT permissions_json FROM accounts")?;
            let rows = stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            Ok(rows)
        })
        .unwrap();
    for perms in stored_perms {
        assert!(!perms.contains("\"owner\""));
        assert!(!perms.contains("\"operator\""));
        assert!(!perms.contains("\"viewer\""));
    }

    server.shutdown().await;
}

#[tokio::test]
async fn permission_matrix_rejects_unauthorized_and_enforces_presets() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server(&home).await;
    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-pm").await;

    // Enroll Operator and Viewer devices via invitations.
    let op_inv = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "pm-op",
            "targetKind": "new_account",
            "targetLabel": "Operator Dev",
            "targetPermissions": PermissionPreset::Operator.expand(),
        }),
    )
    .await;
    let op_tok = op_inv["message"]["payload"]["token"].as_str().unwrap();
    let (mut op_ws, op_info) =
        connect_with_device(server.local_addr(), "op-dev", &[0x21u8; 32], Some(op_tok))
            .await
            .unwrap();
    assert_eq!(op_info["permissions"].as_array().unwrap().len(), 5);

    let vw_inv = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "pm-vw",
            "targetKind": "new_account",
            "targetLabel": "Viewer Dev",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let vw_tok = vw_inv["message"]["payload"]["token"].as_str().unwrap();
    let (mut vw_ws, vw_info) =
        connect_with_device(server.local_addr(), "vw-dev", &[0x22u8; 32], Some(vw_tok))
            .await
            .unwrap();
    assert_eq!(vw_info["permissions"].as_array().unwrap().len(), 2);

    // Neither Operator nor Viewer may mutate policy, list/create/revoke invitations, revoke accounts, or evict sessions.
    for (label, ws) in [("operator", &mut op_ws), ("viewer", &mut vw_ws)] {
        for req in [
            json!({ "type": "access.policy.set.request", "requestId": "deny-1", "mode": "protected" }),
            json!({ "type": "access.invitation.list.request", "requestId": "deny-2" }),
            json!({ "type": "access.invitation.create.request", "requestId": "deny-3", "targetKind": "new_account", "targetLabel": "Bad", "targetPermissions": ["daemon.read"] }),
            json!({ "type": "access.invitation.revoke.request", "requestId": "deny-4", "invitationId": "inv_x" }),
            json!({ "type": "access.account.revoke.request", "requestId": "deny-5", "accountId": "owner" }),
            json!({ "type": "access.account.upsert_external.request", "requestId": "deny-6", "provider": "ext", "subject": "s", "label": "Ext", "permissions": ["daemon.read"] }),
            json!({ "type": "access.session.evict.request", "requestId": "deny-7", "accountId": "owner" }),
            json!({ "type": "access.session.set_scope.request", "requestId": "deny-8", "sessionId": "sess_1", "scope": null }),
        ] {
            let resp = send_rpc(ws, req).await;
            assert_eq!(
                resp["message"]["type"], "rpc_error",
                "{label} must be denied"
            );
            assert_eq!(resp["message"]["payload"]["code"], "permission_denied");
        }
    }

    // Viewer cannot change own permissions or update another account's label.
    let self_elevate = send_rpc(
        &mut vw_ws,
        json!({
            "type": "access.account.update.request",
            "requestId": "vw-elev",
            "permissions": ["access.manage"],
        }),
    )
    .await;
    assert_eq!(self_elevate["message"]["type"], "rpc_error");
    assert_eq!(
        self_elevate["message"]["payload"]["code"],
        "permission_denied"
    );

    // Non-manager accounts list redacts other accounts' permissions and metadata.
    let vw_list = send_rpc(
        &mut vw_ws,
        json!({ "type": "access.accounts.list.request", "requestId": "vw-list" }),
    )
    .await;
    assert_eq!(vw_list["message"]["type"], "access.accounts.list.response");
    assert!(vw_list["message"]["payload"].get("invitations").is_none());
    let owner_entry = vw_list["message"]["payload"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "owner")
        .unwrap();
    assert!(owner_entry.get("permissions").is_none());
    assert!(owner_entry.get("metadata").is_none());

    // Role name passed as permission string must be rejected.
    let bad_role = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "bad-role",
            "targetKind": "new_account",
            "targetLabel": "Bad Role",
            "targetPermissions": ["operator"],
        }),
    )
    .await;
    assert_eq!(bad_role["message"]["type"], "rpc_error");
    assert_eq!(
        bad_role["message"]["payload"]["code"],
        "invalid_permissions"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn accounts_observe_pushes_avatar_validation_and_session_set_scope() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server(&home).await;
    let (mut owner_ws, owner_info) = connect_open(server.local_addr(), "owner-obs").await;
    let owner_session_id = owner_info["sessionId"].as_str().unwrap().to_owned();

    // Start observing account changes.
    let sub = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.accounts.list.request",
            "requestId": "obs-1",
            "observe": true,
        }),
    )
    .await;
    assert_eq!(sub["message"]["type"], "access.accounts.list.response");
    let sub_id = sub["message"]["payload"]["subscriptionId"]
        .as_str()
        .expect("subscriptionId")
        .to_owned();

    let mut pushes = Vec::new();

    // Upsert external account -> pushes access.accounts.changed.
    let upsert = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.upsert_external.request",
            "requestId": "up-1",
            "provider": "github",
            "subject": "user-42",
            "label": "Alice Ext",
            "service": false,
            "permissions": ["daemon.read", "workspace.read"],
            "metadata": { "team": "core" },
        }),
        "up-1",
        &mut pushes,
    )
    .await;
    assert_eq!(
        upsert["message"]["type"],
        "access.account.upsert_external.response"
    );
    let ext_id = upsert["message"]["payload"]["account"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Update label + avatar -> pushes access.accounts.changed.
    let updated = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.update.request",
            "requestId": "upd-1",
            "accountId": ext_id,
            "label": "Alice Renamed",
            "metadata": { "team": null, "region": "ap" },
        }),
        "upd-1",
        &mut pushes,
    )
    .await;
    assert_eq!(
        updated["message"]["payload"]["account"]["label"],
        "Alice Renamed"
    );
    assert!(
        updated["message"]["payload"]["account"]["metadata"]
            .get("team")
            .is_none()
    );
    assert_eq!(
        updated["message"]["payload"]["account"]["metadata"]["region"],
        "ap"
    );

    // Reject SVG avatar upload.
    let svg_b64 = STANDARD.encode("<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>");
    let bad_avatar = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.set.request",
            "requestId": "av-bad-1",
            "accountId": ext_id,
            "source": { "type": "upload", "data": svg_b64 },
        }),
        "av-bad-1",
        &mut pushes,
    )
    .await;
    assert_eq!(bad_avatar["message"]["type"], "rpc_error");
    assert_eq!(bad_avatar["message"]["payload"]["code"], "invalid_avatar");

    // Reject non-canonical base64 avatar upload.
    let bad_b64 = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.set.request",
            "requestId": "av-bad-2",
            "accountId": ext_id,
            "source": { "type": "upload", "data": "not!base64!!" },
        }),
        "av-bad-2",
        &mut pushes,
    )
    .await;
    assert_eq!(bad_b64["message"]["type"], "rpc_error");
    assert_eq!(bad_b64["message"]["payload"]["code"], "invalid_avatar");

    // Valid 1x1 PNG succeeds and round-trips via avatar.get.
    let png_b64 = tiny_png_1x1_b64();
    let av_set = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.set.request",
            "requestId": "av-ok",
            "accountId": ext_id,
            "source": { "type": "upload", "data": png_b64 },
        }),
        "av-ok",
        &mut pushes,
    )
    .await;
    assert_eq!(
        av_set["message"]["type"],
        "access.account.avatar.set.response"
    );
    let rev = av_set["message"]["payload"]["avatarRevision"]
        .as_str()
        .expect("avatarRevision")
        .to_owned();
    assert!(rev.starts_with("custom:"));

    let av_get = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.get.request",
            "requestId": "av-get",
            "accountId": ext_id,
        }),
        "av-get",
        &mut pushes,
    )
    .await;
    assert_eq!(av_get["message"]["payload"]["avatarRevision"], rev);
    assert_eq!(
        av_get["message"]["payload"]["avatar"]["mimeType"],
        "image/png"
    );
    assert_eq!(av_get["message"]["payload"]["avatar"]["data"], png_b64);

    // Flush once via ping to ensure all spawned observer pushes have landed.
    let _ = send_rpc_matching(
        &mut owner_ws,
        json!({ "type": "ping", "requestId": "sync-ping", "clientSentAt": 1 }),
        "sync-ping",
        &mut pushes,
    )
    .await;
    let changed_count = pushes
        .iter()
        .filter(|frame| {
            frame["message"]["type"] == "access.accounts.changed"
                && frame["message"]["payload"]["subscriptionId"] == sub_id
        })
        .count();
    assert!(
        changed_count >= 1,
        "expected live access.accounts.changed push for sub {sub_id}, got {pushes:?}"
    );

    // Set and clear session scope.
    let scoped = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.session.set_scope.request",
            "requestId": "sc-1",
            "sessionId": owner_session_id,
            "scope": { "projectIds": ["prj_1"], "workspaceIds": ["ws_1"] },
        }),
        "sc-1",
        &mut pushes,
    )
    .await;
    assert_eq!(scoped["message"]["payload"]["updated"], true);
    assert_eq!(
        scoped["message"]["payload"]["scope"],
        json!({ "projectIds": ["prj_1"], "workspaceIds": ["ws_1"] })
    );

    let cleared = send_rpc_matching(
        &mut owner_ws,
        json!({
            "type": "access.session.set_scope.request",
            "requestId": "sc-2",
            "sessionId": owner_session_id,
            "scope": null,
        }),
        "sc-2",
        &mut pushes,
    )
    .await;
    assert_eq!(cleared["message"]["payload"]["updated"], true);
    assert!(cleared["message"]["payload"]["scope"].is_null());

    server.shutdown().await;
}

#[tokio::test]
async fn real_time_revocation_bus_closes_matching_sessions_with_4401() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    let mut rev_rx = state.revocation.subscribe();

    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-rev").await;

    // Create two devices: Alice (to revoke by account) and Bob (to revoke by credential).
    let inv_a = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "rev-inv-a",
            "targetKind": "new_account",
            "targetLabel": "Alice",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let tok_a = inv_a["message"]["payload"]["token"].as_str().unwrap();
    let (mut ws_a, info_a) =
        connect_with_device(server.local_addr(), "alice-dev", &[0x31u8; 32], Some(tok_a))
            .await
            .unwrap();
    let acc_a = info_a["accountId"].as_str().unwrap().to_owned();

    let inv_b = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "rev-inv-b",
            "targetKind": "new_account",
            "targetLabel": "Bob",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let tok_b = inv_b["message"]["payload"]["token"].as_str().unwrap();
    let (mut ws_b, info_b) =
        connect_with_device(server.local_addr(), "bob-dev", &[0x32u8; 32], Some(tok_b))
            .await
            .unwrap();
    let acc_b = info_b["accountId"].as_str().unwrap().to_owned();

    let inv_c = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "rev-inv-c",
            "targetKind": "new_account",
            "targetLabel": "Carol",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let tok_c = inv_c["message"]["payload"]["token"].as_str().unwrap();
    let (mut ws_c, info_c) =
        connect_with_device(server.local_addr(), "carol-dev", &[0x33u8; 32], Some(tok_c))
            .await
            .unwrap();
    let sess_c = info_c["sessionId"].as_str().unwrap().to_owned();

    // Fetch Bob's credential ID via accounts.list.
    let list = send_rpc(
        &mut owner_ws,
        json!({ "type": "access.accounts.list.request", "requestId": "rev-list" }),
    )
    .await;
    let cred_b = list["message"]["payload"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == acc_b)
        .unwrap()["credentials"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Revoke Alice's account -> ws_a closes 4401, bus emits PrincipalRevoked.
    let rev_a = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.account.revoke.request",
            "requestId": "rev-a",
            "accountId": acc_a,
        }),
    )
    .await;
    assert_eq!(rev_a["message"]["payload"]["revoked"], true);
    let close_a = tokio::time::timeout(Duration::from_secs(3), ws_a.next())
        .await
        .expect("ws_a close timeout")
        .expect("ws_a ended")
        .expect("ws_a frame");
    match close_a {
        Message::Close(Some(cf)) => assert_eq!(u16::from(cf.code), 4401),
        other => panic!("expected close 4401 for ws_a, got {other:?}"),
    }
    let evt_a = tokio::time::timeout(Duration::from_secs(1), rev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evt_a.principal_id(), Some(acc_a.as_str()));

    // 2. Revoke Bob's credential -> ws_b closes 4401, bus emits CredentialRevoked.
    let rev_b = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.credential.revoke.request",
            "requestId": "rev-b",
            "credentialId": cred_b,
        }),
    )
    .await;
    assert_eq!(rev_b["message"]["payload"]["revoked"], true);
    let close_b = tokio::time::timeout(Duration::from_secs(3), ws_b.next())
        .await
        .expect("ws_b close timeout")
        .expect("ws_b ended")
        .expect("ws_b frame");
    match close_b {
        Message::Close(Some(cf)) => assert_eq!(u16::from(cf.code), 4401),
        other => panic!("expected close 4401 for ws_b, got {other:?}"),
    }
    let evt_b = tokio::time::timeout(Duration::from_secs(1), rev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evt_b.credential_id(), Some(cred_b.as_str()));

    // 3. Evict Carol's session -> ws_c closes 4401, bus emits SessionEvicted.
    let ev_c = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.session.evict.request",
            "requestId": "ev-c",
            "sessionId": sess_c,
        }),
    )
    .await;
    assert_eq!(ev_c["message"]["payload"]["evicted"], 1);
    let close_c = tokio::time::timeout(Duration::from_secs(3), ws_c.next())
        .await
        .expect("ws_c close timeout")
        .expect("ws_c ended")
        .expect("ws_c frame");
    match close_c {
        Message::Close(Some(cf)) => assert_eq!(u16::from(cf.code), 4401),
        other => panic!("expected close 4401 for ws_c, got {other:?}"),
    }
    let evt_c = tokio::time::timeout(Duration::from_secs(1), rev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evt_c.session_id(), Some(sess_c.as_str()));

    // Owner session remains healthy and unaffected!
    let pong = send_rpc(
        &mut owner_ws,
        json!({ "type": "ping", "requestId": "still-alive", "clientSentAt": 7 }),
    )
    .await;
    assert_eq!(pong["message"]["type"], "pong");

    server.shutdown().await;
}

#[tokio::test]
async fn invite_links_compose_app_relay_and_filter_unspecified_direct() {
    use lyrel_protocol::connection_offer::{ConnectionOffer, encode_connection_offer};
    use lyrel_protocol::invite_links::DirectEndpoint;

    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-links").await;

    let offer = ConnectionOffer::new_v2(
        "srv_ticket02_test",
        state.access.daemon_public_key_b64(),
        "relay.example.test:443",
        Some(true),
        None,
    )
    .unwrap();
    let encoded_offer = encode_connection_offer(&offer).unwrap();
    state.set_relay_pairing_url(Some(format!(
        "https://app.lyrel.test/#offer={encoded_offer}"
    )));
    state.set_advertised_direct_endpoint(Some(DirectEndpoint {
        host_port: "192.0.2.42:6789".to_owned(),
        use_tls: false,
    }));

    let created = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "lnk-1",
            "targetKind": "new_account",
            "targetLabel": "Remote Laptop",
            "targetPermissions": PermissionPreset::Operator.expand(),
        }),
    )
    .await;
    let links = &created["message"]["payload"]["links"];
    let app = links["app"].as_str().expect("app link");
    let relay = links["relay"].as_str().expect("relay link");
    let direct = links["direct"].as_str().expect("direct link");
    assert!(app.starts_with("https://app.lyrel.test/#offer="));
    assert!(relay.contains("security=protected"));
    assert!(relay.contains("invite="));
    assert!(direct.starts_with("tcp://192.0.2.42:6789?invite="));

    // Unspecified wildcard address omits `direct` link.
    state.set_advertised_direct_endpoint(Some(DirectEndpoint {
        host_port: "0.0.0.0:6789".to_owned(),
        use_tls: false,
    }));
    let created_unspec = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "lnk-2",
            "targetKind": "new_account",
            "targetLabel": "Wildcard Test",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    assert!(created_unspec["message"]["payload"]["links"]["direct"].is_null());

    server.shutdown().await;
}

#[tokio::test]
async fn policy_relay_lock_and_password_change_emit_revocation_events() {
    use lyrel_daemon::access::{AccessTransport, AdmissionSessionKind};
    use lyrel_daemon::revocation::RevocationEvent;

    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home).await;
    let mut rev_rx = state.revocation.subscribe();
    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-pw-relay").await;

    // Register a synthetic unprotected relay session and a password-only session on the registry.
    let relay_tok = state.active_sessions.register_session(
        "owner".to_owned(),
        AdmissionSessionKind::OpenMode,
        AccessTransport::Relay,
    );
    let pw_tok = state.active_sessions.register_session(
        "owner".to_owned(),
        AdmissionSessionKind::PasswordOnly,
        AccessTransport::Direct,
    );

    // Tightening relay_requires_auth evicts unprotected relay sessions and broadcasts event.
    let tightened = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.policy.set.request",
            "requestId": "tight-1",
            "relayRequiresAuth": true,
        }),
    )
    .await;
    assert_eq!(
        tightened["message"]["payload"]["disconnectedSessionCount"],
        1
    );
    assert!(relay_tok.cancel.is_cancelled());
    assert!(!pw_tok.cancel.is_cancelled());
    let evt1 = tokio::time::timeout(Duration::from_secs(1), rev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        evt1,
        RevocationEvent::UnprotectedRelayRevoked { .. }
    ));

    // Setting host password evicts PasswordOnly session and broadcasts PasswordChanged.
    let evicted = state
        .access
        .set_host_password(true, None, Some("s3cr3t-pass"), &state.active_sessions)
        .await
        .unwrap();
    assert_eq!(evicted, 1);
    assert!(pw_tok.cancel.is_cancelled());
    let evt2 = tokio::time::timeout(Duration::from_secs(1), rev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        evt2,
        RevocationEvent::PasswordChanged { removed: false, .. }
    ));

    server.shutdown().await;
}

#[tokio::test]
async fn owner_account_cannot_be_revoked_and_avatar_default_clears() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server(&home).await;
    let (mut owner_ws, _) = connect_open(server.local_addr(), "owner-guard").await;

    // Built-in owner cannot be revoked.
    let rev_owner = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.account.revoke.request",
            "requestId": "no-owner-rev",
            "accountId": "owner",
        }),
    )
    .await;
    assert_eq!(rev_owner["message"]["type"], "rpc_error");
    assert_eq!(rev_owner["message"]["payload"]["code"], "permission_denied");

    // Set then clear avatar via source: { type: "default" }.
    let png_b64 = tiny_png_1x1_b64();
    let set = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.set.request",
            "requestId": "av-s1",
            "source": { "type": "upload", "data": png_b64 },
        }),
    )
    .await;
    assert!(
        set["message"]["payload"]["avatarRevision"]
            .as_str()
            .is_some_and(|s| s.starts_with("custom:"))
    );

    let cleared = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.set.request",
            "requestId": "av-clr",
            "source": { "type": "default" },
        }),
    )
    .await;
    assert!(cleared["message"]["payload"]["avatarRevision"].is_null());

    let got = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.account.avatar.get.request",
            "requestId": "av-g2",
            "accountId": "owner",
        }),
    )
    .await;
    assert!(got["message"]["payload"]["avatarRevision"].is_null());
    assert!(got["message"]["payload"]["avatar"].is_null());

    // Verify access.session.evict rejects both/neither sessionId and accountId.
    let bad_ev = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.session.evict.request",
            "requestId": "ev-bad",
            "sessionId": "sess_1",
            "accountId": "owner",
        }),
    )
    .await;
    assert_eq!(bad_ev["message"]["type"], "rpc_error");
    assert_eq!(bad_ev["message"]["payload"]["code"], "invalid_request");

    server.shutdown().await;
}

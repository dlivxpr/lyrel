//! Seam 1 end-to-end tests for Slice 8 Ticket 06:
//! - All 7 inbound / 9 outbound `Authentication` Session RPCs (multi-source listing, interactive
//!   `start -> observe_attempt -> input -> complete`, `cancel`, `disconnect`, `revoke`,
//!   `sources.update` / `attempt.update`, authorization enforcement, `requires_local_client`,
//!   client disconnect cleanup, plugin exit cleanup, and secret non-leakage).
//! - Plugin `AccessAuthenticator` replacing `NoopSignInPluginHook` at Step ② of `AccessService`
//!   (allow / deny / abstain, multi-authenticator order, `plugin:<id>` impersonation hard-reject,
//!   and `PasswordAttemptLimiter` queue-full `1013` fast-fail BEFORE invoking Step ②).
//! - Plugin read-only `UsageSource` bridged into `UsageService` (strictly skipped when
//!   **Check usage** is disabled, executes `discover`/`fetch` with secret redaction when enabled,
//!   rejects protected built-in IDs, removes on plugin exit, and fires ZERO lifecycle hooks).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, AccessTransport, ActiveSessionRegistry, AdmissionDecision,
    DaemonKeyPair, HelloRejectionSpec, InvitationTarget, NoopSignInPluginHook, SignInPluginOutcome,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::{
    AccessAuthenticatorBackend, AuthFuture, AuthSourceError, AuthenticationSourceBackend,
    DynamicUsageSource, PluginEventSink, PluginExitStatus, PluginProcessHandle,
};
use lyrel_daemon::usage::service::ListReportsOptions;
use lyrel_daemon::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageLoginErrorEntry,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_plugin_sdk::extensions::{AccessAuthenticatorDescriptor, AuthenticationSourceDescriptor};
use lyrel_plugin_sdk::protocol::IpcControlMessage;
use lyrel_protocol::binary::plugin::PluginFrame;
use lyrel_protocol::envelope::{DaemonPermission, WsClientType, WsHelloAuth, WsHelloMessage};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::authentication::{
    AuthenticationAttempt, AuthenticationAttemptState, AuthenticationMethod,
    AuthenticationMethodKind, AuthenticationPrompt, AuthenticationPromptKind,
    AuthenticationSourceStatus,
};
use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageDetail, ProviderUsageWindow, UsageEntryReport,
    UsageLoginErrorReport, UsageProblem, UsageReport,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn build_state(
    home: &TempDir,
    config_json: Option<Value>,
    limiter_cfg: PasswordAttemptLimiterConfig,
) -> Arc<SharedDaemonState> {
    if let Some(cfg) = config_json {
        std::fs::write(
            home.path().join("lyrel.json"),
            serde_json::to_string(&cfg).unwrap(),
        )
        .unwrap();
    }
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(limiter_cfg));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_slice8_auth_usage".to_owned(),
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

fn http_config() -> HttpServerConfig {
    HttpServerConfig {
        server_id: "srv_slice8_auth_usage".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    }
}

async fn start_server(state: Arc<SharedDaemonState>) -> DaemonHttpServer {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    DaemonHttpServer::bind(addr, state, http_config())
        .await
        .expect("DaemonHttpServer::bind")
}

async fn recv_json(ws: &mut WsStream) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = ws.next().await {
            let msg = frame.expect("ws frame");
            if let Message::Text(text) = msg {
                return serde_json::from_str::<Value>(&text).expect("valid JSON");
            }
        }
        panic!("ws closed before receiving JSON frame");
    })
    .await
    .expect("timed out waiting for JSON frame")
}

async fn send_session(ws: &mut WsStream, msg: Value) {
    let wrapped = json!({
        "type": "session",
        "message": msg
    });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
}

async fn recv_both(ws: &mut WsStream, type_a: &str, type_b: &str) -> (Value, Value) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut a = None;
        let mut b = None;
        while a.is_none() || b.is_none() {
            let msg = recv_json(ws).await;
            let inner = if msg["type"] == "session" {
                &msg["message"]
            } else {
                &msg
            };
            if inner["type"] == type_a && a.is_none() {
                a = Some(inner.clone());
            } else if inner["type"] == type_b && b.is_none() {
                b = Some(inner.clone());
            }
        }
        (a.unwrap(), b.unwrap())
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for '{type_a}' and '{type_b}'"))
}

async fn recv_matching(ws: &mut WsStream, expected_type: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = recv_json(ws).await;
            if msg["type"] == "session" && msg["message"]["type"] == expected_type {
                return msg["message"].clone();
            }
            if msg["type"] == expected_type {
                return msg;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for message type '{expected_type}'"))
}

async fn connect_open_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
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
    let server_info = recv_json(&mut ws).await;
    (ws, server_info)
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

struct StubAuthBackend {
    next_seq: AtomicUsize,
    expected_secret: String,
    cancelled_attempts: Mutex<Vec<String>>,
    disconnected_sources: Mutex<Vec<String>>,
    revoked_sources: Mutex<Vec<String>>,
}

impl StubAuthBackend {
    fn new(expected_secret: &str) -> Self {
        Self {
            next_seq: AtomicUsize::new(1),
            expected_secret: expected_secret.to_owned(),
            cancelled_attempts: Mutex::new(Vec::new()),
            disconnected_sources: Mutex::new(Vec::new()),
            revoked_sources: Mutex::new(Vec::new()),
        }
    }
}

impl AuthenticationSourceBackend for StubAuthBackend {
    fn start<'a>(
        &'a self,
        source_id: &'a str,
        method_id: &'a str,
        _is_local_client: bool,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let source_id = source_id.to_owned();
        let method_id = method_id.to_owned();
        Box::pin(async move {
            Ok(AuthenticationAttempt {
                id: format!("att_{seq}"),
                state: AuthenticationAttemptState::Waiting,
                source_id: Some(source_id),
                method_id: Some(method_id),
                prompt: Some(AuthenticationPrompt {
                    id: "prompt_api_key".to_owned(),
                    kind: AuthenticationPromptKind::Secret,
                    label: "API Key".to_owned(),
                    message: Some("Enter your API key".to_owned()),
                    url: None,
                    user_code: None,
                    placeholder: None,
                    expires_at: None,
                }),
                message: Some("waiting for api key".to_owned()),
                error: None,
                updated_at: None,
            })
        })
    }

    fn input<'a>(
        &'a self,
        source_id: &'a str,
        attempt_id: &'a str,
        _prompt_id: &'a str,
        value: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
        let ok = value == self.expected_secret;
        let source_id = source_id.to_owned();
        let attempt_id = attempt_id.to_owned();
        Box::pin(async move {
            if ok {
                Ok(AuthenticationAttempt {
                    id: attempt_id,
                    state: AuthenticationAttemptState::Succeeded,
                    source_id: Some(source_id),
                    method_id: None,
                    prompt: None,
                    message: Some("connected".to_owned()),
                    error: None,
                    updated_at: None,
                })
            } else {
                Err(AuthSourceError::new("invalid_credentials", "wrong api key"))
            }
        })
    }

    fn cancel<'a>(
        &'a self,
        _source_id: &'a str,
        attempt_id: &'a str,
    ) -> AuthFuture<'a, Result<(), AuthSourceError>> {
        self.cancelled_attempts
            .lock()
            .unwrap()
            .push(attempt_id.to_owned());
        Box::pin(async { Ok(()) })
    }

    fn disconnect<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
        self.disconnected_sources
            .lock()
            .unwrap()
            .push(source_id.to_owned());
        Box::pin(async { Ok(AuthenticationSourceStatus::Disconnected) })
    }

    fn revoke<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
        self.revoked_sources
            .lock()
            .unwrap()
            .push(source_id.to_owned());
        Box::pin(async { Ok(AuthenticationSourceStatus::Revoked) })
    }
}

fn sso_descriptor(id: &str, label: &str, local_only: bool) -> AuthenticationSourceDescriptor {
    AuthenticationSourceDescriptor {
        id: id.to_owned(),
        label: label.to_owned(),
        description: Some("Enterprise SSO".to_owned()),
        methods: vec![AuthenticationMethod {
            id: "api_key".to_owned(),
            label: "API Key".to_owned(),
            kind: AuthenticationMethodKind::ApiKey,
            description: None,
            requires_local_client: local_only.then_some(true),
        }],
    }
}

#[tokio::test]
async fn authentication_rpcs_cover_full_7_in_9_out_lifecycle_authz_and_cleanup() {
    let tmp = TempDir::new().unwrap();
    let state = build_state(
        &tmp,
        Some(json!({ "pluginsEnabled": true })),
        PasswordAttemptLimiterConfig::default(),
    );
    let server = start_server(Arc::clone(&state)).await;
    let addr = server.local_addr();

    let secret_value = "sk-super-secret-auth-key-987654";
    let backend_a = Arc::new(StubAuthBackend::new(secret_value));
    let backend_b = Arc::new(StubAuthBackend::new("other-secret"));

    let auth_sources = state.plugins.auth_sources();
    auth_sources
        .register_source(
            "plugin-alpha",
            1,
            sso_descriptor("corp-sso", "Corp SSO", false),
            AuthenticationSourceStatus::Disconnected,
            Arc::clone(&backend_a) as Arc<dyn AuthenticationSourceBackend>,
        )
        .unwrap();
    // Cross-plugin ID collision must be rejected.
    let collide_err = auth_sources
        .register_source(
            "plugin-evil",
            9,
            sso_descriptor("corp-sso", "Hijacked", false),
            AuthenticationSourceStatus::Connected,
            Arc::clone(&backend_b) as Arc<dyn AuthenticationSourceBackend>,
        )
        .expect_err("cross-plugin source hijacking must fail");
    assert_eq!(collide_err.code, "source_id_conflict");

    auth_sources
        .register_source(
            "plugin-beta",
            2,
            sso_descriptor("local-cli-auth", "Local CLI", true),
            AuthenticationSourceStatus::Disconnected,
            Arc::clone(&backend_b) as Arc<dyn AuthenticationSourceBackend>,
        )
        .unwrap();

    // 1. Admin client subscribes to sources and drives full interactive flow.
    let (mut admin_ws, info) = connect_open_ws(addr, "auth-admin").await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");

    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.list_sources.request",
            "requestId": "req_list_1",
            "subscribe": true
        }),
    )
    .await;
    let list_resp = recv_matching(&mut admin_ws, "authentication.list_sources.response").await;
    assert_eq!(list_resp["payload"]["requestId"], "req_list_1");
    assert!(list_resp["payload"]["subscriptionId"].is_string());
    let sources = list_resp["payload"]["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0]["id"], "corp-sso");
    assert_eq!(sources[1]["id"], "local-cli-auth");

    // 2. requires_local_client enforces locality hint (explicit false rejected; direct omitted allowed).
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_remote",
            "sourceId": "local-cli-auth",
            "methodId": "api_key",
            "isLocalClient": false
        }),
    )
    .await;
    let remote_err = recv_matching(&mut admin_ws, "authentication.start.response").await;
    assert_eq!(
        remote_err["payload"]["error"]["code"],
        "local_client_required"
    );

    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_local_default",
            "sourceId": "local-cli-auth",
            "methodId": "api_key"
        }),
    )
    .await;
    let local_ok = recv_matching(&mut admin_ws, "authentication.start.response").await;
    assert!(local_ok["payload"]["error"].is_null());
    let local_att = local_ok["payload"]["attempt"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.cancel.request",
            "requestId": "req_cancel_local_default",
            "attemptId": local_att
        }),
    )
    .await;
    let _ = recv_matching(&mut admin_ws, "authentication.cancel.response").await;

    // 3. Start -> observe_attempt -> wrong prompt_id -> valid secret input -> Succeeded + updates.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_1",
            "sourceId": "corp-sso",
            "methodId": "api_key",
            "isLocalClient": true
        }),
    )
    .await;
    let start_resp = recv_matching(&mut admin_ws, "authentication.start.response").await;
    assert!(start_resp["payload"]["error"].is_null());
    let attempt_id = start_resp["payload"]["attempt"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(start_resp["payload"]["attempt"]["state"], "waiting");

    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.observe_attempt.request",
            "requestId": "req_obs_1",
            "attemptId": attempt_id
        }),
    )
    .await;
    let obs_resp = recv_matching(&mut admin_ws, "authentication.observe_attempt.response").await;
    assert_eq!(obs_resp["payload"]["attempt"]["id"], attempt_id);
    assert!(obs_resp["payload"]["subscriptionId"].is_string());

    // Prompt mismatch rejected.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.input.request",
            "requestId": "req_in_bad",
            "attemptId": attempt_id,
            "promptId": "wrong_prompt",
            "value": secret_value
        }),
    )
    .await;
    let bad_in = recv_matching(&mut admin_ws, "authentication.input.response").await;
    assert_eq!(bad_in["payload"]["accepted"], false);
    assert_eq!(bad_in["payload"]["error"]["code"], "prompt_mismatch");

    // Valid secret completes attempt, emits attempt.update AND sources.update (connected).
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.input.request",
            "requestId": "req_in_ok",
            "attemptId": attempt_id,
            "promptId": "prompt_api_key",
            "value": secret_value
        }),
    )
    .await;
    let ok_in = recv_matching(&mut admin_ws, "authentication.input.response").await;
    assert_eq!(ok_in["payload"]["accepted"], true);
    assert_eq!(ok_in["payload"]["attempt"]["state"], "succeeded");

    let (att_upd, src_upd) = recv_both(
        &mut admin_ws,
        "authentication.attempt.update",
        "authentication.sources.update",
    )
    .await;
    assert_eq!(att_upd["payload"]["attempt"]["id"], attempt_id);
    assert_eq!(att_upd["payload"]["attempt"]["state"], "succeeded");
    let corp = src_upd["payload"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "corp-sso")
        .unwrap();
    assert_eq!(corp["status"], "connected");

    // Verify submitted secret was never written to plugin logs.
    let (logs, _) = state.plugins.get_logs("plugin-alpha");
    for entry in logs {
        assert!(!entry.message.contains(secret_value));
    }

    // 4. Cancel flow.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_cancel",
            "sourceId": "corp-sso",
            "methodId": "api_key"
        }),
    )
    .await;
    let cancel_att = recv_matching(&mut admin_ws, "authentication.start.response").await["payload"]
        ["attempt"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.observe_attempt.request",
            "requestId": "req_obs_cancel",
            "attemptId": cancel_att
        }),
    )
    .await;
    let _ = recv_matching(&mut admin_ws, "authentication.observe_attempt.response").await;

    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.cancel.request",
            "requestId": "req_cancel_1",
            "attemptId": cancel_att
        }),
    )
    .await;
    let cancel_resp = recv_matching(&mut admin_ws, "authentication.cancel.response").await;
    assert_eq!(cancel_resp["payload"]["cancelled"], true);
    let cancel_upd = recv_matching(&mut admin_ws, "authentication.attempt.update").await;
    assert_eq!(cancel_upd["payload"]["attempt"]["id"], cancel_att);
    assert_eq!(cancel_upd["payload"]["attempt"]["state"], "cancelled");

    // 5. Disconnect flow.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.disconnect.request",
            "requestId": "req_disc_1",
            "sourceId": "corp-sso"
        }),
    )
    .await;
    let disc_resp = recv_matching(&mut admin_ws, "authentication.disconnect.response").await;
    assert_eq!(disc_resp["payload"]["disconnected"], true);
    let disc_upd = recv_matching(&mut admin_ws, "authentication.sources.update").await;
    let corp_disc = disc_upd["payload"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "corp-sso")
        .unwrap();
    assert_eq!(corp_disc["status"], "disconnected");

    // 6. Revoke flow.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.revoke.request",
            "requestId": "req_rev_1",
            "sourceId": "corp-sso"
        }),
    )
    .await;
    let rev_resp = recv_matching(&mut admin_ws, "authentication.revoke.response").await;
    assert_eq!(rev_resp["payload"]["revoked"], true);
    let rev_upd = recv_matching(&mut admin_ws, "authentication.sources.update").await;
    let corp_rev = rev_upd["payload"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "corp-sso")
        .unwrap();
    assert_eq!(corp_rev["status"], "revoked");

    // 7. Client disconnect automatically cancels active attempt started by that client.
    let (mut client_b, _) = connect_open_ws(addr, "auth-temp-client").await;
    send_session(
        &mut client_b,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_temp",
            "sourceId": "corp-sso",
            "methodId": "api_key"
        }),
    )
    .await;
    let temp_att = recv_matching(&mut client_b, "authentication.start.response").await["payload"]
        ["attempt"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.observe_attempt.request",
            "requestId": "req_obs_temp",
            "attemptId": temp_att
        }),
    )
    .await;
    let _ = recv_matching(&mut admin_ws, "authentication.observe_attempt.response").await;

    client_b.close(None).await.unwrap();
    drop(client_b);
    let disc_cancel_upd = recv_matching(&mut admin_ws, "authentication.attempt.update").await;
    assert_eq!(disc_cancel_upd["payload"]["attempt"]["id"], temp_att);
    assert_eq!(disc_cancel_upd["payload"]["attempt"]["state"], "cancelled");

    // 8. Plugin exit fails in-flight attempts and broadcasts removal.
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.start.request",
            "requestId": "req_start_exit",
            "sourceId": "corp-sso",
            "methodId": "api_key"
        }),
    )
    .await;
    let exit_att = recv_matching(&mut admin_ws, "authentication.start.response").await["payload"]
        ["attempt"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut admin_ws,
        json!({
            "type": "authentication.observe_attempt.request",
            "requestId": "req_obs_exit",
            "attemptId": exit_att
        }),
    )
    .await;
    let _ = recv_matching(&mut admin_ws, "authentication.observe_attempt.response").await;

    auth_sources.on_plugin_stopped("plugin-alpha", 1);
    let (exit_src_upd, exit_att_upd) = recv_both(
        &mut admin_ws,
        "authentication.sources.update",
        "authentication.attempt.update",
    )
    .await;
    assert_eq!(
        exit_src_upd["payload"]["sources"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        exit_src_upd["payload"]["sources"][0]["id"],
        "local-cli-auth"
    );
    assert_eq!(exit_att_upd["payload"]["attempt"]["id"], exit_att);
    assert_eq!(exit_att_upd["payload"]["attempt"]["state"], "failed");

    // 9. AuthorizationService enforcement: DaemonRead-only client can list but cannot mutate.
    let invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "ReadOnly Viewer".to_owned(),
                permissions: vec![DaemonPermission::DaemonRead],
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .unwrap();
    let seed = [7u8; 32];
    let pk_b64 = ed25519_public_key_b64(&seed);
    let (mut ro_ws, ro_info) =
        connect_device_ws(addr, "ro-device", &seed, &pk_b64, Some(&invite.token)).await;
    assert_eq!(ro_info["message"]["payload"]["status"], "server_info");

    send_session(
        &mut ro_ws,
        json!({
            "type": "authentication.list_sources.request",
            "requestId": "ro_list"
        }),
    )
    .await;
    let ro_list = recv_matching(&mut ro_ws, "authentication.list_sources.response").await;
    assert_eq!(ro_list["payload"]["sources"].as_array().unwrap().len(), 1);

    for (req_id, payload) in [
        (
            "ro_start",
            json!({ "type": "authentication.start.request", "requestId": "ro_start", "sourceId": "local-cli-auth", "methodId": "api_key", "isLocalClient": true }),
        ),
        (
            "ro_obs",
            json!({ "type": "authentication.observe_attempt.request", "requestId": "ro_obs", "attemptId": "att_1" }),
        ),
        (
            "ro_in",
            json!({ "type": "authentication.input.request", "requestId": "ro_in", "attemptId": "att_1", "promptId": "p", "value": "v" }),
        ),
        (
            "ro_cancel",
            json!({ "type": "authentication.cancel.request", "requestId": "ro_cancel", "attemptId": "att_1" }),
        ),
        (
            "ro_disc",
            json!({ "type": "authentication.disconnect.request", "requestId": "ro_disc", "sourceId": "local-cli-auth" }),
        ),
        (
            "ro_rev",
            json!({ "type": "authentication.revoke.request", "requestId": "ro_rev", "sourceId": "local-cli-auth" }),
        ),
    ] {
        send_session(&mut ro_ws, payload).await;
        let err = recv_matching(&mut ro_ws, "rpc_error").await;
        assert_eq!(err["payload"]["requestId"], req_id);
        assert_eq!(err["payload"]["code"], "permission_denied");
    }

    assert!(!backend_a.cancelled_attempts.lock().unwrap().is_empty());
    assert_eq!(
        backend_a.disconnected_sources.lock().unwrap().as_slice(),
        &["corp-sso"]
    );
    assert_eq!(
        backend_a.revoked_sources.lock().unwrap().as_slice(),
        &["corp-sso"]
    );

    server.shutdown().await;
}

struct StubAccessBackend {
    calls: AtomicUsize,
    mode: &'static str,
}

impl AccessAuthenticatorBackend for StubAccessBackend {
    fn authenticate<'a>(
        &'a self,
        _authenticator_id: &'a str,
        hello: &'a WsHelloMessage,
        _transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let auth = hello.auth.clone();
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                "abstain" => SignInPluginOutcome::None,
                "token_router" => match auth {
                    Some(WsHelloAuth::Plugin {
                        payload: Some(map), ..
                    }) => match map.get("token").and_then(Value::as_str) {
                        Some("good-token") => SignInPluginOutcome::Allow {
                            account_id: "sso-alice".to_owned(),
                            label: "Alice SSO".to_owned(),
                            permissions: vec![DaemonPermission::DaemonRead],
                        },
                        Some("impersonate") => SignInPluginOutcome::Allow {
                            account_id: "plugin:evil".to_owned(),
                            label: "Evil".to_owned(),
                            permissions: vec![DaemonPermission::DaemonManage],
                        },
                        _ => SignInPluginOutcome::Deny(HelloRejectionSpec {
                            reason: "invalid_plugin_token".to_owned(),
                            accepts: vec!["plugin".to_owned()],
                            message: Some("plugin rejected token".to_owned()),
                            action: None,
                        }),
                    },
                    _ => SignInPluginOutcome::None,
                },
                _ => SignInPluginOutcome::None,
            }
        })
    }
}

#[tokio::test]
async fn access_authenticator_allow_deny_abstain_impersonation_and_1013_fast_fail_precedence() {
    let tmp = TempDir::new().unwrap();
    let state = build_state(
        &tmp,
        Some(json!({ "pluginsEnabled": true })),
        PasswordAttemptLimiterConfig {
            max_concurrent: 1,
            max_queued: 0,
            free_failures: 10,
            base_backoff_ms: 0,
            max_backoff_ms: 0,
            reset_window_ms: 60_000,
        },
    );
    state
        .access
        .set_policy(Some(AccessMode::Protected), None)
        .unwrap();
    state
        .access
        .set_host_password(
            true,
            None,
            Some("correct-horse-battery"),
            &state.active_sessions,
        )
        .await
        .unwrap();

    let first_abstain = Arc::new(StubAccessBackend {
        calls: AtomicUsize::new(0),
        mode: "abstain",
    });
    let second_router = Arc::new(StubAccessBackend {
        calls: AtomicUsize::new(0),
        mode: "token_router",
    });

    let registry = state.plugins.access_authenticators();
    registry
        .register_authenticator(
            "a-plugin",
            1,
            AccessAuthenticatorDescriptor {
                id: "first-abstain".to_owned(),
                label: "First".to_owned(),
                description: None,
            },
            Arc::clone(&first_abstain) as Arc<dyn AccessAuthenticatorBackend>,
        )
        .unwrap();
    registry
        .register_authenticator(
            "b-plugin",
            1,
            AccessAuthenticatorDescriptor {
                id: "second-router".to_owned(),
                label: "Second".to_owned(),
                description: None,
            },
            Arc::clone(&second_router) as Arc<dyn AccessAuthenticatorBackend>,
        )
        .unwrap();

    let server = start_server(Arc::clone(&state)).await;
    let addr = server.local_addr();

    // 1. Allow path (first abstains, second allows).
    let allow_hello = WsHelloMessage {
        session_permissions: None,
        routed: None,
        host_link: None,
        producer: None,
        client_id: "sso-client-1".to_owned(),
        client_type: WsClientType::Browser,
        protocol_version: i64::from(WS_PROTOCOL_VERSION),
        auth: Some(WsHelloAuth::Plugin {
            plugin_id: Some("b-plugin".to_owned()),
            payload: Some(BTreeMap::from([("token".to_owned(), json!("good-token"))])),
        }),
        device: None,
        invite: None,
        app_version: None,
        client_info: None,
        capabilities: None,
    };
    let decision = state
        .access
        .admit_network_hello(&allow_hello, AccessTransport::Direct, None)
        .await;
    assert_eq!(first_abstain.calls.load(Ordering::SeqCst), 1);
    assert_eq!(second_router.calls.load(Ordering::SeqCst), 1);
    match decision {
        AdmissionDecision::Admitted(adm) => {
            assert_eq!(adm.account_id, "sso-alice");
            assert_eq!(adm.permissions, vec![DaemonPermission::DaemonRead]);
        }
        other => panic!("expected Admitted, got {other:?}"),
    }

    // 2. Deny path.
    let deny_hello = WsHelloMessage {
        auth: Some(WsHelloAuth::Plugin {
            plugin_id: Some("b-plugin".to_owned()),
            payload: Some(BTreeMap::from([("token".to_owned(), json!("bad-token"))])),
        }),
        ..allow_hello.clone()
    };
    match state
        .access
        .admit_network_hello(&deny_hello, AccessTransport::Direct, None)
        .await
    {
        AdmissionDecision::Rejected(spec) => {
            assert_eq!(spec.reason, "invalid_plugin_token");
            assert_eq!(spec.message.as_deref(), Some("plugin rejected token"));
        }
        other => panic!("expected Rejected, got {other:?}"),
    }

    // 3. Defense-in-depth: plugin attempting to return `plugin:<id>` is hard-rejected.
    let impersonate_hello = WsHelloMessage {
        auth: Some(WsHelloAuth::Plugin {
            plugin_id: Some("b-plugin".to_owned()),
            payload: Some(BTreeMap::from([("token".to_owned(), json!("impersonate"))])),
        }),
        ..allow_hello.clone()
    };
    match state
        .access
        .admit_network_hello(&impersonate_hello, AccessTransport::Direct, None)
        .await
    {
        AdmissionDecision::Rejected(spec) => assert_eq!(spec.reason, "reserved_identity"),
        other => panic!("expected reserved_identity rejection, got {other:?}"),
    }

    // 4. Abstain falls through to Step ④ (password_required).
    let abstain_hello = WsHelloMessage {
        auth: None,
        ..allow_hello.clone()
    };
    match state
        .access
        .admit_network_hello(&abstain_hello, AccessTransport::Direct, None)
        .await
    {
        AdmissionDecision::Rejected(spec) => assert_eq!(spec.reason, "password_required"),
        other => panic!("expected password_required, got {other:?}"),
    }

    // 5. CRITICAL: PasswordAttemptLimiter queue-full fast-fails with WS 1013 BEFORE calling Step ②.
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let limiter = Arc::clone(state.access.password_limiter());
    let started_bg = Arc::clone(&started);
    let release_bg = Arc::clone(&release);
    let holder = tokio::spawn(async move {
        let _ = limiter
            .run(|| async move {
                started_bg.notify_one();
                release_bg.notified().await;
                false
            })
            .await;
    });
    started.notified().await;

    let calls_before_first = first_abstain.calls.load(Ordering::SeqCst);
    let calls_before_second = second_router.calls.load(Ordering::SeqCst);

    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::Text(
        json!({
            "type": "hello",
            "clientId": "throttled-client",
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "auth": { "kind": "password", "password": "wrong-password" }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let close_code = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Close(Some(cf)) = frame {
                return cf.code;
            }
        }
        panic!("ws closed without explicit close frame");
    })
    .await
    .expect("timed out waiting for 1013 close frame");
    assert_eq!(close_code, CloseCode::Again); // 1013 Try Again Later

    // Step ② MUST NOT have been invoked!
    assert_eq!(
        first_abstain.calls.load(Ordering::SeqCst),
        calls_before_first
    );
    assert_eq!(
        second_router.calls.load(Ordering::SeqCst),
        calls_before_second
    );

    release.notify_one();
    holder.await.unwrap();
    server.shutdown().await;
}

struct RecordingPluginSink {
    control_count: AtomicUsize,
}

impl PluginEventSink for RecordingPluginSink {
    fn on_control_message(&self, _plugin_id: &str, _instance_id: u64, _msg: IpcControlMessage) {
        self.control_count.fetch_add(1, Ordering::SeqCst);
    }

    fn on_binary_frame(&self, _plugin_id: &str, _instance_id: u64, _frame: PluginFrame) {
        self.control_count.fetch_add(1, Ordering::SeqCst);
    }

    fn on_plugin_started(&self, _plugin_id: &str, _handle: Arc<PluginProcessHandle>) {}

    fn on_plugin_stopped(&self, _plugin_id: &str, _instance_id: u64, _status: &PluginExitStatus) {}
}

struct StubUsageSource {
    id: String,
    discover_calls: AtomicUsize,
    fetch_calls: AtomicUsize,
    secret_to_leak: String,
}

impl DynamicUsageSource for StubUsageSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn label(&self) -> &str {
        "Acme Quota"
    }

    fn icon(&self) -> &str {
        "acme-icon"
    }

    fn discover<'a>(
        &'a self,
        _scope: &'a UsageDiscoveryScope,
    ) -> UsageFuture<'a, UsageDiscoveryResult> {
        self.discover_calls.fetch_add(1, Ordering::SeqCst);
        let secret = self.secret_to_leak.clone();
        Box::pin(async move {
            UsageDiscoveryResult {
                accounts: vec![
                    UsageAccountRef::with_token(
                        "acct-ok",
                        Some(format!("User Bearer {secret}")),
                        "acct-ok",
                        secret.clone(),
                    ),
                    UsageAccountRef::with_token(
                        "acct-err",
                        Some("Error Account".to_owned()),
                        "acct-err",
                        secret.clone(),
                    ),
                    UsageAccountRef::with_token(
                        "acct-unavail",
                        Some("Unavail Account".to_owned()),
                        "acct-unavail",
                        secret.clone(),
                    ),
                ],
                login_errors: vec![UsageLoginErrorEntry {
                    harness: format!("store-{secret}"),
                    report: UsageLoginErrorReport::Error {
                        error: format!("failed reading token {secret}"),
                        retry_at: None,
                    },
                }],
            }
        })
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        _ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        self.fetch_calls.fetch_add(1, Ordering::SeqCst);
        let key = account.account_key.clone();
        let secret = self.secret_to_leak.clone();
        Box::pin(async move {
            match key.as_str() {
                "acct-ok" => UsageReport::Available(AvailableUsageReport {
                    plan_label: Some(format!("Pro {secret}")),
                    observed_at: None,
                    windows: vec![ProviderUsageWindow {
                        id: "daily".to_owned(),
                        label: "Daily".to_owned(),
                        short_label: None,
                        summary: Some(true),
                        used_pct: Some(42.0),
                        remaining_pct: None,
                        resets_at: None,
                        duration_seconds: None,
                        runs_out_at: None,
                        shortfall_pct: None,
                        tone: None,
                    }],
                    balances: None,
                    details: Some(vec![ProviderUsageDetail {
                        id: "note".to_owned(),
                        label: "Token".to_owned(),
                        value: format!("Bearer {secret}"),
                        tone: None,
                    }]),
                }),
                "acct-err" => UsageReport::Error {
                    error: format!("upstream 401 with key {secret}"),
                    retry_at: None,
                },
                _ => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: format!("no quota for {secret}"),
                    },
                },
            }
        })
    }
}

#[tokio::test]
async fn plugin_usage_source_gated_by_check_usage_redacts_secrets_and_fires_zero_hooks() {
    let tmp = TempDir::new().unwrap();
    let state = build_state(
        &tmp,
        Some(json!({
            "pluginsEnabled": true,
            "usage": { "enabled": false }
        })),
        PasswordAttemptLimiterConfig::default(),
    );

    let sink = Arc::new(RecordingPluginSink {
        control_count: AtomicUsize::new(0),
    });
    state
        .plugins
        .set_event_sink(Arc::clone(&sink) as Arc<dyn PluginEventSink>);

    let usage_registry = state.plugins.usage_sources();
    let leaked_secret = "sk-acme-usage-secret-value-4242";
    let stub = Arc::new(StubUsageSource {
        id: "acme-quota".to_owned(),
        discover_calls: AtomicUsize::new(0),
        fetch_calls: AtomicUsize::new(0),
        secret_to_leak: leaked_secret.to_owned(),
    });

    // Protected built-in usage source IDs must be rejected.
    for protected in ["claude", "openrouter-host", "codex-usage-source"] {
        let bad = Arc::new(StubUsageSource {
            id: protected.to_owned(),
            discover_calls: AtomicUsize::new(0),
            fetch_calls: AtomicUsize::new(0),
            secret_to_leak: "unused".to_owned(),
        });
        assert!(
            usage_registry
                .register_source("plugin-evil", 1, bad)
                .is_err(),
            "protected id '{protected}' must be rejected"
        );
    }

    usage_registry
        .register_source(
            "plugin-acme",
            10,
            Arc::clone(&stub) as Arc<dyn DynamicUsageSource>,
        )
        .unwrap();

    // 1. Check usage disabled -> NEVER calls discover or fetch.
    let mut disabled_entries = Vec::new();
    state
        .usage
        .list_reports(ListReportsOptions::default(), |e| disabled_entries.push(e))
        .await
        .unwrap();
    assert!(disabled_entries.is_empty());
    assert_eq!(stub.discover_calls.load(Ordering::SeqCst), 0);
    assert_eq!(stub.fetch_calls.load(Ordering::SeqCst), 0);
    let (_, legacy_disabled) = state.usage.list_legacy_provider_usage().await;
    assert!(legacy_disabled.is_empty());
    assert_eq!(stub.discover_calls.load(Ordering::SeqCst), 0);
    assert_eq!(stub.fetch_calls.load(Ordering::SeqCst), 0);

    // 2. Enable Check usage -> executes discover & fetch, redacts secrets everywhere, zero hooks.
    state
        .daemon_config
        .apply_patch(&json!({ "usage": { "enabled": true } }))
        .unwrap();

    let mut entries = Vec::new();
    state
        .usage
        .list_reports(ListReportsOptions::default(), |e| entries.push(e))
        .await
        .unwrap();

    assert_eq!(stub.discover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(stub.fetch_calls.load(Ordering::SeqCst), 3);
    assert_eq!(sink.control_count.load(Ordering::SeqCst), 0);

    let acme_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.source_id == "acme-quota")
        .collect();
    assert_eq!(acme_entries.len(), 3);

    for entry in &acme_entries {
        assert!(entry.id.starts_with("acme-quota:"));
        let serialized = serde_json::to_string(entry).unwrap();
        assert!(
            !serialized.contains(leaked_secret),
            "secret leaked in usage report JSON: {serialized}"
        );
        match &entry.report {
            UsageEntryReport::Available(avail) => {
                assert!(avail.plan_label.as_deref().unwrap().contains("[REDACTED]"));
                assert!(
                    avail.details.as_ref().unwrap()[0]
                        .value
                        .contains("[REDACTED]")
                );
            }
            UsageEntryReport::Error { error, .. } => {
                assert!(error.contains("[REDACTED]"));
            }
            UsageEntryReport::Unavailable {
                problem: UsageProblem::NoQuota { detail },
            } => {
                assert!(detail.contains("[REDACTED]"));
            }
            other => panic!("unexpected usage entry report: {other:?}"),
        }
    }

    // 3. Stopping the owning plugin removes its usage source cleanly.
    usage_registry.on_plugin_stopped("plugin-acme", 10);
    let mut after_stop = Vec::new();
    state
        .usage
        .list_reports(ListReportsOptions::default(), |e| after_stop.push(e))
        .await
        .unwrap();
    assert!(after_stop.iter().all(|e| e.source_id != "acme-quota"));
    assert_eq!(stub.discover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(sink.control_count.load(Ordering::SeqCst), 0);
}

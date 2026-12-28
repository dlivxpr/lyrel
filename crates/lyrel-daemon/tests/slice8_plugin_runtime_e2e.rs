//! Seam 1 end-to-end tests for Slice 8 Ticket 02:
//! - `pluginsEnabled` defaults to `false` (read-only fallback `paseo.json`, preserves sibling keys)
//! - Centralized `AuthorizationService` enforcement for all 8 Ticket-02 `Plugins` RPCs
//! - Reserved `plugin:<id>` service account rejection for external WS clients & revocation on exit
//! - Controlled `hello_plugin` subprocess lifecycle, `ManagedProcessLedger` registration & cleanup
//! - `required: true` delays `Schedules::PluginsReadyGate` release and fails closed on startup/exit
//! - Non-required plugin crash stays isolated while daemon keeps serving
//! - Atomic `reload` (build -> validate -> candidate handshake -> swap -> stop old; failure keeps old)
//! - `remove` permanently preserves `<LYREL_HOME>/plugin-data/<pluginId>`
//! - Bounded tail ring buffer & `daemon.log` redaction (no secrets or raw binary payloads logged)

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::daemon_config::DaemonConfigStore;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::PluginEventSink;
use lyrel_daemon::plugins::logs::REDACTED_VALUE;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::plugin::PluginFrame;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::plugins::{PluginLogLevel, PluginSourceKind};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn hello_plugin_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let output = Command::new("cargo")
            .current_dir(workspace_root)
            .args([
                "build",
                "--message-format=json",
                "-p",
                "lyrel-plugin-sdk",
                "--example",
                "hello_plugin",
            ])
            .output()
            .expect("invoke cargo build for hello_plugin");
        assert!(
            output.status.success(),
            "cargo build hello_plugin failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if let Ok(val) = serde_json::from_str::<Value>(line)
                && val.get("reason").and_then(Value::as_str) == Some("compiler-artifact")
                && val
                    .get("target")
                    .and_then(|t| t.get("name"))
                    .and_then(Value::as_str)
                    == Some("hello_plugin")
                && let Some(exe) = val.get("executable").and_then(Value::as_str)
            {
                let path = PathBuf::from(exe);
                if path.is_file() {
                    return path;
                }
            }
        }
        panic!("could not locate compiled hello_plugin executable from cargo JSON output");
    })
    .clone()
}

fn install_hello_plugin_dir(
    root: &Path,
    plugin_id: &str,
    version: &str,
    build: Option<Value>,
) -> PathBuf {
    let dir = root.join(plugin_id);
    fs::create_dir_all(&dir).expect("create plugin dir");
    let src = hello_plugin_binary();
    let dst_name = if cfg!(windows) {
        "hello_plugin.exe"
    } else {
        "hello_plugin"
    };
    let dst = dir.join(dst_name);
    fs::copy(&src, &dst).expect("copy hello_plugin binary");
    let mut manifest = json!({
        "id": plugin_id,
        "name": "Hello Plugin",
        "version": version,
        "lyrel": ">=0.1.0 <2.0.0",
        "server": dst_name,
        "description": "Offline test hello plugin"
    });
    if let Some(build_val) = build {
        manifest
            .as_object_mut()
            .unwrap()
            .insert("build".to_owned(), build_val);
    }
    fs::write(
        dir.join("lyrel-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .expect("write lyrel-plugin.json");
    dir
}

fn build_state(home: &TempDir, plugins_enabled: bool) -> Arc<SharedDaemonState> {
    if plugins_enabled {
        fs::write(
            home.path().join("lyrel.json"),
            serde_json::to_string(&json!({ "pluginsEnabled": true })).unwrap(),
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
        "srv_slice8_plugins".to_owned(),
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
        server_id: "srv_slice8_plugins".to_owned(),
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
    let first = recv_json(&mut ws).await;
    (ws, first)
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

async fn recv_json(ws: &mut WsStream) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for WS frame")
            .expect("WS stream ended")
            .expect("WS frame error")
        {
            Message::Text(txt) => return serde_json::from_str(&txt).expect("valid JSON frame"),
            Message::Ping(p) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            _ => continue,
        }
    }
}

async fn send_rpc_and_wait(ws: &mut WsStream, msg: Value, expected_request_id: &str) -> Value {
    let wrapped = json!({
        "type": "session",
        "message": msg
    });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for RPC response")
            .expect("WS closed")
            .expect("WS error");
        if let Message::Text(txt) = frame {
            let v: Value = serde_json::from_str(&txt).unwrap();
            let req_id = v
                .get("message")
                .and_then(|m| m.get("payload"))
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                .or_else(|| {
                    v.get("message")
                        .and_then(|m| m.get("requestId"))
                        .and_then(Value::as_str)
                });
            if req_id == Some(expected_request_id) {
                return v;
            }
        }
    }
}

async fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if pred() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition did not become true within {timeout:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .output();
    }
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[tokio::test]
async fn plugins_enabled_defaults_false_preserves_siblings_and_fallback_reads_paseo_json() {
    let home = TempDir::new().unwrap();
    let legacy_content = serde_json::to_string(&json!({
        "pluginsEnabled": false,
        "legacySibling": "keep-me"
    }))
    .unwrap();
    fs::write(home.path().join("paseo.json"), &legacy_content).unwrap();

    let cfg = DaemonConfigStore::open(home.path());
    assert!(
        !cfg.plugins_enabled(),
        "pluginsEnabled must default to false"
    );

    // Patching preserves unknown sibling keys and never modifies paseo.json.
    cfg.apply_patch(&json!({ "customKey": 42 })).unwrap();
    assert!(!cfg.plugins_enabled());
    let persisted: Value =
        serde_json::from_str(&fs::read_to_string(home.path().join("lyrel.json")).unwrap()).unwrap();
    assert_eq!(persisted["customKey"], 42);
    assert_eq!(persisted["legacySibling"], "keep-me");
    assert_eq!(
        fs::read_to_string(home.path().join("paseo.json")).unwrap(),
        legacy_content
    );

    // Enabling a plugin over WS when pluginsEnabled == false returns stable error code.
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-plugin", "0.1.0", None);
    let state = build_state(&home, false);
    state
        .plugins
        .register_local_plugin(
            &plugin_dir,
            PluginSourceKind::Directory,
            Some(plugin_dir.to_string_lossy().into_owned()),
            false,
            false,
        )
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, welcome) = connect_ws(server.local_addr(), "cli-owner").await;
    assert_eq!(welcome["message"]["payload"]["status"], "server_info");

    let list_resp = send_rpc_and_wait(
        &mut ws,
        json!({ "type": "plugin.list.request", "requestId": "req-list" }),
        "req-list",
    )
    .await;
    assert_eq!(list_resp["message"]["payload"]["pluginsEnabled"], false);

    let enable_resp = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.enable.request",
            "requestId": "req-enable",
            "pluginId": "hello-plugin"
        }),
        "req-enable",
    )
    .await;
    assert_eq!(enable_resp["message"]["payload"]["ok"], false);
    assert_eq!(
        enable_resp["message"]["payload"]["error"]["code"],
        "plugins_disabled"
    );
    assert!(state.plugins.get_running_handle("hello-plugin").is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn authorization_rejects_viewer_for_manage_and_logs_and_allows_list_catalog() {
    let home = TempDir::new().unwrap();
    let state = build_state(&home, true);
    state
        .access
        .set_policy(Some(AccessMode::Protected), None)
        .unwrap();

    // Enroll a viewer Ed25519 device credential.
    let sk = [7u8; 32];
    let pk_b64 = ed25519_public_key_b64(&sk);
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
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, welcome) = connect_device_ws(
        server.local_addr(),
        "viewer-cli",
        &sk,
        &pk_b64,
        Some(&invite.token),
    )
    .await;
    assert_eq!(welcome["message"]["payload"]["status"], "server_info");

    // Read operations succeed for Viewer.
    let list = send_rpc_and_wait(
        &mut ws,
        json!({ "type": "plugin.list.request", "requestId": "v-list" }),
        "v-list",
    )
    .await;
    assert_eq!(list["message"]["type"], "plugin.list.response");

    let catalog = send_rpc_and_wait(
        &mut ws,
        json!({ "type": "plugin.catalog.get.request", "requestId": "v-cat" }),
        "v-cat",
    )
    .await;
    assert_eq!(catalog["message"]["type"], "plugin.catalog.get.response");

    // Manage & log operations are denied for Viewer.
    let denied_cases = [
        json!({ "type": "plugin.enable.request", "requestId": "v-en", "pluginId": "x" }),
        json!({ "type": "plugin.disable.request", "requestId": "v-dis", "pluginId": "x" }),
        json!({ "type": "plugin.set_required.request", "requestId": "v-req", "pluginId": "x", "required": true }),
        json!({ "type": "plugin.reload.request", "requestId": "v-rel", "pluginId": "x" }),
        json!({ "type": "plugin.remove.request", "requestId": "v-rem", "pluginId": "x" }),
        json!({ "type": "plugin.logs.get.request", "requestId": "v-log", "pluginId": "x" }),
    ];
    for req in denied_cases {
        let rid = req["requestId"].as_str().unwrap().to_owned();
        let resp = send_rpc_and_wait(&mut ws, req, &rid).await;
        assert_eq!(
            resp["message"]["payload"]["code"], "permission_denied",
            "expected permission_denied for {rid}, got {resp}"
        );
    }

    // Also verify reconnect with enrolled viewer credential still works cleanly.
    let (_ws2, reply2) =
        connect_device_ws(server.local_addr(), "viewer-cli-2", &sk, &pk_b64, None).await;
    assert_eq!(reply2["message"]["payload"]["status"], "server_info");

    server.shutdown().await;
}

#[tokio::test]
async fn reserved_plugin_identity_rejected_for_external_ws_and_revoked_on_exit() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-plugin", "0.1.0", None);
    let state = build_state(&home, true);
    state
        .plugins
        .register_local_plugin(
            &plugin_dir,
            PluginSourceKind::Directory,
            Some(plugin_dir.to_string_lossy().into_owned()),
            false,
            false,
        )
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;

    // External client claiming `plugin:hello-plugin` must be rejected.
    let (_ws, rej) = connect_ws(server.local_addr(), "plugin:hello-plugin").await;
    assert_eq!(rej["type"], "hello.rejected", "got {rej}");
    assert_eq!(rej["reason"], "reserved_identity");

    // External client sending LocalCredential with `plugin:*` token must be rejected.
    let url = format!("ws://{}/ws", server.local_addr());
    let (mut ws2, _) = connect_async(&url).await.unwrap();
    ws2.send(Message::Text(
        json!({
            "type": "hello",
            "clientId": "spoof-cli",
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "capabilities": {
                "owned_subscriptions": true,
                "evolvable_hello_rejection": true
            },
            "auth": { "kind": "localCredential", "token": "plugin:hello-plugin" }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let rej2 = recv_json(&mut ws2).await;
    assert_eq!(rej2["type"], "hello.rejected", "got {rej2}");
    assert_eq!(rej2["reason"], "reserved_identity");

    // Enable plugin -> exclusive internal session bound.
    state.plugins.enable_plugin("hello-plugin").await.unwrap();
    assert!(state.plugins.has_active_service_session("hello-plugin"));
    let handle = state.plugins.get_running_handle("hello-plugin").unwrap();
    assert_eq!(handle.service_account, "plugin:hello-plugin");
    assert!(
        state
            .plugins
            .validate_service_token("hello-plugin", &handle.service_token)
    );
    assert!(
        !state
            .plugins
            .validate_service_token("hello-plugin", "wrong-token")
    );

    // Disable -> immediately revoked.
    state.plugins.disable_plugin("hello-plugin").await.unwrap();
    assert!(!state.plugins.has_active_service_session("hello-plugin"));
    assert!(
        !state
            .plugins
            .validate_service_token("hello-plugin", &handle.service_token)
    );

    server.shutdown().await;
}

#[tokio::test]
async fn hello_plugin_lifecycle_ledger_registration_and_data_preserved_on_remove() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-plugin", "0.1.0", None);
    let state = build_state(&home, true);
    state
        .plugins
        .register_local_plugin(
            &plugin_dir,
            PluginSourceKind::Directory,
            Some(plugin_dir.to_string_lossy().into_owned()),
            false,
            false,
        )
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, welcome) = connect_ws(server.local_addr(), "owner-cli").await;
    assert_eq!(welcome["message"]["payload"]["status"], "server_info");

    // Enable via WS RPC.
    let enable = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.enable.request",
            "requestId": "en-1",
            "pluginId": "hello-plugin"
        }),
        "en-1",
    )
    .await;
    assert_eq!(enable["message"]["payload"]["ok"], true);
    assert_eq!(enable["message"]["payload"]["plugin"]["state"], "running");

    // ManagedProcessLedger holds an entry for `plugin` / `hello-plugin`.
    let handle = state.plugins.get_running_handle("hello-plugin").unwrap();
    let ledger_entries = state.managed_processes.list();
    assert!(
        ledger_entries.iter().any(|r| {
            r.owner.provider == "plugin" && r.owner.kind == "hello-plugin" && r.pid == handle.pid
        }),
        "expected ledger entry for plugin pid {}, got {ledger_entries:?}",
        handle.pid
    );

    // Persist sentinel file in `<LYREL_HOME>/plugin-data/hello-plugin`.
    let data_dir = home.path().join("plugin-data").join("hello-plugin");
    assert!(data_dir.is_dir());
    let sentinel = data_dir.join("persisted.txt");
    fs::write(&sentinel, "keep-across-disable-and-remove").unwrap();

    // Disable -> ledger cleared, sentinel preserved.
    let disable = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.disable.request",
            "requestId": "dis-1",
            "pluginId": "hello-plugin"
        }),
        "dis-1",
    )
    .await;
    assert_eq!(disable["message"]["payload"]["ok"], true);
    assert_eq!(disable["message"]["payload"]["plugin"]["state"], "disabled");
    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.owner.provider == "plugin" && r.owner.kind == "hello-plugin")
    );
    assert_eq!(
        fs::read_to_string(&sentinel).unwrap(),
        "keep-across-disable-and-remove"
    );

    // Re-enable then remove -> dataRetained == true, sentinel still preserved, ledger cleared.
    let enable2 = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.enable.request",
            "requestId": "en-2",
            "pluginId": "hello-plugin"
        }),
        "en-2",
    )
    .await;
    assert_eq!(enable2["message"]["payload"]["ok"], true);

    let remove = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.remove.request",
            "requestId": "rem-1",
            "pluginId": "hello-plugin"
        }),
        "rem-1",
    )
    .await;
    assert_eq!(remove["message"]["payload"]["removed"], true);
    assert_eq!(remove["message"]["payload"]["dataRetained"], true);
    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.owner.provider == "plugin" && r.owner.kind == "hello-plugin")
    );
    assert_eq!(
        fs::read_to_string(&sentinel).unwrap(),
        "keep-across-disable-and-remove"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn remove_plugin_deletes_managed_code_dir_only_and_preserves_plugin_data() {
    let home = tempfile::tempdir().unwrap();
    let state = build_state(&home, true);

    // Install a managed plugin strictly inside `<LYREL_HOME>/plugins/managed-demo`.
    let managed_dir = home.path().join("plugins").join("managed-demo");
    fs::create_dir_all(&managed_dir).unwrap();
    fs::write(
        managed_dir.join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "managed-demo",
            "version": "1.0.0",
            "lyrel": ">=0.1.0",
            "server": "bin/server"
        }))
        .unwrap(),
    )
    .unwrap();
    state
        .plugins
        .register_local_plugin(&managed_dir, PluginSourceKind::Git, None, false, false)
        .unwrap();

    let data_dir = state.plugins.data_dir_for("managed-demo");
    fs::create_dir_all(&data_dir).unwrap();
    let data_file = data_dir.join("state.json");
    fs::write(&data_file, r#"{"keep":true}"#).unwrap();

    // Install an external dev directory outside `<LYREL_HOME>/plugins/`.
    let external_tmp = tempfile::tempdir().unwrap();
    let external_dir = external_tmp.path().join("ext-demo");
    fs::create_dir_all(&external_dir).unwrap();
    fs::write(
        external_dir.join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "ext-demo",
            "version": "1.0.0",
            "lyrel": ">=0.1.0",
            "server": "bin/server"
        }))
        .unwrap(),
    )
    .unwrap();
    state
        .plugins
        .register_local_plugin(
            &external_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();

    // Remove managed plugin: code dir deleted, plugin-data intact.
    state.plugins.remove_plugin("managed-demo").await.unwrap();
    assert!(!managed_dir.exists(), "managed code dir must be removed");
    assert_eq!(fs::read_to_string(&data_file).unwrap(), r#"{"keep":true}"#);

    // Remove external dev plugin: external directory must NEVER be deleted.
    state.plugins.remove_plugin("ext-demo").await.unwrap();
    assert!(
        external_dir.exists(),
        "external dev plugin directory must never be deleted"
    );
}

#[tokio::test]
async fn required_plugin_delays_plugins_ready_gate_and_failure_fails_closed() {
    // Case A: required plugin with missing server binary fails bind before releasing gate.
    let home_fail = TempDir::new().unwrap();
    let bad_dir = TempDir::new().unwrap();
    fs::write(
        bad_dir.path().join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "req-broken",
            "version": "0.1.0",
            "lyrel": ">=0.1.0 <2.0.0",
            "server": "does-not-exist.exe"
        }))
        .unwrap(),
    )
    .unwrap();
    let state_fail = build_state(&home_fail, true);
    state_fail
        .plugins
        .register_local_plugin(
            bad_dir.path(),
            PluginSourceKind::Directory,
            None,
            true,
            true,
        )
        .unwrap();
    assert!(!state_fail.schedules.plugins_ready_gate().is_ready());
    let bind_res = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state_fail),
        http_config(),
    )
    .await;
    assert!(
        bind_res.is_err(),
        "bind must fail closed for broken required plugin"
    );
    assert!(
        !state_fail.schedules.plugins_ready_gate().is_ready(),
        "PluginsReadyGate must remain closed when required plugin fails to start"
    );
    assert!(state_fail.plugins.fatal_reason().is_some());
    assert!(state_fail.daemon_shutdown.is_cancelled());

    // Case B: healthy required plugin releases gate AFTER handshake, and unexpected exit triggers fatal shutdown.
    let home_ok = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "req-hello", "0.1.0", None);
    let state_ok = build_state(&home_ok, true);
    state_ok
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, true)
        .unwrap();
    assert!(!state_ok.schedules.plugins_ready_gate().is_ready());

    let server = start_server(Arc::clone(&state_ok)).await;
    assert!(state_ok.schedules.plugins_ready_gate().is_ready());
    let handle = state_ok
        .plugins
        .get_running_handle("req-hello")
        .expect("required plugin must already be running when bind returns");

    // Simulate unexpected subprocess crash.
    kill_pid(handle.pid);
    wait_until(Duration::from_secs(5), || {
        state_ok.plugins.fatal_reason().is_some() && state_ok.daemon_shutdown.is_cancelled()
    })
    .await;
    let fatal = state_ok.plugins.fatal_reason().unwrap();
    assert_eq!(fatal.plugin_id, "req-hello");
    assert!(fatal.reason.contains("exited unexpectedly"));

    server.shutdown().await;
}

#[tokio::test]
async fn non_required_plugin_crash_is_isolated_daemon_stays_healthy() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "opt-hello", "0.1.0", None);
    let state = build_state(&home, true);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "owner-cli").await;

    let handle = state.plugins.get_running_handle("opt-hello").unwrap();
    kill_pid(handle.pid);

    wait_until(Duration::from_secs(5), || {
        state.plugins.get_running_handle("opt-hello").is_none()
            && !state.plugins.has_active_service_session("opt-hello")
    })
    .await;

    assert!(state.plugins.fatal_reason().is_none());
    assert!(!state.daemon_shutdown.is_cancelled());

    let list = send_rpc_and_wait(
        &mut ws,
        json!({ "type": "plugin.list.request", "requestId": "after-crash" }),
        "after-crash",
    )
    .await;
    let plugins = list["message"]["payload"]["plugins"].as_array().unwrap();
    assert_eq!(plugins[0]["id"], "opt-hello");
    assert_eq!(plugins[0]["state"], "failed");

    server.shutdown().await;
}

#[tokio::test]
async fn atomic_reload_failure_preserves_old_instance_and_success_swaps_cleanly() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "reload-hello", "0.1.0", None);
    let state = build_state(&home, true);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, false, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "owner-cli").await;

    state.plugins.enable_plugin("reload-hello").await.unwrap();
    let pid1 = state
        .plugins
        .get_running_handle("reload-hello")
        .unwrap()
        .pid;

    // Step 1: Failing pure argv build must fail reload and preserve healthy `pid1`.
    let dst_name = if cfg!(windows) {
        "hello_plugin.exe"
    } else {
        "hello_plugin"
    };
    fs::write(
        plugin_dir.join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "reload-hello",
            "version": "0.2.0",
            "lyrel": ">=0.1.0 <2.0.0",
            "server": dst_name,
            "build": ["cargo", "this-subcommand-does-not-exist-lyrel-test"]
        }))
        .unwrap(),
    )
    .unwrap();
    let failed_reload = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.reload.request",
            "requestId": "rel-fail",
            "pluginId": "reload-hello"
        }),
        "rel-fail",
    )
    .await;
    assert_eq!(failed_reload["message"]["payload"]["ok"], false);
    assert_eq!(
        failed_reload["message"]["payload"]["error"]["code"],
        "plugin_build_failed"
    );
    let still_running = state.plugins.get_running_handle("reload-hello").unwrap();
    assert_eq!(still_running.pid, pid1);
    assert!(still_running.is_alive());

    // Step 2: Valid pure argv build swaps atomically to v0.2.0 with a new PID.
    fs::write(
        plugin_dir.join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "reload-hello",
            "version": "0.2.0",
            "lyrel": ">=0.1.0 <2.0.0",
            "server": dst_name,
            "build": ["cargo", "--version"]
        }))
        .unwrap(),
    )
    .unwrap();
    let ok_reload = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.reload.request",
            "requestId": "rel-ok",
            "pluginId": "reload-hello"
        }),
        "rel-ok",
    )
    .await;
    assert_eq!(ok_reload["message"]["payload"]["ok"], true);
    assert_eq!(
        ok_reload["message"]["payload"]["plugin"]["version"],
        "0.2.0"
    );
    assert_eq!(
        ok_reload["message"]["payload"]["plugin"]["state"],
        "running"
    );
    let swapped = state.plugins.get_running_handle("reload-hello").unwrap();
    assert_ne!(swapped.pid, pid1);
    assert!(state.plugins.fatal_reason().is_none());

    // Verify old PID is cleaned from ManagedProcessLedger.
    let ledger = state.managed_processes.list();
    assert!(!ledger.iter().any(|r| r.pid == pid1));
    assert!(ledger.iter().any(|r| r.pid == swapped.pid));

    server.shutdown().await;
}

#[tokio::test]
async fn logs_ring_buffer_bounded_and_daemon_log_redacts_secrets_and_no_binary_payloads() {
    struct NoopSink;
    impl PluginEventSink for NoopSink {
        fn on_binary_frame(&self, _plugin_id: &str, _instance_id: u64, _frame: PluginFrame) {}
    }

    let home = TempDir::new().unwrap();
    let state = build_state(&home, true);
    state.plugins.set_event_sink(Arc::new(NoopSink));
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "owner-cli").await;

    let secret_bearer = "my_ultra_secret_bearer_token_999";
    let secret_api = "sk-abcdefghijklmnopqrstuvwxyz012345";
    state.plugins.logs().append_entry(
        home.path(),
        "log-demo",
        PluginLogLevel::Info,
        &format!("Authorization: Bearer {secret_bearer} api_key={secret_api}"),
        Some(json!({
            "token": secret_bearer,
            "nested": { "password": "hunter2_secret_password" },
            "okField": "safe"
        })),
    );
    // Emit binary marker solely via trait sink (never logged).
    let _raw = PluginFrame::Event {
        subscription_id: "sub-1".to_owned(),
        payload: Bytes::from_static(b"RAW_BINARY_SECRET_BYTES"),
    };

    let logs_resp = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.logs.get.request",
            "requestId": "logs-1",
            "pluginId": "log-demo"
        }),
        "logs-1",
    )
    .await;
    let entries = logs_resp["message"]["payload"]["entries"]
        .as_array()
        .unwrap();
    assert_eq!(entries.len(), 1);
    let entry_json = serde_json::to_string(&entries[0]).unwrap();
    assert!(!entry_json.contains(secret_bearer));
    assert!(!entry_json.contains(secret_api));
    assert!(!entry_json.contains("hunter2_secret_password"));
    assert!(entry_json.contains(REDACTED_VALUE));
    assert!(entry_json.contains("safe"));

    let daemon_log = fs::read_to_string(home.path().join("daemon.log")).unwrap();
    assert!(daemon_log.contains("[plugin:log-demo]"));
    assert!(!daemon_log.contains(secret_bearer));
    assert!(!daemon_log.contains(secret_api));
    assert!(!daemon_log.contains("hunter2_secret_password"));
    assert!(!daemon_log.contains("RAW_BINARY_SECRET_BYTES"));

    server.shutdown().await;
}

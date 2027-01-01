//! Seam 1 end-to-end tests for Slice 8 Ticket 03:
//! - JSON `plugin.rpc.invoke` & caller identity context (`account_id`, `client_id`, `is_local`)
//! - Zero-copy `0x22 Input` -> `0x21 Output` and `0x20 Event` binary round-trips
//! - Rejection of inbound `0x20`/`0x21` frames from WS clients
//! - Nested-bytes rejection in BOTH directions (WS -> Daemon -> Plugin & Plugin -> Daemon -> WS)
//! - Non-Hub `AuthorizationService` enforcement (Hub-only rejected on JSON, binary & notifications)
//! - Exclusive per-subscriber stream isolation (no implicit fan-out, independent cancel/disconnect/stop)
//! - Settings `ready` <-> `invalid` state machine with live IPC `SettingsUpdated` push
//! - Notifications end-to-end over IPC (`plugin.notification`, 60s dedup, scope burst 10 cap)
//! - Zero raw binary payload bytes in `daemon.log` or plugin tail logs

use std::collections::{HashSet, VecDeque};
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
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget,
    NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::ERR_NESTED_BYTES_FORBIDDEN;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_plugin_sdk::protocol::PluginSettingsState;
use lyrel_protocol::binary::plugin::{PluginFrame, decode_plugin_frame, encode_plugin_frame};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::plugins::PluginSourceKind;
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
    settings_schema: Option<Value>,
) -> PathBuf {
    let dir = root.join(plugin_id);
    fs::create_dir_all(&dir).expect("create plugin dir");
    let src = hello_plugin_binary();
    let dst_name = if cfg!(windows) {
        "hello_plugin.exe"
    } else {
        "hello_plugin"
    };
    fs::copy(&src, dir.join(dst_name)).expect("copy hello_plugin binary");
    let mut manifest = json!({
        "id": plugin_id,
        "name": "Hello Plugin",
        "version": "0.1.0",
        "lyrel": ">=0.1.0 <2.0.0",
        "server": dst_name,
        "description": "Offline test hello plugin"
    });
    if let Some(schema) = settings_schema {
        manifest
            .as_object_mut()
            .unwrap()
            .insert("settingsSchema".to_owned(), schema);
    }
    fs::write(
        dir.join("lyrel-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .expect("write lyrel-plugin.json");
    dir
}

fn build_state(home: &TempDir) -> Arc<SharedDaemonState> {
    fs::write(
        home.path().join("lyrel.json"),
        serde_json::to_string(&json!({ "pluginsEnabled": true })).unwrap(),
    )
    .unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_slice8_rpc".to_owned(),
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
        server_id: "srv_slice8_rpc".to_owned(),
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

struct TestWs {
    inner: WsStream,
    json_buf: VecDeque<Value>,
    bin_buf: VecDeque<PluginFrame>,
}

impl TestWs {
    fn new(inner: WsStream) -> Self {
        Self {
            inner,
            json_buf: VecDeque::new(),
            bin_buf: VecDeque::new(),
        }
    }

    async fn send_session(&mut self, msg: Value) {
        let wrapped = json!({ "type": "session", "message": msg });
        self.inner
            .send(Message::Text(wrapped.to_string().into()))
            .await
            .unwrap();
    }

    async fn send_binary(&mut self, data: Vec<u8>) {
        self.inner.send(Message::Binary(data.into())).await.unwrap();
    }

    async fn send_rpc_and_wait(&mut self, msg: Value, expected_request_id: &str) -> Value {
        self.send_session(msg).await;
        self.wait_for_json(|v| {
            v.get("message")
                .and_then(|m| m.get("payload"))
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                .or_else(|| {
                    v.get("message")
                        .and_then(|m| m.get("requestId"))
                        .and_then(Value::as_str)
                })
                == Some(expected_request_id)
        })
        .await
    }

    async fn wait_for_json(&mut self, mut pred: impl FnMut(&Value) -> bool) -> Value {
        if let Some(idx) = self.json_buf.iter().position(&mut pred) {
            return self.json_buf.remove(idx).unwrap();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let frame = tokio::time::timeout(remaining, self.inner.next())
                .await
                .expect("timed out waiting for matching JSON frame")
                .expect("WS closed")
                .expect("WS error");
            match frame {
                Message::Text(txt) => {
                    let v: Value = serde_json::from_str(&txt).unwrap();
                    if pred(&v) {
                        return v;
                    }
                    self.json_buf.push_back(v);
                }
                Message::Binary(bin) => {
                    let decoded = decode_plugin_frame(Bytes::from(bin.to_vec()))
                        .expect("decode plugin binary frame");
                    self.bin_buf.push_back(decoded);
                }
                Message::Ping(p) => {
                    let _ = self.inner.send(Message::Pong(p)).await;
                }
                _ => continue,
            }
        }
    }

    async fn wait_for_binary(&mut self) -> PluginFrame {
        if let Some(f) = self.bin_buf.pop_front() {
            return f;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let frame = tokio::time::timeout(remaining, self.inner.next())
                .await
                .expect("timed out waiting for binary frame")
                .expect("WS closed")
                .expect("WS error");
            match frame {
                Message::Binary(bin) => {
                    return decode_plugin_frame(Bytes::from(bin.to_vec()))
                        .expect("decode plugin binary frame");
                }
                Message::Text(txt) => {
                    let v: Value = serde_json::from_str(&txt).unwrap();
                    self.json_buf.push_back(v);
                }
                Message::Ping(p) => {
                    let _ = self.inner.send(Message::Pong(p)).await;
                }
                _ => continue,
            }
        }
    }

    async fn expect_no_matching_frame(
        &mut self,
        window: Duration,
        mut pred: impl FnMut(&Value) -> bool,
        mut bin_pred: impl FnMut(&PluginFrame) -> bool,
    ) {
        if let Some(bad) = self.json_buf.iter().find(|v| pred(v)) {
            panic!("unexpected buffered JSON frame arrived: {bad}");
        }
        if let Some(bad) = self.bin_buf.iter().find(|b| bin_pred(b)) {
            panic!("unexpected buffered binary frame arrived: {bad:?}");
        }
        let deadline = tokio::time::Instant::now() + window;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return;
            }
            match tokio::time::timeout(remaining, self.inner.next()).await {
                Err(_) => return,
                Ok(Some(Ok(Message::Text(txt)))) => {
                    let v: Value = serde_json::from_str(&txt).unwrap();
                    assert!(!pred(&v), "unexpected JSON frame arrived: {v}");
                    self.json_buf.push_back(v);
                }
                Ok(Some(Ok(Message::Binary(bin)))) => {
                    let decoded = decode_plugin_frame(Bytes::from(bin.to_vec())).unwrap();
                    assert!(
                        !bin_pred(&decoded),
                        "unexpected binary frame arrived: {decoded:?}"
                    );
                    self.bin_buf.push_back(decoded);
                }
                Ok(Some(Ok(_))) => continue,
                Ok(None) | Ok(Some(Err(_))) => return,
            }
        }
    }
}

async fn connect_ws(addr: SocketAddr, client_id: &str) -> (TestWs, Value) {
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
    (TestWs::new(ws), first)
}

async fn connect_device_ws(
    addr: SocketAddr,
    client_id: &str,
    signing_key: &[u8; 32],
    invite: &str,
) -> (TestWs, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let pk_b64 = ed25519_public_key_b64(signing_key);
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "browser",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "invite": invite,
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pk_b64,
            "label": client_id
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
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
    (TestWs::new(ws), reply)
}

async fn recv_json(ws: &mut WsStream) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for WS JSON frame")
            .expect("WS stream ended")
            .expect("WS frame error")
        {
            Message::Text(txt) => return serde_json::from_str(&txt).expect("valid JSON"),
            Message::Ping(p) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            _ => continue,
        }
    }
}

async fn send_session(ws: &mut TestWs, msg: Value) {
    ws.send_session(msg).await;
}

async fn send_rpc_and_wait(ws: &mut TestWs, msg: Value, expected_request_id: &str) -> Value {
    ws.send_rpc_and_wait(msg, expected_request_id).await
}

async fn wait_for_json(ws: &mut TestWs, pred: impl FnMut(&Value) -> bool) -> Value {
    ws.wait_for_json(pred).await
}

async fn wait_for_binary(ws: &mut TestWs) -> PluginFrame {
    ws.wait_for_binary().await
}

async fn expect_no_matching_frame(
    ws: &mut TestWs,
    window: Duration,
    pred: impl FnMut(&Value) -> bool,
    bin_pred: impl FnMut(&PluginFrame) -> bool,
) {
    ws.expect_no_matching_frame(window, pred, bin_pred).await;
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
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn json_rpc_binary_roundtrip_and_zero_binary_logging() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-rpc", None);
    let state = build_state(&home);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, welcome) = connect_ws(server.local_addr(), "rpc-owner").await;
    assert_eq!(welcome["message"]["payload"]["status"], "server_info");

    // JSON RPC invoke forwards caller identity & origin context.
    let echo = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "rpc-1",
            "pluginId": "hello-rpc",
            "method": "hello.echo",
            "input": { "greeting": "hi" }
        }),
        "rpc-1",
    )
    .await;
    assert_eq!(echo["message"]["type"], "plugin.rpc.invoke.response");
    assert_eq!(echo["message"]["payload"]["pluginId"], "hello-rpc");
    assert!(echo["message"]["payload"]["error"].is_null());
    let result = &echo["message"]["payload"]["result"];
    assert_eq!(result["pluginId"], "hello-rpc");
    assert_eq!(result["input"]["greeting"], "hi");
    assert!(result["caller"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(
        result["callerClientId"]
            .as_str()
            .is_some_and(|s| s.starts_with("sess_"))
    );
    assert_eq!(result["callerIsLocal"], true);

    // Zero-copy 0x22 Input -> 0x21 Output binary echo with sentinel bytes that must NOT appear in logs.
    let secret_marker = b"RAW_BIN_SENTINEL_0x22_NO_LOG_EVER_\xde\xad\xbe\xef";
    let input_frame = encode_plugin_frame(&PluginFrame::Input {
        request_id: "bin-req-1".to_owned(),
        plugin_id: "hello-rpc".to_owned(),
        method: "hello.binary_echo".to_owned(),
        payload: Bytes::from_static(secret_marker),
    })
    .unwrap();
    ws.send_binary(input_frame.to_vec()).await;
    match wait_for_binary(&mut ws).await {
        PluginFrame::Output {
            request_id,
            payload,
        } => {
            assert_eq!(request_id, "bin-req-1");
            assert_eq!(payload.as_ref(), secret_marker);
        }
        other => panic!("expected 0x21 Output frame, got {other:?}"),
    }
    // Confirm no JSON response follows a successful 0x21 Output frame.
    expect_no_matching_frame(
        &mut ws,
        Duration::from_millis(120),
        |v| v["message"]["payload"]["requestId"] == "bin-req-1",
        |_| false,
    )
    .await;

    // Inbound 0x21 Output from client must be rejected cleanly.
    let forbidden_output = encode_plugin_frame(&PluginFrame::Output {
        request_id: "bad-dir-1".to_owned(),
        payload: Bytes::from_static(b"nope"),
    })
    .unwrap();
    ws.send_binary(forbidden_output.to_vec()).await;
    let bad_dir_resp = wait_for_json(&mut ws, |v| {
        v["message"]["payload"]["requestId"] == "bad-dir-1"
    })
    .await;
    assert_eq!(
        bad_dir_resp["message"]["payload"]["error"]["code"],
        "invalid_binary_frame"
    );

    // Confirm zero raw binary sentinel bytes appear in plugin tail logs or daemon.log.
    let logs = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.logs.get.request",
            "requestId": "logs-check",
            "pluginId": "hello-rpc"
        }),
        "logs-check",
    )
    .await;
    let logs_text = serde_json::to_string(&logs).unwrap();
    assert!(!logs_text.contains("RAW_BIN_SENTINEL_0x22_NO_LOG_EVER"));
    if let Ok(daemon_log) = fs::read_to_string(home.path().join("daemon.log")) {
        assert!(!daemon_log.contains("RAW_BIN_SENTINEL_0x22_NO_LOG_EVER"));
    }

    server.shutdown().await;
}

#[tokio::test]
async fn nested_bytes_rejected_both_ws_to_plugin_and_plugin_to_ws() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-nested", None);
    let state = build_state(&home);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "nested-owner").await;

    // WS -> Daemon invoke containing JS Buffer JSON object rejected immediately.
    let inv_bad = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "nest-in-1",
            "pluginId": "hello-nested",
            "method": "hello.echo",
            "input": { "blob": { "type": "Buffer", "data": [1, 2, 3] } }
        }),
        "nest-in-1",
    )
    .await;
    assert_eq!(
        inv_bad["message"]["payload"]["error"]["code"],
        ERR_NESTED_BYTES_FORBIDDEN
    );

    // WS -> Daemon subscribe containing `$bytes` rejected immediately.
    let sub_bad = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "nest-sub-1",
            "pluginId": "hello-nested",
            "method": "hello.stream",
            "input": { "items": [{ "$bytes": "deadbeef" }] }
        }),
        "nest-sub-1",
    )
    .await;
    assert_eq!(sub_bad["message"]["payload"]["ok"], false);
    assert_eq!(
        sub_bad["message"]["payload"]["error"]["code"],
        ERR_NESTED_BYTES_FORBIDDEN
    );

    // Plugin -> Daemon IPC invoke response containing nested bytes rejected cleanly.
    let ipc_res_bad = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "nest-out-1",
            "pluginId": "hello-nested",
            "method": "hello.nested_bytes_result"
        }),
        "nest-out-1",
    )
    .await;
    assert!(ipc_res_bad["message"]["payload"]["result"].is_null());
    assert_eq!(
        ipc_res_bad["message"]["payload"]["error"]["code"],
        ERR_NESTED_BYTES_FORBIDDEN
    );

    // Plugin -> Daemon IPC subscription event containing nested bytes closes the stream.
    send_session(
        &mut ws,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "nest-evt-1",
            "pluginId": "hello-nested",
            "method": "hello.nested_bytes_event"
        }),
    )
    .await;
    let closed = wait_for_json(&mut ws, |v| {
        v["message"]["type"] == "plugin.rpc.closed"
            && v["message"]["payload"]["code"] == ERR_NESTED_BYTES_FORBIDDEN
    })
    .await;
    assert_eq!(
        closed["message"]["payload"]["reason"],
        ERR_NESTED_BYTES_FORBIDDEN
    );

    server.shutdown().await;
}

#[tokio::test]
async fn hub_only_client_denied_rpc_and_binary_and_notifications() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-auth", None);
    let state = build_state(&home);
    state
        .access
        .set_policy(Some(AccessMode::Protected), None)
        .unwrap();
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();

    let hub_sk = [11u8; 32];
    let hub_invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "HubOnly".to_owned(),
                permissions: vec![DaemonPermission::HubExecute],
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .unwrap();
    let viewer_sk = [12u8; 32];
    let viewer_invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .unwrap();

    let server = start_server(Arc::clone(&state)).await;
    let (mut hub_ws, hub_welcome) = connect_device_ws(
        server.local_addr(),
        "hub-client",
        &hub_sk,
        &hub_invite.token,
    )
    .await;
    assert_eq!(hub_welcome["message"]["payload"]["status"], "server_info");
    let (mut viewer_ws, viewer_welcome) = connect_device_ws(
        server.local_addr(),
        "viewer-client",
        &viewer_sk,
        &viewer_invite.token,
    )
    .await;
    assert_eq!(
        viewer_welcome["message"]["payload"]["status"],
        "server_info"
    );

    // Hub-only client rejected on invoke & subscribe.
    let inv = send_rpc_and_wait(
        &mut hub_ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "hub-inv",
            "pluginId": "hello-auth",
            "method": "hello.echo"
        }),
        "hub-inv",
    )
    .await;
    assert_eq!(inv["message"]["payload"]["code"], "permission_denied");

    let sub = send_rpc_and_wait(
        &mut hub_ws,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "hub-sub",
            "pluginId": "hello-auth",
            "method": "hello.stream"
        }),
        "hub-sub",
    )
    .await;
    assert_eq!(sub["message"]["payload"]["code"], "permission_denied");

    // Hub-only client rejected on binary 0x22 Input.
    let bin_in = encode_plugin_frame(&PluginFrame::Input {
        request_id: "hub-bin".to_owned(),
        plugin_id: "hello-auth".to_owned(),
        method: "hello.binary_echo".to_owned(),
        payload: Bytes::from_static(b"secret"),
    })
    .unwrap();
    hub_ws.send_binary(bin_in.to_vec()).await;
    let bin_err = wait_for_json(&mut hub_ws, |v| {
        v["message"]["type"] == "rpc_error"
            && v["message"]["payload"]["code"] == "permission_denied"
    })
    .await;
    assert_eq!(
        bin_err["message"]["payload"]["requestType"],
        "plugin_binary"
    );

    // Viewer (non-Hub, has WorkspaceRead) succeeds on invoke and receives plugin.notification,
    // while Hub-only client does NOT receive plugin.notification.
    let v_notify = send_rpc_and_wait(
        &mut viewer_ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "v-not",
            "pluginId": "hello-auth",
            "method": "hello.notify",
            "input": { "title": "Auth notice", "key": "auth-once" }
        }),
        "v-not",
    )
    .await;
    assert_eq!(v_notify["message"]["payload"]["result"]["sent"], true);

    let got_notif = wait_for_json(&mut viewer_ws, |v| {
        v["message"]["type"] == "plugin.notification"
            && v["message"]["payload"]["title"] == "Auth notice"
    })
    .await;
    assert_eq!(got_notif["message"]["payload"]["pluginId"], "hello-auth");
    assert_eq!(got_notif["message"]["payload"]["level"], "info");
    assert!(got_notif["message"]["payload"]["timestamp"].is_string());

    expect_no_matching_frame(
        &mut hub_ws,
        Duration::from_millis(120),
        |v| v["message"]["type"] == "plugin.notification",
        |_| false,
    )
    .await;

    server.shutdown().await;
}

#[tokio::test]
async fn exclusive_per_subscriber_isolation_cancel_disconnect_and_plugin_stop() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-subs", None);
    let state = build_state(&home);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws_a, _) = connect_ws(server.local_addr(), "sub-client-a").await;
    let (mut ws_b, _) = connect_ws(server.local_addr(), "sub-client-b").await;

    // Client A subscribes.
    let sub_a_resp = send_rpc_and_wait(
        &mut ws_a,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "sub-a",
            "pluginId": "hello-subs",
            "method": "hello.stream",
            "input": { "label": "alpha" }
        }),
        "sub-a",
    )
    .await;
    let sub_a_id = sub_a_resp["message"]["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let evt_a0 = wait_for_json(&mut ws_a, |v| {
        v["message"]["type"] == "plugin.rpc.event"
            && v["message"]["payload"]["subscriptionId"] == sub_a_id
    })
    .await;
    assert_eq!(evt_a0["message"]["payload"]["data"]["label"], "alpha");
    match wait_for_binary(&mut ws_a).await {
        PluginFrame::Event {
            subscription_id,
            payload,
        } => {
            assert_eq!(subscription_id, sub_a_id);
            assert_eq!(payload.as_ref(), b"\xde\xad\xbe\xef");
        }
        other => panic!("expected binary 0x20 Event for A, got {other:?}"),
    }

    // Client B subscribes independently -> distinct subscriptionId.
    let sub_b_resp = send_rpc_and_wait(
        &mut ws_b,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "sub-b",
            "pluginId": "hello-subs",
            "method": "hello.stream",
            "input": { "label": "beta" }
        }),
        "sub-b",
    )
    .await;
    let sub_b_id = sub_b_resp["message"]["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(sub_a_id, sub_b_id);
    let evt_b0 = wait_for_json(&mut ws_b, |v| {
        v["message"]["type"] == "plugin.rpc.event"
            && v["message"]["payload"]["subscriptionId"] == sub_b_id
    })
    .await;
    assert_eq!(evt_b0["message"]["payload"]["data"]["label"], "beta");
    let _ = wait_for_binary(&mut ws_b).await;

    // Targeted push to A must NOT fan out to B.
    let push_a = send_rpc_and_wait(
        &mut ws_a,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "push-a-1",
            "pluginId": "hello-subs",
            "method": "hello.push_event",
            "input": { "subscriptionId": sub_a_id, "text": "only-alpha", "binaryTag": "BIN-A" }
        }),
        "push-a-1",
    )
    .await;
    assert_eq!(push_a["message"]["payload"]["result"]["pushed"], true);
    let evt_a1 = wait_for_json(&mut ws_a, |v| {
        v["message"]["type"] == "plugin.rpc.event"
            && v["message"]["payload"]["data"]["text"] == "only-alpha"
    })
    .await;
    assert_eq!(evt_a1["message"]["payload"]["subscriptionId"], sub_a_id);
    match wait_for_binary(&mut ws_a).await {
        PluginFrame::Event {
            subscription_id,
            payload,
        } => {
            assert_eq!(subscription_id, sub_a_id);
            assert_eq!(payload.as_ref(), b"BIN-A");
        }
        other => panic!("expected targeted 0x20 Event for A, got {other:?}"),
    }
    expect_no_matching_frame(
        &mut ws_b,
        Duration::from_millis(120),
        |v| v["message"]["type"] == "plugin.rpc.event",
        |_| true,
    )
    .await;

    // Cancel A independently; B remains active.
    let rel_a = send_rpc_and_wait(
        &mut ws_a,
        json!({
            "type": "subscription.release.request",
            "requestId": "rel-a",
            "subscriptionId": sub_a_id
        }),
        "rel-a",
    )
    .await;
    assert_eq!(rel_a["message"]["payload"]["released"], true);
    let closed_a = wait_for_json(&mut ws_a, |v| {
        v["message"]["type"] == "plugin.rpc.closed"
            && v["message"]["payload"]["subscriptionId"] == sub_a_id
    })
    .await;
    assert_eq!(closed_a["message"]["payload"]["reason"], "unsubscribed");

    let stats = send_rpc_and_wait(
        &mut ws_b,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "stats-1",
            "pluginId": "hello-subs",
            "method": "hello.sub_stats"
        }),
        "stats-1",
    )
    .await;
    assert_eq!(stats["message"]["payload"]["result"]["activeCount"], 1);
    assert_eq!(stats["message"]["payload"]["result"]["totalSubscribed"], 2);
    assert!(
        stats["message"]["payload"]["result"]["unsubscribed"]
            .as_array()
            .unwrap()
            .contains(&Value::String(sub_a_id.clone()))
    );

    // Push to B still succeeds while A is closed.
    let push_b = send_rpc_and_wait(
        &mut ws_b,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "push-b-1",
            "pluginId": "hello-subs",
            "method": "hello.push_event",
            "input": { "subscriptionId": sub_b_id, "text": "still-alive-beta" }
        }),
        "push-b-1",
    )
    .await;
    assert_eq!(push_b["message"]["payload"]["result"]["pushed"], true);
    let evt_b1 = wait_for_json(&mut ws_b, |v| {
        v["message"]["type"] == "plugin.rpc.event"
            && v["message"]["payload"]["data"]["text"] == "still-alive-beta"
    })
    .await;
    assert_eq!(evt_b1["message"]["payload"]["subscriptionId"], sub_b_id);

    // Disconnect A completely, then subscribe a third client C and disable the plugin -> C receives RpcClosed.
    drop(ws_a);
    let (mut ws_c, _) = connect_ws(server.local_addr(), "sub-client-c").await;
    let sub_c_resp = send_rpc_and_wait(
        &mut ws_c,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "sub-c",
            "pluginId": "hello-subs",
            "method": "hello.stream",
            "input": { "label": "gamma" }
        }),
        "sub-c",
    )
    .await;
    let sub_c_id = sub_c_resp["message"]["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Disconnect B -> router detaches B's subscription cleanly.
    drop(ws_b);
    wait_until(Duration::from_secs(3), || {
        state.plugins.rpc().active_subscription_count() == 1
    })
    .await;

    // Disabling plugin closes remaining subscriber C with `plugin_stopped`.
    state.plugins.disable_plugin("hello-subs").await.unwrap();
    let closed_c = wait_for_json(&mut ws_c, |v| {
        v["message"]["type"] == "plugin.rpc.closed"
            && v["message"]["payload"]["subscriptionId"] == sub_c_id
    })
    .await;
    assert_eq!(closed_c["message"]["payload"]["code"], "plugin_stopped");
    assert_eq!(state.plugins.rpc().active_subscription_count(), 0);

    server.shutdown().await;
}

#[tokio::test]
async fn settings_ready_and_invalid_push_live_and_notifications_dedupe_and_rate_limit() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let schema = json!({
        "type": "object",
        "required": ["greeting"],
        "additionalProperties": false,
        "properties": {
            "greeting": { "type": "string", "minLength": 1 },
            "retries": { "type": "integer", "minimum": 0, "maximum": 5 }
        }
    });
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-set", Some(schema));
    let state = build_state(&home);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "settings-owner").await;

    // Initially missing required `greeting` -> `invalid` revision 0.
    let s0 = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "set-0",
            "pluginId": "hello-set",
            "method": "hello.settings_get"
        }),
        "set-0",
    )
    .await;
    assert_eq!(s0["message"]["payload"]["result"]["status"], "invalid");
    assert_eq!(s0["message"]["payload"]["result"]["revision"], 0);

    // Update to valid -> live IPC push transitions plugin to `ready` revision 1.
    let ready_state = state
        .plugins
        .update_plugin_settings("hello-set", json!({ "greeting": "bonjour", "retries": 2 }))
        .await;
    assert!(matches!(
        ready_state,
        PluginSettingsState::Ready { revision: 1, .. }
    ));

    let s1 = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "set-1",
            "pluginId": "hello-set",
            "method": "hello.settings_get"
        }),
        "set-1",
    )
    .await;
    assert_eq!(s1["message"]["payload"]["result"]["status"], "ready");
    assert_eq!(s1["message"]["payload"]["result"]["revision"], 1);
    assert_eq!(
        s1["message"]["payload"]["result"]["values"]["greeting"],
        "bonjour"
    );

    // Update to invalid -> live IPC push transitions plugin to `invalid` revision 2.
    let invalid_state = state
        .plugins
        .update_plugin_settings("hello-set", json!({ "greeting": "", "retries": 99 }))
        .await;
    assert!(matches!(
        invalid_state,
        PluginSettingsState::Invalid { revision: 2, .. }
    ));

    let s2 = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "set-2",
            "pluginId": "hello-set",
            "method": "hello.settings_get"
        }),
        "set-2",
    )
    .await;
    assert_eq!(s2["message"]["payload"]["result"]["status"], "invalid");
    assert_eq!(s2["message"]["payload"]["result"]["revision"], 2);
    assert!(
        !s2["message"]["payload"]["result"]["errors"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Recover back to ready revision 3.
    let recovered = state
        .plugins
        .update_plugin_settings("hello-set", json!({ "greeting": "hola", "retries": 1 }))
        .await;
    assert!(matches!(
        recovered,
        PluginSettingsState::Ready { revision: 3, .. }
    ));

    // Notifications: 2 identical keys within 60s -> only 1 delivered.
    let dup_req = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "notif-dup",
            "pluginId": "hello-set",
            "method": "hello.notify_burst",
            "input": { "count": 2, "prefix": "dup", "key": "same-key-60s" }
        }),
        "notif-dup",
    )
    .await;
    assert_eq!(dup_req["message"]["payload"]["result"]["sent"], 2);
    let first_dup = wait_for_json(&mut ws, |v| {
        v["message"]["type"] == "plugin.notification"
            && v["message"]["payload"]["key"] == "same-key-60s"
    })
    .await;
    assert_eq!(first_dup["message"]["payload"]["title"], "dup-0");
    expect_no_matching_frame(
        &mut ws,
        Duration::from_millis(120),
        |v| {
            v["message"]["type"] == "plugin.notification"
                && v["message"]["payload"]["key"] == "same-key-60s"
        },
        |_| false,
    )
    .await;

    // Notifications: default scope already consumed 1 of 10 tokens; burst 12 keyless -> exactly 9 more delivered.
    let burst_req = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "notif-burst",
            "pluginId": "hello-set",
            "method": "hello.notify_burst",
            "input": { "count": 12, "prefix": "scope" }
        }),
        "notif-burst",
    )
    .await;
    assert_eq!(burst_req["message"]["payload"]["result"]["sent"], 12);

    let mut received_titles = Vec::new();
    for _ in 0..9 {
        let n = wait_for_json(&mut ws, |v| {
            v["message"]["type"] == "plugin.notification"
                && v["message"]["payload"]["title"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("scope-"))
        })
        .await;
        received_titles.push(
            n["message"]["payload"]["title"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_eq!(received_titles.len(), 9);
    expect_no_matching_frame(
        &mut ws,
        Duration::from_millis(120),
        |v| {
            v["message"]["type"] == "plugin.notification"
                && v["message"]["payload"]["title"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("scope-"))
        },
        |_| false,
    )
    .await;

    server.shutdown().await;
}

#[tokio::test]
async fn atomic_reload_cleans_up_active_rpc_subscriptions_without_leak() {
    let home = TempDir::new().unwrap();
    let plugin_root = TempDir::new().unwrap();
    let plugin_dir = install_hello_plugin_dir(plugin_root.path(), "hello-reload-sub", None);
    let state = build_state(&home);
    state
        .plugins
        .register_local_plugin(&plugin_dir, PluginSourceKind::Directory, None, true, false)
        .unwrap();
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, _) = connect_ws(server.local_addr(), "reload-sub-owner").await;

    let sub_resp = send_rpc_and_wait(
        &mut ws,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "sub-rel-1",
            "pluginId": "hello-reload-sub",
            "method": "hello.stream",
            "input": { "label": "before-reload" }
        }),
        "sub-rel-1",
    )
    .await;
    let sub_id = sub_resp["message"]["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(state.plugins.rpc().active_subscription_count(), 1);

    let reloaded = state.plugins.reload_plugin("hello-reload-sub").await.unwrap();
    assert!(reloaded.enabled);

    let closed = wait_for_json(&mut ws, |v| {
        v["message"]["type"] == "plugin.rpc.closed"
            && v["message"]["payload"]["subscriptionId"] == sub_id
    })
    .await;
    assert_eq!(closed["message"]["payload"]["code"], "plugin_stopped");
    assert_eq!(state.plugins.rpc().active_subscription_count(), 0);

    server.shutdown().await;
}

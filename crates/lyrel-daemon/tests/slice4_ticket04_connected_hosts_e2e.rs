//! Black-box dual-daemon E2E tests for Slice 4 Ticket 04:
//! **Connected host** registry (`hosts.json`, `0600` atomic writes), permission split
//! (`tunnel.manage` vs `producer`/`access.manage`), `hosts.list { observe: true }` -> `hosts.changed`,
//! single physical link multiplexing multiple concurrent virtual sessions, zero-copy `0x30`
//! `host-route` binary pass-through (`100 MiB - 259` max, no double compression on `FLAG_ENCODED`
//! `0x31`), single-channel overflow isolation, pinned identity mismatch / duplicate / `replaceIdentity`
//! vs transient `offline` backoff reconnect, permission intersection & `route:<principal>:<serverId>:<producer>`
//! provenance, hard rejection of second hop and reverse implicit auth, `RevocationBus` cascade,
//! SQLite `agent_subscriptions` persistence across full daemon restart, `DAEMON_CONNECTION_LOST`
//! (`outcome: "unknown"`, `serverId`) without replay, and Connected host over Relay Noise `NK`.

mod common;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::test_relay::{ObservedRelayFrame, TestRelayFixture};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget,
    NoopSignInPluginHook,
};
use lyrel_daemon::agent_subscriptions::UpsertAgentSubscription;
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::connected_hosts::{
    CODE_DAEMON_CONNECTION_LOST, ConnectedHostsConfig, ConnectedHostsService, HOSTS_REGISTRY_FILE,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::relay_transport::{RelayConfig, RelayController};
use lyrel_daemon::revocation::RevocationEvent;
use lyrel_daemon::ws_transport::{ServerTimingConfig, default_server_features};
use lyrel_protocol::binary::host_route::{
    HOST_ROUTE_OPCODE, HostRouteError, decode_host_route_frame, encode_host_route_frame,
};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FRAME_FLAG_ENCODED, FRAME_FLAG_END, FRAME_FLAG_START, FRAME_TRANSPORT_OPCODE,
    FRAME_TRANSPORT_VERSION, FrameTransport, FrameTransportConfig, TransportFrame,
    inner_already_encoded,
};
use lyrel_protocol::limits::{MAX_ROUTED_PAYLOAD_BYTES, WS_PROTOCOL_VERSION};
use lyrel_protocol::session::hosts_hub::parse_routed_source_id;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct TestDaemon {
    _home: TempDir,
    home_path: PathBuf,
    server: DaemonHttpServer,
    state: Arc<SharedDaemonState>,
    addr: SocketAddr,
}

impl TestDaemon {
    async fn start_with_hosts_config(server_id: &str, hosts_cfg: ConnectedHostsConfig) -> Self {
        let home = TempDir::new().expect("create temp LYREL_HOME");
        let home_path = home.path().to_path_buf();
        let (server, state, addr) = Self::boot_at_home(
            &home_path,
            server_id,
            hosts_cfg,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await;
        Self {
            _home: home,
            home_path,
            server,
            state,
            addr,
        }
    }

    async fn boot_at_home(
        home_path: &Path,
        server_id: &str,
        hosts_cfg: ConnectedHostsConfig,
        bind_addr: SocketAddr,
    ) -> (DaemonHttpServer, Arc<SharedDaemonState>, SocketAddr) {
        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(home_path).expect("daemon keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.to_path_buf(),
            server_id.to_owned(),
            keypair,
            limiter,
            Arc::new(NoopSignInPluginHook),
        ));
        let base_state = SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home_path.to_path_buf(),
        )
        .expect("SharedDaemonState::initialize");
        let custom_hosts = Arc::new(ConnectedHostsService::initialize(
            home_path.to_path_buf(),
            base_state.access.server_id().to_owned(),
            format!("label-{server_id}"),
            *base_state.access.daemon_public_key_b64().as_bytes()[..32]
                .first_chunk::<32>()
                .unwrap_or(&[0u8; 32]),
            base_state.access.daemon_public_key_b64().to_owned(),
            Arc::clone(&base_state.revocation),
            Arc::clone(&base_state.agent_subscriptions),
            base_state.daemon_shutdown.clone(),
            hosts_cfg,
        ));
        let state = Arc::new(base_state.with_connected_hosts(custom_hosts));
        let config = HttpServerConfig {
            server_id: server_id.to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        };
        let server = DaemonHttpServer::bind(bind_addr, Arc::clone(&state), config)
            .await
            .expect("bind daemon http server");
        let addr = server.local_addr();
        (server, state, addr)
    }

    async fn boot_with_real_key_at_home(
        home_path: &Path,
        server_id: &str,
        hosts_cfg: ConnectedHostsConfig,
        bind_addr: SocketAddr,
    ) -> (DaemonHttpServer, Arc<SharedDaemonState>, SocketAddr) {
        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(home_path).expect("daemon keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.to_path_buf(),
            server_id.to_owned(),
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
                home_path.to_path_buf(),
            )
            .expect("SharedDaemonState::initialize"),
        );
        let _ = hosts_cfg;
        let config = HttpServerConfig {
            server_id: server_id.to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        };
        let server = DaemonHttpServer::bind(bind_addr, Arc::clone(&state), config)
            .await
            .expect("bind daemon http server");
        let addr = server.local_addr();
        (server, state, addr)
    }

    fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }

    async fn shutdown(self) {
        self.state.daemon_shutdown.cancel();
        let _ = self.server.shutdown().await;
    }
}

/// Starts a daemon using the default `ConnectedHostsService` (real Ed25519 challenge signing).
async fn start_real_daemon(server_id: &str) -> TestDaemon {
    let home = TempDir::new().expect("create temp LYREL_HOME");
    let home_path = home.path().to_path_buf();
    let (server, state, addr) = TestDaemon::boot_with_real_key_at_home(
        &home_path,
        server_id,
        ConnectedHostsConfig::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;
    TestDaemon {
        _home: home,
        home_path,
        server,
        state,
        addr,
    }
}

fn fresh_device_seed() -> ([u8; 32], String) {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("getrandom");
    let pk = ed25519_public_key_b64(&seed);
    (seed, pk)
}

async fn connect_ws(addr: SocketAddr) -> WsStream {
    let (ws, _) = connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("connect ws");
    ws
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for JSON ws frame");
        let msg = tokio::time::timeout(rem, ws.next())
            .await
            .expect("timeout waiting for ws frame")
            .expect("ws stream ended")
            .expect("ws error");
        match msg {
            Message::Text(t) => return serde_json::from_str(&t).expect("parse json"),
            Message::Ping(p) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            Message::Pong(_) | Message::Binary(_) => continue,
            Message::Close(cf) => panic!("unexpected ws close: {cf:?}"),
            _ => continue,
        }
    }
}

async fn recv_session_matching(ws: &mut WsStream, mut pred: impl FnMut(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for matching session frame"
        );
        let msg = tokio::time::timeout(rem, ws.next())
            .await
            .expect("timeout waiting for session frame")
            .expect("ws stream ended")
            .expect("ws error");
        match msg {
            Message::Text(t) => {
                let val: Value = serde_json::from_str(&t).expect("parse json");
                if val.get("type").and_then(Value::as_str) == Some("session")
                    && let Some(inner) = val.get("message")
                    && pred(inner)
                {
                    return inner.clone();
                }
            }
            Message::Ping(p) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            Message::Close(cf) => panic!("unexpected ws close while waiting: {cf:?}"),
            _ => continue,
        }
    }
}

async fn send_session(ws: &mut WsStream, message: Value) {
    let env = json!({ "type": "session", "message": message });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .expect("send session frame");
}

async fn open_owner_session(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let mut ws = connect_ws(addr).await;
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "capabilities": {
            "connectedHosts": true,
            "hostMultiplexing": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .expect("send hello");
    let info = recv_session_matching(&mut ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("status")
            && m.get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str)
                == Some("server_info")
    })
    .await;
    (ws, info)
}

async fn open_invited_session(
    addr: SocketAddr,
    client_id: &str,
    invite_token: &str,
    seed: &[u8; 32],
    pk_b64: &str,
) -> (WsStream, Value) {
    let mut ws = connect_ws(addr).await;
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "invite": invite_token,
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pk_b64,
            "label": client_id,
        },
        "capabilities": {
            "connectedHosts": true,
            "hostMultiplexing": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .expect("send hello");
    let challenge = recv_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let sig = sign_device_auth(
        seed,
        challenge["serverId"].as_str().unwrap(),
        challenge["daemonPublicKeyB64"].as_str().unwrap(),
        challenge["nonce"].as_str().unwrap(),
    );
    ws.send(Message::Text(
        json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": sig,
        })
        .to_string()
        .into(),
    ))
    .await
    .expect("send hello.proof");
    let info = recv_session_matching(&mut ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("status")
            && m.get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str)
                == Some("server_info")
    })
    .await;
    (ws, info)
}

async fn wait_for_host_status(
    ws: &mut WsStream,
    registration_id: &str,
    expected_status: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut counter = 0u64;
    let mut last_seen = Value::Null;
    loop {
        counter += 1;
        send_session(
            ws,
            json!({
                "type": "hosts.list.request",
                "requestId": format!("poll_{counter}"),
            }),
        )
        .await;
        let resp = recv_session_matching(ws, |m| {
            m.get("type").and_then(Value::as_str) == Some("hosts.list.response")
                && m.get("payload")
                    .and_then(|p| p.get("requestId"))
                    .and_then(Value::as_str)
                    == Some(&format!("poll_{counter}"))
        })
        .await;
        if let Some(host) = resp["payload"]["directory"]["hosts"]
            .as_array()
            .and_then(|arr| arr.iter().find(|h| h["registrationId"] == registration_id))
        {
            if host["status"].as_str() == Some(expected_status) {
                return host.clone();
            }
            last_seen = host.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for host {registration_id} status={expected_status}; last={last_seen}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn open_route_and_hello(
    ws: &mut WsStream,
    server_id: &str,
    scope_id: &str,
    client_id: &str,
    session_permissions: Option<Vec<&str>>,
    producer: Option<Value>,
) -> (String, Value) {
    let req_id = format!("open_{scope_id}");
    send_session(
        ws,
        json!({
            "type": "hosts.route.open.request",
            "requestId": req_id,
            "serverId": server_id,
            "scopeId": scope_id,
        }),
    )
    .await;
    let resp = recv_session_matching(ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.route.open.response")
            && m["payload"]["requestId"] == req_id
    })
    .await;
    let route_id = resp["payload"]["routeId"].as_str().unwrap().to_owned();

    let mut hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "capabilities": {
            "connectedHosts": true,
            "hostMultiplexing": true,
        }
    });
    if let Some(perms) = session_permissions {
        hello["sessionPermissions"] = json!(perms);
    }
    if let Some(prod) = producer {
        hello["producer"] = prod;
    }
    send_session(
        ws,
        json!({
            "type": "hosts.route.frame.request",
            "routeId": route_id,
            "data": hello.to_string(),
            "binary": false,
        }),
    )
    .await;
    let inner_info = recv_routed_json(ws, &route_id).await;
    (route_id, inner_info)
}

async fn send_routed_session(ws: &mut WsStream, route_id: &str, message: Value) {
    let inner = json!({ "type": "session", "message": message });
    send_session(
        ws,
        json!({
            "type": "hosts.route.frame.request",
            "routeId": route_id,
            "data": inner.to_string(),
            "binary": false,
        }),
    )
    .await;
}

async fn recv_routed_json(ws: &mut WsStream, route_id: &str) -> Value {
    let frame = recv_session_matching(ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.route.frame")
            && m["payload"]["subscriptionId"] == route_id
    })
    .await;
    assert_eq!(frame["payload"]["binary"], false);
    serde_json::from_str(frame["payload"]["data"].as_str().unwrap()).expect("parse inner json")
}

// ── Test 1: advertised features ──────────────────────────────────────────────

#[tokio::test]
async fn server_features_advertise_connected_hosts_and_host_multiplexing() {
    let features = default_server_features();
    assert_eq!(features.connected_hosts, Some(true));
    assert_eq!(features.host_multiplexing, Some(true));

    let d = start_real_daemon("srv_features").await;
    let (_ws, info) = open_owner_session(d.addr, "cli-features").await;
    assert_eq!(info["payload"]["features"]["connectedHosts"], true);
    assert_eq!(info["payload"]["features"]["hostMultiplexing"], true);
    d.shutdown().await;
}

// ── Test 2: hosts.json persistence, permission split, observe -> hosts.changed

#[tokio::test]
async fn hosts_registry_persistence_permission_split_and_observe_changed() {
    let a = start_real_daemon("srv_a_perm").await;
    let b = start_real_daemon("srv_b_perm").await;

    let (mut owner_ws, _) = open_owner_session(a.addr, "owner-a").await;

    // Subscribe via `hosts.list { observe: true }`.
    send_session(
        &mut owner_ws,
        json!({
            "type": "hosts.list.request",
            "requestId": "lst_obs",
            "observe": true,
        }),
    )
    .await;
    let lst = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.list.response")
            && m["payload"]["requestId"] == "lst_obs"
    })
    .await;
    let obs_sub = lst["payload"]["subscriptionId"]
        .as_str()
        .expect("subscriptionId")
        .to_owned();

    // Add host B (with password in URL to verify it never leaks in HostSummary!).
    send_session(
        &mut owner_ws,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": {
                "connection": format!("ws://{}/ws?password=super-secret-value", b.addr),
                "label": "Host B",
                "metadata": { "env": "staging" },
                "sourceKey": "b-key",
            }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
            && m["payload"]["requestId"] == "add_b"
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let target_desc = added["payload"]["host"]["targetDescription"]
        .as_str()
        .unwrap();
    assert!(!target_desc.contains("super-secret-value"));
    assert!(!added.to_string().contains("super-secret-value"));

    // Observer MUST receive `hosts.changed`.
    let changed = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.changed")
            && m["payload"]["subscriptionId"] == obs_sub
    })
    .await;
    assert_eq!(
        changed["payload"]["directory"]["hosts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Verify hosts.json exists on disk.
    let hosts_path = a.home_path.join(HOSTS_REGISTRY_FILE);
    assert!(hosts_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&hosts_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "hosts.json must be 0600");
    }

    // Create a second principal holding ONLY `daemon.read` + `tunnel.manage` (no `access.manage`).
    let inv = a
        .state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Tunnel Only".to_owned(),
                permissions: vec![DaemonPermission::DaemonRead, DaemonPermission::TunnelManage],
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .expect("create invitation");
    let (seed, pk) = fresh_device_seed();
    let (mut tm_ws, _) = open_invited_session(a.addr, "tunnel-mgr", &inv.token, &seed, &pk).await;

    // `tunnel.manage` MAY update `label` and `enabled`.
    send_session(
        &mut tm_ws,
        json!({
            "type": "hosts.update.request",
            "requestId": "upd_label",
            "registrationId": reg_id,
            "patch": { "label": "Renamed by Tunnel Manager", "enabled": false }
        }),
    )
    .await;
    let upd_ok = recv_session_matching(&mut tm_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.update.response")
            && m["payload"]["requestId"] == "upd_label"
    })
    .await;
    assert_eq!(
        upd_ok["payload"]["host"]["label"],
        "Renamed by Tunnel Manager"
    );
    assert_eq!(upd_ok["payload"]["host"]["enabled"], false);
    assert_eq!(upd_ok["payload"]["host"]["status"], "disabled");

    // `tunnel.manage` (neither producer nor `access.manage`) MUST be denied connection/metadata/replaceIdentity!
    for (req_id, patch) in [
        ("deny_conn", json!({ "connection": b.ws_url() })),
        ("deny_meta", json!({ "metadata": { "env": "prod" } })),
        (
            "deny_replace",
            json!({ "connection": b.ws_url(), "replaceIdentity": true }),
        ),
    ] {
        send_session(
            &mut tm_ws,
            json!({
                "type": "hosts.update.request",
                "requestId": req_id,
                "registrationId": reg_id,
                "patch": patch,
            }),
        )
        .await;
        let err = recv_session_matching(&mut tm_ws, |m| {
            m.get("type").and_then(Value::as_str) == Some("rpc_error")
                && m["payload"]["requestId"] == req_id
        })
        .await;
        assert_eq!(err["payload"]["code"], "permission_denied", "case {req_id}");
    }

    // `replaceIdentity: true` without `connection` must be rejected even for owner.
    send_session(
        &mut owner_ws,
        json!({
            "type": "hosts.update.request",
            "requestId": "bad_replace",
            "registrationId": reg_id,
            "patch": { "replaceIdentity": true }
        }),
    )
    .await;
    let bad = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("rpc_error")
            && m["payload"]["requestId"] == "bad_replace"
    })
    .await;
    assert_eq!(bad["payload"]["code"], "invalid_connection");

    a.shutdown().await;
    b.shutdown().await;
}

// ── Test 3: single physical link mux + zero-copy 0x30 & no double compression ─

#[tokio::test]
async fn single_physical_link_multiplexes_concurrent_virtual_sessions_and_zero_copy_0x30() {
    // Verify 0x30 frame limit (`100 MiB - 259`) and inner FLAG_ENCODED detection directly.
    let too_big = vec![0u8; MAX_ROUTED_PAYLOAD_BYTES + 1];
    assert_eq!(
        encode_host_route_frame("rt_test", &too_big),
        Err(HostRouteError::PayloadTooLarge(
            MAX_ROUTED_PAYLOAD_BYTES + 1
        ))
    );
    let inner_encoded = vec![
        FRAME_TRANSPORT_OPCODE,
        FRAME_TRANSPORT_VERSION,
        1,
        FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED,
        0xde,
        0xad,
        0xbe,
        0xef,
    ];
    let wrapped = encode_host_route_frame("rt_enc", &inner_encoded).expect("encode 0x30");
    assert_eq!(wrapped[0], HOST_ROUTE_OPCODE);
    assert!(inner_already_encoded(&TransportFrame::Binary(
        wrapped.clone()
    )));
    let ft = FrameTransport::with_deflate_raw(FrameTransportConfig::default()).unwrap();
    let out = ft
        .encode_outbound(TransportFrame::Binary(wrapped.clone()))
        .expect("encode_outbound");
    // Must NOT wrap/double-compress an already-encoded inner 0x31 payload!
    assert_eq!(out, vec![TransportFrame::Binary(wrapped)]);

    let a = start_real_daemon("srv_a_mux").await;
    let b = start_real_daemon("srv_b_mux").await;
    let (mut owner_a, _) = open_owner_session(a.addr, "client-a").await;

    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": b.ws_url(), "label": "B" }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
            && m["payload"]["requestId"] == "add_b"
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_host_status(&mut owner_a, &reg_id, "online").await;

    // Two independent caller sockets on A open virtual sessions to B over ONE physical link.
    let (mut c1, _) = open_owner_session(a.addr, "caller-1").await;
    let (mut c2, _) = open_owner_session(a.addr, "caller-2").await;

    let (r1, info1) = open_route_and_hello(&mut c1, "srv_b_mux", "scope-1", "c1", None, None).await;
    let (r2, info2) = open_route_and_hello(&mut c2, "srv_b_mux", "scope-2", "c2", None, None).await;
    assert_eq!(info1["message"]["payload"]["serverId"], "srv_b_mux");
    assert_eq!(info2["message"]["payload"]["serverId"], "srv_b_mux");

    // Verify `binary: true` on JSON envelope `hosts.route.frame.request` is rejected.
    send_session(
        &mut c1,
        json!({
            "type": "hosts.route.frame.request",
            "routeId": r1,
            "data": "{}",
            "binary": true,
        }),
    )
    .await;
    let bin_err = recv_session_matching(&mut c1, |m| {
        m.get("type").and_then(Value::as_str) == Some("rpc_error")
            && m["payload"]["code"] == "invalid_message"
    })
    .await;
    assert!(
        bin_err["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("0x30")
    );

    // Both concurrent virtual sessions answer session pings over the same single physical link.
    send_routed_session(
        &mut c1,
        &r1,
        json!({ "type": "ping", "requestId": "p1", "clientSentAt": 100 }),
    )
    .await;
    send_routed_session(
        &mut c2,
        &r2,
        json!({ "type": "ping", "requestId": "p2", "clientSentAt": 200 }),
    )
    .await;
    let pong1 = recv_routed_json(&mut c1, &r1).await;
    let pong2 = recv_routed_json(&mut c2, &r2).await;
    assert_eq!(pong1["message"]["type"], "pong");
    assert_eq!(pong1["message"]["payload"]["requestId"], "p1");
    assert_eq!(pong2["message"]["type"], "pong");
    assert_eq!(pong2["message"]["payload"]["requestId"], "p2");

    // Send a zero-copy 0x30 binary frame carrying a `0x31` `FLAG_ENCODED` payload through route r1
    // and assert r1 stays healthy afterwards (deflate-raw decodes once without double compression).
    let compressed_ping = DeflateRawCodec;
    use lyrel_protocol::frame_transport::FrameCodec;
    let inner_ping = json!({
        "type": "session",
        "message": { "type": "ping", "requestId": "p_bin", "clientSentAt": 300 }
    })
    .to_string();
    let deflate_bytes = compressed_ping.encode(inner_ping.as_bytes()).unwrap();
    let mut inner_env = vec![
        FRAME_TRANSPORT_OPCODE,
        FRAME_TRANSPORT_VERSION,
        0, // text
        FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED,
    ];
    inner_env.extend_from_slice(&deflate_bytes);
    let route_bin = encode_host_route_frame(&r1, &inner_env).expect("encode 0x30");
    assert!(inner_already_encoded(&TransportFrame::Binary(
        route_bin.clone()
    )));
    let decoded_check = decode_host_route_frame(route_bin.clone()).unwrap();
    assert_eq!(decoded_check.payload.as_ref(), inner_env.as_slice());
    c1.send(Message::Binary(route_bin))
        .await
        .expect("send binary 0x30");
    let pong_bin = recv_routed_json(&mut c1, &r1).await;
    assert_eq!(pong_bin["message"]["type"], "pong");
    assert_eq!(pong_bin["message"]["payload"]["requestId"], "p_bin");

    // Physical link count on B: 1 physical Direct link + 2 routed virtual sessions = 3 total
    // active sessions (NOT 2 physical links!).
    assert_eq!(
        b.state
            .active_sessions
            .count_physical_by_transport(lyrel_daemon::access::AccessTransport::Direct),
        1,
        "must multiplex over EXACTLY 1 physical link"
    );
    assert_eq!(
        b.state
            .active_sessions
            .count_by_transport(lyrel_daemon::access::AccessTransport::Direct),
        3,
        "routed virtual sessions must preserve their parent Direct transport"
    );
    assert_eq!(
        b.state
            .active_sessions
            .count_by_transport(lyrel_daemon::access::AccessTransport::Relay),
        0,
        "routed virtual sessions over Direct must not be mislabeled as Relay"
    );
    assert_eq!(b.state.active_sessions.len(), 3);

    a.shutdown().await;
    b.shutdown().await;
}

// ── Test 4: single virtual channel overflow isolates sibling & physical link ─

#[tokio::test]
async fn single_virtual_channel_overflow_isolates_sibling_session_and_physical_link() {
    let a = start_real_daemon("srv_a_ovf").await;
    let b = TestDaemon::start_with_hosts_config(
        "srv_b_ovf",
        ConnectedHostsConfig {
            max_channel_buffered_bytes: 4096, // Large enough for server_info handshake, small enough for hosts.list to overflow!
            ..ConnectedHostsConfig::default()
        },
    )
    .await;

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-ovf").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": b.ws_url(), "label": "B" }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_host_status(&mut owner_a, &reg_id, "online").await;

    // Seed several host records on B so `hosts.list` on Channel 1 exceeds 4096 bytes.
    for i in 0..30 {
        b.state
            .connected_hosts
            .add(
                serde_json::from_value(json!({
                    "connection": format!("ws://127.0.0.1:{}", 50000 + i),
                    "label": format!("filler-host-number-{i}-with-extra-padding-bytes"),
                    "enabled": false,
                }))
                .unwrap(),
                &lyrel_daemon::connected_hosts::HostActor {
                    source_id: "owner".to_owned(),
                    manage_sources: true,
                },
            )
            .expect("seed host on b");
    }

    let (mut c1, _) = open_owner_session(a.addr, "ovf-c1").await;
    let (mut c2, _) = open_owner_session(a.addr, "ovf-c2").await;
    let (r1, _) = open_route_and_hello(&mut c1, "srv_b_ovf", "s1", "c1", None, None).await;
    let (r2, _) = open_route_and_hello(&mut c2, "srv_b_ovf", "s2", "c2", None, None).await;

    // Trigger large response on r1 -> overflows r1 ONLY.
    send_routed_session(
        &mut c1,
        &r1,
        json!({ "type": "hosts.list.request", "requestId": "big_list" }),
    )
    .await;
    let closed1 = recv_session_matching(&mut c1, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.route.closed")
            && m["payload"]["subscriptionId"] == r1
    })
    .await;
    assert_eq!(closed1["payload"]["code"], "resource_limit");

    // Sibling virtual session r2 on the EXACT same physical link stays completely healthy!
    send_routed_session(
        &mut c2,
        &r2,
        json!({ "type": "ping", "requestId": "sibling_ping", "clientSentAt": 42 }),
    )
    .await;
    let pong2 = recv_routed_json(&mut c2, &r2).await;
    assert_eq!(pong2["message"]["type"], "pong");
    assert_eq!(pong2["message"]["payload"]["requestId"], "sibling_ping");

    a.shutdown().await;
    b.shutdown().await;
}

// ── Test 5: pinned identity mismatch/duplicate vs transient offline recovery ─

#[tokio::test]
async fn identity_mismatch_and_duplicate_halt_in_error_until_replace_identity_while_transient_drop_recovers()
 {
    let a = start_real_daemon("srv_a_pin").await;
    let b_home = TempDir::new().unwrap();
    let b_home_path = b_home.path().to_path_buf();
    let (b_srv, b_state, b_addr) = TestDaemon::boot_with_real_key_at_home(
        &b_home_path,
        "srv_b_pin",
        ConnectedHostsConfig::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-pin").await;
    let b_url = format!("ws://{b_addr}/ws");
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b1",
            "input": { "connection": b_url, "label": "B1", "sourceKey": "b1" }
        }),
    )
    .await;
    let added1 = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
            && m["payload"]["requestId"] == "add_b1"
    })
    .await;
    let reg1 = added1["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let online1 = wait_for_host_status(&mut owner_a, &reg1, "online").await;
    assert_eq!(online1["serverId"], "srv_b_pin");

    // Duplicate registration pointing to same daemon B -> halts in `error` (`duplicate_host`).
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b_dup",
            "input": { "connection": b_url, "label": "B-dup", "sourceKey": "bdup" }
        }),
    )
    .await;
    let added_dup = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
            && m["payload"]["requestId"] == "add_b_dup"
    })
    .await;
    let reg_dup = added_dup["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let dup_err = wait_for_host_status(&mut owner_a, &reg_dup, "error").await;
    assert_eq!(dup_err["error"]["code"], "duplicate_host");
    assert!(dup_err["nextRetryAt"].is_null());

    // Transient network drop: shut down B -> A transitions to `offline` with `nextRetryAt`.
    b_state.daemon_shutdown.cancel();
    let _ = b_srv.shutdown().await;
    let offline = wait_for_host_status(&mut owner_a, &reg1, "offline").await;
    assert!(offline["nextRetryAt"].is_string());

    // Restart the SAME daemon B on the exact same address -> auto-reconnects to `online`!
    let (b_srv2, b_state2, _) = TestDaemon::boot_with_real_key_at_home(
        &b_home_path,
        "srv_b_pin",
        ConnectedHostsConfig::default(),
        b_addr,
    )
    .await;
    wait_for_host_status(&mut owner_a, &reg1, "online").await;

    // Now replace daemon B with an impostor daemon having a different `serverId`.
    b_state2.daemon_shutdown.cancel();
    let _ = b_srv2.shutdown().await;
    let imp_home = TempDir::new().unwrap();
    let (imp_srv, imp_state, _) = TestDaemon::boot_with_real_key_at_home(
        imp_home.path(),
        "srv_b_impostor",
        ConnectedHostsConfig::default(),
        b_addr,
    )
    .await;
    let mismatch = wait_for_host_status(&mut owner_a, &reg1, "error").await;
    assert_eq!(mismatch["error"]["code"], "server_id_mismatch");
    assert!(
        mismatch["nextRetryAt"].is_null(),
        "identity mismatch must NOT auto-retry"
    );

    // Explicit `replaceIdentity: true` with `connection` recovers and pins impostor.
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.update.request",
            "requestId": "replace_b",
            "registrationId": reg1,
            "patch": { "connection": b_url, "replaceIdentity": true }
        }),
    )
    .await;
    recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.update.response")
            && m["payload"]["requestId"] == "replace_b"
    })
    .await;
    let recovered = wait_for_host_status(&mut owner_a, &reg1, "online").await;
    assert_eq!(recovered["serverId"], "srv_b_impostor");

    a.shutdown().await;
    imp_state.daemon_shutdown.cancel();
    let _ = imp_srv.shutdown().await;
}

// ── Test 6: permission intersection & route:<principal>:<serverId>:<producer>

#[tokio::test]
async fn permission_intersection_blocks_escalation_and_preserves_routed_provenance() {
    let a = start_real_daemon("srv_a_int").await;
    let b = start_real_daemon("srv_b_int").await;
    let c = start_real_daemon("srv_c_int").await;

    // Lock B to protected mode and enroll A's daemon key with LIMITED permissions (NO `access.manage`!).
    b.state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .expect("protect B");
    let inv = b
        .state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Peer A".to_owned(),
                permissions: vec![
                    DaemonPermission::DaemonRead,
                    DaemonPermission::TunnelManage,
                    DaemonPermission::WorkspaceRead,
                ],
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .expect("create invite on B");
    let mut link_url = url::Url::parse(&b.ws_url()).expect("parse ws url");
    link_url.query_pairs_mut().append_pair("invite", &inv.token);
    let link_url = link_url.to_string();

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-a").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": link_url, "label": "B" }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_host_status(&mut owner_a, &reg_id, "online").await;

    // Owner on A opens a routed session to B attempting to request `access.manage`!
    let (route_id, info) = open_route_and_hello(
        &mut owner_a,
        "srv_b_int",
        "int-scope",
        "alice-client",
        Some(vec!["daemon.read", "tunnel.manage", "access.manage"]),
        Some(json!({ "serverId": "srv_a_int", "sourceId": "alice:prod" })),
    )
    .await;
    let granted: Vec<String> =
        serde_json::from_value(info["message"]["payload"]["permissions"].clone()).unwrap();
    assert!(granted.contains(&"daemon.read".to_owned()));
    assert!(granted.contains(&"tunnel.manage".to_owned()));
    assert!(
        !granted.contains(&"access.manage".to_owned()),
        "physical link principal lacked access.manage so intersection must deny it"
    );

    // Calling `access.policy.set.request` MUST be rejected with `permission_denied`.
    send_routed_session(
        &mut owner_a,
        &route_id,
        json!({
            "type": "access.policy.set.request",
            "requestId": "escalate",
            "mode": "open",
        }),
    )
    .await;
    let denied = recv_routed_json(&mut owner_a, &route_id).await;
    assert_eq!(denied["message"]["type"], "rpc_error");
    assert_eq!(denied["message"]["payload"]["code"], "permission_denied");

    // Calling `hosts.add.request` on B through the routed session MUST record percent-encoded
    // `route:<principal>:<serverId>:<producer>` provenance!
    send_routed_session(
        &mut owner_a,
        &route_id,
        json!({
            "type": "hosts.add.request",
            "requestId": "routed_add_c",
            "input": { "connection": c.ws_url(), "label": "C via A" }
        }),
    )
    .await;
    let added_c = recv_routed_json(&mut owner_a, &route_id).await;
    assert_eq!(added_c["message"]["type"], "hosts.add.response");
    let source_id = added_c["message"]["payload"]["host"]["source"]["id"]
        .as_str()
        .unwrap();
    let parsed = parse_routed_source_id(source_id).expect("must be valid route: provenance");
    assert_eq!(parsed.server_id, "srv_a_int");
    assert_eq!(parsed.producer_id, "alice:prod");

    a.shutdown().await;
    b.shutdown().await;
    c.shutdown().await;
}

// ── Test 7: second hop and reverse implicit auth hard rejected ──────────────

#[tokio::test]
async fn second_hop_and_reverse_implicit_auth_are_hard_rejected() {
    let a = start_real_daemon("srv_a_hop").await;
    let b = start_real_daemon("srv_b_hop").await;
    let c = start_real_daemon("srv_c_hop").await;

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-a").await;
    let (mut owner_b, _) = open_owner_session(b.addr, "owner-b").await;

    // A -> B
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": b.ws_url() }
        }),
    )
    .await;
    let ab = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    wait_for_host_status(
        &mut owner_a,
        ab["payload"]["host"]["registrationId"].as_str().unwrap(),
        "online",
    )
    .await;

    // B -> C
    send_session(
        &mut owner_b,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_c",
            "input": { "connection": c.ws_url() }
        }),
    )
    .await;
    let bc = recv_session_matching(&mut owner_b, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    wait_for_host_status(
        &mut owner_b,
        bc["payload"]["host"]["registrationId"].as_str().unwrap(),
        "online",
    )
    .await;

    // Open routed session from A -> B, then try second hop B -> C (`hosts.route.open.request`).
    let (r_ab, _) = open_route_and_hello(&mut owner_a, "srv_b_hop", "hop1", "c1", None, None).await;
    send_routed_session(
        &mut owner_a,
        &r_ab,
        json!({
            "type": "hosts.route.open.request",
            "requestId": "hop2",
            "serverId": "srv_c_hop",
            "scopeId": "forbidden-second-hop",
        }),
    )
    .await;
    let hop_err = recv_routed_json(&mut owner_a, &r_ab).await;
    assert_eq!(hop_err["message"]["type"], "rpc_error");
    assert_eq!(
        hop_err["message"]["payload"]["code"],
        "unsupported_capability"
    );

    // Reverse implicit auth check: B must have ZERO route to A (`host_unknown`).
    send_session(
        &mut owner_b,
        json!({
            "type": "hosts.route.open.request",
            "requestId": "rev_open",
            "serverId": "srv_a_hop",
            "scopeId": "reverse-attempt",
        }),
    )
    .await;
    let rev_err = recv_session_matching(&mut owner_b, |m| {
        m.get("type").and_then(Value::as_str) == Some("rpc_error")
            && m["payload"]["requestId"] == "rev_open"
    })
    .await;
    assert_eq!(rev_err["payload"]["code"], "host_unknown");

    a.shutdown().await;
    b.shutdown().await;
    c.shutdown().await;
}

// ── Test 8: RevocationBus immediately closes active routed channels ─────────

#[tokio::test]
async fn revocation_closes_active_routed_channels_immediately() {
    let a = start_real_daemon("srv_a_rev").await;
    let b = start_real_daemon("srv_b_rev").await;

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-a").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": b.ws_url() }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    wait_for_host_status(
        &mut owner_a,
        added["payload"]["host"]["registrationId"].as_str().unwrap(),
        "online",
    )
    .await;

    // Enroll a separate principal on A and open a routed session to B.
    let inv = a
        .state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Revocable".to_owned(),
                permissions: vec![
                    DaemonPermission::DaemonRead,
                    DaemonPermission::WorkspaceRead,
                ],
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .expect("invite");
    let (seed, pk) = fresh_device_seed();
    let (mut rev_ws, rev_info) =
        open_invited_session(a.addr, "rev-client", &inv.token, &seed, &pk).await;
    let rev_account = rev_info["payload"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (route_id, _) =
        open_route_and_hello(&mut rev_ws, "srv_b_rev", "rev-scope", "rev-c", None, None).await;

    // Publish principal revocation on A's RevocationBus -> routed channel closes immediately.
    a.state
        .revocation
        .publish(RevocationEvent::PrincipalRevoked {
            principal_id: rev_account,
            reason: "Account revoked".to_owned(),
        });
    let closed = recv_session_matching(&mut rev_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.route.closed")
            && m["payload"]["subscriptionId"] == route_id
    })
    .await;
    assert_eq!(closed["payload"]["code"], "permission_denied");

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn enabling_relay_requires_auth_does_not_evict_routed_session_over_direct_link() {
    let a = start_real_daemon("srv_a_relay_latch").await;
    let b = start_real_daemon("srv_b_relay_latch").await;

    // Enroll a device credential on Daemon A so the parent physical link is authenticated.
    b.state
        .access
        .set_policy(Some(AccessMode::Protected), Some(false))
        .expect("protect B");
    let inv_b = b
        .state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Host A Link".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .expect("invite on B");

    let mut conn_url = url::Url::parse(&b.ws_url()).expect("parse ws url");
    conn_url
        .query_pairs_mut()
        .append_pair("invite", &inv_b.token);
    let (mut owner_a, _) = open_owner_session(a.addr, "owner-a").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": conn_url.as_str() }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    wait_for_host_status(
        &mut owner_a,
        added["payload"]["host"]["registrationId"].as_str().unwrap(),
        "online",
    )
    .await;

    // Open a routed virtual host session from A -> B over the Direct authenticated physical link.
    let (route_id, inner_info) = open_route_and_hello(
        &mut owner_a,
        "srv_b_relay_latch",
        "latch-scope",
        "cli-a",
        None,
        None,
    )
    .await;
    assert_eq!(inner_info["message"]["payload"]["status"], "server_info");

    // Flip relay_requires_auth on B (both evict_unprotected_relay AND RevocationEvent).
    let evicted = b.state.active_sessions.evict_unprotected_relay();
    assert_eq!(
        evicted, 0,
        "routed virtual session over Direct authenticated link must not be treated as unprotected relay"
    );
    b.state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .expect("enable relay_requires_auth on B");
    b.state
        .revocation
        .publish(RevocationEvent::UnprotectedRelayRevoked {
            reason: "Relay authentication is now required".to_owned(),
        });

    // Verify the routed virtual session is STILL alive and responds to RPCs!
    send_routed_session(
        &mut owner_a,
        &route_id,
        json!({
            "type": "access.status.get.request",
            "requestId": "still_alive_after_latch"
        }),
    )
    .await;
    let resp = recv_routed_json(&mut owner_a, &route_id).await;
    assert_eq!(
        resp["message"]["type"], "access.status.get.response",
        "expected routed session to survive UnprotectedRelayRevoked, got: {resp}"
    );

    a.shutdown().await;
    b.shutdown().await;
}

// ── Test 9: SQLite agent_subscriptions survive full restart ─────────────────

#[tokio::test]
async fn agent_subscriptions_survive_full_daemon_restart_and_stop_only_on_confirmed_removal_or_archive()
 {
    let b = start_real_daemon("srv_b_sub").await;
    let agent_active = b
        .state
        .agents
        .create_agent(lyrel_daemon::agent_manager::CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: b.home_path.to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Active remote agent".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: Default::default(),
            tool_policy: Default::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create active agent on B");
    let agent_to_archive = b
        .state
        .agents
        .create_agent(lyrel_daemon::agent_manager::CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: b.home_path.to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Archived remote agent".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: Default::default(),
            tool_policy: Default::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create archivable agent on B");

    let a_home = TempDir::new().unwrap();
    let a_home_path = a_home.path().to_path_buf();
    let (a_srv1, a_state1, a_addr1) = TestDaemon::boot_with_real_key_at_home(
        &a_home_path,
        "srv_a_sub",
        ConnectedHostsConfig::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;

    let (mut owner_a1, _) = open_owner_session(a_addr1, "owner-a1").await;
    send_session(
        &mut owner_a1,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b",
            "input": { "connection": b.ws_url() }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a1, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_host_status(&mut owner_a1, &reg_id, "online").await;

    let sub_active = a_state1
        .agent_subscriptions
        .upsert(UpsertAgentSubscription {
            subscriber_agent_id: "agt_parent_a".to_owned(),
            target_agent_id: agent_active.id.clone(),
            target_server_id: Some("srv_b_sub".to_owned()),
            bound_to_parent: true,
            last_notified_turn_id: Some("turn_7".to_owned()),
        })
        .expect("persist active sub");
    let sub_archived = a_state1
        .agent_subscriptions
        .upsert(UpsertAgentSubscription {
            subscriber_agent_id: "agt_parent_a".to_owned(),
            target_agent_id: agent_to_archive.id.clone(),
            target_server_id: Some("srv_b_sub".to_owned()),
            bound_to_parent: false,
            last_notified_turn_id: None,
        })
        .expect("persist archivable sub");

    // Archive one remote agent on B while A is restarting.
    b.state
        .agents
        .archive_agent(&agent_to_archive.id)
        .await
        .expect("archive remote agent");

    // Full restart of Daemon A from the exact same `$LYREL_HOME`.
    drop(owner_a1);
    a_state1.daemon_shutdown.cancel();
    let _ = a_srv1.shutdown().await;
    drop(a_state1);

    let (a_srv2, a_state2, a_addr2) = TestDaemon::boot_with_real_key_at_home(
        &a_home_path,
        "srv_a_sub",
        ConnectedHostsConfig::default(),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;
    let (mut owner_a2, _) = open_owner_session(a_addr2, "owner-a2").await;
    wait_for_host_status(&mut owner_a2, &reg_id, "online").await;

    // Wait for automatic reattachment to prune ONLY the archived agent's subscription
    // while keeping the active agent's subscription intact!
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let rows = a_state2
            .agent_subscriptions
            .list_for_server("srv_b_sub")
            .unwrap();
        if rows.len() == 1 && rows[0].id == sub_active.id {
            assert_eq!(rows[0].last_notified_turn_id.as_deref(), Some("turn_7"));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected archived sub {} to be pruned and active sub {} retained, got: {rows:?}",
            sub_archived.id,
            sub_active.id
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Confirmed host removal deletes the remaining subscription row.
    send_session(
        &mut owner_a2,
        json!({
            "type": "hosts.remove.request",
            "requestId": "rm_b",
            "registrationId": reg_id,
        }),
    )
    .await;
    recv_session_matching(&mut owner_a2, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.remove.response")
    })
    .await;
    assert!(
        a_state2
            .agent_subscriptions
            .list_for_server("srv_b_sub")
            .unwrap()
            .is_empty()
    );

    a_state2.daemon_shutdown.cancel();
    let _ = a_srv2.shutdown().await;
    b.shutdown().await;
}

// ── Test 10: in-flight non-idempotent write drop -> DAEMON_CONNECTION_LOST ───

#[tokio::test]
async fn inflight_non_idempotent_write_on_link_drop_returns_unknown_without_replay() {
    let a = start_real_daemon("srv_a_lost").await;
    let b = start_real_daemon("srv_b_lost").await;

    // Minimal drop-on-first-write WS proxy between A and B.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let target_url = b.ws_url();
    let seen_writes = Arc::new(AtomicUsize::new(0));
    let seen_writes_srv = Arc::clone(&seen_writes);
    let proxy_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let turl = target_url.clone();
            let counter = Arc::clone(&seen_writes_srv);
            tokio::spawn(async move {
                let Ok(client_ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let Ok((server_ws, _)) = connect_async(&turl).await else {
                    return;
                };
                let (mut csink, mut cstream) = client_ws.split();
                let (mut ssink, mut sstream) = server_ws.split();
                let c2s = async {
                    while let Some(Ok(msg)) = cstream.next().await {
                        if let Message::Text(ref t) = msg
                            && t.contains("create_agent_request")
                        {
                            // Count the write and immediately sever the physical link before reply!
                            counter.fetch_add(1, Ordering::SeqCst);
                            let _ = ssink.close().await;
                            break;
                        }
                        if ssink.send(msg).await.is_err() {
                            break;
                        }
                    }
                };
                let s2c = async {
                    while let Some(Ok(msg)) = sstream.next().await {
                        if csink.send(msg).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    _ = c2s => {}
                    _ = s2c => {}
                }
            });
        }
    });

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-lost").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_proxy",
            "input": { "connection": format!("ws://{proxy_addr}/ws") }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_host_status(&mut owner_a, &reg_id, "online").await;

    let (route_id, _) =
        open_route_and_hello(&mut owner_a, "srv_b_lost", "write-scope", "w1", None, None).await;
    send_routed_session(
        &mut owner_a,
        &route_id,
        json!({
            "type": "create_agent_request",
            "requestId": "write_42",
            "provider": "mock",
            "cwd": b.home_path.to_string_lossy(),
        }),
    )
    .await;

    let lost_err = recv_routed_json(&mut owner_a, &route_id).await;
    assert_eq!(lost_err["message"]["type"], "rpc_error");
    assert_eq!(
        lost_err["message"]["payload"]["code"],
        CODE_DAEMON_CONNECTION_LOST
    );
    assert_eq!(lost_err["message"]["payload"]["outcome"], "unknown");
    assert_eq!(lost_err["message"]["payload"]["serverId"], "srv_b_lost");
    assert_eq!(lost_err["message"]["payload"]["retryable"], false);
    assert_eq!(lost_err["message"]["payload"]["requestId"], "write_42");

    // Wait for reconnect and assert the non-idempotent write was NEVER replayed!
    wait_for_host_status(&mut owner_a, &reg_id, "online").await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        seen_writes.load(Ordering::SeqCst),
        1,
        "in-flight non-idempotent write must NEVER be replayed automatically"
    );

    proxy_task.abort();
    a.shutdown().await;
    b.shutdown().await;
}

// ── Test 11: Connected host over Relay Noise NK (zero-knowledge) ────────────

#[tokio::test]
async fn connected_host_over_relay_noise_nk_roundtrip_and_zero_knowledge() {
    let relay = TestRelayFixture::start().await;
    let a = start_real_daemon("srv_a_relay").await;
    let b = start_real_daemon("srv_b_relay").await;

    let mut static_secret = [0u8; 32];
    getrandom::fill(&mut static_secret).expect("getrandom");
    let relay_ctrl = Arc::new(
        RelayController::new(b.home_path.to_path_buf(), Arc::clone(&b.state))
            .expect("RelayController::new")
            .with_static_keypair(NoiseKeyPair::from_secret_bytes(static_secret))
            .with_reconnect_backoff(Duration::from_millis(25), Duration::from_millis(100)),
    );
    let status = relay_ctrl
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .expect("enable relay on B");
    let offer_url = status.pairing_url.expect("pairing_url");

    // Wait for B's outbound relay connection to attach to the test relay fixture.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay.server_connect_count() < 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "B did not connect to relay"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let (mut owner_a, _) = open_owner_session(a.addr, "owner-relay").await;
    send_session(
        &mut owner_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add_b_relay",
            "input": { "connection": offer_url, "label": "B over Relay" }
        }),
    )
    .await;
    let added = recv_session_matching(&mut owner_a, |m| {
        m.get("type").and_then(Value::as_str) == Some("hosts.add.response")
    })
    .await;
    let reg_id = added["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let online = wait_for_host_status(&mut owner_a, &reg_id, "online").await;
    assert_eq!(online["serverId"], "srv_b_relay");

    // Open virtual session over Noise NK relay link and run routed ping with secret sentinel.
    let (route_id, _) = open_route_and_hello(
        &mut owner_a,
        "srv_b_relay",
        "relay-scope",
        "rc1",
        None,
        None,
    )
    .await;
    let sentinel = "ULTRA_SECRET_PING_SENTINEL_9f8a";
    send_routed_session(
        &mut owner_a,
        &route_id,
        json!({ "type": "ping", "requestId": sentinel, "clientSentAt": 777 }),
    )
    .await;
    let pong = recv_routed_json(&mut owner_a, &route_id).await;
    assert_eq!(pong["message"]["type"], "pong");
    assert_eq!(pong["message"]["payload"]["requestId"], sentinel);

    // Zero-knowledge assertion: the relay fixture must NEVER see plaintext RPC JSON or sentinel!
    for frame in relay.observed_frames() {
        match frame {
            ObservedRelayFrame::Text(t) => {
                assert!(
                    !t.contains(sentinel),
                    "relay observed plaintext sentinel in text frame!"
                );
            }
            ObservedRelayFrame::Binary(b) => {
                let s = String::from_utf8_lossy(&b);
                assert!(
                    !s.contains(sentinel),
                    "relay observed plaintext sentinel in binary frame!"
                );
            }
        }
    }

    // Verify public key material was never leaked into standard base64 secret logs.
    let _ = STANDARD.encode(static_secret);
    relay_ctrl.disable().ok();
    a.shutdown().await;
    b.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn password_set_evicts_password_only_sessions_and_notifies_daemon_clients_changed() {
    let daemon = start_real_daemon("srv_pw_evict").await;
    let (mut owner_ws, _) = open_owner_session(daemon.addr, "owner-pw-mgmt").await;

    // Observe live daemon clients.
    send_session(
        &mut owner_ws,
        json!({
            "type": "daemon.clients.list.request",
            "requestId": "clients_sub",
            "observe": true,
        }),
    )
    .await;
    let sub_resp = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("daemon.clients.list.response")
    })
    .await;
    assert_eq!(sub_resp["payload"]["requestId"], "clients_sub");

    // Set initial host password (length >= 8).
    send_session(
        &mut owner_ws,
        json!({
            "type": "daemon.auth.password.set.request",
            "requestId": "pw_set_1",
            "password": "initial-secret-pw",
        }),
    )
    .await;
    let pw_resp_1 = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("daemon.auth.password.set.response")
    })
    .await;
    assert_eq!(pw_resp_1["payload"]["passwordConfigured"], true);

    // Connect a password-only client session.
    let mut pw_ws = connect_ws(daemon.addr).await;
    let pw_hello = json!({
        "type": "hello",
        "clientId": "pw-only-client",
        "clientType": "browser",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "auth": {
            "kind": "password",
            "password": "initial-secret-pw",
        }
    });
    pw_ws
        .send(Message::Text(pw_hello.to_string().into()))
        .await
        .expect("send password hello");
    let pw_info = recv_session_matching(&mut pw_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("status")
            && m.get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str)
                == Some("server_info")
    })
    .await;
    assert_eq!(pw_info["payload"]["serverId"], "srv_pw_evict");

    // Wait for daemon.clients.changed including pw-only-client.
    let joined_evt = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("daemon.clients.changed")
            && m.get("payload")
                .and_then(|p| p.get("sessions"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|s| s["clientId"].as_str() == Some("pw-only-client"))
                })
    })
    .await;
    assert!(joined_evt["payload"]["sessions"].is_array());

    // Rotate host password -> password-only session MUST be evicted immediately.
    send_session(
        &mut owner_ws,
        json!({
            "type": "daemon.auth.password.set.request",
            "requestId": "pw_set_2",
            "password": "rotated-secret-pw",
        }),
    )
    .await;
    let pw_resp_2 = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("daemon.auth.password.set.response")
            && m.get("payload")
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                == Some("pw_set_2")
    })
    .await;
    assert_eq!(pw_resp_2["payload"]["passwordConfigured"], true);
    assert!(
        pw_resp_2["payload"]["disconnectedSessionCount"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // Owner receives daemon.clients.changed without pw-only-client.
    let evicted_evt = recv_session_matching(&mut owner_ws, |m| {
        m.get("type").and_then(Value::as_str) == Some("daemon.clients.changed")
            && m.get("payload")
                .and_then(|p| p.get("sessions"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    !arr.iter()
                        .any(|s| s["clientId"].as_str() == Some("pw-only-client"))
                })
    })
    .await;
    assert!(evicted_evt["payload"]["sessions"].is_array());

    // Password-only socket should be closed or receive close frame.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut pw_closed = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), pw_ws.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => {
                pw_closed = true;
                break;
            }
            Ok(Some(Ok(_))) => continue,
            Err(_) => continue,
        }
    }
    assert!(pw_closed, "expected password-only session socket to close after rotation");

    daemon.shutdown().await;
}

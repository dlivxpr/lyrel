//! Black-box E2E tests for Relay Noise channel:
//! Opt-in outbound **Relay** transport, pure-Rust Noise `NK` responder (`paseo-relay-e2ee/1`),
//! `binaryCiphertext` encrypted negotiation, `65513 B` fragmentation, independent
//! `useTls` / `publicUseTls`, outbound proxy policy (`HTTP CONNECT`), idempotent duplicate
//! `e2ee_hello`, strict `1008` / `1011` downgrade & tamper protection, `relay.json` secret-free
//! `0600` persistence, and real-time `Access` revocation (`4401`) over relayed sessions.

use crate::common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use common::test_relay::{ObservedRelayFrame, TestRelayFixture};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_crypto::error::{CryptoError, CryptoErrorCode};
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_crypto::protected_records::MAX_CHUNK_DATA_BYTES;
use lyrel_crypto::secure_channel::{
    ClientHandshake, DecodedApplicationFrame, NegotiatedParams, ProtectedChannel,
    ProtectedWireFrame, REHANDSHAKE_MISMATCH_CLOSE_REASON,
};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::relay_transport::{
    RELAY_CONFIG_FILE, RelayConfig, RelayConnectionState, RelayController,
    compose_relay_pairing_url, daemon_close_code_for_crypto_error, load_relay_config,
    plan_relay_connect, validate_relay_config,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::connection_offer::{MinimumSecurityMode, parse_connection_offer_from_url};
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FRAME_TRANSPORT_OPCODE, FrameTransport, FrameTransportConfig, TransportFrame,
};
use lyrel_protocol::invite_links::{
    RelayRole, build_relay_websocket_url, parse_relay_connection_uri,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct TestDaemon {
    _home: TempDir,
    home_path: std::path::PathBuf,
    server: DaemonHttpServer,
    state: Arc<SharedDaemonState>,
    relay: Arc<RelayController>,
    server_id: String,
    static_secret: [u8; 32],
}

impl TestDaemon {
    async fn start(server_id: &str) -> Self {
        let home = TempDir::new().expect("create temp LYREL_HOME");
        let home_path = home.path().to_path_buf();
        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(&home_path).expect("daemon keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.clone(),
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
                home_path.clone(),
            )
            .expect("SharedDaemonState::initialize"),
        );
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
        let server =
            DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
                .await
                .expect("bind daemon http server");

        let mut static_secret = [0u8; 32];
        getrandom::fill(&mut static_secret).expect("getrandom");
        let relay = Arc::new(
            RelayController::new(home_path.clone(), Arc::clone(&state))
                .expect("RelayController::new")
                .with_static_keypair(NoiseKeyPair::from_secret_bytes(static_secret))
                .with_reconnect_backoff(Duration::from_millis(25), Duration::from_millis(100)),
        );

        Self {
            _home: home,
            home_path,
            server,
            state,
            relay,
            server_id: server_id.to_owned(),
            static_secret,
        }
    }

    fn noise_public_key(&self) -> [u8; 32] {
        *NoiseKeyPair::from_secret_bytes(self.static_secret).public_key()
    }

    fn noise_public_key_b64(&self) -> String {
        STANDARD.encode(self.noise_public_key())
    }

    async fn shutdown(self) {
        self.relay.shutdown().await;
        self.server.shutdown().await;
    }
}

fn fresh_ephemeral() -> NoiseKeyPair {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("ephemeral entropy");
    NoiseKeyPair::from_secret_bytes(seed)
}

async fn connect_relay_client(relay: &TestRelayFixture, slot: &str) -> WsStream {
    let url = build_relay_websocket_url(
        &relay.endpoint(),
        false,
        slot,
        None,
        RelayRole::Client,
        None,
        Some("2"),
    )
    .expect("build client relay ws url");
    let (ws, _) = connect_async(&url).await.expect("connect client to relay");
    ws
}

async fn wait_for_server_connected(relay: &TestRelayFixture) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay.server_connect_count() < 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for daemon outbound relay connection"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn recv_ws_msg(ws: &mut WsStream) -> Message {
    tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timeout waiting for ws message")
        .expect("ws stream ended")
        .expect("ws error")
}

async fn expect_close_code(ws: &mut WsStream, expected_code: u16) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for close {expected_code}"
        );
        match tokio::time::timeout(remaining, ws.next()).await {
            Ok(Some(Ok(Message::Close(Some(frame))))) => {
                assert_eq!(
                    u16::from(frame.code),
                    expected_code,
                    "unexpected close code (reason: {})",
                    frame.reason
                );
                return frame.reason.to_string();
            }
            Ok(Some(Ok(Message::Close(None)))) => {
                panic!("received close frame without code; expected {expected_code}");
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(err))) => panic!("ws error waiting for close {expected_code}: {err}"),
            Ok(None) => panic!("ws stream closed without close frame; expected {expected_code}"),
            Err(_) => panic!("timed out waiting for close {expected_code}"),
        }
    }
}

async fn handshake_client(
    ws: &mut WsStream,
    daemon_pub: [u8; 32],
    binary_ciphertext: bool,
    outer_caps_poison: Option<Value>,
) -> (ProtectedChannel, String, String) {
    let (client_hs, mut hello_json) = ClientHandshake::start(
        daemon_pub,
        fresh_ephemeral(),
        NegotiatedParams { binary_ciphertext },
    )
    .expect("ClientHandshake::start");

    if let Some(poison) = outer_caps_poison {
        let mut val: Value = serde_json::from_str(&hello_json).unwrap();
        val["capabilities"] = poison;
        hello_json = val.to_string();
    }

    ws.send(Message::Text(hello_json.clone().into()))
        .await
        .expect("send e2ee_hello");
    let ready_msg = recv_ws_msg(ws).await;
    let ready_json = ready_msg
        .into_text()
        .expect("e2ee_ready text frame")
        .to_string();
    let channel = client_hs
        .accept_ready(&ready_json)
        .expect("ClientHandshake::accept_ready");
    (channel, hello_json, ready_json)
}

async fn send_protected_text(ws: &mut WsStream, ch: &mut ProtectedChannel, text: &str) {
    match ch.encrypt_text(text).expect("encrypt_text") {
        ProtectedWireFrame::Binary(bin) => ws
            .send(Message::Binary(Bytes::from(bin)))
            .await
            .expect("send encrypted binary"),
        ProtectedWireFrame::Base64Text(b64) => ws
            .send(Message::Text(b64.into()))
            .await
            .expect("send encrypted base64 text"),
    }
}

async fn send_protected_binary(ws: &mut WsStream, ch: &mut ProtectedChannel, data: &[u8]) {
    match ch.encrypt_binary(data).expect("encrypt_binary") {
        ProtectedWireFrame::Binary(bin) => ws
            .send(Message::Binary(Bytes::from(bin)))
            .await
            .expect("send encrypted binary"),
        ProtectedWireFrame::Base64Text(b64) => ws
            .send(Message::Text(b64.into()))
            .await
            .expect("send encrypted base64 text"),
    }
}

async fn recv_protected(ws: &mut WsStream, ch: &mut ProtectedChannel) -> DecodedApplicationFrame {
    let msg = recv_ws_msg(ws).await;
    let wire = match msg {
        Message::Binary(bin) => ProtectedWireFrame::Binary(bin.to_vec()),
        Message::Text(text) => ProtectedWireFrame::Base64Text(text.to_string()),
        other => panic!("unexpected ws message on protected channel: {other:?}"),
    };
    ch.decrypt_frame(&wire)
        .expect("decrypt inbound protected frame")
}

async fn recv_protected_json(ws: &mut WsStream, ch: &mut ProtectedChannel) -> Value {
    match recv_protected(ws, ch).await {
        DecodedApplicationFrame::Text(t) => serde_json::from_str(&t).expect("valid json"),
        DecodedApplicationFrame::Binary(_) => panic!("expected text JSON frame"),
    }
}

async fn connect_direct_open(addr: std::net::SocketAddr, client_id: &str) -> (WsStream, Value) {
    let (mut ws, _) = connect_async(&format!("ws://{addr}/ws"))
        .await
        .expect("direct ws connect");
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
    let info: Value =
        serde_json::from_str(&recv_ws_msg(&mut ws).await.into_text().unwrap()).unwrap();
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    (ws, info)
}

async fn admit_relayed_device(
    ws: &mut WsStream,
    ch: &mut ProtectedChannel,
    client_id: &str,
    device_seed: &[u8; 32],
    invite: Option<&str>,
) -> Value {
    let pub_b64 = ed25519_public_key_b64(device_seed);
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "mobile",
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pub_b64,
            "label": "Test Phone",
            "clientType": "mobile",
        },
        "capabilities": {
            "owned_subscriptions": true,
            "binary_chunking_v1": true,
            "evolvable_hello_rejection": true,
        }
    });
    if let Some(tok) = invite {
        hello["invite"] = json!(tok);
    }
    send_protected_text(ws, ch, &hello.to_string()).await;
    let challenge = recv_protected_json(ws, ch).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().expect("challenge nonce");
    let server_id = challenge["serverId"].as_str().expect("challenge serverId");
    let daemon_pk = challenge["daemonPublicKeyB64"]
        .as_str()
        .expect("challenge daemonPublicKeyB64");
    let sig = sign_device_auth(device_seed, server_id, daemon_pk, nonce);
    let proof = json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": sig,
    });
    send_protected_text(ws, ch, &proof.to_string()).await;
    recv_protected_json(ws, ch).await
}

// ---------------------------------------------------------------------------
// Test 1: Default silent / zero outbound connections
// ---------------------------------------------------------------------------

#[tokio::test]
async fn default_relay_controller_is_silent_with_zero_outbound_connections() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_silent").await;

    assert!(!daemon.relay.config().enabled);
    assert_eq!(daemon.relay.status().state, RelayConnectionState::Disabled);
    assert!(daemon.relay.pairing_url().is_none());
    assert!(daemon.state.relay_pairing_url().is_none());
    assert!(!daemon.home_path.join(RELAY_CONFIG_FILE).exists());

    // Calling start_if_enabled on default config must perform ZERO outbound connections.
    daemon.relay.start_if_enabled().expect("start_if_enabled");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(relay_fixture.server_connect_count(), 0);

    // Explicitly saving `enabled: false` with a real local endpoint still connects nowhere.
    let cfg = RelayConfig {
        enabled: false,
        endpoint: relay_fixture.endpoint(),
        use_tls: false,
        public_use_tls: true,
        route_id: None,
        pairing_base_url: None,
    };
    lyrel_daemon::relay_transport::save_relay_config(&daemon.home_path, &cfg).unwrap();
    let second = Arc::new(
        RelayController::new(daemon.home_path.clone(), Arc::clone(&daemon.state))
            .expect("reload controller"),
    );
    second
        .start_if_enabled()
        .expect("start_if_enabled disabled");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(relay_fixture.server_connect_count(), 0);

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 2: Enabled + paired Noise NK handshake, binaryCiphertext, >65513B
//         fragmentation, zero-knowledge relay, secret-free 0600 relay.json,
//         and InviteLinks integration with access governance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn enabled_relay_noise_nk_binary_roundtrip_and_zero_knowledge_fixture() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_e2e").await;

    let status = daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: true,
            route_id: None,
            pairing_base_url: Some("lyrel://pair".to_owned()),
        })
        .expect("enable relay");
    assert!(status.enabled);
    assert!(status.pairing_url.is_some());

    // Verify relay.json contains NO private Noise key and NO invite token.
    let persisted_raw =
        std::fs::read_to_string(daemon.home_path.join(RELAY_CONFIG_FILE)).expect("read relay.json");
    let secret_b64 = STANDARD.encode(daemon.static_secret);
    assert!(!persisted_raw.contains(&secret_b64));
    assert!(!persisted_raw.to_ascii_lowercase().contains("private"));
    assert!(!persisted_raw.to_ascii_lowercase().contains("secret"));
    assert!(!persisted_raw.to_ascii_lowercase().contains("invite"));
    let reloaded = load_relay_config(&daemon.home_path).expect("reload relay.json");
    assert!(reloaded.enabled);
    assert!(!reloaded.use_tls);
    assert!(reloaded.public_use_tls);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(daemon.home_path.join(RELAY_CONFIG_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Verify access.invitation.create automatically returns protected InviteLinks.
    let (mut admin_ws, _) = connect_direct_open(daemon.server.local_addr(), "cli_admin").await;
    let create_inv = json!({
        "type": "session",
        "message": {
            "type": "access.invitation.create.request",
            "requestId": "req_inv_1",
            "targetKind": "new_account",
            "targetLabel": "Remote Phone",
            "targetPermissions": ["workspace.read"],
            "expiresInMs": 60_000
        }
    });
    admin_ws
        .send(Message::Text(create_inv.to_string().into()))
        .await
        .unwrap();
    let inv_resp: Value =
        serde_json::from_str(&recv_ws_msg(&mut admin_ws).await.into_text().unwrap()).unwrap();
    let inv_token = inv_resp["message"]["payload"]["token"]
        .as_str()
        .expect("invite token")
        .to_owned();
    let app_link = inv_resp["message"]["payload"]["links"]["app"]
        .as_str()
        .expect("links.app");
    let relay_link = inv_resp["message"]["payload"]["links"]["relay"]
        .as_str()
        .expect("links.relay");
    assert!(!persisted_raw.contains(&inv_token));

    let parsed_app = parse_connection_offer_from_url(app_link)
        .expect("parse app offer")
        .expect("offer present");
    assert_eq!(
        parsed_app.minimum_security_mode(),
        MinimumSecurityMode::Protected
    );
    assert_eq!(parsed_app.use_tls(), Some(true));
    assert_eq!(
        parsed_app.daemon_public_key_b64(),
        daemon.noise_public_key_b64()
    );
    assert_eq!(parsed_app.invite(), Some(inv_token.as_str()));

    let parsed_relay = parse_relay_connection_uri(relay_link).expect("parse relay uri");
    assert_eq!(parsed_relay.offer.use_tls(), Some(true));
    assert_eq!(parsed_relay.offer.invite(), Some(inv_token.as_str()));

    wait_for_server_connected(&relay_fixture).await;

    // Client connects through local relay fixture; poison unauthenticated outer `capabilities`
    // claiming binaryCiphertext=true while encrypted 2-byte payload offers binaryCiphertext=true.
    let mut client_ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut ch, _hello_json, _ready_json) = handshake_client(
        &mut client_ws,
        daemon.noise_public_key(),
        true,
        Some(json!({ "binaryCiphertext": false })), // ignored!
    )
    .await;
    assert!(ch.params().binary_ciphertext);

    // Send session hello over encrypted Noise NK channel and verify relayProtectedSecurity feature.
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_relay_1",
        "clientType": "mobile",
        "capabilities": {
            "owned_subscriptions": true,
            "binary_chunking_v1": true,
            "frame_codecs": ["deflate-raw"],
            "evolvable_hello_rejection": true,
        }
    });
    send_protected_text(&mut client_ws, &mut ch, &hello.to_string()).await;
    let info = recv_protected_json(&mut client_ws, &mut ch).await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    assert_eq!(
        info["message"]["payload"]["features"]["relayProtectedSecurity"],
        json!(true)
    );

    // Bidirectional JSON RPC round-trip over encrypted channel.
    let secret_marker = "SECRET_MARKER_ZERO_KNOWLEDGE_8492";
    let ping_req = json!({
        "type": "ping",
        "id": secret_marker,
    });
    send_protected_text(&mut client_ws, &mut ch, &ping_req.to_string()).await;
    let pong = recv_protected_json(&mut client_ws, &mut ch).await;
    assert_eq!(pong["type"], "pong");

    // Multi-chunk (> 65513 B) encrypted binary FrameTransport (0x31) round-trip!
    let large_rpc = json!({
        "type": "session",
        "message": {
            "type": "access.status.get.request",
            "requestId": format!("req_big_{}", "A".repeat(MAX_CHUNK_DATA_BYTES + 8_000)),
        }
    });
    let mut ft = FrameTransport::new(
        FrameTransportConfig::default(),
        Some(Box::new(DeflateRawCodec)),
    )
    .unwrap();
    let encoded_ft = ft
        .encode_outbound(TransportFrame::Text(large_rpc.to_string()))
        .expect("encode large FrameTransport frame");
    assert!(!encoded_ft.is_empty());
    for chunk in encoded_ft {
        let raw_bytes = match chunk {
            TransportFrame::Binary(b) => b.to_vec(),
            TransportFrame::Text(t) => t.into_bytes(),
        };
        assert_eq!(raw_bytes[0], FRAME_TRANSPORT_OPCODE);
        send_protected_binary(&mut client_ws, &mut ch, &raw_bytes).await;
    }
    let big_reply = recv_protected(&mut client_ws, &mut ch).await;
    let big_json: Value = match big_reply {
        DecodedApplicationFrame::Text(t) => serde_json::from_str(&t).unwrap(),
        DecodedApplicationFrame::Binary(b) => match ft
            .decode_inbound(TransportFrame::Binary(Bytes::from(b)))
            .unwrap()
        {
            Some(TransportFrame::Text(t)) => serde_json::from_str(&t).unwrap(),
            Some(TransportFrame::Binary(_)) => panic!("unexpected inner binary"),
            None => panic!("expected complete FrameTransport reply"),
        },
    };
    assert_eq!(big_json["message"]["type"], "access.status.get.response");

    // Zero-knowledge assertion: the relay MUST NOT have seen any plaintext RPC or marker.
    for frame in relay_fixture.observed_frames() {
        match frame {
            ObservedRelayFrame::Text(t) => {
                assert!(!t.contains(secret_marker), "relay saw plaintext marker!");
                assert!(
                    !t.contains("server_info"),
                    "relay saw plaintext server_info!"
                );
                assert!(!t.contains("access.status.get"), "relay saw plaintext RPC!");
            }
            ObservedRelayFrame::Binary(b) => {
                let lossy = String::from_utf8_lossy(&b);
                assert!(
                    !lossy.contains(secret_marker),
                    "relay saw marker in binary!"
                );
                assert!(
                    !lossy.contains("server_info"),
                    "relay saw server_info in binary!"
                );
            }
        }
    }

    // Disabling clears pairing URL and stops outbound connections.
    let disabled = daemon.relay.disable().expect("disable relay");
    assert!(!disabled.enabled);
    assert!(daemon.state.relay_pairing_url().is_none());

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 3: Independent useTls vs publicUseTls reflected in pairing offer URL
// ---------------------------------------------------------------------------

#[tokio::test]
async fn independent_use_tls_and_public_use_tls_in_pairing_offer() {
    let daemon = TestDaemon::start("srv_t03_tls").await;
    let route_id = format!("rt-{}", "a".repeat(52));

    let cfg_plain_in_tls_out = RelayConfig {
        enabled: true,
        endpoint: "relay.example.test:8443".to_owned(),
        use_tls: false,
        public_use_tls: true,
        route_id: Some(route_id.clone()),
        pairing_base_url: Some("https://app.example.test/pair".to_owned()),
    };
    let plan = plan_relay_connect(
        &cfg_plain_in_tls_out,
        &daemon.server_id,
        None,
        &ProxyConfig::default(),
    )
    .expect("plan");
    assert!(plan.ws_url.starts_with("ws://relay.example.test:8443/ws?"));
    assert!(plan.ws_url.contains(&format!("serverId={route_id}")));
    let pairing = compose_relay_pairing_url(
        &cfg_plain_in_tls_out,
        &daemon.server_id,
        &daemon.noise_public_key_b64(),
    )
    .expect("pairing url");
    let offer = parse_connection_offer_from_url(&pairing).unwrap().unwrap();
    assert_eq!(offer.use_tls(), Some(true));
    assert_eq!(offer.route_id(), Some(route_id.as_str()));
    assert_eq!(
        offer.minimum_security_mode(),
        MinimumSecurityMode::Protected
    );

    let cfg_tls_in_plain_out = RelayConfig {
        enabled: true,
        endpoint: "relay.example.test:8443".to_owned(),
        use_tls: true,
        public_use_tls: false,
        route_id: None,
        pairing_base_url: None,
    };
    let plan2 = plan_relay_connect(
        &cfg_tls_in_plain_out,
        &daemon.server_id,
        None,
        &ProxyConfig::default(),
    )
    .expect("plan2");
    assert!(
        plan2
            .ws_url
            .starts_with("wss://relay.example.test:8443/ws?")
    );
    let pairing2 = compose_relay_pairing_url(
        &cfg_tls_in_plain_out,
        &daemon.server_id,
        &daemon.noise_public_key_b64(),
    )
    .expect("pairing url 2");
    let offer2 = parse_connection_offer_from_url(&pairing2).unwrap().unwrap();
    assert_eq!(offer2.use_tls(), Some(false));

    // Reject invalid routeId and illegal pairingBaseUrl schemes.
    let mut bad_route = cfg_plain_in_tls_out.clone();
    bad_route.route_id = Some("rt-BAD".to_owned());
    assert!(validate_relay_config(&bad_route).is_err());
    let mut bad_base = cfg_plain_in_tls_out.clone();
    bad_base.pairing_base_url = Some("javascript:alert(1)".to_owned());
    assert!(validate_relay_config(&bad_base).is_err());

    daemon.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 4: Outbound proxy policy honored via local HTTP CONNECT proxy tunnel
// ---------------------------------------------------------------------------

#[tokio::test]
async fn outbound_proxy_policy_honored_and_http_connect_tunnel_works() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_proxy").await;

    // Loopback bypasses proxy automatically unless explicitly targeted without bypass.
    let default_proxy = ProxyConfig {
        http_proxy: Some("http://user:pass@127.0.0.1:9999".to_owned()),
        https_proxy: Some("http://user:pass@127.0.0.1:9999".to_owned()),
        no_proxy: vec!["localhost".to_owned(), "127.0.0.1".to_owned()],
    };
    let loopback_plan = plan_relay_connect(
        &RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        },
        &daemon.server_id,
        None,
        &default_proxy,
    )
    .unwrap();
    assert!(loopback_plan.proxy_url.is_none());

    // Start a real local HTTP CONNECT proxy fixture that counts tunneled requests and checks auth.
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let proxy_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let proxy_hits_srv = Arc::clone(&proxy_hits);
    let expected_target = relay_fixture.endpoint();
    let proxy_task = tokio::spawn(async move {
        if let Ok((mut client_tcp, _)) = proxy_listener.accept().await {
            let mut buf = [0u8; 1024];
            let n = client_tcp.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(
                req.starts_with(&format!("CONNECT {expected_target} HTTP/1.1")),
                "unexpected CONNECT line: {req}"
            );
            assert!(req.contains("Proxy-Authorization: Basic "));
            proxy_hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut upstream = TcpStream::connect(&expected_target).await.unwrap();
            client_tcp
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut client_tcp, &mut upstream).await;
        }
    });

    // Force proxy selection (empty no_proxy) to verify HTTP CONNECT tunneling end-to-end.
    let forced_proxy = ProxyConfig {
        http_proxy: Some(format!("http://alice:s3cr3t@{proxy_addr}")),
        https_proxy: None,
        no_proxy: Vec::new(),
    };
    let proxy_plan = plan_relay_connect(
        &RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        },
        &daemon.server_id,
        None,
        &forced_proxy,
    )
    .unwrap();
    assert!(proxy_plan.proxy_url.is_some());

    let ws = lyrel_daemon::relay_transport::connect_relay_ws(&proxy_plan)
        .await
        .expect("connect through HTTP CONNECT proxy");
    assert_eq!(proxy_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    drop(ws);
    let _ = proxy_task.await;
    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 5: Exact duplicate e2ee_hello resends cached e2ee_ready without
//         resetting transport nonces
// ---------------------------------------------------------------------------

#[tokio::test]
async fn exact_duplicate_e2ee_hello_resends_cached_ready_without_resetting_nonces() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_retry_ok").await;

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();
    wait_for_server_connected(&relay_fixture).await;

    let mut client_ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut ch, hello_json, ready_json) =
        handshake_client(&mut client_ws, daemon.noise_public_key(), true, None).await;

    // Exchange frame #1 to advance Noise nonces past 0.
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_retry_ok",
        "clientType": "browser",
    });
    send_protected_text(&mut client_ws, &mut ch, &hello.to_string()).await;
    let info = recv_protected_json(&mut client_ws, &mut ch).await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    let send_nonce_before = ch.send_nonce();
    let recv_nonce_before = ch.receive_nonce();
    assert!(send_nonce_before >= 1 && recv_nonce_before >= 1);

    // Resend the EXACT original `e2ee_hello` JSON -> must receive identical cached `e2ee_ready`.
    client_ws
        .send(Message::Text(hello_json.into()))
        .await
        .expect("resend exact e2ee_hello");
    let resent = recv_ws_msg(&mut client_ws)
        .await
        .into_text()
        .expect("resent ready text")
        .to_string();
    assert_eq!(resent, ready_json);

    // Subsequent encrypted messages MUST continue monotonically with unchanged nonce sequence.
    send_protected_text(
        &mut client_ws,
        &mut ch,
        &json!({ "type": "ping" }).to_string(),
    )
    .await;
    let pong = recv_protected_json(&mut client_ws, &mut ch).await;
    assert_eq!(pong["type"], "pong");
    assert!(ch.send_nonce() > send_nonce_before);
    assert!(ch.receive_nonce() > recv_nonce_before);

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 6: Mismatched retry e2ee_hello closes with 1008
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mismatched_retry_e2ee_hello_closes_with_1008() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_retry_bad").await;

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();
    wait_for_server_connected(&relay_fixture).await;

    let mut client_ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (_ch, _hello_json, _ready_json) =
        handshake_client(&mut client_ws, daemon.noise_public_key(), true, None).await;

    // Build a second fresh e2ee_hello with a different ephemeral key -> transcript mismatch -> 1008.
    let (_other_hs, other_hello_json) = ClientHandshake::start(
        daemon.noise_public_key(),
        fresh_ephemeral(),
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .unwrap();
    client_ws
        .send(Message::Text(other_hello_json.into()))
        .await
        .unwrap();
    let reason = expect_close_code(&mut client_ws, DaemonCloseCode::PolicyViolation.code()).await;
    assert_eq!(reason, REHANDSHAKE_MISMATCH_CLOSE_REASON);

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 7: Legacy / missing protected e2ee_hello & pre-handshake frames -> 1008
// ---------------------------------------------------------------------------

#[tokio::test]
async fn legacy_missing_protected_and_prehandshake_frames_close_with_1008() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_legacy").await;

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();

    // Case A: Legacy NaCl box style `e2ee_hello` missing `protected`.
    wait_for_server_connected(&relay_fixture).await;
    let mut ws1 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let legacy_hello = json!({
        "type": "e2ee_hello",
        "clientPublicKey": STANDARD.encode([7u8; 32]),
        "capabilities": { "binaryCiphertext": true }
    });
    ws1.send(Message::Text(legacy_hello.to_string().into()))
        .await
        .unwrap();
    expect_close_code(&mut ws1, DaemonCloseCode::PolicyViolation.code()).await;

    // Wait for daemon reconnect for Case B.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Case B: Plain binary frame sent before Noise NK handshake.
    let mut ws2 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    ws2.send(Message::Binary(Bytes::from_static(b"not-a-handshake")))
        .await
        .unwrap();
    expect_close_code(&mut ws2, DaemonCloseCode::PolicyViolation.code()).await;

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 8: Tampered record, oversized fragment, and plaintext JSON -> 1011
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tampered_record_oversized_fragment_and_plaintext_json_close_with_1011() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_tamper").await;

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();

    // Case A: Tampered ciphertext byte (AEAD auth failure) -> 1011.
    wait_for_server_connected(&relay_fixture).await;
    let mut ws1 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut ch1, _, _) = handshake_client(&mut ws1, daemon.noise_public_key(), true, None).await;
    let ProtectedWireFrame::Binary(mut ct) = ch1.encrypt_text(r#"{"type":"ping"}"#).unwrap() else {
        panic!("expected binary wire frame");
    };
    let last = ct.len() - 1;
    ct[last] ^= 0x55;
    ws1.send(Message::Binary(Bytes::from(ct))).await.unwrap();
    expect_close_code(&mut ws1, DaemonCloseCode::InternalError.code()).await;

    // Case B: Oversized/malformed fragment header -> 1011.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut ws2 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (_ch2, _, _) = handshake_client(&mut ws2, daemon.noise_public_key(), true, None).await;
    let mut bad_frag = Vec::with_capacity(64);
    bad_frag.extend_from_slice(&65_535u16.to_be_bytes());
    bad_frag.extend_from_slice(&[0xaa; 62]);
    ws2.send(Message::Binary(Bytes::from(bad_frag)))
        .await
        .unwrap();
    expect_close_code(&mut ws2, DaemonCloseCode::InternalError.code()).await;

    // Case C: Plaintext JSON injected after binary channel established -> 1011.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 3 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut ws3 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (_ch3, _, _) = handshake_client(&mut ws3, daemon.noise_public_key(), true, None).await;
    ws3.send(Message::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    expect_close_code(&mut ws3, DaemonCloseCode::InternalError.code()).await;

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 9: Base64 text mode round-trip + rejects unexpected binary with 1011
//         + rejects plaintext JSON with 1011
// ---------------------------------------------------------------------------

#[tokio::test]
async fn base64_text_mode_roundtrip_and_rejects_unexpected_binary_and_json_with_1011() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_b64").await;

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();

    wait_for_server_connected(&relay_fixture).await;
    let mut ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut ch, _, _) = handshake_client(&mut ws, daemon.noise_public_key(), false, None).await;
    assert!(!ch.params().binary_ciphertext);

    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_b64",
        "clientType": "browser",
    });
    send_protected_text(&mut ws, &mut ch, &hello.to_string()).await;
    let info = recv_protected_json(&mut ws, &mut ch).await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");

    // Plaintext JSON injected in base64 text mode -> 1011.
    ws.send(Message::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    expect_close_code(&mut ws, DaemonCloseCode::InternalError.code()).await;

    // Wait for reconnect, then test unexpected binary frame in base64 text mode -> 1011.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut ws2 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (_ch2, _, _) = handshake_client(&mut ws2, daemon.noise_public_key(), false, None).await;
    ws2.send(Message::Binary(Bytes::from_static(b"\x01\x02\x03")))
        .await
        .unwrap();
    expect_close_code(&mut ws2, DaemonCloseCode::InternalError.code()).await;

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 10: Access credential & account revocation disconnect active relayed
//          sessions immediately with 4401
// ---------------------------------------------------------------------------

#[tokio::test]
async fn access_credential_and_account_revoke_disconnect_relayed_session_with_4401() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_revoke").await;
    daemon
        .state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .expect("set protected mode");

    daemon
        .relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();

    // Enroll a device credential via AccessService directly (owner admin action).
    let (mut admin_ws, _) = {
        daemon
            .state
            .access
            .set_policy(Some(AccessMode::Open), None)
            .ok(); // one-way relay_requires_auth stays latched true!
        connect_direct_open(daemon.server.local_addr(), "cli_admin_rev").await
    };
    assert!(
        daemon
            .state
            .access
            .get_policy()
            .unwrap()
            .relay_requires_auth
    );

    // Create pairing invitation via access governance RPC.
    let create_inv = json!({
        "type": "session",
        "message": {
            "type": "access.invitation.create.request",
            "requestId": "req_inv_rev",
            "targetKind": "new_account",
            "targetLabel": "Revoke Target",
            "targetPermissions": ["workspace.read"],
            "expiresInMs": 60_000
        }
    });
    admin_ws
        .send(Message::Text(create_inv.to_string().into()))
        .await
        .unwrap();
    let inv_resp: Value =
        serde_json::from_str(&recv_ws_msg(&mut admin_ws).await.into_text().unwrap()).unwrap();
    let inv_token = inv_resp["message"]["payload"]["token"]
        .as_str()
        .expect("token")
        .to_owned();

    // Unauthenticated client over relay MUST be rejected because relay_requires_auth is true!
    wait_for_server_connected(&relay_fixture).await;
    let mut unauth_ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut unauth_ch, _, _) =
        handshake_client(&mut unauth_ws, daemon.noise_public_key(), true, None).await;
    let unauth_hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_unauth_relay",
        "clientType": "mobile",
        "capabilities": { "evolvable_hello_rejection": true },
    });
    send_protected_text(&mut unauth_ws, &mut unauth_ch, &unauth_hello.to_string()).await;
    let rej = recv_protected_json(&mut unauth_ws, &mut unauth_ch).await;
    assert_eq!(rej["type"], "hello.rejected");
    expect_close_code(&mut unauth_ws, DaemonCloseCode::DaemonAuthFailed.code()).await;

    // Wait for daemon reconnect, then admit paired device over relay using invite token.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut dev_ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut dev_ch, _, _) =
        handshake_client(&mut dev_ws, daemon.noise_public_key(), true, None).await;
    let dev_seed = [42u8; 32];
    let info = admit_relayed_device(
        &mut dev_ws,
        &mut dev_ch,
        "cli_relayed_dev",
        &dev_seed,
        Some(&inv_token),
    )
    .await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    let account_id = info["message"]["payload"]["accountId"]
        .as_str()
        .expect("accountId")
        .to_owned();

    // Look up credential ID and revoke it via access.credential.revoke RPC.
    let list_req = json!({
        "type": "session",
        "message": {
            "type": "access.accounts.list.request",
            "requestId": "req_list_acc"
        }
    });
    admin_ws
        .send(Message::Text(list_req.to_string().into()))
        .await
        .unwrap();
    let list_resp: Value =
        serde_json::from_str(&recv_ws_msg(&mut admin_ws).await.into_text().unwrap()).unwrap();
    let cred_id = list_resp["message"]["payload"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"].as_str() == Some(account_id.as_str()))
        .and_then(|a| a["credentials"].as_array())
        .and_then(|cs| cs.first())
        .and_then(|c| c["id"].as_str())
        .expect("enrolled credential id")
        .to_owned();

    let revoke_req = json!({
        "type": "session",
        "message": {
            "type": "access.credential.revoke.request",
            "requestId": "req_rev_cred",
            "credentialId": cred_id,
        }
    });
    admin_ws
        .send(Message::Text(revoke_req.to_string().into()))
        .await
        .unwrap();
    let rev_resp: Value =
        serde_json::from_str(&recv_ws_msg(&mut admin_ws).await.into_text().unwrap()).unwrap();
    assert_eq!(rev_resp["message"]["payload"]["revoked"], true);

    // Relayed session MUST close immediately with 4401!
    expect_close_code(&mut dev_ws, DaemonCloseCode::DaemonAuthFailed.code()).await;

    // Second device: test account revoke disconnects relayed session with 4401.
    let create_inv2 = json!({
        "type": "session",
        "message": {
            "type": "access.invitation.create.request",
            "requestId": "req_inv_rev2",
            "targetKind": "new_account",
            "targetLabel": "Account Revoke Target",
            "targetPermissions": ["workspace.read"],
            "expiresInMs": 60_000
        }
    });
    admin_ws
        .send(Message::Text(create_inv2.to_string().into()))
        .await
        .unwrap();
    let inv_resp2: Value =
        serde_json::from_str(&recv_ws_msg(&mut admin_ws).await.into_text().unwrap()).unwrap();
    let inv_token2 = inv_resp2["message"]["payload"]["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay_fixture.server_connect_count() < 3 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut dev_ws2 = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut dev_ch2, _, _) =
        handshake_client(&mut dev_ws2, daemon.noise_public_key(), true, None).await;
    let dev_seed2 = [99u8; 32];
    let info2 = admit_relayed_device(
        &mut dev_ws2,
        &mut dev_ch2,
        "cli_relayed_dev2",
        &dev_seed2,
        Some(&inv_token2),
    )
    .await;
    let account_id2 = info2["message"]["payload"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();

    let revoke_acc = json!({
        "type": "session",
        "message": {
            "type": "access.account.revoke.request",
            "requestId": "req_rev_acc",
            "accountId": account_id2,
        }
    });
    admin_ws
        .send(Message::Text(revoke_acc.to_string().into()))
        .await
        .unwrap();
    let _ = recv_ws_msg(&mut admin_ws).await;
    expect_close_code(&mut dev_ws2, DaemonCloseCode::DaemonAuthFailed.code()).await;

    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 12: Multi-chunk >65513B Noise record round-trip & anti-OOM max_frame_bytes -> 1011
// ---------------------------------------------------------------------------

#[tokio::test]
async fn noise_multi_chunk_65513_and_max_frame_bytes_limit() {
    let relay_fixture = TestRelayFixture::start().await;
    let daemon = TestDaemon::start("srv_t03_chunk65k").await;

    // Restrict daemon max_frame_bytes to 100 KiB so we can deterministically verify both:
    //  (a) a 70_000 B (> 65513 B) multi-chunk Noise record round-trips cleanly, and
    //  (b) a 110_000 B (> 100 KiB) multi-chunk Noise record is rejected with 1011 before OOM.
    let limited_relay = Arc::new(
        RelayController::new(daemon.home_path.clone(), Arc::clone(&daemon.state))
            .unwrap()
            .with_static_keypair(NoiseKeyPair::from_secret_bytes(daemon.static_secret))
            .with_max_frame_bytes(100 * 1024)
            .with_reconnect_backoff(Duration::from_millis(25), Duration::from_millis(100)),
    );
    limited_relay
        .enable(RelayConfig {
            enabled: true,
            endpoint: relay_fixture.endpoint(),
            use_tls: false,
            public_use_tls: false,
            route_id: None,
            pairing_base_url: None,
        })
        .unwrap();

    wait_for_server_connected(&relay_fixture).await;
    let mut ws = connect_relay_client(&relay_fixture, &daemon.server_id).await;
    let (mut ch, _, _) = handshake_client(&mut ws, daemon.noise_public_key(), true, None).await;

    // Admit session first.
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_chunk65k",
        "clientType": "browser",
    });
    send_protected_text(&mut ws, &mut ch, &hello.to_string()).await;
    let info = recv_protected_json(&mut ws, &mut ch).await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");

    // Build a 70_000 B valid JSON ping (> MAX_CHUNK_DATA_BYTES = 65513 B) so Noise NK splits it
    // across 2 encrypted chunks on the wire.
    let pad_70k: String = (0..70_000)
        .map(|i| char::from(b'a' + ((i * 31 + 7) % 26) as u8))
        .collect();
    let big_ping = json!({ "type": "ping", "pad": pad_70k }).to_string();
    assert!(big_ping.len() > MAX_CHUNK_DATA_BYTES);
    let ProtectedWireFrame::Binary(ct_70k) = ch.encrypt_text(&big_ping).unwrap() else {
        panic!("expected binary wire frame");
    };
    assert!(ct_70k.len() > MAX_CHUNK_DATA_BYTES + 24);
    ws.send(Message::Binary(Bytes::from(ct_70k))).await.unwrap();
    let pong = recv_protected_json(&mut ws, &mut ch).await;
    assert_eq!(pong["type"], "pong");

    // Now send a 110_000 B frame exceeding the daemon's 100 KiB max_frame_bytes -> 1011.
    let too_big = json!({ "type": "ping", "pad": "x".repeat(110_000) }).to_string();
    send_protected_text(&mut ws, &mut ch, &too_big).await;
    expect_close_code(&mut ws, DaemonCloseCode::InternalError.code()).await;

    limited_relay.shutdown().await;
    daemon.shutdown().await;
    relay_fixture.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 11: Crypto error -> daemon close code mapping & Debug redaction
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crypto_error_mapping_and_debug_redaction() {
    assert_eq!(
        daemon_close_code_for_crypto_error(&CryptoError::new(
            CryptoErrorCode::ProtectedModeRequired,
            "required"
        )),
        1008
    );
    assert_eq!(
        daemon_close_code_for_crypto_error(&CryptoError::rehandshake_mismatch()),
        1008
    );
    assert_eq!(
        daemon_close_code_for_crypto_error(&CryptoError::new(
            CryptoErrorCode::AuthenticationFailed,
            "bad tag"
        )),
        1011
    );
    assert_eq!(
        daemon_close_code_for_crypto_error(&CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "too large"
        )),
        1011
    );
    assert_eq!(
        daemon_close_code_for_crypto_error(&CryptoError::new(
            CryptoErrorCode::NonceExhausted,
            "exhausted"
        )),
        1011
    );

    let daemon = TestDaemon::start("srv_t03_dbg").await;
    let dbg = format!("{:?}", daemon.relay);
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains(&STANDARD.encode(daemon.static_secret)));
    daemon.shutdown().await;
}

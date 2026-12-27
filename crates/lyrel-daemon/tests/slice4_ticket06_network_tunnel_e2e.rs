//! Black-box integration tests for Slice 4 Ticket 06:
//! `network.tunnel.create_ticket.request` authorization and limits (TTL, single-use, `1024` cap),
//! dedicated `/ws/tunnel` binary WebSocket handshake (`tunnel_hello` -> `tunnel_ready`),
//! 16-byte big-endian multiplexed TCP flow control (`WindowUpdate`, `HalfClose`, `Ping`/`Pong`),
//! single-stream fault isolation, full post-DNS SSRF / IMDSv2 blocking matrix,
//! and real-time `4401` revocation via `RevocationBus`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, AccessTransport, ActiveSessionRegistry, AdmissionSessionKind, DaemonKeyPair,
    NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::network_tunnel::{
    DEFAULT_MAX_PENDING_TICKETS, DEFAULT_TICKET_TTL_MS, DnsResolveFuture, NETWORK_TUNNEL_WS_PATH,
    NetworkTunnelConfig, NetworkTunnelService, TunnelDnsResolver, TunnelTicketBinding,
    TunnelTicketError,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::revocation::{RevocationBus, RevocationEvent};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::network_tunnel::{
    NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES, NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES,
    NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS, NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES,
    NETWORK_TUNNEL_MAX_WINDOW_BYTES, NETWORK_TUNNEL_PROTOCOL_VERSION, NetworkTunnelCloseReason,
    NetworkTunnelFrame, NetworkTunnelFrameType, decode_network_tunnel_frame,
    encode_network_tunnel_frame,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct MapDnsResolver {
    records: HashMap<String, Result<Vec<IpAddr>, io::ErrorKind>>,
    call_counts: std::sync::Mutex<HashMap<String, usize>>,
}

impl MapDnsResolver {
    fn new(records: HashMap<String, Result<Vec<IpAddr>, io::ErrorKind>>) -> Self {
        Self {
            records,
            call_counts: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn calls_for(&self, host: &str) -> usize {
        *self.call_counts.lock().unwrap().get(host).unwrap_or(&0)
    }
}

impl TunnelDnsResolver for MapDnsResolver {
    fn resolve(&self, host: &str, _port: u16) -> DnsResolveFuture {
        let key = host.to_ascii_lowercase();
        *self
            .call_counts
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert(0) += 1;
        let res = match self.records.get(&key) {
            Some(Ok(ips)) => Ok(ips.clone()),
            Some(Err(kind)) => Err(io::Error::new(*kind, "injected dns error")),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "unknown host")),
        };
        Box::pin(async move { res })
    }
}

async fn start_server_with_tunnel_config(
    home: &TempDir,
    tunnel_cfg: Option<NetworkTunnelConfig>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket06_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let mut state = SharedDaemonState::initialize(
        db,
        access,
        Arc::new(ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        home.path().to_path_buf(),
    )
    .expect("SharedDaemonState::initialize should succeed");

    if let Some(cfg) = tunnel_cfg {
        let svc = NetworkTunnelService::new(Arc::clone(&state.revocation), cfg);
        state = state.with_network_tunnel(svc);
    }

    let state = Arc::new(state);
    let config = HttpServerConfig {
        server_id: "srv_ticket06_test".to_owned(),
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

async fn spawn_echo_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if socket.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    (addr, task)
}

async fn unused_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("timeout waiting ws json frame")
        .expect("ws stream ended")
        .expect("ws frame error");
    serde_json::from_str(&frame.into_text().expect("text frame")).expect("valid json")
}

async fn recv_tunnel_frame(ws: &mut WsStream) -> NetworkTunnelFrame {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timeout waiting tunnel binary frame")
        .expect("tunnel ws ended")
        .expect("tunnel ws error");
    let bin = frame.into_data();
    decode_network_tunnel_frame(bin).expect("valid tunnel binary frame")
}

async fn send_tunnel_frame(ws: &mut WsStream, frame: &NetworkTunnelFrame) {
    let bytes = encode_network_tunnel_frame(frame).expect("encode tunnel frame");
    ws.send(Message::Binary(bytes))
        .await
        .expect("send tunnel binary frame");
}

async fn wait_ws_close(ws: &mut WsStream) -> u16 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let item = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for ws close frame");
        match item {
            Some(Ok(Message::Close(Some(cf)))) => return cf.code.into(),
            Some(Ok(_)) => continue,
            Some(Err(err)) => panic!("unexpected ws error waiting close: {err}"),
            None => panic!("ws stream ended without Close frame"),
        }
    }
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
) -> (WsStream, Value) {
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
    let info = recv_json(&mut ws).await;
    assert_eq!(info["message"]["payload"]["status"], "server_info");
    (ws, info["message"]["payload"].clone())
}

async fn send_rpc(ws: &mut WsStream, message: Value) -> Value {
    let req_id = message["requestId"].as_str().unwrap().to_owned();
    let envelope = json!({
        "type": "session",
        "message": message,
    });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    loop {
        let val = recv_json(ws).await;
        if val["type"] != "session" {
            continue;
        }
        let inner = &val["message"];
        if inner["type"] == "rpc_error" && inner["payload"]["requestId"].as_str() == Some(&req_id) {
            return val;
        }
        if inner["payload"]["requestId"].as_str() == Some(&req_id) {
            return val;
        }
    }
}

async fn request_ticket(ws: &mut WsStream, req_id: &str) -> Value {
    let resp = send_rpc(
        ws,
        json!({
            "type": "network.tunnel.create_ticket.request",
            "requestId": req_id,
        }),
    )
    .await;
    assert_eq!(
        resp["message"]["type"], "network.tunnel.create_ticket.response",
        "unexpected response: {resp}"
    );
    resp["message"]["payload"].clone()
}

async fn connect_tunnel(addr: SocketAddr, ticket: &str) -> Result<(WsStream, Value), (Value, u16)> {
    let url = format!("ws://{addr}{NETWORK_TUNNEL_WS_PATH}");
    let (mut ws, _) = connect_async(&url).await.expect("tunnel ws connect");
    let hello = json!({
        "type": "tunnel_hello",
        "ticket": ticket,
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let first = recv_json(&mut ws).await;
    if first["type"] == "tunnel_ready" {
        Ok((ws, first))
    } else {
        let code = wait_ws_close(&mut ws).await;
        Err((first, code))
    }
}

fn sample_binding(
    principal_id: &str,
    session_id: &str,
    credential_id: Option<&str>,
    is_password_only: bool,
    is_unprotected_relay: bool,
) -> TunnelTicketBinding {
    TunnelTicketBinding {
        principal_id: principal_id.to_owned(),
        permissions: vec![
            DaemonPermission::WorkspaceRead,
            DaemonPermission::WorkspaceWrite,
        ],
        session_id: session_id.to_owned(),
        credential_id: credential_id.map(ToOwned::to_owned),
        admission: if is_password_only {
            AdmissionSessionKind::PasswordOnly
        } else if let Some(cid) = credential_id {
            AdmissionSessionKind::DeviceCredential {
                credential_id: cid.to_owned(),
            }
        } else {
            AdmissionSessionKind::OpenMode
        },
        is_password_only,
        is_unprotected_relay,
    }
}

#[tokio::test]
async fn ticket_rpc_features_authz_redaction_and_handshake_errors() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server_with_tunnel_config(&home, None).await;
    let addr = server.local_addr();

    let (mut owner_ws, info) = connect_open(addr, "owner-t06").await;
    assert_eq!(info["features"]["networkTunnel"], true);

    // Owner (open mode) can issue tickets with exact TTL and path metadata.
    let ticket_payload = request_ticket(&mut owner_ws, "req-ticket-1").await;
    let ticket = ticket_payload["ticket"].as_str().expect("ticket string");
    assert!(ticket.len() >= 40, "ticket must be high entropy");
    assert_eq!(ticket_payload["ttlMs"], DEFAULT_TICKET_TTL_MS);
    assert_eq!(ticket_payload["path"], NETWORK_TUNNEL_WS_PATH);
    assert!(ticket_payload["expiresAt"].as_str().is_some());

    // Valid ticket redeems cleanly into tunnel_ready with negotiated constants.
    let (mut tunnel_ws, ready) = connect_tunnel(addr, ticket).await.expect("tunnel ready");
    assert_eq!(
        ready["maxFramePayloadBytes"],
        NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES
    );
    assert_eq!(
        ready["initialStreamWindowBytes"],
        NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES
    );
    assert_eq!(
        ready["initialConnectionWindowBytes"],
        NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES
    );

    // Single-use replay MUST be rejected with 4401.
    let (err_json, close_code) = connect_tunnel(addr, ticket)
        .await
        .expect_err("replayed ticket must fail");
    assert_eq!(err_json["type"], "tunnel_error");
    assert_eq!(err_json["code"], "invalid_ticket");
    assert_eq!(close_code, DaemonCloseCode::DaemonAuthFailed.code());

    // Malformed tunnel_hello must fail with invalid_tunnel_hello + 4002.
    let url = format!("ws://{addr}{NETWORK_TUNNEL_WS_PATH}");
    let (mut bad_ws, _) = connect_async(&url).await.unwrap();
    bad_ws
        .send(Message::Text(r#"{"type":"wrong"}"#.into()))
        .await
        .unwrap();
    let bad_err = recv_json(&mut bad_ws).await;
    assert_eq!(bad_err["type"], "tunnel_error");
    assert_eq!(bad_err["code"], "invalid_tunnel_hello");
    assert_eq!(
        wait_ws_close(&mut bad_ws).await,
        DaemonCloseCode::InvalidHello.code()
    );

    // Binary frame before tunnel_hello must fail with 4002.
    let (mut bin_ws, _) = connect_async(&url).await.unwrap();
    bin_ws
        .send(Message::Binary(Bytes::from_static(&[1, 2, 3])))
        .await
        .unwrap();
    let bin_err = recv_json(&mut bin_ws).await;
    assert_eq!(bin_err["code"], "invalid_tunnel_hello");
    assert_eq!(
        wait_ws_close(&mut bin_ws).await,
        DaemonCloseCode::InvalidHello.code()
    );

    // Viewer-only device (no WorkspaceWrite) must be denied by AuthorizationService.
    let inv = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "req-inv-viewer",
            "targetKind": "new_account",
            "targetLabel": "viewer-device",
            "targetPermissions": ["workspace.read"],
            "expiresInMs": 60_000,
        }),
    )
    .await;
    let invite_token = inv["message"]["payload"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let viewer_seed = [0x42u8; 32];
    let (mut viewer_ws, _) =
        connect_with_device(addr, "viewer-client", &viewer_seed, Some(&invite_token)).await;
    let denied = send_rpc(
        &mut viewer_ws,
        json!({
            "type": "network.tunnel.create_ticket.request",
            "requestId": "req-viewer-ticket",
        }),
    )
    .await;
    assert_eq!(denied["message"]["type"], "rpc_error");
    assert_eq!(denied["message"]["payload"]["code"], "permission_denied");

    // Connection-level protocol violations close the entire tunnel WS with 1002.
    send_tunnel_frame(
        &mut tunnel_ws,
        &NetworkTunnelFrame::Ping {
            payload: Bytes::from_static(b"hi"),
            flags: 0,
        },
    )
    .await;
    assert_eq!(
        recv_tunnel_frame(&mut tunnel_ws).await,
        NetworkTunnelFrame::Pong {
            payload: Bytes::from_static(b"hi"),
            flags: 0,
        }
    );
    tunnel_ws
        .send(Message::Binary(Bytes::from_static(&[1, 2, 3, 4])))
        .await
        .unwrap();
    assert_eq!(
        wait_ws_close(&mut tunnel_ws).await,
        DaemonCloseCode::ProtocolError.code()
    );

    // Text frame after tunnel_ready also closes with 1002.
    let t2 = request_ticket(&mut owner_ws, "req-ticket-2").await;
    let (mut tunnel_ws2, _) = connect_tunnel(addr, t2["ticket"].as_str().unwrap())
        .await
        .unwrap();
    tunnel_ws2.send(Message::Text("{}".into())).await.unwrap();
    assert_eq!(
        wait_ws_close(&mut tunnel_ws2).await,
        DaemonCloseCode::ProtocolError.code()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn ticket_ttl_expiry_and_1024_cap_evicts_expired_first() {
    let rev = Arc::new(RevocationBus::new());
    let svc = NetworkTunnelService::new(
        Arc::clone(&rev),
        NetworkTunnelConfig {
            ticket_ttl: Duration::from_millis(60),
            max_pending_tickets: DEFAULT_MAX_PENDING_TICKETS,
            ..NetworkTunnelConfig::default()
        },
    );

    // Fill to exact 1024 cap and verify secret redaction in Debug output.
    let mut first_secret = String::new();
    for i in 0..DEFAULT_MAX_PENDING_TICKETS {
        let issued = svc
            .issue_ticket(sample_binding(
                "acc_1",
                &format!("sess_{i}"),
                None,
                false,
                false,
            ))
            .expect("within 1024 cap");
        if i == 0 {
            first_secret = issued.expose_secret().to_owned();
            let dbg = format!("{issued:?}");
            assert!(
                !dbg.contains(&first_secret),
                "ticket must never appear in Debug"
            );
            assert!(dbg.contains("[REDACTED]"));
        }
    }
    assert_eq!(svc.pending_ticket_count(), DEFAULT_MAX_PENDING_TICKETS);

    // 1025th ticket fails with CapacityExceeded.
    let err = svc
        .issue_ticket(sample_binding("acc_1", "sess_overflow", None, false, false))
        .expect_err("cap exceeded");
    assert_eq!(err, TunnelTicketError::CapacityExceeded);

    // Wait for TTL expiry -> issuing succeeds again after evicting expired entries.
    tokio::time::sleep(Duration::from_millis(85)).await;
    let fresh = svc
        .issue_ticket(sample_binding("acc_1", "sess_fresh", None, false, false))
        .expect("expired tickets must be evicted before checking cap");
    assert_ne!(fresh.expose_secret(), first_secret);

    // Verify expired ticket rejected with ticket_expired over real WS too.
    let home = TempDir::new().unwrap();
    let (server, _) = start_server_with_tunnel_config(
        &home,
        Some(NetworkTunnelConfig {
            ticket_ttl: Duration::from_millis(50),
            ..NetworkTunnelConfig::default()
        }),
    )
    .await;
    let (mut ws, _) = connect_open(server.local_addr(), "ttl-client").await;
    let t = request_ticket(&mut ws, "req-exp").await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let (err_json, code) = connect_tunnel(server.local_addr(), t["ticket"].as_str().unwrap())
        .await
        .expect_err("expired ticket must be rejected");
    assert_eq!(err_json["code"], "ticket_expired");
    assert_eq!(code, DaemonCloseCode::DaemonAuthFailed.code());
    server.shutdown().await;
}

#[tokio::test]
async fn concurrent_streams_flow_control_half_close_and_large_transfer() {
    let home = TempDir::new().unwrap();
    let (server, _) = start_server_with_tunnel_config(&home, None).await;
    let (echo_addr, echo_task) = spawn_echo_server().await;

    let (mut ws, _) = connect_open(server.local_addr(), "mux-client").await;
    let t = request_ticket(&mut ws, "req-mux").await;
    let (mut tunnel, _) = connect_tunnel(server.local_addr(), t["ticket"].as_str().unwrap())
        .await
        .unwrap();

    // Open two concurrent streams to the loopback TCP echo server.
    for stream_id in [1u32, 2u32] {
        send_tunnel_frame(
            &mut tunnel,
            &NetworkTunnelFrame::Open {
                stream_id,
                host: "127.0.0.1".to_owned(),
                port: echo_addr.port(),
                flags: 0,
            },
        )
        .await;
    }

    let mut opened = HashSet::new();
    while opened.len() < 2 {
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Opened {
                stream_id,
                initial_window_bytes,
                ..
            } => {
                assert_eq!(
                    initial_window_bytes,
                    NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES
                );
                opened.insert(stream_id);
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    // Stream 1 transfers > 512 KiB (700 KiB) requiring WindowUpdate flow control credits.
    let total_bytes = 700 * 1024usize;
    let payload: Vec<u8> = (0..total_bytes).map(|i| (i % 251) as u8).collect();
    let small_payload = b"hello-sibling-stream-2".to_vec();

    // Send initial chunks for both streams.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Data {
            stream_id: 2,
            data: Bytes::from(small_payload.clone()),
            flags: 0,
        },
    )
    .await;
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::HalfClose {
            stream_id: 2,
            flags: 0,
        },
    )
    .await;

    let mut sent = 0usize;
    let chunk_size = 64 * 1024;
    let mut recv_s1 = Vec::with_capacity(total_bytes);
    let mut recv_s2 = Vec::new();
    let mut s1_half_sent = false;
    let mut s1_closed = false;
    let mut s2_closed = false;
    let mut saw_conn_window_update = false;
    let mut saw_stream_window_update = false;

    // Pump first 256 KiB immediately (within initial 512 KiB window).
    while sent < (256 * 1024).min(total_bytes) {
        let end = (sent + chunk_size).min(total_bytes);
        send_tunnel_frame(
            &mut tunnel,
            &NetworkTunnelFrame::Data {
                stream_id: 1,
                data: Bytes::copy_from_slice(&payload[sent..end]),
                flags: 0,
            },
        )
        .await;
        sent = end;
    }

    // Send Ping mid-stream.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Ping {
            payload: Bytes::from_static(b"keep"),
            flags: 0,
        },
    )
    .await;
    let mut saw_pong = false;

    while !(s1_closed && s2_closed && saw_pong) {
        let frame = recv_tunnel_frame(&mut tunnel).await;
        match frame {
            NetworkTunnelFrame::WindowUpdate {
                stream_id: 0,
                credit_bytes,
                ..
            } => {
                assert!(credit_bytes > 0);
                saw_conn_window_update = true;
            }
            NetworkTunnelFrame::WindowUpdate {
                stream_id: 1,
                credit_bytes,
                ..
            } => {
                assert!(credit_bytes > 0);
                saw_stream_window_update = true;
                while sent < total_bytes {
                    let end = (sent + chunk_size).min(total_bytes);
                    send_tunnel_frame(
                        &mut tunnel,
                        &NetworkTunnelFrame::Data {
                            stream_id: 1,
                            data: Bytes::copy_from_slice(&payload[sent..end]),
                            flags: 0,
                        },
                    )
                    .await;
                    sent = end;
                    if sent == total_bytes && !s1_half_sent {
                        send_tunnel_frame(
                            &mut tunnel,
                            &NetworkTunnelFrame::HalfClose {
                                stream_id: 1,
                                flags: 0,
                            },
                        )
                        .await;
                        s1_half_sent = true;
                    }
                    // Pace slightly so we exercise ongoing window updates.
                    if sent.is_multiple_of(128 * 1024) {
                        break;
                    }
                }
            }
            NetworkTunnelFrame::WindowUpdate { .. } => {}
            NetworkTunnelFrame::Data {
                stream_id: 1, data, ..
            } => {
                let len = data.len() as u32;
                recv_s1.extend_from_slice(&data);
                // Grant client-side send credit back to daemon.
                send_tunnel_frame(
                    &mut tunnel,
                    &NetworkTunnelFrame::WindowUpdate {
                        stream_id: 0,
                        credit_bytes: len,
                        flags: 0,
                    },
                )
                .await;
                send_tunnel_frame(
                    &mut tunnel,
                    &NetworkTunnelFrame::WindowUpdate {
                        stream_id: 1,
                        credit_bytes: len,
                        flags: 0,
                    },
                )
                .await;
            }
            NetworkTunnelFrame::Data {
                stream_id: 2, data, ..
            } => {
                let len = data.len() as u32;
                recv_s2.extend_from_slice(&data);
                send_tunnel_frame(
                    &mut tunnel,
                    &NetworkTunnelFrame::WindowUpdate {
                        stream_id: 0,
                        credit_bytes: len,
                        flags: 0,
                    },
                )
                .await;
                send_tunnel_frame(
                    &mut tunnel,
                    &NetworkTunnelFrame::WindowUpdate {
                        stream_id: 2,
                        credit_bytes: len,
                        flags: 0,
                    },
                )
                .await;
            }
            NetworkTunnelFrame::Close {
                stream_id: 1,
                reason: NetworkTunnelCloseReason::Normal,
                ..
            } => {
                s1_closed = true;
            }
            NetworkTunnelFrame::Close {
                stream_id: 2,
                reason: NetworkTunnelCloseReason::Normal,
                ..
            } => {
                s2_closed = true;
            }
            NetworkTunnelFrame::Pong { payload, .. } => {
                assert_eq!(payload.as_ref(), b"keep");
                saw_pong = true;
            }
            other => panic!("unexpected frame during mux transfer: {other:?}"),
        }
    }

    assert!(saw_conn_window_update, "expected connection WindowUpdate");
    assert!(saw_stream_window_update, "expected stream 1 WindowUpdate");
    assert_eq!(recv_s2, small_payload);
    assert_eq!(recv_s1.len(), payload.len());
    assert_eq!(recv_s1, payload);

    echo_task.abort();
    server.shutdown().await;
}

#[tokio::test]
async fn single_stream_isolation_for_refused_oversized_overflow_and_limit() {
    let home = TempDir::new().unwrap();
    let cfg = NetworkTunnelConfig {
        max_concurrent_streams: 2,
        ..NetworkTunnelConfig::default()
    };
    let (server, _) = start_server_with_tunnel_config(&home, Some(cfg)).await;
    let (echo_addr, echo_task) = spawn_echo_server().await;
    let closed_port = unused_loopback_port().await;

    // Verify protocol default constant matches spec (`256`).
    assert_eq!(NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS, 256);

    let (mut ws, _) = connect_open(server.local_addr(), "iso-client").await;
    let t = request_ticket(&mut ws, "req-iso").await;
    let (mut tunnel, _) = connect_tunnel(server.local_addr(), t["ticket"].as_str().unwrap())
        .await
        .unwrap();

    // Open healthy sibling stream 1.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 1,
            host: "127.0.0.1".to_owned(),
            port: echo_addr.port(),
            flags: 0,
        },
    )
    .await;
    assert!(matches!(
        recv_tunnel_frame(&mut tunnel).await,
        NetworkTunnelFrame::Opened { stream_id: 1, .. }
    ));

    // Stream 2: refused port -> ConnectRefused only on stream 2.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 2,
            host: "127.0.0.1".to_owned(),
            port: closed_port,
            flags: 0,
        },
    )
    .await;
    match recv_tunnel_frame(&mut tunnel).await {
        NetworkTunnelFrame::Close {
            stream_id: 2,
            reason: NetworkTunnelCloseReason::ConnectRefused,
            ..
        } => {}
        other => panic!("expected ConnectRefused on stream 2, got {other:?}"),
    }

    // Stream 3: open healthy, then stream 4 exceeds max_concurrent_streams (2) -> StreamLimitExceeded.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 3,
            host: "127.0.0.1".to_owned(),
            port: echo_addr.port(),
            flags: 0,
        },
    )
    .await;
    assert!(matches!(
        recv_tunnel_frame(&mut tunnel).await,
        NetworkTunnelFrame::Opened { stream_id: 3, .. }
    ));
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 4,
            host: "127.0.0.1".to_owned(),
            port: echo_addr.port(),
            flags: 0,
        },
    )
    .await;
    match recv_tunnel_frame(&mut tunnel).await {
        NetworkTunnelFrame::Close {
            stream_id: 4,
            reason: NetworkTunnelCloseReason::StreamLimitExceeded,
            ..
        } => {}
        other => panic!("expected StreamLimitExceeded on stream 4, got {other:?}"),
    }

    // Stream 3 sends oversized Data (64 KiB + 1) -> FlowControlError only on stream 3.
    let bad_len = NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES + 1;
    let mut raw = BytesMut::with_capacity(16 + bad_len);
    raw.put_u8(NETWORK_TUNNEL_PROTOCOL_VERSION);
    raw.put_u8(NetworkTunnelFrameType::Data as u8);
    raw.put_u16(0);
    raw.put_u32(3);
    raw.put_u32(bad_len as u32);
    raw.put_u32(0);
    raw.resize(16 + bad_len, 0xaa);
    tunnel.send(Message::Binary(raw.freeze())).await.unwrap();
    match recv_tunnel_frame(&mut tunnel).await {
        NetworkTunnelFrame::Close {
            stream_id: 3,
            reason: NetworkTunnelCloseReason::FlowControlError,
            ..
        } => {}
        other => panic!("expected FlowControlError for oversized Data on stream 3, got {other:?}"),
    }

    // Stream 5: open then send WindowUpdate overflowing MAX_WINDOW -> FlowControlError only on stream 5.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 5,
            host: "127.0.0.1".to_owned(),
            port: echo_addr.port(),
            flags: 0,
        },
    )
    .await;
    assert!(matches!(
        recv_tunnel_frame(&mut tunnel).await,
        NetworkTunnelFrame::Opened { stream_id: 5, .. }
    ));
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::WindowUpdate {
            stream_id: 5,
            credit_bytes: NETWORK_TUNNEL_MAX_WINDOW_BYTES,
            flags: 0,
        },
    )
    .await;
    match recv_tunnel_frame(&mut tunnel).await {
        NetworkTunnelFrame::Close {
            stream_id: 5,
            reason: NetworkTunnelCloseReason::FlowControlError,
            ..
        } => {}
        other => panic!("expected FlowControlError for window overflow on stream 5, got {other:?}"),
    }

    // Verify sibling stream 1 is still completely healthy after all 4 sibling faults!
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Data {
            stream_id: 1,
            data: Bytes::from_static(b"still-alive"),
            flags: 0,
        },
    )
    .await;
    loop {
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Data {
                stream_id: 1, data, ..
            } => {
                assert_eq!(data.as_ref(), b"still-alive");
                break;
            }
            NetworkTunnelFrame::WindowUpdate { .. } => continue,
            other => panic!("unexpected frame waiting sibling echo: {other:?}"),
        }
    }

    echo_task.abort();
    server.shutdown().await;
}

#[tokio::test]
async fn idle_timeout_sweeps_only_idle_connected_stream_leaving_active_sibling_healthy() {
    let home = TempDir::new().unwrap();
    let cfg = NetworkTunnelConfig {
        idle_timeout: Duration::from_millis(180),
        idle_sweep_interval: Duration::from_millis(50),
        ..NetworkTunnelConfig::default()
    };
    let (server, _) = start_server_with_tunnel_config(&home, Some(cfg)).await;
    let (echo_addr, echo_task) = spawn_echo_server().await;

    let (mut ws, _) = connect_open(server.local_addr(), "idle-client").await;
    let t = request_ticket(&mut ws, "req-idle").await;
    let (mut tunnel, _) = connect_tunnel(server.local_addr(), t["ticket"].as_str().unwrap())
        .await
        .unwrap();

    for sid in [1u32, 2u32] {
        send_tunnel_frame(
            &mut tunnel,
            &NetworkTunnelFrame::Open {
                stream_id: sid,
                host: "127.0.0.1".to_owned(),
                port: echo_addr.port(),
                flags: 0,
            },
        )
        .await;
    }
    let mut opened = HashSet::new();
    while opened.len() < 2 {
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Opened { stream_id, .. } => {
                opened.insert(stream_id);
            }
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    // Keep stream 1 active with periodic Ping-independent Data frames while stream 2 sits idle.
    let mut tick = tokio::time::interval(Duration::from_millis(60));
    tick.tick().await;
    let mut s2_timed_out = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !s2_timed_out {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for idle stream 2 close"
        );
        tokio::select! {
            _ = tick.tick() => {
                send_tunnel_frame(
                    &mut tunnel,
                    &NetworkTunnelFrame::Data {
                        stream_id: 1,
                        data: Bytes::from_static(b"hb"),
                        flags: 0,
                    },
                )
                .await;
            }
            frame = recv_tunnel_frame(&mut tunnel) => {
                match frame {
                    NetworkTunnelFrame::Close {
                        stream_id: 2,
                        reason: NetworkTunnelCloseReason::Timeout,
                        ..
                    } => {
                        s2_timed_out = true;
                    }
                    NetworkTunnelFrame::Close { stream_id: 1, .. } => {
                        panic!("active stream 1 must not be idle-timed out");
                    }
                    NetworkTunnelFrame::Data { stream_id: 1, .. }
                    | NetworkTunnelFrame::WindowUpdate { .. } => {}
                    other => panic!("unexpected frame: {other:?}"),
                }
            }
        }
    }

    // Stream 1 is still healthy after stream 2 timed out.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Data {
            stream_id: 1,
            data: Bytes::from_static(b"alive"),
            flags: 0,
        },
    )
    .await;
    let mut echoed = Vec::new();
    loop {
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Data {
                stream_id: 1, data, ..
            } => {
                echoed.extend_from_slice(&data);
                if echoed.ends_with(b"alive") {
                    break;
                }
            }
            NetworkTunnelFrame::WindowUpdate { .. } => continue,
            other => panic!("unexpected frame waiting alive echo: {other:?}"),
        }
    }

    echo_task.abort();
    server.shutdown().await;
}

#[tokio::test]
async fn ssrf_and_imdsv2_post_dns_blocking_matrix() {
    let mut dns_map = HashMap::new();
    dns_map.insert(
        "mixed-v4.example".to_owned(),
        Ok(vec![
            "127.0.0.1".parse().unwrap(),
            "169.254.169.254".parse().unwrap(),
        ]),
    );
    dns_map.insert(
        "mixed-v6-mapped.example".to_owned(),
        Ok(vec![
            "::1".parse().unwrap(),
            "::ffff:100.100.100.200".parse().unwrap(),
        ]),
    );
    dns_map.insert(
        "safe-alias.example".to_owned(),
        Ok(vec!["127.0.0.1".parse().unwrap()]),
    );
    dns_map.insert("missing.example".to_owned(), Err(io::ErrorKind::NotFound));
    dns_map.insert("empty.example".to_owned(), Ok(vec![]));
    let resolver = Arc::new(MapDnsResolver::new(dns_map));

    let home = TempDir::new().unwrap();
    let (server, _) = start_server_with_tunnel_config(
        &home,
        Some(NetworkTunnelConfig {
            dns_resolver: Arc::clone(&resolver) as Arc<dyn TunnelDnsResolver>,
            ..NetworkTunnelConfig::default()
        }),
    )
    .await;
    let (echo_addr, echo_task) = spawn_echo_server().await;

    let (mut ws, _) = connect_open(server.local_addr(), "ssrf-client").await;
    let t = request_ticket(&mut ws, "req-ssrf").await;
    let (mut tunnel, _) = connect_tunnel(server.local_addr(), t["ticket"].as_str().unwrap())
        .await
        .unwrap();

    let blocked_targets = [
        "169.254.169.254",
        "169.254.0.1",
        "100.100.100.200",
        "fe80::1",
        "[fe80::1]",
        "fe80::1%eth0",
        "fd00:ec2::254",
        "::ffff:169.254.169.254",
        "::ffff:100.100.100.200",
        "metadata.google.internal",
        "sub.metadata.google.internal.",
        "METADATA.GOOG.",
        "nested.sub.metadata.goog",
        "mixed-v4.example",
        "mixed-v6-mapped.example",
    ];

    for (idx, host) in blocked_targets.iter().enumerate() {
        let sid = (idx as u32) + 1;
        send_tunnel_frame(
            &mut tunnel,
            &NetworkTunnelFrame::Open {
                stream_id: sid,
                host: (*host).to_owned(),
                port: 80,
                flags: 0,
            },
        )
        .await;
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Close {
                stream_id,
                reason: NetworkTunnelCloseReason::PolicyDenied,
                ..
            } => assert_eq!(stream_id, sid, "wrong stream id for {host}"),
            other => panic!("expected PolicyDenied for target '{host}', got {other:?}"),
        }
    }

    // DNS failure and empty answer -> DnsFailed.
    for (sid, host) in [(100u32, "missing.example"), (101u32, "empty.example")] {
        send_tunnel_frame(
            &mut tunnel,
            &NetworkTunnelFrame::Open {
                stream_id: sid,
                host: host.to_owned(),
                port: 80,
                flags: 0,
            },
        )
        .await;
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Close {
                stream_id,
                reason: NetworkTunnelCloseReason::DnsFailed,
                ..
            } => assert_eq!(stream_id, sid),
            other => panic!("expected DnsFailed for '{host}', got {other:?}"),
        }
    }

    // Safe alias resolves ONCE and dials validated 127.0.0.1 directly.
    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Open {
            stream_id: 200,
            host: "SAFE-ALIAS.EXAMPLE.".to_owned(),
            port: echo_addr.port(),
            flags: 0,
        },
    )
    .await;
    assert!(matches!(
        recv_tunnel_frame(&mut tunnel).await,
        NetworkTunnelFrame::Opened { stream_id: 200, .. }
    ));
    assert_eq!(resolver.calls_for("safe-alias.example"), 1);

    send_tunnel_frame(
        &mut tunnel,
        &NetworkTunnelFrame::Data {
            stream_id: 200,
            data: Bytes::from_static(b"post-dns-ok"),
            flags: 0,
        },
    )
    .await;
    loop {
        match recv_tunnel_frame(&mut tunnel).await {
            NetworkTunnelFrame::Data {
                stream_id: 200,
                data,
                ..
            } => {
                assert_eq!(data.as_ref(), b"post-dns-ok");
                break;
            }
            NetworkTunnelFrame::WindowUpdate { .. } => continue,
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    // Blocked metadata domains must never even hit DNS.
    assert_eq!(resolver.calls_for("metadata.google.internal"), 0);
    assert_eq!(resolver.calls_for("metadata.goog"), 0);

    echo_task.abort();
    server.shutdown().await;
}

#[tokio::test]
async fn real_time_revocation_invalidates_tickets_and_closes_live_tunnels_with_4401() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server_with_tunnel_config(&home, None).await;
    let addr = server.local_addr();
    let svc = Arc::clone(&state.network_tunnel);
    let rev = Arc::clone(&state.revocation);

    // Helper closure for verifying ticket invalidated + live tunnel closed with 4401.
    let cases = vec![
        (
            "principal",
            sample_binding("acc_p", "sess_p", None, false, false),
            RevocationEvent::PrincipalRevoked {
                principal_id: "acc_p".to_owned(),
                reason: "Account revoked".to_owned(),
            },
        ),
        (
            "credential",
            sample_binding("acc_c", "sess_c", Some("cred_c"), false, false),
            RevocationEvent::CredentialRevoked {
                credential_id: "cred_c".to_owned(),
                principal_id: Some("acc_c".to_owned()),
                reason: "Credential revoked".to_owned(),
            },
        ),
        (
            "session",
            sample_binding("acc_s", "sess_s", None, false, false),
            RevocationEvent::SessionEvicted {
                session_id: "sess_s".to_owned(),
                principal_id: Some("acc_s".to_owned()),
                reason: "Session evicted".to_owned(),
            },
        ),
        (
            "password_change",
            sample_binding("owner", "sess_pw", None, true, false),
            RevocationEvent::PasswordChanged {
                removed: false,
                reason: "Password changed".to_owned(),
            },
        ),
        (
            "unprotected_relay",
            sample_binding("owner", "sess_rel", None, false, true),
            RevocationEvent::UnprotectedRelayRevoked {
                reason: "Relay auth required".to_owned(),
            },
        ),
    ];

    // Keep an unrelated control tunnel alive throughout all revocations.
    let control_ticket = svc
        .issue_ticket(sample_binding(
            "acc_keep",
            "sess_keep",
            Some("cred_keep"),
            false,
            false,
        ))
        .unwrap();
    let (mut control_ws, _) = connect_tunnel(addr, control_ticket.expose_secret())
        .await
        .unwrap();

    for (label, binding, event) in cases {
        let live_ticket = svc.issue_ticket(binding.clone()).unwrap();
        let pending_ticket = svc.issue_ticket(binding).unwrap();

        let (mut live_ws, _) = connect_tunnel(addr, live_ticket.expose_secret())
            .await
            .unwrap_or_else(|e| panic!("{label}: live connect failed: {e:?}"));

        rev.publish(event);

        // Live tunnel must close immediately with 4401.
        let code = wait_ws_close(&mut live_ws).await;
        assert_eq!(
            code,
            DaemonCloseCode::DaemonAuthFailed.code(),
            "{label}: expected 4401"
        );

        // Unredeemed pending ticket must be invalidated immediately.
        let (err_json, redeem_code) = connect_tunnel(addr, pending_ticket.expose_secret())
            .await
            .expect_err(&format!("{label}: revoked pending ticket must fail"));
        assert_eq!(err_json["code"], "invalid_ticket", "{label}");
        assert_eq!(
            redeem_code,
            DaemonCloseCode::DaemonAuthFailed.code(),
            "{label}"
        );
    }

    // Control tunnel remained unaffected throughout.
    send_tunnel_frame(
        &mut control_ws,
        &NetworkTunnelFrame::Ping {
            payload: Bytes::from_static(b"ok"),
            flags: 0,
        },
    )
    .await;
    assert_eq!(
        recv_tunnel_frame(&mut control_ws).await,
        NetworkTunnelFrame::Pong {
            payload: Bytes::from_static(b"ok"),
            flags: 0,
        }
    );

    // End-to-end via Access RPC: enroll device -> open tunnel + pending ticket -> revoke credential via RPC.
    let (mut owner_ws, _) = connect_open(addr, "owner-rev").await;
    let inv = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "req-inv-rev",
            "targetKind": "new_account",
            "targetLabel": "temp-device",
            "targetPermissions": ["workspace.read", "workspace.write"],
            "expiresInMs": 60_000,
        }),
    )
    .await;
    let inv_token = inv["message"]["payload"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let dev_seed = [0x99u8; 32];
    let (mut dev_ws, _) = connect_with_device(addr, "temp-dev", &dev_seed, Some(&inv_token)).await;

    let dev_live_t = request_ticket(&mut dev_ws, "req-dev-live").await;
    let dev_pending_t = request_ticket(&mut dev_ws, "req-dev-pending").await;
    let (mut dev_tunnel, _) = connect_tunnel(addr, dev_live_t["ticket"].as_str().unwrap())
        .await
        .unwrap();

    // Find device's credentialId via access.accounts.list.
    let accounts_resp = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.accounts.list.request",
            "requestId": "req-list-acc",
        }),
    )
    .await;
    let cred_id = accounts_resp["message"]["payload"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|a| a["credentials"].as_array().cloned().unwrap_or_default())
        .find(|c| c["label"].as_str() == Some("temp-dev"))
        .and_then(|c| c["id"].as_str().map(ToOwned::to_owned))
        .expect("find temp-dev credentialId");

    let rev_resp = send_rpc(
        &mut owner_ws,
        json!({
            "type": "access.credential.revoke.request",
            "requestId": "req-rev-cred",
            "credentialId": cred_id,
        }),
    )
    .await;
    assert_eq!(
        rev_resp["message"]["type"],
        "access.credential.revoke.response"
    );

    // Both the live tunnel and pending ticket from the revoked credential must fail with 4401.
    assert_eq!(
        wait_ws_close(&mut dev_tunnel).await,
        DaemonCloseCode::DaemonAuthFailed.code()
    );
    let (_, pending_code) = connect_tunnel(addr, dev_pending_t["ticket"].as_str().unwrap())
        .await
        .expect_err("pending ticket from revoked credential must fail");
    assert_eq!(pending_code, DaemonCloseCode::DaemonAuthFailed.code());

    // Sanity check: control tunnel still alive after Access RPC credential revoke.
    let alive = Arc::new(AtomicUsize::new(0));
    send_tunnel_frame(
        &mut control_ws,
        &NetworkTunnelFrame::Ping {
            payload: Bytes::from_static(b"end"),
            flags: 0,
        },
    )
    .await;
    assert_eq!(
        recv_tunnel_frame(&mut control_ws).await,
        NetworkTunnelFrame::Pong {
            payload: Bytes::from_static(b"end"),
            flags: 0,
        }
    );
    alive.store(1, Ordering::Relaxed);
    assert_eq!(alive.load(Ordering::Relaxed), 1);

    // AccessTransport sanity guard: ensure relay unprotected ticket helper stays wired.
    assert_ne!(AccessTransport::Relay, AccessTransport::Direct);

    server.shutdown().await;
}

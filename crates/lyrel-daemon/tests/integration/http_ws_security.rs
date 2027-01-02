//! Black-box HTTP & WebSocket security, lease, backpressure, FIFO `FrameTransport`,
//! Ed25519 challenge-response, and `1013` limiter tests over real TCP sockets.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget, NoopSignInPluginHook,
    SignInPluginHook, SignInPluginOutcome,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FRAME_TRANSPORT_OPCODE, FrameTransport, FrameTransportConfig, TransportFrame,
};
use lyrel_protocol::limits::{
    APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS, APPLICATION_SOCKET_LEASE_MS,
    ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES, MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, WS_PROTOCOL_VERSION,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

struct CountingPluginHook {
    calls: AtomicUsize,
}

impl SignInPluginHook for CountingPluginHook {
    fn authenticate(
        &self,
        _hello: &lyrel_protocol::envelope::WsHelloMessage,
        _transport: lyrel_daemon::access::AccessTransport,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = SignInPluginOutcome> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async { SignInPluginOutcome::None })
    }
}

async fn start_server(
    tmp: &TempDir,
    mut config: HttpServerConfig,
    plugin: Arc<dyn SignInPluginHook>,
    limiter: Arc<PasswordAttemptLimiter>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(tmp.path()).unwrap();
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        tmp.path().to_path_buf(),
        config.server_id.clone(),
        keypair,
        limiter,
        plugin,
    ));
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            tmp.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize"),
    );
    if config.worker_pid == 0 {
        config.worker_pid = std::process::id();
    }
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
        .await
        .expect("bind server");
    (server, state)
}

async fn raw_http(addr: SocketAddr, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("tcp connect");
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, text)
}

fn default_config(tmp: &TempDir) -> HttpServerConfig {
    let static_dir = tmp.path().join("web");
    std::fs::create_dir_all(&static_dir).unwrap();
    std::fs::write(static_dir.join("index.html"), "<html>SPA</html>").unwrap();
    HttpServerConfig {
        server_id: "srv_ws_test".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: Some("internal-secret-tok".to_owned()),
        ws_timing: ServerTimingConfig::default(),
        static_dir: Some(static_dir),
    }
}

#[test]
fn timing_and_backpressure_defaults_match_protocol_limits() {
    let cfg = ServerTimingConfig::default();
    assert_eq!(
        cfg.lease_duration,
        Duration::from_millis(APPLICATION_SOCKET_LEASE_MS)
    );
    assert_eq!(
        cfg.lease_check_interval,
        Duration::from_millis(APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS)
    );
    assert_eq!(
        cfg.max_outbound_buffered_bytes,
        MAX_PHYSICAL_SOCKET_BUFFERED_BYTES
    );
    assert_eq!(
        cfg.async_codec_offload_threshold,
        ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES
    );
}

#[tokio::test]
async fn middleware_order_enforces_host_mcp_origin_internal_and_no_spa_fallback() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = default_config(&tmp);
    cfg.bearer_token = Some("api-bearer-tok".to_owned());
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, _state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    // ① Evil Host rejected with 403 on EVERY route (even /healthz and /mcp).
    for path in [
        "/healthz",
        "/mcp",
        "/mcp/agents",
        "/_internal/mcp/agents",
        "/ws",
        "/",
    ] {
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: evil.attacker.example\r\nConnection: close\r\n\r\n"
        );
        let (status, _resp) = raw_http(addr, &req).await;
        assert_eq!(status, 403, "evil Host must be 403 on {path}");
    }

    // ② External /mcp and COMPAT /mcp/agents hard-reject ANY Origin header with 403.
    for path in ["/mcp", "/mcp/foo", "/mcp/agents", "/mcp/agents/bar"] {
        let req_with_origin = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port(),
            addr.port()
        );
        let (status, _) = raw_http(addr, &req_with_origin).await;
        assert_eq!(status, 403, "ANY Origin must be 403 on {path}");

        // Without Origin: returns JSON 404 (never SPA HTML fallback!)
        let req_no_origin = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        let (status, resp) = raw_http(addr, &req_no_origin).await;
        assert_eq!(status, 404, "missing MCP route must be 404 on {path}");
        assert!(resp.to_ascii_lowercase().contains("application/json"));
        assert!(!resp.contains("<html>SPA</html>"));
    }

    // ③ Internal placeholder boundaries reject unauthenticated callers cleanly.
    for path in ["/_internal/mcp/agents", "/api/terminal-activity"] {
        let unauth = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        let (status, resp) = raw_http(addr, &unauth).await;
        assert_eq!(status, 401, "unauthenticated caller must be 401 on {path}");
        assert!(!resp.contains("<html>SPA</html>"));

        let wrong_tok = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer wrong\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        let (status, _) = raw_http(addr, &wrong_tok).await;
        assert_eq!(status, 403, "wrong internal token must be 403 on {path}");
    }

    // ④ /ws rejects disallowed Origin with 403.
    let mut ws_req = format!("ws://{addr}/ws").into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Origin",
        HeaderValue::from_static("https://evil.example.com"),
    );
    let err = connect_async(ws_req)
        .await
        .expect_err("evil WS Origin must fail");
    let err_text = err.to_string();
    assert!(
        err_text.contains("403"),
        "expected 403 on evil WS Origin, got: {err_text}"
    );

    // ⑤ /healthz stays accessible; bearer protects SPA; /api/files/download bypasses step-5 bearer.
    let health = format!(
        "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &health).await;
    assert_eq!(status, 200);
    assert!(body.contains("srv_ws_test"));

    let spa_no_auth = format!(
        "GET /app/route HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    assert_eq!(raw_http(addr, &spa_no_auth).await.0, 401);

    let spa_with_auth = format!(
        "GET /app/route HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer api-bearer-tok\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &spa_with_auth).await;
    assert_eq!(status, 200);
    assert!(body.contains("<html>SPA</html>"));

    // /api/unknown with bearer returns JSON 404 (never SPA fallback)
    let api_404 = format!(
        "GET /api/unknown HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer api-bearer-tok\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &api_404).await;
    assert_eq!(status, 404);
    assert!(!body.contains("<html>SPA</html>"));

    // /api/files/download bypasses step-5 bearer check (returns 404 JSON, not 401)
    let download = format!(
        "GET /api/files/download/abc HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    assert_eq!(raw_http(addr, &download).await.0, 404);

    server.shutdown().await;
}

async fn send_json<S>(ws: &mut S, val: Value)
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::fmt::Debug,
{
    ws.send(Message::Text(val.to_string().into()))
        .await
        .unwrap();
}

async fn recv_json<S>(ws: &mut S) -> Value
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timeout waiting for WS frame")
            .expect("WS stream ended")
            .expect("WS error");
        if let Message::Text(t) = msg {
            return serde_json::from_str(&t).expect("valid json");
        }
    }
}

#[tokio::test]
async fn ws_ed25519_challenge_modern_subscription_and_rtt_ping_isolation() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    // Enroll a device via pairing invitation (operator has daemon.read + workspace.read)
    let invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Desktop".to_owned(),
                permissions: PermissionPreset::Operator.expand(),
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .unwrap();

    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let seed = [55u8; 32];
    let pub_b64 = ed25519_public_key_b64(&seed);

    // Loopback 127.0.0.1 MUST still perform Ed25519 challenge-response when device key is presented!
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "client-1",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "invite": invite.token,
            "device": { "alg": "ed25519", "publicKeyB64": pub_b64, "label": "Dev" },
            "capabilities": {
                "owned_subscriptions": true,
                "evolvable_hello_rejection": true,
                "binary_chunking_v1": true,
                "frame_codecs": ["deflate-raw"]
            }
        }),
    )
    .await;

    let challenge = recv_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    assert_eq!(challenge["serverId"], "srv_ws_test");
    let nonce = challenge["nonce"].as_str().unwrap();
    let daemon_pub = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig = sign_device_auth(&seed, "srv_ws_test", daemon_pub, nonce);

    send_json(
        &mut ws,
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig }),
    )
    .await;

    let server_info = recv_json(&mut ws).await;
    assert_eq!(server_info["type"], "session");
    assert_eq!(server_info["message"]["type"], "status");
    assert_eq!(server_info["message"]["payload"]["status"], "server_info");
    assert_eq!(server_info["message"]["payload"]["serverId"], "srv_ws_test");

    // Top-level keepalive ping -> top-level pong
    send_json(&mut ws, json!({ "type": "ping" })).await;
    let top_pong = recv_json(&mut ws).await;
    assert_eq!(top_pong, json!({ "type": "pong" }));

    // Session-level RTT ping with requestId -> session pong with timestamps
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": { "type": "ping", "requestId": "rtt-42", "clientSentAt": 123456 }
        }),
    )
    .await;
    let session_pong = recv_json(&mut ws).await;
    assert_eq!(session_pong["type"], "session");
    assert_eq!(session_pong["message"]["type"], "pong");
    assert_eq!(session_pong["message"]["payload"]["requestId"], "rtt-42");
    assert_eq!(session_pong["message"]["payload"]["clientSentAt"], 123456);
    assert!(session_pong["message"]["payload"]["serverReceivedAt"].is_i64());
    assert!(session_pong["message"]["payload"]["serverSentAt"].is_i64());

    // Modern mode rejects client-chosen subscriptionId
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": {
                "type": "session.events.set_subscription.request",
                "requestId": "sub-bad",
                "subscriptionId": "my-own-id",
                "events": ["project.update"]
            }
        }),
    )
    .await;
    let sub_err = recv_json(&mut ws).await;
    assert_eq!(sub_err["message"]["type"], "rpc_error");
    assert_eq!(
        sub_err["message"]["payload"]["code"],
        "invalid_subscription_id"
    );

    // Valid Modern subscription receives server-assigned UUID subscriptionId
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": {
                "type": "session.events.set_subscription.request",
                "requestId": "sub-ok",
                "events": ["project.update"]
            }
        }),
    )
    .await;
    let sub_ok = recv_json(&mut ws).await;
    assert_eq!(
        sub_ok["message"]["type"],
        "session.events.set_subscription.response"
    );
    let assigned_id = sub_ok["message"]["payload"]["subscriptionId"]
        .as_str()
        .unwrap();
    assert!(uuid::Uuid::parse_str(assigned_id).is_ok());

    // Unauthorized operation (operator lacks daemon.manage) returns permission_denied
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": {
                "type": "set_daemon_config_request",
                "requestId": "cfg-deny",
                "config": {}
            }
        }),
    )
    .await;
    let deny = recv_json(&mut ws).await;
    assert_eq!(deny["message"]["type"], "rpc_error");
    assert_eq!(deny["message"]["payload"]["code"], "permission_denied");

    server.shutdown().await;
}

#[tokio::test]
async fn ws_physical_lease_claims_on_first_ping_renews_and_expires() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = default_config(&tmp);
    cfg.ws_timing.lease_duration = Duration::from_millis(120);
    cfg.ws_timing.lease_check_interval = Duration::from_millis(25);
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, _state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "lease-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION
        }),
    )
    .await;
    let _info = recv_json(&mut ws).await;

    // Session-level ping does NOT claim the physical lease: stay silent longer than lease_duration.
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": { "type": "ping", "requestId": "no-claim" }
        }),
    )
    .await;
    let _spong = recv_json(&mut ws).await;
    tokio::time::sleep(Duration::from_millis(180)).await;

    // Socket must still be alive; now send first top-level ping to CLAIM the lease.
    send_json(&mut ws, json!({ "type": "ping" })).await;
    let tpong = recv_json(&mut ws).await;
    assert_eq!(tpong, json!({ "type": "pong" }));

    // Renew lease once with an arbitrary inbound session frame before expiry.
    tokio::time::sleep(Duration::from_millis(60)).await;
    send_json(
        &mut ws,
        json!({
            "type": "session",
            "message": { "type": "ping", "requestId": "renew-1" }
        }),
    )
    .await;
    let _renew_pong = recv_json(&mut ws).await;

    // Now go idle past lease_duration -> server closes the physical socket automatically.
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(item) = ws.next().await {
            if matches!(item, Ok(Message::Close(_)) | Err(_)) {
                return true;
            }
        }
        true
    })
    .await
    .expect("lease expiry must close connection");
    assert!(closed);

    server.shutdown().await;
}

#[tokio::test]
async fn ws_queue_full_closes_with_1013_before_plugin_hook() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let plugin = Arc::new(CountingPluginHook {
        calls: AtomicUsize::new(0),
    });
    let limiter = Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig {
        max_concurrent: 1,
        max_queued: 0,
        free_failures: 10,
        ..PasswordAttemptLimiterConfig::default()
    }));
    let (server, state) = start_server(&tmp, cfg, plugin.clone(), limiter.clone()).await;
    state
        .access
        .set_host_password(true, None, Some("secret"), &state.active_sessions)
        .await
        .unwrap();

    // Occupy the single concurrent limiter slot
    let hold = Arc::new(Notify::new());
    let hold_cb = Arc::clone(&hold);
    let holder = tokio::spawn({
        let limiter = limiter.clone();
        async move {
            limiter
                .run(|| async move {
                    hold_cb.notified().await;
                    true
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !limiter.is_queue_full() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let addr = server.local_addr();
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "flood-1",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "auth": { "kind": "password", "password": "secret" }
        }),
    )
    .await;

    let frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match frame {
        Message::Close(Some(cf)) => {
            assert_eq!(u16::from(cf.code), 1013);
            assert!(
                cf.reason.contains("Too many password attempts"),
                "unexpected close reason: {}",
                cf.reason
            );
        }
        other => panic!("expected close 1013, got {other:?}"),
    }
    assert_eq!(
        plugin.calls.load(Ordering::Acquire),
        0,
        "must close 1013 before invoking sign-in plugin hook"
    );

    hold.notify_waiters();
    holder.await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn ws_frame_transport_large_payload_offloads_and_preserves_fifo_order() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, _state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "fifo-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "capabilities": {
                "binary_chunking_v1": true,
                "frame_codecs": ["deflate-raw"]
            }
        }),
    )
    .await;
    let _info = recv_json(&mut ws).await;

    let ft = FrameTransport::new(
        FrameTransportConfig::default(),
        Some(Box::new(DeflateRawCodec)),
    )
    .unwrap();

    // Frame 1: large (> 256 KiB) session ping padded with a long requestId payload so decode hits spawn_blocking
    let big_id = format!("big-{}", "a".repeat(300 * 1024));
    let msg1 = json!({
        "type": "session",
        "message": { "type": "ping", "requestId": big_id }
    })
    .to_string();
    let encoded1 = ft.encode_outbound(TransportFrame::Text(msg1)).unwrap();
    assert!(encoded1.iter().any(|f| match f {
        TransportFrame::Binary(b) => b.first() == Some(&FRAME_TRANSPORT_OPCODE),
        _ => false,
    }));

    // Frame 2: tiny session ping sent immediately after
    let msg2 = json!({
        "type": "session",
        "message": { "type": "ping", "requestId": "small-after-big" }
    })
    .to_string();
    let encoded2 = ft.encode_outbound(TransportFrame::Text(msg2)).unwrap();

    for f in encoded1.into_iter().chain(encoded2.into_iter()) {
        match f {
            TransportFrame::Binary(b) => ws
                .send(Message::Binary(Bytes::from(b.to_vec())))
                .await
                .unwrap(),
            TransportFrame::Text(t) => ws.send(Message::Text(t.into())).await.unwrap(),
        }
    }

    // Strict FIFO: large frame's pong MUST arrive before small-after-big's pong!
    let p1 = recv_json(&mut ws).await;
    let p2 = recv_json(&mut ws).await;
    assert_eq!(p1["message"]["payload"]["requestId"], big_id);
    assert_eq!(p2["message"]["payload"]["requestId"], "small-after-big");

    server.shutdown().await;
}

#[tokio::test]
async fn outbound_buffer_overflow_triggers_immediate_hard_disconnect() {
    use lyrel_daemon::ws_rpc::OutboundSender;
    use tokio::sync::mpsc;

    let (tx, mut rx) = mpsc::unbounded_channel();
    let hard_close = tokio_util::sync::CancellationToken::new();
    let sender = OutboundSender::new(tx, 1024, hard_close.clone());

    assert!(sender.send_text("a".repeat(600)).is_ok());
    assert!(!hard_close.is_cancelled());
    // Pushing another 600 bytes exceeds 1024 HWM -> hard disconnect immediately!
    let err = sender.send_text("b".repeat(600));
    assert!(err.is_err());
    assert!(
        hard_close.is_cancelled(),
        "HWM overflow must trip hard_close immediately"
    );

    // Draining first frame still exists, second was rejected
    let _ = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn ws_password_change_evicts_live_password_only_socket_but_keeps_device_socket() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let limiter = Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig {
        free_failures: 100,
        ..PasswordAttemptLimiterConfig::default()
    }));
    let (server, state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    state
        .access
        .set_host_password(true, None, Some("initial-pw"), &state.active_sessions)
        .await
        .unwrap();

    // Enroll a device credential via invitation
    let invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "KeepAliveDevice".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .unwrap();
    let seed = [88u8; 32];
    let pub_b64 = ed25519_public_key_b64(&seed);

    let (mut dev_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut dev_ws,
        json!({
            "type": "hello",
            "clientId": "dev-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "invite": invite.token,
            "device": { "alg": "ed25519", "publicKeyB64": pub_b64 }
        }),
    )
    .await;
    let ch = recv_json(&mut dev_ws).await;
    let sig = sign_device_auth(
        &seed,
        "srv_ws_test",
        ch["daemonPublicKeyB64"].as_str().unwrap(),
        ch["nonce"].as_str().unwrap(),
    );
    send_json(
        &mut dev_ws,
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig }),
    )
    .await;
    let _dev_info = recv_json(&mut dev_ws).await;

    // Connect a PasswordOnly client
    let (mut pw_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut pw_ws,
        json!({
            "type": "hello",
            "clientId": "pw-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "auth": { "kind": "password", "password": "initial-pw" }
        }),
    )
    .await;
    let _pw_info = recv_json(&mut pw_ws).await;

    // Change password -> PasswordOnly socket evicted immediately, DeviceCredential stays live!
    let evicted = state
        .access
        .set_host_password(true, None, Some("rotated-pw"), &state.active_sessions)
        .await
        .unwrap();
    assert_eq!(evicted, 1);

    let pw_closed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(item) = pw_ws.next().await {
            if let Ok(Message::Close(Some(cf))) = item {
                return Some(u16::from(cf.code));
            }
            if item.is_err() {
                return Some(0);
            }
        }
        None
    })
    .await
    .expect("password-only WS must close on password rotation");
    assert_eq!(pw_closed, Some(4401));

    // Device socket still responds to ping/pong!
    send_json(&mut dev_ws, json!({ "type": "ping" })).await;
    assert_eq!(recv_json(&mut dev_ws).await, json!({ "type": "pong" }));

    server.shutdown().await;
}

#[tokio::test]
async fn ws_rejects_duplicate_hello_and_downgrades_legacy_and_close_only_rejections() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    // 1. Duplicate hello after admission closes with 1002
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "dup-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION
        }),
    )
    .await;
    let _info = recv_json(&mut ws).await;
    send_json(
        &mut ws,
        json!({
            "type": "hello",
            "clientId": "dup-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION
        }),
    )
    .await;
    let dup_frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match dup_frame {
        Message::Close(Some(cf)) => assert_eq!(u16::from(cf.code), 1002),
        other => panic!("expected 1002 close on duplicate hello, got {other:?}"),
    }

    // 2. Legacy rejection mode downgrades invite_used -> password_required when host password exists
    let active = &state.active_sessions;
    state
        .access
        .set_host_password(true, None, Some("pw-for-legacy"), active)
        .await
        .unwrap();
    let invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Used".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::minutes(5),
            "owner",
        )
        .unwrap();
    state.access.revoke_invitation(&invite.id).unwrap();

    // Legacy client (hello_rejection=true, evolvable_hello_rejection absent)
    let (mut leg_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut leg_ws,
        json!({
            "type": "hello",
            "clientId": "legacy-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "invite": invite.token,
            "capabilities": { "hello_rejection": true }
        }),
    )
    .await;
    let leg_rej = recv_json(&mut leg_ws).await;
    assert_eq!(leg_rej["type"], "hello.rejected");
    assert_eq!(leg_rej["reason"], "password_required");
    assert!(leg_rej.get("message").is_none());

    // CloseOnly client (neither hello_rejection nor evolvable_hello_rejection, no auth) -> close frame only
    let (mut co_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send_json(
        &mut co_ws,
        json!({
            "type": "hello",
            "clientId": "close-only-client",
            "clientType": "browser",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "invite": invite.token
        }),
    )
    .await;
    let co_frame = tokio::time::timeout(Duration::from_secs(2), co_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match co_frame {
        Message::Close(Some(cf)) => assert_eq!(u16::from(cf.code), 4401),
        other => panic!("expected bare close frame in CloseOnly mode, got {other:?}"),
    }

    server.shutdown().await;
}

#[tokio::test]
async fn static_dir_rejects_traversal_backslashes_and_symlink_escape() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_config(&tmp);
    let static_dir = cfg.static_dir.clone().unwrap();
    let secret_path = tmp.path().join("secret.txt");
    std::fs::write(&secret_path, "TOP_SECRET_DATA").unwrap();

    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let (server, _state) = start_server(&tmp, cfg, Arc::new(NoopSignInPluginHook), limiter).await;
    let addr = server.local_addr();

    // Parent traversal via forward slashes must be rejected (403) without leaking secret.
    let dotdot_req = format!(
        "GET /sub/../../secret.txt HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &dotdot_req).await;
    assert_eq!(
        status, 403,
        "dotdot traversal must be 403, got {status}: {body}"
    );
    assert!(!body.contains("TOP_SECRET_DATA"));

    // Windows backslash traversal must be rejected (400 by HTTP parser or 403 by guard) without leaking secret.
    let backslash_req = format!(
        "GET /..\\secret.txt HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &backslash_req).await;
    assert!(
        status == 400 || status == 403,
        "backslash traversal must be 400 or 403, got {status}: {body}"
    );
    assert!(!body.contains("TOP_SECRET_DATA"));

    // Also test a direct symlink escaping static_dir (when OS permits symlink creation).
    let link_path = static_dir.join("escape.txt");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(&secret_path, &link_path).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_file(&secret_path, &link_path).is_ok();

    if link_created {
        let sym_req = format!(
            "GET /escape.txt HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        let (status, body) = raw_http(addr, &sym_req).await;
        assert_eq!(
            status, 403,
            "escaping symlink must be 403, got {status}: {body}"
        );
        assert!(!body.contains("TOP_SECRET_DATA"));
    }

    // Legitimate static asset still serves cleanly.
    let ok_req = format!(
        "GET /index.html HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &ok_req).await;
    assert_eq!(status, 200);
    assert!(body.contains("<html>SPA</html>"));

    // Valid filename containing consecutive dots (`foo..bar.js`) is allowed.
    let dotdot_file = static_dir.join("foo..bar.js");
    std::fs::write(&dotdot_file, "console.log('ok');").unwrap();
    let dotdot_req = format!(
        "GET /foo..bar.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let (status, body) = raw_http(addr, &dotdot_req).await;
    assert_eq!(
        status, 200,
        "foo..bar.js must be allowed, got {status}: {body}"
    );
    assert!(body.contains("console.log('ok');"));

    // Cross-origin browser upload (different port) MUST be rejected with 403.
    let cross_origin_upload = format!(
        "POST /api/files/upload HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:9999\r\nX-File-Name: test.txt\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
        addr.port()
    );
    let (status, body) = raw_http(addr, &cross_origin_upload).await;
    assert_eq!(
        status, 403,
        "cross-origin upload must be 403, got {status}: {body}"
    );

    // Same-origin browser upload succeeds cleanly.
    let same_origin_upload = format!(
        "POST /api/files/upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-File-Name: ok.txt\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
        port = addr.port()
    );
    let (status, body) = raw_http(addr, &same_origin_upload).await;
    assert_eq!(
        status, 200,
        "same-origin upload must succeed, got {status}: {body}"
    );

    server.shutdown().await;
}

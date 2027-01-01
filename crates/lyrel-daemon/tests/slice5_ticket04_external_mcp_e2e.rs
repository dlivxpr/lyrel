//! Offline black-box integration tests for Slice 5 Ticket 04:
//! - Main listener `/mcp` & `COMPAT(legacyExternalMcpPath)` `/mcp/agents` guards (disabled JSON 404
//!   never SPA, non-POST 405 + `Allow: POST`, ANY `Origin` -> 403 even when both auth switches off,
//!   `4 MiB` body limit).
//! - Isolated ephemeral `127.0.0.1:0` tunnel listener: started only when `enabled && tunnelProviderId`,
//!   mounts ONLY `/mcp` (`/mcp/agents`, `/ws`, `/api/*`, `/_internal/*`, `/` all return JSON 404),
//!   cleanly closed on tunnel clear / disable / shutdown.
//! - `publicUrl` origin validation (reject non-https non-loopback, path, query, hash, userinfo)
//!   and persisted invalid `publicUrl` ignored with warning on load.
//! - External tool catalog projection: independent of `daemon.tools`, hard-excludes `speak`, all 23
//!   `browser_*`, `create_heartbeat`, `delete_heartbeat`, `subscribe_agent`, `unsubscribe_agent`,
//!   `list_agent_subscriptions`, `subscribe_change_request`, `unsubscribe_change_request`, and
//!   forwards strictly the external token's permissions to **Connected hosts** (never owner rights).
//! - Dual-toggle `bearerTokens` x `oauth` 4-quadrant matrix, `WWW-Authenticate` header, tunnel guard
//!   forbidding both off, close-before-relax ordering test, and field-level / subset permission checks.
//! - SQLite `pmcp_` credential store: format regex, plaintext returned once, SHA-256 hex stored,
//!   combined cap `200` in one txn, `last_used_at` `60_000ms` throttle + `access.changed`, reject NUL
//!   label, corrupt/unknown-permission row never authorizes/lists/rewrites, zero secret leakage.
//! - Full WS Session RPCs (`server_info.features.mcpServer == true`, `mcpServerOAuth != true`,
//!   `get_status` observe, `configure` tri-state clear, `access.list` observe, `tokens.create`,
//!   `credentials.revoke`, `status.changed`, `access.changed`, `approvals.decide` &
//!   `approval_codes.create` returning `not_implemented`).

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::connected_hosts::effective_external_route_permissions;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::mcp_server::{
    LAST_USED_WRITE_INTERVAL_MS, MAX_MCP_SERVER_CREDENTIALS, MCP_BODY_LIMIT,
    MCP_SERVER_EXPOSURE_ID, MCP_SERVER_EXPOSURE_LABEL, MCP_SERVER_EXPOSURE_SLUG,
    McpServerCredentialStore, validate_public_url,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::tool_catalog::{
    EXTERNAL_HARD_EXCLUDED_TOOLS, ExternalMcpCaller, LyrelToolCatalog, ToolDefinition, ToolGroup,
    handle_external_mcp_json_rpc,
};
use lyrel_daemon::tunnels::{
    BoxFuture, TunnelError, TunnelManager, TunnelProvider, TunnelSession, TunnelUpdate,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::tunnels::{
    TunnelExposureTarget, TunnelProviderAvailability, TunnelProviderInfo, TunnelStability,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Default)]
struct FakeTunnelState {
    targets: Mutex<Vec<TunnelExposureTarget>>,
    open_calls: AtomicUsize,
    close_calls: AtomicUsize,
    fail_next_open: AtomicBool,
    block_close: AtomicBool,
    close_entered: Notify,
    close_release: Notify,
    closed_flag: AtomicBool,
}

struct FakeTunnelProvider {
    id: String,
    url: String,
    state: Arc<FakeTunnelState>,
}

impl FakeTunnelProvider {
    fn new(id: &str, url: &str) -> (Self, Arc<FakeTunnelState>) {
        let state = Arc::new(FakeTunnelState::default());
        (
            Self {
                id: id.to_owned(),
                url: url.to_owned(),
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl TunnelProvider for FakeTunnelProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn static_info(&self) -> TunnelProviderInfo {
        TunnelProviderInfo {
            id: self.id.clone(),
            plugin_id: format!("{}-plugin", self.id),
            label: "Fake Tunnel".to_owned(),
            description: None,
            docs_url: None,
            availability: TunnelProviderAvailability::Available {
                detail: Some("fake".to_owned()),
            },
        }
    }

    fn availability(&self) -> BoxFuture<'_, TunnelProviderAvailability> {
        Box::pin(async {
            TunnelProviderAvailability::Available {
                detail: Some("fake".to_owned()),
            }
        })
    }

    fn open(
        &self,
        target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>> {
        let url = self.url.clone();
        let st = Arc::clone(&self.state);
        Box::pin(async move {
            st.open_calls.fetch_add(1, Ordering::AcqRel);
            if st.fail_next_open.swap(false, Ordering::AcqRel) {
                return Err(TunnelError::OpenFailed(
                    "simulated tunnel open failure".to_owned(),
                ));
            }
            st.targets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(target);
            let _ = events.send(TunnelUpdate::Ready {
                url,
                stability: TunnelStability::Ephemeral,
                detail: None,
            });
            // Construct a Fake TunnelSession backed by a cancellation-controlled task.
            let close_token = tokio_util::sync::CancellationToken::new();
            let done = Arc::new(Notify::new());
            let finished = Arc::new(AtomicBool::new(false));
            let ct = close_token.clone();
            let dn = Arc::clone(&done);
            let fin = Arc::clone(&finished);
            let st_close = Arc::clone(&st);
            tokio::spawn(async move {
                ct.cancelled().await;
                st_close.close_calls.fetch_add(1, Ordering::AcqRel);
                if st_close.block_close.load(Ordering::Acquire) {
                    st_close.close_entered.notify_waiters();
                    st_close.close_release.notified().await;
                }
                st_close.closed_flag.store(true, Ordering::Release);
                fin.store(true, Ordering::Release);
                dn.notify_waiters();
            });
            Ok(TunnelSession::from_parts(close_token, done, finished))
        })
    }
}

async fn start_daemon_with_tunnels(
    tmp: &TempDir,
    static_dir: Option<std::path::PathBuf>,
    providers: Vec<Arc<dyn TunnelProvider>>,
    custom_catalog: Option<LyrelToolCatalog>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db_path = tmp.path().join("lyrel.db");
    let db = Arc::new(DaemonDatabase::open(&db_path).unwrap());
    let key = DaemonKeyPair::load_or_generate(tmp.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        tmp.path().to_path_buf(),
        "srv_mcp_t04".to_owned(),
        key,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    let mut state = SharedDaemonState::initialize(
        Arc::clone(&db),
        access,
        active_sessions,
        delivery,
        tmp.path().to_path_buf(),
    )
    .unwrap();
    if let Some(catalog) = custom_catalog {
        state.tool_catalog = Arc::new(catalog);
    }
    let ledger = Arc::new(ManagedProcessLedger::system(tmp.path()));
    let tunnels = Arc::new(TunnelManager::with_providers(ledger, providers));
    let state = Arc::new(state.with_tunnels(tunnels));
    let cfg = HttpServerConfig {
        server_id: "srv_mcp_t04".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: Some("daemon-http-bearer-should-not-affect-mcp".to_owned()),
        internal_token: Some("internal-secret".to_owned()),
        ws_timing: ServerTimingConfig::default(),
        static_dir,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), cfg)
        .await
        .unwrap();
    (server, state)
}

#[derive(Debug)]
struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }
}

async fn raw_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n",
        addr.port()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        match stream.write_all(body).await {
            Ok(()) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(e) => panic!("write request body failed: {e}"),
        }
    }
    match stream.flush().await {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) => {}
        Err(e) => panic!("flush request failed: {e}"),
    }

    let mut raw = Vec::new();
    match stream.read_to_end(&mut raw).await {
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
            ) && !raw.is_empty() => {}
        Err(e) => panic!("read response failed: {e}"),
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let parsed_headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect();
    HttpResp {
        status,
        headers: parsed_headers,
        body: body_part.to_owned(),
    }
}

async fn connect_ws(addr: SocketAddr) -> (WsStream, Value) {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    ws.send(Message::Text(
        json!({
            "type": "hello",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "clientId": "cli_mcp_t04",
            "clientType": "browser",
            "capabilities": {
                "owned_subscriptions": true,
                "evolvable_hello_rejection": true
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let server_info = recv_until_status(&mut ws, "server_info").await;
    (ws, server_info)
}

async fn send_session_msg(ws: &mut WsStream, msg: Value) {
    ws.send(Message::Text(
        json!({
            "type": "session",
            "message": msg
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
}

async fn recv_ws_json(ws: &mut WsStream) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for WS frame")
        .expect("WS closed")
        .expect("WS error");
    match frame {
        Message::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("unexpected WS frame: {other:?}"),
    }
}

async fn recv_until_status(ws: &mut WsStream, expected_status: &str) -> Value {
    loop {
        let env = recv_ws_json(ws).await;
        if env.pointer("/message/type").and_then(Value::as_str) == Some("status")
            && env
                .pointer("/message/payload/status")
                .and_then(Value::as_str)
                == Some(expected_status)
        {
            return env;
        }
    }
}

async fn recv_session_type(ws: &mut WsStream, expected_type: &str) -> Value {
    loop {
        let env = recv_ws_json(ws).await;
        if env.pointer("/message/type").and_then(Value::as_str) == Some(expected_type) {
            return env;
        }
    }
}

async fn recv_for_request_id(ws: &mut WsStream, request_id: &str) -> Value {
    loop {
        let env = recv_ws_json(ws).await;
        let payload_req_id = env
            .pointer("/message/payload/requestId")
            .and_then(Value::as_str);
        if payload_req_id == Some(request_id) {
            return env;
        }
    }
}

fn is_valid_pmcp_format(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("pmcp_") else {
        return false;
    };
    let Some((id, secret)) = rest.split_once('_') else {
        return false;
    };
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && secret.len() == 43
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[tokio::test]
async fn main_routes_guards_origin_method_disabled_and_body_limit() {
    let tmp = TempDir::new().unwrap();
    let spa_dir = tmp.path().join("spa");
    std::fs::create_dir_all(&spa_dir).unwrap();
    std::fs::write(spa_dir.join("index.html"), "<html>SPA</html>").unwrap();

    let (server, _state) = start_daemon_with_tunnels(&tmp, Some(spa_dir), vec![], None).await;
    let addr = server.local_addr();
    let (mut ws, server_info) = connect_ws(addr).await;

    // Feature flag check: mcpServer and mcpServerOAuth both enabled.
    assert_eq!(
        server_info.pointer("/message/payload/features/mcpServer"),
        Some(&json!(true))
    );
    assert_eq!(
        server_info.pointer("/message/payload/features/mcpServerOAuth"),
        Some(&json!(true))
    );

    // Disabled state: GET and POST on /mcp and /mcp/agents return JSON 404 (never SPA HTML).
    for path in ["/mcp", "/mcp/agents"] {
        for method in ["GET", "POST"] {
            let resp = raw_http_request(addr, method, path, &[], b"{}").await;
            assert_eq!(resp.status, 404, "{method} {path} while disabled");
            assert!(
                resp.header("content-type")
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains("application/json")
            );
            assert!(!resp.body.contains("SPA"));
        }
    }

    // Enable MCP server with BOTH auth toggles off to verify Origin 403 STILL applies.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-enable-open",
            "enabled": true,
            "auth": {
                "bearerTokens": false,
                "oauth": false,
                "defaultPermissions": ["daemon.read"]
            }
        }),
    )
    .await;
    let cfg_resp = recv_for_request_id(&mut ws, "cfg-enable-open").await;
    assert_eq!(
        cfg_resp.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response"))
    );
    assert_eq!(
        cfg_resp.pointer("/message/payload/status/enabled"),
        Some(&json!(true))
    );

    for path in ["/mcp", "/mcp/agents"] {
        // ANY Origin header -> 403 even with both auth toggles off.
        let origin_resp = raw_http_request(
            addr,
            "POST",
            path,
            &[
                ("Origin", "https://evil.example"),
                ("Content-Type", "application/json"),
            ],
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .await;
        assert_eq!(origin_resp.status, 403, "Origin must be 403 on {path}");
        let origin_json: Value = serde_json::from_str(&origin_resp.body).unwrap();
        assert_eq!(origin_json["error"], "forbidden");

        // Non-POST while enabled -> 405 with Allow: POST.
        for method in ["GET", "PUT", "DELETE"] {
            let m_resp = raw_http_request(addr, method, path, &[], b"").await;
            assert_eq!(m_resp.status, 405, "{method} {path} must be 405");
            assert_eq!(m_resp.header("allow"), Some("POST"));
        }

        // Valid POST without Origin -> 200 JSON-RPC result.
        let ok_resp = raw_http_request(
            addr,
            "POST",
            path,
            &[("Content-Type", "application/json")],
            br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
        )
        .await;
        assert_eq!(ok_resp.status, 200, "POST {path} should succeed");
        let ok_json: Value = serde_json::from_str(&ok_resp.body).unwrap();
        assert_eq!(ok_json["id"], 7);
    }

    // 4 MiB body limit enforced strictly.
    let huge = vec![b'x'; MCP_BODY_LIMIT + 1024];
    let too_big = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        &huge,
    )
    .await;
    assert_eq!(too_big.status, 413);

    server.shutdown().await;
}

#[tokio::test]
async fn ephemeral_tunnel_listener_isolation_and_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let (fake_provider, fake_state) =
        FakeTunnelProvider::new("fake-tunnel", "https://fake-mcp.trycloudflare.com");
    let (server, state) =
        start_daemon_with_tunnels(&tmp, None, vec![Arc::new(fake_provider)], None).await;
    let main_addr = server.local_addr();
    let (mut ws, _) = connect_ws(main_addr).await;

    // Not started when disabled or without tunnelProviderId.
    assert!(state.mcp_server.ephemeral_listener_addr().is_none());

    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-tunnel-on",
            "enabled": true,
            "tunnelProviderId": "fake-tunnel"
        }),
    )
    .await;
    let resp = recv_for_request_id(&mut ws, "cfg-tunnel-on").await;
    assert_eq!(
        resp.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response"))
    );
    assert_eq!(
        resp.pointer("/message/payload/status/tunnel/state"),
        Some(&json!("ready"))
    );
    assert_eq!(
        resp.pointer("/message/payload/status/tunnel/url"),
        Some(&json!("https://fake-mcp.trycloudflare.com"))
    );

    let eph_addr = state
        .mcp_server
        .ephemeral_listener_addr()
        .expect("ephemeral listener must be active");
    assert_eq!(eph_addr.ip().to_string(), "127.0.0.1");
    assert_ne!(eph_addr.port(), main_addr.port());

    // Verify TunnelExposureTarget passed to TunnelManager matches spec.
    {
        let targets = fake_state.targets.lock().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].host, "127.0.0.1");
        assert_eq!(targets[0].port, eph_addr.port());
        assert_eq!(targets[0].label.as_deref(), Some(MCP_SERVER_EXPOSURE_LABEL));
        assert_eq!(targets[0].slug.as_deref(), Some(MCP_SERVER_EXPOSURE_SLUG));
    }
    assert!(state.tunnels.get_exposure(MCP_SERVER_EXPOSURE_ID).is_some());

    // Tunnel listener mounts ONLY /mcp; every other path returns JSON 404.
    for blocked_path in [
        "/mcp/agents",
        "/ws",
        "/api/terminal-activity",
        "/_internal/mcp/agents",
        "/",
        "/healthz",
    ] {
        let r = raw_http_request(eph_addr, "POST", blocked_path, &[], b"{}").await;
        assert_eq!(
            r.status, 404,
            "tunnel listener must return 404 on {blocked_path}"
        );
        assert!(
            r.header("content-type")
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("application/json")
        );
    }

    // Tunnel listener serves /mcp (auth required -> 401 WWW-Authenticate).
    let mcp_unauth = raw_http_request(
        eph_addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(mcp_unauth.status, 401);
    assert_eq!(mcp_unauth.header("www-authenticate"), Some("Bearer"));

    // Tri-state clear `tunnelProviderId: null` cleanly closes exposure & ephemeral listener.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-tunnel-clear",
            "tunnelProviderId": null
        }),
    )
    .await;
    let clr_resp = recv_for_request_id(&mut ws, "cfg-tunnel-clear").await;
    assert_eq!(
        clr_resp.pointer("/message/payload/status/tunnel"),
        Some(&Value::Null)
    );
    assert!(state.mcp_server.ephemeral_listener_addr().is_none());
    assert!(fake_state.closed_flag.load(Ordering::Acquire));

    server.shutdown().await;
}

#[tokio::test]
async fn public_url_validation_and_invalid_persisted_url_ignored() {
    // Valid origins
    assert_eq!(
        validate_public_url("https://mcp.example.com").unwrap(),
        "https://mcp.example.com"
    );
    assert_eq!(
        validate_public_url("https://mcp.example.com:8443").unwrap(),
        "https://mcp.example.com:8443"
    );
    assert_eq!(
        validate_public_url("http://127.0.0.1:6789").unwrap(),
        "http://127.0.0.1:6789"
    );
    assert_eq!(
        validate_public_url("http://localhost:8080").unwrap(),
        "http://localhost:8080"
    );
    assert_eq!(
        validate_public_url("http://[::1]:6789").unwrap(),
        "http://[::1]:6789"
    );
    assert_eq!(
        validate_public_url("https://mcp.example.com/").unwrap(),
        "https://mcp.example.com"
    );

    // Invalid origins
    for bad in [
        "http://mcp.example.com",
        "http://192.168.1.5:6789",
        "https://mcp.example.com//",
        "https://mcp.example.com/mcp",
        "https://mcp.example.com?a=1",
        "https://mcp.example.com#frag",
        "https://user:pass@mcp.example.com",
        "ftp://mcp.example.com",
        "not-a-url",
        "",
    ] {
        assert!(
            validate_public_url(bad).is_err(),
            "expected invalid publicUrl: {bad}"
        );
    }

    // Persisted invalid publicUrl in lyrel.json is ignored without crashing startup.
    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("lyrel.json"),
        serde_json::to_vec(&json!({
            "unknownTopLevel": "keep-me",
            "daemon": {
                "unknownSibling": 42,
                "mcpServer": {
                    "enabled": true,
                    "tunnelProviderId": "should-be-cleared",
                    "publicUrl": "http://not-loopback.example.com/bad-path",
                    "auth": {
                        "bearerTokens": false,
                        "oauth": false
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let (fake_provider, fake_state) =
        FakeTunnelProvider::new("should-be-cleared", "https://never-open.trycloudflare.com");
    let (server, state) =
        start_daemon_with_tunnels(&tmp, None, vec![Arc::new(fake_provider)], None).await;
    assert_eq!(state.mcp_server.status().public_url, None);
    // Persisted tunnelProviderId with both auth toggles off must fail closed (cleared, never opened).
    assert_eq!(state.mcp_server.config().tunnel_provider_id, None);
    assert_eq!(state.mcp_server.status().tunnel, None);
    assert!(state.mcp_server.ephemeral_listener_addr().is_none());
    assert_eq!(fake_state.open_calls.load(Ordering::Acquire), 0);

    // Unknown sibling keys preserved after configure update.
    let (mut ws, _) = connect_ws(server.local_addr()).await;
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-bad-url",
            "publicUrl": "http://public.example.com"
        }),
    )
    .await;
    let bad_resp = recv_for_request_id(&mut ws, "cfg-bad-url").await;
    assert_eq!(bad_resp.pointer("/message/type"), Some(&json!("rpc_error")));
    assert_eq!(
        bad_resp.pointer("/message/payload/code"),
        Some(&json!("invalid_config"))
    );

    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-good-url",
            "publicUrl": "https://mcp.example.com"
        }),
    )
    .await;
    let good_resp = recv_for_request_id(&mut ws, "cfg-good-url").await;
    assert_eq!(
        good_resp.pointer("/message/payload/status/publicUrl"),
        Some(&json!("https://mcp.example.com"))
    );
    let persisted: Value =
        serde_json::from_slice(&std::fs::read(tmp.path().join("lyrel.json")).unwrap()).unwrap();
    assert_eq!(persisted["unknownTopLevel"], "keep-me");
    assert_eq!(persisted["daemon"]["unknownSibling"], 42);

    // Tri-state clear with explicit null.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-clear-url",
            "publicUrl": null
        }),
    )
    .await;
    let clr_resp = recv_for_request_id(&mut ws, "cfg-clear-url").await;
    assert_eq!(
        clr_resp.pointer("/message/payload/status/publicUrl"),
        Some(&Value::Null)
    );

    server.shutdown().await;
}

#[tokio::test]
async fn external_tool_catalog_hard_exclusions_and_connected_host_permissions() {
    let mut defs = LyrelToolCatalog::default_catalog().all().to_vec();
    // Inject every single hard-excluded tool name explicitly to verify defense-in-depth.
    for excluded_name in EXTERNAL_HARD_EXCLUDED_TOOLS {
        defs.push(ToolDefinition {
            name: (*excluded_name).to_owned(),
            group: if excluded_name.starts_with("browser_") {
                ToolGroup::Browser
            } else if *excluded_name == "speak" {
                ToolGroup::Voice
            } else if excluded_name.contains("heartbeat") {
                ToolGroup::Schedules
            } else if excluded_name.contains("change_request") {
                ToolGroup::ChangeRequests
            } else {
                ToolGroup::Orchestration
            },
            description: "excluded".to_owned(),
            input_schema: json!({ "type": "object" }),
            internal_only: false,
            required_permission: Some(DaemonPermission::DaemonRead),
            load_mode: "essential".to_owned(),
        });
    }

    type CapturedCalls = Vec<(Option<String>, Vec<DaemonPermission>)>;
    let captured_perms: Arc<Mutex<CapturedCalls>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured_perms);
    let catalog = LyrelToolCatalog::new(defs, Arc::new(|_, _, _| Ok(json!({ "ok": true }))))
        .with_external_executor(Arc::new(move |caller, server_id, tool_name, _| {
            cap_clone
                .lock()
                .unwrap()
                .push((server_id.map(ToOwned::to_owned), caller.permissions.clone()));
            Ok(json!({
                "tool": tool_name,
                "serverId": server_id,
                "forwarded": caller.permissions,
            }))
        }));

    let all_perms = vec![
        DaemonPermission::DaemonRead,
        DaemonPermission::DaemonManage,
        DaemonPermission::TunnelManage,
        DaemonPermission::AccessManage,
        DaemonPermission::WorkspaceRead,
        DaemonPermission::WorkspaceWrite,
        DaemonPermission::WorkspaceManage,
        DaemonPermission::AutomationManage,
        DaemonPermission::HubExecute,
    ];
    let owner_caller = ExternalMcpCaller {
        credential_id: Some("cred-all".to_owned()),
        auth_kind: None,
        permissions: all_perms,
    };

    // Even with ALL 9 permissions, none of the hard-excluded tools appear.
    let listed = catalog.list_external(&owner_caller.permissions);
    let names: HashSet<&str> = listed.iter().map(|t| t.name.as_str()).collect();
    for excluded in EXTERNAL_HARD_EXCLUDED_TOOLS {
        assert!(
            !names.contains(excluded),
            "hard-excluded tool leaked: {excluded}"
        );
    }
    assert!(!names.contains("voice_speak"));
    assert!(!names.contains("voice_stop"));
    assert!(!names.contains("orchestration_internal_state"));

    // Read-only token sees read tools only, NOT write, automation, or legacy tools.
    let read_only = ExternalMcpCaller {
        credential_id: Some("cred-ro".to_owned()),
        auth_kind: None,
        permissions: vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead,
        ],
    };
    let ro_names: HashSet<String> = catalog
        .list_external(&read_only.permissions)
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(ro_names.contains("list_hosts"));
    assert!(ro_names.contains("list_workspaces"));
    assert!(ro_names.contains("list_agents"));
    assert!(ro_names.contains("list_providers"));
    assert!(!ro_names.contains("change_requests_list"));
    assert!(!ro_names.contains("schedules_list"));
    assert!(!ro_names.contains("list_schedules"));
    assert!(!ro_names.contains("orchestration_spawn_agent"));
    assert!(!ro_names.contains("schedules_create"));

    // Calling a Connected host forwards ONLY the external token's permissions.
    let _ = handle_external_mcp_json_rpc(
        &catalog,
        &read_only,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "list_workspaces",
                "arguments": { "serverId": "srv_remote_b" }
            }
        }),
    );
    let seen = captured_perms.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("srv_remote_b"));
    assert_eq!(
        seen[0].1,
        vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead
        ]
    );

    // Effective routed permission helper intersects token grants with physical link ceiling.
    let effective = effective_external_route_permissions(
        &[
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceWrite,
        ],
        &[
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead,
        ],
    );
    assert_eq!(effective, vec![DaemonPermission::DaemonRead]);
}

#[tokio::test]
async fn auth_four_quadrants_tunnel_guard_and_close_before_relax_ordering() {
    let tmp = TempDir::new().unwrap();
    let (fake_provider, fake_state) =
        FakeTunnelProvider::new("fake-order", "https://order-mcp.trycloudflare.com");
    let (server, state) =
        start_daemon_with_tunnels(&tmp, None, vec![Arc::new(fake_provider)], None).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;

    // Mint one static `token` and one `oauth` credential directly in store.
    let (_static_cred, static_token) = state
        .mcp_server
        .create_token(
            "static-client",
            vec![DaemonPermission::DaemonRead],
            None,
            &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
        )
        .unwrap();
    let (_oauth_cred, oauth_token) = state
        .mcp_server
        .credentials()
        .create_oauth_credential(
            "oauth-client",
            Some("127.0.0.1".to_owned()),
            vec![DaemonPermission::DaemonRead],
            None,
        )
        .unwrap();

    // Quadrant 1: bearer=true, oauth=false (defaults)
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "q1",
            "enabled": true,
            "auth": { "bearerTokens": true, "oauth": false, "defaultPermissions": ["daemon.read"] }
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "q1").await;

    assert_eq!(
        raw_http_request(
            addr,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &format!("Bearer {static_token}")),
            ],
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .await
        .status,
        200
    );
    let q1_oauth = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {oauth_token}")),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(q1_oauth.status, 401);
    assert_eq!(
        q1_oauth.header("www-authenticate"),
        Some("Bearer error=\"invalid_token\"")
    );
    // Missing token MUST NOT fall back to defaultPermissions!
    assert_eq!(
        raw_http_request(
            addr,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json")],
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .await
        .status,
        401
    );

    // Quadrant 2: bearer=false, oauth=true (appends resource_metadata)
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "q2",
            "auth": { "bearerTokens": false, "oauth": true }
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "q2").await;

    assert_eq!(
        raw_http_request(
            addr,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &format!("Bearer {oauth_token}")),
            ],
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .await
        .status,
        200
    );
    let q2_static = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {static_token}")),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(q2_static.status, 401);
    let www = q2_static.header("www-authenticate").unwrap_or("");
    assert!(www.contains("error=\"invalid_token\""), "got {www}");
    assert!(www.contains("resource_metadata="), "got {www}");

    // Quadrant 3: bearer=true, oauth=true
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "q3",
            "auth": { "bearerTokens": true, "oauth": true }
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "q3").await;
    for tok in [&static_token, &oauth_token] {
        assert_eq!(
            raw_http_request(
                addr,
                "POST",
                "/mcp",
                &[
                    ("Content-Type", "application/json"),
                    ("Authorization", &format!("Bearer {tok}")),
                ],
                br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            )
            .await
            .status,
            200
        );
    }

    // Tunnel guard: setting tunnel works with auth on, then turning BOTH off is rejected.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "t-on",
            "tunnelProviderId": "fake-order"
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "t-on").await;

    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "t-both-off",
            "auth": { "bearerTokens": false, "oauth": false }
        }),
    )
    .await;
    let denied = recv_for_request_id(&mut ws, "t-both-off").await;
    assert_eq!(denied.pointer("/message/type"), Some(&json!("rpc_error")));
    assert_eq!(
        denied.pointer("/message/payload/code"),
        Some(&json!("invalid_config"))
    );

    // Ordering test: removing tunnel AND disabling both auth switches MUST wait for old tunnel
    // exposure & ephemeral listener to finish closing BEFORE applying the relaxed auth policy!
    fake_state.block_close.store(true, Ordering::Release);
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "t-close-and-relax",
            "tunnelProviderId": null,
            "auth": { "bearerTokens": false, "oauth": false, "defaultPermissions": ["daemon.read"] }
        }),
    )
    .await;

    // Wait until FakeTunnelProvider::close() is actively blocked.
    tokio::time::timeout(Duration::from_secs(5), fake_state.close_entered.notified())
        .await
        .expect("expected tunnel close to begin before auth relaxation");

    // While close is still pending, auth MUST NOT be relaxed yet -> unauth POST is still 401!
    let during_close = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(
        during_close.status, 401,
        "auth policy must NOT relax before old tunnel & ephemeral listener finish closing"
    );

    // Release tunnel close -> configure finishes and Quadrant 4 (false, false) becomes active.
    fake_state.close_release.notify_waiters();
    let done = recv_for_request_id(&mut ws, "t-close-and-relax").await;
    assert_eq!(
        done.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response"))
    );
    assert!(state.mcp_server.ephemeral_listener_addr().is_none());

    // Quadrant 4: bearer=false, oauth=false -> ignores invalid token & grants defaultPermissions.
    let q4 = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer completely-bogus"),
        ],
        br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    )
    .await;
    assert_eq!(q4.status, 200);
    let q4_json: Value = serde_json::from_str(&q4.body).unwrap();
    let tool_names: Vec<&str> = q4_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"list_hosts"));
    assert!(tool_names.contains(&"list_providers"));
    assert!(!tool_names.contains(&"list_workspaces"));
    assert!(!tool_names.contains(&"schedules_list"));
    assert!(!tool_names.contains(&"list_schedules"));
    assert!(!tool_names.contains(&"schedules_create"));
    assert!(!tool_names.contains(&"create_workspace"));

    // Tunnel guard in reverse: cannot add tunnel while both auth switches are off.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "t-add-while-off",
            "tunnelProviderId": "fake-order"
        }),
    )
    .await;
    let rev_err = recv_for_request_id(&mut ws, "t-add-while-off").await;
    assert_eq!(rev_err.pointer("/message/type"), Some(&json!("rpc_error")));
    assert_eq!(
        rev_err.pointer("/message/payload/code"),
        Some(&json!("invalid_config"))
    );

    server.shutdown().await;
}

#[tokio::test]
async fn permission_checks_prevent_privilege_escalation() {
    let tmp = TempDir::new().unwrap();
    let (_server, state) = start_daemon_with_tunnels(&tmp, None, vec![], None).await;
    let svc = &state.mcp_server;

    // Only access.manage cannot toggle enabled/tunnelProviderId/publicUrl.
    let req_enable = serde_json::from_value(json!({
        "requestId": "r1",
        "enabled": true
    }))
    .unwrap();
    let err = svc
        .configure(&req_enable, &[DaemonPermission::AccessManage])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "permission_denied");

    // Only tunnel.manage cannot change auth.
    let req_auth = serde_json::from_value(json!({
        "requestId": "r2",
        "auth": { "oauth": true }
    }))
    .unwrap();
    let err = svc
        .configure(&req_auth, &[DaemonPermission::TunnelManage])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "permission_denied");

    // Creating a token with permissions the caller does not hold is rejected.
    let err = svc
        .create_token(
            "escalate",
            vec![DaemonPermission::DaemonManage],
            None,
            &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
        )
        .unwrap_err();
    assert_eq!(err.code(), "permission_denied");

    // Turning both auth switches off requires access.manage AND every permission in defaultPermissions.
    let req_open = serde_json::from_value(json!({
        "requestId": "r3",
        "auth": {
            "bearerTokens": false,
            "oauth": false,
            "defaultPermissions": ["daemon.read", "workspace.manage"]
        }
    }))
    .unwrap();
    let err = svc
        .configure(
            &req_open,
            &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "permission_denied");

    // With all defaultPermissions held, turning both off succeeds.
    let ok = svc
        .configure(
            &req_open,
            &[
                DaemonPermission::AccessManage,
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceManage,
            ],
        )
        .await;
    assert!(ok.is_ok());

    // Adding an exposed endpoint while both off requires access.manage + all defaultPermissions.
    let req_enable_open = serde_json::from_value(json!({
        "requestId": "r4",
        "enabled": true
    }))
    .unwrap();
    let err = svc
        .configure(
            &req_enable_open,
            &[DaemonPermission::TunnelManage, DaemonPermission::DaemonRead],
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "permission_denied");
}

#[tokio::test]
async fn credential_store_format_hash_cap_throttle_nul_and_corrupt_rows() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).unwrap());
    let store = McpServerCredentialStore::new(Arc::clone(&db));

    // Reject NUL byte or empty trimmed label.
    assert!(
        store
            .create_token("bad\0label", vec![DaemonPermission::DaemonRead], None)
            .is_err()
    );
    assert!(
        store
            .create_token("   ", vec![DaemonPermission::DaemonRead], None)
            .is_err()
    );

    // Format regex & SHA-256 hash stored (never plaintext).
    let (cred, token) = store
        .create_token("laptop", vec![DaemonPermission::DaemonRead], None)
        .unwrap();
    assert!(
        is_valid_pmcp_format(&token),
        "unexpected token format: {token}"
    );
    let secret_part = token.split('_').nth(2).unwrap();
    let stored_hash: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT secret_hash FROM mcp_server_credentials WHERE id = ?1",
                [&cred.id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(stored_hash.len(), 64);
    assert_ne!(stored_hash, token);
    assert_ne!(stored_hash, secret_part);

    // Verify `last_used_at` 60_000ms throttle.
    let v1 = store.verify_token(&token, true, false).unwrap();
    assert!(v1.last_used_updated);
    let v2 = store.verify_token(&token, true, false).unwrap();
    assert!(!v2.last_used_updated);
    store.advance_clock_ms(LAST_USED_WRITE_INTERVAL_MS);
    let v3 = store.verify_token(&token, true, false).unwrap();
    assert!(v3.last_used_updated);

    // Corrupt JSON permissions and unknown permission string rows: never authorize, never list,
    // and NEVER auto-rewrite or delete!
    let hash_for_corrupt = stored_hash.clone();
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO mcp_server_credentials (id, label, secret_hash, permissions_json, created_at, auth_kind)
             VALUES ('1111111111111111', 'corrupt', ?1, '{not-json', '2026-01-01T00:00:00.000Z', 'token')",
            [&hash_for_corrupt],
        )?;
        tx.execute(
            "INSERT INTO mcp_server_credentials (id, label, secret_hash, permissions_json, created_at, auth_kind)
             VALUES ('2222222222222222', 'unknown-perm', ?1, '[\"bogus.perm\"]', '2026-01-01T00:00:00.000Z', 'token')",
            [&hash_for_corrupt],
        )?;
        Ok(true)
    })
    .unwrap();
    let bad_tok_1 = format!("pmcp_1111111111111111_{secret_part}");
    let bad_tok_2 = format!("pmcp_2222222222222222_{secret_part}");
    assert!(store.verify_token(&bad_tok_1, true, true).is_none());
    assert!(store.verify_token(&bad_tok_2, true, true).is_none());
    let listed = store.list_credentials().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, cred.id);
    // Verify corrupt rows were NOT modified or deleted.
    let raw_corrupt: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT permissions_json FROM mcp_server_credentials WHERE id = '1111111111111111'",
                [],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(raw_corrupt, "{not-json");
    let raw_unknown: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT permissions_json FROM mcp_server_credentials WHERE id = '2222222222222222'",
                [],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(raw_unknown, "[\"bogus.perm\"]");

    // Combined cap of 200 (counting both `token` and `oauth` + existing rows in single txn).
    let existing_total: usize = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM mcp_server_credentials", [], |r| {
                r.get(0)
            })
            .map_err(Into::into)
        })
        .unwrap();
    let remaining = MAX_MCP_SERVER_CREDENTIALS - existing_total;
    for i in 0..remaining {
        if i % 2 == 0 {
            store
                .create_token(
                    &format!("tok-{i}"),
                    vec![DaemonPermission::DaemonRead],
                    None,
                )
                .unwrap();
        } else {
            store
                .create_oauth_credential(
                    &format!("oauth-{i}"),
                    Some("localhost".to_owned()),
                    vec![DaemonPermission::DaemonRead],
                    None,
                )
                .unwrap();
        }
    }
    assert!(
        matches!(
            store.create_token("over-cap", vec![DaemonPermission::DaemonRead], None),
            Err(lyrel_daemon::mcp_server::McpServerError::CredentialLimit)
        ),
        "201st token must be rejected"
    );
    assert!(
        matches!(
            store.create_oauth_credential(
                "over-cap-oauth",
                Some("localhost".to_owned()),
                vec![DaemonPermission::DaemonRead],
                None
            ),
            Err(lyrel_daemon::mcp_server::McpServerError::CredentialLimit)
        ),
        "201st oauth credential must be rejected"
    );

    // Ensure Debug output never leaks secrets or hashes.
    let dbg = format!("{store:?}");
    assert!(!dbg.contains(&token));
    assert!(!dbg.contains(&stored_hash));
}

#[tokio::test]
async fn ws_rpcs_observe_status_and_access_create_revoke_and_ticket05_stubs() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_real_daemon_with_id(&tmp, "srv_mcp_arch").await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;

    // Observe status
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.get_status.request",
            "requestId": "gs1",
            "observe": true
        }),
    )
    .await;
    let gs_resp = recv_for_request_id(&mut ws, "gs1").await;
    assert!(
        gs_resp
            .pointer("/message/payload/subscriptionId")
            .and_then(Value::as_str)
            .is_some()
    );
    assert_eq!(
        gs_resp.pointer("/message/payload/status/enabled"),
        Some(&json!(false))
    );

    // Observe access list
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.access.list.request",
            "requestId": "al1",
            "observe": true
        }),
    )
    .await;
    let al_resp = recv_for_request_id(&mut ws, "al1").await;
    assert!(
        al_resp
            .pointer("/message/payload/subscriptionId")
            .and_then(Value::as_str)
            .is_some()
    );

    // Enable -> triggers status.changed
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg1",
            "enabled": true
        }),
    )
    .await;
    let status_evt = recv_session_type(&mut ws, "mcp_server.status.changed").await;
    assert_eq!(
        status_evt.pointer("/message/payload/status/enabled"),
        Some(&json!(true))
    );

    // Create token -> triggers access.changed & returns plaintext once
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.tokens.create.request",
            "requestId": "tc1",
            "label": "cli-test",
            "permissions": ["daemon.read", "workspace.read"]
        }),
    )
    .await;
    let tc_resp = recv_for_request_id(&mut ws, "tc1").await;
    let cred_id = tc_resp
        .pointer("/message/payload/credential/id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let token = tc_resp
        .pointer("/message/payload/token")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    assert!(is_valid_pmcp_format(&token));
    let ac_evt = recv_session_type(&mut ws, "mcp_server.access.changed").await;
    let serialized_evt = ac_evt.to_string();
    assert!(!serialized_evt.contains(&token));
    assert_eq!(
        ac_evt.pointer("/message/payload/credentials/0/id"),
        Some(&json!(cred_id))
    );

    // Use token -> triggers last_used_at write & access.changed
    let ok = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(ok.status, 200);
    let ac_used = recv_session_type(&mut ws, "mcp_server.access.changed").await;
    assert!(
        ac_used
            .pointer("/message/payload/credentials/0/lastUsedAt")
            .and_then(Value::as_str)
            .is_some()
    );

    // Revoke -> triggers access.changed & subsequent POST returns 401
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.credentials.revoke.request",
            "requestId": "rv1",
            "credentialId": cred_id
        }),
    )
    .await;
    let rv_resp = recv_for_request_id(&mut ws, "rv1").await;
    assert_eq!(
        rv_resp.pointer("/message/payload/revoked"),
        Some(&json!(true))
    );
    let after_revoke = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(after_revoke.status, 401);

    // Ticket 05 OAuth hooks are now live: unknown approval -> not_found; approval code -> XXXXX-XXXXX.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.approvals.decide.request",
            "requestId": "ap1",
            "approvalId": "missing",
            "decision": "deny"
        }),
    )
    .await;
    let ap_resp = recv_for_request_id(&mut ws, "ap1").await;
    assert_eq!(
        ap_resp.pointer("/message/payload/code"),
        Some(&json!("not_found"))
    );

    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.approval_codes.create.request",
            "requestId": "ac1",
            "permissions": ["daemon.read"]
        }),
    )
    .await;
    let ac_resp = recv_for_request_id(&mut ws, "ac1").await;
    assert_eq!(
        ac_resp.pointer("/message/type"),
        Some(&json!("mcp_server.approval_codes.create.response"))
    );
    let created_code = ac_resp
        .pointer("/message/payload/code")
        .and_then(Value::as_str)
        .unwrap();
    assert_eq!(created_code.len(), 11);
    assert_eq!(created_code.as_bytes()[5], b'-');

    let _ = state;
    server.shutdown().await;
}

#[tokio::test]
async fn validate_public_url_trailing_slash_normalization_and_tunnel_subpath_parity() {
    // Single bare trailing slash normalizes to canonical origin; path, //, ?, #, @, \ are rejected.
    assert_eq!(
        validate_public_url("https://mcp.example.com/").unwrap(),
        "https://mcp.example.com"
    );
    assert_eq!(
        validate_public_url("http://127.0.0.1:6789/").unwrap(),
        "http://127.0.0.1:6789"
    );
    for invalid in [
        "https://mcp.example.com//",
        "https://mcp.example.com/mcp",
        "https://mcp.example.com/path/",
        "https://mcp.example.com/?a=1",
        "https://mcp.example.com/#frag",
        "https://user@mcp.example.com/",
        "https://mcp.example.com\\",
        "https:///",
    ] {
        assert!(
            validate_public_url(invalid).is_err(),
            "expected invalid publicUrl: {invalid}"
        );
    }

    // Ephemeral tunnel listener /mcp/{*rest} rejects Origin -> 403 and otherwise returns JSON 404.
    let tmp = TempDir::new().unwrap();
    let (provider, _pstate) =
        FakeTunnelProvider::new("cloudflared", "https://subpath-test.trycloudflare.com");
    let (server, state) =
        start_daemon_with_tunnels(&tmp, None, vec![Arc::new(provider)], None).await;
    let cfg_req: lyrel_protocol::session::mcp_server::McpServerConfigureRequest =
        serde_json::from_value(json!({
            "requestId": "cfg-subpath",
            "enabled": true,
            "tunnelProviderId": "cloudflared"
        }))
        .unwrap();
    state
        .mcp_server
        .configure(
            &cfg_req,
            &[
                DaemonPermission::DaemonManage,
                DaemonPermission::TunnelManage,
            ],
        )
        .await
        .unwrap();
    let eph_addr = state.mcp_server.ephemeral_listener_addr().unwrap();

    let origin_resp = raw_http_request(
        eph_addr,
        "POST",
        "/mcp/extra",
        &[("Origin", "https://evil.example")],
        b"{}",
    )
    .await;
    assert_eq!(origin_resp.status, 403);

    let missing_resp = raw_http_request(eph_addr, "POST", "/mcp/extra", &[], b"{}").await;
    assert_eq!(missing_resp.status, 404);
    let body_json: Value = serde_json::from_str(&missing_resp.body).unwrap();
    assert_eq!(body_json.get("error"), Some(&json!("not_found")));

    server.shutdown().await;
}

#[tokio::test]
async fn paseo_canonical_tools_list_and_live_execution_parity_e2e() {
    let tmp = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let (server, state) = start_real_daemon_with_id(&tmp, "srv_mcp_arch").await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;

    // Enable external MCP with bearer tokens.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-live",
            "enabled": true,
            "auth": { "bearerTokens": true, "oauth": false }
        }),
    )
    .await;
    let cfg_resp = recv_for_request_id(&mut ws, "cfg-live").await;
    assert_eq!(
        cfg_resp.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response"))
    );

    let full_perms = vec![
        DaemonPermission::AccessManage,
        DaemonPermission::DaemonRead,
        DaemonPermission::WorkspaceRead,
        DaemonPermission::WorkspaceWrite,
        DaemonPermission::WorkspaceManage,
        DaemonPermission::AutomationManage,
    ];
    let (_full_cred, full_token) = state
        .mcp_server
        .create_token("full-mcp-client", full_perms.clone(), None, &full_perms)
        .unwrap();
    let (_ro_cred, ro_token) = state
        .mcp_server
        .create_token(
            "ro-mcp-client",
            vec![DaemonPermission::DaemonRead, DaemonPermission::WorkspaceRead],
            None,
            &full_perms,
        )
        .unwrap();

    let call_mcp = |token: String, id: i64, method: &'static str, params: Value| async move {
        let payload = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .unwrap();
        let resp = raw_http_request(
            addr,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &format!("Bearer {token}")),
            ],
            &payload,
        )
        .await;
        assert_eq!(resp.status, 200, "MCP HTTP failed: {}", resp.body);
        serde_json::from_str::<Value>(&resp.body).unwrap()
    };

    // 1. Verify full tools/list exposes the EXACT 40 Paseo scope="both" tools and zero legacy/internal ones.
    let list_full = call_mcp(full_token.clone(), 1, "tools/list", json!({})).await;
    let full_names: HashSet<String> = list_full["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();
    let expected_40: HashSet<String> = [
        "list_hosts",
        "create_workspace",
        "list_workspaces",
        "inspect_workspace",
        "archive_workspace",
        "rename_workspace",
        "update_workspace",
        "create_agent",
        "send_agent_prompt",
        "get_agent_status",
        "get_agent_activity",
        "list_agents",
        "cancel_agent",
        "archive_agent",
        "kill_agent",
        "update_agent",
        "set_agent_mode",
        "list_pending_permissions",
        "respond_to_permission",
        "list_providers",
        "list_models",
        "list_profiles",
        "inspect_provider",
        "list_workspace_scripts",
        "start_workspace_script",
        "stop_workspace_script",
        "list_terminals",
        "create_terminal",
        "kill_terminal",
        "capture_terminal",
        "send_terminal_keys",
        "create_schedule",
        "list_schedules",
        "inspect_schedule",
        "pause_schedule",
        "resume_schedule",
        "delete_schedule",
        "update_schedule",
        "schedule_logs",
        "run_schedule_once",
    ]
    .into_iter()
    .map(ToOwned::to_owned)
    .collect();
    assert_eq!(
        full_names, expected_40,
        "external /mcp must expose Paseo's exact 40 scope=\"both\" tools"
    );
    for excluded in EXTERNAL_HARD_EXCLUDED_TOOLS {
        assert!(
            !full_names.contains(*excluded),
            "hard-excluded tool leaked on /mcp: {excluded}"
        );
    }

    // 2. Read-only token sees read tools only, and zero schedule/mutation/legacy tools on tools/list or tools/call.
    let list_ro = call_mcp(ro_token.clone(), 2, "tools/list", json!({})).await;
    let ro_names: HashSet<String> = list_ro["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(ro_names.contains("list_workspaces"));
    assert!(ro_names.contains("list_agents"));
    assert!(ro_names.contains("list_providers"));
    assert!(ro_names.contains("list_hosts"));
    for forbidden in [
        "create_workspace",
        "create_agent",
        "create_schedule",
        "list_schedules",
        "inspect_schedule",
        "schedule_logs",
        "schedules_list",
        "schedules_inspect",
        "schedules_logs",
        "schedules_create",
        "change_requests_list",
        "change_requests_get",
        "orchestration_spawn_agent",
    ] {
        assert!(
            !ro_names.contains(forbidden),
            "read-only tools/list leaked '{forbidden}'"
        );
        let denied_call = call_mcp(
            ro_token.clone(),
            30,
            "tools/call",
            json!({ "name": forbidden, "arguments": {} }),
        )
        .await;
        assert!(
            denied_call.get("error").is_some(),
            "read-only tools/call for '{forbidden}' must be rejected: {denied_call}"
        );
    }

    let ro_denied = call_mcp(
        ro_token.clone(),
        3,
        "tools/call",
        json!({
            "name": "create_workspace",
            "arguments": { "isolation": "local", "path": ws_dir.path().to_string_lossy() }
        }),
    )
    .await;
    assert!(ro_denied.get("error").is_some(), "expected JSON-RPC error: {ro_denied}");

    // 3. Real live execution: list_hosts & list_providers & list_models & inspect_provider.
    let hosts_res = call_mcp(
        full_token.clone(),
        4,
        "tools/call",
        json!({ "name": "list_hosts", "arguments": {} }),
    )
    .await;
    assert_eq!(hosts_res["result"]["isError"], false, "{hosts_res}");
    assert!(
        hosts_res["result"]["structuredContent"]["self"]["serverId"].is_string(),
        "{hosts_res}"
    );

    let providers_res = call_mcp(
        full_token.clone(),
        5,
        "tools/call",
        json!({ "name": "list_providers", "arguments": {} }),
    )
    .await;
    assert_eq!(providers_res["result"]["isError"], false, "{providers_res}");
    let provs = providers_res["result"]["structuredContent"]["providers"]
        .as_array()
        .unwrap();
    assert!(provs.iter().any(|p| p["id"] == "mock"), "{providers_res}");

    let models_res = call_mcp(
        full_token.clone(),
        6,
        "tools/call",
        json!({ "name": "list_models", "arguments": { "provider": "mock" } }),
    )
    .await;
    assert_eq!(models_res["result"]["isError"], false, "{models_res}");
    assert_eq!(models_res["result"]["structuredContent"]["provider"], "mock");

    // 4. Real workspace lifecycle: create_workspace -> list_workspaces -> inspect_workspace -> rename -> update.
    let ws_create = call_mcp(
        full_token.clone(),
        7,
        "tools/call",
        json!({
            "name": "create_workspace",
            "arguments": {
                "isolation": "local",
                "path": ws_dir.path().to_string_lossy(),
                "title": "MCP Live WS"
            }
        }),
    )
    .await;
    assert_eq!(ws_create["result"]["isError"], false, "{ws_create}");
    let ws_id = ws_create["result"]["structuredContent"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let ws_list = call_mcp(
        ro_token.clone(),
        8,
        "tools/call",
        json!({ "name": "list_workspaces", "arguments": { "query": "MCP Live" } }),
    )
    .await;
    assert_eq!(ws_list["result"]["isError"], false, "{ws_list}");
    assert_eq!(ws_list["result"]["structuredContent"]["totalCount"], 1);
    assert_eq!(
        ws_list["result"]["structuredContent"]["workspaces"][0]["workspaceId"],
        ws_id
    );

    let ws_rename = call_mcp(
        full_token.clone(),
        9,
        "tools/call",
        json!({
            "name": "rename_workspace",
            "arguments": { "workspaceId": ws_id, "title": "Renamed Live WS" }
        }),
    )
    .await;
    assert_eq!(ws_rename["result"]["isError"], false, "{ws_rename}");
    assert_eq!(
        ws_rename["result"]["structuredContent"]["title"],
        "Renamed Live WS"
    );

    // 5. Real agent lifecycle: create_agent -> list_agents -> get_agent_status -> send_agent_prompt -> cancel -> archive.
    let ag_create = call_mcp(
        full_token.clone(),
        10,
        "tools/call",
        json!({
            "name": "create_agent",
            "arguments": {
                "title": "Live MCP Agent",
                "provider": "mock/e2e-fast-stream",
                "workspaceId": ws_id,
                "initialPrompt": "hello from external mcp"
            }
        }),
    )
    .await;
    assert_eq!(ag_create["result"]["isError"], false, "{ag_create}");
    let agent_id = ag_create["result"]["structuredContent"]["agentId"]
        .as_str()
        .unwrap()
        .to_owned();

    let ag_list = call_mcp(
        ro_token.clone(),
        11,
        "tools/call",
        json!({ "name": "list_agents", "arguments": { "workspaceId": ws_id } }),
    )
    .await;
    assert_eq!(ag_list["result"]["isError"], false, "{ag_list}");
    assert!(
        ag_list["result"]["structuredContent"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == agent_id)
    );

    let ag_status = call_mcp(
        ro_token.clone(),
        12,
        "tools/call",
        json!({ "name": "get_agent_status", "arguments": { "agentId": &agent_id[..8] } }),
    )
    .await;
    assert_eq!(ag_status["result"]["isError"], false, "{ag_status}");
    assert_eq!(
        ag_status["result"]["structuredContent"]["snapshot"]["id"],
        agent_id
    );

    let ag_prompt = call_mcp(
        full_token.clone(),
        13,
        "tools/call",
        json!({
            "name": "send_agent_prompt",
            "arguments": { "agentId": agent_id, "prompt": "follow-up" }
        }),
    )
    .await;
    assert_eq!(ag_prompt["result"]["isError"], false, "{ag_prompt}");

    let ag_archive = call_mcp(
        full_token.clone(),
        14,
        "tools/call",
        json!({ "name": "archive_agent", "arguments": { "agentId": agent_id } }),
    )
    .await;
    assert_eq!(ag_archive["result"]["isError"], false, "{ag_archive}");

    // 6. Real schedule lifecycle: create_schedule (with expiresIn) -> list_schedules -> update_schedule -> pause -> delete.
    let sch_create = call_mcp(
        full_token.clone(),
        15,
        "tools/call",
        json!({
            "name": "create_schedule",
            "arguments": {
                "name": "Live Cron",
                "cron": "0 4 * * *",
                "prompt": "daily check",
                "provider": "mock",
                "cwd": ws_dir.path().to_string_lossy(),
                "expiresIn": "2h"
            }
        }),
    )
    .await;
    assert_eq!(sch_create["result"]["isError"], false, "{sch_create}");
    assert!(
        sch_create["result"]["structuredContent"]["expiresAt"].is_string(),
        "expiresIn should populate expiresAt: {sch_create}"
    );
    let sch_id = sch_create["result"]["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sch_update = call_mcp(
        full_token.clone(),
        160,
        "tools/call",
        json!({
            "name": "update_schedule",
            "arguments": {
                "id": sch_id,
                "provider": "mock/e2e-fast-stream",
                "mode": "plan",
                "clearExpires": true
            }
        }),
    )
    .await;
    assert_eq!(sch_update["result"]["isError"], false, "{sch_update}");
    assert_eq!(
        sch_update["result"]["structuredContent"]["target"]["model"],
        "e2e-fast-stream"
    );
    assert_eq!(
        sch_update["result"]["structuredContent"]["target"]["modeId"],
        "plan"
    );
    assert!(
        sch_update["result"]["structuredContent"]["expiresAt"].is_null(),
        "clearExpires should clear expiresAt: {sch_update}"
    );

    let sch_list = call_mcp(
        full_token.clone(),
        16,
        "tools/call",
        json!({ "name": "list_schedules", "arguments": {} }),
    )
    .await;
    assert_eq!(sch_list["result"]["isError"], false, "{sch_list}");
    assert!(
        sch_list["result"]["structuredContent"]["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == sch_id)
    );

    let sch_pause = call_mcp(
        full_token.clone(),
        17,
        "tools/call",
        json!({ "name": "pause_schedule", "arguments": { "id": sch_id } }),
    )
    .await;
    assert_eq!(sch_pause["result"]["isError"], false, "{sch_pause}");

    let sch_del = call_mcp(
        full_token.clone(),
        18,
        "tools/call",
        json!({ "name": "delete_schedule", "arguments": { "id": sch_id } }),
    )
    .await;
    assert_eq!(sch_del["result"]["isError"], false, "{sch_del}");

    // 7. Archive workspace cleanly.
    let ws_arch = call_mcp(
        full_token,
        19,
        "tools/call",
        json!({ "name": "archive_workspace", "arguments": { "workspaceId": ws_id } }),
    )
    .await;
    assert_eq!(ws_arch["result"]["isError"], false, "{ws_arch}");

    server.shutdown().await;
}

async fn start_real_daemon_with_id(
    tmp: &TempDir,
    server_id: &str,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db_path = tmp.path().join("lyrel.db");
    let db = Arc::new(DaemonDatabase::open(&db_path).unwrap());
    let key = DaemonKeyPair::load_or_generate(tmp.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        tmp.path().to_path_buf(),
        server_id.to_owned(),
        key,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    let state = Arc::new(
        SharedDaemonState::initialize(
            Arc::clone(&db),
            access,
            active_sessions,
            delivery,
            tmp.path().to_path_buf(),
        )
        .unwrap(),
    );
    let cfg = HttpServerConfig {
        server_id: server_id.to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), cfg)
        .await
        .unwrap();
    (server, state)
}

#[tokio::test]
async fn remote_server_id_routes_over_connected_hosts_and_enforces_caller_permissions() {
    let tmp_a = TempDir::new().unwrap();
    let tmp_b = TempDir::new().unwrap();
    let (server_a, state_a) = start_real_daemon_with_id(&tmp_a, "srv_mcp_remote_a").await;
    let (server_b, state_b) = start_real_daemon_with_id(&tmp_b, "srv_mcp_remote_b").await;
    let addr_a = server_a.local_addr();
    let addr_b = server_b.local_addr();

    // Enable external MCP bearer auth on BOTH daemons (no custom/fake tool executors).
    let (mut ws_a, _) = connect_ws(addr_a).await;
    let (mut ws_b, _) = connect_ws(addr_b).await;
    for (ws, rid) in [(&mut ws_a, "cfg-a"), (&mut ws_b, "cfg-b")] {
        send_session_msg(
            ws,
            json!({
                "type": "mcp_server.configure.request",
                "requestId": rid,
                "enabled": true,
                "auth": { "bearerTokens": true, "oauth": false }
            }),
        )
        .await;
        let _ = recv_for_request_id(ws, rid).await;
    }

    // Create a real local workspace ONLY on daemon B so we prove remote routing reaches B.
    let remote_ws_dir = TempDir::new().unwrap();
    let full_perms = vec![
        DaemonPermission::AccessManage,
        DaemonPermission::DaemonRead,
        DaemonPermission::WorkspaceRead,
        DaemonPermission::WorkspaceWrite,
        DaemonPermission::WorkspaceManage,
        DaemonPermission::AutomationManage,
    ];
    let (_cred_b, full_b) = state_b
        .mcp_server
        .create_token("B Full", full_perms.clone(), None, &full_perms)
        .unwrap();
    let create_b_ws = raw_http_request(
        addr_b,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {full_b}")),
        ],
        &serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "create_workspace",
                "arguments": {
                    "isolation": "local",
                    "path": remote_ws_dir.path().to_string_lossy(),
                    "title": "Only On Daemon B"
                }
            }
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(create_b_ws.status, 200);
    let create_b_json: Value = serde_json::from_str(&create_b_ws.body).unwrap();
    assert_eq!(create_b_json["result"]["isError"], false, "{create_b_json}");
    let remote_ws_id = create_b_json["result"]["structuredContent"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Connect daemon A -> daemon B via hosts.add.request and wait until status == "online".
    send_session_msg(
        &mut ws_a,
        json!({
            "type": "hosts.add.request",
            "requestId": "add-remote-b",
            "input": {
                "connection": format!("ws://{addr_b}/ws"),
                "label": "Remote B"
            }
        }),
    )
    .await;
    let added = recv_for_request_id(&mut ws_a, "add-remote-b").await;
    let reg_id = added["message"]["payload"]["host"]["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut poll_seq = 0u64;
    loop {
        poll_seq += 1;
        let rid = format!("hosts-poll-{poll_seq}");
        send_session_msg(&mut ws_a, json!({ "type": "hosts.list.request", "requestId": rid })).await;
        let resp = recv_for_request_id(&mut ws_a, &rid).await;
        let online = resp["message"]["payload"]["directory"]["hosts"]
            .as_array()
            .and_then(|arr| arr.iter().find(|h| h["registrationId"] == reg_id))
            .is_some_and(|h| h["status"] == "online");
        if online {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for daemon_a -> daemon_b connected host link to come online: {resp}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // Mint a read-only token and a full-permission token on daemon A.
    let (_cred_ro_a, ro_a) = state_a
        .mcp_server
        .create_token(
            "A ReadOnly",
            vec![DaemonPermission::DaemonRead, DaemonPermission::WorkspaceRead],
            None,
            &full_perms,
        )
        .unwrap();
    let (_cred_full_a, full_a) = state_a
        .mcp_server
        .create_token("A Full", full_perms.clone(), None, &full_perms)
        .unwrap();

    let call_a = |token: String, id: i64, method: &'static str, params: Value| async move {
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .unwrap();
        let resp = raw_http_request(
            addr_a,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &format!("Bearer {token}")),
            ],
            &body,
        )
        .await;
        assert_eq!(resp.status, 200, "MCP HTTP failed: {}", resp.body);
        serde_json::from_str::<Value>(&resp.body).unwrap()
    };

    // Calling list_workspaces on daemon A WITHOUT serverId returns 0 workspaces.
    let local_list = call_a(
        ro_a.clone(),
        10,
        "tools/call",
        json!({ "name": "list_workspaces", "arguments": {} }),
    )
    .await;
    assert_eq!(local_list["result"]["isError"], false, "{local_list}");
    assert_eq!(local_list["result"]["structuredContent"]["totalCount"], 0);

    // Calling list_workspaces on daemon A WITH serverId=srv_mcp_remote_b returns B's workspace!
    let remote_list = call_a(
        ro_a.clone(),
        11,
        "tools/call",
        json!({
            "name": "list_workspaces",
            "arguments": { "serverId": "srv_mcp_remote_b" }
        }),
    )
    .await;
    assert_eq!(remote_list["result"]["isError"], false, "{remote_list}");
    assert_eq!(remote_list["result"]["structuredContent"]["totalCount"], 1);
    assert_eq!(
        remote_list["result"]["structuredContent"]["workspaces"][0]["workspaceId"],
        remote_ws_id
    );
    assert_eq!(
        remote_list["result"]["structuredContent"]["workspaces"][0]["title"],
        "Only On Daemon B"
    );

    // Read-only token on A CANNOT invoke privileged tools targeting daemon B (create_workspace / create_schedule).
    for (id, tool_name, args) in [
        (
            12,
            "create_workspace",
            json!({
                "serverId": "srv_mcp_remote_b",
                "isolation": "local",
                "path": remote_ws_dir.path().to_string_lossy(),
                "title": "Should Be Denied"
            }),
        ),
        (
            13,
            "create_schedule",
            json!({
                "serverId": "srv_mcp_remote_b",
                "prompt": "denied",
                "cron": "0 9 * * *",
                "provider": "mock"
            }),
        ),
    ] {
        let denied = call_a(
            ro_a.clone(),
            id,
            "tools/call",
            json!({ "name": tool_name, "arguments": args }),
        )
        .await;
        assert!(
            denied.get("error").is_some(),
            "read-only token on A must NOT execute '{tool_name}' on remote B: {denied}"
        );
    }

    // Even a full-permission token can mutate on remote B cleanly via serverId!
    let remote_rename = call_a(
        full_a,
        14,
        "tools/call",
        json!({
            "name": "rename_workspace",
            "arguments": {
                "serverId": "srv_mcp_remote_b",
                "workspaceId": remote_ws_id,
                "title": "Renamed Remotely From A"
            }
        }),
    )
    .await;
    assert_eq!(remote_rename["result"]["isError"], false, "{remote_rename}");
    let verified_b = state_b.workspaces.get(&remote_ws_id).unwrap().unwrap();
    assert_eq!(verified_b.title.as_deref(), Some("Renamed Remotely From A"));

    state_a.daemon_shutdown.cancel();
    state_b.daemon_shutdown.cancel();
    server_a.shutdown().await;
    server_b.shutdown().await;
}

#[tokio::test]
async fn external_mcp_archive_workspace_stops_running_script_and_removes_worktree_directory() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();

    // Initialize a clean git repository containing a long-running service script in lyrel.json.
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(repo_dir.path())
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test User"]);

    #[cfg(windows)]
    let script_cmd = "powershell -NoProfile -Command \"Start-Sleep -Seconds 30\"";
    #[cfg(not(windows))]
    let script_cmd = "sleep 30";

    std::fs::write(
        repo_dir.path().join("lyrel.json"),
        serde_json::to_string_pretty(&json!({
            "scripts": {
                "dev": {
                    "type": "service",
                    "command": script_cmd
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    run_git(&["add", "lyrel.json"]);
    run_git(&["commit", "-m", "initial commit with service script"]);

    let (server, state) = start_real_daemon_with_id(&tmp, "srv_mcp_arch").await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;

    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-arch",
            "enabled": true,
            "auth": { "bearerTokens": true, "oauth": false }
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "cfg-arch").await;

    let full_perms = vec![
        DaemonPermission::AccessManage,
        DaemonPermission::DaemonRead,
        DaemonPermission::WorkspaceRead,
        DaemonPermission::WorkspaceWrite,
        DaemonPermission::WorkspaceManage,
    ];
    let (_cred_arch, full_token) = state
        .mcp_server
        .create_token("Archive Full", full_perms.clone(), None, &full_perms)
        .unwrap();

    let call_mcp = |id: i64, name: &'static str, arguments: Value| {
        let tok = full_token.clone();
        async move {
            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .unwrap();
            let resp = raw_http_request(
                addr,
                "POST",
                "/mcp",
                &[
                    ("Content-Type", "application/json"),
                    ("Authorization", &format!("Bearer {tok}")),
                ],
                &body,
            )
            .await;
            assert_eq!(resp.status, 200, "MCP HTTP failed: {}", resp.body);
            serde_json::from_str::<Value>(&resp.body).unwrap()
        }
    };

    // 1. Create a worktree workspace via external /mcp.
    let ws_create = call_mcp(
        1,
        "create_workspace",
        json!({
            "isolation": "worktree",
            "path": repo_dir.path().to_string_lossy(),
            "mode": "branch-off",
            "title": "Worktree Script Archive"
        }),
    )
    .await;
    assert_eq!(ws_create["result"]["isError"], false, "{ws_create}");
    let ws_id = ws_create["result"]["structuredContent"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ws_cwd = std::path::PathBuf::from(
        ws_create["result"]["structuredContent"]["cwd"]
            .as_str()
            .unwrap(),
    );
    assert!(ws_cwd.exists(), "worktree directory must exist before archive");

    // 2. Start the running service script inside that worktree workspace via external /mcp.
    let script_start = call_mcp(
        2,
        "start_workspace_script",
        json!({ "workspaceId": ws_id, "scriptName": "dev" }),
    )
    .await;
    assert_eq!(script_start["result"]["isError"], false, "{script_start}");
    assert!(
        !state.managed_processes.list().is_empty(),
        "expected managed process entry for running workspace script"
    );

    // 3. Archive the workspace via external /mcp WITHOUT manually stopping the script first.
    let ws_arch = call_mcp(
        3,
        "archive_workspace",
        json!({ "workspaceId": ws_id }),
    )
    .await;
    assert_eq!(ws_arch["result"]["isError"], false, "{ws_arch}");
    assert_eq!(
        ws_arch["result"]["structuredContent"]["removedDirectory"], true,
        "pre-archive cleanup must stop the running script so worktree directory removal succeeds: {ws_arch}"
    );
    assert!(
        !ws_cwd.exists(),
        "worktree directory must be removed after MCP archive_workspace"
    );
    assert!(
        state.managed_processes.list().is_empty(),
        "zero orphaned managed processes should remain after MCP archive_workspace"
    );

    state.daemon_shutdown.cancel();
    server.shutdown().await;
}

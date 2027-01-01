//! Offline black-box integration tests for Slice 5 Ticket 05:
//! - Full OAuth 2.1 + PKCE (`S256`) flow: discovery metadata, stateless HMAC `POST /oauth/register`
//!   (RFC 8252 loopback port ignored on match), `GET /oauth/authorize` (permits `Origin`),
//!   waiting page (`ddd-ddd`, 2s refresh, strict HTML escaping on `client_name`), WS
//!   `mcp_server.approvals.decide.request`, `303` redirect (`?code=&state=&iss=`), `POST /oauth/token`
//!   (no refresh token, `Cache-Control: no-store`, `Pragma: no-cache`), and calling `/mcp` with the
//!   issued `pmcp_` OAuth token (`auth_kind == "oauth"`, `redirect_host` recorded, works with
//!   `bearerTokens: false, oauth: true`, `401` carries `WWW-Authenticate` with `resource_metadata`).
//! - Corrupt `mcp_server_oauth_keys` row -> ALL metadata/register/authorize/pending/code/token
//!   routes return `503 SigningKeyError` WITHOUT overwriting the corrupt DB row, while previously
//!   issued `pmcp_` OAuth tokens continue working on `/mcp`.
//! - Unknown `Host` / `X-Forwarded-Host` on main port -> `421 Misdirected Request` with custom
//!   `publicUrl` hint; configured `publicUrl` accepted; tunnel listener always responds with active
//!   tunnel public URL.
//! - Pending approval queue cap (`20`, 21st request renders approval-code form), dedupe, TTL (`3min`),
//!   auth code TTL (`60s`), cap (`100` evicting oldest), and single-use deletion on wrong verifier.
//! - Pre-authorized approval codes (`XXXXX-XXXXX`, Crockford base32 without `I/L/O/U`), normalization
//!   (`I/L->1`, `O->0`, spaces/hyphens), TTL (`10min`), cap (`10`), one-time atomic redemption.
//! - Privilege escalation checks (`access.manage` + subset grant), strict redirect URI & PKCE rules,
//!   feature flag `mcpServerOAuth == true`, and zero secret leakage in error responses.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::mcp_oauth::{
    APPROVAL_CODE_TTL_MS, AUTHORIZATION_CODE_TTL_MS, FORM_BODY_LIMIT, MAX_APPROVAL_CODES,
    MAX_OUTSTANDING_CODES, MAX_PENDING_APPROVALS, PENDING_APPROVAL_TTL_MS, normalize_approval_code,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::tunnels::{
    BoxFuture, TunnelError, TunnelManager, TunnelProvider, TunnelSession, TunnelUpdate,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::mcp_server::McpServerApprovalDecision;
use lyrel_protocol::session::tunnels::{
    TunnelExposureTarget, TunnelProviderAvailability, TunnelProviderInfo, TunnelStability,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct FakeTunnelProvider {
    id: String,
    url: String,
}

impl TunnelProvider for FakeTunnelProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn static_info(&self) -> TunnelProviderInfo {
        TunnelProviderInfo {
            id: self.id.clone(),
            plugin_id: format!("{}-plugin", self.id),
            label: "Fake OAuth Tunnel".to_owned(),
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
        _target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>> {
        let url = self.url.clone();
        Box::pin(async move {
            let _ = events.send(TunnelUpdate::Ready {
                url,
                stability: TunnelStability::Ephemeral,
                detail: None,
            });
            let close_token = tokio_util::sync::CancellationToken::new();
            let done = Arc::new(Notify::new());
            let finished = Arc::new(AtomicBool::new(false));
            let ct = close_token.clone();
            let dn = Arc::clone(&done);
            let fin = Arc::clone(&finished);
            tokio::spawn(async move {
                ct.cancelled().await;
                fin.store(true, Ordering::Release);
                dn.notify_waiters();
            });
            Ok(TunnelSession::from_parts(close_token, done, finished))
        })
    }
}

async fn start_daemon(
    tmp: &TempDir,
    providers: Vec<Arc<dyn TunnelProvider>>,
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
        "srv_mcp_t05".to_owned(),
        key,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    let state = SharedDaemonState::initialize(
        Arc::clone(&db),
        access,
        active_sessions,
        delivery,
        tmp.path().to_path_buf(),
    )
    .unwrap();
    let state = if providers.is_empty() {
        Arc::new(state)
    } else {
        let ledger = Arc::new(ManagedProcessLedger::system(tmp.path()));
        let tunnels = Arc::new(TunnelManager::with_providers(ledger, providers));
        Arc::new(state.with_tunnels(tunnels))
    };
    let cfg = HttpServerConfig {
        server_id: "srv_mcp_t05".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: Some("daemon-http-secret".to_owned()),
        internal_token: Some("internal-secret".to_owned()),
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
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
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{}\r\n", addr.port()));
    }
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
            "clientId": "cli_mcp_t05",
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
        json!({ "type": "session", "message": msg })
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

async fn recv_for_request_id(ws: &mut WsStream, request_id: &str) -> Value {
    loop {
        let env = recv_ws_json(ws).await;
        if env
            .pointer("/message/payload/requestId")
            .and_then(Value::as_str)
            == Some(request_id)
        {
            return env;
        }
    }
}

fn make_pkce_pair(seed: &str) -> (String, String) {
    let verifier = format!("{seed:-<48}");
    assert!(verifier.len() >= 43 && verifier.len() <= 128);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge.len(), 43);
    (verifier, challenge)
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn is_ddd_ddd(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 7
        && bytes[3] == b'-'
        && bytes[0..3].iter().all(|b| b.is_ascii_digit())
        && bytes[4..7].iter().all(|b| b.is_ascii_digit())
}

async fn enable_oauth_only(ws: &mut WsStream) {
    send_session_msg(
        ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "enable-oauth",
            "enabled": true,
            "auth": {
                "bearerTokens": false,
                "oauth": true
            }
        }),
    )
    .await;
    let resp = recv_for_request_id(ws, "enable-oauth").await;
    assert_eq!(
        resp.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response")),
        "configure failed: {resp}"
    );
}

#[tokio::test]
async fn full_oauth_pkce_flow_metadata_register_authorize_approve_token_and_mcp_call() {
    let tmp = TempDir::new().unwrap();
    let (server, _state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let issuer = format!("http://127.0.0.1:{}", addr.port());
    let (mut ws, server_info) = connect_ws(addr).await;

    // Feature flag mcpServerOAuth MUST be true.
    assert_eq!(
        server_info.pointer("/message/payload/features/mcpServerOAuth"),
        Some(&json!(true))
    );

    // While disabled / oauth=false, all OAuth routes return JSON 404.
    for (method, path) in [
        ("GET", "/.well-known/oauth-protected-resource"),
        ("GET", "/.well-known/oauth-protected-resource/mcp"),
        ("GET", "/.well-known/oauth-authorization-server"),
        ("POST", "/oauth/register"),
        ("GET", "/oauth/authorize"),
        ("POST", "/oauth/token"),
    ] {
        let r = raw_http_request(addr, method, path, &[], b"{}").await;
        assert_eq!(r.status, 404, "{method} {path} should be 404 when disabled");
        assert!(
            r.header("content-type")
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("application/json")
        );
    }

    enable_oauth_only(&mut ws).await;

    // Unauthenticated /mcp returns 401 with WWW-Authenticate pointing to protected resource metadata.
    let unauth = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(unauth.status, 401);
    let www = unauth.header("www-authenticate").unwrap_or("");
    assert!(
        www.contains(&format!(
            "resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\""
        )),
        "missing resource_metadata in WWW-Authenticate: {www}"
    );

    // 1. Discovery metadata
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let r = raw_http_request(addr, "GET", path, &[], b"").await;
        assert_eq!(r.status, 200, "metadata {path}");
        let j: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(j["resource"], format!("{issuer}/mcp"));
        assert_eq!(j["authorization_servers"], json!([issuer]));
        assert_eq!(j["bearer_methods_supported"], json!(["header"]));
        assert_eq!(j["resource_name"], "Lyrel");
    }

    let as_meta = raw_http_request(
        addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[],
        b"",
    )
    .await;
    assert_eq!(as_meta.status, 200);
    let as_json: Value = serde_json::from_str(&as_meta.body).unwrap();
    assert_eq!(as_json["issuer"], issuer);
    assert_eq!(
        as_json["authorization_endpoint"],
        format!("{issuer}/oauth/authorize")
    );
    assert_eq!(as_json["token_endpoint"], format!("{issuer}/oauth/token"));
    assert_eq!(
        as_json["registration_endpoint"],
        format!("{issuer}/oauth/register")
    );
    assert_eq!(as_json["response_types_supported"], json!(["code"]));
    assert_eq!(
        as_json["grant_types_supported"],
        json!(["authorization_code"])
    );
    assert_eq!(as_json["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(
        as_json["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    assert_eq!(
        as_json["authorization_response_iss_parameter_supported"],
        true
    );

    // 2. Dynamic client registration (client_name with HTML special chars to verify XSS escaping).
    let xss_name = "Test <script>alert(1)</script> & \"Co\"";
    let reg_body = json!({
        "client_name": xss_name,
        "redirect_uris": ["http://127.0.0.1:41000/cb"]
    })
    .to_string();
    let reg_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/register",
        &[
            ("Content-Type", "application/json"),
            ("Origin", "https://browser.example"),
        ],
        reg_body.as_bytes(),
    )
    .await;
    assert_eq!(reg_resp.status, 201, "register failed: {}", reg_resp.body);
    let reg_json: Value = serde_json::from_str(&reg_resp.body).unwrap();
    let client_id = reg_json["client_id"].as_str().unwrap().to_owned();
    assert_eq!(reg_json["client_name"], xss_name);
    assert_eq!(reg_json["token_endpoint_auth_method"], "none");
    assert_eq!(reg_json["grant_types"], json!(["authorization_code"]));
    assert_eq!(reg_json["response_types"], json!(["code"]));

    // 3. Subscribe to access list updates.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.access.list.request",
            "requestId": "obs-access",
            "observe": true
        }),
    )
    .await;
    let _ = recv_for_request_id(&mut ws, "obs-access").await;

    // 4. GET /oauth/authorize with a DIFFERENT loopback port (RFC 8252 §7.3) and Origin header!
    let (verifier, challenge) = make_pkce_pair("full_flow_verifier_seed");
    let auth_redirect_uri = "http://127.0.0.1:52345/cb";
    let auth_query = form_encode(&[
        ("client_id", &client_id),
        ("redirect_uri", auth_redirect_uri),
        ("response_type", "code"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", "xyz-state-123"),
    ]);
    let auth_resp = raw_http_request(
        addr,
        "GET",
        &format!("/oauth/authorize?{auth_query}"),
        &[("Origin", "https://browser.example")],
        b"",
    )
    .await;
    assert_eq!(
        auth_resp.status, 303,
        "authorize should 303 redirect to pending page: {} {}",
        auth_resp.status, auth_resp.body
    );
    let pending_path = auth_resp
        .header("location")
        .expect("Location header")
        .to_owned();
    assert!(
        pending_path.starts_with("/oauth/authorize/pending/"),
        "unexpected pending location: {pending_path}"
    );

    // Access list now contains the pending approval with `ddd-ddd` verification code.
    let access_evt = loop {
        let env = recv_ws_json(&mut ws).await;
        if env.pointer("/message/type").and_then(Value::as_str) == Some("mcp_server.access.changed")
        {
            break env;
        }
    };
    let approval = &access_evt.pointer("/message/payload/approvals/0").unwrap();
    let approval_id = approval["id"].as_str().unwrap().to_owned();
    let verification_code = approval["verificationCode"].as_str().unwrap().to_owned();
    assert!(is_ddd_ddd(&verification_code), "got {verification_code}");
    assert_eq!(approval["clientName"], xss_name);
    assert_eq!(approval["redirectHost"], "127.0.0.1");

    // 5. Waiting page shows escaped client_name, ddd-ddd code, and 2s auto-refresh.
    let wait_resp = raw_http_request(
        addr,
        "GET",
        &pending_path,
        &[("Origin", "https://browser.example")],
        b"",
    )
    .await;
    assert_eq!(wait_resp.status, 200);
    assert!(
        wait_resp
            .body
            .contains("<meta http-equiv=\"refresh\" content=\"2\">")
    );
    assert!(wait_resp.body.contains(&verification_code));
    assert!(!wait_resp.body.contains("<script>alert(1)</script>"));
    assert!(
        wait_resp
            .body
            .contains("&lt;script&gt;alert(1)&lt;/script&gt;")
    );

    // 6. Approve via WS RPC.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.approvals.decide.request",
            "requestId": "decide-1",
            "approvalId": approval_id,
            "decision": "approve",
            "permissions": ["daemon.read", "workspace.read"]
        }),
    )
    .await;
    let decide_resp = recv_for_request_id(&mut ws, "decide-1").await;
    assert_eq!(
        decide_resp.pointer("/message/type"),
        Some(&json!("mcp_server.approvals.decide.response")),
        "decide failed: {decide_resp}"
    );

    // 7. Poll pending page -> 303 redirect to redirect_uri with ?code=&state=&iss=.
    let approved_resp = raw_http_request(addr, "GET", &pending_path, &[], b"").await;
    assert_eq!(approved_resp.status, 303);
    let callback_loc = approved_resp.header("location").expect("callback Location");
    let cb_url = url::Url::parse(callback_loc).unwrap();
    assert_eq!(cb_url.scheme(), "http");
    assert_eq!(cb_url.host_str(), Some("127.0.0.1"));
    assert_eq!(cb_url.port(), Some(52345));
    assert_eq!(cb_url.path(), "/cb");
    let qmap: std::collections::HashMap<String, String> =
        cb_url.query_pairs().into_owned().collect();
    assert_eq!(qmap.get("state").map(String::as_str), Some("xyz-state-123"));
    assert_eq!(qmap.get("iss").map(String::as_str), Some(issuer.as_str()));
    let auth_code = qmap.get("code").expect("code param").to_owned();

    // 8. Exchange code at POST /oauth/token.
    let token_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &auth_code),
        ("redirect_uri", auth_redirect_uri),
        ("client_id", &client_id),
        ("code_verifier", &verifier),
    ]);
    let token_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        token_body.as_bytes(),
    )
    .await;
    assert_eq!(
        token_resp.status, 200,
        "token exchange failed: {}",
        token_resp.body
    );
    assert_eq!(token_resp.header("cache-control"), Some("no-store"));
    assert_eq!(token_resp.header("pragma"), Some("no-cache"));
    let tok_json: Value = serde_json::from_str(&token_resp.body).unwrap();
    let access_token = tok_json["access_token"].as_str().unwrap().to_owned();
    assert!(access_token.starts_with("pmcp_"));
    assert_eq!(tok_json["token_type"], "Bearer");
    assert!(tok_json.get("refresh_token").is_none());
    assert!(tok_json.get("expires_in").is_none());

    // 9. Call /mcp with the minted OAuth token (works even with bearerTokens: false, oauth: true).
    let mcp_ok = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {access_token}")),
        ],
        br#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#,
    )
    .await;
    assert_eq!(mcp_ok.status, 200);

    // Verify stored credential records auth_kind == "oauth" and redirect_host == "127.0.0.1".
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.access.list.request",
            "requestId": "list-after"
        }),
    )
    .await;
    let list_after = recv_for_request_id(&mut ws, "list-after").await;
    let cred = list_after
        .pointer("/message/payload/credentials/0")
        .expect("oauth credential listed");
    assert_eq!(cred["authKind"], "oauth");
    assert_eq!(cred["redirectHost"], "127.0.0.1");
    assert_eq!(cred["label"], xss_name);
    assert!(
        list_after
            .pointer("/message/payload/approvals")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );

    server.shutdown().await;
}

async fn register_client(addr: SocketAddr, name: &str, redirect_uris: &[&str]) -> String {
    let body = json!({
        "client_name": name,
        "redirect_uris": redirect_uris,
    })
    .to_string();
    let resp = raw_http_request(
        addr,
        "POST",
        "/oauth/register",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(resp.status, 201, "register failed: {}", resp.body);
    serde_json::from_str::<Value>(&resp.body).unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn extract_hidden_req(html: &str) -> Option<String> {
    let marker = "name=\"req\" value=\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

async fn complete_oauth_via_approval(
    addr: SocketAddr,
    state: &SharedDaemonState,
    client_id: &str,
    redirect_uri: &str,
    seed: &str,
    perms: Vec<DaemonPermission>,
) -> (String, String, String) {
    let (verifier, challenge) = make_pkce_pair(seed);
    let auth_query = form_encode(&[
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", seed),
    ]);
    let auth_resp = raw_http_request(
        addr,
        "GET",
        &format!("/oauth/authorize?{auth_query}"),
        &[],
        b"",
    )
    .await;
    assert_eq!(
        auth_resp.status, 303,
        "authorize failed: {}",
        auth_resp.body
    );
    let pending_path = auth_resp.header("location").unwrap().to_owned();

    let pending_list = state.mcp_server.access_snapshot().unwrap().approvals;
    let latest = pending_list.last().expect("pending approval").clone();
    state
        .mcp_server
        .decide_approval(
            &latest.id,
            McpServerApprovalDecision::Approve,
            Some(perms),
            &[
                DaemonPermission::AccessManage,
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
            ],
        )
        .unwrap();

    let poll = raw_http_request(addr, "GET", &pending_path, &[], b"").await;
    assert_eq!(poll.status, 303);
    let cb = url::Url::parse(poll.header("location").unwrap()).unwrap();
    let code = cb
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    (code, verifier, pending_path)
}

#[tokio::test]
async fn corrupt_signing_key_returns_503_without_overwriting_and_existing_tokens_keep_working() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    // Issue a real OAuth pmcp_ token before corrupting the signing key.
    let client_id = register_client(addr, "PreCorrupt", &["http://127.0.0.1:42000/cb"]).await;
    let (code, verifier, _) = complete_oauth_via_approval(
        addr,
        &state,
        &client_id,
        "http://127.0.0.1:42000/cb",
        "pre_corrupt_seed",
        vec![DaemonPermission::DaemonRead],
    )
    .await;
    let tok_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", "http://127.0.0.1:42000/cb"),
        ("client_id", &client_id),
        ("code_verifier", &verifier),
    ]);
    let tok_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        tok_body.as_bytes(),
    )
    .await;
    assert_eq!(tok_resp.status, 200);
    let existing_token = serde_json::from_str::<Value>(&tok_resp.body).unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    for corrupt_value in [
        "not-valid-base64!!!",
        // Valid base64url, but only 16 bytes instead of 32 bytes.
        "AAAAAAAAAAAAAAAAAAAAAA",
    ] {
        let cv = corrupt_value.to_owned();
        state
            .database
            .write(move |tx| {
                tx.execute(
                    "UPDATE mcp_server_oauth_keys SET signing_key = ?1 WHERE id = 1",
                    [&cv],
                )?;
                Ok(())
            })
            .unwrap();

        for (method, path, ctype, body) in [
            (
                "GET",
                "/.well-known/oauth-protected-resource",
                "",
                b"" as &[u8],
            ),
            (
                "GET",
                "/.well-known/oauth-protected-resource/mcp",
                "",
                b"" as &[u8],
            ),
            (
                "GET",
                "/.well-known/oauth-authorization-server",
                "",
                b"" as &[u8],
            ),
            (
                "POST",
                "/oauth/register",
                "application/json",
                br#"{"client_name":"X","redirect_uris":["https://a.example/cb"]}"# as &[u8],
            ),
            ("GET", "/oauth/authorize?client_id=x", "", b"" as &[u8]),
            ("GET", "/oauth/authorize/pending/abc", "", b"" as &[u8]),
            ("GET", "/oauth/authorize/code", "", b"" as &[u8]),
            (
                "POST",
                "/oauth/authorize/code",
                "application/x-www-form-urlencoded",
                b"code=ABCDE-FGHIJ" as &[u8],
            ),
            (
                "POST",
                "/oauth/token",
                "application/x-www-form-urlencoded",
                b"grant_type=authorization_code" as &[u8],
            ),
        ] {
            let hdrs: Vec<(&str, &str)> = if ctype.is_empty() {
                vec![]
            } else {
                vec![("Content-Type", ctype)]
            };
            let r = raw_http_request(addr, method, path, &hdrs, body).await;
            assert_eq!(
                r.status, 503,
                "expected 503 for {method} {path} ({corrupt_value})"
            );
            let j: Value = serde_json::from_str(&r.body).unwrap();
            assert_eq!(j["error"], "SigningKeyError", "{method} {path}");
            assert!(
                !r.body.contains(corrupt_value),
                "must not leak raw DB value"
            );
            assert!(!r.body.contains(&existing_token), "must not leak tokens");
        }

        // Corrupt row MUST NEVER be silently overwritten or deleted.
        let stored: String = state
            .database
            .read(|conn| {
                conn.query_row(
                    "SELECT signing_key FROM mcp_server_oauth_keys WHERE id = 1",
                    [],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(stored, corrupt_value);

        // Existing already-issued pmcp_ OAuth token MUST keep working on /mcp!
        let mcp_ok = raw_http_request(
            addr,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &format!("Bearer {existing_token}")),
            ],
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .await;
        assert_eq!(mcp_ok.status, 200);
    }

    server.shutdown().await;
}

#[tokio::test]
async fn host_validation_421_public_url_and_tunnel_listener_origin() {
    let tmp = TempDir::new().unwrap();
    let tunnel_url = "https://oauth-tunnel.trycloudflare.com";
    let provider = FakeTunnelProvider {
        id: "fake-oauth-tunnel".to_owned(),
        url: tunnel_url.to_owned(),
    };
    let (server, state) = start_daemon(&tmp, vec![Arc::new(provider)]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    // Unknown Host on main port -> 421 Misdirected Request (NOT 403!) with publicUrl hint.
    let bad_host = raw_http_request(
        addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[("Host", "unknown.example.com")],
        b"",
    )
    .await;
    assert_eq!(
        bad_host.status, 421,
        "got {} {}",
        bad_host.status, bad_host.body
    );
    assert!(bad_host.body.contains("publicUrl"));

    // X-Forwarded-Host takes precedence over Host.
    let bad_xfh = raw_http_request(
        addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[("X-Forwarded-Host", "evil.example.com")],
        b"",
    )
    .await;
    assert_eq!(bad_xfh.status, 421);
    assert!(bad_xfh.body.contains("publicUrl"));

    // Configure custom publicUrl + tunnel provider.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-pub-tunnel",
            "publicUrl": "https://mcp.example.com",
            "tunnelProviderId": "fake-oauth-tunnel"
        }),
    )
    .await;
    let cfg_resp = recv_for_request_id(&mut ws, "cfg-pub-tunnel").await;
    assert_eq!(
        cfg_resp.pointer("/message/type"),
        Some(&json!("mcp_server.configure.response")),
        "cfg failed: {cfg_resp}"
    );

    // Valid custom publicUrl accepted via X-Forwarded-Host + X-Forwarded-Proto: https.
    let pub_ok = raw_http_request(
        addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[
            ("X-Forwarded-Host", "mcp.example.com"),
            ("X-Forwarded-Proto", "https"),
        ],
        b"",
    )
    .await;
    assert_eq!(pub_ok.status, 200);
    let pub_json: Value = serde_json::from_str(&pub_ok.body).unwrap();
    assert_eq!(pub_json["issuer"], "https://mcp.example.com");

    // Scheme downgrade (http for https publicUrl) -> 421.
    let downgrade = raw_http_request(
        addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[
            ("X-Forwarded-Host", "mcp.example.com"),
            ("X-Forwarded-Proto", "http"),
        ],
        b"",
    )
    .await;
    assert_eq!(downgrade.status, 421);

    // Tunnel listener always responds with active tunnel public URL regardless of Host header.
    let eph_addr = state
        .mcp_server
        .ephemeral_listener_addr()
        .expect("ephemeral listener active");
    let tun_meta = raw_http_request(
        eph_addr,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[("Host", "rewritten.internal:9999")],
        b"",
    )
    .await;
    assert_eq!(tun_meta.status, 200);
    let tun_json: Value = serde_json::from_str(&tun_meta.body).unwrap();
    assert_eq!(tun_json["issuer"], tunnel_url);
    assert_eq!(
        tun_json["token_endpoint"],
        format!("{tunnel_url}/oauth/token")
    );

    // Tunnel listener /mcp 401 carries resource_metadata pointing at the tunnel URL.
    let tun_401 = raw_http_request(
        eph_addr,
        "POST",
        "/mcp",
        &[
            ("Host", "rewritten.internal:9999"),
            ("Content-Type", "application/json"),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    )
    .await;
    assert_eq!(tun_401.status, 401);
    let www = tun_401.header("www-authenticate").unwrap_or("");
    assert!(
        www.contains(&format!(
            "resource_metadata=\"{tunnel_url}/.well-known/oauth-protected-resource\""
        )),
        "got {www}"
    );

    // Tunnel listener still blocks /mcp/agents.
    let blocked = raw_http_request(eph_addr, "POST", "/mcp/agents", &[], b"{}").await;
    assert_eq!(blocked.status, 404);

    server.shutdown().await;
}

#[tokio::test]
async fn approval_queue_cap_20_dedupe_ttl_3min_deny_and_full_queue_code_fallback() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    let client_id = register_client(addr, "QueueClient", &["http://127.0.0.1:43000/cb"]).await;
    let mut first_pending = String::new();
    let mut first_challenge = String::new();

    for i in 0..MAX_PENDING_APPROVALS {
        let (_, challenge) = make_pkce_pair(&format!("queue_seed_{i}"));
        if i == 0 {
            first_challenge = challenge.clone();
        }
        let q = form_encode(&[
            ("client_id", &client_id),
            ("redirect_uri", "http://127.0.0.1:43000/cb"),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &format!("st-{i}")),
        ]);
        let r = raw_http_request(addr, "GET", &format!("/oauth/authorize?{q}"), &[], b"").await;
        assert_eq!(r.status, 303, "slot {i} should redirect");
        if i == 0 {
            first_pending = r.header("location").unwrap().to_owned();
        }
    }
    assert_eq!(
        state.mcp_server.access_snapshot().unwrap().approvals.len(),
        MAX_PENDING_APPROVALS
    );

    // Duplicate (client_id, code_challenge) is deduped and returns the SAME pending URL.
    let dup_q = form_encode(&[
        ("client_id", &client_id),
        ("redirect_uri", "http://127.0.0.1:43000/cb"),
        ("response_type", "code"),
        ("code_challenge", &first_challenge),
        ("code_challenge_method", "S256"),
    ]);
    let dup_r = raw_http_request(addr, "GET", &format!("/oauth/authorize?{dup_q}"), &[], b"").await;
    assert_eq!(dup_r.status, 303);
    assert_eq!(dup_r.header("location"), Some(first_pending.as_str()));

    // 21st distinct request renders the pre-authorized approval-code entry form!
    let (v21, ch21) = make_pkce_pair("queue_seed_overflow_21");
    let q21 = form_encode(&[
        ("client_id", &client_id),
        ("redirect_uri", "http://127.0.0.1:43000/cb"),
        ("response_type", "code"),
        ("code_challenge", &ch21),
        ("code_challenge_method", "S256"),
        ("state", "st-21"),
    ]);
    let r21 = raw_http_request(addr, "GET", &format!("/oauth/authorize?{q21}"), &[], b"").await;
    assert_eq!(r21.status, 200);
    assert!(r21.body.contains("action=\"/oauth/authorize/code\""));
    let hidden_req = extract_hidden_req(&r21.body).expect("hidden req token in full-queue form");

    // Redeem a pre-authorized approval code directly from the queue-full fallback form!
    let (approval_code, _) = state
        .mcp_server
        .create_approval_code(
            vec![DaemonPermission::DaemonRead],
            &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
        )
        .unwrap();
    let submit_body = form_encode(&[("req", &hidden_req), ("code", &approval_code)]);
    let submit_r = raw_http_request(
        addr,
        "POST",
        "/oauth/authorize/code",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        submit_body.as_bytes(),
    )
    .await;
    assert_eq!(
        submit_r.status, 303,
        "code submit failed: {}",
        submit_r.body
    );
    let cb = url::Url::parse(submit_r.header("location").unwrap()).unwrap();
    let auth_code = cb
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let tok_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &auth_code),
        ("redirect_uri", "http://127.0.0.1:43000/cb"),
        ("client_id", &client_id),
        ("code_verifier", &v21),
    ]);
    let tok_r = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        tok_body.as_bytes(),
    )
    .await;
    assert_eq!(tok_r.status, 200);

    // Deny one pending request -> 303 ?error=access_denied, then 410 Gone on next poll.
    let first_id = state.mcp_server.access_snapshot().unwrap().approvals[0]
        .id
        .clone();
    state
        .mcp_server
        .decide_approval(
            &first_id,
            McpServerApprovalDecision::Deny,
            None,
            &[DaemonPermission::AccessManage],
        )
        .unwrap();
    let deny_poll = raw_http_request(addr, "GET", &first_pending, &[], b"").await;
    assert_eq!(deny_poll.status, 303);
    assert!(
        deny_poll
            .header("location")
            .unwrap()
            .contains("error=access_denied")
    );
    let after_deny = raw_http_request(addr, "GET", &first_pending, &[], b"").await;
    assert_eq!(after_deny.status, 410);

    // Advance clock past 3min TTL -> remaining pending approvals expire and return 410 Gone.
    state
        .mcp_server
        .advance_oauth_clock_ms(PENDING_APPROVAL_TTL_MS);
    assert!(
        state
            .mcp_server
            .access_snapshot()
            .unwrap()
            .approvals
            .is_empty()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn auth_code_ttl_60s_cap_100_evicts_oldest_single_use_and_body_limit() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    let redirect_uri = "http://127.0.0.1:44000/cb";
    let client_id = register_client(addr, "CodeClient", &[redirect_uri]).await;

    // Single-use: wrong code_verifier deletes the code permanently.
    let (code_bad, verifier_good, _) = complete_oauth_via_approval(
        addr,
        &state,
        &client_id,
        redirect_uri,
        "single_use_seed",
        vec![DaemonPermission::DaemonRead],
    )
    .await;
    let (verifier_wrong, _) = make_pkce_pair("wrong_verifier_seed");
    let bad_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code_bad),
        ("redirect_uri", redirect_uri),
        ("client_id", &client_id),
        ("code_verifier", &verifier_wrong),
    ]);
    let bad_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        bad_body.as_bytes(),
    )
    .await;
    assert_eq!(bad_resp.status, 400);
    assert_eq!(bad_resp.header("cache-control"), Some("no-store"));
    assert_eq!(bad_resp.header("pragma"), Some("no-cache"));

    // Retry with the RIGHT verifier MUST still fail because the code was deleted on failure.
    let retry_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code_bad),
        ("redirect_uri", redirect_uri),
        ("client_id", &client_id),
        ("code_verifier", &verifier_good),
    ]);
    let retry_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        retry_body.as_bytes(),
    )
    .await;
    assert_eq!(retry_resp.status, 400);

    // TTL 60s expiry.
    let (code_exp, verifier_exp, _) = complete_oauth_via_approval(
        addr,
        &state,
        &client_id,
        redirect_uri,
        "expiry_seed",
        vec![DaemonPermission::DaemonRead],
    )
    .await;
    state
        .mcp_server
        .advance_oauth_clock_ms(AUTHORIZATION_CODE_TTL_MS);
    let exp_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code_exp),
        ("redirect_uri", redirect_uri),
        ("client_id", &client_id),
        ("code_verifier", &verifier_exp),
    ]);
    let exp_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        exp_body.as_bytes(),
    )
    .await;
    assert_eq!(exp_resp.status, 400);

    // Cap 100: oldest evicted when 101st auth code is issued.
    let mut issued = Vec::with_capacity(MAX_OUTSTANDING_CODES + 1);
    for i in 0..=MAX_OUTSTANDING_CODES {
        let (c, v, _) = complete_oauth_via_approval(
            addr,
            &state,
            &client_id,
            redirect_uri,
            &format!("cap_seed_{i}"),
            vec![DaemonPermission::DaemonRead],
        )
        .await;
        issued.push((c, v));
    }
    let (oldest_c, oldest_v) = &issued[0];
    let oldest_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        form_encode(&[
            ("grant_type", "authorization_code"),
            ("code", oldest_c),
            ("redirect_uri", redirect_uri),
            ("client_id", &client_id),
            ("code_verifier", oldest_v),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(oldest_resp.status, 400, "oldest auth code must be evicted");

    let (newest_c, newest_v) = issued.last().unwrap();
    let newest_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        form_encode(&[
            ("grant_type", "authorization_code"),
            ("code", newest_c),
            ("redirect_uri", redirect_uri),
            ("client_id", &client_id),
            ("code_verifier", newest_v),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(newest_resp.status, 200, "newest auth code must succeed");

    // 16 KiB body limit enforced on /oauth/token.
    let huge = vec![b'a'; FORM_BODY_LIMIT + 100];
    let big_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        &huge,
    )
    .await;
    assert_eq!(big_resp.status, 413);
    assert_eq!(big_resp.header("cache-control"), Some("no-store"));

    server.shutdown().await;
}

#[tokio::test]
async fn approval_codes_crockford_normalization_cap_10_ttl_10min_and_one_time_redemption() {
    // Normalization mapping check: lowercase, spaces, hyphens, I/L -> 1, O -> 0.
    assert_eq!(normalize_approval_code("ab i-l o 23"), "AB11023");

    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    let mut codes = Vec::new();
    for i in 0..MAX_APPROVAL_CODES {
        send_session_msg(
            &mut ws,
            json!({
                "type": "mcp_server.approval_codes.create.request",
                "requestId": format!("ac-gen-{i}"),
                "permissions": ["daemon.read"]
            }),
        )
        .await;
        let resp = recv_for_request_id(&mut ws, &format!("ac-gen-{i}")).await;
        assert_eq!(
            resp.pointer("/message/type"),
            Some(&json!("mcp_server.approval_codes.create.response"))
        );
        let code = resp
            .pointer("/message/payload/code")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        assert_eq!(code.len(), 11);
        assert_eq!(code.as_bytes()[5], b'-');
        for ch in code.chars() {
            assert!(
                !matches!(ch, 'I' | 'L' | 'O' | 'U'),
                "forbidden Crockford char in {code}"
            );
        }
        codes.push(code);
    }

    // 11th unconsumed approval code MUST fail.
    send_session_msg(
        &mut ws,
        json!({
            "type": "mcp_server.approval_codes.create.request",
            "requestId": "ac-overflow",
            "permissions": ["daemon.read"]
        }),
    )
    .await;
    let over = recv_for_request_id(&mut ws, "ac-overflow").await;
    assert_eq!(over.pointer("/message/type"), Some(&json!("rpc_error")));
    assert_eq!(
        over.pointer("/message/payload/code"),
        Some(&json!("approval_code_limit_reached"))
    );
    assert!(!over.to_string().contains(&codes[0]));

    // Redeem codes[0] with lowercase, extra spaces, and I/L/O substitutions where applicable.
    let redirect_uri = "http://127.0.0.1:45000/cb";
    let client_id = register_client(addr, "CodeRedeem", &[redirect_uri]).await;
    let (verifier, challenge) = make_pkce_pair("redeem_seed");
    let mangled_code = format!(
        "  {} {}  ",
        codes[0][..5]
            .to_ascii_lowercase()
            .replace('1', "l")
            .replace('0', "o"),
        codes[0][6..]
            .to_ascii_lowercase()
            .replace('1', "i")
            .replace('0', "O"),
    );
    let submit = form_encode(&[
        ("code", &mangled_code),
        ("client_id", &client_id),
        ("redirect_uri", redirect_uri),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", "s-redeem"),
    ]);
    let r1 = raw_http_request(
        addr,
        "POST",
        "/oauth/authorize/code",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        submit.as_bytes(),
    )
    .await;
    assert_eq!(r1.status, 303, "first redemption failed: {}", r1.body);
    let cb = url::Url::parse(r1.header("location").unwrap()).unwrap();
    let auth_code = cb
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();

    // Second redemption of the SAME approval code MUST fail (one-time use!).
    let r2 = raw_http_request(
        addr,
        "POST",
        "/oauth/authorize/code",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        submit.as_bytes(),
    )
    .await;
    assert_eq!(r2.status, 400);

    // Exchanging the issued auth code works.
    let tok = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        form_encode(&[
            ("grant_type", "authorization_code"),
            ("code", &auth_code),
            ("redirect_uri", redirect_uri),
            ("client_id", &client_id),
            ("code_verifier", &verifier),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(tok.status, 200);

    // Advance clock by 10min TTL -> remaining codes expire and cannot be redeemed.
    state
        .mcp_server
        .advance_oauth_clock_ms(APPROVAL_CODE_TTL_MS);
    let r_exp = raw_http_request(
        addr,
        "POST",
        "/oauth/authorize/code",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        form_encode(&[
            ("code", &codes[1]),
            ("client_id", &client_id),
            ("redirect_uri", redirect_uri),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(r_exp.status, 400);

    // After expiration, creating a fresh code succeeds again.
    let (fresh, _) = state
        .mcp_server
        .create_approval_code(
            vec![DaemonPermission::DaemonRead],
            &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
        )
        .unwrap();
    assert_eq!(fresh.len(), 11);

    server.shutdown().await;
}

#[tokio::test]
async fn privilege_escalation_redirect_uri_and_pkce_strict_validation() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    // 1. Register rejects insecure / malformed redirect URIs.
    for bad_uri in [
        "http://example.com/cb",
        "https://example.com/cb#frag",
        "https://user:pass@example.com/cb",
        "http://@127.0.0.1:4000/cb",
        "javascript:alert(1)",
    ] {
        let r = raw_http_request(
            addr,
            "POST",
            "/oauth/register",
            &[("Content-Type", "application/json")],
            json!({ "client_name": "Bad", "redirect_uris": [bad_uri] })
                .to_string()
                .as_bytes(),
        )
        .await;
        assert_eq!(r.status, 400, "should reject redirect_uri: {bad_uri}");
    }

    // 2. Register accepts https and loopback http variants.
    let https_cid = register_client(addr, "HttpsApp", &["https://app.example.com/cb"]).await;
    let loop_cid = register_client(addr, "LoopApp", &["http://127.0.0.1:4100/cb"]).await;
    let (_, valid_ch) = make_pkce_pair("valid_pkce_seed");

    // 3. Authorize enforces exact match on https (different port rejected) and mandatory S256 PKCE.
    for q in [
        form_encode(&[
            ("client_id", &https_cid),
            ("redirect_uri", "https://app.example.com:8443/cb"),
            ("response_type", "code"),
            ("code_challenge", &valid_ch),
            ("code_challenge_method", "S256"),
        ]),
        form_encode(&[
            ("client_id", &loop_cid),
            ("redirect_uri", "http://127.0.0.1:4100/cb"),
            ("response_type", "code"),
            ("code_challenge", &valid_ch),
            ("code_challenge_method", "plain"),
        ]),
        form_encode(&[
            ("client_id", &loop_cid),
            ("redirect_uri", "http://127.0.0.1:4100/cb"),
            ("response_type", "code"),
        ]),
        form_encode(&[
            ("client_id", &loop_cid),
            ("redirect_uri", "http://127.0.0.1:4100/cb"),
            ("response_type", "code"),
            ("code_challenge", "too-short"),
            ("code_challenge_method", "S256"),
        ]),
        form_encode(&[
            ("client_id", &format!("{loop_cid}x")),
            ("redirect_uri", "http://127.0.0.1:4100/cb"),
            ("response_type", "code"),
            ("code_challenge", &valid_ch),
            ("code_challenge_method", "S256"),
        ]),
        form_encode(&[
            ("client_id", &loop_cid),
            ("redirect_uri", "http://127.0.0.1:4100/cb"),
            ("response_type", "token"),
            ("code_challenge", &valid_ch),
            ("code_challenge_method", "S256"),
        ]),
    ] {
        let r = raw_http_request(addr, "GET", &format!("/oauth/authorize?{q}"), &[], b"").await;
        assert_eq!(r.status, 400, "authorize should reject query: {q}");
    }

    // 4. Privilege escalation checks for decide_approval & create_approval_code.
    let valid_q = form_encode(&[
        ("client_id", &loop_cid),
        ("redirect_uri", "http://127.0.0.1:4100/cb"),
        ("response_type", "code"),
        ("code_challenge", &valid_ch),
        ("code_challenge_method", "S256"),
    ]);
    let ok_auth = raw_http_request(
        addr,
        "GET",
        &format!("/oauth/authorize?{valid_q}"),
        &[],
        b"",
    )
    .await;
    assert_eq!(ok_auth.status, 303);
    let approval_id = state.mcp_server.access_snapshot().unwrap().approvals[0]
        .id
        .clone();

    // Missing access.manage -> permission_denied.
    assert_eq!(
        state
            .mcp_server
            .decide_approval(
                &approval_id,
                McpServerApprovalDecision::Approve,
                Some(vec![DaemonPermission::DaemonRead]),
                &[DaemonPermission::DaemonRead],
            )
            .unwrap_err()
            .code(),
        "permission_denied"
    );
    assert_eq!(
        state
            .mcp_server
            .create_approval_code(
                vec![DaemonPermission::DaemonRead],
                &[DaemonPermission::DaemonRead],
            )
            .unwrap_err()
            .code(),
        "permission_denied"
    );

    // Has access.manage but tries to grant permission caller does not hold -> permission_denied.
    assert_eq!(
        state
            .mcp_server
            .decide_approval(
                &approval_id,
                McpServerApprovalDecision::Approve,
                Some(vec![DaemonPermission::DaemonManage]),
                &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
            )
            .unwrap_err()
            .code(),
        "permission_denied"
    );
    assert_eq!(
        state
            .mcp_server
            .create_approval_code(
                vec![DaemonPermission::DaemonManage],
                &[DaemonPermission::AccessManage, DaemonPermission::DaemonRead],
            )
            .unwrap_err()
            .code(),
        "permission_denied"
    );

    // Pending approval must remain intact after failed permission check!
    assert_eq!(
        state.mcp_server.access_snapshot().unwrap().approvals.len(),
        1
    );

    server.shutdown().await;
}

#[tokio::test]
async fn oauth_token_executes_real_live_tools_with_projected_permissions() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_daemon(&tmp, vec![]).await;
    let addr = server.local_addr();
    let (mut ws, _) = connect_ws(addr).await;
    enable_oauth_only(&mut ws).await;

    let client_id = register_client(addr, "OAuthLiveClient", &["http://127.0.0.1:43000/cb"]).await;
    let (code, verifier, _) = complete_oauth_via_approval(
        addr,
        &state,
        &client_id,
        "http://127.0.0.1:43000/cb",
        "oauth_live_tools_seed",
        vec![DaemonPermission::DaemonRead, DaemonPermission::WorkspaceRead],
    )
    .await;
    let tok_body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", "http://127.0.0.1:43000/cb"),
        ("client_id", &client_id),
        ("code_verifier", &verifier),
    ]);
    let tok_resp = raw_http_request(
        addr,
        "POST",
        "/oauth/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        tok_body.as_bytes(),
    )
    .await;
    assert_eq!(tok_resp.status, 200);
    let access_token = serde_json::from_str::<Value>(&tok_resp.body).unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Read-only OAuth tools/list excludes schedule, mutation, and legacy tools.
    let list_tools_resp = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {access_token}")),
        ],
        &serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(list_tools_resp.status, 200);
    let listed_names: Vec<String> = serde_json::from_str::<Value>(&list_tools_resp.body).unwrap()
        ["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(listed_names.contains(&"list_workspaces".to_owned()));
    assert!(listed_names.contains(&"list_providers".to_owned()));
    for forbidden in [
        "schedules_list",
        "list_schedules",
        "create_schedule",
        "create_workspace",
        "change_requests_list",
        "orchestration_spawn_agent",
    ] {
        assert!(
            !listed_names.contains(&forbidden.to_owned()),
            "OAuth read-only tools/list leaked '{forbidden}'"
        );
    }

    // Real read tool works via OAuth pmcp_ token.
    let list_ws = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {access_token}")),
        ],
        &serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "list_workspaces", "arguments": {} }
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(list_ws.status, 200);
    let list_ws_json: Value = serde_json::from_str(&list_ws.body).unwrap();
    assert_eq!(list_ws_json["result"]["isError"], false);
    assert!(list_ws_json["result"]["structuredContent"]["workspaces"].is_array());

    // Write tool outside granted scope is rejected.
    let denied_write = raw_http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {access_token}")),
        ],
        &serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "create_workspace",
                "arguments": { "isolation": "managed", "title": "ShouldFail" }
            }
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(denied_write.status, 200);
    let denied_json: Value = serde_json::from_str(&denied_write.body).unwrap();
    assert!(denied_json.get("error").is_some());

    server.shutdown().await;
}

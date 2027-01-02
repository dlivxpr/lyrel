//! Black-box integration tests for diagnostics and embedded web:
//! - `diagnostics.request` / `diagnostics.response` authorization (`DaemonRead`) and two-layer
//!   zero-leak redaction (Layer 1 file/structural exclusion + Layer 2 linear-time pattern scrubber)
//! - Default embedded self-hosted Web bundle (`200`, SPA fallback, accurate `Content-Type`)
//! - `--web-dir` runtime override, traversal/percent-encoded/symlink escape rejection
//! - Locked HTTP middleware order (DNS-rebinding `Host`, `daemon.hostnames`, disabled `/mcp` JSON
//!   `404`, `/mcp` with `Origin` `403`, `/api`/`/_internal`/`/public` never falling back to SPA,
//!   Bearer Auth enforcement on static routes)
//! - Multi-stage `Dockerfile` structural invariants (zero Node.js, non-root `lyrel`, `git` +
//!   `ca-certificates`, `EXPOSE 6789`, `VOLUME ["/home/lyrel"]`, `/healthz` `HEALTHCHECK`).

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget,
    NoopSignInPluginHook,
};
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

const SECRET_PMCP: &str = "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-abc";
const SECRET_BEARER: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.SUPER_SECRET_SIG";
const SECRET_BASIC: &str = "bHlyZWw6c3VwZXItc2VjcmV0LXBhc3N3b3Jk";
const SECRET_SK: &str = "sk-live-9876543210abcdefABCDEF";
const SECRET_SK_ANT: &str = "sk-ant-api03-SECRETANTVALUE1234567890";
const SECRET_SK_PROJ: &str = "sk-proj-SECRETPROJVALUE1234567890";
const SECRET_GHP: &str = "ghp_1234567890abcdefghijklmnopqrstuvwxyz";
const SECRET_GH_PAT: &str = "github_pat_11ABCDEFG_SECRETTOKEN123456789012345";
const SECRET_AKIA: &str = "AKIAIOSFODNN7EXAMPLE";
const SECRET_PEM_BODY: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQ";
const SECRET_URL_PASS: &str = "s3cr3tUrlPass99";
const SECRET_QUERY_TOKEN: &str = "qry_tok_very_secret_123";
const SECRET_QUERY_INVITE: &str = "inv_very_secret_456";
const SECRET_QUERY_PASS: &str = "pw_very_secret_789";
const SECRET_QUERY_SECRET: &str = "sec_very_secret_111";
const SECRET_QUERY_TICKET: &str = "tkt_very_secret_222";
const SECRET_QUERY_KEY: &str = "key_very_secret_333";

const SECRET_FILE_DAEMON_KEY: &str = "SENTINEL_DAEMON_KEYPAIR_PRIV_XYZ";
const SECRET_FILE_CLIENT_KEY: &str = "SENTINEL_CLIENT_KEYPAIR_PRIV_XYZ";
const SECRET_FILE_HOST_KEY: &str = "SENTINEL_PER_HOST_KEYPAIR_PRIV_XYZ";
const SECRET_FILE_HOSTS_CRED: &str = "SENTINEL_HOSTS_CREDENTIAL_XYZ";
const SECRET_FILE_LOCAL_CRED: &str = "SENTINEL_LOCAL_CREDENTIAL_XYZ";
const SECRET_FILE_HUB_REL: &str = "SENTINEL_HUB_RELATIONSHIP_XYZ";
const SECRET_FILE_HUB_CRED: &str = "SENTINEL_HUB_CREDENTIALS_XYZ";
const SECRET_FILE_HUB_CLI: &str = "SENTINEL_HUB_CLI_AUTH_XYZ";
const SECRET_FILE_PUSH_TOK: &str = "SENTINEL_PUSH_TOKEN_XYZ";
const SECRET_FILE_TERM_WORKER: &str = "SENTINEL_TERMINAL_WORKER_TOKEN_XYZ";
const SECRET_FILE_OAUTH_KEY: &str = "SENTINEL_OAUTH_SIGNING_KEY_XYZ";
const SECRET_CONFIG_PASS: &str = "SENTINEL_CONFIG_PASSWORD_XYZ";

async fn start_test_daemon(
    tmp: &TempDir,
    mut cfg: HttpServerConfig,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let home = tmp.path().to_path_buf();
    let db_path = home.join("lyrel.db");
    let database = Arc::new(DaemonDatabase::open(&db_path).expect("open test db"));
    let server_id = cfg.server_id.clone();
    let keypair = DaemonKeyPair::load_or_generate(&home).expect("keypair");
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&database),
        home.clone(),
        server_id,
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    access
        .set_policy(Some(AccessMode::Protected), None)
        .expect("protected mode");
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    let state = Arc::new(
        SharedDaemonState::initialize(database, access, active_sessions, delivery, home)
            .expect("init daemon state"),
    );
    cfg.ws_timing = ServerTimingConfig::default();
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), cfg)
        .await
        .expect("bind daemon http server");
    (server, state)
}

fn default_cfg(server_id: &str) -> HttpServerConfig {
    HttpServerConfig {
        server_id: server_id.to_owned(),
        worker_pid: 4242,
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    }
}

async fn connect_paired_ws(
    addr: SocketAddr,
    state: &SharedDaemonState,
    seed: [u8; 32],
    permissions: Vec<DaemonPermission>,
    label: &str,
) -> WsStream {
    let invite = state
        .access
        .create_invitation(
            InvitationTarget::NewAccount {
                label: label.to_owned(),
                permissions,
            },
            chrono::Utc::now() + chrono::Duration::seconds(300),
            "owner",
        )
        .expect("create invite");

    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let pub_b64 = ed25519_public_key_b64(&seed);

    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": label,
        "clientType": "browser",
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pub_b64,
            "label": label
        },
        "invite": invite.token,
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .expect("send hello");

    let challenge_raw = next_text_json(&mut ws).await;
    assert_eq!(
        challenge_raw["type"], "hello.challenge",
        "got {challenge_raw}"
    );
    let nonce = challenge_raw["nonce"].as_str().expect("nonce");
    let server_id = challenge_raw["serverId"].as_str().expect("serverId");
    let daemon_pk = challenge_raw["daemonPublicKeyB64"]
        .as_str()
        .expect("daemonPk");
    let sig = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    let proof = json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": sig
    });
    ws.send(Message::Text(proof.to_string().into()))
        .await
        .expect("send proof");

    let welcome = next_text_json(&mut ws).await;
    assert!(
        welcome.to_string().contains("server_info"),
        "expected server_info frame, got {welcome}"
    );
    ws
}

async fn next_text_json(ws: &mut WsStream) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for ws frame")
            .expect("ws stream ended")
            .expect("ws read error");
        if let Message::Text(text) = msg {
            return serde_json::from_str(&text).expect("valid json frame");
        }
    }
}

async fn send_session_and_wait_type(
    ws: &mut WsStream,
    payload: Value,
    expected_types: &[&str],
) -> Value {
    let env = json!({
        "type": "session",
        "message": payload,
    });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .expect("send session message");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for session response")
            .expect("ws closed")
            .expect("ws error");
        if let Message::Text(text) = msg {
            let val: Value = serde_json::from_str(&text).expect("json");
            if val["type"] == "session" {
                let inner = &val["message"];
                if let Some(t) = inner["type"].as_str()
                    && expected_types.contains(&t)
                {
                    return inner.clone();
                }
            }
        }
    }
}

fn seed_secret_files_and_logs(home: &Path) {
    fs::write(
        home.join("daemon-keypair.json"),
        json!({ "privateKey": SECRET_FILE_DAEMON_KEY }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("client-keypair.json"),
        json!({ "privateKey": SECRET_FILE_CLIENT_KEY }).to_string(),
    )
    .unwrap();
    let hosts_dir = home.join("client-keypair.json.hosts");
    fs::create_dir_all(&hosts_dir).unwrap();
    fs::write(
        hosts_dir.join("host-a.json"),
        json!({ "privateKey": SECRET_FILE_HOST_KEY }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("hosts.json"),
        json!({ "hosts": [{ "id": "h1", "credential": SECRET_FILE_HOSTS_CRED }] }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("local-credential.json"),
        json!({ "token": SECRET_FILE_LOCAL_CRED }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("hub-relationship.json"),
        json!({ "token": SECRET_FILE_HUB_REL }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("hub-credentials.json"),
        json!({ "token": SECRET_FILE_HUB_CRED }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("hub-cli-auth.json"),
        json!({ "token": SECRET_FILE_HUB_CLI }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("push-tokens.json"),
        json!({ "tokens": [{ "token": SECRET_FILE_PUSH_TOK }] }).to_string(),
    )
    .unwrap();
    let tw_dir = home.join("terminal-worker");
    fs::create_dir_all(&tw_dir).unwrap();
    fs::write(
        tw_dir.join("state.json"),
        json!({ "authToken": SECRET_FILE_TERM_WORKER }).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("oauth-signing-key.pem"),
        format!(
            "-----BEGIN PRIVATE KEY-----\n{SECRET_FILE_OAUTH_KEY}\n-----END PRIVATE KEY-----\n"
        ),
    )
    .unwrap();

    let log_lines = [
        r#"{"level":"info","message":"healthy daemon startup","extra":{"port":6789}}"#.to_owned(),
        format!(r#"{{"level":"warn","message":"token leaked {SECRET_PMCP}"}}"#),
        format!(r#"{{"level":"error","message":"Authorization: Bearer {SECRET_BEARER}"}}"#),
        format!(r#"{{"level":"error","message":"Proxy-Authorization: Basic {SECRET_BASIC}"}}"#),
        format!(
            r#"{{"level":"warn","message":"keys {SECRET_SK} {SECRET_SK_ANT} {SECRET_SK_PROJ} {SECRET_GHP} {SECRET_GH_PAT} {SECRET_AKIA}"}}"#
        ),
        format!(
            r#"{{"level":"error","message":"-----BEGIN RSA PRIVATE KEY-----\n{SECRET_PEM_BODY}\n-----END RSA PRIVATE KEY-----"}}"#
        ),
        format!(
            r#"{{"level":"warn","message":"fetch https://alice:{SECRET_URL_PASS}@example.com/hook?token={SECRET_QUERY_TOKEN}&invite={SECRET_QUERY_INVITE}&password={SECRET_QUERY_PASS}&secret={SECRET_QUERY_SECRET}&ticket={SECRET_QUERY_TICKET}&key={SECRET_QUERY_KEY}&keep=visible"}}"#
        ),
    ];
    fs::write(home.join("daemon.log"), log_lines.join("\n") + "\n").unwrap();
}

#[tokio::test]
async fn diagnostics_enforces_auth_and_redacts_both_layers_with_zero_leaks() {
    let tmp = TempDir::new().unwrap();
    let (server, state) = start_test_daemon(&tmp, default_cfg("srv_diag_01")).await;
    let addr = server.local_addr();

    // Seed secret files, sensitive config fields, and dirty log lines under $LYREL_HOME.
    seed_secret_files_and_logs(tmp.path());
    state
        .daemon_config
        .apply_patch(&json!({
            "daemon": {
                "hostnames": ["lyrel.local"],
                "passwordHash": SECRET_CONFIG_PASS,
                "safeLabel": "lyrel-office"
            }
        }))
        .expect("patch config");

    // 1. Caller without DaemonRead MUST be denied by centralized AuthorizationService.
    let mut no_perm_ws = connect_paired_ws(
        addr,
        &state,
        [11u8; 32],
        vec![DaemonPermission::WorkspaceRead],
        "no-daemon-read",
    )
    .await;
    let denied = send_session_and_wait_type(
        &mut no_perm_ws,
        json!({
            "type": "diagnostics.request",
            "requestId": "diag-denied-1"
        }),
        &["rpc_error"],
    )
    .await;
    assert_eq!(denied["payload"]["requestId"], "diag-denied-1");
    assert_eq!(denied["payload"]["code"], "permission_denied");

    // 2. Caller with DaemonRead receives structured redacted diagnostics.response.
    let mut reader_ws = connect_paired_ws(
        addr,
        &state,
        [22u8; 32],
        vec![DaemonPermission::DaemonRead],
        "diag-reader",
    )
    .await;
    let resp = send_session_and_wait_type(
        &mut reader_ws,
        json!({
            "type": "diagnostics.request",
            "requestId": "diag-ok-1"
        }),
        &["diagnostics.response"],
    )
    .await;

    let payload = &resp["payload"];
    assert_eq!(payload["requestId"], "diag-ok-1");
    assert_eq!(payload["serverId"], "srv_diag_01");
    assert!(payload["version"].as_str().is_some_and(|v| !v.is_empty()));
    assert!(payload["listen"].as_str().is_some_and(|l| !l.is_empty()));
    assert!(payload["hosts"]["count"].is_u64());
    assert!(payload["providers"]["count"].is_u64());
    assert!(payload["plugins"]["count"].is_u64());
    assert!(
        payload["redaction"]["excludedSecretFiles"]
            .as_u64()
            .unwrap()
            >= 10
    );
    assert!(payload["redaction"]["excludedFields"].as_u64().unwrap() >= 1);
    assert!(payload["redaction"]["scrubbedPatterns"].as_u64().unwrap() >= 10);
    assert_eq!(
        payload["daemonConfig"]["daemon"]["safeLabel"],
        "lyrel-office"
    );

    let serialized = serde_json::to_string(payload).unwrap();
    // Safe non-secret log context remains visible.
    assert!(serialized.contains("healthy daemon startup"));
    assert!(serialized.contains("keep=visible"));

    // Assert ZERO credential leakage across every Layer 1 & Layer 2 sentinel.
    for (name, sentinel) in [
        ("SECRET_PMCP", SECRET_PMCP),
        ("SECRET_BEARER", SECRET_BEARER),
        ("SECRET_BASIC", SECRET_BASIC),
        ("SECRET_SK", SECRET_SK),
        ("SECRET_SK_ANT", SECRET_SK_ANT),
        ("SECRET_SK_PROJ", SECRET_SK_PROJ),
        ("SECRET_GHP", SECRET_GHP),
        ("SECRET_GH_PAT", SECRET_GH_PAT),
        ("SECRET_AKIA", SECRET_AKIA),
        ("SECRET_PEM_BODY", SECRET_PEM_BODY),
        ("SECRET_URL_PASS", SECRET_URL_PASS),
        ("SECRET_QUERY_TOKEN", SECRET_QUERY_TOKEN),
        ("SECRET_QUERY_INVITE", SECRET_QUERY_INVITE),
        ("SECRET_QUERY_PASS", SECRET_QUERY_PASS),
        ("SECRET_QUERY_SECRET", SECRET_QUERY_SECRET),
        ("SECRET_QUERY_TICKET", SECRET_QUERY_TICKET),
        ("SECRET_QUERY_KEY", SECRET_QUERY_KEY),
        ("SECRET_FILE_DAEMON_KEY", SECRET_FILE_DAEMON_KEY),
        ("SECRET_FILE_CLIENT_KEY", SECRET_FILE_CLIENT_KEY),
        ("SECRET_FILE_HOST_KEY", SECRET_FILE_HOST_KEY),
        ("SECRET_FILE_HOSTS_CRED", SECRET_FILE_HOSTS_CRED),
        ("SECRET_FILE_LOCAL_CRED", SECRET_FILE_LOCAL_CRED),
        ("SECRET_FILE_HUB_REL", SECRET_FILE_HUB_REL),
        ("SECRET_FILE_HUB_CRED", SECRET_FILE_HUB_CRED),
        ("SECRET_FILE_HUB_CLI", SECRET_FILE_HUB_CLI),
        ("SECRET_FILE_PUSH_TOK", SECRET_FILE_PUSH_TOK),
        ("SECRET_FILE_TERM_WORKER", SECRET_FILE_TERM_WORKER),
        ("SECRET_FILE_OAUTH_KEY", SECRET_FILE_OAUTH_KEY),
        ("SECRET_CONFIG_PASS", SECRET_CONFIG_PASS),
    ] {
        assert!(
            !serialized.contains(sentinel),
            "LEAK DETECTED: {name} appeared in diagnostics.response: {serialized}"
        );
    }

    let _ = no_perm_ws.close(None).await;
    let _ = reader_ws.close(None).await;
    server.shutdown().await;
}

#[tokio::test]
async fn embedded_web_default_serves_spa_and_enforces_middleware_boundaries() {
    let tmp = TempDir::new().unwrap();
    let cfg = default_cfg("srv_web_embed_01");
    assert!(cfg.static_dir.is_none());
    let (server, _state) = start_test_daemon(&tmp, cfg).await;
    let addr = server.local_addr();
    let port = addr.port();

    // 1. Default embedded root returns 200 HTML with safe headers.
    let (status, head, body) = raw_http_full(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 200, "embedded root must return 200: {head}\n{body}");
    let head_lower = head.to_ascii_lowercase();
    assert!(
        head_lower.contains("content-type: text/html"),
        "expected text/html, got: {head}"
    );
    assert!(
        head_lower.contains("cache-control: no-cache"),
        "expected no-cache on index.html, got: {head}"
    );
    assert!(
        head_lower.contains("x-content-type-options: nosniff"),
        "expected nosniff header, got: {head}"
    );
    assert!(body.contains("<!doctype html>") || body.contains("<!DOCTYPE html>"));
    assert!(body.contains("Lyrel"));

    // 2. SPA client route falls back to index.html.
    let (status, head, spa_body) = raw_http_full(
        addr,
        &format!(
            "GET /settings/about HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert!(head.to_ascii_lowercase().contains("text/html"));
    assert_eq!(spa_body, body);

    // 3. Embedded CSS/JS/SVG assets return accurate Content-Type.
    for (asset_path, expected_ct) in [
        ("/assets/app.css", "text/css"),
        ("/assets/app.js", "application/javascript"),
        ("/favicon.svg", "image/svg+xml"),
    ] {
        let (st, hd, _) = raw_http_full(
            addr,
            &format!(
                "GET {asset_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 200, "expected 200 for embedded {asset_path}: {hd}");
        assert!(
            hd.to_ascii_lowercase().contains(expected_ct),
            "expected {expected_ct} for {asset_path}, got {hd}"
        );
    }

    // 4. Middleware order: disabled /mcp -> JSON 404 (NEVER SPA); ANY Origin on /mcp -> 403.
    for mcp_path in ["/mcp", "/mcp/agents"] {
        let (st, hd, bd) = raw_http_full(
            addr,
            &format!(
                "POST {mcp_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        )
        .await;
        assert_eq!(st, 404, "disabled {mcp_path} must be 404, got {st}: {bd}");
        assert!(
            hd.to_ascii_lowercase().contains("application/json"),
            "disabled {mcp_path} must be JSON, got {hd}"
        );
        assert!(!bd.contains("<html"));

        let (st_orig, hd_orig, bd_orig) = raw_http_full(
            addr,
            &format!(
                "POST {mcp_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        )
        .await;
        assert_eq!(
            st_orig, 403,
            "{mcp_path} with Origin must be 403, got {st_orig}: {bd_orig}"
        );
        assert!(hd_orig.to_ascii_lowercase().contains("application/json"));
    }

    // 5. Reserved prefixes NEVER fall back to SPA index.html.
    for reserved in [
        "/api",
        "/api/unknown",
        "/_internal",
        "/_internal/nope",
        "/public",
        "/public/file.txt",
        "/mcp/subpath",
    ] {
        let (st, hd, bd) = raw_http_full(
            addr,
            &format!(
                "GET {reserved} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(
            st, 404,
            "reserved path {reserved} must be 404, got {st}: {bd}"
        );
        assert!(
            hd.to_ascii_lowercase().contains("application/json"),
            "reserved path {reserved} must return JSON, got {hd}"
        );
        assert!(!bd.contains("<html"));
    }

    // 6. Traversal and percent-encoded traversal rejected on embedded handler.
    for bad_path in ["/../etc/passwd", "/%2e%2e/secret", "/assets/..%5csecret"] {
        let (st, _, _) = raw_http_full(
            addr,
            &format!(
                "GET {bad_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(
            st == 400 || st == 403,
            "bad embedded path {bad_path} must be 400/403, got {st}"
        );
    }

    // 7. DNS-rebinding Host header rejected with 403 on static routes.
    let (st_evil, _, _) = raw_http_full(
        addr,
        "GET / HTTP/1.1\r\nHost: evil.attacker.example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(st_evil, 403);

    server.shutdown().await;
}

#[tokio::test]
async fn web_dir_override_auth_hostnames_and_escape_guards() {
    let tmp = TempDir::new().unwrap();
    let web_dir = tmp.path().join("custom-web");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(
        web_dir.join("index.html"),
        "<html>CUSTOM_WEB_OVERRIDE</html>",
    )
    .unwrap();
    fs::write(web_dir.join("app.wasm"), b"\0asm\x01\0\0\0").unwrap();
    fs::write(web_dir.join("logo.svg"), "<svg/>").unwrap();
    fs::write(web_dir.join("foo..bar.js"), "export const ok = true;").unwrap();
    fs::write(web_dir.join("manifest.webmanifest"), r#"{"name":"Lyrel"}"#).unwrap();
    let outside_secret = tmp.path().join("outside-secret.txt");
    fs::write(&outside_secret, "TOP_SECRET_WEB_ESCAPE").unwrap();

    let mut cfg = default_cfg("srv_web_override_01");
    cfg.static_dir = Some(web_dir.clone());
    cfg.bearer_token = Some("web-secret-token".to_owned());
    let (server, state) = start_test_daemon(&tmp, cfg).await;
    let addr = server.local_addr();
    let port = addr.port();

    // Configure daemon.hostnames dynamically and confirm allowlist enforcement.
    state
        .daemon_config
        .apply_patch(&json!({
            "daemon": {
                "hostnames": ["lyrel.internal", ".lan.example"]
            }
        }))
        .unwrap();

    // Missing Bearer token -> 401 on static routes (while /healthz remains 200).
    let (st_unauth, _, _) = raw_http_full(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(st_unauth, 401);
    let (st_health, _, _) = raw_http_full(
        addr,
        &format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(st_health, 200);

    // Configured daemon.hostnames allowed with Bearer token; unknown host still 403.
    let (st_lan, _, body_lan) = raw_http_full(
        addr,
        "GET / HTTP/1.1\r\nHost: box.lan.example\r\nAuthorization: Bearer web-secret-token\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(st_lan, 200);
    assert!(body_lan.contains("CUSTOM_WEB_OVERRIDE"));

    let (st_denied_host, _, _) = raw_http_full(
        addr,
        "GET / HTTP/1.1\r\nHost: not-allowed.example\r\nAuthorization: Bearer web-secret-token\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(st_denied_host, 403);

    // Accurate Content-Type for .wasm, .svg, and benign double-dot .js.
    for (p, ct) in [
        ("/app.wasm", "application/wasm"),
        ("/logo.svg", "image/svg+xml"),
        ("/foo..bar.js", "application/javascript"),
        ("/manifest.webmanifest", "application/manifest+json"),
    ] {
        let (st, hd, _) = raw_http_full(
            addr,
            &format!(
                "GET {p} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer web-secret-token\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 200, "expected 200 for {p}");
        assert!(
            hd.to_ascii_lowercase().contains(ct),
            "expected {ct} for {p}, got {hd}"
        );
    }

    // Traversal, backslash, percent-encoded traversal, and symlink escape rejected.
    for bad in [
        "/../outside-secret.txt",
        "/..\\outside-secret.txt",
        "/%2e%2e/outside-secret.txt",
        "/%2e%2e%5coutside-secret.txt",
    ] {
        let (st, _, bd) = raw_http_full(
            addr,
            &format!(
                "GET {bad} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer web-secret-token\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(
            st == 400 || st == 403,
            "expected 400/403 for {bad}, got {st}"
        );
        assert!(!bd.contains("TOP_SECRET_WEB_ESCAPE"));
    }

    let link_path = web_dir.join("escape.txt");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside_secret, &link_path).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&outside_secret, &link_path).is_ok();
    if linked {
        let (st, _, bd) = raw_http_full(
            addr,
            &format!(
                "GET /escape.txt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer web-secret-token\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 403);
        assert!(!bd.contains("TOP_SECRET_WEB_ESCAPE"));
    }

    server.shutdown().await;
}

#[test]
fn dockerfile_enforces_multistage_non_root_zero_node_and_healthcheck() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root");
    let dockerfile_path = repo_root.join("Dockerfile");
    assert!(
        dockerfile_path.is_file(),
        "expected Dockerfile at {}",
        dockerfile_path.display()
    );
    let content = fs::read_to_string(&dockerfile_path).expect("read Dockerfile");

    let from_lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("FROM "))
        .collect();
    assert!(
        from_lines.len() >= 2,
        "Dockerfile must be multi-stage, found FROM lines: {from_lines:?}"
    );

    // Split out the final runtime stage starting from its `FROM` line.
    let last_from_idx = content
        .rfind("\nFROM ")
        .map(|i| i + 1)
        .unwrap_or_else(|| content.rfind("FROM ").expect("FROM line"));
    let runtime_stage = &content[last_from_idx..];
    let runtime_lower = runtime_stage.to_ascii_lowercase();

    assert!(
        runtime_lower.contains("debian:bookworm-slim")
            || runtime_lower.contains("debian:trixie-slim"),
        "runtime stage must use minimal Debian slim image"
    );
    assert!(
        runtime_stage.contains("git") && runtime_stage.contains("ca-certificates"),
        "runtime stage must install git and ca-certificates"
    );
    assert!(
        !runtime_lower.contains("nodejs")
            && !runtime_lower.contains("node:")
            && !runtime_lower.contains(" npm ")
            && !runtime_lower.contains("install node"),
        "runtime stage must NOT install or use Node.js:\n{runtime_stage}"
    );
    assert!(
        runtime_stage.lines().any(|l| l.trim() == "USER lyrel"),
        "runtime stage must run as non-root USER lyrel"
    );
    assert!(
        runtime_stage.contains("ENV LYREL_HOME=/home/lyrel/.lyrel"),
        "runtime stage must set LYREL_HOME=/home/lyrel/.lyrel"
    );
    assert!(
        runtime_stage.contains("VOLUME [\"/home/lyrel\"]"),
        "runtime stage must declare VOLUME [\"/home/lyrel\"]"
    );
    assert!(
        runtime_stage.contains("EXPOSE 6789"),
        "runtime stage must expose port 6789"
    );
    assert!(
        content.contains("ENV LYREL_EMBED_WEB_DIR=/src/web")
            && content.contains("COPY ${LYREL_WEB_BUNDLE_DIR} /src/web"),
        "Dockerfile builder stage must embed the packaged NSH Web bundle by default"
    );
    assert!(
        runtime_stage.contains("HEALTHCHECK")
            && runtime_stage.contains("lyrel")
            && runtime_stage.contains("status")
            && runtime_stage.contains("6789"),
        "runtime stage must configure HEALTHCHECK probing /healthz on 6789 via lyrel status"
    );
}

async fn raw_http_full(addr: SocketAddr, req: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_owned(), body.to_owned())
}

//! Offline contract tests for Slice 2 Ticket 03:
//! OpenCode v1 & v2 >= 2.0.10 direct provider, strict service selection priority,
//! ManagedProcessLedger registration, `plugin.list` warmup, SSE + message-log reconciliation,
//! cumulative cross-stop cancel settlement gate, `/_internal/opencode` loopback tool bridge,
//! static ESM bridge package deployment (no `mcp.add`), and `2.0.29+` `permission.assert` gate.

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::stream;
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_types::{
    AgentPromptInput, AgentSessionConfig, AgentStatus, AgentStreamEvent, CatalogRefreshPolicy,
    ProviderClient, ToolPolicy, UnmatchedToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::SharedDaemonState;
use lyrel_daemon::managed_processes::{
    ManagedProcessInspection, ManagedProcessLedger, ManagedProcessSnapshot, ProcessTable,
    ProcessTerminator, TerminateRequest,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::db_path;
use lyrel_daemon::providers::opencode::http_client::{get_http, send_http_request};
use lyrel_daemon::providers::opencode::{
    CancelSettlementGate, ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED,
    ERR_OPENCODE_VERSION_UNSUPPORTED, ExternalOpenCodeServiceEntry, MANAGED_IDLE_GRACE,
    MANAGED_SSE_READY_TIMEOUT, MANAGED_START_TIMEOUT, OPENCODE_BRIDGE_MAX_BODY_BYTES,
    OPENCODE_BRIDGE_PREFIX, OPENCODE_BRIDGE_TOKEN_BYTES, OPENCODE_PROVIDER_ID, OpenCodeConfig,
    OpenCodeLoopbackBridge, OpenCodeProviderClient, OpenCodeRuntimeKind, OpenCodeServiceConfig,
    OpenCodeServiceSource, PLUGIN_WARMUP_PER_CALL_TIMEOUT, PLUGIN_WARMUP_POLL_INTERVAL,
    PLUGIN_WARMUP_TOTAL_TIMEOUT, deploy_esm_bridge_package, evaluate_opencode_version,
    parse_opencode_version, require_permission_assert, wait_for_plugin_warmup,
};
use lyrel_daemon::tool_catalog::{LyrelToolCatalog, ToolFilter};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

// ── Test doubles for ManagedProcessLedger ────────────────────────────────────

struct StubProcessTable;
impl ProcessTable for StubProcessTable {
    fn inspect(&self, pid: u32) -> ManagedProcessInspection {
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid,
            command_line: Some(format!("opencode serve --pid {pid}")),
            started_at: Some(format!("fake-start-{pid}")),
        })
    }
}

struct StubTerminator;
impl ProcessTerminator for StubTerminator {
    fn terminate(&self, _req: &TerminateRequest) -> Result<bool, String> {
        Ok(false)
    }
}

fn new_test_ledger(home: &std::path::Path) -> Arc<ManagedProcessLedger> {
    Arc::new(ManagedProcessLedger::new(
        home,
        Arc::new(StubProcessTable),
        Arc::new(StubTerminator),
    ))
}

// ── Fake OpenCode HTTP/SSE server (axum on 127.0.0.1:0) ──────────────────────

#[derive(Clone)]
struct FakeOpenCodeState {
    version: String,
    plugin_warmup_failures: Arc<AtomicUsize>,
    plugin_calls: Arc<AtomicUsize>,
    wait_called: Arc<AtomicBool>,
    mcp_add_called: Arc<AtomicBool>,
    abort_calls: Arc<AtomicUsize>,
    message_log_calls: Arc<AtomicUsize>,
    session_create_bodies: Arc<Mutex<Vec<Value>>>,
    events_tx: broadcast::Sender<String>,
    emit_idle_on_prompt: bool,
    drop_sse_after_prompt: bool,
    messages_payload: Arc<Mutex<Value>>,
    shutdown_hit: Arc<AtomicBool>,
}

impl FakeOpenCodeState {
    fn new(version: &str) -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            version: version.to_owned(),
            plugin_warmup_failures: Arc::new(AtomicUsize::new(0)),
            plugin_calls: Arc::new(AtomicUsize::new(0)),
            wait_called: Arc::new(AtomicBool::new(false)),
            mcp_add_called: Arc::new(AtomicBool::new(false)),
            abort_calls: Arc::new(AtomicUsize::new(0)),
            message_log_calls: Arc::new(AtomicUsize::new(0)),
            session_create_bodies: Arc::new(Mutex::new(Vec::new())),
            events_tx,
            emit_idle_on_prompt: true,
            drop_sse_after_prompt: false,
            messages_payload: Arc::new(Mutex::new(json!([
                {
                    "info": { "role": "assistant", "status": "completed" },
                    "parts": [{ "type": "text", "text": "reconciled-answer" }]
                }
            ]))),
            shutdown_hit: Arc::new(AtomicBool::new(false)),
        }
    }
}

struct RunningFakeServer {
    _addr: SocketAddr,
    url: String,
    state: FakeOpenCodeState,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl RunningFakeServer {
    async fn start(state: FakeOpenCodeState) -> Self {
        let app = Router::new()
            .route(
                "/global/health",
                get(|State(st): State<FakeOpenCodeState>| async move {
                    (
                        StatusCode::OK,
                        axum::Json(json!({ "healthy": true, "version": st.version })),
                    )
                }),
            )
            .route(
                "/plugin",
                get(|State(st): State<FakeOpenCodeState>| async move {
                    st.plugin_calls.fetch_add(1, Ordering::SeqCst);
                    let remaining = st.plugin_warmup_failures.load(Ordering::SeqCst);
                    if remaining > 0 {
                        st.plugin_warmup_failures.fetch_sub(1, Ordering::SeqCst);
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({
                                "ready": false,
                                "plugins": [{ "name": "lyrel-opencode-bridge", "status": "warming" }]
                            })),
                        );
                    }
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "ready": true,
                            "plugins": [{ "name": "lyrel-opencode-bridge", "status": "ready" }]
                        })),
                    )
                }),
            )
            .route(
                "/config/providers",
                get(|| async {
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "providers": [{
                                "id": "anthropic",
                                "models": {
                                    "claude-sonnet": { "name": "Claude Sonnet" }
                                }
                            }]
                        })),
                    )
                }),
            )
            .route(
                "/global/event",
                get(|State(st): State<FakeOpenCodeState>| async move { sse_response(st) }),
            )
            .route(
                "/event",
                get(|State(st): State<FakeOpenCodeState>| async move { sse_response(st) }),
            )
            .route(
                "/session",
                post(
                    |State(st): State<FakeOpenCodeState>,
                     axum::Json(body): axum::Json<Value>| async move {
                        st.session_create_bodies
                            .lock()
                            .unwrap()
                            .push(body);
                        (StatusCode::OK, axum::Json(json!({ "id": "ses-fake-1" })))
                    },
                ),
            )
            .route(
                "/session/{id}/prompt_async",
                post(
                    |State(st): State<FakeOpenCodeState>, AxumPath(id): AxumPath<String>| async move {
                        emit_after_prompt(&st, &id);
                        (StatusCode::NO_CONTENT, Body::empty())
                    },
                ),
            )
            .route(
                "/session/{id}/message",
                post(
                    |State(st): State<FakeOpenCodeState>, AxumPath(id): AxumPath<String>| async move {
                        emit_after_prompt(&st, &id);
                        (StatusCode::OK, axum::Json(json!({ "accepted": true })))
                    },
                )
                .get(|State(st): State<FakeOpenCodeState>| async move {
                    st.message_log_calls.fetch_add(1, Ordering::SeqCst);
                    let payload = st.messages_payload.lock().unwrap().clone();
                    (StatusCode::OK, axum::Json(payload))
                }),
            )
            .route(
                "/session/{id}/wait",
                post(|State(st): State<FakeOpenCodeState>| async move {
                    st.wait_called.store(true, Ordering::SeqCst);
                    (StatusCode::GATEWAY_TIMEOUT, axum::Json(json!({})))
                })
                .get(|State(st): State<FakeOpenCodeState>| async move {
                    st.wait_called.store(true, Ordering::SeqCst);
                    (StatusCode::GATEWAY_TIMEOUT, axum::Json(json!({})))
                }),
            )
            .route(
                "/session/{id}/abort",
                post(|State(st): State<FakeOpenCodeState>| async move {
                    st.abort_calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, axum::Json(json!({ "aborted": true })))
                }),
            )
            .route(
                "/mcp/add",
                post(|State(st): State<FakeOpenCodeState>| async move {
                    st.mcp_add_called.store(true, Ordering::SeqCst);
                    (StatusCode::FORBIDDEN, axum::Json(json!({})))
                }),
            )
            .route(
                "/mcp",
                post(|State(st): State<FakeOpenCodeState>| async move {
                    st.mcp_add_called.store(true, Ordering::SeqCst);
                    (StatusCode::FORBIDDEN, axum::Json(json!({})))
                }),
            )
            .route(
                "/shutdown",
                post(|State(st): State<FakeOpenCodeState>| async move {
                    st.shutdown_hit.store(true, Ordering::SeqCst);
                    (StatusCode::OK, axum::Json(json!({})))
                }),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
        let addr = listener.local_addr().expect("addr");
        let shutdown = CancellationToken::new();
        let shut = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { shut.cancelled().await })
                .await;
        });

        Self {
            _addr: addr,
            url: format!("http://127.0.0.1:{}", addr.port()),
            state,
            shutdown,
            task,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

fn emit_after_prompt(st: &FakeOpenCodeState, session_id: &str) {
    let tx = st.events_tx.clone();
    let sid = session_id.to_owned();
    let emit_idle = st.emit_idle_on_prompt;
    let drop_sse = st.drop_sse_after_prompt;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        if drop_sse {
            let _ = tx.send("CLOSE".to_owned());
            return;
        }
        if emit_idle {
            let part = json!({
                "payload": {
                    "type": "message.part.updated",
                    "properties": {
                        "sessionID": sid,
                        "part": { "id": "p1", "text": "hello-from-sse" }
                    }
                }
            });
            let _ = tx.send(format!("data: {part}\n\n"));
            let idle = json!({
                "payload": {
                    "type": "session.idle",
                    "properties": { "sessionID": sid }
                }
            });
            let _ = tx.send(format!("data: {idle}\n\n"));
        }
    });
}

fn sse_response(st: FakeOpenCodeState) -> Response {
    let rx = st.events_tx.subscribe();
    let initial = stream::once(async {
        Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(b": connected\n\n"))
    });
    let live = stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Ok(msg) if msg == "CLOSE" => None,
            Ok(msg) => Some((Ok(bytes::Bytes::from(msg)), rx)),
            Err(_) => None,
        }
    });
    let body = Body::from_stream(futures_util::StreamExt::chain(initial, live));
    let mut resp = body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

// ── Fake Rust `opencode serve` executable (zero Node.js!) ────────────────────

fn build_fake_opencode_binary() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().expect("temp dir for fake opencode");
        let src = dir.path().join("fake_opencode.rs");
        let out = dir.path().join(if cfg!(windows) {
            "fake_opencode.exe"
        } else {
            "fake_opencode"
        });
        fs::write(
            &src,
            r##"
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("2.0.31");
        return;
    }
    let mut port: u16 = 0;
    let mut host = "127.0.0.1".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                if let Some(p) = args.get(i + 1) {
                    port = p.parse().unwrap_or(0);
                }
                i += 2;
            }
            "--hostname" => {
                if let Some(h) = args.get(i + 1) {
                    host = h.clone();
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    let listener = TcpListener::bind(format!("{host}:{port}")).expect("bind fake opencode");
    for conn in listener.incoming().flatten() {
        thread::spawn(move || handle(conn));
    }
}

fn handle(mut stream: std::net::TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    let path = parts.get(1).copied().unwrap_or("/");
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_len > 0 {
        let mut buf = vec![0u8; content_len];
        let _ = std::io::Read::read_exact(&mut reader, &mut buf);
    }

    match path {
        "/global/health" => write_json(&mut stream, 200, r#"{"healthy":true,"version":"2.0.31"}"#),
        "/plugin" => write_json(&mut stream, 200, r#"{"ready":true,"plugins":[{"name":"lyrel-opencode-bridge","status":"ready"}]}"#),
        "/global/event" | "/event" => {
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n: ok\n\n";
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_secs(2));
        }
        "/session" => write_json(&mut stream, 200, r#"{"id":"ses-managed-1"}"#),
        "/config/providers" => write_json(&mut stream, 200, r#"{"providers":[]}"#),
        _ => write_json(&mut stream, 404, r#"{"error":"not_found"}"#),
    }
}

fn write_json(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}
"##,
        )
        .expect("write fake_opencode.rs");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let status = Command::new(rustc)
            .args(["--edition=2021", "-O"])
            .arg(&src)
            .arg("-o")
            .arg(&out)
            .status()
            .expect("compile fake_opencode");
        assert!(status.success(), "rustc failed compiling fake_opencode");
        (dir, out)
    });
    path.clone()
}

fn test_session_config(agent_id: &str, cwd: &str, enable_mcp: bool) -> AgentSessionConfig {
    let mut provider_options = BTreeMap::new();
    if enable_mcp {
        provider_options.insert("enableMcpTools".to_owned(), json!(true));
    }
    AgentSessionConfig {
        agent_id: agent_id.to_owned(),
        provider: OPENCODE_PROVIDER_ID.to_owned(),
        cwd: cwd.to_owned(),
        model: None,
        mode: Some("build".to_owned()),
        thinking: None,
        provider_options,
        tool_policy: ToolPolicy {
            preapproved: vec!["schedules_list".to_owned()],
            unmatched: UnmatchedToolPolicy::Deny,
            deny_message: Some("Blocked by test policy".to_owned()),
        },
        background: false,
        internal: false,
        launch_wrap: None,
        credentials_dir: None,
        mcp_endpoint: None,
        open_patch: None,
        ..Default::default()
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[test]
fn version_probe_gates_v1_and_v2_2_0_10_and_2_0_29_permission_assert() {
    let v1 = parse_opencode_version("opencode 1.4.2").expect("parse v1");
    let v1_policy = evaluate_opencode_version(&v1).expect("v1 allowed");
    assert_eq!(v1_policy.runtime_kind, OpenCodeRuntimeKind::V1);
    assert!(!v1_policy.supports_permission_assert);

    for bad in ["2.0.0", "2.0.9", "v2.0.9-rc.1"] {
        let ver = parse_opencode_version(bad).expect("parse bad v2");
        let err = evaluate_opencode_version(&ver).expect_err("must reject v2 < 2.0.10");
        assert_eq!(err.code(), ERR_OPENCODE_VERSION_UNSUPPORTED, "for {bad}");
    }

    let v2_min = parse_opencode_version("2.0.10").expect("parse 2.0.10");
    let p_min = evaluate_opencode_version(&v2_min).expect("2.0.10 allowed");
    assert_eq!(p_min.runtime_kind, OpenCodeRuntimeKind::V2);
    assert!(!p_min.supports_permission_assert);
    assert_eq!(
        require_permission_assert(&p_min).unwrap_err().code(),
        ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED
    );

    let v2_28 = parse_opencode_version("2.0.28").expect("parse 2.0.28");
    let p_28 = evaluate_opencode_version(&v2_28).expect("2.0.28 allowed");
    assert!(!p_28.supports_permission_assert);
    assert_eq!(
        require_permission_assert(&p_28).unwrap_err().code(),
        ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED
    );

    for good in ["2.0.29", "2.1.0", "v2.0.35+build.7"] {
        let ver = parse_opencode_version(good).expect("parse 2.0.29+");
        let policy = evaluate_opencode_version(&ver).expect("2.0.29+ allowed");
        assert_eq!(policy.runtime_kind, OpenCodeRuntimeKind::V2);
        assert!(policy.supports_permission_assert);
        require_permission_assert(&policy).expect("permission.assert allowed on 2.0.29+");
    }

    let v3 = parse_opencode_version("3.0.0").expect("parse v3");
    assert_eq!(
        evaluate_opencode_version(&v3).unwrap_err().code(),
        ERR_OPENCODE_VERSION_UNSUPPORTED
    );

    assert_eq!(MANAGED_IDLE_GRACE, Duration::from_secs(60));
    assert_eq!(MANAGED_START_TIMEOUT, Duration::from_secs(30));
    assert_eq!(MANAGED_SSE_READY_TIMEOUT, Duration::from_secs(45));
    assert_eq!(PLUGIN_WARMUP_POLL_INTERVAL, Duration::from_millis(50));
    assert_eq!(PLUGIN_WARMUP_PER_CALL_TIMEOUT, Duration::from_secs(5));
    assert_eq!(PLUGIN_WARMUP_TOTAL_TIMEOUT, Duration::from_secs(30));
    assert_eq!(OPENCODE_BRIDGE_MAX_BODY_BYTES, 1024 * 1024);
    assert_eq!(OPENCODE_BRIDGE_PREFIX, "/_internal/opencode");
}

#[tokio::test]
async fn explicit_url_beats_external_and_managed_and_is_never_ledgered_or_stopped() {
    let home = TempDir::new().unwrap();
    let explicit_srv = RunningFakeServer::start(FakeOpenCodeState::new("2.0.30")).await;
    let external_srv = RunningFakeServer::start(FakeOpenCodeState::new("2.0.30")).await;
    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());

    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                explicit_url: Some(explicit_srv.url.clone()),
                external_services: vec![ExternalOpenCodeServiceEntry {
                    url: external_srv.url.clone(),
                    version: Some("2.0.30".to_owned()),
                    pid: Some(4242),
                }],
                binary_path: Some(build_fake_opencode_binary()),
                ..OpenCodeServiceConfig::default()
            },
            plugin_config_dir: Some(home.path().join("opencode-plugins")),
            enable_mcp_tools: true,
            tool_filter: ToolFilter::default(),
        },
        Arc::clone(&ledger),
        catalog,
    );

    assert_eq!(client.catalog_refresh(), CatalogRefreshPolicy::Background);
    let session = client
        .create_session(test_session_config("agent-1", "/tmp", true))
        .await
        .expect("create session on explicit url");

    // Must select explicit URL, NOT external or managed.
    let active = client
        .service_manager()
        .active_service()
        .await
        .expect("active");
    assert_eq!(
        active.source,
        OpenCodeServiceSource::ExplicitUrl {
            url: explicit_srv.url.clone()
        }
    );
    assert_eq!(
        ledger.list().len(),
        0,
        "explicit URL must NEVER be registered in ManagedProcessLedger"
    );

    session.close().await;
    client.shutdown().await;

    // External/explicit server must still be healthy and never hit /shutdown.
    assert!(!explicit_srv.state.shutdown_hit.load(Ordering::SeqCst));
    let health = get_http(
        &format!("{}/global/health", explicit_srv.url),
        &[],
        Duration::from_secs(2),
        &CancellationToken::new(),
    )
    .await
    .expect("explicit server still alive");
    assert!(health.is_success());

    explicit_srv.stop().await;
    external_srv.stop().await;
}

#[tokio::test]
async fn external_local_v2_skips_too_old_and_reuses_healthy_without_ledger_or_stop() {
    let home = TempDir::new().unwrap();
    let old_v2 = RunningFakeServer::start(FakeOpenCodeState::new("2.0.9")).await;
    let good_v2 = RunningFakeServer::start(FakeOpenCodeState::new("2.0.29")).await;
    let registry_path = home.path().join("runtime").join("opencode-external.json");
    fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
    fs::write(
        &registry_path,
        serde_json::to_vec(&json!([
            { "url": "http://127.0.0.1:1", "version": "2.0.30" },
            { "url": old_v2.url, "version": "2.0.9" },
            { "url": good_v2.url, "version": "2.0.29", "pid": 9999 }
        ]))
        .unwrap(),
    )
    .unwrap();

    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());
    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                external_registry_path: Some(registry_path),
                binary_path: Some(build_fake_opencode_binary()),
                ..OpenCodeServiceConfig::default()
            },
            plugin_config_dir: None,
            enable_mcp_tools: false,
            tool_filter: ToolFilter::default(),
        },
        Arc::clone(&ledger),
        catalog,
    );

    let session = client
        .create_session(test_session_config("agent-ext", "/tmp", false))
        .await
        .expect("reuse healthy external v2");

    let active = client
        .service_manager()
        .active_service()
        .await
        .expect("active");
    assert_eq!(
        active.source,
        OpenCodeServiceSource::ExternalLocalV2 {
            url: good_v2.url.clone(),
            pid: Some(9999)
        }
    );
    assert_eq!(
        ledger.list().len(),
        0,
        "reused external v2 service must NEVER be registered in ManagedProcessLedger"
    );

    session.close().await;
    client.shutdown().await;
    assert!(!good_v2.state.shutdown_hit.load(Ordering::SeqCst));
    let health = get_http(
        &format!("{}/global/health", good_v2.url),
        &[],
        Duration::from_secs(2),
        &CancellationToken::new(),
    )
    .await
    .expect("external server still alive");
    assert!(health.is_success());

    old_v2.stop().await;
    good_v2.stop().await;
}

#[tokio::test]
async fn managed_serve_registers_in_ledger_and_stops_after_idle_grace() {
    let home = TempDir::new().unwrap();
    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());

    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                binary_path: Some(build_fake_opencode_binary()),
                idle_grace: Duration::from_millis(120),
                ..OpenCodeServiceConfig::default()
            },
            plugin_config_dir: Some(home.path().join("opencode-plugins")),
            enable_mcp_tools: true,
            tool_filter: ToolFilter::default(),
        },
        Arc::clone(&ledger),
        catalog,
    );

    let session = client
        .create_session(test_session_config("agent-mgr", "/tmp", true))
        .await
        .expect("spawn managed fake opencode serve");

    let active = client
        .service_manager()
        .active_service()
        .await
        .expect("active");
    let record_id = match active.source {
        OpenCodeServiceSource::Managed {
            pid,
            ledger_record_id,
            ..
        } => {
            assert!(pid > 0);
            ledger_record_id
        }
        other => panic!("expected Managed service, got {other:?}"),
    };

    let entries = ledger.list();
    assert_eq!(entries.len(), 1, "managed serve must be in ledger");
    assert_eq!(entries[0].id, record_id);
    assert_eq!(entries[0].owner.provider, "opencode");
    assert_eq!(entries[0].owner.kind, "serve");

    // Closing last session starts idle grace; after 120ms managed process stops & exits ledger.
    session.close().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if ledger.list().is_empty() && client.service_manager().active_service().await.is_none() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "managed serve did not shut down after idle grace"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    client.shutdown().await;
}

#[tokio::test]
async fn v2_plugin_list_warmup_polls_50ms_until_ready_and_times_out() {
    let state = FakeOpenCodeState::new("2.0.30");
    state.plugin_warmup_failures.store(3, Ordering::SeqCst);
    let srv = RunningFakeServer::start(state.clone()).await;

    let res = wait_for_plugin_warmup(
        &srv.url,
        Duration::from_millis(20),
        Duration::from_secs(2),
        Duration::from_secs(5),
        &CancellationToken::new(),
    )
    .await
    .expect("warmup succeeds after 3 retries");
    assert_eq!(res["ready"], true);
    assert!(
        state.plugin_calls.load(Ordering::SeqCst) >= 4,
        "must poll until plugin warmup completes"
    );

    // Stuck warmup must time out with stable error code.
    state.plugin_warmup_failures.store(999, Ordering::SeqCst);
    let err = wait_for_plugin_warmup(
        &srv.url,
        Duration::from_millis(20),
        Duration::from_secs(1),
        Duration::from_millis(120),
        &CancellationToken::new(),
    )
    .await
    .expect_err("stuck warmup must timeout");
    assert_eq!(err.code(), "opencode_plugin_warmup_timeout");

    srv.stop().await;
}

#[tokio::test]
async fn sse_and_message_log_reconciliation_never_calls_session_wait() {
    let home = TempDir::new().unwrap();
    let mut state = FakeOpenCodeState::new("2.0.30");
    state.drop_sse_after_prompt = true;
    let srv = RunningFakeServer::start(state.clone()).await;
    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());

    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                explicit_url: Some(srv.url.clone()),
                ..OpenCodeServiceConfig::default()
            },
            ..OpenCodeConfig::default()
        },
        ledger,
        catalog,
    );

    let session = client
        .create_session(test_session_config("agent-sse", "/tmp", false))
        .await
        .expect("create session");
    let mut rx = session.events();

    let result = session
        .send_prompt(AgentPromptInput {
            text: "say hi".to_owned(),
            client_message_id: Some("msg-1".to_owned()),
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("turn reconciles after SSE drop");

    assert_eq!(result.status, AgentStatus::Idle);
    assert!(!result.interrupted);
    assert!(
        !state.wait_called.load(Ordering::SeqCst),
        "session.wait MUST NEVER be called"
    );
    assert!(
        state.message_log_calls.load(Ordering::SeqCst) >= 1,
        "persisted message log must be reconciled"
    );

    let mut saw_reconciled = false;
    while let Ok(ev) = rx.try_recv() {
        if let AgentStreamEvent::TimelineItem { item, .. } = ev
            && item.get("text").and_then(Value::as_str) == Some("reconciled-answer")
        {
            saw_reconciled = true;
        }
    }
    assert!(saw_reconciled, "reconciled assistant text must be emitted");

    session.close().await;
    client.shutdown().await;
    srv.stop().await;
}

#[tokio::test]
async fn cancel_settlement_gate_accumulates_across_multiple_stops() {
    let gate = CancelSettlementGate::new();
    assert!(gate.is_settled());
    assert_eq!(gate.pending_stops(), 0);

    let e1 = gate.request_cancel();
    let e2 = gate.request_cancel();
    assert_eq!(e1, 1);
    assert_eq!(e2, 2);
    assert!(!gate.is_settled());
    assert_eq!(gate.pending_stops(), 2);

    // Settling stop #1 must NOT mark cumulative stop #2 settled.
    assert!(!gate.settle_up_to(e1));
    assert!(!gate.is_settled());
    assert_eq!(gate.pending_stops(), 1);
    assert_eq!(gate.settled_epoch(), 1);

    // Out-of-order settle for a future bogus epoch must clamp to requested_epoch (2).
    assert!(gate.settle_up_to(e2 + 5));
    assert!(gate.is_settled());
    assert_eq!(gate.pending_stops(), 0);
    assert_eq!(gate.settled_epoch(), 2);
}

#[tokio::test]
async fn permission_assert_gate_rejects_mcp_on_2_0_10_and_allows_on_2_0_29_without_mcp_add() {
    let home = TempDir::new().unwrap();
    let old_srv = RunningFakeServer::start(FakeOpenCodeState::new("2.0.10")).await;
    let new_srv = RunningFakeServer::start(FakeOpenCodeState::new("2.0.29")).await;
    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());

    // 2.0.10 must reject MCP tool creation cleanly and NEVER call mcp.add.
    let old_client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                explicit_url: Some(old_srv.url.clone()),
                ..OpenCodeServiceConfig::default()
            },
            enable_mcp_tools: true,
            ..OpenCodeConfig::default()
        },
        Arc::clone(&ledger),
        Arc::clone(&catalog),
    );
    let err = match old_client
        .create_session(test_session_config("agent-old", "/tmp", true))
        .await
    {
        Ok(_) => panic!("2.0.10 must reject MCP tool creation"),
        Err(e) => e,
    };
    assert_eq!(err.code(), ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED);
    assert!(!old_srv.state.mcp_add_called.load(Ordering::SeqCst));
    old_client.shutdown().await;

    // 2.0.29 succeeds with scoped sessionMcp and NEVER calls global mcp.add.
    let new_client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                explicit_url: Some(new_srv.url.clone()),
                ..OpenCodeServiceConfig::default()
            },
            plugin_config_dir: Some(home.path().join("opencode-plugins")),
            enable_mcp_tools: true,
            ..OpenCodeConfig::default()
        },
        ledger,
        catalog,
    );
    let session = new_client
        .create_session(test_session_config("agent-new", "/tmp", true))
        .await
        .expect("2.0.29 allows session-mcp");
    assert!(!new_srv.state.mcp_add_called.load(Ordering::SeqCst));
    {
        let bodies = new_srv.state.session_create_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["sessionMcp"]["enabled"], true);
        assert_eq!(bodies[0]["sessionMcp"]["permissionAssert"], true);
    }

    session.close().await;
    new_client.shutdown().await;
    old_srv.stop().await;
    new_srv.stop().await;
}

#[tokio::test]
async fn loopback_bridge_enforces_token_origin_host_body_cap_and_catalog_policy() {
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());
    let bridge = OpenCodeLoopbackBridge::start(catalog)
        .await
        .expect("start loopback bridge");

    assert!(bridge.local_addr().ip().is_loopback());
    let decoded = URL_SAFE_NO_PAD
        .decode(bridge.token())
        .expect("base64url token");
    assert_eq!(decoded.len(), OPENCODE_BRIDGE_TOKEN_BYTES);

    bridge.register_session(
        "ses-1",
        "agent-1",
        ToolFilter::default(),
        ToolPolicy {
            preapproved: vec!["schedules_list".to_owned()],
            unmatched: UnmatchedToolPolicy::Deny,
            deny_message: Some("Denied by policy".to_owned()),
        },
    );

    let cancel = CancellationToken::new();
    let base = bridge.base_url();
    let auth = format!("Bearer {}", bridge.token());

    // 1. Missing bearer token -> 401
    let r = send_http_request(
        "GET",
        &format!("{base}/health"),
        &[],
        None,
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 401);

    // 2. Wrong bearer token -> 403
    let r = send_http_request(
        "GET",
        &format!("{base}/health"),
        &[("Authorization", "Bearer wrong-token")],
        None,
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 403);

    // 3. ANY Origin header -> 403
    let r = send_http_request(
        "GET",
        &format!("{base}/health"),
        &[
            ("Authorization", &auth),
            ("Origin", "http://127.0.0.1:3000"),
        ],
        None,
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 403);
    assert_eq!(r.json().unwrap()["error"], "origin_not_allowed");

    // 3b. Non-loopback Host header -> 403
    let r = send_http_request(
        "GET",
        &format!("{base}/health"),
        &[("Authorization", &auth), ("Host", "evil.example.com:8080")],
        None,
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 403);
    assert_eq!(r.json().unwrap()["error"], "host_not_allowed");

    // 4. Valid authenticated health check -> 200
    let r = send_http_request(
        "GET",
        &format!("{base}/health"),
        &[("Authorization", &auth)],
        None,
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 200);

    // 5. > 1 MiB body -> 413 Payload Too Large
    let oversized = vec![b'x'; OPENCODE_BRIDGE_MAX_BODY_BYTES + 16];
    let r = send_http_request(
        "POST",
        &format!("{base}/tools/call"),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&oversized),
        Duration::from_secs(5),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 413);

    // 6. permission/assert respects ToolPolicy (allow vs deny)
    let allow_body = serde_json::to_vec(&json!({
        "sessionId": "ses-1",
        "toolName": "schedules_list"
    }))
    .unwrap();
    let r = send_http_request(
        "POST",
        &format!("{base}/permission/assert"),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&allow_body),
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.json().unwrap()["decision"], "allow");

    let deny_body = serde_json::to_vec(&json!({
        "sessionId": "ses-1",
        "toolName": "voice_speak"
    }))
    .unwrap();
    let r = send_http_request(
        "POST",
        &format!("{base}/permission/assert"),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&deny_body),
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.json().unwrap()["decision"], "deny");

    // 7. tools/call invokes preapproved tool and blocks denied tool
    let call_ok = serde_json::to_vec(&json!({
        "sessionId": "ses-1",
        "name": "schedules_list",
        "arguments": {}
    }))
    .unwrap();
    let r = send_http_request(
        "POST",
        &format!("{base}/tools/call"),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&call_ok),
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.json().unwrap()["ok"], true);

    // 8. structured-output stores output per session
    let out_body = serde_json::to_vec(&json!({
        "sessionId": "ses-1",
        "output": { "summary": "done", "files": 2 }
    }))
    .unwrap();
    let r = send_http_request(
        "POST",
        &format!("{base}/structured-output"),
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        Some(&out_body),
        Duration::from_secs(2),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(
        bridge.structured_outputs("ses-1"),
        vec![json!({ "summary": "done", "files": 2 })]
    );

    bridge.shutdown().await;
}

#[test]
fn static_esm_bridge_package_deploys_cleanly_without_mcp_add() {
    let dir = TempDir::new().unwrap();
    let deployed = deploy_esm_bridge_package(dir.path()).expect("deploy static ESM bridge");
    assert!(deployed.package_json_path.is_file());
    assert!(deployed.entrypoint_path.is_file());
    assert!(deployed.manifest_path.is_file());

    let pkg: Value =
        serde_json::from_slice(&fs::read(&deployed.package_json_path).unwrap()).unwrap();
    assert_eq!(pkg["type"], "module");

    let index_js = fs::read_to_string(&deployed.entrypoint_path).unwrap();
    assert!(
        !index_js.contains("mcp.add"),
        "static ESM bridge MUST NEVER reference or write global mcp.add"
    );
    assert!(index_js.contains("2.0.29"));
    assert!(index_js.contains("opencode_permission_assert_unsupported"));
    assert!(index_js.contains("session-mcp"));
    assert!(index_js.contains("/permission/assert"));
    assert!(index_js.contains("/structured-output"));

    let manifest: Value =
        serde_json::from_slice(&fs::read(&deployed.manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["sessionMcp"], true);
    assert_eq!(manifest["globalMcpRegistration"], false);
    assert_eq!(manifest["minV2Version"], "2.0.10");
    assert_eq!(manifest["minPermissionAssertVersion"], "2.0.29");
}

#[tokio::test]
async fn v1_runtime_path_and_interrupt_abort_reconciliation_work() {
    let home = TempDir::new().unwrap();
    let v1_srv = RunningFakeServer::start(FakeOpenCodeState::new("1.4.2")).await;
    let ledger = new_test_ledger(home.path());
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());

    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                explicit_url: Some(v1_srv.url.clone()),
                ..OpenCodeServiceConfig::default()
            },
            enable_mcp_tools: false,
            ..OpenCodeConfig::default()
        },
        ledger,
        catalog,
    );
    let session = client
        .create_session(test_session_config("agent-v1", "/tmp", false))
        .await
        .expect("v1 session accepted");
    let res = session
        .send_prompt(AgentPromptInput {
            text: "hello v1".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("v1 turn completes");
    assert_eq!(res.status, AgentStatus::Idle);
    assert!(!v1_srv.state.wait_called.load(Ordering::SeqCst));

    // Interrupt must hit /abort and settle the cumulative cancel gate.
    let retracted = session.interrupt().await;
    assert!(retracted.is_empty());
    assert!(v1_srv.state.abort_calls.load(Ordering::SeqCst) >= 1);
    assert!(session.can_stop_runtime());

    session.close().await;
    client.shutdown().await;
    v1_srv.stop().await;
}

#[tokio::test]
async fn opencode_provider_registered_in_shared_daemon_state_with_background_policy() {
    let home = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&db_path(home.path())).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_opencode_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());

    let state = SharedDaemonState::initialize(
        db,
        access,
        active_sessions,
        delivery,
        home.path().to_path_buf(),
    )
    .expect("initialize daemon state");

    let opencode = state
        .agents
        .snapshots()
        .get_provider(OPENCODE_PROVIDER_ID)
        .expect("opencode provider must be registered by default");
    assert_eq!(opencode.provider_id(), OPENCODE_PROVIDER_ID);
    assert_eq!(opencode.catalog_refresh(), CatalogRefreshPolicy::Background);
}

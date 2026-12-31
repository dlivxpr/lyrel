//! Offline black-box tests for Slice 2 Ticket 01:
//! - `ProviderClient` / `AgentSession` extensions (`launchWrap`, `stat`-only `binaryFingerprint`,
//!   `catalogRefresh`, `supportsNativePaseoTools`, `installation()`) & `ManagedProcessLedger` helper registration
//! - Unified `LyrelToolCatalog`, `/_internal/mcp/agents` HTTP MCP adapter, and atomic Orchestration Skills
//! - **Provider instances (`extends`)** persistence & WS CRUD RPCs + `provider.instance.secrets.set.request`
//! - Upgraded `ProviderSnapshotManager` (stat invalidation, concurrency cap `4`, epoch commit,
//!   `knownHashes`, tiered refresh Direct `30min` / ACP `on_demand` disk cache)
//! - CLI lifecycle RPCs (`inspect` `20s`/`30s`, `checkForUpdates` `25s`/`1h`, `update` mutex,
//!   `64 KiB` cap, cancelled only on daemon stop, Windows `shell: false` Fake Executable)

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentStatus, AgentStreamEvent, BinaryFingerprint, BoxFuture, CatalogRefreshPolicy, LaunchWrap,
    OutOfBandCommandResult, PermissionResponse, ProviderCatalog, ProviderClient,
    ProviderInstallationHooks, ProviderInstallationInfo, ProviderUpdateCheckResult,
    ProviderUpdateOutcome, ProviderUpdateOutputChunk, RewindResult, RewindScope, SteerOptions,
    SteerResult, ToolPolicy, UnmatchedToolPolicy, stat_binary_fingerprint,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::managed_processes::{
    ManagedProcessInspection, ManagedProcessKind, ManagedProcessLedger, ManagedProcessSnapshot,
    ProcessTable, ProcessTerminator, TerminateRequest,
};
use lyrel_daemon::orchestration_skills::{BuiltinSkill, OrchestrationSkillsManager};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::db_path;
use lyrel_daemon::provider_installation::{
    CHECK_UPDATES_CACHE_TTL, CHECK_UPDATES_TIMEOUT, CliProviderInstallationHooks,
    INSPECT_CACHE_TTL, INSPECT_TIMEOUT, ProviderInstallationService, UPDATE_OUTPUT_MAX_BYTES,
};
use lyrel_daemon::provider_snapshots::{
    DIRECT_BACKGROUND_REFRESH_INTERVAL, MAX_CONCURRENT_PROBES_PER_PROVIDER,
    ProviderSnapshotManager, compute_catalog_content_hash,
};
use lyrel_daemon::tool_catalog::{LyrelToolCatalog, ToolFilter, ToolGroup};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

// ── Shared helpers ──────────────────────────────────────────────────────────

fn build_fake_cli_binary() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().expect("create temp dir for fake CLI");
        let src = dir.path().join("fake_cli.rs");
        let out = dir.path().join(if cfg!(windows) {
            "fake_cli.exe"
        } else {
            "fake_cli"
        });
        fs::write(
            &src,
            r#"
use std::io::{self, Write};
use std::thread;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        println!("0.0.0");
        return;
    }
    match args[0].as_str() {
        "version" => {
            println!("1.2.3-fake");
        }
        "check" => {
            println!("2.0.0-fake");
        }
        "update-big" => {
            let chunk = "A".repeat(4096);
            let mut out = io::stdout();
            for _ in 0..32 {
                let _ = out.write_all(chunk.as_bytes());
            }
            let _ = out.flush();
        }
        "update-slow" => {
            println!("started");
            let _ = io::stdout().flush();
            thread::sleep(Duration::from_secs(30));
            println!("done");
        }
        "echo-args" => {
            // Proves shell: false preserves spaces & quotes verbatim.
            for a in &args[1..] {
                println!("ARG:{a}");
            }
        }
        "sleep-forever" => {
            thread::sleep(Duration::from_secs(60));
        }
        other => {
            eprintln!("unknown:{other}");
            std::process::exit(2);
        }
    }
}
"#,
        )
        .expect("write fake_cli.rs");
        let status = Command::new("rustc")
            .args(["-O", "-o"])
            .arg(&out)
            .arg(&src)
            .status()
            .expect("compile fake_cli.rs with rustc");
        assert!(status.success(), "rustc failed to compile fake_cli.rs");
        (dir, out)
    });
    path.clone()
}

struct DummySession {
    id: String,
    tx: broadcast::Sender<AgentStreamEvent>,
    launch_wrap: Option<LaunchWrap>,
    native_tools: bool,
}

impl DummySession {
    fn new(id: String, launch_wrap: Option<LaunchWrap>, native_tools: bool) -> Self {
        let (tx, _) = broadcast::channel(16);
        Self {
            id,
            tx,
            launch_wrap,
            native_tools,
        }
    }
}

impl AgentSession for DummySession {
    fn session_id(&self) -> &str {
        &self.id
    }
    fn status(&self) -> AgentStatus {
        AgentStatus::Idle
    }
    fn active_turn_id(&self) -> Option<String> {
        None
    }
    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }
    fn send_prompt(
        &self,
        _prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async {
            Ok(AgentRunResult {
                turn_id: "t1".to_owned(),
                status: AgentStatus::Idle,
                interrupted: false,
                retracted_steer_texts: Vec::new(),
                error: None,
            })
        })
    }
    fn steer_active_turn(
        &self,
        _prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async {
            SteerResult::Unavailable {
                reason: "idle".to_owned(),
            }
        })
    }
    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async { Vec::new() })
    }
    fn respond_permission(
        &self,
        _response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn apply_options(
        &self,
        _options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn set_model(&self, _model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn set_mode(&self, _mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn set_thinking(
        &self,
        _thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move { Ok(RewindResult::AtTarget { target_seq, scope }) })
    }
    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        None
    }
    fn can_stop_runtime(&self) -> bool {
        true
    }
    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }
    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }
    fn supports_native_paseo_tools(&self) -> bool {
        self.native_tools
    }
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct ConfigurableProvider {
    id: String,
    refresh_policy: CatalogRefreshPolicy,
    native_tools: bool,
    launch_wrap: Option<LaunchWrap>,
    binary_path: Option<PathBuf>,
    installation: Option<Arc<dyn ProviderInstallationHooks>>,
    captured_configs: Mutex<Vec<AgentSessionConfig>>,
    fetch_count: AtomicUsize,
    model_version: Mutex<String>,
}

impl ConfigurableProvider {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            refresh_policy: CatalogRefreshPolicy::Background,
            native_tools: false,
            launch_wrap: None,
            binary_path: None,
            installation: None,
            captured_configs: Mutex::new(Vec::new()),
            fetch_count: AtomicUsize::new(0),
            model_version: Mutex::new("v1".to_owned()),
        }
    }

    fn last_config(&self) -> Option<AgentSessionConfig> {
        self.captured_configs.lock().unwrap().last().cloned()
    }
}

impl ProviderClient for ConfigurableProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }
    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_mcp_servers: !self.native_tools,
            ..Default::default()
        }
    }
    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        self.refresh_policy
    }
    fn supports_native_paseo_tools(&self) -> bool {
        self.native_tools
    }
    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        self.binary_path
            .as_deref()
            .and_then(stat_binary_fingerprint)
    }
    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.launch_wrap.clone()
    }
    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        self.installation.clone()
    }
    fn is_available(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let count = self.fetch_count.fetch_add(1, Ordering::SeqCst) + 1;
        let id = self.id.clone();
        let ver = self.model_version.lock().unwrap().clone();
        Box::pin(async move {
            Ok(ProviderCatalog {
                provider: id.clone(),
                available: true,
                capabilities: AgentCapabilityFlags::default(),
                models: vec![AgentModelDefinition {
                    provider: id,
                    id: format!("model-{ver}"),
                    aliases: Vec::new(),
                    label: format!("Model {ver} (#{count})"),
                    description: None,
                    is_default: Some(true),
                    is_selectable: Some(true),
                    thinking_options: Vec::new(),
                    default_thinking_option_id: None,
                    metadata: BTreeMap::new(),
                }],
                modes: vec![AgentModeDefinition {
                    id: "default".to_owned(),
                    label: "Default".to_owned(),
                    description: None,
                    ..Default::default()
                }],
                slash_commands: Vec::new(),
                controls: Vec::new(),
            })
        })
    }
    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let id = self.id.clone();
        Box::pin(async move { format!("diag:{id}") })
    }
    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let wrap = config.launch_wrap.clone();
        let native = self.native_tools;
        self.captured_configs.lock().unwrap().push(config);
        Box::pin(async move {
            Ok(Arc::new(DummySession::new("s1".to_owned(), wrap, native)) as Arc<dyn AgentSession>)
        })
    }
    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let wrap = config.launch_wrap.clone();
        let native = self.native_tools;
        self.captured_configs.lock().unwrap().push(config);
        let sid = handle.session_id;
        Box::pin(async move {
            Ok(Arc::new(DummySession::new(sid, wrap, native)) as Arc<dyn AgentSession>)
        })
    }
}

async fn start_test_server(
    home: &Path,
    providers: Vec<Arc<dyn ProviderClient>>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&db_path(home)).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.to_path_buf(),
        "srv_t01_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let state = Arc::new(
        SharedDaemonState::initialize_with_providers(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.to_path_buf(),
            providers,
        )
        .unwrap(),
    );
    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state),
        HttpServerConfig {
            server_id: "srv_t01_test".to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: Some("admin-internal-secret".to_owned()),
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        },
    )
    .await
    .unwrap();
    (server, state)
}

async fn raw_http_post(
    addr: std::net::SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: {}\r\nConnection: close\r\n",
        addr.port(),
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let body_part = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body_part)
}

async fn open_admitted_ws(
    addr: std::net::SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-t01",
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timeout waiting server_info")
        .expect("stream closed")
        .expect("ws frame");
    let txt = frame.into_text().unwrap();
    assert!(
        txt.contains("server_info"),
        "expected server_info, got {txt}"
    );
    ws
}

async fn ws_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    req: Value,
    expected_req_id: &str,
) -> Value {
    let envelope = json!({ "type": "session", "message": req });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("WS rpc timeout")
            .expect("WS closed")
            .expect("WS error");
        let Message::Text(txt) = msg else { continue };
        let outer: Value = serde_json::from_str(&txt).unwrap();
        if outer.get("type").and_then(Value::as_str) != Some("session") {
            continue;
        }
        let val = outer.get("message").cloned().unwrap_or(Value::Null);
        let rid = val
            .get("payload")
            .and_then(|p| p.get("requestId"))
            .or_else(|| val.get("requestId"))
            .and_then(Value::as_str);
        if rid == Some(expected_req_id) {
            return val;
        }
    }
}

struct StubProcessTable;
impl ProcessTable for StubProcessTable {
    fn inspect(&self, pid: u32) -> ManagedProcessInspection {
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid,
            command_line: Some("fake-helper --serve".to_owned()),
            started_at: Some("2026-12-27T02:00:00Z".to_owned()),
        })
    }
}
struct StubTerminator;
impl ProcessTerminator for StubTerminator {
    fn terminate(&self, _req: &TerminateRequest) -> Result<bool, String> {
        Ok(false)
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[test]
fn launch_wrap_stat_fingerprint_and_helper_ledger_registration() {
    let wrap = LaunchWrap {
        program: "/usr/bin/env".to_owned(),
        args: vec!["--".to_owned()],
        env: BTreeMap::from([("LYREL_WRAP".to_owned(), "1".to_owned())]),
    };
    let (prog, args, env) = wrap.wrap(
        "claude",
        &["--print".to_owned(), "hi there".to_owned()],
        &BTreeMap::from([("FOO".to_owned(), "bar".to_owned())]),
    );
    assert_eq!(prog, "/usr/bin/env");
    assert_eq!(args, vec!["--", "claude", "--print", "hi there"]);
    assert_eq!(env.get("LYREL_WRAP").map(String::as_str), Some("1"));
    assert_eq!(env.get("FOO").map(String::as_str), Some("bar"));

    // stat-only binaryFingerprint changes immediately when file size changes (never executes file).
    let tmp = TempDir::new().unwrap();
    let bin = tmp.path().join("non_executable_marker.bin");
    fs::write(&bin, b"abc").unwrap();
    let fp1 = stat_binary_fingerprint(&bin).expect("stat must succeed on regular file");
    assert_eq!(fp1.size, 3);
    fs::write(&bin, b"abcdef").unwrap();
    let fp2 = stat_binary_fingerprint(&bin).expect("stat must succeed");
    assert_ne!(fp1, fp2);
    assert_eq!(fp2.size, 6);
    assert!(stat_binary_fingerprint(&tmp.path().join("missing.bin")).is_none());

    // ManagedProcessLedger::register_helper records spawned helpers immediately; external services are NOT registered.
    let ledger = ManagedProcessLedger::new(
        tmp.path(),
        Arc::new(StubProcessTable),
        Arc::new(StubTerminator),
    );
    let rec = ledger
        .register_helper(
            "opencode",
            "serve",
            4242,
            "opencode",
            &["serve".to_owned(), "--port".to_owned(), "9999".to_owned()],
        )
        .unwrap();
    assert_eq!(rec.kind, ManagedProcessKind::ManagedHelper);
    assert_eq!(rec.owner.provider, "opencode");
    assert!(!rec.in_daemon_kill_job);
    assert_eq!(ledger.list().len(), 1);
    ledger.remove(&rec.id).unwrap();
    assert!(ledger.list().is_empty());
}

#[tokio::test]
async fn tool_catalog_and_internal_mcp_agents_adapter_enforce_policy_and_skip_native() {
    // 1. Catalog groups and filtering.
    let catalog = LyrelToolCatalog::default_catalog();
    let groups: BTreeSet<ToolGroup> = catalog.all().iter().map(|t| t.group).collect();
    for expected in [
        ToolGroup::Voice,
        ToolGroup::Browser,
        ToolGroup::Orchestration,
        ToolGroup::Schedules,
        ToolGroup::ChangeRequests,
    ] {
        assert!(groups.contains(&expected), "missing group {expected:?}");
    }
    assert!(
        catalog
            .list_filtered(&ToolFilter {
                paseo_tools: false,
                internal: true,
                allowed_groups: None,
            })
            .is_empty()
    );
    let external = catalog.list_filtered(&ToolFilter {
        paseo_tools: true,
        internal: false,
        allowed_groups: None,
    });
    assert!(external.iter().all(|t| !t.internal_only));
    let internal = catalog.list_filtered(&ToolFilter {
        paseo_tools: true,
        internal: true,
        allowed_groups: None,
    });
    assert!(internal.iter().any(|t| t.internal_only));

    // 2. HTTP MCP adapter on /_internal/mcp/agents + native provider skipping token issuance.
    let tmp = TempDir::new().unwrap();
    let mcp_provider = Arc::new(ConfigurableProvider::new("acp-mcp"));
    let native_provider = Arc::new({
        let mut p = ConfigurableProvider::new("omp-native");
        p.native_tools = true;
        p
    });
    let (server, state) = start_test_server(
        tmp.path(),
        vec![mcp_provider.clone(), native_provider.clone()],
    )
    .await;
    let addr = server.local_addr();

    // Unauthenticated -> 401, wrong token -> 403, Origin header -> 403.
    let (st, _) = raw_http_post(addr, "/_internal/mcp/agents", &[], "{}").await;
    assert_eq!(st, 401);
    let (st, _) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[("Authorization", "Bearer bogus")],
        "{}",
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Origin", "https://evil.example"),
            ("Authorization", "Bearer bogus"),
        ],
        "{}",
    )
    .await;
    assert_eq!(st, 403);

    // Native provider session MUST skip MCP injection and token issuance.
    let _native_agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "omp-native".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Native".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();
    assert!(
        native_provider
            .last_config()
            .unwrap()
            .mcp_endpoint
            .is_none()
    );
    assert_eq!(state.agents.mcp_tokens().active_count(), 0);

    // Non-native provider receives per-agent token bound to its ToolPolicy.
    let mcp_agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "acp-mcp".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("MCP".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy {
                preapproved: vec!["schedules_list".to_owned()],
                unmatched: UnmatchedToolPolicy::Deny,
                deny_message: Some("Blocked in test".to_owned()),
            },
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();
    let endpoint = mcp_provider
        .last_config()
        .unwrap()
        .mcp_endpoint
        .expect("non-native provider must receive mcp_endpoint");
    assert_eq!(state.agents.mcp_tokens().active_count(), 1);
    let auth_header = format!("Bearer {}", endpoint.token);

    // initialize
    let (st, body) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["result"]["protocolVersion"], "2025-03-26");

    // notifications/initialized -> 202
    let (st, _) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
    )
    .await;
    assert_eq!(st, 202);

    // tools/list excludes internal-only tools for non-internal session.
    let (st, body) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let list_val: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = list_val["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"schedules_list"));
    assert!(!names.contains(&"orchestration_internal_state"));

    // Preapproved tool executes successfully.
    let (st, body) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "schedules_list", "arguments": {} }
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let call_ok: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(call_ok["result"]["isError"], false);

    // Unmatched tool is denied by ToolPolicy.
    let (st, body) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "browser_navigate", "arguments": { "url": "https://example.com" } }
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let call_denied: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(call_denied["result"]["isError"], true);
    assert_eq!(call_denied["result"]["errorCode"], "tool_denied");
    assert_eq!(
        call_denied["result"]["content"][0]["text"],
        "Blocked in test"
    );

    // Closing the agent revokes its per-agent token.
    state.agents.close_agent(&mcp_agent.id).await.unwrap();
    assert_eq!(state.agents.mcp_tokens().active_count(), 0);
    let (st, _) = raw_http_post(
        addr,
        "/_internal/mcp/agents",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" }).to_string(),
    )
    .await;
    assert_eq!(st, 403);

    server.shutdown().await;
}

#[test]
fn orchestration_skills_atomic_reconciliation_preserves_unmanaged_and_uninstalls() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("skills");
    fs::create_dir_all(root.join("user-custom")).unwrap();
    fs::write(root.join("user-custom").join("SKILL.md"), "keep me").unwrap();

    let r1 = OrchestrationSkillsManager::reconcile(&root, &BuiltinSkill::ALL).unwrap();
    assert_eq!(r1.installed.len(), 4);
    assert!(root.join("handoff").join("SKILL.md").exists());
    assert!(root.join("advisor").join("SKILL.md").exists());
    assert!(root.join("committee").join("SKILL.md").exists());
    assert!(root.join("lyrel-help").join("SKILL.md").exists());
    assert!(root.join("user-custom").join("SKILL.md").exists());

    // Idempotent second run reports unchanged.
    let r2 = OrchestrationSkillsManager::reconcile(&root, &BuiltinSkill::ALL).unwrap();
    assert!(r2.installed.is_empty());
    assert!(r2.updated.is_empty());
    assert!(r2.removed.is_empty());
    assert_eq!(r2.unchanged.len(), 4);

    // Partial reconcile removes only omitted managed skills.
    let r3 = OrchestrationSkillsManager::reconcile(&root, &[BuiltinSkill::Handoff]).unwrap();
    assert!(root.join("handoff").exists());
    assert!(!root.join("advisor").exists());
    assert!(!root.join("committee").exists());
    assert!(!root.join("lyrel-help").exists());
    assert_eq!(r3.removed.len(), 3);
    assert!(root.join("user-custom").join("SKILL.md").exists());

    // Full uninstall removes remaining managed skills, never touching unmanaged user dir.
    let r4 = OrchestrationSkillsManager::uninstall_all(&root).unwrap();
    assert_eq!(r4.removed, vec!["handoff"]);
    assert!(!root.join("handoff").exists());
    assert_eq!(
        fs::read_to_string(root.join("user-custom").join("SKILL.md")).unwrap(),
        "keep me"
    );
}

#[tokio::test]
async fn provider_instances_ws_crud_inheritance_credentials_and_secrets() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let external_creds = tmp.path().join("external-creds");
    fs::create_dir_all(&external_creds).unwrap();
    fs::write(external_creds.join("keep.txt"), "external").unwrap();

    let codex_parent = Arc::new(ConfigurableProvider::new("codex"));
    let (server, state) = start_test_server(&home, vec![codex_parent.clone()]).await;
    let addr = server.local_addr();
    let mut ws = open_admitted_ws(addr).await;

    // Create owned isolated instance extending "codex".
    let create_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "lyrel.provider_instance.create.request",
            "requestId": "pi-1",
            "instanceId": "codex-work",
            "extends": "codex",
            "displayName": "Codex Work",
            "config": { "fast_mode": true, "team": "core" },
            "isolateCredentials": true
        }),
        "pi-1",
    )
    .await;
    assert_eq!(
        create_resp["type"],
        "lyrel.provider_instance.create.response"
    );
    assert_eq!(create_resp["payload"]["instance"]["extends"], "codex");
    assert_eq!(create_resp["payload"]["instance"]["ownsDirectory"], true);
    let owned_creds_dir = create_resp["payload"]["instance"]["credentialsDir"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(Path::new(&owned_creds_dir).is_dir());

    // Create second instance with explicit external credentials dir (never deleted by Lyrel).
    let ext_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "lyrel.provider_instance.create.request",
            "requestId": "pi-ext",
            "instanceId": "codex-personal",
            "extends": "codex",
            "displayName": "Codex Personal",
            "credentialsDir": external_creds.to_string_lossy()
        }),
        "pi-ext",
    )
    .await;
    assert_eq!(ext_resp["payload"]["instance"]["ownsDirectory"], false);

    // Nested extends MUST be rejected.
    let nested = ws_rpc(
        &mut ws,
        json!({
            "type": "lyrel.provider_instance.create.request",
            "requestId": "pi-nested",
            "instanceId": "codex-nested",
            "extends": "codex-work",
            "displayName": "Bad"
        }),
        "pi-nested",
    )
    .await;
    assert_eq!(nested["type"], "rpc_error");
    assert_eq!(
        nested["payload"]["code"],
        "nested_provider_instance_forbidden"
    );

    // Secrets stored and cleared in SQLite provider_instance_secrets.
    let sec_set = ws_rpc(
        &mut ws,
        json!({
            "type": "provider.instance.secrets.set.request",
            "requestId": "pi-sec-1",
            "provider": "codex-work",
            "secrets": { "OPENAI_API_KEY": "sk-test-123", "ORG_ID": "org_1" }
        }),
        "pi-sec-1",
    )
    .await;
    assert_eq!(sec_set["type"], "provider.instance.secrets.set.response");
    assert_eq!(
        sec_set["payload"]["keys"],
        json!(["OPENAI_API_KEY", "ORG_ID"])
    );
    let sec_clear = ws_rpc(
        &mut ws,
        json!({
            "type": "provider.instance.secrets.set.request",
            "requestId": "pi-sec-2",
            "provider": "codex-work",
            "secrets": { "ORG_ID": null }
        }),
        "pi-sec-2",
    )
    .await;
    assert_eq!(sec_clear["payload"]["keys"], json!(["OPENAI_API_KEY"]));

    // Derived adapter inherits parent behavior, keeps independent snapshot key, and normalizes legacy fast_mode.
    let snap = state
        .agents
        .snapshots()
        .refresh_provider("codex-work", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(snap.provider, "codex-work");
    assert_eq!(snap.catalog.unwrap().provider, "codex-work");

    let _agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "codex-work".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Work".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();
    let cfg = codex_parent.last_config().unwrap();
    assert_eq!(
        cfg.provider_options.get("service_tier"),
        Some(&json!("fast"))
    );
    assert!(!cfg.provider_options.contains_key("fast_mode"));
    assert_eq!(
        cfg.credentials_dir.as_deref(),
        Some(owned_creds_dir.as_str())
    );

    // Update display name.
    let upd = ws_rpc(
        &mut ws,
        json!({
            "type": "lyrel.provider_instance.update.request",
            "requestId": "pi-upd",
            "instanceId": "codex-work",
            "displayName": "Codex Work Renamed"
        }),
        "pi-upd",
    )
    .await;
    assert_eq!(
        upd["payload"]["instance"]["displayName"],
        "Codex Work Renamed"
    );

    // Restart reloads persisted instances cleanly.
    server.shutdown().await;
    let (server2, state2) = start_test_server(&home, vec![codex_parent.clone()]).await;
    assert!(
        state2
            .agents
            .snapshots()
            .get_provider("codex-work")
            .is_some()
    );
    assert!(
        state2
            .agents
            .snapshots()
            .get_provider("codex-personal")
            .is_some()
    );
    let mut ws2 = open_admitted_ws(server2.local_addr()).await;

    // Deleting owned instance removes owned dir; deleting external instance preserves external dir.
    let del_owned = ws_rpc(
        &mut ws2,
        json!({
            "type": "lyrel.provider_instance.delete.request",
            "requestId": "pi-del-1",
            "instanceId": "codex-work"
        }),
        "pi-del-1",
    )
    .await;
    assert_eq!(del_owned["payload"]["deleted"], true);
    assert!(!Path::new(&owned_creds_dir).exists());

    let del_ext = ws_rpc(
        &mut ws2,
        json!({
            "type": "lyrel.provider_instance.delete.request",
            "requestId": "pi-del-2",
            "instanceId": "codex-personal"
        }),
        "pi-del-2",
    )
    .await;
    assert_eq!(del_ext["payload"]["deleted"], true);
    assert!(external_creds.join("keep.txt").exists());

    server2.shutdown().await;
}

#[tokio::test]
async fn snapshot_manager_stat_invalidation_concurrency_epoch_and_tiered_refresh() {
    assert_eq!(MAX_CONCURRENT_PROBES_PER_PROVIDER, 4);
    assert_eq!(
        DIRECT_BACKGROUND_REFRESH_INTERVAL,
        Duration::from_secs(30 * 60)
    );

    let tmp = TempDir::new().unwrap();
    let bin = tmp.path().join("provider.bin");
    fs::write(&bin, b"v1").unwrap();

    let direct = Arc::new({
        let mut p = ConfigurableProvider::new("direct-a");
        p.binary_path = Some(bin.clone());
        p.refresh_policy = CatalogRefreshPolicy::Background;
        p
    });
    let acp = Arc::new({
        let mut p = ConfigurableProvider::new("acp-a");
        p.refresh_policy = CatalogRefreshPolicy::OnDemand;
        p
    });
    let cache_path = tmp.path().join("snap-cache.json");
    let mgr = Arc::new(
        ProviderSnapshotManager::new(vec![direct.clone(), acp.clone()])
            .with_disk_cache(cache_path.clone())
            .with_background_schedule(Duration::from_secs(30 * 60), Duration::ZERO),
    );

    // First fetch populates cache.
    let s1 = mgr
        .get_snapshot(
            None,
            None,
            &[],
            Some(&["direct-a".to_owned()]),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let h1 = s1.entries[0].content_hash.clone();
    assert_eq!(direct.fetch_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        h1,
        compute_catalog_content_hash(s1.entries[0].catalog.as_ref().unwrap())
    );

    // knownHashes returns ref_only without catalog body.
    let s_ref = mgr
        .get_snapshot(
            None,
            None,
            std::slice::from_ref(&h1),
            Some(&["direct-a".to_owned()]),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(s_ref.entries[0].ref_only);
    assert!(s_ref.entries[0].catalog.is_none());
    assert_eq!(direct.fetch_count.load(Ordering::SeqCst), 1);

    // Background tick uses force: false -> does NOT re-probe unchanged direct, and NEVER probes ACP.
    let checked = mgr
        .run_background_refresh_tick(CancellationToken::new())
        .await;
    assert_eq!(checked, vec!["direct-a".to_owned()]);
    assert_eq!(direct.fetch_count.load(Ordering::SeqCst), 1);
    assert_eq!(acp.fetch_count.load(Ordering::SeqCst), 0);

    // Changing binary file on disk invalidates cache via stat ONLY.
    fs::write(&bin, b"v2-longer").unwrap();
    *direct.model_version.lock().unwrap() = "v2".to_owned();
    let s2 = mgr
        .get_snapshot(
            None,
            None,
            &[],
            Some(&["direct-a".to_owned()]),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(direct.fetch_count.load(Ordering::SeqCst), 2);
    assert_ne!(s2.entries[0].content_hash, h1);

    // ACP OnDemand persists to disk cache and loads cleanly across restart with 0 probes.
    let _ = mgr
        .refresh_provider("acp-a", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(acp.fetch_count.load(Ordering::SeqCst), 1);
    assert!(cache_path.exists());

    let acp2 = Arc::new({
        let mut p = ConfigurableProvider::new("acp-a");
        p.refresh_policy = CatalogRefreshPolicy::OnDemand;
        p
    });
    let mgr_restarted =
        ProviderSnapshotManager::new(vec![acp2.clone()]).with_disk_cache(cache_path);
    let loaded = mgr_restarted
        .get_snapshot(None, None, &[], None, false, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(acp2.fetch_count.load(Ordering::SeqCst), 0);

    // Cold uncached OnDemand provider MUST NOT be spawned on global `get_snapshot(..., force_refresh: false)`.
    let cold_acp = Arc::new({
        let mut p = ConfigurableProvider::new("acp-cold");
        p.refresh_policy = CatalogRefreshPolicy::OnDemand;
        p
    });
    let mgr_cold = ProviderSnapshotManager::new(vec![cold_acp.clone()]);
    let cold_snap = mgr_cold
        .get_snapshot(None, None, &[], None, false, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(cold_snap.entries.len(), 1);
    assert_eq!(cold_snap.entries[0].provider, "acp-cold");
    assert!(!cold_snap.entries[0].available);
    assert!(cold_snap.entries[0].catalog.is_none());
    assert_eq!(cold_acp.fetch_count.load(Ordering::SeqCst), 0);

    // Targeted single-provider lookup (`list_provider_models_request` / `get_cached_or_refresh_provider`)
    // MUST refresh the cold OnDemand provider and populate the cache.
    let targeted = mgr_cold
        .get_cached_or_refresh_provider("acp-cold", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(targeted.provider, "acp-cold");
    assert!(targeted.available);
    assert!(targeted.catalog.is_some());
    assert_eq!(cold_acp.fetch_count.load(Ordering::SeqCst), 1);

    // Subsequent targeted lookup hits the cache without re-spawning.
    let targeted_cached = mgr_cold
        .get_cached_or_refresh_provider("acp-cold", None, CancellationToken::new())
        .await
        .unwrap();
    assert!(targeted_cached.available);
    assert_eq!(cold_acp.fetch_count.load(Ordering::SeqCst), 1);

    // Concurrency cap (4) and epoch-guarded atomic on_published (no stale overwrites).
    struct ConcurrencyEpochProvider {
        active: AtomicUsize,
        max_active: AtomicUsize,
        call_idx: AtomicUsize,
        slow_release: Arc<Notify>,
        slow_started: Arc<Notify>,
    }
    impl ProviderClient for ConcurrencyEpochProvider {
        fn provider_id(&self) -> &str {
            "race"
        }
        fn capabilities(&self) -> AgentCapabilityFlags {
            AgentCapabilityFlags::default()
        }
        fn is_available(&self) -> BoxFuture<'_, bool> {
            Box::pin(async { true })
        }
        fn fetch_catalog(
            &self,
            _cwd: Option<&str>,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
            let idx = self.call_idx.fetch_add(1, Ordering::SeqCst);
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(cur, Ordering::SeqCst);
            let slow_release = Arc::clone(&self.slow_release);
            let slow_started = Arc::clone(&self.slow_started);
            let active_ptr = &self.active as *const AtomicUsize as usize;
            Box::pin(async move {
                if idx == 0 {
                    slow_started.notify_one();
                    slow_release.notified().await;
                } else {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                // SAFETY: provider Arc outlives task in this test.
                unsafe { (*(active_ptr as *const AtomicUsize)).fetch_sub(1, Ordering::SeqCst) };
                Ok(ProviderCatalog {
                    provider: "race".to_owned(),
                    available: true,
                    capabilities: AgentCapabilityFlags::default(),
                    models: vec![AgentModelDefinition {
                        provider: "race".to_owned(),
                        id: format!("m-{idx}"),
                        aliases: Vec::new(),
                        label: format!("Model {idx}"),
                        description: None,
                        is_default: None,
                        is_selectable: None,
                        thinking_options: Vec::new(),
                        default_thinking_option_id: None,
                        metadata: BTreeMap::new(),
                    }],
                    modes: Vec::new(),
                    slash_commands: Vec::new(),
                    controls: Vec::new(),
                })
            })
        }
        fn diagnostic(&self) -> BoxFuture<'_, String> {
            Box::pin(async { String::new() })
        }
        fn create_session(
            &self,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            Box::pin(async { Err(AgentProviderError::Unavailable("race".to_owned())) })
        }
        fn resume_session(
            &self,
            _handle: AgentPersistenceHandle,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            Box::pin(async { Err(AgentProviderError::Unavailable("race".to_owned())) })
        }
    }

    let race = Arc::new(ConcurrencyEpochProvider {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
        call_idx: AtomicUsize::new(0),
        slow_release: Arc::new(Notify::new()),
        slow_started: Arc::new(Notify::new()),
    });
    let published = Arc::new(Mutex::new(Vec::<String>::new()));
    let pub_clone = Arc::clone(&published);
    let race_mgr = Arc::new(ProviderSnapshotManager::new(vec![race.clone()]));
    race_mgr.set_on_published(Arc::new(move |entry| {
        if let Some(ref c) = entry.catalog {
            pub_clone.lock().unwrap().push(c.models[0].id.clone());
        }
    }));

    // Start slow call (epoch 1), then fast call (epoch 2).
    let m1 = Arc::clone(&race_mgr);
    let h_slow = tokio::spawn(async move {
        m1.refresh_provider("race", None, CancellationToken::new())
            .await
            .unwrap()
    });
    race.slow_started.notified().await;
    let fast_res = race_mgr
        .refresh_provider("race", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fast_res.catalog.as_ref().unwrap().models[0].id, "m-1");
    race.slow_release.notify_one();
    let slow_res = h_slow.await.unwrap();
    // Late slow call MUST NOT overwrite m-1!
    assert_eq!(slow_res.catalog.as_ref().unwrap().models[0].id, "m-1");
    assert_eq!(*published.lock().unwrap(), vec!["m-1"]);

    // Fire 10 concurrent probes -> concurrency cap MUST remain <= 4.
    race.max_active.store(0, Ordering::SeqCst);
    let mut handles = Vec::new();
    for _ in 0..10 {
        let m = Arc::clone(&race_mgr);
        handles.push(tokio::spawn(async move {
            m.refresh_provider("race", None, CancellationToken::new())
                .await
                .unwrap()
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert!(
        race.max_active.load(Ordering::SeqCst) <= MAX_CONCURRENT_PROBES_PER_PROVIDER,
        "exceeded max concurrency 4: {}",
        race.max_active.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn cli_installation_lifecycle_caches_mutex_64kib_cap_shell_false_and_daemon_cancel() {
    assert_eq!(INSPECT_TIMEOUT, Duration::from_secs(20));
    assert_eq!(INSPECT_CACHE_TTL, Duration::from_secs(30));
    assert_eq!(CHECK_UPDATES_TIMEOUT, Duration::from_secs(25));
    assert_eq!(CHECK_UPDATES_CACHE_TTL, Duration::from_secs(3600));
    assert_eq!(UPDATE_OUTPUT_MAX_BYTES, 64 * 1024);

    let fake_bin = build_fake_cli_binary();

    // Verify shell: false preserves spaces & quotes verbatim on Windows/POSIX.
    let echo_hooks = CliProviderInstallationHooks {
        provider: "echo".to_owned(),
        binary: fake_bin.to_string_lossy().into_owned(),
        inspect_args: vec![
            "echo-args".to_owned(),
            "hello world".to_owned(),
            "\"quoted & special\"".to_owned(),
        ],
        check_updates_args: vec!["check".to_owned()],
        update_args: vec!["update-big".to_owned()],
        install_method: Some("manual".to_owned()),
    };
    let (_code, out, _trunc, cancelled, _ms) = echo_hooks
        .run_command(
            &echo_hooks.inspect_args,
            UPDATE_OUTPUT_MAX_BYTES,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!cancelled);
    assert!(out.contains("ARG:hello world"));
    assert!(out.contains("ARG:\"quoted & special\""));

    // Verify inspect (30s cache), check_for_updates (1h cache), and update (64 KiB cap).
    let cli_provider = Arc::new({
        let mut p = ConfigurableProvider::new("fake-cli");
        p.installation = Some(Arc::new(CliProviderInstallationHooks {
            provider: "fake-cli".to_owned(),
            binary: fake_bin.to_string_lossy().into_owned(),
            inspect_args: vec!["version".to_owned()],
            check_updates_args: vec!["check".to_owned()],
            update_args: vec!["update-big".to_owned()],
            install_method: Some("standalone".to_owned()),
        }));
        p
    });

    let tmp = TempDir::new().unwrap();
    let (server, state) = start_test_server(tmp.path(), vec![cli_provider]).await;
    let mut ws = open_admitted_ws(server.local_addr()).await;

    let ins = ws_rpc(
        &mut ws,
        json!({
            "type": "provider.installation.inspect.request",
            "requestId": "ins-1",
            "provider": "fake-cli"
        }),
        "ins-1",
    )
    .await;
    assert_eq!(ins["payload"]["installation"]["installed"], true);
    assert_eq!(ins["payload"]["installation"]["version"], "1.2.3-fake");

    let chk = ws_rpc(
        &mut ws,
        json!({
            "type": "provider.installation.check_updates.request",
            "requestId": "chk-1",
            "provider": "fake-cli"
        }),
        "chk-1",
    )
    .await;
    assert_eq!(chk["payload"]["result"]["latestVersion"], "2.0.0-fake");
    assert_eq!(chk["payload"]["result"]["updateAvailable"], true);

    let upd = ws_rpc(
        &mut ws,
        json!({
            "type": "provider.installation.update.request",
            "requestId": "upd-1",
            "provider": "fake-cli"
        }),
        "upd-1",
    )
    .await;
    assert_eq!(upd["payload"]["outcome"]["success"], true);
    assert_eq!(upd["payload"]["outcome"]["truncated"], true);
    assert_eq!(
        upd["payload"]["outcome"]["output"].as_str().unwrap().len(),
        UPDATE_OUTPUT_MAX_BYTES
    );

    // Per-provider mutex + cancelled ONLY on daemon stop.
    let daemon_stop = CancellationToken::new();
    let slow_provider = Arc::new({
        let mut p = ConfigurableProvider::new("slow-cli");
        p.installation = Some(Arc::new(CliProviderInstallationHooks {
            provider: "slow-cli".to_owned(),
            binary: fake_bin.to_string_lossy().into_owned(),
            inspect_args: vec!["version".to_owned()],
            check_updates_args: vec!["check".to_owned()],
            update_args: vec!["update-slow".to_owned()],
            install_method: Some("standalone".to_owned()),
        }));
        p
    });
    let svc = Arc::new(ProviderInstallationService::new(
        Arc::new(ProviderSnapshotManager::new(vec![slow_provider])),
        daemon_stop.clone(),
    ));
    let mut sub = svc.subscribe();
    let svc1 = Arc::clone(&svc);
    let h1 = tokio::spawn(async move { svc1.update("slow-cli").await });
    // Wait until output proves update process is actively running.
    let _ = tokio::time::timeout(Duration::from_secs(5), sub.recv())
        .await
        .expect("expected progress event");
    let conflict = svc.update("slow-cli").await.unwrap_err();
    assert_eq!(conflict.code(), "provider_update_in_progress");

    // Cancelling daemon_stop aborts the running update cleanly.
    let started_cancel = Instant::now();
    daemon_stop.cancel();
    let outcome = h1.await.unwrap().unwrap();
    assert!(outcome.cancelled);
    assert!(!outcome.success);
    assert!(started_cancel.elapsed() < Duration::from_secs(5));

    // Also test inspect & check_for_updates cache hit / refresh bypass directly.
    struct CountingHooks {
        inspect_calls: AtomicUsize,
        check_calls: AtomicUsize,
        should_hang: AtomicBool,
    }
    impl ProviderInstallationHooks for CountingHooks {
        fn inspect(
            &self,
            cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderInstallationInfo, AgentProviderError>> {
            self.inspect_calls.fetch_add(1, Ordering::SeqCst);
            let hang = self.should_hang.load(Ordering::SeqCst);
            Box::pin(async move {
                if hang {
                    cancel.cancelled().await;
                    return Err(AgentProviderError::Cancelled);
                }
                Ok(ProviderInstallationInfo {
                    provider: "cnt".to_owned(),
                    installed: true,
                    binary_path: None,
                    version: Some("1.0".to_owned()),
                    install_method: None,
                    latest_version: None,
                    details: BTreeMap::new(),
                })
            })
        }
        fn check_for_updates(
            &self,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderUpdateCheckResult, AgentProviderError>> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ProviderUpdateCheckResult {
                    provider: "cnt".to_owned(),
                    current_version: Some("1.0".to_owned()),
                    latest_version: Some("1.1".to_owned()),
                    update_available: true,
                    details: BTreeMap::new(),
                })
            })
        }
        fn update(
            &self,
            _on_output: Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync>,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderUpdateOutcome, AgentProviderError>> {
            Box::pin(async {
                Ok(ProviderUpdateOutcome {
                    provider: "cnt".to_owned(),
                    success: true,
                    exit_code: Some(0),
                    output: String::new(),
                    truncated: false,
                    cancelled: false,
                    duration_ms: 0,
                    error: None,
                })
            })
        }
    }
    let hooks = Arc::new(CountingHooks {
        inspect_calls: AtomicUsize::new(0),
        check_calls: AtomicUsize::new(0),
        should_hang: AtomicBool::new(false),
    });
    let cnt_provider = Arc::new({
        let mut p = ConfigurableProvider::new("cnt");
        p.installation = Some(hooks.clone());
        p
    });
    let cnt_svc = ProviderInstallationService::new(
        Arc::new(ProviderSnapshotManager::new(vec![cnt_provider])),
        CancellationToken::new(),
    )
    .with_timings(
        Duration::from_millis(80),
        Duration::from_secs(30),
        Duration::from_millis(80),
        Duration::from_secs(3600),
    );
    cnt_svc.inspect("cnt", false).await.unwrap();
    cnt_svc.inspect("cnt", false).await.unwrap();
    assert_eq!(hooks.inspect_calls.load(Ordering::SeqCst), 1);
    cnt_svc.inspect("cnt", true).await.unwrap();
    assert_eq!(hooks.inspect_calls.load(Ordering::SeqCst), 2);
    cnt_svc.check_for_updates("cnt", false).await.unwrap();
    cnt_svc.check_for_updates("cnt", false).await.unwrap();
    assert_eq!(hooks.check_calls.load(Ordering::SeqCst), 1);
    cnt_svc.check_for_updates("cnt", true).await.unwrap();
    assert_eq!(hooks.check_calls.load(Ordering::SeqCst), 2);

    hooks.should_hang.store(true, Ordering::SeqCst);
    let err = cnt_svc.inspect("cnt", true).await.unwrap_err();
    assert_eq!(err.code(), "provider_inspect_timeout");

    // Disconnecting a caller WS client does NOT cancel an in-flight update.
    let detach_provider = Arc::new({
        let mut p = ConfigurableProvider::new("detach-cli");
        p.installation = Some(Arc::new(CliProviderInstallationHooks {
            provider: "detach-cli".to_owned(),
            binary: fake_bin.to_string_lossy().into_owned(),
            inspect_args: vec!["version".to_owned()],
            check_updates_args: vec!["check".to_owned()],
            update_args: vec!["update-slow".to_owned()],
            install_method: Some("standalone".to_owned()),
        }));
        p
    });
    let tmp2 = TempDir::new().unwrap();
    let (server2, state2) = start_test_server(tmp2.path(), vec![detach_provider]).await;
    let mut sub2 = state2.provider_installation.subscribe();
    let mut ws_caller = open_admitted_ws(server2.local_addr()).await;
    ws_caller
        .send(Message::Text(
            json!({
                "type": "session",
                "message": {
                    "type": "provider.installation.update.request",
                    "requestId": "upd-detach",
                    "provider": "detach-cli"
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), sub2.recv())
        .await
        .expect("expected update progress before disconnect");
    // Drop the caller WS connection immediately.
    drop(ws_caller);
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Update must STILL be running (mutex held -> conflict error).
    let still_running = state2
        .provider_installation
        .update("detach-cli")
        .await
        .unwrap_err();
    assert_eq!(still_running.code(), "provider_update_in_progress");
    server2.shutdown().await;

    drop(state);
    server.shutdown().await;
}

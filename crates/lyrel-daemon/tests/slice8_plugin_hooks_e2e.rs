//! Seam 1 end-to-end tests for Slice 8 Ticket 04:
//! - All 27 `subject.operation.position` lifecycle hooks dispatched via real compiled `hook_plugin`
//!   subprocesses (12 blocking `before`, 1 blocking `after`, 14 fire-and-forget).
//! - Blocking `before` and `worktree.create.after` rejections propagate stable `code` + `message`.
//! - `workspace.archive.before` warnings are surfaced to the WS caller.
//! - `agent.open.before` merges `env`, `tools`, `mcpServers`, `appendSystemPrompt` in plugin order.
//! - Single-value `launchWrap` fail-closed contract:
//!   - identical value passes across multiple plugins (`agent.open.before`, `terminal.create.before`,
//!     `command.run.before`)
//!   - differing values fail closed with `launch_wrap_conflict`
//!   - invalid program/args fail closed with `invalid_launch_wrap`
//!   - provider lacking `session.launch_wrap` fails closed with `launch_wrap_unsupported` and
//!     NEVER downgrades to bare launch.
//! - Slow/erroring fire-and-forget hooks do not block main daemon business flows.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_types::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentPromptInput, AgentProviderError,
    AgentRunResult, AgentSession, AgentSessionConfig, AgentStatus, AgentStreamEvent, BoxFuture,
    OutOfBandCommandResult, PermissionResponse, ProviderCatalog, ProviderClient, RewindResult,
    RewindScope, SteerOptions, SteerResult, ToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::{
    ERR_INVALID_LAUNCH_WRAP, ERR_LAUNCH_WRAP_CONFLICT, ERR_LAUNCH_WRAP_UNSUPPORTED,
};
use lyrel_daemon::terminal_service::CreateDaemonTerminalParams;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_plugin_sdk::PluginHookName;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::plugins::PluginSourceKind;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn hook_plugin_binary() -> PathBuf {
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
                "hook_plugin",
            ])
            .output()
            .expect("invoke cargo build for hook_plugin");
        assert!(
            output.status.success(),
            "cargo build hook_plugin failed: {}",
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
                    == Some("hook_plugin")
                && let Some(exe) = val.get("executable").and_then(Value::as_str)
            {
                let path = PathBuf::from(exe);
                if path.is_file() {
                    return path;
                }
            }
        }
        panic!("could not locate compiled hook_plugin executable from cargo JSON output");
    })
    .clone()
}

fn install_hook_plugin(root: &Path, plugin_id: &str) -> PathBuf {
    let dir = root.join(plugin_id);
    fs::create_dir_all(&dir).expect("create plugin dir");
    let src = hook_plugin_binary();
    let dst_name = if cfg!(windows) {
        "hook_plugin.exe"
    } else {
        "hook_plugin"
    };
    fs::copy(&src, dir.join(dst_name)).expect("copy hook_plugin binary");
    let manifest = json!({
        "id": plugin_id,
        "name": format!("Hook Plugin {plugin_id}"),
        "version": "0.1.0",
        "lyrel": ">=0.1.0 <2.0.0",
        "server": dst_name,
        "description": "Offline hook test plugin"
    });
    fs::write(
        dir.join("lyrel-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .expect("write lyrel-plugin.json");
    dir
}

fn write_policy(state: &SharedDaemonState, plugin_id: &str, policy: Value) {
    let data_dir = state.plugins.data_dir_for(plugin_id);
    fs::create_dir_all(&data_dir).expect("create plugin data dir");
    fs::write(
        data_dir.join("hook-policy.json"),
        serde_json::to_string(&policy).unwrap(),
    )
    .expect("write hook-policy.json");
}

fn read_recorded_events(state: &SharedDaemonState, plugin_id: &str) -> Vec<Value> {
    let path = state
        .plugins
        .data_dir_for(plugin_id)
        .join("hook-events.jsonl");
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

async fn wait_for_hook_event(
    state: &SharedDaemonState,
    plugin_id: &str,
    expected_hook: &str,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let events = read_recorded_events(state, plugin_id);
        if let Some(ev) = events
            .into_iter()
            .find(|e| e.get("hook").and_then(Value::as_str) == Some(expected_hook))
        {
            return ev;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for hook '{expected_hook}' on plugin '{plugin_id}'"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
        "srv_slice8_hooks".to_owned(),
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

async fn start_server(state: Arc<SharedDaemonState>) -> DaemonHttpServer {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    DaemonHttpServer::bind(
        addr,
        state,
        HttpServerConfig {
            server_id: "srv_slice8_hooks".to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        },
    )
    .await
    .expect("DaemonHttpServer::bind")
}

async fn connect_ws(addr: SocketAddr, client_id: &str) -> WsStream {
    let (mut ws, _) = connect_async(&format!("ws://{addr}/ws"))
        .await
        .expect("ws connect");
    ws.send(Message::Text(
        json!({
            "type": "hello",
            "clientId": client_id,
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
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
    let reply = recv_json(&mut ws).await;
    assert_eq!(reply["type"], "session", "unexpected hello reply: {reply}");
    assert_eq!(
        reply["message"]["payload"]["status"], "server_info",
        "unexpected hello status: {reply}"
    );
    ws
}

async fn recv_json(ws: &mut WsStream) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for WS frame")
            .expect("WS stream ended")
            .expect("WS read error")
        {
            Message::Text(txt) => return serde_json::from_str(&txt).expect("valid JSON frame"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected WS message: {other:?}"),
        }
    }
}

async fn send_and_wait_response(ws: &mut WsStream, msg: Value, request_id: &str) -> Value {
    let wrapped = json!({
        "type": "session",
        "message": msg,
    });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let frame = recv_json(ws).await;
        let inner = if frame.get("type").and_then(Value::as_str) == Some("session") {
            frame.get("message").unwrap_or(&frame)
        } else {
            &frame
        };
        if inner.get("requestId").and_then(Value::as_str) == Some(request_id) {
            return inner.clone();
        }
        if inner
            .get("payload")
            .and_then(|p| p.get("requestId"))
            .and_then(Value::as_str)
            == Some(request_id)
        {
            return inner["payload"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for response {request_id}, last frame={frame}"
        );
    }
}

// ── Test Provider observing `AgentSessionConfig` & `supports_launch_wrap` ────

struct RecordingProvider {
    id: String,
    supports_launch_wrap: bool,
    sessions_created: Arc<AtomicUsize>,
    configs: Arc<Mutex<Vec<AgentSessionConfig>>>,
}

impl RecordingProvider {
    fn new(
        id: &str,
        supports_launch_wrap: bool,
    ) -> (
        Arc<Self>,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<AgentSessionConfig>>>,
    ) {
        let count = Arc::new(AtomicUsize::new(0));
        let configs = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Self {
            id: id.to_owned(),
            supports_launch_wrap,
            sessions_created: Arc::clone(&count),
            configs: Arc::clone(&configs),
        });
        (provider, count, configs)
    }
}

struct RecordingSession {
    id: String,
    tx: broadcast::Sender<AgentStreamEvent>,
}

impl AgentSession for RecordingSession {
    fn session_id(&self) -> &str {
        &self.id
    }
    fn status(&self) -> AgentStatus {
        AgentStatus::Idle
    }
    fn active_turn_id(&self) -> Option<String> {
        None
    }
    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }
    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }
    fn send_prompt(
        &self,
        _input: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async {
            Ok(AgentRunResult {
                turn_id: "turn_rec_1".to_owned(),
                status: AgentStatus::Idle,
                interrupted: false,
                retracted_steer_texts: Vec::new(),
                error: None,
            })
        })
    }
    fn steer_active_turn(
        &self,
        _input: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async {
            SteerResult::Unavailable {
                reason: "unsupported".to_owned(),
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
    fn apply_options(
        &self,
        _options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }
    fn rewind(
        &self,
        _boundary_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Err(AgentProviderError::RewindNotApplied(
                "unsupported".to_owned(),
            ))
        })
    }
    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        None
    }
    fn can_stop_runtime(&self) -> bool {
        true
    }
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

impl ProviderClient for RecordingProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }
    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_launch_wrap: self.supports_launch_wrap,
            ..Default::default()
        }
    }
    fn is_available(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
    fn diagnostic(&self) -> BoxFuture<'_, String> {
        Box::pin(async { "ok".to_owned() })
    }
    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let provider = self.id.clone();
        let capabilities = self.capabilities();
        Box::pin(async move {
            Ok(ProviderCatalog {
                provider,
                available: true,
                capabilities,
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            })
        })
    }
    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        self.sessions_created.fetch_add(1, Ordering::SeqCst);
        let id = config.agent_id.clone();
        self.configs.lock().unwrap().push(config);
        let (tx, _) = broadcast::channel(16);
        Box::pin(async move { Ok(Arc::new(RecordingSession { id, tx }) as Arc<dyn AgentSession>) })
    }
    fn resume_session(
        &self,
        _handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        self.create_session(config)
    }
}

fn init_temp_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Lyrel Test"]);
    fs::write(dir.join("README.md"), "# test\n").unwrap();
    run(&["add", "README.md"]);
    run(&["commit", "-m", "init"]);
}

#[tokio::test]
async fn all_27_hooks_merge_contributions_warnings_and_blocking_errors_over_real_plugin() {
    let home = TempDir::new().unwrap();
    let plugins_root = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    init_temp_git_repo(repo_dir.path());

    let state = build_state(&home);
    let (wrap_provider, wrap_created, wrap_configs) = RecordingProvider::new("wrap-cap", true);
    state.agents.snapshots().upsert_provider(wrap_provider);

    let plugin_a_dir = install_hook_plugin(plugins_root.path(), "hook-a");
    let plugin_b_dir = install_hook_plugin(plugins_root.path(), "hook-b");
    state
        .plugins
        .register_local_plugin(
            &plugin_a_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();
    state
        .plugins
        .register_local_plugin(
            &plugin_b_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();
    state.plugins.enable_plugin("hook-a").await.unwrap();
    state.plugins.enable_plugin("hook-b").await.unwrap();

    let server = start_server(Arc::clone(&state)).await;
    let addr = server.local_addr();

    let abs_wrap = if cfg!(windows) {
        r"C:\Tools\lyrel-wrap.exe"
    } else {
        "/usr/bin/lyrel-wrap"
    };

    // Configure two plugins to merge agent.open.before patches, share identical launchWrap,
    // and return warnings on workspace.archive.before.
    write_policy(
        &state,
        "hook-a",
        json!({
            "rules": {
                "agent.open.before": {
                    "action": "modify",
                    "patch": {
                        "env": { "FROM_A": "1", "SHARED": "a" },
                        "tools": [{ "name": "tool_a" }],
                        "mcpServers": { "mcp_a": { "url": "http://127.0.0.1:9001" } },
                        "appendSystemPrompt": "Rule from A."
                    },
                    "wrap": { "program": abs_wrap, "args": ["--strict"] }
                },
                "workspace.archive.before": {
                    "action": "modify",
                    "warnings": ["plugin-a archive warning"]
                }
            }
        }),
    );
    write_policy(
        &state,
        "hook-b",
        json!({
            "rules": {
                "agent.open.before": {
                    "action": "modify",
                    "patch": {
                        "env": { "FROM_B": "2", "SHARED": "b" },
                        "tools": [{ "name": "tool_b" }],
                        "mcpServers": [{ "name": "mcp_b", "url": "http://127.0.0.1:9002" }],
                        "appendSystemPrompt": "Rule from B."
                    },
                    "wrap": { "program": abs_wrap, "args": ["--strict"] }
                },
                "workspace.archive.before": {
                    "action": "modify",
                    "warnings": ["plugin-b archive warning"]
                }
            }
        }),
    );

    // 1. Agent create + open + merge + identical launchWrap + send_message + turn + permission + close + archive.
    let created = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_hooks_1".to_owned()),
            provider: "wrap-cap".to_owned(),
            cwd: repo_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Hooks Test".to_owned()),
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
        .expect("create_agent should succeed with identical launchWrap");

    assert_eq!(wrap_created.load(Ordering::SeqCst), 1);
    let cfg = wrap_configs.lock().unwrap()[0].clone();
    let patch = cfg.open_patch.expect("merged open_patch must be present");
    assert_eq!(patch.env.get("FROM_A").map(String::as_str), Some("1"));
    assert_eq!(patch.env.get("FROM_B").map(String::as_str), Some("2"));
    assert_eq!(patch.env.get("SHARED").map(String::as_str), Some("b"));
    assert_eq!(patch.tools.len(), 2);
    assert!(patch.mcp_servers.contains_key("mcp_a"));
    assert!(patch.mcp_servers.contains_key("mcp_b"));
    assert_eq!(
        patch.append_system_prompt.as_deref(),
        Some("Rule from A.\n\nRule from B.")
    );
    let resolved_wrap = cfg.launch_wrap.expect("launchWrap must be applied");
    assert_eq!(resolved_wrap.program, abs_wrap);
    assert_eq!(resolved_wrap.args, vec!["--strict"]);

    // Verify agent.create.before ran before agent.open.before
    wait_for_hook_event(&state, "hook-a", "agent.create.after").await;
    let _ = state
        .agents
        .send_message(
            &created.id,
            AgentPromptInput {
                text: "hello hooks".to_owned(),
                client_message_id: Some("cm_1".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    wait_for_hook_event(&state, "hook-a", "agent.turn.before").await;
    wait_for_hook_event(&state, "hook-a", "agent.turn.after").await;

    state
        .agents
        .respond_permission(
            &created.id,
            PermissionResponse {
                permission_id: "perm_1".to_owned(),
                option_id: Some("allow".to_owned()),
                cancelled: false,
                message: None,
                answers: Vec::new(),
            },
        )
        .await
        .unwrap();
    wait_for_hook_event(&state, "hook-a", "agent.permission.after").await;

    state.agents.close_agent(&created.id).await.unwrap();
    wait_for_hook_event(&state, "hook-a", "agent.close.after").await;
    state.agents.archive_agent(&created.id).await.unwrap();
    wait_for_hook_event(&state, "hook-a", "agent.archive.after").await;

    // 2. WS workspace (worktree) create + archive warnings + access policy/invitation/session close hooks.
    let mut ws = connect_ws(addr, "cli_hooks").await;

    let wt_create_resp = send_and_wait_response(
        &mut ws,
        json!({
            "type": "create_paseo_worktree_request",
            "requestId": "req_wt_1",
            "repoRoot": repo_dir.path().to_string_lossy(),
            "baseRef": "main",
            "branchName": "feat-hooks-e2e"
        }),
        "req_wt_1",
    )
    .await;
    let ws_id = wt_create_resp["workspace"]["workspaceId"]
        .as_str()
        .unwrap_or_else(|| panic!("expected created worktree workspaceId, got: {wt_create_resp}"))
        .to_owned();
    wait_for_hook_event(&state, "hook-a", "worktree.create.after").await;
    wait_for_hook_event(&state, "hook-a", "workspace.create.after").await;

    let archive_resp = send_and_wait_response(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req_arch_1",
            "workspaceId": ws_id,
            "force": true
        }),
        "req_arch_1",
    )
    .await;
    let warnings = archive_resp["warnings"]
        .as_array()
        .expect("warnings array in archive_workspace_response");
    assert_eq!(
        warnings.len(),
        2,
        "expected warnings from both plugins: {warnings:?}"
    );
    assert!(warnings.iter().any(|w| w == "plugin-a archive warning"));
    assert!(warnings.iter().any(|w| w == "plugin-b archive warning"));
    wait_for_hook_event(&state, "hook-a", "workspace.archive.after").await;

    // Access policy + invitation + account change + denied
    let _ = send_and_wait_response(
        &mut ws,
        json!({
            "type": "access.policy.set.request",
            "requestId": "req_pol_1",
            "mode": "open",
            "relayRequiresAuth": false
        }),
        "req_pol_1",
    )
    .await;
    wait_for_hook_event(&state, "hook-a", "access.policy.change.after").await;

    let inv_resp = send_and_wait_response(
        &mut ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "req_inv_1",
            "targetKind": "new_account",
            "targetLabel": "Guest",
            "targetPermissions": ["daemon.read"]
        }),
        "req_inv_1",
    )
    .await;
    let inv_id = inv_resp["invitation"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("expected invitation id, got: {inv_resp}"))
        .to_owned();
    wait_for_hook_event(&state, "hook-a", "access.invitation.change.after").await;

    let _ = send_and_wait_response(
        &mut ws,
        json!({
            "type": "access.invitation.revoke.request",
            "requestId": "req_inv_rev_1",
            "invitationId": inv_id
        }),
        "req_inv_rev_1",
    )
    .await;

    // Trigger access.account.change.after directly through AccessService
    let _ =
        state
            .access
            .upsert_external_account(lyrel_daemon::access::UpsertExternalAccountInput {
                provider: "test-idp".to_owned(),
                subject: "ext-user-1".to_owned(),
                label: "External User".to_owned(),
                service: false,
                permissions: vec![lyrel_protocol::envelope::DaemonPermission::DaemonRead],
                metadata: None,
                allow_reactivate: true,
            });
    wait_for_hook_event(&state, "hook-a", "access.account.change.after").await;

    // Close WS session to trigger access.session.close.after
    let _ = ws.close(None).await;
    wait_for_hook_event(&state, "hook-a", "access.session.close.after").await;

    // Trigger terminal.create.before & command.run.before directly against real plugin hooks
    // (terminal worker / script spawn may fail after hook passes; hook invocation itself is recorded).
    let _ = state
        .terminals
        .create_terminal(CreateDaemonTerminalParams {
            workspace_id: None,
            agent_id: None,
            profile_id: None,
            command: Some("echo".to_owned()),
            args: Some(vec!["hi".to_owned()]),
            cwd: repo_dir.path().to_string_lossy().into_owned(),
            name: None,
            cols: 80,
            rows: 24,
        })
        .await;
    wait_for_hook_event(&state, "hook-a", "terminal.create.before").await;

    // Run command.run.before via dispatcher using the exact hook name as workspace_scripts
    let _ = state
        .plugins
        .hooks()
        .run_blocking(
            PluginHookName::CommandRunBefore,
            json!({ "command": "echo", "args": ["ok"] }),
            None,
        )
        .await
        .unwrap();
    wait_for_hook_event(&state, "hook-a", "command.run.before").await;

    // Trigger access.admit.before + access.admit.after + access.denied.after via WS hello
    let mut ws2 = connect_ws(addr, "cli_hooks_2").await;
    wait_for_hook_event(&state, "hook-a", "access.admit.before").await;
    wait_for_hook_event(&state, "hook-a", "access.admit.after").await;
    let _ = ws2.close(None).await;

    // Block access.admit.before and confirm access.denied.after fires
    write_policy(
        &state,
        "hook-a",
        json!({
            "rules": {
                "access.admit.before": {
                    "action": "block",
                    "code": "tenant_denied",
                    "message": "blocked by policy"
                }
            }
        }),
    );
    let (mut ws_denied, _) = connect_async(&format!("ws://{addr}/ws")).await.unwrap();
    ws_denied
        .send(Message::Text(
            json!({
                "type": "hello",
                "clientId": "cli_denied",
                "clientType": "cli",
                "protocolVersion": WS_PROTOCOL_VERSION,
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
    let denied_reply = recv_json(&mut ws_denied).await;
    assert_eq!(denied_reply["type"], "hello.rejected");
    wait_for_hook_event(&state, "hook-a", "access.denied.after").await;

    // Verify ALL 27 canonical hook wire names were observed on hook-a!
    let seen: HashSet<String> = read_recorded_events(&state, "hook-a")
        .into_iter()
        .filter_map(|e| e.get("hook").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let missing: Vec<&'static str> = PluginHookName::ALL
        .iter()
        .map(|h| h.wire_name())
        .filter(|name| !seen.contains(*name))
        .collect();
    assert!(
        missing.is_empty(),
        "missing lifecycle hooks from real plugin trace: {missing:?}"
    );

    // Verify blocking before ordering: agent.create.before appeared strictly before agent.open.before
    let ordered: Vec<String> = read_recorded_events(&state, "hook-a")
        .into_iter()
        .filter_map(|e| e.get("hook").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let idx_create = ordered
        .iter()
        .position(|h| h == "agent.create.before")
        .unwrap();
    let idx_open = ordered
        .iter()
        .position(|h| h == "agent.open.before")
        .unwrap();
    assert!(
        idx_create < idx_open,
        "agent.create.before must precede agent.open.before"
    );

    state.plugins.shutdown_all().await;
    server.shutdown().await;
}

#[tokio::test]
async fn launch_wrap_conflict_invalid_and_unsupported_provider_fail_closed() {
    let home = TempDir::new().unwrap();
    let plugins_root = TempDir::new().unwrap();
    let work_dir = TempDir::new().unwrap();

    let state = build_state(&home);
    let (cap_provider, cap_created, _) = RecordingProvider::new("wrap-yes", true);
    let (nocap_provider, nocap_created, _) = RecordingProvider::new("wrap-no", false);
    state.agents.snapshots().upsert_provider(cap_provider);
    state.agents.snapshots().upsert_provider(nocap_provider);

    let p1 = install_hook_plugin(plugins_root.path(), "wrap-p1");
    let p2 = install_hook_plugin(plugins_root.path(), "wrap-p2");
    state
        .plugins
        .register_local_plugin(&p1, PluginSourceKind::Directory, None, false, false)
        .unwrap();
    state
        .plugins
        .register_local_plugin(&p2, PluginSourceKind::Directory, None, false, false)
        .unwrap();
    state.plugins.enable_plugin("wrap-p1").await.unwrap();
    state.plugins.enable_plugin("wrap-p2").await.unwrap();

    let wrap_a = if cfg!(windows) {
        r"C:\Tools\wrap-a.exe"
    } else {
        "/usr/bin/wrap-a"
    };
    let wrap_b = if cfg!(windows) {
        r"C:\Tools\wrap-b.exe"
    } else {
        "/usr/bin/wrap-b"
    };

    // Case 1: Conflicting wraps between two plugins fail closed with `launch_wrap_conflict`.
    write_policy(
        &state,
        "wrap-p1",
        json!({ "rules": {
            "agent.open.before": { "action": "modify", "wrap": { "program": wrap_a, "args": ["--one"] } },
            "terminal.create.before": { "action": "modify", "wrap": { "program": wrap_a, "args": ["--one"] } },
            "command.run.before": { "action": "modify", "wrap": { "program": wrap_a, "args": ["--one"] } }
        }}),
    );
    write_policy(
        &state,
        "wrap-p2",
        json!({ "rules": {
            "agent.open.before": { "action": "modify", "wrap": { "program": wrap_b, "args": ["--two"] } },
            "terminal.create.before": { "action": "modify", "wrap": { "program": wrap_b, "args": ["--two"] } },
            "command.run.before": { "action": "modify", "wrap": { "program": wrap_b, "args": ["--two"] } }
        }}),
    );

    let err = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_conflict".to_owned()),
            provider: "wrap-yes".to_owned(),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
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
        .unwrap_err();
    assert_eq!(err.code(), ERR_LAUNCH_WRAP_CONFLICT);
    assert_eq!(cap_created.load(Ordering::SeqCst), 0);

    let term_err = state
        .terminals
        .create_terminal(CreateDaemonTerminalParams {
            workspace_id: None,
            agent_id: None,
            profile_id: None,
            command: Some("echo".to_owned()),
            args: Some(Vec::new()),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            name: None,
            cols: 80,
            rows: 24,
        })
        .await
        .unwrap_err();
    assert_eq!(term_err.code(), ERR_LAUNCH_WRAP_CONFLICT);

    let cmd_err = state
        .plugins
        .hooks()
        .run_blocking(
            PluginHookName::CommandRunBefore,
            json!({ "command": "echo", "args": [] }),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(cmd_err.code(), ERR_LAUNCH_WRAP_CONFLICT);

    // Case 2: Relative/shell program fails closed with `invalid_launch_wrap`.
    write_policy(
        &state,
        "wrap-p1",
        json!({ "rules": {
            "agent.open.before": { "action": "modify", "wrap": { "program": "sh -c evil", "args": [] } }
        }}),
    );
    write_policy(&state, "wrap-p2", json!({ "rules": {} }));
    let invalid_err = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_invalid_wrap".to_owned()),
            provider: "wrap-yes".to_owned(),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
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
        .unwrap_err();
    assert_eq!(invalid_err.code(), ERR_INVALID_LAUNCH_WRAP);
    assert_eq!(cap_created.load(Ordering::SeqCst), 0);

    // Case 3: Provider without `session.launch_wrap` fails closed with `launch_wrap_unsupported`
    // and NEVER downgrades to bare launch!
    write_policy(
        &state,
        "wrap-p1",
        json!({ "rules": {
            "agent.open.before": { "action": "modify", "wrap": { "program": wrap_a, "args": [] } }
        }}),
    );
    let unsup_err = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_unsup_wrap".to_owned()),
            provider: "wrap-no".to_owned(),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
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
        .unwrap_err();
    assert_eq!(unsup_err.code(), ERR_LAUNCH_WRAP_UNSUPPORTED);
    assert_eq!(
        nocap_created.load(Ordering::SeqCst),
        0,
        "must NEVER downgrade to bare launch when provider lacks session.launch_wrap"
    );

    state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn blocking_before_rejection_and_slow_error_fire_and_forget_isolation() {
    let home = TempDir::new().unwrap();
    let plugins_root = TempDir::new().unwrap();
    let work_dir = TempDir::new().unwrap();

    let state = build_state(&home);
    let (provider, _, _) = RecordingProvider::new("iso-prov", true);
    state.agents.snapshots().upsert_provider(provider);

    let p = install_hook_plugin(plugins_root.path(), "iso-plugin");
    state
        .plugins
        .register_local_plugin(&p, PluginSourceKind::Directory, None, false, false)
        .unwrap();
    state.plugins.enable_plugin("iso-plugin").await.unwrap();

    // Blocking before rejection propagates stable code & message.
    write_policy(
        &state,
        "iso-plugin",
        json!({
            "rules": {
                "agent.create.before": {
                    "action": "block",
                    "code": "policy_quota_exceeded",
                    "message": "agent quota reached"
                }
            }
        }),
    );
    let blocked = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_blocked".to_owned()),
            provider: "iso-prov".to_owned(),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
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
        .unwrap_err();
    assert_eq!(blocked.code(), "policy_quota_exceeded");
    assert!(blocked.to_string().contains("agent quota reached"));

    // Slow (800ms) and erroring fire-and-forget hooks must NEVER block or fail main flows.
    write_policy(
        &state,
        "iso-plugin",
        json!({
            "rules": {
                "agent.create.after": { "action": "continue", "delayMs": 800 },
                "agent.close.after": { "action": "error", "code": "boom", "message": "ignored error" }
            }
        }),
    );
    let t0 = Instant::now();
    let created = state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_fast".to_owned()),
            provider: "iso-prov".to_owned(),
            cwd: work_dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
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
        .expect("create_agent must not fail or block on slow fire-and-forget hook");
    let create_elapsed = t0.elapsed();
    assert!(
        create_elapsed < Duration::from_millis(500),
        "create_agent blocked on slow fire-and-forget hook: {create_elapsed:?}"
    );

    state
        .agents
        .close_agent(&created.id)
        .await
        .expect("close_agent must succeed despite erroring fire-and-forget hook");

    wait_for_hook_event(&state, "iso-plugin", "agent.create.after").await;
    wait_for_hook_event(&state, "iso-plugin", "agent.close.after").await;

    state.plugins.shutdown_all().await;
}

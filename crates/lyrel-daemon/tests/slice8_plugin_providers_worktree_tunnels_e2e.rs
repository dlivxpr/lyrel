//! Seam 1 end-to-end tests for Slice 8 Ticket 05:
//! - Protocol v1 third-party `AgentProvider` validation, 21-capability matrix exposure,
//!   `catalogRefresh`, `requiresConfiguration`, `multiInstance`, `cacheKey`, install/update probes,
//!   and metadata-only tool descriptors across IPC.
//! - Streaming turn replies over a real compiled `provider_plugin` subprocess + single-value
//!   `launchWrap` same-value pass, conflict fail-closed, and `launch_wrap_unsupported` rejection
//!   when `session.launch_wrap` is omitted.
//! - Plugin `WorktreeManager` strictly ordered between `worktree.create.before` and
//!   `worktree.create.after`, persisted `worktreeManagerPluginId`, `120s` default timeout
//!   (verified deterministically via override), and safe fallback to built-in Git when declined
//!   or when the owning plugin is stopped.
//! - Plugin `TunnelProvider` bridged through `TunnelManager` (`connecting` -> `ready` with
//!   stability marker) and immediate abort/close/plugin-stop cleanup.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_types::{
    AgentPromptInput, AgentStreamEvent, CatalogRefreshPolicy, ToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::{
    DEFAULT_WORKTREE_MANAGER_TIMEOUT, ERR_LAUNCH_WRAP_CONFLICT, ERR_LAUNCH_WRAP_UNSUPPORTED,
    ERR_PROTECTED_PROVIDER_ID, ERR_TOOL_EXECUTABLE_FORBIDDEN, ERR_UNSUPPORTED_PROVIDER_PROTOCOL,
    ERR_WORKTREE_MANAGER_TIMEOUT, PluginProviderRegistry, PluginWorktreeCreateRequest,
};
use lyrel_daemon::provider_instances::CreateProviderInstanceInput;
use lyrel_daemon::provider_snapshots::snapshot_cache_key_for_provider;
use lyrel_daemon::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_plugin_sdk::AgentProviderCapability;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::plugins::PluginSourceKind;
use lyrel_protocol::session::tunnels::{
    TunnelExposureState, TunnelExposureTarget, TunnelStability,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn provider_plugin_binary() -> PathBuf {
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
                "provider_plugin",
            ])
            .output()
            .expect("invoke cargo build for provider_plugin");
        assert!(
            output.status.success(),
            "cargo build provider_plugin failed: {}",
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
                    == Some("provider_plugin")
                && let Some(exe) = val.get("executable").and_then(Value::as_str)
            {
                let path = PathBuf::from(exe);
                if path.is_file() {
                    return path;
                }
            }
        }
        panic!("could not locate compiled provider_plugin executable from cargo JSON output");
    })
    .clone()
}

fn install_provider_plugin(root: &Path, plugin_id: &str, config: Value) -> PathBuf {
    let dir = root.join(plugin_id);
    fs::create_dir_all(&dir).expect("create plugin dir");
    let src = provider_plugin_binary();
    let dst_name = if cfg!(windows) {
        "provider_plugin.exe"
    } else {
        "provider_plugin"
    };
    fs::copy(&src, dir.join(dst_name)).expect("copy provider_plugin binary");
    fs::write(
        dir.join("provider-config.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .expect("write provider-config.json");
    let manifest = json!({
        "id": plugin_id,
        "name": format!("Provider Plugin {plugin_id}"),
        "version": "0.1.0",
        "lyrel": ">=0.1.0 <2.0.0",
        "server": dst_name,
    });
    fs::write(
        dir.join("lyrel-plugin.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .expect("write lyrel-plugin.json");
    dir
}

fn write_live_config(state: &SharedDaemonState, plugin_id: &str, config: Value) {
    let data_dir = state.plugins.data_dir_for(plugin_id);
    fs::create_dir_all(&data_dir).expect("create plugin data dir");
    fs::write(
        data_dir.join("provider-config.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .expect("write live provider-config.json");
}

fn read_events(state: &SharedDaemonState, plugin_id: &str) -> Vec<Value> {
    let path = state.plugins.data_dir_for(plugin_id).join("events.jsonl");
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

fn clear_events(state: &SharedDaemonState, plugin_id: &str) {
    let path = state.plugins.data_dir_for(plugin_id).join("events.jsonl");
    let _ = fs::remove_file(path);
}

fn init_git_repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Test"][..],
        &["config", "user.email", "t@local"][..],
    ] {
        let st = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .expect("run git");
        assert!(st.success(), "git {args:?} failed");
    }
    fs::write(repo.join("README.md"), "# ticket 05\n").expect("write README");
    let st = Command::new("git")
        .current_dir(&repo)
        .args(["add", "."])
        .status()
        .expect("git add");
    assert!(st.success());
    let st = Command::new("git")
        .current_dir(&repo)
        .args(["commit", "-m", "initial"])
        .status()
        .expect("git commit");
    assert!(st.success());
    repo
}

use tokio_util::sync::CancellationToken;

struct TestDaemon {
    _tmp: TempDir,
    addr: SocketAddr,
    state: Arc<SharedDaemonState>,
    server: DaemonHttpServer,
}

impl TestDaemon {
    async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let home = tmp.path().join("lyrel-home");
        fs::create_dir_all(&home).expect("home");
        fs::write(
            home.join("lyrel.json"),
            serde_json::to_string(&json!({ "pluginsEnabled": true })).unwrap(),
        )
        .expect("write lyrel.json");
        let db = Arc::new(DaemonDatabase::open(&home.join("daemon.sqlite")).expect("db"));
        let keypair = DaemonKeyPair::load_or_generate(&home).expect("keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.clone(),
            "test-server-05".to_owned(),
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
                home,
            )
            .expect("init daemon state"),
        );

        let server = DaemonHttpServer::bind(
            "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
            Arc::clone(&state),
            HttpServerConfig {
                server_id: "test-server-05".to_owned(),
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
        .expect("bind server");
        let addr = server.local_addr();
        Self {
            _tmp: tmp,
            addr,
            state,
            server,
        }
    }

    async fn connect_ws(&self) -> WsStream {
        let (mut ws, _) = connect_async(&format!("ws://{}/ws", self.addr))
            .await
            .expect("connect ws");
        ws.send(Message::Text(
            json!({
                "type": "hello",
                "clientId": "test-client-05",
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
        .expect("send hello");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Text(txt)))) =
                tokio::time::timeout(Duration::from_secs(2), ws.next()).await
            {
                let val: Value = serde_json::from_str(&txt).expect("parse json");
                if val.get("type").and_then(Value::as_str) == Some("session") {
                    return ws;
                }
            }
        }
        panic!("did not receive hello session reply");
    }

    async fn rpc(ws: &mut WsStream, msg: Value, expected_type: &str) -> Value {
        let req_id = msg
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        let wrapped = json!({
            "type": "session",
            "message": msg,
        });
        ws.send(Message::Text(wrapped.to_string().into()))
            .await
            .expect("send rpc");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let Ok(Some(Ok(Message::Text(txt)))) =
                tokio::time::timeout(Duration::from_secs(5), ws.next()).await
            else {
                continue;
            };
            let frame: Value = serde_json::from_str(&txt).expect("parse ws json");
            let inner = if frame.get("type").and_then(Value::as_str) == Some("session") {
                frame.get("message").unwrap_or(&frame)
            } else {
                &frame
            };
            let msg_type = inner.get("type").and_then(Value::as_str).unwrap_or("");
            let matches_id = inner.get("requestId").and_then(Value::as_str)
                == Some(req_id.as_str())
                || inner
                    .get("payload")
                    .and_then(|p| p.get("requestId"))
                    .and_then(Value::as_str)
                    == Some(req_id.as_str());
            if matches_id && (msg_type == expected_type || msg_type == "error") {
                return inner.clone();
            }
        }
        panic!("timed out waiting for '{expected_type}' for requestId={req_id}");
    }

    async fn shutdown(self) {
        self.state.plugins.shutdown_all().await;
        self.state.tunnels.shutdown().await;
        self.server.shutdown().await;
    }
}

async fn wait_until<F>(timeout: Duration, mut cond: F, msg: &str)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition timed out: {msg}");
}

#[tokio::test]
async fn plugin_provider_v1_validation_21_capabilities_and_metadata_only_tools() {
    let daemon = TestDaemon::start().await;
    let plugins_root = daemon._tmp.path().join("plugins");

    // 1. Invalid protocol version != 1 is rejected and NOT registered.
    let bad_proto_dir = install_provider_plugin(
        &plugins_root,
        "bad-proto-plugin",
        json!({
            "providerId": "bad-proto-agent",
            "protocolVersion": 2,
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": false
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(
            &bad_proto_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .expect("register bad-proto-plugin");
    daemon
        .state
        .plugins
        .enable_plugin("bad-proto-plugin")
        .await
        .expect("enable bad-proto-plugin");
    assert!(
        daemon
            .state
            .agents
            .snapshots()
            .get_provider("bad-proto-agent")
            .is_none(),
        "protocol v2 provider must not be registered"
    );
    let (bad_logs, _) = daemon.state.plugins.get_logs("bad-proto-plugin");
    assert!(
        bad_logs.iter().any(|l| {
            l.fields
                .as_ref()
                .and_then(|f| f.get("code"))
                .and_then(Value::as_str)
                == Some(ERR_UNSUPPORTED_PROVIDER_PROTOCOL)
        }),
        "expected unsupported_provider_protocol diagnostic log, got: {bad_logs:?}"
    );

    // 2. Colliding built-in provider IDs and all 21 protected module IDs are rejected.
    let collide_dir = install_provider_plugin(
        &plugins_root,
        "collide-plugin",
        json!({
            "providerId": "antigravity",
            "protocolVersion": 1,
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": false
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(
            &collide_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .expect("register collide-plugin");
    daemon
        .state
        .plugins
        .enable_plugin("collide-plugin")
        .await
        .expect("enable collide-plugin");
    assert!(
        daemon
            .state
            .plugins
            .providers()
            .get("antigravity")
            .is_none(),
        "colliding built-in provider ID must not be registered"
    );
    let (collide_logs, _) = daemon.state.plugins.get_logs("collide-plugin");
    assert!(collide_logs.iter().any(|l| {
        l.fields
            .as_ref()
            .and_then(|f| f.get("code"))
            .and_then(Value::as_str)
            == Some(ERR_PROTECTED_PROVIDER_ID)
    }));

    // Static check over every single one of the 21 protected IDs.
    for id in lyrel_protocol::plugin_manifest::PROTECTED_BUILTIN_PLUGIN_IDS {
        let desc = lyrel_plugin_sdk::AgentProviderDescriptor {
            protocol_version: 1,
            id: id.to_owned(),
            label: id.to_owned(),
            capabilities: vec![AgentProviderCapability::PromptMessage],
            catalog_refresh: lyrel_plugin_sdk::ProviderCatalogRefreshPolicy::OnDemand,
            requires_configuration: false,
            multi_instance: false,
            cache_key: None,
        };
        let err = PluginProviderRegistry::validate_descriptor("test", &desc).unwrap_err();
        assert_eq!(err.code, ERR_PROTECTED_PROVIDER_ID);
    }

    // 3. Valid protocol v1 provider with ALL 21 standard capabilities.
    let good_dir = install_provider_plugin(
        &plugins_root,
        "acme-provider-plugin",
        json!({
            "providerId": "acme-agent",
            "protocolVersion": 1,
            "catalogRefresh": "on_demand",
            "requiresConfiguration": true,
            "multiInstance": true,
            "cacheKey": "acme-v1",
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": false
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(&good_dir, PluginSourceKind::Directory, None, false, false)
        .expect("register acme-provider-plugin");
    daemon
        .state
        .plugins
        .enable_plugin("acme-provider-plugin")
        .await
        .expect("enable acme-provider-plugin");

    let provider = daemon
        .state
        .agents
        .snapshots()
        .get_provider("acme-agent")
        .expect("acme-agent registered in ProviderSnapshotManager");
    assert_eq!(provider.catalog_refresh(), CatalogRefreshPolicy::OnDemand);
    assert!(provider.requires_configuration());
    assert!(provider.supports_multi_instance());
    assert_eq!(provider.custom_cache_key(), Some("acme-v1"));
    assert_eq!(provider.plugin_owner_id(), Some("acme-provider-plugin"));
    assert!(provider.capabilities().supports_launch_wrap);
    assert_eq!(
        snapshot_cache_key_for_provider(provider.as_ref(), None),
        "global|key:acme-v1"
    );

    let expected_caps: Vec<String> = AgentProviderCapability::ALL
        .iter()
        .map(|c| c.wire_name().to_owned())
        .collect();
    assert_eq!(expected_caps.len(), 21);
    assert_eq!(provider.declared_capabilities(), expected_caps);

    // Exposed over WebSocket `list_available_providers_request`.
    let mut ws = daemon.connect_ws().await;
    let resp = TestDaemon::rpc(
        &mut ws,
        json!({
            "type": "list_available_providers_request",
            "requestId": "req-list-1"
        }),
        "list_available_providers_response",
    )
    .await;
    let list = resp
        .get("payload")
        .and_then(|p| p.get("providers"))
        .and_then(Value::as_array)
        .expect("providers array");
    let acme = list
        .iter()
        .find(|p| p.get("provider").and_then(Value::as_str) == Some("acme-agent"))
        .expect("acme-agent in list_available_providers_response");
    let wire_caps: Vec<String> = acme
        .get("declaredCapabilities")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(wire_caps, expected_caps);
    assert_eq!(
        acme.get("catalogRefresh").and_then(Value::as_str),
        Some("on_demand")
    );
    assert_eq!(
        acme.get("requiresConfiguration").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        acme.get("multiInstance").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        acme.get("cacheKey").and_then(Value::as_str),
        Some("acme-v1")
    );
    assert_eq!(
        acme.get("hasInstallationHooks").and_then(Value::as_bool),
        Some(true)
    );

    // 4. Metadata-only tool catalog & in-process tool execution.
    let catalog = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect("fetch catalog");
    assert_eq!(catalog.models.len(), 1);
    let tool_res = daemon
        .state
        .plugins
        .providers()
        .invoke_provider_tool(
            "acme-agent",
            "asess_1",
            "echo_meta",
            json!({ "text": "hi" }),
        )
        .await
        .expect("invoke tool in plugin subprocess");
    assert_eq!(
        tool_res.get("executedInPlugin").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        tool_res.get("pluginId").and_then(Value::as_str),
        Some("acme-provider-plugin")
    );

    // Injecting an executable field in tools metadata MUST be rejected across IPC.
    write_live_config(
        &daemon.state,
        "acme-provider-plugin",
        json!({
            "providerId": "acme-agent",
            "injectExecutableTool": true
        }),
    );
    let err = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.code(), ERR_TOOL_EXECUTABLE_FORBIDDEN);

    // 5. Install / update probes work cleanly.
    let hooks = provider.installation().expect("installation hooks");
    let info = hooks
        .inspect(CancellationToken::new())
        .await
        .expect("inspect");
    assert!(info.installed);
    let upd = hooks
        .check_for_updates(CancellationToken::new())
        .await
        .expect("check_for_updates");
    assert!(upd.update_available);

    // 6. Multi-instance allowed when `multiInstance: true`.
    let derived = daemon
        .state
        .provider_instances
        .create(
            CreateProviderInstanceInput {
                instance_id: "acme-derived-1".to_owned(),
                extends: "acme-agent".to_owned(),
                display_name: "Acme Derived".to_owned(),
                config: BTreeMap::new(),
                credentials_dir: None,
                isolate_credentials: false,
            },
            Some(&provider),
        )
        .expect("create derived instance");
    assert_eq!(derived.extends, "acme-agent");

    // 7. Single-instance provider rejects `extends`.
    let single_dir = install_provider_plugin(
        &plugins_root,
        "single-provider-plugin",
        json!({
            "providerId": "single-agent",
            "protocolVersion": 1,
            "multiInstance": false,
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": false
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(&single_dir, PluginSourceKind::Directory, None, false, false)
        .expect("register single");
    daemon
        .state
        .plugins
        .enable_plugin("single-provider-plugin")
        .await
        .expect("enable single");
    let single_provider = daemon
        .state
        .agents
        .snapshots()
        .get_provider("single-agent")
        .expect("single-agent");
    let multi_err = daemon
        .state
        .provider_instances
        .create(
            CreateProviderInstanceInput {
                instance_id: "single-derived".to_owned(),
                extends: "single-agent".to_owned(),
                display_name: "Should Fail".to_owned(),
                config: BTreeMap::new(),
                credentials_dir: None,
                isolate_credentials: false,
            },
            Some(&single_provider),
        )
        .unwrap_err();
    assert_eq!(multi_err.code(), "provider_multi_instance_unsupported");

    daemon.shutdown().await;
}

#[tokio::test]
async fn plugin_provider_streaming_turn_and_launch_wrap_contract() {
    let daemon = TestDaemon::start().await;
    let plugins_root = daemon._tmp.path().join("plugins");
    let work_dir = daemon._tmp.path().join("work");
    fs::create_dir_all(&work_dir).expect("work dir");

    let wrap_a = if cfg!(windows) {
        json!({ "program": "C:\\Tools\\sandbox-a.exe", "args": ["--strict"] })
    } else {
        json!({ "program": "/usr/bin/sandbox-a", "args": ["--strict"] })
    };
    let wrap_b = if cfg!(windows) {
        json!({ "program": "C:\\Tools\\sandbox-b.exe", "args": ["--other"] })
    } else {
        json!({ "program": "/usr/bin/sandbox-b", "args": ["--other"] })
    };

    // Plugin A provides `acme-stream` (WITH session.launch_wrap) and proposes wrap_a.
    let p_a = install_provider_plugin(
        &plugins_root,
        "provider-a",
        json!({
            "providerId": "acme-stream",
            "protocolVersion": 1,
            "omitLaunchWrap": false,
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": true,
            "agentOpenWrap": wrap_a
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(&p_a, PluginSourceKind::Directory, None, false, false)
        .expect("register provider-a");
    daemon
        .state
        .plugins
        .enable_plugin("provider-a")
        .await
        .expect("enable provider-a");

    // Plugin B proposes the exact SAME wrap_a -> must PASS.
    let p_b = install_provider_plugin(
        &plugins_root,
        "provider-b",
        json!({
            "providerId": "acme-no-wrap",
            "protocolVersion": 1,
            "omitLaunchWrap": true,
            "registerWorktreeManager": false,
            "registerTunnelProvider": false,
            "registerHooks": true,
            "agentOpenWrap": wrap_a
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(&p_b, PluginSourceKind::Directory, None, false, false)
        .expect("register provider-b");
    daemon
        .state
        .plugins
        .enable_plugin("provider-b")
        .await
        .expect("enable provider-b");

    // 1. Same launchWrap passes on provider declaring `session.launch_wrap` and streams reply.
    let provider_stream = daemon
        .state
        .agents
        .snapshots()
        .get_provider("acme-stream")
        .expect("acme-stream");
    let created = daemon
        .state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_stream_1".to_owned()),
            provider: "acme-stream".to_owned(),
            cwd: work_dir.to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Stream test".to_owned()),
            model: Some("acme-model-1".to_owned()),
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create agent with matching launchWrap");
    assert_eq!(created.id, "agt_stream_1");

    // Verify plugin received the exact launchWrap.
    let events_a = read_events(&daemon.state, "provider-a");
    let open_evt = events_a
        .iter()
        .find(|e| e.get("event").and_then(Value::as_str) == Some("provider.session.open"))
        .expect("provider.session.open event");
    assert_eq!(
        open_evt
            .get("detail")
            .and_then(|d| d.get("launchWrap"))
            .and_then(|w| w.get("program")),
        wrap_a.get("program")
    );

    // Send a prompt and verify streaming timeline chunks over `ProviderClient` session events.
    let sess = provider_stream
        .create_session(lyrel_daemon::agent_types::AgentSessionConfig {
            agent_id: "agt_stream_direct".to_owned(),
            provider: "acme-stream".to_owned(),
            cwd: work_dir.to_string_lossy().into_owned(),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            launch_wrap: None,
            credentials_dir: None,
            mcp_endpoint: None,
            open_patch: None,
            ..Default::default()
        })
        .await
        .expect("create direct session");
    let mut rx = sess.events();
    let run = sess
        .send_prompt(AgentPromptInput {
            text: "hello-plugin".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("send prompt");
    assert!(!run.interrupted);

    let mut streamed_texts = Vec::new();
    let mut saw_completed = false;
    while let Ok(evt) = rx.try_recv() {
        match evt {
            AgentStreamEvent::TimelineItem { item, .. } => {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    streamed_texts.push(t.to_owned());
                }
            }
            AgentStreamEvent::TurnCompleted { .. } => {
                saw_completed = true;
            }
            _ => {}
        }
    }
    assert_eq!(
        streamed_texts,
        vec!["Streaming: ".to_owned(), "echo:hello-plugin".to_owned()],
        "expected streamed assistant message chunks"
    );
    assert!(saw_completed, "expected TurnCompleted stream event");

    // 2. Provider omitting `session.launch_wrap` MUST fail closed with `launch_wrap_unsupported`.
    let no_wrap = daemon
        .state
        .agents
        .snapshots()
        .get_provider("acme-no-wrap")
        .expect("acme-no-wrap");
    assert!(!no_wrap.capabilities().supports_launch_wrap);
    let err = daemon
        .state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_no_wrap".to_owned()),
            provider: "acme-no-wrap".to_owned(),
            cwd: work_dir.to_string_lossy().into_owned(),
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
    assert_eq!(err.code(), ERR_LAUNCH_WRAP_UNSUPPORTED);

    // 3. Conflicting launchWrap across plugins MUST fail closed with `launch_wrap_conflict`.
    write_live_config(
        &daemon.state,
        "provider-b",
        json!({
            "providerId": "acme-no-wrap",
            "omitLaunchWrap": true,
            "registerHooks": true,
            "agentOpenWrap": wrap_b
        }),
    );
    let err = daemon
        .state
        .agents
        .create_agent(CreateAgentInput {
            id: Some("agt_conflict".to_owned()),
            provider: "acme-stream".to_owned(),
            cwd: work_dir.to_string_lossy().into_owned(),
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

    daemon.shutdown().await;
}

#[tokio::test]
async fn plugin_worktree_manager_ordering_persistence_timeout_and_git_fallback() {
    let daemon = TestDaemon::start().await;
    assert_eq!(
        DEFAULT_WORKTREE_MANAGER_TIMEOUT,
        Duration::from_secs(120),
        "default worktree manager timeout must be 120s"
    );

    let repo = init_git_repo(daemon._tmp.path());
    let plugins_root = daemon._tmp.path().join("plugins");
    let wt_plugin_dir = install_provider_plugin(
        &plugins_root,
        "acme-wt-plugin",
        json!({
            "providerId": "acme-wt-agent",
            "protocolVersion": 1,
            "registerWorktreeManager": true,
            "worktreeManagerId": "acme-worktree",
            "supportsRemove": true,
            "supportsRestore": true,
            "registerTunnelProvider": false,
            "registerHooks": true
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(
            &wt_plugin_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .expect("register wt plugin");
    daemon
        .state
        .plugins
        .enable_plugin("acme-wt-plugin")
        .await
        .expect("enable wt plugin");

    clear_events(&daemon.state, "acme-wt-plugin");
    let mut ws = daemon.connect_ws().await;
    let create_resp = TestDaemon::rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-wt-create-1",
            "title": "Plugin WT",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo.to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/plugin-wt"
            }
        }),
        "workspace.create.response",
    )
    .await;
    assert_eq!(
        create_resp.get("type").and_then(Value::as_str),
        Some("workspace.create.response"),
        "unexpected create response: {create_resp}"
    );
    let ws_id = create_resp
        .get("payload")
        .and_then(|p| p.get("workspace"))
        .and_then(|w| w.get("workspaceId"))
        .and_then(Value::as_str)
        .expect("workspaceId")
        .to_owned();
    assert_eq!(
        create_resp
            .get("payload")
            .and_then(|p| p.get("workspace"))
            .and_then(|w| w.get("worktreeManagerPluginId"))
            .and_then(Value::as_str),
        Some("acme-wt-plugin")
    );

    // Persisted in SQLite record.
    let persisted = daemon
        .state
        .workspaces
        .get(&ws_id)
        .expect("get workspace")
        .expect("workspace exists");
    assert_eq!(
        persisted.worktree_manager_plugin_id.as_deref(),
        Some("acme-wt-plugin")
    );

    // Verify strict ordering: worktree.create.before -> worktree.manager.create -> worktree.create.after.
    let ordered: Vec<String> = read_events(&daemon.state, "acme-wt-plugin")
        .into_iter()
        .filter_map(|e| {
            e.get("event")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .collect();
    assert_eq!(
        ordered,
        vec![
            "worktree.create.before".to_owned(),
            "worktree.manager.create".to_owned(),
            "worktree.create.after".to_owned(),
        ]
    );

    // Plugin handles remove and restore when enabled.
    let archived_plugin = daemon
        .state
        .plugins
        .worktree_managers()
        .archive_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &ws_id,
            true,
        )
        .await
        .expect("archive via plugin");
    assert!(archived_plugin.handled_by_plugin);
    assert!(archived_plugin.fallback_reason.is_none());

    let restored_plugin = daemon
        .state
        .plugins
        .worktree_managers()
        .restore_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &ws_id,
        )
        .await
        .expect("restore via plugin");
    assert!(restored_plugin.handled_by_plugin);
    assert!(restored_plugin.fallback_reason.is_none());

    // Declined remove/restore safely falls back to built-in Git flow!
    write_live_config(
        &daemon.state,
        "acme-wt-plugin",
        json!({
            "providerId": "acme-wt-agent",
            "registerWorktreeManager": true,
            "declineRemove": true,
            "declineRestore": true
        }),
    );
    let declined_arch = daemon
        .state
        .plugins
        .worktree_managers()
        .archive_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &ws_id,
            true,
        )
        .await
        .expect("archive fallback on decline");
    assert!(!declined_arch.handled_by_plugin);
    assert_eq!(
        declined_arch.fallback_reason.as_deref(),
        Some("declined_by_policy")
    );
    assert!(declined_arch.outcome.workspace.archived_at.is_some());

    let declined_rest = daemon
        .state
        .plugins
        .worktree_managers()
        .restore_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &ws_id,
        )
        .await
        .expect("restore fallback on decline");
    assert!(!declined_rest.handled_by_plugin);
    assert_eq!(
        declined_rest.fallback_reason.as_deref(),
        Some("declined_by_policy")
    );
    assert!(declined_rest.workspace.archived_at.is_none());

    // Real built-in Git managed worktree marked as plugin-owned falls back when plugin is stopped.
    let git_ws = create_workspace(
        daemon.state.file_guard.lyrel_home(),
        &daemon.state.workspaces,
        CreateWorkspaceOptions {
            explicit_id: None,
            project_id: None,
            isolation: WorkspaceIsolation::NewWorktree {
                repo_root: repo.clone(),
                base_ref: "main".to_owned(),
                branch_action: BranchAction::BranchOff,
                branch_name: Some("feat/fallback-after-stop".to_owned()),
            },
            title: None,
            background: false,
            internal: false,
        },
    )
    .expect("create git worktree");
    daemon
        .state
        .workspaces
        .update_record(&git_ws.workspace.workspace_id, |r| {
            r.worktree_manager_plugin_id = Some("acme-wt-plugin".to_owned());
        })
        .expect("stamp owner");

    // Timeout enforcement via deterministic override (no 120s sleep!).
    write_live_config(
        &daemon.state,
        "acme-wt-plugin",
        json!({
            "providerId": "acme-wt-agent",
            "registerWorktreeManager": true,
            "worktreeCreateDelayMs": 400
        }),
    );
    daemon
        .state
        .plugins
        .worktree_managers()
        .set_timeout_override(Some(Duration::from_millis(80)));
    let timeout_err = daemon
        .state
        .plugins
        .worktree_managers()
        .create_worktree(
            &daemon.state.workspaces,
            PluginWorktreeCreateRequest {
                workspace_id: "ws_timeout_test".to_owned(),
                project_id: None,
                repo_root: repo,
                base_ref: "main".to_owned(),
                branch_action: BranchAction::BranchOff,
                branch_name: Some("feat/timeout".to_owned()),
                title: None,
                background: false,
                internal: false,
            },
            Some("acme-wt-plugin"),
        )
        .await
        .unwrap_err();
    assert_eq!(timeout_err.code, ERR_WORKTREE_MANAGER_TIMEOUT);
    daemon
        .state
        .plugins
        .worktree_managers()
        .set_timeout_override(None);

    // Disable owning plugin -> remove/restore safely fall back to built-in Git flow.
    daemon
        .state
        .plugins
        .disable_plugin("acme-wt-plugin")
        .await
        .expect("disable wt plugin");
    let stopped_arch = daemon
        .state
        .plugins
        .worktree_managers()
        .archive_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &git_ws.workspace.workspace_id,
            true,
        )
        .await
        .expect("archive fallback when plugin stopped");
    assert!(!stopped_arch.handled_by_plugin);
    assert_eq!(
        stopped_arch.fallback_reason.as_deref(),
        Some("plugin_unavailable")
    );
    assert!(stopped_arch.outcome.directory_removed);

    let stopped_rest = daemon
        .state
        .plugins
        .worktree_managers()
        .restore_with_fallback(
            daemon.state.file_guard.lyrel_home(),
            &daemon.state.workspaces,
            &git_ws.workspace.workspace_id,
        )
        .await
        .expect("restore fallback when plugin stopped");
    assert!(!stopped_rest.handled_by_plugin);
    assert_eq!(
        stopped_rest.fallback_reason.as_deref(),
        Some("plugin_unavailable")
    );
    assert!(stopped_rest.workspace.archived_at.is_none());

    daemon.shutdown().await;
}

#[tokio::test]
async fn plugin_tunnel_provider_connecting_ready_stability_and_abort_cleanup() {
    let daemon = TestDaemon::start().await;
    let plugins_root = daemon._tmp.path().join("plugins");
    let tun_plugin_dir = install_provider_plugin(
        &plugins_root,
        "acme-tunnel-plugin",
        json!({
            "providerId": "acme-tun-agent",
            "protocolVersion": 1,
            "registerWorktreeManager": false,
            "registerTunnelProvider": true,
            "tunnelProviderId": "acme-tunnel",
            "tunnelStability": "stable",
            "registerHooks": false
        }),
    );
    daemon
        .state
        .plugins
        .register_local_plugin(
            &tun_plugin_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .expect("register tunnel plugin");
    daemon
        .state
        .plugins
        .enable_plugin("acme-tunnel-plugin")
        .await
        .expect("enable tunnel plugin");

    let providers = daemon.state.tunnels.list_providers().await;
    assert!(
        providers.iter().any(|p| p.id == "acme-tunnel"),
        "plugin tunnel provider must appear in TunnelManager::list_providers"
    );

    let mut rx = daemon.state.tunnels.subscribe_exposures();
    let target = TunnelExposureTarget {
        host: "127.0.0.1".to_owned(),
        port: 8080,
        label: Some("demo".to_owned()),
        slug: None,
    };

    // 1. Open -> observes `connecting` -> `ready` with `TunnelStability::Stable`.
    let exposure = daemon
        .state
        .tunnels
        .open_exposure(Some("exp_1".to_owned()), "acme-tunnel", target.clone())
        .await
        .expect("open plugin tunnel exposure");
    assert_eq!(exposure.state, TunnelExposureState::Ready);
    assert_eq!(exposure.stability, Some(TunnelStability::Stable));
    assert!(
        exposure
            .url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://"))
    );

    let mut saw_connecting = false;
    let mut saw_ready = false;
    while let Ok(evt) = rx.try_recv() {
        if evt.id == "exp_1" {
            if evt.state == TunnelExposureState::Connecting {
                saw_connecting = true;
            }
            if evt.state == TunnelExposureState::Ready
                && evt.stability == Some(TunnelStability::Stable)
            {
                saw_ready = true;
            }
        }
    }
    assert!(saw_connecting, "expected connecting state update");
    assert!(
        saw_ready,
        "expected ready state update with stability=stable"
    );

    // 2. Explicit close immediately triggers `__lyrel.tunnel.close` cleanup.
    let closed = daemon
        .state
        .tunnels
        .close_exposure("exp_1")
        .await
        .expect("close exposure");
    assert!(closed);
    wait_until(
        Duration::from_secs(3),
        || {
            read_events(&daemon.state, "acme-tunnel-plugin")
                .iter()
                .any(|e| e.get("event").and_then(Value::as_str) == Some("tunnel.close"))
        },
        "plugin did not record tunnel.close on close_exposure",
    )
    .await;

    // 3. Timeout / abort mid-connect transitions to Error and sends abort cleanup.
    clear_events(&daemon.state, "acme-tunnel-plugin");
    write_live_config(
        &daemon.state,
        "acme-tunnel-plugin",
        json!({
            "providerId": "acme-tun-agent",
            "registerTunnelProvider": true,
            "tunnelProviderId": "acme-tunnel",
            "tunnelStability": "stable",
            "tunnelMode": "hang"
        }),
    );
    daemon
        .state
        .plugins
        .tunnel_providers()
        .set_ready_timeout_override(Some(Duration::from_millis(120)));
    let err = daemon
        .state
        .tunnels
        .open_exposure(
            Some("exp_timeout".to_owned()),
            "acme-tunnel",
            target.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "tunnel_timeout");
    assert_eq!(
        daemon
            .state
            .tunnels
            .get_exposure("exp_timeout")
            .unwrap()
            .state,
        TunnelExposureState::Error
    );
    wait_until(
        Duration::from_secs(3),
        || {
            read_events(&daemon.state, "acme-tunnel-plugin")
                .iter()
                .any(|e| {
                    e.get("event").and_then(Value::as_str) == Some("tunnel.close")
                        && e.get("detail")
                            .and_then(|d| d.get("reason"))
                            .and_then(Value::as_str)
                            == Some("aborted")
                })
        },
        "plugin did not receive aborted tunnel.close after timeout",
    )
    .await;
    daemon
        .state
        .plugins
        .tunnel_providers()
        .set_ready_timeout_override(None);

    // 4. Disabling the owning plugin unregisters the provider and closes active exposures.
    write_live_config(
        &daemon.state,
        "acme-tunnel-plugin",
        json!({
            "providerId": "acme-tun-agent",
            "registerTunnelProvider": true,
            "tunnelProviderId": "acme-tunnel",
            "tunnelStability": "stable"
        }),
    );
    let exp2 = daemon
        .state
        .tunnels
        .open_exposure(Some("exp_stop".to_owned()), "acme-tunnel", target)
        .await
        .expect("open exp_stop");
    assert_eq!(exp2.state, TunnelExposureState::Ready);

    daemon
        .state
        .plugins
        .disable_plugin("acme-tunnel-plugin")
        .await
        .expect("disable tunnel plugin");
    wait_until(
        Duration::from_secs(3),
        || {
            daemon
                .state
                .tunnels
                .get_exposure("exp_stop")
                .is_some_and(|e| {
                    matches!(
                        e.state,
                        TunnelExposureState::Closed | TunnelExposureState::Error
                    )
                })
        },
        "active exposure was not cleaned up when plugin disabled",
    )
    .await;
    let remaining = daemon.state.tunnels.list_providers().await;
    assert!(
        !remaining.iter().any(|p| p.id == "acme-tunnel"),
        "plugin tunnel provider must be unregistered after disable"
    );

    daemon.shutdown().await;
}

//! Offline black-box integration tests for browser automation tools:
//! - `browser.host.register.request`/`.response` wired into `owned_subscriptions`
//! - `(hostWindow, workspace)` ownership routing with zero cross-workspace cross-talk
//! - All 23 `browser_*` tools wired through `LyrelToolCatalog` <-> `BrowserHostRegistry`
//! - `browser.automation.execute.request` <-> `.response` reverse RPC correlation, timeout, disconnect cleanup
//! - Strict unknown-field rejection, `http://`/`https://` URL validation, `/^@e\d+$/` element ref validation
//! - `browser_screenshot` strips `dataBase64` and emits MCP inline `image/png` content block
//! - Daemon browser-tools toggle + `ToolPolicy` gating
//! - External `/mcp` permanently hard-excludes all 23 `browser_*` tools under all 9 `OWNER_PERMISSIONS`

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agents::CreateAgentInput;
use lyrel_daemon::agents::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentPromptInput, AgentProviderError,
    AgentRunResult, AgentSession, AgentSessionConfig, AgentStatus, AgentStreamEvent, BoxFuture,
    OutOfBandCommandResult, PermissionResponse, ProviderCatalog, ProviderClient, RewindResult,
    RewindScope, SteerOptions, SteerResult, ToolPolicy,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::mcp_tools::{LyrelToolCatalog, ToolGroup};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::browser_automation::{
    BROWSER_AUTOMATION_COMMANDS, BROWSER_TOOL_NAMES,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct CaptureMcpSession {
    id: String,
    events_tx: broadcast::Sender<AgentStreamEvent>,
}

impl AgentSession for CaptureMcpSession {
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
        self.events_tx.subscribe()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct CaptureMcpProvider {
    id: String,
    endpoints: Mutex<BTreeMap<String, String>>,
}

impl CaptureMcpProvider {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            endpoints: Mutex::new(BTreeMap::new()),
        }
    }

    fn token_for(&self, agent_id: &str) -> String {
        self.endpoints
            .lock()
            .unwrap()
            .get(agent_id)
            .cloned()
            .expect("captured MCP token for agent")
    }
}

impl ProviderClient for CaptureMcpProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_mcp_servers: true,
            supports_tool_invocations: true,
            ..AgentCapabilityFlags::default()
        }
    }

    fn supports_native_paseo_tools(&self) -> bool {
        false
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let id = self.id.clone();
        Box::pin(async move {
            Ok(ProviderCatalog {
                provider: id,
                available: true,
                capabilities: AgentCapabilityFlags::default(),
                models: Vec::new(),
                modes: Vec::new(),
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
        if let Some(ep) = config.mcp_endpoint {
            self.endpoints
                .lock()
                .unwrap()
                .insert(config.agent_id.clone(), ep.token);
        }
        let id = config.agent_id;
        let (events_tx, _) = broadcast::channel(8);
        Box::pin(async move {
            Ok(Arc::new(CaptureMcpSession { id, events_tx }) as Arc<dyn AgentSession>)
        })
    }

    fn resume_session(
        &self,
        _handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        self.create_session(config)
    }
}

async fn start_server(
    home: &TempDir,
) -> (
    DaemonHttpServer,
    Arc<SharedDaemonState>,
    Arc<CaptureMcpProvider>,
) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_browser_tools".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .unwrap();
    let provider = Arc::new(CaptureMcpProvider::new("capture-mcp"));
    let state = Arc::new(
        SharedDaemonState::initialize_with_providers(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
            vec![provider.clone()],
        )
        .expect("SharedDaemonState::initialize_with_providers should succeed"),
    );
    let config = HttpServerConfig {
        server_id: "srv_browser_tools".to_owned(),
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
        .expect("server bind should succeed");
    (server, state, provider)
}

async fn recv_ws_json(ws: &mut WsStream) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for ws frame")
        .expect("ws stream ended unexpectedly")
        .expect("ws frame error");
    match msg {
        Message::Text(text) => serde_json::from_str(&text).expect("valid JSON text frame"),
        other => panic!("expected text frame, got {other:?}"),
    }
}

async fn connect_owner_ws(
    addr: SocketAddr,
    state: &SharedDaemonState,
    client_id: &str,
    seed: [u8; 32],
) -> WsStream {
    let inv = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: client_id.to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let pub_b64 = ed25519_public_key_b64(&seed);
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "device": { "alg": "ed25519", "publicKeyB64": pub_b64, "label": client_id },
        "invite": inv.token,
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
            "browser_host": {
                "hostKind": "desktop",
                "label": client_id,
                "supportedCommands": BROWSER_AUTOMATION_COMMANDS
            }
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = recv_ws_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig_b64 = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig_b64 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let admitted = recv_ws_json(&mut ws).await;
    assert_eq!(admitted["type"], "session");
    assert_eq!(admitted["message"]["payload"]["status"], "server_info");
    ws
}

async fn send_session(ws: &mut WsStream, msg: Value) {
    let wrapped = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
}

async fn register_browser_host(
    ws: &mut WsStream,
    request_id: &str,
    label: &str,
    instance_id: Option<&str>,
    host_window: Option<&str>,
    workspace_id: Option<&str>,
    supported_commands: &[&str],
) -> Value {
    let mut msg = json!({
        "type": "browser.host.register.request",
        "requestId": request_id,
        "hostKind": "desktop",
        "label": label,
        "supportedCommands": supported_commands,
    });
    if let Some(id) = instance_id {
        msg["instanceId"] = json!(id);
    }
    if let Some(win) = host_window {
        msg["hostWindow"] = json!(win);
    }
    if let Some(wid) = workspace_id {
        msg["workspaceId"] = json!(wid);
    }
    send_session(ws, msg).await;
    loop {
        let frame = recv_ws_json(ws).await;
        let inner = if frame["type"] == "session" {
            frame["message"].clone()
        } else {
            frame
        };
        if inner["type"] == "browser.host.register.response"
            && inner["payload"]["requestId"] == request_id
        {
            return inner["payload"].clone();
        }
    }
}

async fn recv_execute_request(ws: &mut WsStream) -> Value {
    loop {
        let frame = recv_ws_json(ws).await;
        if frame["type"] == "session"
            && frame["message"]["type"] == "browser.automation.execute.request"
        {
            return frame["message"].clone();
        }
    }
}

async fn http_post_json(addr: SocketAddr, path: &str, bearer: &str, body: &Value) -> (u16, Value) {
    let body_bytes = serde_json::to_vec(body).unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {bearer}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.write_all(&body_bytes).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("valid HTTP response");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let json_val: Value = serde_json::from_str(resp_body).expect("JSON response body");
    (status, json_val)
}

async fn create_agent_with_token(
    state: &SharedDaemonState,
    provider: &CaptureMcpProvider,
    home: &TempDir,
    workspace_id: Option<&str>,
    tool_policy: ToolPolicy,
) -> (String, String) {
    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: provider.id.clone(),
            cwd: home.path().to_string_lossy().into_owned(),
            workspace_id: workspace_id.map(ToOwned::to_owned),
            title: Some("Browser Agent".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy,
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create_agent should succeed");
    let token = provider.token_for(&agent.id);
    (agent.id, token)
}

async fn mcp_call(addr: SocketAddr, token: &str, id: i64, name: &str, args: Value) -> (u16, Value) {
    http_post_json(
        addr,
        "/_internal/mcp/agents",
        token,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }),
    )
    .await
}

fn allow_all_browser_policy() -> ToolPolicy {
    ToolPolicy {
        preapproved: BROWSER_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect(),
        ..ToolPolicy::default()
    }
}

#[tokio::test]
async fn browser_tools_all_23_browser_tools_registered_and_reverse_rpc_with_disconnect_cleanup() {
    // 1. Default catalog registers all 23 browser tools under ToolGroup::Browser.
    let catalog = LyrelToolCatalog::default_catalog();
    let browser_defs: HashSet<String> = catalog
        .all()
        .iter()
        .filter(|t| t.group == ToolGroup::Browser)
        .map(|t| t.name.clone())
        .collect();
    assert_eq!(browser_defs.len(), 23);
    for tool_name in BROWSER_TOOL_NAMES {
        assert!(
            browser_defs.contains(tool_name),
            "missing browser tool in LyrelToolCatalog: {tool_name}"
        );
    }

    // 2. Real daemon HTTP + WS E2E registration, discovery, reverse RPC, and disconnect cleanup.
    let home = TempDir::new().unwrap();
    let (server, state, provider) = start_server(&home).await;
    let addr = server.local_addr();

    let mut host_ws = connect_owner_ws(addr, &state, "desktop-host-1", [1u8; 32]).await;
    let reg = register_browser_host(
        &mut host_ws,
        "reg-1",
        "Desktop Main",
        Some("inst-main"),
        Some("win-1"),
        Some("ws-1"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;
    assert_eq!(reg["registered"], true);
    let sub_id = reg["subscriptionId"]
        .as_str()
        .expect("server-assigned UUID")
        .to_owned();
    assert!(!sub_id.is_empty());

    let (_agent_id, token) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-1"),
        allow_all_browser_policy(),
    )
    .await;

    // browser_list_hosts returns the registered host without reverse RPC.
    let (st, list_hosts) = mcp_call(addr, &token, 1, "browser_list_hosts", json!({})).await;
    assert_eq!(st, 200);
    assert_eq!(list_hosts["result"]["isError"], false);
    let hosts = list_hosts["result"]["structuredContent"]["hosts"]
        .as_array()
        .unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0]["subscriptionId"], sub_id);
    assert_eq!(hosts[0]["hostWindow"], "win-1");
    assert_eq!(hosts[0]["workspaceId"], "ws-1");

    // Trigger browser_navigate via /_internal/mcp/agents and answer on WS host.
    let call_task = tokio::spawn(async move {
        mcp_call(
            addr,
            &token,
            2,
            "browser_navigate",
            json!({ "browserId": "tab-1", "url": "https://example.com/app" }),
        )
        .await
    });

    let exec_msg = recv_execute_request(&mut host_ws).await;
    assert_eq!(exec_msg["type"], "browser.automation.execute.request");
    assert_eq!(exec_msg["subscriptionId"], sub_id);
    assert_eq!(exec_msg["workspaceId"], "ws-1");
    assert_eq!(exec_msg["command"]["command"], "navigate");
    assert_eq!(exec_msg["command"]["args"]["browserId"], "tab-1");
    assert_eq!(
        exec_msg["command"]["args"]["url"],
        "https://example.com/app"
    );
    let req_id = exec_msg["requestId"].as_str().unwrap().to_owned();

    send_session(
        &mut host_ws,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": req_id,
                "ok": true,
                "result": { "browserId": "tab-1", "url": "https://example.com/app", "title": "App" }
            }
        }),
    )
    .await;

    let (st, nav_resp) = call_task.await.unwrap();
    assert_eq!(st, 200);
    assert_eq!(
        nav_resp["result"]["isError"], false,
        "unexpected: {nav_resp}"
    );
    assert_eq!(nav_resp["result"]["structuredContent"]["title"], "App");

    // Trigger another call and drop the host socket mid-flight -> fails immediately.
    let (_agent2, token2) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-1"),
        allow_all_browser_policy(),
    )
    .await;
    let token2_disconnect = token2.clone();
    let inflight = tokio::spawn(async move {
        mcp_call(
            addr,
            &token2_disconnect,
            3,
            "browser_snapshot",
            json!({ "browserId": "tab-1" }),
        )
        .await
    });
    let pending_msg = recv_execute_request(&mut host_ws).await;
    assert_eq!(pending_msg["type"], "browser.automation.execute.request");
    host_ws.close(None).await.unwrap();
    drop(host_ws);

    let (st, failed_resp) = tokio::time::timeout(Duration::from_secs(3), inflight)
        .await
        .expect("in-flight reverse RPC must fail immediately on disconnect")
        .unwrap();
    assert_eq!(st, 200);
    assert_eq!(failed_resp["result"]["isError"], true);
    let err_text = failed_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        err_text.contains("disconnect") || err_text.contains("closed"),
        "expected disconnect error, got: {err_text}"
    );

    // Host must now be automatically unregistered.
    let (st, after_list) = mcp_call(addr, &token2, 4, "browser_list_hosts", json!({})).await;
    assert_eq!(st, 200);
    assert_eq!(
        after_list["result"]["structuredContent"]["hosts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(state.browser_tools.host_count(), 0);
    assert_eq!(state.browser_tools.pending_count(), 0);

    server.shutdown().await;
}

#[tokio::test]
async fn browser_tools_host_window_workspace_routing_no_cross_talk_and_spoof_rejection() {
    let home = TempDir::new().unwrap();
    let (server, state, provider) = start_server(&home).await;
    let addr = server.local_addr();

    let mut host_ws1 = connect_owner_ws(addr, &state, "host-ws1", [2u8; 32]).await;
    let mut host_ws2 = connect_owner_ws(addr, &state, "host-ws2", [3u8; 32]).await;

    let reg1 = register_browser_host(
        &mut host_ws1,
        "reg-ws1",
        "Win1 WS1",
        Some("inst-ws1"),
        Some("win-1"),
        Some("ws-1"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;
    let sub1 = reg1["subscriptionId"].as_str().unwrap().to_owned();

    let reg2 = register_browser_host(
        &mut host_ws2,
        "reg-ws2",
        "Win2 WS2",
        Some("inst-ws2"),
        Some("win-2"),
        Some("ws-2"),
        &["list_tabs"],
    )
    .await;
    let sub2 = reg2["subscriptionId"].as_str().unwrap().to_owned();

    let (_a1, tok_ws1) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-1"),
        allow_all_browser_policy(),
    )
    .await;
    let (_a2, tok_ws2) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-2"),
        allow_all_browser_policy(),
    )
    .await;
    let (_a3, tok_ws3) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-3"),
        allow_all_browser_policy(),
    )
    .await;

    // browser_list_hosts isolates by workspace.
    let (_, list1) = mcp_call(addr, &tok_ws1, 1, "browser_list_hosts", json!({})).await;
    let hosts1 = list1["result"]["structuredContent"]["hosts"]
        .as_array()
        .unwrap();
    assert_eq!(hosts1.len(), 1);
    assert_eq!(hosts1[0]["subscriptionId"], sub1);

    let (_, list2) = mcp_call(addr, &tok_ws2, 2, "browser_list_hosts", json!({})).await;
    let hosts2 = list2["result"]["structuredContent"]["hosts"]
        .as_array()
        .unwrap();
    assert_eq!(hosts2.len(), 1);
    assert_eq!(hosts2[0]["subscriptionId"], sub2);

    let (_, list3) = mcp_call(addr, &tok_ws3, 3, "browser_list_hosts", json!({})).await;
    assert_eq!(
        list3["result"]["structuredContent"]["hosts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // ws-3 MUST NOT cross-talk to ws-1 or ws-2.
    let (_, no_host) = mcp_call(addr, &tok_ws3, 4, "browser_list_tabs", json!({})).await;
    assert_eq!(no_host["result"]["isError"], true);
    assert_eq!(no_host["result"]["errorCode"], "browser_host_not_found");

    // ws-1 agent cannot override workspaceId to ws-2 or explicitly target sub2.
    let (_, ws_override) = mcp_call(
        addr,
        &tok_ws1,
        5,
        "browser_list_tabs",
        json!({ "workspaceId": "ws-2" }),
    )
    .await;
    assert_eq!(ws_override["result"]["isError"], true);
    assert_eq!(
        ws_override["result"]["errorCode"],
        "browser_workspace_mismatch"
    );

    let (_, cross_host) = mcp_call(
        addr,
        &tok_ws1,
        6,
        "browser_list_tabs",
        json!({ "hostId": sub2 }),
    )
    .await;
    assert_eq!(cross_host["result"]["isError"], true);
    assert_eq!(
        cross_host["result"]["errorCode"],
        "browser_workspace_mismatch"
    );

    // Unsupported command on ws-2 restricted host returns readable error.
    let (_, unsupported) = mcp_call(
        addr,
        &tok_ws2,
        7,
        "browser_new_tab",
        json!({ "url": "https://example.com" }),
    )
    .await;
    assert_eq!(unsupported["result"]["isError"], true);
    assert_eq!(
        unsupported["result"]["errorCode"],
        "browser_command_not_supported"
    );

    // Spoofed execute.response from host_ws2 MUST be ignored while real host_ws1 reply succeeds.
    let tok_ws1_call = tok_ws1.clone();
    let call_task = tokio::spawn(async move {
        mcp_call(addr, &tok_ws1_call, 8, "browser_list_tabs", json!({})).await
    });
    let exec_msg = recv_execute_request(&mut host_ws1).await;
    assert_eq!(exec_msg["subscriptionId"], sub1);
    let req_id = exec_msg["requestId"].as_str().unwrap().to_owned();

    // Attacker host_ws2 attempts to spoof completion.
    send_session(
        &mut host_ws2,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": req_id,
                "ok": true,
                "result": { "tabs": ["SPOOFED"] }
            }
        }),
    )
    .await;
    // Sync host_ws2 by sending a ping/register so daemon definitely processed the spoof frame.
    let _ = register_browser_host(
        &mut host_ws2,
        "reg-ws2-sync",
        "Win2 WS2",
        Some("inst-ws2"),
        Some("win-2"),
        Some("ws-2"),
        &["list_tabs"],
    )
    .await;
    assert_eq!(state.browser_tools.pending_count(), 1);

    // Legitimate host_ws1 completes the request.
    send_session(
        &mut host_ws1,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": req_id,
                "ok": true,
                "result": { "tabs": ["legit-tab"] }
            }
        }),
    )
    .await;
    let (_, legit_resp) = call_task.await.unwrap();
    assert_eq!(legit_resp["result"]["isError"], false);
    assert_eq!(
        legit_resp["result"]["structuredContent"]["tabs"],
        json!(["legit-tab"])
    );

    // Second window in the SAME workspace (ws-1) requires hostWindow disambiguation.
    let mut host_ws1_b = connect_owner_ws(addr, &state, "host-ws1-b", [4u8; 32]).await;
    let reg1b = register_browser_host(
        &mut host_ws1_b,
        "reg-ws1-b",
        "Win3 WS1",
        Some("inst-ws1-b"),
        Some("win-3"),
        Some("ws-1"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;
    let sub1b = reg1b["subscriptionId"].as_str().unwrap().to_owned();

    let (_, ambig) = mcp_call(addr, &tok_ws1, 9, "browser_list_tabs", json!({})).await;
    assert_eq!(ambig["result"]["isError"], true);
    assert_eq!(ambig["result"]["errorCode"], "browser_host_ambiguous");

    // Explicitly passing hostWindow: "win-3" routes unambiguously to host_ws1_b.
    let tok_ws1_b = tok_ws1.clone();
    let win3_task = tokio::spawn(async move {
        mcp_call(
            addr,
            &tok_ws1_b,
            10,
            "browser_list_tabs",
            json!({ "hostWindow": "win-3" }),
        )
        .await
    });
    let exec_b = recv_execute_request(&mut host_ws1_b).await;
    assert_eq!(exec_b["subscriptionId"], sub1b);
    send_session(
        &mut host_ws1_b,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": exec_b["requestId"],
                "ok": true,
                "result": { "window": "win-3" }
            }
        }),
    )
    .await;
    let (_, win3_resp) = win3_task.await.unwrap();
    assert_eq!(win3_resp["result"]["isError"], false);
    assert_eq!(win3_resp["result"]["structuredContent"]["window"], "win-3");

    // Closing host_ws1 leaves host_ws1_b unique in ws-1.
    host_ws1.close(None).await.unwrap();
    drop(host_ws1);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if state.browser_tools.host_count() == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("host_ws1 should unregister cleanly");

    server.shutdown().await;
}

#[tokio::test]
async fn browser_tools_all_22_reverse_rpc_commands_strict_validation_url_ref_and_screenshot() {
    let home = TempDir::new().unwrap();
    let (server, state, provider) = start_server(&home).await;
    let addr = server.local_addr();

    let mut host_ws = connect_owner_ws(addr, &state, "host-all22", [5u8; 32]).await;
    let _reg = register_browser_host(
        &mut host_ws,
        "reg-all22",
        "All 22",
        Some("inst-all22"),
        Some("win-all"),
        Some("ws-all"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;

    let (_a, token) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-all"),
        allow_all_browser_policy(),
    )
    .await;

    // 1. Strict BrowserAutomationExecuteRequest rejects unknown top-level fields.
    let bad_exec_req = json!({
        "type": "browser.automation.execute.request",
        "requestId": "req-strict-1",
        "unknownTopField": true,
        "command": { "command": "list_tabs", "args": {} }
    });
    assert!(
        serde_json::from_value::<
            lyrel_protocol::session::browser_automation::BrowserAutomationExecuteRequest,
        >(bad_exec_req)
        .is_err(),
        "BrowserAutomationExecuteRequest must reject unknown fields"
    );

    // 2. Strict sub-args reject unknown fields for list_tabs, new_tab, snapshot, back, forward, reload, close_tab.
    let strict_cases = vec![
        ("browser_list_tabs", json!({ "extra": 1 })),
        (
            "browser_new_tab",
            json!({ "url": "https://example.com", "extra": true }),
        ),
        (
            "browser_snapshot",
            json!({ "browserId": "tab-1", "extra": true }),
        ),
        (
            "browser_back",
            json!({ "browserId": "tab-1", "extra": true }),
        ),
        (
            "browser_forward",
            json!({ "browserId": "tab-1", "extra": true }),
        ),
        (
            "browser_reload",
            json!({ "browserId": "tab-1", "extra": true }),
        ),
        (
            "browser_close_tab",
            json!({ "browserId": "tab-1", "extra": true }),
        ),
    ];
    for (idx, (tool, bad_args)) in strict_cases.into_iter().enumerate() {
        let (_, resp) = mcp_call(addr, &token, 100 + idx as i64, tool, bad_args).await;
        assert_eq!(
            resp["result"]["isError"], true,
            "{tool} should reject unknown field: {resp}"
        );
        assert_eq!(
            resp["result"]["errorCode"], "invalid_browser_arguments",
            "{tool}: {resp}"
        );
    }

    // 3. URL validation enforces http:// or https:// only on new_tab.url and navigate.url.
    for bad_url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<h1>x</h1>",
        "ftp://example.com/file",
        "https://",
        "https://example.com/a b",
    ] {
        let (_, r1) = mcp_call(
            addr,
            &token,
            200,
            "browser_new_tab",
            json!({ "url": bad_url }),
        )
        .await;
        assert_eq!(
            r1["result"]["isError"], true,
            "new_tab must reject {bad_url}"
        );
        assert_eq!(
            r1["result"]["errorCode"], "invalid_browser_url",
            "new_tab: {r1}"
        );

        let (_, r2) = mcp_call(
            addr,
            &token,
            201,
            "browser_navigate",
            json!({ "browserId": "tab-1", "url": bad_url }),
        )
        .await;
        assert_eq!(
            r2["result"]["isError"], true,
            "navigate must reject {bad_url}"
        );
        assert_eq!(
            r2["result"]["errorCode"], "invalid_browser_url",
            "navigate: {r2}"
        );
    }

    // 4. Element ref validation enforces /^@e\d+$/ on ref, fromRef, toRef, sourceRef, targetRef.
    for bad_ref in ["e1", "@x1", "@e", "@e1a", "@e-1", ""] {
        let (_, rc) = mcp_call(
            addr,
            &token,
            300,
            "browser_click",
            json!({ "browserId": "tab-1", "ref": bad_ref }),
        )
        .await;
        assert_eq!(
            rc["result"]["errorCode"], "invalid_element_ref",
            "click {bad_ref}: {rc}"
        );

        let (_, rd) = mcp_call(
            addr,
            &token,
            301,
            "browser_drag",
            json!({ "browserId": "tab-1", "fromRef": bad_ref, "toRef": "@e2" }),
        )
        .await;
        assert_eq!(
            rd["result"]["errorCode"], "invalid_element_ref",
            "drag fromRef {bad_ref}: {rd}"
        );

        let (_, rd2) = mcp_call(
            addr,
            &token,
            302,
            "browser_drag",
            json!({ "browserId": "tab-1", "sourceRef": "@e1", "targetRef": bad_ref }),
        )
        .await;
        assert_eq!(
            rd2["result"]["errorCode"], "invalid_element_ref",
            "drag targetRef {bad_ref}: {rd2}"
        );
    }

    // 5. Execute all 22 reverse-RPC commands cleanly; verify browser_screenshot strips dataBase64.
    let commands: Vec<(&str, &str, Value)> = vec![
        ("browser_list_tabs", "list_tabs", json!({})),
        (
            "browser_new_tab",
            "new_tab",
            json!({ "url": "https://example.com" }),
        ),
        (
            "browser_snapshot",
            "snapshot",
            json!({ "browserId": "tab-1" }),
        ),
        (
            "browser_click",
            "click",
            json!({ "browserId": "tab-1", "ref": "@e1" }),
        ),
        (
            "browser_fill",
            "fill",
            json!({ "browserId": "tab-1", "ref": "@e2", "value": "hello" }),
        ),
        (
            "browser_wait",
            "wait",
            json!({ "browserId": "tab-1", "text": "Ready" }),
        ),
        (
            "browser_type",
            "type",
            json!({ "browserId": "tab-1", "text": "abc", "ref": "@e2" }),
        ),
        (
            "browser_keypress",
            "keypress",
            json!({ "browserId": "tab-1", "key": "Enter" }),
        ),
        (
            "browser_navigate",
            "navigate",
            json!({ "browserId": "tab-1", "url": "http://localhost:3000/" }),
        ),
        ("browser_back", "back", json!({ "browserId": "tab-1" })),
        (
            "browser_forward",
            "forward",
            json!({ "browserId": "tab-1" }),
        ),
        ("browser_reload", "reload", json!({ "browserId": "tab-1" })),
        (
            "browser_screenshot",
            "screenshot",
            json!({ "browserId": "tab-1", "fullPage": true }),
        ),
        (
            "browser_upload",
            "upload",
            json!({ "browserId": "tab-1", "ref": "@e3", "paths": ["a.txt"] }),
        ),
        (
            "browser_select",
            "select",
            json!({ "browserId": "tab-1", "ref": "@e4", "value": "opt1" }),
        ),
        (
            "browser_hover",
            "hover",
            json!({ "browserId": "tab-1", "ref": "@e5" }),
        ),
        (
            "browser_drag",
            "drag",
            json!({ "browserId": "tab-1", "fromRef": "@e6", "toRef": "@e7" }),
        ),
        (
            "browser_logs",
            "logs",
            json!({ "browserId": "tab-1", "limit": 10 }),
        ),
        (
            "browser_evaluate",
            "evaluate",
            json!({ "browserId": "tab-1", "script": "document.title" }),
        ),
        (
            "browser_scroll",
            "scroll",
            json!({ "browserId": "tab-1", "ref": "@e8", "deltaY": 120 }),
        ),
        (
            "browser_resize",
            "resize",
            json!({ "browserId": "tab-1", "width": 1280, "height": 720 }),
        ),
        (
            "browser_close_tab",
            "close_tab",
            json!({ "browserId": "tab-1" }),
        ),
    ];
    assert_eq!(commands.len(), 22);

    let fake_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    for (idx, (tool, expected_cmd, args)) in commands.into_iter().enumerate() {
        let tok_c = token.clone();
        let tool_owned = tool.to_owned();
        let call_task = tokio::spawn(async move {
            mcp_call(addr, &tok_c, 500 + idx as i64, &tool_owned, args).await
        });

        let exec_msg = recv_execute_request(&mut host_ws).await;
        assert_eq!(exec_msg["command"]["command"], expected_cmd);
        let req_id = exec_msg["requestId"].as_str().unwrap().to_owned();

        let result_payload = if tool == "browser_screenshot" {
            json!({
                "browserId": "tab-1",
                "width": 1280,
                "height": 720,
                "dataBase64": fake_png_b64
            })
        } else {
            json!({ "command": expected_cmd, "handled": true })
        };

        send_session(
            &mut host_ws,
            json!({
                "type": "browser.automation.execute.response",
                "payload": { "requestId": req_id, "ok": true, "result": result_payload }
            }),
        )
        .await;

        let (st, resp) = call_task.await.unwrap();
        assert_eq!(st, 200);
        assert_eq!(resp["result"]["isError"], false, "{tool} failed: {resp}");

        if tool == "browser_screenshot" {
            let structured = &resp["result"]["structuredContent"];
            assert!(
                structured.get("dataBase64").is_none(),
                "dataBase64 MUST be stripped from structuredContent: {structured}"
            );
            assert_eq!(structured["width"], 1280);
            let content = resp["result"]["content"].as_array().unwrap();
            let text_block = content
                .iter()
                .find(|c| c["type"] == "text")
                .expect("text content block");
            assert!(
                !text_block["text"].as_str().unwrap().contains(fake_png_b64),
                "dataBase64 MUST be stripped from text content block"
            );
            let img_block = content
                .iter()
                .find(|c| c["type"] == "image")
                .expect("inline image/png content block");
            assert_eq!(img_block["mimeType"], "image/png");
            assert_eq!(img_block["data"], fake_png_b64);
        } else {
            assert_eq!(resp["result"]["structuredContent"]["command"], expected_cmd);
        }
    }

    host_ws.close(None).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn browser_tools_timeout_config_toggle_tool_policy_and_external_mcp_hard_exclusion() {
    let home = TempDir::new().unwrap();
    let (server, state, provider) = start_server(&home).await;
    let addr = server.local_addr();

    // 1. Reverse-RPC timeout cancels pending call cleanly without leaking state.
    state.browser_tools.set_timeout(Duration::from_millis(60));
    let mut host_ws = connect_owner_ws(addr, &state, "host-timeout", [6u8; 32]).await;
    let _ = register_browser_host(
        &mut host_ws,
        "reg-timeout",
        "Timeout Host",
        Some("inst-timeout"),
        Some("win-t"),
        Some("ws-t"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;

    let (_a, tok_allow) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-t"),
        allow_all_browser_policy(),
    )
    .await;

    let timeout_task = {
        let tok_c = tok_allow.clone();
        tokio::spawn(async move { mcp_call(addr, &tok_c, 1, "browser_list_tabs", json!({})).await })
    };
    let _exec_ignored = recv_execute_request(&mut host_ws).await;
    let (_, timeout_resp) = tokio::time::timeout(Duration::from_secs(3), timeout_task)
        .await
        .expect("timeout test must complete quickly")
        .unwrap();
    assert_eq!(timeout_resp["result"]["isError"], true);
    assert_eq!(
        timeout_resp["result"]["errorCode"],
        "browser_automation_timeout"
    );
    assert_eq!(state.browser_tools.pending_count(), 0);

    // 2. ToolPolicy gating (Ask vs Deny).
    let (_a_ask, tok_ask) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-t"),
        ToolPolicy::default(),
    )
    .await;
    let (_, ask_resp) = mcp_call(addr, &tok_ask, 2, "browser_list_hosts", json!({})).await;
    assert_eq!(ask_resp["result"]["isError"], true);
    assert_eq!(ask_resp["result"]["errorCode"], "permission_required");

    let (_a_deny, tok_deny) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-t"),
        ToolPolicy {
            preapproved: Vec::new(),
            unmatched: lyrel_daemon::agents::UnmatchedToolPolicy::Deny,
            deny_message: Some("Browser blocked by policy".to_owned()),
        },
    )
    .await;
    let (_, deny_resp) = mcp_call(
        addr,
        &tok_deny,
        3,
        "browser_navigate",
        json!({ "browserId": "tab-1", "url": "https://example.com" }),
    )
    .await;
    assert_eq!(deny_resp["result"]["isError"], true);
    assert_eq!(deny_resp["result"]["errorCode"], "tool_denied");

    // 3. Daemon browser-tools toggle hides and blocks all 23 browser_* tools.
    state
        .daemon_config
        .apply_patch(&json!({ "browserTools": { "enabled": false } }))
        .unwrap();
    let (_, list_disabled) = http_post_json(
        addr,
        "/_internal/mcp/agents",
        &tok_allow,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
    )
    .await;
    let listed_names: HashSet<String> = list_disabled["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool_name in BROWSER_TOOL_NAMES {
        assert!(
            !listed_names.contains(tool_name),
            "browser tool {tool_name} must be hidden when browserTools.enabled=false"
        );
    }
    let (_, call_disabled) = mcp_call(addr, &tok_allow, 5, "browser_list_hosts", json!({})).await;
    assert_eq!(call_disabled["error"]["code"], -32602);
    let direct_err = state
        .browser_tools
        .execute_tool("any-agent", "browser_list_hosts", json!({}))
        .await
        .unwrap_err();
    assert_eq!(direct_err.code(), "browser_tools_disabled");

    // Re-enable for cleanliness.
    state
        .daemon_config
        .apply_patch(&json!({ "browserTools": { "enabled": true } }))
        .unwrap();

    // 4. External /mcp permanently hard-excludes ALL 23 browser_* tools even with all 9 OWNER_PERMISSIONS.
    let all_9_owner_perms = PermissionPreset::Owner.expand();
    assert_eq!(all_9_owner_perms.len(), 9);
    state
        .mcp_server
        .configure(
            &lyrel_protocol::session::mcp_server::McpServerConfigureRequest {
                request_id: "cfg-ext-mcp".to_owned(),
                enabled: Some(true),
                auth: Some(lyrel_protocol::session::mcp_server::McpServerAuthPatch {
                    bearer_tokens: Some(true),
                    oauth: Some(false),
                    default_permissions: None,
                }),
                public_url: None,
                tunnel_provider_id: None,
            },
            &all_9_owner_perms,
        )
        .await
        .unwrap();
    let (_cred, ext_token) = state
        .mcp_server
        .create_token(
            "owner-all9",
            all_9_owner_perms.clone(),
            None,
            &all_9_owner_perms,
        )
        .unwrap();

    let (st, ext_list) = http_post_json(
        addr,
        "/mcp",
        &ext_token,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    assert_eq!(st, 200);
    let ext_names: HashSet<String> = ext_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool_name in BROWSER_TOOL_NAMES {
        assert!(
            !ext_names.contains(tool_name),
            "external /mcp MUST exclude {tool_name} even with all 9 OWNER_PERMISSIONS"
        );
        let (st_call, ext_call) = http_post_json(
            addr,
            "/mcp",
            &ext_token,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": {} }
            }),
        )
        .await;
        assert_eq!(st_call, 200);
        assert_eq!(
            ext_call["error"]["code"], -32602,
            "external /mcp tools/call must reject {tool_name}: {ext_call}"
        );
    }

    host_ws.close(None).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn browser_tools_normalizes_cdp_screenshot_data_and_stringified_snapshot_results() {
    let home = TempDir::new().unwrap();
    let (server, state, provider) = start_server(&home).await;
    let addr = server.local_addr();

    let mut host_ws = connect_owner_ws(addr, &state, "host-cdp-norm", [7u8; 32]).await;
    let _reg = register_browser_host(
        &mut host_ws,
        "reg-cdp-norm",
        "CDP Norm",
        Some("inst-cdp"),
        Some("win-cdp"),
        Some("ws-cdp"),
        &BROWSER_AUTOMATION_COMMANDS,
    )
    .await;

    let (_a, token) = create_agent_with_token(
        &state,
        &provider,
        &home,
        Some("ws-cdp"),
        allow_all_browser_policy(),
    )
    .await;

    // 1. Screenshot returning raw CDP `{"data":"<b64>"}` (string or object) is normalized to `dataBase64` + inline image/png.
    let fake_png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let tok_shot = token.clone();
    let shot_task = tokio::spawn(async move {
        mcp_call(
            addr,
            &tok_shot,
            10,
            "browser_screenshot",
            json!({ "browserId": "tab-cdp" }),
        )
        .await
    });
    let shot_req = recv_execute_request(&mut host_ws).await;
    send_session(
        &mut host_ws,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": shot_req["requestId"],
                "ok": true,
                "result": serde_json::to_string(&json!({ "data": fake_png })).unwrap()
            }
        }),
    )
    .await;
    let (st, shot_resp) = shot_task.await.unwrap();
    assert_eq!(st, 200);
    assert_eq!(shot_resp["result"]["isError"], false);
    assert!(
        shot_resp["result"]["structuredContent"]
            .get("dataBase64")
            .is_none()
    );
    let img = shot_resp["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["type"] == "image")
        .expect("image block from normalized data field");
    assert_eq!(img["mimeType"], "image/png");
    assert_eq!(img["data"], fake_png);

    // 2. Snapshot returning stringified JSON is unwrapped cleanly into structuredContent.
    let tok_snap = token.clone();
    let snap_task = tokio::spawn(async move {
        mcp_call(
            addr,
            &tok_snap,
            11,
            "browser_snapshot",
            json!({ "browserId": "tab-cdp" }),
        )
        .await
    });
    let snap_req = recv_execute_request(&mut host_ws).await;
    send_session(
        &mut host_ws,
        json!({
            "type": "browser.automation.execute.response",
            "payload": {
                "requestId": snap_req["requestId"],
                "ok": true,
                "result": serde_json::to_string(&json!({
                    "url": "http://127.0.0.1:8080/app",
                    "title": "Dev App",
                    "text": "Hello World",
                    "snapshot": "- button \"Save\" [ref=@e1]"
                })).unwrap()
            }
        }),
    )
    .await;
    let (st, snap_resp) = snap_task.await.unwrap();
    assert_eq!(st, 200);
    assert_eq!(snap_resp["result"]["isError"], false);
    assert_eq!(
        snap_resp["result"]["structuredContent"]["url"],
        "http://127.0.0.1:8080/app"
    );
    assert_eq!(snap_resp["result"]["structuredContent"]["title"], "Dev App");

    host_ws.close(None).await.unwrap();
    server.shutdown().await;
}

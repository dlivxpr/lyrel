//! Integration & black-box WS RPC tests for in-session provider switching:
//! - `AgentManager::switch_agent_provider`: admission checks (`agent_archived`, `already_on_provider`,
//!   `provider_unavailable`, `agent_busy`, `pending_permissions`), atomic rollback on target
//!   `create_session` failure, `interrupt_running` + `clear_pending_permissions`, `provider_switch`
//!   timeline marker, `<chat-history-summary>` handoff attachment injected strictly on first prompt
//!   after switch, and rapid consecutive switches.
//! - Same-agent switching (`set_model_checked`, `set_mode_checked`, `set_thinking_checked`,
//!   `apply_agent_config`): `expectedProvider` stale-session guard, dormant/idle-reaped agent updates,
//!   live-session error rollback (not clobbering SQLite), and WS RPC round-trip.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_timeline::TimelineFetchOptions;
use lyrel_daemon::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentStatus, AgentStreamEvent, BoxFuture, OutOfBandCommandResult, PermissionOption,
    PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog, ProviderClient,
    RewindResult, RewindScope, SteerOptions, SteerResult, ToolPolicy,
};
use lyrel_daemon::agents::{AgentConfigPatch, CreateAgentInput, SwitchAgentProviderInput};
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::daemon_config::{ProviderPreferenceEntry, ProviderPreferences};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::mock_providers::MockProviderClient;
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::db_path;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::{Notify, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

struct SwitchTestSession {
    id: String,
    provider: String,
    closed: Arc<AtomicBool>,
    prompts_received: Arc<Mutex<Vec<AgentPromptInput>>>,
    models_set: Arc<Mutex<Vec<String>>>,
    modes_set: Arc<Mutex<Vec<String>>>,
    thinkings_set: Arc<Mutex<Vec<Option<String>>>>,
    options_applied: Arc<Mutex<Vec<BTreeMap<String, Value>>>>,
    reject_invalid_model: bool,
    hold_turn: bool,
    emit_permission_on_hold: bool,
    hold_wake: Arc<Notify>,
    status: Mutex<AgentStatus>,
    tx: broadcast::Sender<AgentStreamEvent>,
}

impl SwitchTestSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: String,
        provider: String,
        prompts_received: Arc<Mutex<Vec<AgentPromptInput>>>,
        models_set: Arc<Mutex<Vec<String>>>,
        modes_set: Arc<Mutex<Vec<String>>>,
        thinkings_set: Arc<Mutex<Vec<Option<String>>>>,
        options_applied: Arc<Mutex<Vec<BTreeMap<String, Value>>>>,
        closed: Arc<AtomicBool>,
        reject_invalid_model: bool,
        hold_turn: bool,
        emit_permission_on_hold: bool,
    ) -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            id,
            provider,
            closed,
            prompts_received,
            models_set,
            modes_set,
            thinkings_set,
            options_applied,
            reject_invalid_model,
            hold_turn,
            emit_permission_on_hold,
            hold_wake: Arc::new(Notify::new()),
            status: Mutex::new(AgentStatus::Idle),
            tx,
        }
    }
}

impl AgentSession for SwitchTestSession {
    fn session_id(&self) -> &str {
        &self.id
    }
    fn status(&self) -> AgentStatus {
        *self.status.lock().unwrap()
    }
    fn active_turn_id(&self) -> Option<String> {
        None
    }
    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }
    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        let p_clone = prompt.clone();
        self.prompts_received.lock().unwrap().push(prompt);
        let provider = self.provider.clone();
        let hold = self.hold_turn;
        let emit_perm = self.emit_permission_on_hold;
        let wake = Arc::clone(&self.hold_wake);
        Box::pin(async move {
            *self.status.lock().unwrap() = AgentStatus::Running;
            let turn_id = format!("turn_{provider}");
            let _ = self.tx.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": p_clone.text,
                    "clientMessageId": p_clone.client_message_id,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: p_clone.client_message_id.clone(),
                identity: None,
            });
            if hold {
                if emit_perm {
                    let _ = self.tx.send(AgentStreamEvent::PermissionRequested {
                        request: PermissionRequest {
                            permission_id: "perm_hold_1".to_owned(),
                            agent_id: "".to_owned(),
                            turn_id: Some(turn_id.clone()),
                            tool_name: "bash".to_owned(),
                            title: Some("Approve bash".to_owned()),
                            description: None,
                            input: json!({}),
                            options: vec![PermissionOption {
                                option_id: "allow_once".to_owned(),
                                label: "Allow once".to_owned(),
                                kind: PermissionOptionKind::AllowOnce,
                                description: None,
                            }],
                            is_question: false,
                            questions: Vec::new(),
                        },
                    });
                }
                wake.notified().await;
            }
            let _ = self.tx.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "assistant_message",
                    "messageId": format!("msg_{provider}"),
                    "text": format!("Reply from {provider}: {}", p_clone.text),
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: false,
                client_message_id: None,
                identity: None,
            });
            *self.status.lock().unwrap() = AgentStatus::Idle;
            Ok(AgentRunResult {
                turn_id,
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
                reason: "unused".to_owned(),
            }
        })
    }
    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        self.hold_wake.notify_waiters();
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
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.options_applied.lock().unwrap().push(options);
        Box::pin(async { Ok(()) })
    }
    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        if self.reject_invalid_model && model == "bad-model" {
            return Box::pin(async {
                Err(AgentProviderError::Other {
                    code: "invalid_model",
                    message: "Model 'bad-model' is not supported".to_owned(),
                })
            });
        }
        self.models_set.lock().unwrap().push(model);
        Box::pin(async { Ok(()) })
    }
    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.modes_set.lock().unwrap().push(mode);
        Box::pin(async { Ok(()) })
    }
    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.thinkings_set.lock().unwrap().push(thinking);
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
        Some(AgentPersistenceHandle {
            provider: self.provider.clone(),
            session_id: self.id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }
    fn can_stop_runtime(&self) -> bool {
        true
    }
    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }
    fn close(&self) -> BoxFuture<'_, ()> {
        self.closed.store(true, Ordering::SeqCst);
        self.hold_wake.notify_waiters();
        Box::pin(async {})
    }
}

struct SwitchTestProvider {
    id: String,
    parent_id: Option<String>,
    available: AtomicBool,
    enabled: AtomicBool,
    fail_create: AtomicBool,
    reject_invalid_model: bool,
    hold_turn: bool,
    emit_permission_on_hold: bool,
    session_seq: AtomicUsize,
    created_configs: Mutex<Vec<AgentSessionConfig>>,
    sessions: Mutex<Vec<Arc<SwitchTestSession>>>,
    prompts_received: Arc<Mutex<Vec<AgentPromptInput>>>,
    models_set: Arc<Mutex<Vec<String>>>,
    modes_set: Arc<Mutex<Vec<String>>>,
    thinkings_set: Arc<Mutex<Vec<Option<String>>>>,
    options_applied: Arc<Mutex<Vec<BTreeMap<String, Value>>>>,
    closed_flags: Mutex<Vec<Arc<AtomicBool>>>,
}

impl SwitchTestProvider {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            parent_id: None,
            available: AtomicBool::new(true),
            enabled: AtomicBool::new(true),
            fail_create: AtomicBool::new(false),
            reject_invalid_model: true,
            hold_turn: false,
            emit_permission_on_hold: false,
            session_seq: AtomicUsize::new(0),
            created_configs: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            prompts_received: Arc::new(Mutex::new(Vec::new())),
            models_set: Arc::new(Mutex::new(Vec::new())),
            modes_set: Arc::new(Mutex::new(Vec::new())),
            thinkings_set: Arc::new(Mutex::new(Vec::new())),
            options_applied: Arc::new(Mutex::new(Vec::new())),
            closed_flags: Mutex::new(Vec::new()),
        }
    }

    fn release_held_turns(&self) {
        for s in self.sessions.lock().unwrap().iter() {
            s.hold_wake.notify_waiters();
        }
    }
}

impl ProviderClient for SwitchTestProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }
    fn parent_provider_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }
    fn default_mode_id(&self) -> Option<&str> {
        Some("default")
    }
    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.enabled.store(enabled, Ordering::SeqCst);
        Ok(())
    }
    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_session_persistence: true,
            ..Default::default()
        }
    }
    fn is_available(&self) -> BoxFuture<'_, bool> {
        let ok = self.available.load(Ordering::SeqCst);
        Box::pin(async move { ok })
    }
    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let id = self.id.clone();
        let avail = self.available.load(Ordering::SeqCst);
        Box::pin(async move {
            Ok(ProviderCatalog {
                provider: id.clone(),
                available: avail,
                capabilities: AgentCapabilityFlags {
                    supports_streaming: true,
                    supports_session_persistence: true,
                    ..Default::default()
                },
                models: vec![AgentModelDefinition {
                    provider: id,
                    id: "default-model".to_owned(),
                    aliases: Vec::new(),
                    label: "Default Model".to_owned(),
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
        if self.fail_create.load(Ordering::SeqCst) {
            return Box::pin(async {
                Err(AgentProviderError::Other {
                    code: "session_launch_failed",
                    message: "Simulated target provider launch error".to_owned(),
                })
            });
        }
        let n = self.session_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let sid = format!("{}_sess_{n}", self.id);
        let closed = Arc::new(AtomicBool::new(false));
        self.closed_flags.lock().unwrap().push(Arc::clone(&closed));
        self.created_configs.lock().unwrap().push(config);
        let sess = Arc::new(SwitchTestSession::new(
            sid,
            self.id.clone(),
            Arc::clone(&self.prompts_received),
            Arc::clone(&self.models_set),
            Arc::clone(&self.modes_set),
            Arc::clone(&self.thinkings_set),
            Arc::clone(&self.options_applied),
            closed,
            self.reject_invalid_model,
            self.hold_turn,
            self.emit_permission_on_hold,
        ));
        self.sessions.lock().unwrap().push(Arc::clone(&sess));
        Box::pin(async move { Ok(sess as Arc<dyn AgentSession>) })
    }
    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let closed = Arc::new(AtomicBool::new(false));
        self.closed_flags.lock().unwrap().push(Arc::clone(&closed));
        self.created_configs.lock().unwrap().push(config);
        let sess = Arc::new(SwitchTestSession::new(
            handle.session_id,
            self.id.clone(),
            Arc::clone(&self.prompts_received),
            Arc::clone(&self.models_set),
            Arc::clone(&self.modes_set),
            Arc::clone(&self.thinkings_set),
            Arc::clone(&self.options_applied),
            closed,
            self.reject_invalid_model,
            self.hold_turn,
            self.emit_permission_on_hold,
        ));
        Box::pin(async move { Ok(sess as Arc<dyn AgentSession>) })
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
        "srv_slice_d_test".to_owned(),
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
            server_id: "srv_slice_d_test".to_owned(),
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
    .unwrap();
    (server, state)
}

async fn open_admitted_ws(
    addr: std::net::SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-provider-switch",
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
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(frame.into_text().unwrap().contains("server_info"));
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
            .unwrap()
            .unwrap()
            .unwrap();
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

#[tokio::test]
async fn switch_agent_provider_handoff_marker_rollback_and_first_prompt_injection() {
    let tmp = TempDir::new().unwrap();
    let p_omp = Arc::new(SwitchTestProvider::new("omp"));
    let p_kimi = Arc::new(SwitchTestProvider::new("kimi"));
    let p_disabled = Arc::new(SwitchTestProvider::new("codex"));
    p_disabled.enabled.store(false, Ordering::SeqCst);

    let (server, state) = start_test_server(
        tmp.path(),
        vec![p_omp.clone(), p_kimi.clone(), p_disabled.clone()],
    )
    .await;

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "omp".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Parity Chat".to_owned()),
            model: Some("omp-m1".to_owned()),
            mode: Some("full".to_owned()),
            thinking: Some("high".to_owned()),
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    // Send an initial conversation turn on `omp` so timeline has history for handoff.
    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "Explain provider handoff state machine".to_owned(),
                client_message_id: Some("msg_1".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 1. Reject switching to same provider -> already_on_provider.
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "omp".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "already_on_provider");

    // 2. Reject switching to unknown or disabled provider -> provider_unavailable.
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "codex".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "provider_unavailable");

    // 3. Target session launch failure preserves old live session, record, and timeline!
    p_kimi.fail_create.store(true, Ordering::SeqCst);
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "kimi".to_owned(),
                model: Some("k2".to_owned()),
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "session_launch_failed");
    assert!(!p_omp.closed_flags.lock().unwrap()[0].load(Ordering::SeqCst));
    assert_eq!(
        state.agents.get_agent(&agent.id).unwrap().unwrap().provider,
        "omp"
    );

    // 4. Successful switch `omp -> kimi` closes old session, appends `provider_switch` marker,
    //    and injects `<chat-history-summary>` ONLY on the first prompt sent afterwards.
    p_kimi.fail_create.store(false, Ordering::SeqCst);
    let switched = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "kimi".to_owned(),
                model: Some("k2-thinking".to_owned()),
                mode_id: Some("default".to_owned()),
                thinking_option_id: Some("enabled".to_owned()),
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(switched.provider, "kimi");
    assert_eq!(switched.model.as_deref(), Some("k2-thinking"));
    assert_eq!(switched.thinking.as_deref(), Some("enabled"));
    assert!(p_omp.closed_flags.lock().unwrap()[0].load(Ordering::SeqCst));

    let tl = state
        .agents
        .fetch_timeline(&agent.id, &TimelineFetchOptions::default())
        .unwrap();
    let marker = tl
        .rows
        .iter()
        .find(|r| r.item.get("type").and_then(Value::as_str) == Some("provider_switch"))
        .expect("provider_switch marker must be appended");
    assert_eq!(marker.item["fromProvider"], "omp");
    assert_eq!(marker.item["toProvider"], "kimi");
    assert_eq!(marker.item["fromModel"], "omp-m1");
    assert_eq!(marker.item["toModel"], "k2-thinking");
    assert!(
        marker.item["context"]["includedItems"]
            .as_u64()
            .unwrap_or(0)
            >= 2
    );

    // First prompt on `kimi` receives `chat_history` attachment!
    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "Continue from here".to_owned(),
                client_message_id: Some("msg_2".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Second prompt on `kimi` MUST NOT carry `chat_history` attachment again!
    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "Second prompt".to_owned(),
                client_message_id: Some("msg_3".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    let kimi_prompts = p_kimi.prompts_received.lock().unwrap().clone();
    assert_eq!(kimi_prompts.len(), 2);
    assert_eq!(kimi_prompts[0].attachments.len(), 1);
    assert_eq!(
        kimi_prompts[0].attachments[0]["contextKind"],
        "chat_history"
    );
    let handoff_txt = kimi_prompts[0].attachments[0]["text"].as_str().unwrap();
    assert!(handoff_txt.contains("<chat-history-summary>"));
    assert!(handoff_txt.contains("Explain provider handoff state machine"));
    assert!(kimi_prompts[1].attachments.is_empty());

    // 5. Switching archived agent is rejected cleanly.
    state.agents.archive_agent(&agent.id).await.unwrap();
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "omp".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "agent_archived");

    server.shutdown().await;
}

#[tokio::test]
async fn switch_agent_provider_guards_busy_and_pending_permissions() {
    let tmp = TempDir::new().unwrap();
    let mut busy_prov = SwitchTestProvider::new("omp");
    busy_prov.hold_turn = true;
    busy_prov.emit_permission_on_hold = true;
    let p_omp = Arc::new(busy_prov);
    let p_pi = Arc::new(SwitchTestProvider::new("pi"));

    let (server, state) = start_test_server(tmp.path(), vec![p_omp.clone(), p_pi.clone()]).await;

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "omp".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Busy Agent".to_owned()),
            model: Some("omp-m1".to_owned()),
            mode: Some("full".to_owned()),
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "Hold turn".to_owned(),
                client_message_id: Some("msg_hold".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Without interrupt_running -> agent_busy.
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "pi".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "agent_busy");

    // With interrupt_running=true but clear_pending_permissions=false -> pending_permissions.
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "pi".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: true,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "pending_permissions");

    // With both true -> interrupts cleanly, clears permissions, and switches to `pi`.
    let switched = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "pi".to_owned(),
                model: Some("k3.2-flash".to_owned()),
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: true,
                clear_pending_permissions: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(switched.provider, "pi");
    assert!(state.agents.pending_permissions(&agent.id).is_empty());

    server.shutdown().await;
}

#[tokio::test]
async fn same_agent_config_expected_provider_dormant_and_ws_rpc_parity() {
    let tmp = TempDir::new().unwrap();
    let p_codex = Arc::new(SwitchTestProvider::new("codex"));
    let p_mock = Arc::new(MockProviderClient::new());

    let (server, state) =
        start_test_server(tmp.path(), vec![p_codex.clone(), p_mock.clone()]).await;
    let addr = server.local_addr();
    let mut ws = open_admitted_ws(addr).await;

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "codex".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Codex Config".to_owned()),
            model: Some("gpt-5".to_owned()),
            mode: Some("auto".to_owned()),
            thinking: Some("medium".to_owned()),
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    // 1. Stale `expectedProvider` rejected via WS RPC (`stale_provider_session`).
    let stale_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "req_stale",
            "agentId": agent.id,
            "modelId": "gpt-5-mini",
            "expectedProvider": "omp",
        }),
        "req_stale",
    )
    .await;
    assert_eq!(stale_resp["type"], "rpc_error");
    assert_eq!(stale_resp["payload"]["code"], "stale_provider_session");

    // 2. Live invalid model error does NOT overwrite persisted SQLite model.
    let bad_model_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "req_bad_model",
            "agentId": agent.id,
            "modelId": "bad-model",
            "expectedProvider": "codex",
        }),
        "req_bad_model",
    )
    .await;
    assert_eq!(bad_model_resp["type"], "rpc_error");
    assert_eq!(bad_model_resp["payload"]["code"], "invalid_model");
    assert_eq!(
        state
            .agents
            .get_agent(&agent.id)
            .unwrap()
            .unwrap()
            .model
            .as_deref(),
        Some("gpt-5")
    );

    // 3. `agent.config.apply.request` applies bundled model + mode + thinking + legacy fast_mode.
    let apply_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "agent.config.apply.request",
            "requestId": "req_apply",
            "agentId": agent.id,
            "expectedProvider": "codex",
            "config": {
                "modelId": "gpt-5.2-codex",
                "modeId": "full-access",
                "thinkingOptionId": "high",
                "options": { "fast_mode": true }
            }
        }),
        "req_apply",
    )
    .await;
    assert_eq!(apply_resp["type"], "agent.config.apply.response");
    let updated = &apply_resp["payload"]["agent"];
    assert_eq!(updated["model"], "gpt-5.2-codex");
    assert_eq!(updated["mode"], "full-access");
    assert_eq!(updated["thinking"], "high");
    assert_eq!(updated["providerOptions"]["service_tier"], "fast");

    // 4. Dormant / idle-reaped agent (no live runtime!) still accepts config updates cleanly.
    state.agents.set_runtime_last_activity_for_test(
        &agent.id,
        std::time::Instant::now() - Duration::from_secs(7200),
    );
    let reaped = state
        .agents
        .reap_idle_runtimes(std::time::Instant::now())
        .await;
    assert!(reaped.contains(&agent.id));

    let dormant = state
        .agents
        .apply_agent_config(
            &agent.id,
            AgentConfigPatch {
                model: Some(Some("gpt-5-dormant".to_owned())),
                mode: Some("read-only".to_owned()),
                thinking: Some(None),
                options: Some(BTreeMap::from([("service_tier".to_owned(), Value::Null)])),
                expected_provider: Some("codex".to_owned()),
            },
        )
        .await
        .unwrap();
    assert_eq!(dormant.model.as_deref(), Some("gpt-5-dormant"));
    assert_eq!(dormant.mode.as_deref(), Some("read-only"));
    assert_eq!(dormant.thinking, None);
    assert!(!dormant.provider_options.contains_key("service_tier"));

    // 5. WS `agent.provider.switch.request` switches `codex -> mock` cleanly.
    let switch_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "agent.provider.switch.request",
            "requestId": "req_switch",
            "agentId": agent.id,
            "provider": "mock",
            "model": "ten-second-stream",
            "modeId": "load-test",
            "thinkingOptionId": "low",
        }),
        "req_switch",
    )
    .await;
    assert_eq!(switch_resp["type"], "agent.provider.switch.response");
    assert_eq!(switch_resp["payload"]["accepted"], true);
    assert_eq!(switch_resp["payload"]["agent"]["provider"], "mock");
    assert_eq!(
        switch_resp["payload"]["agent"]["model"],
        "ten-second-stream"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn provider_preferences_applied_on_create_switch_and_derived_instance() {
    let tmp = TempDir::new().unwrap();
    let p_omp = Arc::new(SwitchTestProvider::new("omp"));
    let mut derived = SwitchTestProvider::new("omp-work");
    derived.parent_id = Some("omp".to_owned());
    let p_omp_work = Arc::new(derived);
    let p_kimi = Arc::new(SwitchTestProvider::new("kimi"));

    let (server, state) = start_test_server(
        tmp.path(),
        vec![p_omp.clone(), p_omp_work.clone(), p_kimi.clone()],
    )
    .await;

    let mut overrides = BTreeMap::new();
    overrides.insert(
        "omp".to_owned(),
        ProviderPreferenceEntry {
            enabled: None,
            custom_env: BTreeMap::from([("OMP_BASE".to_owned(), "base".to_owned())]),
            custom_args: vec!["--omp-base".to_owned()],
            default_model: Some("omp-pref-model".to_owned()),
            default_mode: Some("write".to_owned()),
            default_thinking: Some("max".to_owned()),
            provider_options: BTreeMap::from([("prefOpt".to_owned(), json!("from-parent"))]),
        },
    );
    overrides.insert(
        "omp-work".to_owned(),
        ProviderPreferenceEntry {
            enabled: None,
            custom_env: BTreeMap::from([("WORK_ENV".to_owned(), "yes".to_owned())]),
            custom_args: vec!["--work-arg".to_owned()],
            default_model: Some("omp-work-model".to_owned()),
            default_mode: None,
            default_thinking: None,
            provider_options: BTreeMap::new(),
        },
    );
    overrides.insert(
        "kimi".to_owned(),
        ProviderPreferenceEntry {
            enabled: None,
            custom_env: BTreeMap::from([("KIMI_ENV".to_owned(), "k-val".to_owned())]),
            custom_args: vec!["--kimi-flag".to_owned()],
            default_model: Some("kimi-pref-model".to_owned()),
            default_mode: Some("safe".to_owned()),
            default_thinking: Some("high".to_owned()),
            provider_options: BTreeMap::from([("kimiPref".to_owned(), json!(true))]),
        },
    );
    state
        .agents
        .snapshots()
        .set_preferences(ProviderPreferences {
            order: Vec::new(),
            overrides,
        });

    // 1. `create_agent` on derived `omp-work` merges parent `omp` + instance `omp-work` preferences.
    let created = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "omp-work".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Pref Derived".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::from([("callerOpt".to_owned(), json!(42))]),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    assert_eq!(created.model.as_deref(), Some("omp-work-model"));
    assert_eq!(created.mode.as_deref(), Some("write"));
    assert_eq!(created.thinking.as_deref(), Some("max"));
    assert_eq!(
        created.provider_options.get("prefOpt"),
        Some(&json!("from-parent"))
    );
    assert_eq!(created.provider_options.get("callerOpt"), Some(&json!(42)));

    let work_cfg = p_omp_work.created_configs.lock().unwrap()[0].clone();
    assert_eq!(work_cfg.model.as_deref(), Some("omp-work-model"));
    assert_eq!(work_cfg.mode.as_deref(), Some("write"));
    assert_eq!(work_cfg.thinking.as_deref(), Some("max"));
    assert_eq!(
        work_cfg.custom_env.get("OMP_BASE").map(String::as_str),
        Some("base")
    );
    assert_eq!(
        work_cfg.custom_env.get("WORK_ENV").map(String::as_str),
        Some("yes")
    );
    assert_eq!(
        work_cfg.custom_args,
        vec!["--omp-base".to_owned(), "--work-arg".to_owned()]
    );

    // 2. `switch_agent_provider` to `kimi` with omitted model/mode/thinking applies `kimi` preferences.
    let switched = state
        .agents
        .switch_agent_provider(
            &created.id,
            SwitchAgentProviderInput {
                to_provider: "kimi".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(switched.provider, "kimi");
    assert_eq!(switched.model.as_deref(), Some("kimi-pref-model"));
    assert_eq!(switched.mode.as_deref(), Some("safe"));
    assert_eq!(switched.thinking.as_deref(), Some("high"));
    assert_eq!(
        switched.provider_options.get("kimiPref"),
        Some(&json!(true))
    );

    let kimi_cfg = p_kimi.created_configs.lock().unwrap()[0].clone();
    assert_eq!(
        kimi_cfg.custom_env.get("KIMI_ENV").map(String::as_str),
        Some("k-val")
    );
    assert_eq!(kimi_cfg.custom_args, vec!["--kimi-flag".to_owned()]);

    server.shutdown().await;
}

#[tokio::test]
async fn mcp_token_preserved_on_failed_switch_and_queued_provider_switch_ws_rpc() {
    let tmp = TempDir::new().unwrap();
    let mut held_omp = SwitchTestProvider::new("omp");
    held_omp.hold_turn = true;
    let p_omp = Arc::new(held_omp);
    let p_kimi = Arc::new(SwitchTestProvider::new("kimi"));
    let p_pi = Arc::new(SwitchTestProvider::new("pi"));

    let (server, state) = start_test_server(
        tmp.path(),
        vec![p_omp.clone(), p_kimi.clone(), p_pi.clone()],
    )
    .await;
    state
        .agents
        .set_mcp_endpoint_url("http://127.0.0.1:0/_internal/mcp/agents");
    let addr = server.local_addr();
    let mut ws = open_admitted_ws(addr).await;

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "omp".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("MCP + Queue Switch".to_owned()),
            model: Some("omp-m1".to_owned()),
            mode: Some("full".to_owned()),
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    let tok_omp = p_omp.created_configs.lock().unwrap()[0]
        .mcp_endpoint
        .as_ref()
        .expect("omp session must receive MCP endpoint token")
        .token
        .clone();
    assert!(
        state
            .agents
            .mcp_tokens()
            .lookup_constant_time(&tok_omp)
            .is_some(),
        "initial omp MCP token must be active"
    );

    // 1. Failed cross-provider switch (`kimi` create_session error) MUST NOT overwrite/revoke `tok_omp`!
    p_kimi.fail_create.store(true, Ordering::SeqCst);
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "kimi".to_owned(),
                model: Some("k2".to_owned()),
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "session_launch_failed");
    assert!(
        state
            .agents
            .mcp_tokens()
            .lookup_constant_time(&tok_omp)
            .is_some(),
        "surviving omp MCP token must remain valid after failed switch"
    );

    // Also verify failing switch when target has `paseoTools: false` leaves `tok_omp` intact.
    let err = state
        .agents
        .switch_agent_provider(
            &agent.id,
            SwitchAgentProviderInput {
                to_provider: "kimi".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: Some(BTreeMap::from([("paseoTools".to_owned(), json!(false))])),
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "session_launch_failed");
    assert!(
        state
            .agents
            .mcp_tokens()
            .lookup_constant_time(&tok_omp)
            .is_some(),
        "surviving omp MCP token must remain valid when target with paseoTools=false fails"
    );
    p_kimi.fail_create.store(false, Ordering::SeqCst);

    // 2. Start a held turn on `omp`, then issue WS `agent.provider.switch.request` with
    //    `activeTurnBehavior: "queue"` and `text` -> queued without interrupting `omp`!
    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "First turn on omp".to_owned(),
                client_message_id: Some("msg_omp_1".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    let queued_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "agent.provider.switch.request",
            "requestId": "req_queue_switch",
            "agentId": agent.id,
            "provider": "kimi",
            "model": "k2-queued",
            "activeTurnBehavior": "queue",
            "text": "Run queued prompt on kimi",
            "messageId": "msg_kimi_queued",
        }),
        "req_queue_switch",
    )
    .await;
    assert_eq!(queued_resp["type"], "agent.provider.switch.response");
    assert_eq!(queued_resp["payload"]["accepted"], true);
    assert_eq!(queued_resp["payload"]["deliveryStatus"], "queued");
    assert_eq!(queued_resp["payload"]["messageId"], "msg_kimi_queued");
    assert_eq!(
        state.agents.get_agent(&agent.id).unwrap().unwrap().provider,
        "omp"
    );

    // Release the held turn on `omp` -> queue drains, executes `omp -> kimi` switch + prompt!
    p_omp.release_held_turns();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let switched = state.agents.get_agent(&agent.id).unwrap().unwrap().provider == "kimi";
        let got_prompt = !p_kimi.prompts_received.lock().unwrap().is_empty();
        if switched && got_prompt {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "queued provider switch + prompt did not drain in time"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let kimi_prompts = p_kimi.prompts_received.lock().unwrap().clone();
    assert_eq!(kimi_prompts[0].text, "Run queued prompt on kimi");
    assert_eq!(
        kimi_prompts[0].attachments[0]["contextKind"],
        "chat_history"
    );
    // Old `tok_omp` MUST now be revoked once the switch succeeded and `kimi` got its own token.
    assert!(
        state
            .agents
            .mcp_tokens()
            .lookup_constant_time(&tok_omp)
            .is_none(),
        "old omp MCP token must be revoked after successful switch to kimi"
    );
    let tok_kimi = p_kimi.created_configs.lock().unwrap()[0]
        .mcp_endpoint
        .as_ref()
        .unwrap()
        .token
        .clone();
    assert!(
        state
            .agents
            .mcp_tokens()
            .lookup_constant_time(&tok_kimi)
            .is_some()
    );

    // 3. Wait until `kimi` turn finishes idle, then test `activeTurnBehavior: "queue"` + `text`
    //    when IDLE -> switches immediately to `pi` and sends prompt.
    let idle_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while state.agents.runtime_status(&agent.id) != Some(AgentStatus::Idle) {
        assert!(tokio::time::Instant::now() < idle_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let idle_switch_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "agent.provider.switch.request",
            "requestId": "req_idle_queue_switch",
            "agentId": agent.id,
            "provider": "pi",
            "model": "pi-fast",
            "activeTurnBehavior": "queue",
            "text": "Immediate switch when idle",
        }),
        "req_idle_queue_switch",
    )
    .await;
    assert_eq!(idle_switch_resp["type"], "agent.provider.switch.response");
    assert_eq!(idle_switch_resp["payload"]["accepted"], true);
    assert_eq!(idle_switch_resp["payload"]["agent"]["provider"], "pi");
    assert!(idle_switch_resp["payload"]["turnId"].as_str().is_some());

    server.shutdown().await;
}

#[tokio::test]
async fn default_mode_id_precedence_across_list_create_and_switch() {
    let tmp = TempDir::new().unwrap();
    let p_claude = Arc::new(SwitchTestProvider::new("claude"));
    let p_codex = Arc::new(SwitchTestProvider::new("codex"));
    let p_agy = Arc::new(SwitchTestProvider::new("antigravity"));
    let p_kimi = Arc::new(SwitchTestProvider::new("kimi"));

    let (server, state) = start_test_server(
        tmp.path(),
        vec![
            p_claude.clone(),
            p_codex.clone(),
            p_agy.clone(),
            p_kimi.clone(),
        ],
    )
    .await;
    let addr = server.local_addr();
    let mut ws = open_admitted_ws(addr).await;

    // 1. Without ProviderPreferences overrides, `builtin_provider_manifest` beats
    //    `SwitchTestProvider::default_mode_id() == Some("default")` for claude/codex/antigravity,
    //    while `kimi` (manifest default_mode_id == None) falls back to `p.default_mode_id() == "default"`.
    let list_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "list_available_providers_request",
            "requestId": "req_list_defaults",
        }),
        "req_list_defaults",
    )
    .await;
    assert_eq!(list_resp["type"], "list_available_providers_response");
    let entries = list_resp["payload"]["providers"].as_array().unwrap();
    let find_default = |pid: &str| -> String {
        entries
            .iter()
            .find(|e| e["provider"] == pid)
            .and_then(|e| e["defaultModeId"].as_str())
            .unwrap()
            .to_owned()
    };
    assert_eq!(find_default("claude"), "auto");
    assert_eq!(find_default("codex"), "auto-review");
    assert_eq!(find_default("antigravity"), "full-access");
    assert_eq!(find_default("kimi"), "default");

    let created_claude = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "claude".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Default Mode Test".to_owned()),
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
    assert_eq!(created_claude.mode.as_deref(), Some("auto"));

    let switched_codex = state
        .agents
        .switch_agent_provider(
            &created_claude.id,
            SwitchAgentProviderInput {
                to_provider: "codex".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(switched_codex.mode.as_deref(), Some("auto-review"));

    // 2. Explicit `ProviderPreferences` (`defaultMode`) overrides manifest & provider defaults.
    let updated_prefs = state
        .daemon_config
        .set_provider_preference(
            "antigravity",
            ProviderPreferenceEntry {
                default_mode: Some("plan".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    state.agents.snapshots().set_preferences(updated_prefs);

    let list_override = ws_rpc(
        &mut ws,
        json!({
            "type": "list_available_providers_request",
            "requestId": "req_list_override",
        }),
        "req_list_override",
    )
    .await;
    let override_entries = list_override["payload"]["providers"].as_array().unwrap();
    let agy_default = override_entries
        .iter()
        .find(|e| e["provider"] == "antigravity")
        .and_then(|e| e["defaultModeId"].as_str())
        .unwrap();
    assert_eq!(agy_default, "plan");

    let switched_agy = state
        .agents
        .switch_agent_provider(
            &created_claude.id,
            SwitchAgentProviderInput {
                to_provider: "antigravity".to_owned(),
                model: None,
                mode_id: None,
                thinking_option_id: None,
                provider_options: None,
                interrupt_running: false,
                clear_pending_permissions: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(switched_agy.mode.as_deref(), Some("plan"));

    server.shutdown().await;
}

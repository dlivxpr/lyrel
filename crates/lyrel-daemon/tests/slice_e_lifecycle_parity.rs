//! Integration & black-box WS RPC tests for Slice E (Session Lifecycle, Permission Approval, Abort & Import):
//! - Abnormal child-process exit cleanup (`StatusChanged(Closed)` / dropped event stream):
//!   detaches dead runtime, clears pending permissions, transitions status to `Error` (never `Closed`),
//!   appends error timeline item, and allows immediate retry via `send_message`.
//! - Stop/Abort (`interrupt_agent`): preserves held queue, retracts unread steer text, clears
//!   active foreground run + pending permissions, transitions to `Idle`, allows immediate resend,
//!   and releases held items cleanly on `resume_queue`.
//! - `import_agent`: resumes `.jsonl` handle (`sessionFile` metadata), replays native history
//!   (`user_message`, `reasoning`, `tool_call` + `toolResult`, `assistant_message`) into
//!   `self.timeline`, populates model/thinking/title, and rejects duplicate active import.
//! - WS RPC `fetch_recent_provider_sessions_request` / `import_agent_request` /
//!   `cancel_agent_request` / `agent_permission_response`: native discovery aggregation,
//!   `providerErrors` per failed provider, `filteredAlreadyImportedCount`, and validation.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::{CreateAgentInput, ImportAgentInput, SendMessageOutcome};
use lyrel_daemon::agent_timeline::TimelineFetchOptions;
use lyrel_daemon::agent_types::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentPromptInput, AgentProviderError,
    AgentRunResult, AgentSession, AgentSessionConfig, AgentStatus, AgentStreamEvent, BoxFuture,
    ImportableProviderSession, OutOfBandCommandResult, PermissionOption, PermissionOptionKind,
    PermissionRequest, PermissionResponse, ProviderCatalog, ProviderClient, RewindResult,
    RewindScope, SteerOptions, SteerResult, ToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::db_path;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::{Notify, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

struct LifecycleTestSession {
    id: String,
    crash_on_first_prompt: bool,
    hold_prompt: bool,
    emit_perm: bool,
    wake: Arc<Notify>,
    status: Arc<Mutex<AgentStatus>>,
    tx: broadcast::Sender<AgentStreamEvent>,
    prompts_seen: Arc<Mutex<Vec<String>>>,
    replay_items: Vec<Value>,
}

impl LifecycleTestSession {
    fn new(
        id: String,
        crash_on_first_prompt: bool,
        hold_prompt: bool,
        emit_perm: bool,
        prompts_seen: Arc<Mutex<Vec<String>>>,
        replay_items: Vec<Value>,
    ) -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            id,
            crash_on_first_prompt,
            hold_prompt,
            emit_perm,
            wake: Arc::new(Notify::new()),
            status: Arc::new(Mutex::new(AgentStatus::Idle)),
            tx,
            prompts_seen,
            replay_items,
        }
    }
}

impl AgentSession for LifecycleTestSession {
    fn session_id(&self) -> &str {
        &self.id
    }

    fn status(&self) -> AgentStatus {
        *self.status.lock().unwrap()
    }

    fn active_turn_id(&self) -> Option<String> {
        if self.status() == AgentStatus::Running {
            Some("turn_live".to_owned())
        } else {
            None
        }
    }

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        self.prompts_seen.lock().unwrap().push(prompt.text.clone());
        let crash = self.crash_on_first_prompt;
        let hold = self.hold_prompt;
        let emit_perm = self.emit_perm;
        let wake = Arc::clone(&self.wake);
        let status = Arc::clone(&self.status);
        let tx = self.tx.clone();
        *status.lock().unwrap() = AgentStatus::Running;
        Box::pin(async move {
            let _ = tx.send(AgentStreamEvent::TurnStarted {
                turn_id: "turn_1".to_owned(),
            });
            if emit_perm {
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: "perm_crash".to_owned(),
                        agent_id: String::new(),
                        turn_id: Some("turn_1".to_owned()),
                        tool_name: "shell".to_owned(),
                        title: Some("Run shell".to_owned()),
                        description: None,
                        input: json!({ "command": "echo hi" }),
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
            if hold {
                wake.notified().await;
            }
            if crash {
                *status.lock().unwrap() = AgentStatus::Closed;
                let _ = tx.send(AgentStreamEvent::StatusChanged {
                    status: AgentStatus::Closed,
                });
                return Err(AgentProviderError::Other {
                    code: "process_exited",
                    message: "child exited with status 137".to_owned(),
                });
            }
            let _ = tx.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "assistant_message",
                    "messageId": "m_ok",
                    "text": format!("OK: {}", prompt.text),
                }),
                turn_id: Some("turn_1".to_owned()),
                turn_trigger: false,
                client_message_id: None,
                identity: None,
            });
            *status.lock().unwrap() = AgentStatus::Idle;
            let _ = tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: "turn_1".to_owned(),
                interrupted: false,
                retracted_steer_texts: Vec::new(),
                error: None,
            });
            Ok(AgentRunResult {
                turn_id: "turn_1".to_owned(),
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
            SteerResult::Accepted {
                turn_id: "turn_1".to_owned(),
                denied_blocking_permission: false,
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        self.wake.notify_waiters();
        *self.status.lock().unwrap() = AgentStatus::Idle;
        Box::pin(async { vec!["retracted steer".to_owned()] })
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
        Some(AgentPersistenceHandle {
            provider: "test".to_owned(),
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

    fn initial_replay_items(&self) -> Vec<Value> {
        self.replay_items.clone()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        *self.status.lock().unwrap() = AgentStatus::Closed;
        Box::pin(async {})
    }
}

struct LifecycleTestProvider {
    id: String,
    label: String,
    spawn_count: AtomicUsize,
    crash_first_session: AtomicBool,
    hold_first_session: AtomicBool,
    emit_perm_on_hold: AtomicBool,
    importable: Mutex<Result<Vec<ImportableProviderSession>, String>>,
    prompts_seen: Arc<Mutex<Vec<String>>>,
    replay_items_on_resume: Mutex<Vec<Value>>,
    creds_dir: Option<String>,
}

impl LifecycleTestProvider {
    fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            spawn_count: AtomicUsize::new(0),
            crash_first_session: AtomicBool::new(false),
            hold_first_session: AtomicBool::new(false),
            emit_perm_on_hold: AtomicBool::new(false),
            importable: Mutex::new(Ok(Vec::new())),
            prompts_seen: Arc::new(Mutex::new(Vec::new())),
            replay_items_on_resume: Mutex::new(Vec::new()),
            creds_dir: None,
        }
    }

    fn with_credentials_dir(mut self, dir: impl Into<String>) -> Self {
        self.creds_dir = Some(dir.into());
        self
    }
}

impl ProviderClient for LifecycleTestProvider {
    fn provider_id(&self) -> &str {
        &self.id
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn credentials_dir(&self) -> Option<&str> {
        self.creds_dir.as_deref()
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_session_persistence: true,
            supports_session_listing: true,
            ..Default::default()
        }
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let pid = self.id.clone();
        let caps = self.capabilities();
        Box::pin(async move {
            Ok(ProviderCatalog {
                provider: pid,
                available: true,
                capabilities: caps,
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        Box::pin(async { "ok".to_owned() })
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let snap = self.importable.lock().unwrap().clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let q_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let items = snap.map_err(|msg| AgentProviderError::Other {
                code: "list_failed",
                message: msg,
            })?;
            let mut out = Vec::new();
            for item in items {
                if let Some(ref c) = cwd_filter
                    && item.cwd.trim_end_matches('/') != c.trim_end_matches('/')
                {
                    continue;
                }
                if let Some(ref q) = q_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {}",
                        item.provider_handle_id,
                        item.title.as_deref().unwrap_or(""),
                        item.cwd
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                out.push(item);
                if limit > 0 && out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn create_session(
        &self,
        _config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let n = self.spawn_count.fetch_add(1, Ordering::SeqCst);
        let crash = n == 0 && self.crash_first_session.load(Ordering::SeqCst);
        let hold = n == 0 && self.hold_first_session.load(Ordering::SeqCst);
        let perm = n == 0 && self.emit_perm_on_hold.load(Ordering::SeqCst);
        let prompts = Arc::clone(&self.prompts_seen);
        Box::pin(async move {
            Ok(Arc::new(LifecycleTestSession::new(
                format!("sess_{n}"),
                crash,
                hold,
                perm,
                prompts,
                Vec::new(),
            )) as Arc<dyn AgentSession>)
        })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        _config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let _n = self.spawn_count.fetch_add(1, Ordering::SeqCst);
        let prompts = Arc::clone(&self.prompts_seen);
        let replay = self.replay_items_on_resume.lock().unwrap().clone();
        Box::pin(async move {
            Ok(Arc::new(LifecycleTestSession::new(
                handle.session_id,
                false,
                false,
                false,
                prompts,
                replay,
            )) as Arc<dyn AgentSession>)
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
        "srv_slice_e_test".to_owned(),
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
            server_id: "srv_slice_e_test".to_owned(),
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
        "clientId": "test-client-slice-e",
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
    msg: Value,
    req_id: &str,
) -> Value {
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let next_msg = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for WS RPC response")
            .expect("WS closed")
            .expect("WS read err");
        if let Message::Text(txt) = next_msg {
            let outer: Value = serde_json::from_str(&txt).unwrap();
            if outer.get("type").and_then(Value::as_str) != Some("session") {
                continue;
            }
            let v = outer.get("message").cloned().unwrap_or(Value::Null);
            let got_id = v
                .pointer("/payload/requestId")
                .or_else(|| v.get("requestId"))
                .and_then(Value::as_str);
            if got_id == Some(req_id) {
                return v;
            }
        }
    }
}

#[tokio::test]
async fn abnormal_process_exit_cleans_runtime_permissions_and_allows_immediate_retry() {
    let tmp = TempDir::new().unwrap();
    let provider = Arc::new(LifecycleTestProvider::new("crashy", "Crashy"));
    provider.crash_first_session.store(true, Ordering::SeqCst);
    provider.emit_perm_on_hold.store(true, Ordering::SeqCst);

    let (server, state) = start_test_server(tmp.path(), vec![provider.clone()]).await;
    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "crashy".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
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
        .unwrap();

    state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "first prompt".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();

    // Wait for abnormal exit cleanup.
    tokio::time::sleep(Duration::from_millis(80)).await;

    let after_crash = state.agents.get_agent(&agent.id).unwrap().unwrap();
    assert_eq!(
        after_crash.status,
        AgentStatus::Error,
        "abnormal exit must transition to Error, never permanent Closed"
    );
    assert!(
        state.agents.pending_permissions(&agent.id).is_empty(),
        "abnormal exit must clear pending permissions"
    );
    assert!(
        state.agents.runtime_status(&agent.id).is_none(),
        "dead runtime must be detached so retry respawns"
    );
    let tl = state
        .agents
        .fetch_timeline(&agent.id, &TimelineFetchOptions::default())
        .unwrap();
    assert!(
        tl.rows
            .iter()
            .any(|r| r.item.get("type").and_then(Value::as_str) == Some("error")),
        "expected an error timeline item after abnormal process exit"
    );

    // Retry sending immediately -> spawns fresh session #2 and succeeds.
    let retry = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "retry prompt".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches!(retry, SendMessageOutcome::Started { .. }));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(provider.spawn_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        state.agents.get_agent(&agent.id).unwrap().unwrap().status,
        AgentStatus::Idle
    );

    server.shutdown().await;
}

#[tokio::test]
async fn stop_abort_holds_queue_retracts_steer_clears_permissions_and_allows_immediate_resend() {
    let tmp = TempDir::new().unwrap();
    let provider = Arc::new(LifecycleTestProvider::new("holdy", "Holdy"));
    provider.hold_first_session.store(true, Ordering::SeqCst);
    provider.emit_perm_on_hold.store(true, Ordering::SeqCst);

    let (server, state) = start_test_server(tmp.path(), vec![provider.clone()]).await;
    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "holdy".to_owned(),
            cwd: tmp.path().to_string_lossy().into_owned(),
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
        .unwrap();

    // Start held turn.
    let s1 = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "slow turn".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches!(s1, SendMessageOutcome::Started { .. }));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(state.agents.pending_permissions(&agent.id).len(), 1);

    // Queue a follow-up message while running.
    let s2 = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "queued follow-up".to_owned(),
                client_message_id: Some("q_follow".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches!(s2, SendMessageOutcome::Queued { .. }));

    // Stop / Abort!
    let outcome = state.agents.interrupt_agent(&agent.id).await.unwrap();
    assert!(outcome.queue_held);
    assert_eq!(outcome.retracted_steer_texts, vec!["retracted steer".to_owned()]);
    assert!(state.agents.pending_permissions(&agent.id).is_empty());
    assert_eq!(
        state.agents.get_agent(&agent.id).unwrap().unwrap().status,
        AgentStatus::Idle
    );

    // Promote queued item while held -> held MUST remain true!
    let promoted = state
        .agents
        .promote_queue_item(&agent.id, "q_follow")
        .unwrap();
    assert!(promoted.held);

    // Immediate resend after Stop -> starts immediately (NOT swallowed into held queue!).
    let s3 = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "immediate resend".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        matches!(s3, SendMessageOutcome::Started { .. }),
        "immediate resend after Stop must start right away"
    );

    // Queued item stays held until explicit resume_queue.
    assert_eq!(state.agents.list_queue(&agent.id).unwrap().len(), 1);
    let resumed = state.agents.resume_queue(&agent.id).unwrap();
    assert!(resumed.iter().all(|m| !m.held));

    server.shutdown().await;
}

#[tokio::test]
async fn import_agent_replays_pi_jsonl_history_and_ws_listing_reports_provider_errors_and_dedup() {
    let tmp = TempDir::new().unwrap();
    let ws_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_dir_str = ws_dir.to_string_lossy().into_owned();

    // Write a realistic Pi JSONL session file on disk.
    let session_path = tmp.path().join("pi-sess-1.jsonl");
    let jsonl = [
        json!({ "type": "session", "id": "pi-uuid-1", "cwd": ws_dir_str, "timestamp": "2026-12-31T08:00:00Z" }),
        json!({ "type": "model_change", "modelId": "anthropic/claude-sonnet-4" }),
        json!({ "type": "thinking_level_change", "thinkingLevel": "high" }),
        json!({
            "type": "message",
            "id": "u1",
            "timestamp": "2026-12-31T08:00:01Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": "Inspect Cargo.toml" }] }
        }),
        json!({
            "type": "message",
            "id": "a1",
            "timestamp": "2026-12-31T08:00:02Z",
            "message": {
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "Reading Cargo.toml first." },
                    { "type": "toolCall", "id": "tc_1", "name": "read_file", "arguments": { "path": "Cargo.toml" } }
                ]
            }
        }),
        json!({
            "type": "message",
            "id": "tr1",
            "timestamp": "2026-12-31T08:00:03Z",
            "message": {
                "role": "toolResult",
                "toolCallId": "tc_1",
                "toolName": "read_file",
                "isError": false,
                "content": [{ "type": "text", "text": "[package]\nname = \"demo\"" }]
            }
        }),
        json!({
            "type": "message",
            "id": "a2",
            "timestamp": "2026-12-31T08:00:04Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "The package is demo." }] }
        }),
    ]
    .into_iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(&session_path, jsonl).unwrap();
    let session_path_str = session_path.to_string_lossy().into_owned();

    let p_pi = Arc::new(LifecycleTestProvider::new("pi", "Pi"));
    *p_pi.importable.lock().unwrap() = Ok(vec![ImportableProviderSession {
        provider_handle_id: session_path_str.clone(),
        cwd: ws_dir_str.clone(),
        title: Some("Inspect Cargo.toml".to_owned()),
        first_prompt_preview: Some("Inspect Cargo.toml".to_owned()),
        last_prompt_preview: Some("Inspect Cargo.toml".to_owned()),
        last_activity_at: "2026-12-31T08:00:04Z".to_owned(),
    }]);

    let p_broken = Arc::new(LifecycleTestProvider::new("kimi", "Kimi"));
    *p_broken.importable.lock().unwrap() = Err("kimi CLI missing".to_owned());

    let (server, state) = start_test_server(tmp.path(), vec![p_pi.clone(), p_broken.clone()]).await;
    let mut ws = open_admitted_ws(server.local_addr()).await;

    // 1. FetchRecentProviderSessionsRequest queries native providers & surfaces partial providerErrors.
    let list_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "fetch_recent_provider_sessions_request",
            "requestId": "list_1",
            "cwd": ws_dir_str,
            "limit": 20,
        }),
        "list_1",
    )
    .await;
    assert_eq!(list_resp["type"], "fetch_recent_provider_sessions_response");
    let entries = list_resp["payload"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["providerId"], "pi");
    assert_eq!(entries[0]["providerHandleId"], session_path_str);
    let p_errs = list_resp["payload"]["providerErrors"].as_array().unwrap();
    assert_eq!(p_errs.len(), 1);
    assert_eq!(p_errs[0]["provider"], "kimi");

    // 2. Import the discovered Pi session -> replays full timeline!
    let imported = state
        .agents
        .import_agent(ImportAgentInput {
            id: None,
            provider: "pi".to_owned(),
            session_id: session_path_str.clone(),
            cwd: ws_dir_str.clone(),
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            labels: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(imported.model.as_deref(), Some("anthropic/claude-sonnet-4"));
    assert_eq!(imported.thinking.as_deref(), Some("high"));
    assert_eq!(imported.title.as_deref(), Some("Inspect Cargo.toml"));

    let tl = state
        .agents
        .fetch_timeline(&imported.id, &TimelineFetchOptions::default())
        .unwrap();
    let types: Vec<&str> = tl
        .rows
        .iter()
        .filter_map(|r| r.item.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(
        types,
        vec!["user_message", "reasoning", "tool_call", "assistant_message"]
    );
    assert_eq!(tl.rows[2].item["status"], "completed");
    assert_eq!(
        tl.rows[2].item["detail"]["output"],
        "[package]\nname = \"demo\""
    );

    // 3. Duplicate active import is rejected; listing now increments filteredAlreadyImportedCount.
    let dup_err = state
        .agents
        .import_agent(ImportAgentInput {
            id: None,
            provider: "pi".to_owned(),
            session_id: session_path_str.clone(),
            cwd: ws_dir_str.clone(),
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            labels: BTreeMap::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(dup_err.code(), "already_imported");

    let list_after = ws_rpc(
        &mut ws,
        json!({
            "type": "fetch_recent_provider_sessions_request",
            "requestId": "list_2",
            "providers": ["pi"],
            "cwd": ws_dir_str,
            "limit": 20,
        }),
        "list_2",
    )
    .await;
    assert_eq!(
        list_after["payload"]["entries"].as_array().unwrap().len(),
        0
    );
    assert_eq!(list_after["payload"]["filteredAlreadyImportedCount"], 1);

    // 4. Empty agentId on cancel / empty permissionId on permission response rejected cleanly.
    let bad_cancel = ws_rpc(
        &mut ws,
        json!({
            "type": "cancel_agent_request",
            "requestId": "c_bad",
            "agentId": "   ",
        }),
        "c_bad",
    )
    .await;
    assert_eq!(bad_cancel["type"], "rpc_error");
    assert_eq!(bad_cancel["payload"]["code"], "invalid_message");

    let bad_perm = ws_rpc(
        &mut ws,
        json!({
            "type": "agent_permission_response",
            "requestId": "p_bad",
            "agentId": imported.id,
        }),
        "p_bad",
    )
    .await;
    assert_eq!(bad_perm["type"], "rpc_error");
    assert_eq!(bad_perm["payload"]["code"], "invalid_message");

    server.shutdown().await;
}

#[tokio::test]
async fn import_agent_codex_thread_id_fallback_replays_rollout_history() {
    let tmp = TempDir::new().unwrap();
    let ws_dir = tmp.path().join("codex_repo");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_dir_str = ws_dir.to_string_lossy().into_owned();

    let codex_home = tmp.path().join("codex_home");
    let rollout_dir = codex_home.join("sessions").join("2026").join("12").join("31");
    std::fs::create_dir_all(&rollout_dir).unwrap();
    let rollout_path = rollout_dir.join("rollout-2026-12-31T08-00-00-thr-codex-42.jsonl");
    let rollout_jsonl = [
        json!({
            "type": "session_meta",
            "payload": { "id": "thr-codex-42", "cwd": ws_dir_str, "model_provider": "openai" }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "Debug failing unit test" }]
            }
        }),
        json!({
            "type": "response_item",
            "payload": { "type": "function_call", "name": "read_file" }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "Found the missing assertion." }]
            }
        }),
    ]
    .into_iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(&rollout_path, rollout_jsonl).unwrap();

    let p_codex = Arc::new(
        LifecycleTestProvider::new("codex", "Codex")
            .with_credentials_dir(codex_home.to_string_lossy().into_owned()),
    );
    let (server, state) = start_test_server(tmp.path(), vec![p_codex]).await;

    // Codex listing returns thread_id (not a .jsonl path); import_agent must fall back
    // via find_codex_rollout_by_thread_id and replay user_message, tool_call, assistant_message.
    let imported = state
        .agents
        .import_agent(ImportAgentInput {
            id: None,
            provider: "codex".to_owned(),
            session_id: "thr-codex-42".to_owned(),
            cwd: ws_dir_str,
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            labels: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(imported.title.as_deref(), Some("Debug failing unit test"));

    let tl = state
        .agents
        .fetch_timeline(&imported.id, &TimelineFetchOptions::default())
        .unwrap();
    let types: Vec<&str> = tl
        .rows
        .iter()
        .filter_map(|r| r.item.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(types, vec!["user_message", "tool_call", "assistant_message"]);
    assert_eq!(tl.rows[0].item["text"], "Debug failing unit test");
    assert_eq!(tl.rows[1].item["name"], "read_file");
    assert_eq!(tl.rows[1].item["status"], "completed");
    assert_eq!(tl.rows[2].item["text"], "Found the missing assertion.");

    server.shutdown().await;
}

#[tokio::test]
async fn import_agent_replays_session_initial_replay_items_for_acp_and_opencode() {
    let tmp = TempDir::new().unwrap();
    let ws_dir = tmp.path().join("acp_repo");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_dir_str = ws_dir.to_string_lossy().into_owned();

    // 1. ACP provider (kimi) emitting chunked user_message/reasoning deltas and duplicate tool_call updates.
    let p_kimi = Arc::new(LifecycleTestProvider::new("kimi", "Kimi"));
    *p_kimi.replay_items_on_resume.lock().unwrap() = vec![
        json!({ "type": "user_message", "text": "Explain ", "delta": "Explain " }),
        json!({ "type": "user_message", "text": "Explain auth flow", "delta": "auth flow" }),
        json!({ "type": "reasoning", "text": "Tracing ", "delta": "Tracing " }),
        json!({ "type": "reasoning", "text": "Tracing login", "delta": "login" }),
        json!({
            "type": "tool_call",
            "callId": "tc_acp_1",
            "name": "read",
            "title": "Read auth.rs",
            "status": "running",
        }),
        json!({
            "type": "tool_call",
            "callId": "tc_acp_1",
            "name": "read",
            "title": "Read auth.rs",
            "status": "completed",
            "detail": { "kind": "read", "path": "auth.rs" }
        }),
        json!({
            "type": "assistant_message",
            "messageId": "amsg_1",
            "text": "Auth uses HMAC tokens."
        }),
    ];

    // 2. OpenCode provider emitting normalized REST /message replay items.
    let p_opencode = Arc::new(LifecycleTestProvider::new("opencode", "OpenCode"));
    *p_opencode.replay_items_on_resume.lock().unwrap() = vec![
        json!({ "type": "user_message", "text": "List crates" }),
        json!({ "type": "reasoning", "text": "Checking Cargo workspace" }),
        json!({
            "type": "tool_call",
            "callId": "tc_oc_1",
            "name": "glob",
            "status": "completed",
            "input": { "pattern": "crates/*" },
            "output": "crates/lyrel-daemon",
        }),
        json!({ "type": "assistant_message", "text": "Found lyrel-daemon." }),
    ];

    let (server, state) = start_test_server(tmp.path(), vec![p_kimi, p_opencode]).await;

    let kimi_agent = state
        .agents
        .import_agent(ImportAgentInput {
            id: None,
            provider: "kimi".to_owned(),
            session_id: "acp-sess-1".to_owned(),
            cwd: ws_dir_str.clone(),
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            labels: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(kimi_agent.title.as_deref(), Some("Explain auth flow"));

    let kimi_tl = state
        .agents
        .fetch_timeline(&kimi_agent.id, &TimelineFetchOptions::default())
        .unwrap();
    let kimi_types: Vec<&str> = kimi_tl
        .rows
        .iter()
        .filter_map(|r| r.item.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(
        kimi_types,
        vec!["user_message", "reasoning", "tool_call", "assistant_message"]
    );
    assert_eq!(kimi_tl.rows[0].item["text"], "Explain auth flow");
    assert!(kimi_tl.rows[0].item.get("delta").is_none());
    assert_eq!(kimi_tl.rows[1].item["text"], "Tracing login");
    assert!(kimi_tl.rows[1].item.get("delta").is_none());
    assert_eq!(kimi_tl.rows[2].item["status"], "completed");

    let oc_agent = state
        .agents
        .import_agent(ImportAgentInput {
            id: None,
            provider: "opencode".to_owned(),
            session_id: "ses_oc_1".to_owned(),
            cwd: ws_dir_str,
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            labels: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(oc_agent.title.as_deref(), Some("List crates"));

    let oc_tl = state
        .agents
        .fetch_timeline(&oc_agent.id, &TimelineFetchOptions::default())
        .unwrap();
    let oc_types: Vec<&str> = oc_tl
        .rows
        .iter()
        .filter_map(|r| r.item.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(
        oc_types,
        vec!["user_message", "reasoning", "tool_call", "assistant_message"]
    );
    assert_eq!(oc_tl.rows[2].item["output"], "crates/lyrel-daemon");
    assert_eq!(oc_tl.rows[3].item["text"], "Found lyrel-daemon.");

    server.shutdown().await;
}

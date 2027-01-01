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

async fn http_post_internal_mcp(
    addr: std::net::SocketAddr,
    bearer_token: &str,
    body: &Value,
) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = TcpStream::connect(addr).await.unwrap();
    let payload = body.to_string();
    let req = format!(
        "POST /_internal/mcp/agents HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Authorization: Bearer {bearer_token}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, body_str) = text.split_once("\r\n\r\n").expect("valid HTTP response");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let json_val: Value = serde_json::from_str(body_str.trim()).unwrap_or(Value::Null);
    (status, json_val)
}

fn workspace_root_dir() -> std::path::PathBuf {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn compile_slice_b_hook_tool_plugin(tmp_root: &Path) -> std::path::PathBuf {
    let ws_root = workspace_root_dir();
    let sdk_path = ws_root.join("crates").join("lyrel-plugin-sdk");
    let sdk_toml_path = sdk_path.to_string_lossy().replace('\\', "/");

    let crate_dir = tmp_root.join("slice-b-hook-tool-crate");
    let src_dir = crate_dir.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    std::fs::write(
        crate_dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"slice-b-hook-tool\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\nlyrel-plugin-sdk = {{ path = \"{sdk_toml_path}\" }}\nserde_json = \"1\"\n"
        ),
    )
    .unwrap();
    let lock_src = ws_root
        .join("plugin-examples")
        .join("host-monitor")
        .join("Cargo.lock");
    if lock_src.is_file() {
        let _ = std::fs::copy(&lock_src, crate_dir.join("Cargo.lock"));
    }

    let main_rs = r#"
use std::io::Write;
use lyrel_plugin_sdk::{
    AgentToolDescriptor, AgentToolResult, HookDecision, IpcFrameError, PluginContext,
    PluginHandler, PluginHookName, PluginRegistration, PluginSdkError, PluginServer, RpcCaller,
};
use serde_json::{Value, json};

struct HookToolPlugin;

impl PluginHandler for HookToolPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            hooks: vec![
                PluginHookName::AgentCreateBefore,
                PluginHookName::AgentOpenBefore,
                PluginHookName::AgentMessageBefore,
                PluginHookName::AgentPermissionBefore,
            ],
            agent_tools: vec![AgentToolDescriptor {
                name: "echo_probe".to_owned(),
                title: Some("Echo Probe".to_owned()),
                description: "Echo input message".to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } }
                }),
            }],
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(&mut self, _ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        Ok(())
    }

    fn invoke_agent_tool<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        tool_name: &str,
        input: Value,
        caller: &RpcCaller,
    ) -> Result<AgentToolResult, PluginSdkError> {
        if tool_name == "echo_probe" {
            let msg = input
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("empty");
            return Ok(AgentToolResult {
                text: Some(format!("echo:{msg}")),
                structured_content: Some(json!({
                    "echo": msg,
                    "callerAccount": caller.account_id,
                    "callerAgent": caller.client_id,
                })),
                is_error: false,
            });
        }
        Err(PluginSdkError::new(
            "tool_not_found",
            format!("unknown agent tool '{tool_name}'"),
        ))
    }

    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        hook: PluginHookName,
        payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        match hook {
            PluginHookName::AgentCreateBefore => Ok(HookDecision::Modify {
                patch: Some(json!({
                    "title": "Hooked Agent Title",
                    "labels": { "env": "hook-test" }
                })),
                warnings: vec!["agent_create_patched".to_owned()],
                wrap: None,
            }),
            PluginHookName::AgentOpenBefore => {
                let has_label = payload
                    .get("labels")
                    .and_then(|l| l.get("env"))
                    .and_then(Value::as_str)
                    == Some("hook-test");
                let has_reason = payload.get("reason").and_then(Value::as_str).is_some();
                Ok(HookDecision::Modify {
                    patch: Some(json!({
                        "env": {
                            "HOOK_OPEN_SEEN_LABEL": if has_label { "1" } else { "0" },
                            "HOOK_OPEN_SEEN_REASON": if has_reason { "1" } else { "0" }
                        },
                        "tools": [{
                            "pluginId": "slice-b-hook-tool",
                            "name": "echo_probe",
                            "description": "Patched echo tool via agent.open.before",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "msg": { "type": "string" } }
                            }
                        }]
                    })),
                    warnings: Vec::new(),
                    wrap: None,
                })
            }
            PluginHookName::AgentMessageBefore => {
                let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
                if text.contains("block_me") {
                    return Ok(HookDecision::Block {
                        code: "blocked_by_hook".to_owned(),
                        message: "message blocked by plugin".to_owned(),
                    });
                }
                if text.contains("rewrite_me") {
                    return Ok(HookDecision::Modify {
                        patch: Some(json!({ "text": "rewritten prompt via hook" })),
                        warnings: Vec::new(),
                        wrap: None,
                    });
                }
                Ok(HookDecision::Continue)
            }
            PluginHookName::AgentPermissionBefore => {
                let opt = payload.get("optionId").and_then(Value::as_str).unwrap_or("");
                if opt == "block_opt" {
                    return Ok(HookDecision::Block {
                        code: "perm_blocked".to_owned(),
                        message: "permission blocked by plugin".to_owned(),
                    });
                }
                if opt == "remap_opt" {
                    return Ok(HookDecision::Modify {
                        patch: Some(json!({ "optionId": "allow_once" })),
                        warnings: Vec::new(),
                        wrap: None,
                    });
                }
                Ok(HookDecision::Continue)
            }
            _ => Ok(HookDecision::Continue),
        }
    }
}

fn main() {
    let mut server = PluginServer::new(HookToolPlugin);
    if let Err(err) = server.run_stdio() {
        eprintln!("slice-b-hook-tool exited with error: {err}");
        std::process::exit(1);
    }
}
"#;
    std::fs::write(src_dir.join("main.rs"), main_rs).unwrap();

    let out = std::process::Command::new("cargo")
        .current_dir(&crate_dir)
        .args(["build", "--offline"])
        .output()
        .expect("invoke cargo build for slice-b-hook-tool");
    assert!(
        out.status.success(),
        "cargo build slice-b-hook-tool failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let exe_name = if cfg!(windows) {
        "slice-b-hook-tool.exe"
    } else {
        "slice-b-hook-tool"
    };
    let built = crate_dir.join("target").join("debug").join(exe_name);
    assert!(built.is_file(), "expected built plugin binary at {}", built.display());

    let install_dir = tmp_root.join("slice-b-hook-tool-install");
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::copy(&built, install_dir.join(exe_name)).unwrap();
    std::fs::write(
        install_dir.join("lyrel-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "id": "slice-b-hook-tool",
            "name": "Slice B Hook Tool",
            "version": "0.1.0",
            "lyrel": ">=0.1.0 <2.0.0",
            "server": exe_name,
        }))
        .unwrap(),
    )
    .unwrap();
    install_dir
}

#[tokio::test]
async fn slice_b_agent_tool_mcp_and_lifecycle_hook_modifications() {
    use lyrel_daemon::agent_types::UnmatchedToolPolicy;
    use lyrel_daemon::tool_catalog::ToolFilter;
    use lyrel_protocol::session::plugins::PluginSourceKind;

    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("lyrel.json"),
        serde_json::to_string(&json!({ "pluginsEnabled": true })).unwrap(),
    )
    .unwrap();
    let plugin_install_dir = compile_slice_b_hook_tool_plugin(tmp.path());

    let provider = Arc::new(LifecycleTestProvider::new("mock", "Mock"));
    provider.hold_first_session.store(true, Ordering::SeqCst);
    provider.emit_perm_on_hold.store(true, Ordering::SeqCst);

    let (server, state) = start_test_server(tmp.path(), vec![provider.clone()]).await;
    state
        .plugins
        .register_local_plugin(
            &plugin_install_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();
    state
        .plugins
        .enable_plugin("slice-b-hook-tool")
        .await
        .unwrap();

    let ws_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: ws_dir.to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Original Title".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            internal: false,
            background: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    // 1. AgentCreateBefore modified title and labels.
    assert_eq!(agent.title.as_deref(), Some("Hooked Agent Title"));
    assert_eq!(
        agent.labels.get("env").map(String::as_str),
        Some("hook-test")
    );

    // 2. AgentOpenBefore resolved patched AgentTool onto the agent.
    let agent_tools = state.agents.list_plugin_tools_for_agent(&agent.id);
    assert_eq!(agent_tools.len(), 1);
    assert_eq!(agent_tools[0].descriptor.name, "echo_probe");
    assert_eq!(
        agent_tools[0].descriptor.description,
        "Patched echo tool via agent.open.before"
    );

    // 3. External /mcp catalog must NEVER include plugin AgentTools.
    let external_tools = state.tool_catalog.list_filtered(&ToolFilter::default());
    assert!(
        !external_tools.iter().any(|t| t.name == "echo_probe"),
        "external MCP must not expose plugin AgentTools"
    );

    // 4. Internal /_internal/mcp/agents lists and executes plugin AgentTools and enforces ToolPolicy.
    let mcp_url = format!("http://{}/_internal/mcp/agents", server.local_addr());
    let allow_ep = state
        .agents
        .mcp_tokens()
        .issue_staged_for_agent(
            &agent.id,
            false,
            ToolFilter::default(),
            ToolPolicy {
                preapproved: vec!["echo_probe".to_owned()],
                unmatched: UnmatchedToolPolicy::Ask,
                deny_message: None,
            },
            &mcp_url,
        )
        .unwrap();
    state.agents.mcp_tokens().commit_staged_agent(&agent.id);

    let (st_list, list_json) = http_post_internal_mcp(
        server.local_addr(),
        &allow_ep.token,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await;
    assert_eq!(st_list, 200);
    let listed = list_json["result"]["tools"].as_array().unwrap();
    assert!(listed.iter().any(|t| t["name"] == "echo_probe"));

    let (st_call, call_json) = http_post_internal_mcp(
        server.local_addr(),
        &allow_ep.token,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "echo_probe", "arguments": { "msg": "hello-mcp" } }
        }),
    )
    .await;
    assert_eq!(st_call, 200);
    assert_eq!(call_json["result"]["content"][0]["text"], "echo:hello-mcp");
    assert_eq!(
        call_json["result"]["structuredContent"]["callerAgent"],
        agent.id
    );

    // ToolPolicy::Deny must block tools/call.
    let deny_ep = state
        .agents
        .mcp_tokens()
        .issue_staged_for_agent(
            &agent.id,
            false,
            ToolFilter::default(),
            ToolPolicy {
                preapproved: Vec::new(),
                unmatched: UnmatchedToolPolicy::Deny,
                deny_message: Some("echo_probe blocked by policy".to_owned()),
            },
            &mcp_url,
        )
        .unwrap();
    state.agents.mcp_tokens().commit_staged_agent(&agent.id);
    let (st_deny, deny_json) = http_post_internal_mcp(
        server.local_addr(),
        &deny_ep.token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "echo_probe", "arguments": { "msg": "denied" } }
        }),
    )
    .await;
    assert_eq!(st_deny, 200);
    assert_eq!(deny_json["result"]["isError"], true);
    assert_eq!(deny_json["result"]["errorCode"], "tool_denied");

    // ToolPolicy::Ask must reject direct execution requiring approval.
    let ask_ep = state
        .agents
        .mcp_tokens()
        .issue_staged_for_agent(
            &agent.id,
            false,
            ToolFilter::default(),
            ToolPolicy {
                preapproved: Vec::new(),
                unmatched: UnmatchedToolPolicy::Ask,
                deny_message: None,
            },
            &mcp_url,
        )
        .unwrap();
    state.agents.mcp_tokens().commit_staged_agent(&agent.id);
    let (st_ask, ask_json) = http_post_internal_mcp(
        server.local_addr(),
        &ask_ep.token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "echo_probe", "arguments": { "msg": "ask" } }
        }),
    )
    .await;
    assert_eq!(st_ask, 200);
    assert_eq!(ask_json["result"]["isError"], true);
    assert_eq!(ask_json["result"]["errorCode"], "permission_required");

    // 5. AgentMessageBefore blocks "block_me" and rewrites "rewrite_me".
    let blocked_send = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "please block_me now".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await;
    assert!(blocked_send.is_err());

    let started = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "please rewrite_me now".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches!(started, SendMessageOutcome::Started { .. }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        provider.prompts_seen.lock().unwrap().as_slice(),
        &["rewritten prompt via hook".to_owned()]
    );

    // 6. AgentPermissionBefore blocks "block_opt" and remaps "remap_opt" -> "allow_once".
    let blocked_perm = state
        .agents
        .respond_permission(
            &agent.id,
            PermissionResponse {
                permission_id: "perm_1".to_owned(),
                option_id: Some("block_opt".to_owned()),
                cancelled: false,
                message: None,
                answers: Vec::new(),
            },
        )
        .await;
    assert!(blocked_perm.is_err());
    state
        .agents
        .respond_permission(
            &agent.id,
            PermissionResponse {
                permission_id: "perm_1".to_owned(),
                option_id: Some("remap_opt".to_owned()),
                cancelled: false,
                message: None,
                answers: Vec::new(),
            },
        )
        .await
        .unwrap();

    // 7. Closing agent clears per-agent AgentOpenBefore tool override; disabling clears global tools.
    state.agents.close_agent(&agent.id).await.unwrap();
    let after_close = state.agents.list_plugin_tools_for_agent(&agent.id);
    assert_eq!(after_close.len(), 1);
    assert_eq!(after_close[0].descriptor.description, "Echo input message");
    state
        .plugins
        .disable_plugin("slice-b-hook-tool")
        .await
        .unwrap();
    assert!(state.agents.list_plugin_tools_for_agent(&agent.id).is_empty());

    server.shutdown().await;
}

fn copy_example_plugin_with_built_binary(
    example_name: &str,
    dst_root: &Path,
) -> std::path::PathBuf {
    let ws_root = workspace_root_dir();
    let src_dir = ws_root.join("plugin-examples").join(example_name);
    let dst_dir = dst_root.join(example_name);
    let dst_client = dst_dir.join("client");
    let dst_target_rel = dst_dir.join("target").join("release");
    std::fs::create_dir_all(&dst_client).unwrap();
    std::fs::create_dir_all(&dst_target_rel).unwrap();

    std::fs::copy(
        src_dir.join("lyrel-plugin.json"),
        dst_dir.join("lyrel-plugin.json"),
    )
    .unwrap();
    std::fs::copy(
        src_dir.join("client").join("contributions.json"),
        dst_client.join("contributions.json"),
    )
    .unwrap();

    let exe_name = if cfg!(windows) {
        format!("{example_name}.exe")
    } else {
        example_name.to_owned()
    };
    let src_bin = src_dir.join("target").join("release").join(&exe_name);
    assert!(
        src_bin.is_file(),
        "expected built release binary at {} (run cargo build --release in plugin-examples/{})",
        src_bin.display(),
        example_name
    );
    std::fs::copy(&src_bin, dst_target_rel.join(&exe_name)).unwrap();
    dst_dir
}

#[tokio::test]
async fn slice_b_real_host_monitor_and_git_status_plugins_e2e() {
    use lyrel_protocol::session::plugins::PluginSourceKind;

    let tmp = TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("lyrel.json"),
        serde_json::to_string(&json!({ "pluginsEnabled": true })).unwrap(),
    )
    .unwrap();

    let host_monitor_dir = copy_example_plugin_with_built_binary("host-monitor", tmp.path());
    let git_status_dir = copy_example_plugin_with_built_binary("git-status", tmp.path());

    let (server, state) = start_test_server(tmp.path(), Vec::new()).await;
    state
        .plugins
        .register_local_plugin(
            &host_monitor_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();
    state
        .plugins
        .register_local_plugin(
            &git_status_dir,
            PluginSourceKind::Directory,
            None,
            false,
            false,
        )
        .unwrap();
    state.plugins.enable_plugin("host-monitor").await.unwrap();
    state.plugins.enable_plugin("git-status").await.unwrap();

    let mut ws = open_admitted_ws(server.local_addr()).await;

    // 1. Catalog returns clientContributionsJson for both plugins.
    let catalog_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "plugin.catalog.get.request",
            "requestId": "cat_1"
        }),
        "cat_1",
    )
    .await;
    let plugins_arr = catalog_resp["payload"]["plugins"]
        .as_array()
        .or_else(|| catalog_resp["plugins"].as_array())
        .expect("plugins array in catalog response");
    let hm_entry = plugins_arr
        .iter()
        .find(|p| p["id"] == "host-monitor")
        .expect("host-monitor in catalog");
    let hm_contrib = hm_entry["clientContributions"]
        .as_object()
        .expect("host-monitor clientContributions");
    assert_eq!(hm_contrib["sidebarFooterItems"][0]["id"], "host-monitor-footer");
    assert_eq!(hm_contrib["screens"][0]["id"], "monitor");
    assert_eq!(hm_contrib["settingsScreens"][0]["id"], "settings");

    let gs_entry = plugins_arr
        .iter()
        .find(|p| p["id"] == "git-status")
        .expect("git-status in catalog");
    let gs_contrib = gs_entry["clientContributions"]
        .as_object()
        .expect("git-status clientContributions");
    assert_eq!(gs_contrib["composerPills"][0]["id"], "git-branch");
    assert_eq!(gs_contrib["panels"][0]["id"], "git-status-panel");
    assert_eq!(gs_contrib["slashCommands"][0]["name"], "git-status");

    // 2. Host Monitor RPC invoke & subscription stream.
    let hm_snap = ws_rpc(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "hm_inv_1",
            "pluginId": "host-monitor",
            "method": "host_monitor.snapshot",
            "input": { "showCpu": true, "showMemory": true, "showDisk": true }
        }),
        "hm_inv_1",
    )
    .await;
    let hm_payload = hm_snap.get("payload").unwrap_or(&hm_snap);
    assert!(hm_payload.get("error").is_none() || hm_payload["error"].is_null());
    assert!(hm_payload["result"]["cpuCores"].as_u64().unwrap() >= 1);
    assert!(hm_payload["result"]["summary"].as_str().is_some());

    let hm_sub = ws_rpc(
        &mut ws,
        json!({
            "type": "plugin.rpc.subscribe.request",
            "requestId": "hm_sub_1",
            "pluginId": "host-monitor",
            "method": "host_monitor.stream",
            "input": {}
        }),
        "hm_sub_1",
    )
    .await;
    let hm_sub_payload = hm_sub.get("payload").unwrap_or(&hm_sub);
    assert_eq!(hm_sub_payload["ok"], true);
    let sub_id = hm_sub_payload["subscriptionId"].as_str().unwrap().to_owned();

    // Trigger push_sample directly so we collect both plugin.rpc.event and plugin.rpc.invoke.response
    // without discarding interleaved frames.
    ws.send(Message::Text(
        json!({
            "type": "session",
            "message": {
                "type": "plugin.rpc.invoke.request",
                "requestId": "hm_push_1",
                "pluginId": "host-monitor",
                "method": "host_monitor.push_sample",
                "input": {}
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let mut got_stream_event = false;
    let mut got_push_ack = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !(got_stream_event && got_push_ack) {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Some(Ok(Message::Text(txt)))) = tokio::time::timeout(rem, ws.next()).await {
            let v: Value = serde_json::from_str(&txt).unwrap();
            let msg = v.get("message").unwrap_or(&v);
            let msg_type = msg.get("type").and_then(Value::as_str);
            if msg_type == Some("plugin.rpc.event") {
                let ev_payload = msg.get("payload").unwrap_or(msg);
                if ev_payload.get("subscriptionId").and_then(Value::as_str) == Some(sub_id.as_str())
                {
                    assert!(ev_payload["data"]["cpuCores"].as_u64().unwrap() >= 1);
                    got_stream_event = true;
                }
            } else if msg_type == Some("plugin.rpc.invoke.response") {
                let p = msg.get("payload").unwrap_or(msg);
                if p.get("requestId").and_then(Value::as_str) == Some("hm_push_1") {
                    assert_eq!(p["result"]["delivered"], 1);
                    got_push_ack = true;
                }
            }
        }
    }
    assert!(got_stream_event, "expected host_monitor.stream event");
    assert!(got_push_ack, "expected host_monitor.push_sample ack");

    // 3. Git Status RPC against a real temporary Git repository with dirty changes.
    let git_repo = tmp.path().join("sample-git-repo");
    std::fs::create_dir_all(&git_repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&git_repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test User"]);
    std::fs::write(git_repo.join("README.md"), "hello\n").unwrap();
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "init"]);
    std::fs::write(git_repo.join("DIRTY.txt"), "untracked\n").unwrap();

    let gs_resp = ws_rpc(
        &mut ws,
        json!({
            "type": "plugin.rpc.invoke.request",
            "requestId": "gs_inv_1",
            "pluginId": "git-status",
            "method": "git_status.inspect",
            "input": { "cwd": git_repo.to_string_lossy() }
        }),
        "gs_inv_1",
    )
    .await;
    let gs_payload = gs_resp.get("payload").unwrap_or(&gs_resp);
    assert!(gs_payload.get("error").is_none() || gs_payload["error"].is_null());
    let gs_res = &gs_payload["result"];
    assert_eq!(gs_res["isRepo"], true);
    assert_eq!(gs_res["branch"], "main");
    assert_eq!(gs_res["dirty"], true);
    assert_eq!(gs_res["untrackedCount"], 1);
    assert!(!gs_res["worktrees"].as_array().unwrap().is_empty());

    server.shutdown().await;
}

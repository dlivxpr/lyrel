//! Deterministic built-in `mock` and `mock-slow` providers for end-to-end testing,
//! perf tracing, and UI verification without external models or network access.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, AgentThinkingOption, BoxFuture,
    OutOfBandCommandResult, PermissionOption, PermissionOptionKind, PermissionRequest,
    PermissionResponse, ProviderCatalog, ProviderClient, QuestionOption, QuestionPromptStep,
    RewindResult, RewindScope, SteerOptions, SteerResult, TaskTrackItem, ToolCallDetail,
    ToolPolicyDecision,
};

/// Provider ID for the deterministic `mock` provider.
pub const MOCK_PROVIDER_ID: &str = "mock";
/// Default model ID for the `mock` provider.
pub const MOCK_DEFAULT_MODEL_ID: &str = "five-minute-stream";
/// Default mode ID for the `mock` provider.
pub const MOCK_MODE_ID: &str = "load-test";
/// Out-of-band slash command handled without starting a turn.
pub const MOCK_HANDLED_COMMAND: &str = "/mock handled-command";
/// Number of lines emitted by the `bursty-stream` model for perf/trace testing (`1,000+`).
pub const BURSTY_STREAM_LINE_COUNT: usize = 1_024;
/// Safe inline 1×1 opaque white PNG base64 used in mock Markdown output.
pub const ONE_PIXEL_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGP4DwQACfsD/fteaysAAAAASUVORK5CYII=";

/// Provider ID for the opt-in stalling `mock-slow` provider.
pub const MOCK_SLOW_PROVIDER_ID: &str = "mock-slow";

/// Deterministic burst size generator matching Paseo's `nextBurstSize`.
pub fn next_burst_size(min_tokens: usize, max_tokens: usize, sequence: u32) -> usize {
    let mut hash = sequence.wrapping_add(1).wrapping_mul(2_654_435_761);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(2_246_822_519);
    hash ^= hash >> 13;
    let span = max_tokens.saturating_sub(min_tokens).saturating_add(1);
    min_tokens + ((hash as usize) % span.max(1))
}

fn mock_capabilities() -> AgentCapabilityFlags {
    AgentCapabilityFlags {
        supports_streaming: true,
        supports_session_persistence: true,
        supports_session_listing: true,
        supports_dynamic_modes: false,
        supports_mcp_servers: false,
        supports_reasoning_stream: true,
        supports_tool_invocations: true,
        supports_rewind_conversation: true,
        supports_rewind_files: true,
        supports_rewind_both: true,
        supports_steer: true,
        per_task_stop_affordance: false,
        supports_launch_wrap: false,
    }
}

fn default_thinking_options() -> Vec<AgentThinkingOption> {
    vec![
        AgentThinkingOption {
            id: "low".to_owned(),
            label: "Low".to_owned(),
            is_default: Some(true),
        },
        AgentThinkingOption {
            id: "medium".to_owned(),
            label: "Medium".to_owned(),
            is_default: None,
        },
        AgentThinkingOption {
            id: "high".to_owned(),
            label: "High".to_owned(),
            is_default: None,
        },
    ]
}

fn mock_models() -> Vec<AgentModelDefinition> {
    vec![
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: MOCK_DEFAULT_MODEL_ID.to_owned(),
            aliases: vec!["legacy-five-minute-stream".to_owned()],
            label: "Five minute stream".to_owned(),
            description: Some("Deterministic realistic Markdown & tool flow.".to_owned()),
            is_default: Some(true),
            is_selectable: Some(true),
            thinking_options: default_thinking_options(),
            default_thinking_option_id: Some("low".to_owned()),
            metadata: BTreeMap::from([
                ("durationMs".to_owned(), json!(300_000)),
                ("intervalMs".to_owned(), json!(40)),
            ]),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "thirty-minute-stream".to_owned(),
            aliases: Vec::new(),
            label: "Thirty minute stream".to_owned(),
            description: Some("Extended scroll-anchor debugging stream.".to_owned()),
            is_default: None,
            is_selectable: Some(true),
            thinking_options: Vec::new(),
            default_thinking_option_id: None,
            metadata: BTreeMap::from([
                ("durationMs".to_owned(), json!(1_800_000)),
                ("intervalMs".to_owned(), json!(50)),
            ]),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "legacy-five-minute-stream".to_owned(),
            aliases: Vec::new(),
            label: "Legacy five minute stream".to_owned(),
            description: None,
            is_default: None,
            is_selectable: Some(false),
            thinking_options: default_thinking_options(),
            default_thinking_option_id: Some("low".to_owned()),
            metadata: BTreeMap::new(),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "one-minute-stream".to_owned(),
            aliases: Vec::new(),
            label: "One minute stream".to_owned(),
            description: Some("Shorter realistic stream for quick checks.".to_owned()),
            is_default: None,
            is_selectable: Some(true),
            thinking_options: Vec::new(),
            default_thinking_option_id: None,
            metadata: BTreeMap::from([
                ("durationMs".to_owned(), json!(60_000)),
                ("intervalMs".to_owned(), json!(40)),
            ]),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "bursty-stream".to_owned(),
            aliases: Vec::new(),
            label: "Bursty stream".to_owned(),
            description: Some(
                "Emits 1,024 deterministic lines in uneven bursts for perf/trace testing."
                    .to_owned(),
            ),
            is_default: None,
            is_selectable: Some(true),
            thinking_options: Vec::new(),
            default_thinking_option_id: None,
            metadata: BTreeMap::from([
                ("lineCount".to_owned(), json!(BURSTY_STREAM_LINE_COUNT)),
                ("burstMinTokens".to_owned(), json!(1)),
                ("burstMaxTokens".to_owned(), json!(40)),
                ("burstGapMs".to_owned(), json!(90)),
            ]),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "ten-second-stream".to_owned(),
            aliases: Vec::new(),
            label: "Ten second stream".to_owned(),
            description: Some("Fast realistic stream for tests and smoke checks.".to_owned()),
            is_default: None,
            is_selectable: Some(true),
            thinking_options: default_thinking_options(),
            default_thinking_option_id: Some("low".to_owned()),
            metadata: BTreeMap::from([
                ("durationMs".to_owned(), json!(10_000)),
                ("intervalMs".to_owned(), json!(5)),
            ]),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "max-only-thinking-stream".to_owned(),
            aliases: Vec::new(),
            label: "Max-only thinking stream".to_owned(),
            description: Some("Supports only the 'max' thinking option.".to_owned()),
            is_default: None,
            is_selectable: Some(true),
            thinking_options: vec![AgentThinkingOption {
                id: "max".to_owned(),
                label: "Max".to_owned(),
                is_default: Some(true),
            }],
            default_thinking_option_id: Some("max".to_owned()),
            metadata: BTreeMap::new(),
        },
        AgentModelDefinition {
            provider: MOCK_PROVIDER_ID.to_owned(),
            id: "e2e-fast-stream".to_owned(),
            aliases: Vec::new(),
            label: "E2E fast stream".to_owned(),
            description: Some("Short deterministic stream for automated E2E tests.".to_owned()),
            is_default: None,
            is_selectable: Some(false),
            thinking_options: Vec::new(),
            default_thinking_option_id: None,
            metadata: BTreeMap::from([
                ("durationMs".to_owned(), json!(2_000)),
                ("intervalMs".to_owned(), json!(20)),
            ]),
        },
    ]
}

fn mock_modes() -> Vec<AgentModeDefinition> {
    vec![AgentModeDefinition {
        id: MOCK_MODE_ID.to_owned(),
        label: "Load test".to_owned(),
        description: Some("Deterministic mock session mode.".to_owned()),
        ..Default::default()
    }]
}

fn mock_slash_commands() -> Vec<AgentSlashCommand> {
    vec![AgentSlashCommand {
        name: "mock".to_owned(),
        description: "Reply without starting a turn".to_owned(),
        argument_hint: Some("handled-command".to_owned()),
        kind: "command".to_owned(),
    }]
}

// ── MockProviderClient ───────────────────────────────────────────────────────

/// Built-in deterministic `mock` provider adapter.
pub struct MockProviderClient {
    veto_stop_runtime: AtomicBool,
    inject_steer_failures: AtomicU64,
    turn_start_delay: Mutex<Duration>,
}

impl Default for MockProviderClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MockProviderClient {
    pub fn new() -> Self {
        Self {
            veto_stop_runtime: AtomicBool::new(false),
            inject_steer_failures: AtomicU64::new(0),
            turn_start_delay: Mutex::new(Duration::ZERO),
        }
    }

    /// Configures whether newly created sessions veto the 1-hour idle runtime reaper.
    pub fn set_veto_stop_runtime(&self, veto: bool) {
        self.veto_stop_runtime.store(veto, Ordering::Release);
    }

    /// Injects transient failures for the next `count` steer calls.
    pub fn set_remaining_steer_failures(&self, count: u64) {
        self.inject_steer_failures.store(count, Ordering::Release);
    }

    /// Configures an artificial delay before `TurnStarted` (for dual-lane Stop preemption tests).
    pub fn set_turn_start_delay(&self, delay: Duration) {
        *self
            .turn_start_delay
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = delay;
    }

    fn build_session(
        &self,
        session_id: String,
        config: AgentSessionConfig,
    ) -> Arc<MockAgentSession> {
        let delay = *self
            .turn_start_delay
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let veto = self.veto_stop_runtime.load(Ordering::Acquire);
        let steer_failures = self.inject_steer_failures.swap(0, Ordering::AcqRel);
        Arc::new(MockAgentSession::new(
            session_id,
            config,
            delay,
            veto,
            steer_failures,
        ))
    }
}

impl ProviderClient for MockProviderClient {
    fn provider_id(&self) -> &str {
        MOCK_PROVIDER_ID
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        mock_capabilities()
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        Box::pin(async {
            Ok(ProviderCatalog {
                provider: MOCK_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: mock_capabilities(),
                models: mock_models(),
                modes: mock_modes(),
                slash_commands: mock_slash_commands(),
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        Box::pin(async {
            "Mock provider ready (deterministic streaming, tools, permissions, questions, steer, rewind, fork, subagent, tasks, heartbeat).".to_owned()
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            config.tool_policy.validate()?;
            let session_id = format!("mock_sess_{}", Uuid::new_v4().simple());
            Ok(self.build_session(session_id, config) as Arc<dyn AgentSession>)
        })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            config.tool_policy.validate()?;
            Ok(self.build_session(handle.session_id, config) as Arc<dyn AgentSession>)
        })
    }
}

// ── MockAgentSession ─────────────────────────────────────────────────────────

struct ActiveTurnState {
    turn_id: String,
    cancel: CancellationToken,
    pending_permission: Option<(PermissionRequest, oneshot::Sender<PermissionResponse>)>,
    unread_steer_texts: Vec<String>,
    steer_wake: Arc<Notify>,
}

struct MockSessionInner {
    status: AgentStatus,
    model: String,
    mode: String,
    thinking: Option<String>,
    options: BTreeMap<String, Value>,
    active_turn: Option<ActiveTurnState>,
    remaining_steer_failures: u64,
    closed: bool,
}

/// Deterministic mock agent session implementing all Slice 1 interactive flows.
pub struct MockAgentSession {
    session_id: String,
    config: AgentSessionConfig,
    turn_start_delay: Duration,
    veto_stop_runtime: AtomicBool,
    inner: Mutex<MockSessionInner>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
}

impl MockAgentSession {
    pub fn new(
        session_id: String,
        config: AgentSessionConfig,
        turn_start_delay: Duration,
        veto_stop_runtime: bool,
        remaining_steer_failures: u64,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(2_048);
        let model = config
            .model
            .clone()
            .unwrap_or_else(|| MOCK_DEFAULT_MODEL_ID.to_owned());
        let mode = config
            .mode
            .clone()
            .unwrap_or_else(|| MOCK_MODE_ID.to_owned());
        let thinking = config.thinking.clone();
        let options = config.provider_options.clone();
        Self {
            session_id,
            config,
            turn_start_delay,
            veto_stop_runtime: AtomicBool::new(veto_stop_runtime),
            inner: Mutex::new(MockSessionInner {
                status: AgentStatus::Idle,
                model,
                mode,
                thinking,
                options,
                active_turn: None,
                remaining_steer_failures,
                closed: false,
            }),
            events_tx,
        }
    }

    pub fn set_veto_stop_runtime(&self, veto: bool) {
        self.veto_stop_runtime.store(veto, Ordering::Release);
    }

    fn emit(&self, event: AgentStreamEvent) {
        let _ = self.events_tx.send(event);
    }

    fn emit_standard_markdown(&self, turn_id: &str, msg_id: &str) {
        let content = format!(
            "# Mock Markdown Heading\n\n\
             Streaming response with **bold**, `inline code`, and links:\n\n\
             - Workspace link: [README](README.md)\n\
             - Source location: [src/main.rs:42:5](src/main.rs:42:5)\n\n\
             > [!NOTE]\n\
             > Deterministic GitHub alert block.\n\n\
             ```rust\nfn greet() -> &'static str {{ \"hello from mock\" }}\n```\n\n\
             $$E = mc^2$$\n\n\
             ![pixel]({ONE_PIXEL_PNG_DATA_URL})\n"
        );
        self.emit(AgentStreamEvent::TimelineItem {
            item: json!({
                "type": "assistant_message",
                "messageId": msg_id,
                "text": content,
            }),
            turn_id: Some(turn_id.to_owned()),
            turn_trigger: false,
            client_message_id: None,
            identity: None,
        });
    }

    fn emit_bursty_lines(&self, turn_id: &str, msg_id: &str) {
        let mut emitted = 0usize;
        let mut seq = 0u32;
        let mut buffer = String::new();
        while emitted < BURSTY_STREAM_LINE_COUNT {
            let burst = next_burst_size(1, 40, seq).min(BURSTY_STREAM_LINE_COUNT - emitted);
            seq = seq.wrapping_add(1);
            for offset in 0..burst {
                let line_no = emitted + offset + 1;
                buffer.push_str(&format!("line {line_no:04}: deterministic burst token\n"));
            }
            emitted += burst;
        }
        self.emit(AgentStreamEvent::TimelineItem {
            item: json!({
                "type": "assistant_message",
                "messageId": msg_id,
                "text": buffer,
            }),
            turn_id: Some(turn_id.to_owned()),
            turn_trigger: false,
            client_message_id: None,
            identity: None,
        });
    }

    fn emit_tool_groups(&self, turn_id: &str) {
        let specs: [(&str, &str, ToolCallDetail); 6] = [
            (
                "read_file",
                "Read README.md",
                ToolCallDetail::Read {
                    path: "README.md".to_owned(),
                    content: Some("# Lyrel".to_owned()),
                },
            ),
            (
                "read_file",
                "Read Cargo.toml",
                ToolCallDetail::Read {
                    path: "Cargo.toml".to_owned(),
                    content: Some("[workspace]".to_owned()),
                },
            ),
            (
                "search",
                "Search AgentManager",
                ToolCallDetail::Search {
                    query: "AgentManager".to_owned(),
                    matches: vec!["crates/lyrel-daemon/src/agent_manager.rs:1".to_owned()],
                },
            ),
            (
                "edit_file",
                "Edit src/lib.rs",
                ToolCallDetail::Edit {
                    path: "src/lib.rs".to_owned(),
                    diff: Some("+pub mod agent_manager;".to_owned()),
                },
            ),
            (
                "shell",
                "Run cargo check",
                ToolCallDetail::Shell {
                    command: "cargo check --workspace".to_owned(),
                    output: Some("Finished dev profile".to_owned()),
                    exit_code: Some(0),
                },
            ),
            (
                "fetch",
                "Fetch spec",
                ToolCallDetail::Fetch {
                    url: "https://example.invalid/spec".to_owned(),
                    status: Some(200),
                },
            ),
        ];

        for (idx, (tool_name, title, detail)) in specs.into_iter().enumerate() {
            let call_id = format!("call_{turn_id}_{idx}");
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": call_id,
                    "name": tool_name,
                    "title": title,
                    "status": "running",
                    "detail": detail,
                }),
                turn_id: Some(turn_id.to_owned()),
                turn_trigger: false,
                client_message_id: None,
                identity: Some(call_id.clone()),
            });
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": call_id,
                    "name": tool_name,
                    "title": title,
                    "status": "completed",
                    "detail": detail,
                }),
                turn_id: Some(turn_id.to_owned()),
                turn_trigger: false,
                client_message_id: None,
                identity: Some(call_id),
            });
        }
    }

    fn emit_subagent(&self, turn_id: &str) {
        let sub_id = format!("sub_{}", Uuid::new_v4().simple());
        self.emit(AgentStreamEvent::TimelineItem {
            item: json!({
                "type": "tool_call",
                "callId": format!("subcall_{sub_id}"),
                "name": "subagent",
                "title": "Read-only explorer subagent",
                "status": "completed",
                "detail": ToolCallDetail::Subagent {
                    subagent_id: sub_id.clone(),
                    title: Some("Explorer (read-only)".to_owned()),
                },
            }),
            turn_id: Some(turn_id.to_owned()),
            turn_trigger: false,
            client_message_id: None,
            identity: Some(format!("subcall_{sub_id}")),
        });
        self.emit(AgentStreamEvent::SubagentTimelineItem {
            subagent_id: sub_id.clone(),
            title: Some("Explorer (read-only)".to_owned()),
            item: json!({
                "type": "assistant_message",
                "messageId": format!("submsg_{sub_id}"),
                "text": "Read-only subagent inspected the repository layout.",
            }),
            turn_id: Some(turn_id.to_owned()),
            retired: false,
        });
    }

    fn emit_tasks_progress(&self, turn_id: &str) {
        let items = vec![
            TaskTrackItem {
                id: "task-1".to_owned(),
                title: "Inspect existing daemon modules".to_owned(),
                status: "completed".to_owned(),
                detail: Some("Verified schema and WS transport".to_owned()),
            },
            TaskTrackItem {
                id: "task-2".to_owned(),
                title: "Implement AgentManager dual lanes".to_owned(),
                status: "in_progress".to_owned(),
                detail: Some("Lifecycle & foreground lanes active".to_owned()),
            },
            TaskTrackItem {
                id: "task-3".to_owned(),
                title: "Run black-box WS tests".to_owned(),
                status: "pending".to_owned(),
                detail: None,
            },
        ];
        self.emit(AgentStreamEvent::TasksUpdated {
            items: items.clone(),
        });
        let todo_vals: Vec<Value> = items
            .into_iter()
            .filter_map(|t| serde_json::to_value(t).ok())
            .collect();
        self.emit(AgentStreamEvent::TimelineItem {
            item: json!({
                "type": "todo",
                "items": todo_vals,
            }),
            turn_id: Some(turn_id.to_owned()),
            turn_trigger: false,
            client_message_id: None,
            identity: Some(format!("todo_{turn_id}")),
        });
    }
}

impl AgentSession for MockAgentSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn
            .as_ref()
            .map(|t| t.turn_id.clone())
    }

    fn try_handle_out_of_band(&self, text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        let trimmed = text.trim().to_owned();
        Box::pin(async move {
            if trimmed == MOCK_HANDLED_COMMAND {
                let res = OutOfBandCommandResult {
                    command: MOCK_HANDLED_COMMAND.to_owned(),
                    message: "Mock command handled".to_owned(),
                };
                self.emit(AgentStreamEvent::OutOfBandHandled {
                    command: res.command.clone(),
                    message: res.message.clone(),
                });
                self.emit(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "notification",
                        "level": "info",
                        "message": res.message,
                    }),
                    turn_id: None,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
                return Some(res);
            }
            None
        })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let turn_id = format!("turn_{}", Uuid::new_v4().simple());
            let cancel = CancellationToken::new();
            let steer_wake = Arc::new(Notify::new());
            let current_model: String;

            struct TurnDropGuard<'a> {
                inner: &'a Mutex<MockSessionInner>,
                turn_id: String,
                completed: bool,
            }
            impl Drop for TurnDropGuard<'_> {
                fn drop(&mut self) {
                    if self.completed {
                        return;
                    }
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner
                        .active_turn
                        .as_ref()
                        .is_some_and(|t| t.turn_id == self.turn_id)
                    {
                        inner.active_turn.take();
                    }
                    if !inner.closed && inner.status == AgentStatus::Running {
                        inner.status = AgentStatus::Idle;
                    }
                }
            }

            // Install active_turn BEFORE awaiting turn_start_delay so Stop/Interrupt can always
            // preempt a turn that is still starting (matching dual-lane preemption contract).
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return Err(AgentProviderError::Other {
                        code: "session_closed",
                        message: "Session is closed".to_owned(),
                    });
                }
                current_model = inner.model.clone();
                inner.status = AgentStatus::Running;
                inner.active_turn = Some(ActiveTurnState {
                    turn_id: turn_id.clone(),
                    cancel: cancel.clone(),
                    pending_permission: None,
                    unread_steer_texts: Vec::new(),
                    steer_wake: Arc::clone(&steer_wake),
                });
            }
            let mut turn_guard = TurnDropGuard {
                inner: &self.inner,
                turn_id: turn_id.clone(),
                completed: false,
            };

            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });

            // Optional artificial delay before starting the turn (to exercise Stop preemption).
            if !self.turn_start_delay.is_zero() {
                tokio::select! {
                    _ = tokio::time::sleep(self.turn_start_delay) => {}
                    _ = cancel.cancelled() => {}
                }
            }

            self.emit(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                    "clientMessageId": prompt.client_message_id,
                    "author": prompt.author,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: None,
            });

            let lower = prompt.text.to_ascii_lowercase();
            let msg_id = format!("amsg_{turn_id}");
            let mut interrupted = false;

            if lower.contains("[plugin]") {
                self.emit(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "plugin",
                        "id": format!("plug_{turn_id}"),
                        "pluginId": "mock-plugin",
                        "kind": "mock-card",
                        "version": 1,
                        "data": { "label": "plugin-only-card" }
                    }),
                    turn_id: Some(turn_id.clone()),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }

            if lower.contains("[heartbeat]") {
                self.emit(AgentStreamEvent::HeartbeatTriggered {
                    heartbeat_id: format!("hb_{turn_id}"),
                    prompt: prompt.text.clone(),
                });
            }

            if lower.contains("[tasks]") {
                self.emit_tasks_progress(&turn_id);
            }

            if lower.contains("[tools]") {
                self.emit_tool_groups(&turn_id);
            }

            if lower.contains("[subagent]") {
                self.emit_subagent(&turn_id);
            }

            if lower.contains("[permission]") {
                let tool_name = "mock_exec";
                match self.config.tool_policy.evaluate(tool_name) {
                    Ok(ToolPolicyDecision::Deny { message }) => {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "notification",
                                "level": "warning",
                                "message": message,
                            }),
                            turn_id: Some(turn_id.clone()),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                    Ok(ToolPolicyDecision::Allow) => {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "assistant_message",
                                "messageId": msg_id,
                                "text": format!("Preapproved tool '{tool_name}' executed."),
                            }),
                            turn_id: Some(turn_id.clone()),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                    _ => {
                        let perm_id = format!("perm_{}", Uuid::new_v4().simple());
                        let req = PermissionRequest {
                            permission_id: perm_id.clone(),
                            agent_id: self.config.agent_id.clone(),
                            turn_id: Some(turn_id.clone()),
                            tool_name: tool_name.to_owned(),
                            title: Some("Approve mock shell command".to_owned()),
                            description: Some(
                                "Multiple allow-kind options present; MUST NOT auto-approve."
                                    .to_owned(),
                            ),
                            input: json!({ "command": "echo safe" }),
                            // Ordered options including multiple allow-kind entries.
                            options: vec![
                                PermissionOption {
                                    option_id: "allow_once".to_owned(),
                                    label: "Allow once".to_owned(),
                                    kind: PermissionOptionKind::AllowOnce,
                                    description: Some("Approve this single invocation.".to_owned()),
                                },
                                PermissionOption {
                                    option_id: "allow_session".to_owned(),
                                    label: "Allow for session".to_owned(),
                                    kind: PermissionOptionKind::AllowAlways,
                                    description: Some("Approve for the active session.".to_owned()),
                                },
                                PermissionOption {
                                    option_id: "allow_always".to_owned(),
                                    label: "Always allow".to_owned(),
                                    kind: PermissionOptionKind::AllowAlways,
                                    description: Some("Persist approval rule.".to_owned()),
                                },
                                PermissionOption {
                                    option_id: "reject_once".to_owned(),
                                    label: "Deny".to_owned(),
                                    kind: PermissionOptionKind::RejectOnce,
                                    description: Some("Reject this tool call.".to_owned()),
                                },
                            ],
                            is_question: false,
                            questions: Vec::new(),
                        };
                        let (tx, rx) = oneshot::channel();
                        {
                            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(ref mut turn) = inner.active_turn {
                                turn.pending_permission = Some((req.clone(), tx));
                            }
                        }
                        self.emit(AgentStreamEvent::PermissionRequested { request: req });

                        tokio::select! {
                            _ = cancel.cancelled() => {
                                interrupted = true;
                            }
                            resp = rx => {
                                if let Ok(r) = resp {
                                    self.emit(AgentStreamEvent::TimelineItem {
                                        item: json!({
                                            "type": "assistant_message",
                                            "messageId": msg_id,
                                            "text": if r.cancelled {
                                                format!("Permission cancelled: {}", r.message.unwrap_or_default())
                                            } else {
                                                format!("Permission resolved with option: {}", r.option_id.unwrap_or_default())
                                            },
                                        }),
                                        turn_id: Some(turn_id.clone()),
                                        turn_trigger: false,
                                        client_message_id: None,
                                        identity: None,
                                    });
                                }
                            }
                        }
                    }
                }
            } else if lower.contains("[question]") {
                let perm_id = format!("quest_{}", Uuid::new_v4().simple());
                let req = PermissionRequest {
                    permission_id: perm_id.clone(),
                    agent_id: self.config.agent_id.clone(),
                    turn_id: Some(turn_id.clone()),
                    tool_name: "ask_user_question".to_owned(),
                    title: Some("Clarify implementation preference".to_owned()),
                    description: Some("Multi-step required + optional question card.".to_owned()),
                    input: json!({}),
                    options: Vec::new(),
                    is_question: true,
                    questions: vec![
                        QuestionPromptStep {
                            id: "step_target".to_owned(),
                            question: "Which target should we verify first?".to_owned(),
                            required: true,
                            multi_select: false,
                            options: vec![
                                QuestionOption {
                                    label: "Windows".to_owned(),
                                    description: Some("Desktop host".to_owned()),
                                },
                                QuestionOption {
                                    label: "Web".to_owned(),
                                    description: Some("WASM browser bundle".to_owned()),
                                },
                            ],
                        },
                        QuestionPromptStep {
                            id: "step_notes".to_owned(),
                            question: "Any optional notes?".to_owned(),
                            required: false,
                            multi_select: false,
                            options: vec![QuestionOption {
                                label: "Skip".to_owned(),
                                description: None,
                            }],
                        },
                    ],
                };
                let (tx, rx) = oneshot::channel();
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ref mut turn) = inner.active_turn {
                        turn.pending_permission = Some((req.clone(), tx));
                    }
                }
                self.emit(AgentStreamEvent::PermissionRequested { request: req });

                tokio::select! {
                    _ = cancel.cancelled() => {
                        interrupted = true;
                    }
                    resp = rx => {
                        if let Ok(r) = resp {
                            let summary = if r.cancelled {
                                "Question cancelled.".to_owned()
                            } else {
                                format!("Question answered: {} step(s).", r.answers.len())
                            };
                            self.emit(AgentStreamEvent::TimelineItem {
                                item: json!({
                                    "type": "assistant_message",
                                    "messageId": msg_id,
                                    "text": summary,
                                }),
                                turn_id: Some(turn_id.clone()),
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                }
            } else if lower.contains("[mid-run-tool]") {
                let call_id = format!("midrun_{turn_id}");
                self.emit(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "tool_call",
                        "callId": call_id,
                        "name": "shell",
                        "title": "Long-running build",
                        "status": "running",
                        "detail": ToolCallDetail::Shell {
                            command: "cargo test --workspace".to_owned(),
                            output: None,
                            exit_code: None,
                        },
                    }),
                    turn_id: Some(turn_id.clone()),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(call_id.clone()),
                });
                cancel.cancelled().await;
                interrupted = true;
            } else if lower.contains("[steer]") || lower.contains("[hold]") {
                self.emit(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "reasoning",
                        "text": "Thinking through the request while open for steer or interrupt...",
                    }),
                    turn_id: Some(turn_id.clone()),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
                tokio::select! {
                    _ = cancel.cancelled() => {
                        interrupted = true;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
            } else if current_model == "bursty-stream" || lower.contains("[bursty]") {
                self.emit_bursty_lines(&turn_id, &msg_id);
            } else {
                self.emit_standard_markdown(&turn_id, &msg_id);
            }

            // Finish turn and extract any unread steer texts if interrupted.
            let retracted_steer_texts = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let retracted = if let Some(turn) = inner.active_turn.take() {
                    if interrupted {
                        turn.unread_steer_texts
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                if !inner.closed {
                    inner.status = AgentStatus::Idle;
                }
                retracted
            };
            turn_guard.completed = true;

            self.emit(AgentStreamEvent::UsageUpdated {
                input_tokens: 120,
                output_tokens: 64,
            });
            self.emit(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: retracted_steer_texts.clone(),
                error: None,
            });
            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Idle,
            });

            Ok(AgentRunResult {
                turn_id,
                status: AgentStatus::Idle,
                interrupted,
                retracted_steer_texts,
                error: None,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let (turn_id, denied_perm, wake) = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.remaining_steer_failures > 0 {
                    inner.remaining_steer_failures -= 1;
                    return SteerResult::Failed {
                        reason: "Injected mock steer failure".to_owned(),
                    };
                }
                let Some(ref mut active) = inner.active_turn else {
                    return SteerResult::Unavailable {
                        reason: "No active turn to steer".to_owned(),
                    };
                };
                if let Some(ref expected) = options.expected_turn_id
                    && active.turn_id != *expected
                {
                    return SteerResult::Unavailable {
                        reason: format!(
                            "Active turn '{}' does not match expected '{expected}'",
                            active.turn_id
                        ),
                    };
                }
                // Permission-blocked steer flow: auto-deny the blocking permission first, then inject.
                let denied_perm = active.pending_permission.take();
                active.unread_steer_texts.push(prompt.text.clone());
                let wake = Arc::clone(&active.steer_wake);
                (active.turn_id.clone(), denied_perm, wake)
            };

            let mut denied_blocking_permission = false;
            if let Some((req, tx)) = denied_perm {
                denied_blocking_permission = true;
                let _ = tx.send(PermissionResponse {
                    permission_id: req.permission_id.clone(),
                    option_id: None,
                    cancelled: true,
                    message: Some("Auto-denied due to user steer".to_owned()),
                    answers: Vec::new(),
                });
                self.emit(AgentStreamEvent::PermissionResolved {
                    permission_id: req.permission_id,
                    option_id: None,
                    cancelled: true,
                    auto_denied_for_steer: true,
                    message: Some("Auto-denied due to user steer".to_owned()),
                });
            }

            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "clientMessageId": options.client_message_id.or(prompt.client_message_id),
                    "steered": true,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: false,
                client_message_id: None,
                identity: None,
            });
            wake.notify_waiters();

            SteerResult::Accepted {
                turn_id,
                denied_blocking_permission,
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let (cancel, retracted, perm) = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let res = if let Some(active) = inner.active_turn.take() {
                    let retracted = active.unread_steer_texts;
                    let perm = active.pending_permission;
                    (Some(active.cancel), retracted, perm)
                } else {
                    (None, Vec::new(), None)
                };
                if !inner.closed && inner.status == AgentStatus::Running {
                    inner.status = AgentStatus::Idle;
                }
                res
            };
            if let Some((req, tx)) = perm {
                let _ = tx.send(PermissionResponse {
                    permission_id: req.permission_id.clone(),
                    option_id: None,
                    cancelled: true,
                    message: Some("Interrupted".to_owned()),
                    answers: Vec::new(),
                });
                self.emit(AgentStreamEvent::PermissionResolved {
                    permission_id: req.permission_id,
                    option_id: None,
                    cancelled: true,
                    auto_denied_for_steer: false,
                    message: Some("Interrupted".to_owned()),
                });
            }
            if let Some(tok) = cancel {
                tok.cancel();
            }
            retracted
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let pending = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let Some(ref mut active) = inner.active_turn else {
                    return Err(AgentProviderError::PermissionNotFound(
                        response.permission_id,
                    ));
                };
                match active.pending_permission.take() {
                    Some((req, tx)) if req.permission_id == response.permission_id => {
                        Some((req, tx))
                    }
                    other => {
                        active.pending_permission = other;
                        None
                    }
                }
            };
            let Some((_req, tx)) = pending else {
                return Err(AgentProviderError::PermissionNotFound(
                    response.permission_id,
                ));
            };
            let pid = response.permission_id.clone();
            let opt = response.option_id.clone();
            let cancelled = response.cancelled;
            let msg = response.message.clone();
            let _ = tx.send(response);
            self.emit(AgentStreamEvent::PermissionResolved {
                permission_id: pid,
                option_id: opt,
                cancelled,
                auto_denied_for_steer: false,
                message: msg,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.options.extend(options);
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.model = model;
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.mode = mode;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.thinking = thinking;
            Ok(())
        })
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
            provider: MOCK_PROVIDER_ID.to_owned(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        !self.veto_stop_runtime.load(Ordering::Acquire)
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let cancel = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.closed = true;
                inner.status = AgentStatus::Closed;
                inner.active_turn.as_ref().map(|t| t.cancel.clone())
            };
            if let Some(tok) = cancel {
                tok.cancel();
            }
            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

// ── MockSlowProviderClient ───────────────────────────────────────────────────

/// Opt-in stalling provider (`LYREL_ENABLE_MOCK_SLOW=true` or `PASEO_ENABLE_MOCK_SLOW=true`,
/// or via [`MockSlowProviderClient::enabled`]).
///
/// `fetch_catalog()` stalls until aborted so snapshot timeouts/cancellation are deterministic.
pub struct MockSlowProviderClient {
    force_enabled: bool,
}

impl Default for MockSlowProviderClient {
    fn default() -> Self {
        Self::from_env()
    }
}

impl MockSlowProviderClient {
    /// Checks `LYREL_ENABLE_MOCK_SLOW` / `PASEO_ENABLE_MOCK_SLOW` environment variables.
    pub fn from_env() -> Self {
        Self {
            force_enabled: false,
        }
    }

    /// Explicit test constructor that enables `mock-slow` without mutating process env vars.
    pub fn enabled() -> Self {
        Self {
            force_enabled: true,
        }
    }

    fn env_enabled() -> bool {
        std::env::var("LYREL_ENABLE_MOCK_SLOW")
            .ok()
            .is_some_and(|v| v == "true")
            || std::env::var("PASEO_ENABLE_MOCK_SLOW")
                .ok()
                .is_some_and(|v| v == "true")
    }
}

impl ProviderClient for MockSlowProviderClient {
    fn provider_id(&self) -> &str {
        MOCK_SLOW_PROVIDER_ID
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        AgentCapabilityFlags::default()
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let enabled = self.force_enabled || Self::env_enabled();
        Box::pin(async move { enabled })
    }

    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        Box::pin(async move {
            cancel.cancelled().await;
            Err(AgentProviderError::Cancelled)
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        Box::pin(async {
            "Mock slow provider: dev-only. fetchCatalog() stalls until cancelled.".to_owned()
        })
    }

    fn create_session(
        &self,
        _config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async {
            Err(AgentProviderError::Unsupported {
                provider: MOCK_SLOW_PROVIDER_ID.to_owned(),
                message: "Mock slow provider is dev-only; sessions are not supported.".to_owned(),
            })
        })
    }

    fn resume_session(
        &self,
        _handle: AgentPersistenceHandle,
        _config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async {
            Err(AgentProviderError::Unsupported {
                provider: MOCK_SLOW_PROVIDER_ID.to_owned(),
                message: "Mock slow provider is dev-only; sessions are not supported.".to_owned(),
            })
        })
    }
}

/// Convenience helper returning a mock provider map containing `mock` (and `mock-slow` if enabled).
pub fn default_mock_providers(include_mock_slow: bool) -> Vec<Arc<dyn ProviderClient>> {
    let mut providers: Vec<Arc<dyn ProviderClient>> = vec![Arc::new(MockProviderClient::new())];
    if include_mock_slow || MockSlowProviderClient::env_enabled() {
        providers.push(Arc::new(MockSlowProviderClient::enabled()));
    }
    providers
}

/// Placeholder helper preventing unused warnings for `HashMap` in future extensions.
#[allow(dead_code)]
fn _unused_check(_: &HashMap<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::ONE_PIXEL_PNG_DATA_URL;
    use base64::Engine as _;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(bytes: &[u8]) -> u32 {
        const MOD: u32 = 65521;
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in bytes {
            s1 = (s1 + u32::from(b)) % MOD;
            s2 = (s2 + s1) % MOD;
        }
        (s2 << 16) | s1
    }

    #[test]
    fn one_pixel_png_data_url_has_valid_png_chunks_and_adler32() {
        let b64 = ONE_PIXEL_PNG_DATA_URL
            .strip_prefix("data:image/png;base64,")
            .expect("must have png data URL prefix");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("valid base64");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let mut pos = 8;
        let mut chunks = Vec::new();
        while pos < bytes.len() {
            let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
            let tag = &bytes[pos + 4..pos + 8];
            let data = &bytes[pos + 8..pos + 8 + len];
            let expected_crc =
                u32::from_be_bytes(bytes[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            assert_eq!(crc32(&bytes[pos + 4..pos + 8 + len]), expected_crc);
            chunks.push((tag.to_vec(), data.to_vec()));
            pos += 12 + len;
        }
        assert_eq!(pos, bytes.len());
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].0, b"IHDR");
        assert_eq!(
            chunks[0].1,
            [0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0],
            "expected 1x1 8-bit RGBA IHDR"
        );
        assert_eq!(chunks[1].0, b"IDAT");
        assert_eq!(chunks[2].0, b"IEND");
        assert!(chunks[2].1.is_empty());

        // Verify the uncompressed 1x1 RGBA opaque white pixel ([0, 255, 255, 255, 255]) Adler32
        // matches the zlib trailer in the IDAT stream.
        let idat = &chunks[1].1;
        assert!(idat.len() >= 6);
        let trailer = u32::from_be_bytes(idat[idat.len() - 4..].try_into().unwrap());
        assert_eq!(trailer, adler32(&[0, 255, 255, 255, 255]));
    }
}

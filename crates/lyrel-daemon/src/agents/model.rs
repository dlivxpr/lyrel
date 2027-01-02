//! Core **Agent session** and **Provider** data models, lifecycle state machine,
//! centralized `ToolPolicy`, option normalization, and manager DTOs/errors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::agent_queue::{QueueError, QueuedMessage};
use crate::agent_timeline::{TimelineError, TimelineRetirement};
use crate::database::DatabaseError;
use crate::plugins::hooks::PluginHookError;
use uuid::Uuid;

/// Normalized timeline item ready to append during native session history import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedTimelineEntry {
    pub item: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub turn_trigger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

/// Reduced native session history returned by `ProviderClient::import_session_history`
/// or `ProviderClient::reduce_initial_replay_items`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSessionHistory {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ImportedTimelineEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Agent session lifecycle state: `initializing -> idle <-> running -> error | closed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// Runtime session is starting or resuming.
    Initializing,
    /// Runtime session is ready and not currently executing a turn.
    Idle,
    /// Runtime session is actively executing a turn.
    Running,
    /// Runtime session encountered a fatal or turn error.
    Error,
    /// Runtime session has been closed.
    Closed,
}

impl AgentStatus {
    /// Returns the wire string representation used by `agents.last_status` and events.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initializing => "initializing",
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Error => "error",
            Self::Closed => "closed",
        }
    }

    /// Validates legal lifecycle transitions: `initializing -> idle <-> running -> error | closed`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        if matches!(next, Self::Closed) {
            return true;
        }
        matches!(
            (self, next),
            (Self::Initializing, Self::Initializing)
                | (Self::Initializing, Self::Idle)
                | (Self::Initializing, Self::Error)
                | (Self::Idle, Self::Idle)
                | (Self::Idle, Self::Running)
                | (Self::Idle, Self::Error)
                | (Self::Running, Self::Running)
                | (Self::Running, Self::Idle)
                | (Self::Running, Self::Error)
                | (Self::Error, Self::Idle)
                | (Self::Error, Self::Running)
                | (Self::Error, Self::Error)
        )
    }
}

/// Capabilities reported by a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilityFlags {
    pub supports_streaming: bool,
    pub supports_session_persistence: bool,
    pub supports_session_listing: bool,
    pub supports_dynamic_modes: bool,
    pub supports_mcp_servers: bool,
    pub supports_reasoning_stream: bool,
    pub supports_tool_invocations: bool,
    pub supports_rewind_conversation: bool,
    pub supports_rewind_files: bool,
    pub supports_rewind_both: bool,
    #[serde(default)]
    pub supports_steer: bool,
    /// True when the provider exposes per-task stop controls so stopping the main turn never kills
    /// detached background subagents (e.g. Claude Code).
    #[serde(default)]
    pub per_task_stop_affordance: bool,
    /// True when the provider supports single-valued `launchWrap` (`session.launch_wrap`).
    #[serde(default)]
    pub supports_launch_wrap: bool,
}

/// Thinking/effort level option on a model definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentThinkingOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
}

/// Provider model descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelDefinition {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_selectable: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_options: Vec<AgentThinkingOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_thinking_option_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Value>,
}

/// Provider mode descriptor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModeDefinition {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_unattended: Option<bool>,
}

/// Native session descriptor returned by [`ProviderClient::list_importable_sessions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportableProviderSession {
    pub provider_handle_id: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_preview: Option<String>,
    pub last_activity_at: String,
}

/// Normalizes Paseo provider ID aliases (`"traecli"` -> `"trae"`, `"muse"` -> `"muse-code"`)
/// to canonical Lyrel provider IDs.
pub fn normalize_provider_id(id: &str) -> &str {
    match id.trim() {
        "traecli" => "trae",
        "muse" => "muse-code",
        _ => id.trim(),
    }
}

/// Slash command descriptor advertised by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSlashCommand {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub kind: String,
}

/// Selectable choice for a provider-native `"select"` control descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderControlOption {
    pub value: String,
    pub label: String,
}

/// Provider-native composer control descriptor (e.g. OMP `"fast_mode"` toggle).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderControlDefinition {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub control_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<ProviderControlOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_trigger: Option<String>,
}

/// Catalog payload returned by `ProviderClient::fetch_catalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalog {
    pub provider: String,
    pub available: bool,
    pub capabilities: AgentCapabilityFlags,
    pub models: Vec<AgentModelDefinition>,
    pub modes: Vec<AgentModeDefinition>,
    pub slash_commands: Vec<AgentSlashCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<ProviderControlDefinition>,
}

/// Provider session persistence handle stored in `agent_provider_sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPersistenceHandle {
    pub provider: String,
    pub session_id: String,
    pub is_session_id: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Value>,
}

/// Fallback behavior for tool calls not listed in [`ToolPolicy::preapproved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnmatchedToolPolicy {
    /// Prompt the user for an explicit approval decision.
    Ask,
    /// Immediately deny with [`ToolPolicy::deny_message`].
    Deny,
    /// Automatically approve unmatched tool calls.
    Allow,
}

/// Centralized tool approval policy enforcing deny-reason and subagent-inheritance invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPolicy {
    /// Exact tool names or prefixes allowed without prompting (NEVER inherited by subagents).
    #[serde(default)]
    pub preapproved: Vec<String>,
    /// Policy applied when a tool call is not in `preapproved`.
    pub unmatched: UnmatchedToolPolicy,
    /// Required non-empty message returned when `unmatched == UnmatchedToolPolicy::Deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny_message: Option<String>,
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self {
            preapproved: Vec::new(),
            unmatched: UnmatchedToolPolicy::Ask,
            deny_message: None,
        }
    }
}

/// Outcome of evaluating a [`ToolPolicy`] for a specific tool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolPolicyDecision {
    Allow,
    Ask,
    Deny { message: String },
}

/// Error returned when a [`ToolPolicy`] violates required invariants.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ToolPolicyError {
    /// `unmatched: "deny"` requires a non-empty, non-whitespace `denyMessage`.
    #[error("ToolPolicy with unmatched='deny' must specify a non-empty denyMessage")]
    MissingDenyMessage,
}

impl ToolPolicyError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::MissingDenyMessage => "invalid_tool_policy",
        }
    }
}

impl ToolPolicy {
    /// Validates policy invariants (`unmatched: "deny"` requires a non-empty `deny_message`).
    pub fn validate(&self) -> Result<(), ToolPolicyError> {
        if self.unmatched == UnmatchedToolPolicy::Deny {
            let valid = self
                .deny_message
                .as_deref()
                .is_some_and(|m| !m.trim().is_empty());
            if !valid {
                return Err(ToolPolicyError::MissingDenyMessage);
            }
        }
        Ok(())
    }

    /// Evaluates whether `tool_name` is preapproved, requires approval, or is denied.
    pub fn evaluate(&self, tool_name: &str) -> Result<ToolPolicyDecision, ToolPolicyError> {
        self.validate()?;
        if self.preapproved.iter().any(|p| p == tool_name) {
            return Ok(ToolPolicyDecision::Allow);
        }
        match self.unmatched {
            UnmatchedToolPolicy::Allow => Ok(ToolPolicyDecision::Allow),
            UnmatchedToolPolicy::Ask => Ok(ToolPolicyDecision::Ask),
            UnmatchedToolPolicy::Deny => Ok(ToolPolicyDecision::Deny {
                message: self
                    .deny_message
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned(),
            }),
        }
    }

    /// Derives the tool policy inherited by a spawned subagent:
    /// - NEVER inherits `preapproved` entries.
    /// - If parent has `unmatched: "deny"`, child inherits `unmatched: "deny"` with the same
    ///   non-empty `deny_message`.
    /// - Otherwise child defaults to `unmatched: "deny"` with a safe non-empty message if
    ///   parent is non-interactive, or keeps `Ask` when parent allows interactive prompts.
    pub fn derive_for_subagent(&self) -> Result<Self, ToolPolicyError> {
        self.validate()?;
        let (unmatched, deny_message) = match self.unmatched {
            UnmatchedToolPolicy::Deny => (
                UnmatchedToolPolicy::Deny,
                self.deny_message.as_deref().map(|s| s.trim().to_owned()),
            ),
            UnmatchedToolPolicy::Ask | UnmatchedToolPolicy::Allow => (
                UnmatchedToolPolicy::Deny,
                Some("Subagent tool execution denied by default policy.".to_owned()),
            ),
        };
        let derived = Self {
            preapproved: Vec::new(),
            unmatched,
            deny_message,
        };
        derived.validate()?;
        Ok(derived)
    }
}

/// Ordered kind of a permission approval option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionOptionKind {
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }
}

/// One ordered option presented in a permission approval card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub label: String,
    pub kind: PermissionOptionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Pending permission request emitted by an agent session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub permission_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub input: Value,
    /// Ordered approval options. Multiple `allow`-kind options MUST NOT auto-approve.
    pub options: Vec<PermissionOption>,
    /// True when this permission card represents a multi-step user question prompt.
    #[serde(default)]
    pub is_question: bool,
    /// Optional structured question steps when `is_question == true`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<QuestionPromptStep>,
}

/// User response to a permission request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionResponse {
    pub permission_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Structured answers when replying to a question prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<QuestionAnswer>,
}

/// One selectable option inside a question card step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One step inside a multi-step question card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionPromptStep {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuestionOption>,
}

/// One answered (or skipped) step in a question response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswer {
    pub id: String,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

/// Normalized `ToolCallDetail` kinds used for consecutive disclosure grouping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolCallDetail {
    Read {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    Write {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    Edit {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
    },
    Shell {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    Search {
        query: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        matches: Vec<String>,
    },
    Fetch {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
    },
    Subagent {
        subagent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Generic {
        #[serde(default)]
        data: Value,
    },
}

/// Structured Tasks track item emitted during a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskTrackItem {
    pub id: String,
    pub title: String,
    /// `"pending"`, `"in_progress"`, `"completed"`, `"failed"`, or `"cancelled"`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Prompt input sent to an agent session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPromptInput {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Value>,
}

/// Options controlling an active-turn steer injection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
}

/// Result of attempting to steer an active turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SteerResult {
    /// Prompt was accepted into the active turn.
    #[serde(rename_all = "camelCase")]
    Accepted {
        turn_id: String,
        #[serde(default)]
        denied_blocking_permission: bool,
    },
    /// Active turn no longer matches or provider cannot steer right now.
    Unavailable { reason: String },
    /// Steering failed due to an error.
    Failed { reason: String },
}

/// Scope of a rewind operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindScope {
    Conversation,
    Files,
    Both,
}

/// Outcome of `AgentSession::rewind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RewindResult {
    #[serde(rename_all = "camelCase")]
    AtTarget {
        target_seq: u64,
        scope: RewindScope,
    },
    NotApplied {
        reason: String,
    },
}

/// Result of calling `AgentSession::send_prompt` / turn completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunResult {
    pub turn_id: String,
    pub status: AgentStatus,
    pub interrupted: bool,
    /// Unread steer messages retracted on interrupt for composer refill.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retracted_steer_texts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of handling an out-of-band slash command (e.g. `/mock handled-command`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutOfBandCommandResult {
    pub command: String,
    pub message: String,
}

/// Events emitted by an [`AgentSession`] via broadcast channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    StatusChanged {
        status: AgentStatus,
    },
    TurnStarted {
        turn_id: String,
    },
    TurnCompleted {
        turn_id: String,
        interrupted: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        retracted_steer_texts: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    TimelineItem {
        item: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default)]
        turn_trigger: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity: Option<String>,
    },
    SubagentTimelineItem {
        subagent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        item: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default)]
        retired: bool,
    },
    PermissionRequested {
        request: PermissionRequest,
    },
    PermissionResolved {
        permission_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option_id: Option<String>,
        cancelled: bool,
        auto_denied_for_steer: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    TasksUpdated {
        items: Vec<TaskTrackItem>,
    },
    OutOfBandHandled {
        command: String,
        message: String,
    },
    HeartbeatTriggered {
        heartbeat_id: String,
        prompt: String,
    },
    UsageUpdated {
        input_tokens: u64,
        output_tokens: u64,
    },
    ModelChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
}

/// Catalog refresh scheduling policy declared by a [`ProviderClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogRefreshPolicy {
    /// Staggered background timer refresh (default for Direct providers, `30min`, `force: false`).
    #[default]
    Background,
    /// Skip background polling; rely on cross-restart disk cache and explicit/on-demand refresh
    /// (default for ACP providers).
    OnDemand,
}

/// Optional executable wrapper applied when spawning a provider process (`shell: false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchWrap {
    /// Wrapper executable path or command name.
    pub program: String,
    /// Leading arguments prepended before the provider command and its arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Extra environment variables injected when invoking the wrapped process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl LaunchWrap {
    /// Wraps `(command, args, env)` without invoking any shell.
    pub fn wrap(
        &self,
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> (String, Vec<String>, BTreeMap<String, String>) {
        let mut wrapped_args = Vec::with_capacity(self.args.len() + 1 + args.len());
        wrapped_args.extend(self.args.iter().cloned());
        wrapped_args.push(command.to_owned());
        wrapped_args.extend(args.iter().cloned());
        let mut wrapped_env = env.clone();
        wrapped_env.extend(self.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        (self.program.clone(), wrapped_args, wrapped_env)
    }
}

/// Metadata-only (`stat`) fingerprint of a provider executable.
///
/// MUST NEVER spawn any child process to compute or validate staleness.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryFingerprint {
    /// Resolved executable path observed via `stat`.
    pub path: String,
    /// File size in bytes.
    pub size: u64,
    /// Modification timestamp in milliseconds since Unix epoch.
    pub mtime_ms: i64,
    /// Platform-specific creation/change timestamp in milliseconds when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctime_ms: Option<i64>,
}

/// Computes a [`BinaryFingerprint`] strictly via filesystem `stat` (`std::fs::metadata`).
///
/// Returns `None` if `path` does not exist or is not a regular file. Never spawns processes.
pub fn stat_binary_fingerprint(path: &Path) -> Option<BinaryFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let ctime_ms = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    Some(BinaryFingerprint {
        path: path.to_string_lossy().into_owned(),
        size: meta.len(),
        mtime_ms,
        ctime_ms,
    })
}

/// Returns `true` when running under hermetic test isolation (`LYREL_TEST_ISOLATED=1`).
pub fn is_isolated_test_mode() -> bool {
    std::env::var("LYREL_TEST_ISOLATED").as_deref() == Ok("1")
}

/// Resolves an executable strictly via filesystem `stat` checks along `PATH` (and `PATHEXT` on
/// Windows). Never spawns `which`, `where`, or any shell command.
pub fn resolve_binary_on_path(binary: &str) -> Option<PathBuf> {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.components().count() > 1 || direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    if is_isolated_test_mode() {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let pathext_var = std::env::var_os("PATHEXT")
        .unwrap_or_else(|| std::ffi::OsString::from(".COM;.EXE;.BAT;.CMD"));
    #[cfg(not(windows))]
    let pathext_var = std::ffi::OsString::new();

    let index = get_or_build_path_index(&path_var, &pathext_var);
    index.resolve(trimmed)
}

const PATH_LOOKUP_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

struct PathLookupIndex {
    built_at: std::time::Instant,
    path_var: std::ffi::OsString,
    pathext_var: std::ffi::OsString,
    #[cfg(windows)]
    exts: Vec<String>,
    #[cfg(windows)]
    dirs: Vec<std::collections::HashMap<String, PathBuf>>,
    #[cfg(not(windows))]
    dirs: Vec<std::collections::HashMap<std::ffi::OsString, PathBuf>>,
}

impl PathLookupIndex {
    fn build(path_var: std::ffi::OsString, pathext_var: std::ffi::OsString) -> Self {
        #[cfg(windows)]
        let exts: Vec<String> = pathext_var
            .to_string_lossy()
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();

        let mut seen_dirs = std::collections::HashSet::new();
        let mut dirs = Vec::new();
        for dir in std::env::split_paths(&path_var) {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries = std::collections::HashMap::new();
            for entry in rd.flatten() {
                // `file_type()` uses `WIN32_FIND_DATA` on Windows without an extra `CreateFileW`.
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    continue;
                }
                #[cfg(windows)]
                {
                    let key = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    entries.entry(key).or_insert_with(|| entry.path());
                }
                #[cfg(not(windows))]
                {
                    entries
                        .entry(entry.file_name())
                        .or_insert_with(|| entry.path());
                }
            }
            if !entries.is_empty() {
                dirs.push(entries);
            }
        }

        Self {
            built_at: std::time::Instant::now(),
            path_var,
            pathext_var,
            #[cfg(windows)]
            exts,
            dirs,
        }
    }

    fn resolve(&self, trimmed: &str) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let lower = trimmed.to_ascii_lowercase();
            let has_ext = Path::new(trimmed).extension().is_some();
            for entries in &self.dirs {
                if let Some(p) = entries.get(&lower)
                    && p.is_file()
                {
                    return Some(p.clone());
                }
                if !has_ext {
                    for ext in &self.exts {
                        let key = format!("{lower}{ext}");
                        if let Some(p) = entries.get(&key)
                            && p.is_file()
                        {
                            return Some(p.clone());
                        }
                    }
                }
            }
            None
        }
        #[cfg(not(windows))]
        {
            let key = std::ffi::OsStr::new(trimmed);
            for entries in &self.dirs {
                if let Some(p) = entries.get(key)
                    && p.is_file()
                {
                    return Some(p.clone());
                }
            }
            None
        }
    }
}

fn get_or_build_path_index(
    path_var: &std::ffi::OsStr,
    pathext_var: &std::ffi::OsStr,
) -> Arc<PathLookupIndex> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Arc<PathLookupIndex>>>> =
        std::sync::OnceLock::new();
    let lock = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if let Some(existing) = guard.as_ref()
        && existing.path_var.as_os_str() == path_var
        && existing.pathext_var.as_os_str() == pathext_var
        && now.saturating_duration_since(existing.built_at) < PATH_LOOKUP_CACHE_TTL
    {
        return Arc::clone(existing);
    }
    let fresh = Arc::new(PathLookupIndex::build(
        path_var.to_os_string(),
        pathext_var.to_os_string(),
    ));
    *guard = Some(Arc::clone(&fresh));
    fresh
}

/// Internal HTTP MCP endpoint descriptor injected only for providers that do NOT declare native
/// Lyrel tool support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSessionEndpoint {
    /// Loopback URL pointing at `/_internal/mcp/agents`.
    pub url: String,
    /// Per-agent cryptographically random bearer token.
    pub token: String,
}

/// CLI installation inspection result returned by [`ProviderInstallationHooks::inspect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstallationInfo {
    pub provider: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, Value>,
}

/// CLI update check result returned by [`ProviderInstallationHooks::check_for_updates`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUpdateCheckResult {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, Value>,
}

/// Streaming output chunk emitted during a provider CLI update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUpdateOutputChunk {
    /// `"stdout"` or `"stderr"`.
    pub stream: String,
    /// Chunk text (already capped to fit within the `64 KiB` rolling limit).
    pub text: String,
    /// Total bytes captured so far for this update run.
    pub bytes_total: usize,
    /// True once captured output exceeded the `64 KiB` cap.
    pub truncated: bool,
}

/// Final result returned by [`ProviderInstallationHooks::update`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUpdateOutcome {
    pub provider: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Accumulated output capped at `64 KiB`.
    pub output: String,
    pub truncated: bool,
    pub cancelled: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Structured contributions merged across `agent.open.before` plugin hooks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOpenPatch {
    /// Additional environment variables merged in plugin-ID order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Additional tool descriptors appended in plugin-ID order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Value>,
    /// Additional MCP server descriptors merged by server name in plugin-ID order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: BTreeMap<String, Value>,
    /// Additional system prompt text joined in plugin-ID order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub append_system_prompt: Option<String>,
}

/// Configuration used when creating or resuming a provider session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionConfig {
    pub agent_id: String,
    pub provider: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_options: BTreeMap<String, Value>,
    #[serde(default)]
    pub tool_policy: ToolPolicy,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub internal: bool,
    /// Optional executable launch wrapper (`shell: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_wrap: Option<LaunchWrap>,
    /// Optional isolated credentials directory owned by a provider instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_dir: Option<String>,
    /// Per-provider custom environment variables injected into the agent process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_env: BTreeMap<String, String>,
    /// Per-provider custom CLI arguments appended to the agent invocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_args: Vec<String>,
    /// Per-agent HTTP MCP bridge endpoint; omitted for providers with native Lyrel tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_endpoint: Option<McpSessionEndpoint>,
    /// Merged `agent.open.before` plugin hook contributions, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_patch: Option<AgentOpenPatch>,
}

/// Provider/session errors with stable machine-readable error codes.
#[derive(Debug, Error)]
pub enum AgentProviderError {
    #[error("Provider '{0}' is not available")]
    Unavailable(String),
    #[error("Provider '{provider}' does not support sessions: {message}")]
    Unsupported { provider: String, message: String },
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Malformed legacy option: {0}")]
    MalformedLegacyOption(String),
    #[error("Invalid tool policy: {0}")]
    InvalidToolPolicy(#[from] ToolPolicyError),
    #[error("Permission request '{0}' not found")]
    PermissionNotFound(String),
    #[error("Rewind not applied: {0}")]
    RewindNotApplied(String),
    #[error("{code}: {message}")]
    Other { code: &'static str, message: String },
}

impl AgentProviderError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => "provider_unavailable",
            Self::Unsupported { .. } => "provider_unsupported",
            Self::Cancelled => "cancelled",
            Self::MalformedLegacyOption(_) => "malformed_legacy_option",
            Self::InvalidToolPolicy(err) => err.code(),
            Self::PermissionNotFound(_) => "permission_not_found",
            Self::RewindNotApplied(_) => "rewind_not_applied",
            Self::Other { code, .. } => code,
        }
    }
}

/// Converts legacy provider options into canonical options (matching Paseo `v0.22.4`).
///
/// Specifically, for `provider == "codex"`, normalizes `fast_mode`:
/// - `true`  -> `service_tier: "fast"`
/// - `false` -> `service_tier: "default"`
/// - `null`  -> `service_tier: null`
/// - omitted when `service_tier` is already present (explicit `service_tier` wins).
/// - non-boolean / non-null returns `AgentProviderError::MalformedLegacyOption`.
pub fn convert_legacy_options(
    provider: &str,
    options: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>, AgentProviderError> {
    if provider != "codex" || !options.contains_key("fast_mode") {
        return Ok(options.clone());
    }
    let mut out = options.clone();
    let legacy = out.remove("fast_mode");
    match legacy {
        None | Some(Value::Null) => {
            if !out.contains_key("service_tier") {
                out.insert("service_tier".to_owned(), Value::Null);
            }
            Ok(out)
        }
        Some(Value::Bool(b)) => {
            if !out.contains_key("service_tier") {
                let tier = if b { "fast" } else { "default" };
                out.insert("service_tier".to_owned(), Value::String(tier.to_owned()));
            }
            Ok(out)
        }
        Some(_) => Err(AgentProviderError::MalformedLegacyOption(
            "Codex fast_mode must be true, false or null".to_owned(),
        )),
    }
}

/// Default `resumeOnStartup` setting (`false`).
pub const DEFAULT_RESUME_ON_STARTUP: bool = false;
/// Maximum concurrent session resumes during startup.
pub const RESUME_ON_STARTUP_CONCURRENCY: usize = 4;
/// Yield interval between startup resume batches (`30s`).
pub const RESUME_ON_STARTUP_YIELD: Duration = Duration::from_secs(30);
/// Default idle runtime reaper threshold (`1 hour`).
pub const IDLE_RUNTIME_REAPER_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Configuration options for [`AgentManager`].
#[derive(Debug, Clone)]
pub struct AgentManagerConfig {
    pub resume_on_startup: bool,
    pub resume_concurrency: usize,
    pub resume_yield: Duration,
    pub idle_reaper_timeout: Duration,
    pub owner_daemon_id: String,
    pub owner_execution_id: String,
}

impl Default for AgentManagerConfig {
    fn default() -> Self {
        Self {
            resume_on_startup: DEFAULT_RESUME_ON_STARTUP,
            resume_concurrency: RESUME_ON_STARTUP_CONCURRENCY,
            resume_yield: RESUME_ON_STARTUP_YIELD,
            idle_reaper_timeout: IDLE_RUNTIME_REAPER_TIMEOUT,
            owner_daemon_id: "local".to_owned(),
            owner_execution_id: Uuid::new_v4().to_string(),
        }
    }
}

/// Persisted agent record stored in the `agents` SQLite table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRecord {
    pub id: String,
    pub provider: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_options: BTreeMap<String, Value>,
    #[serde(default)]
    pub tool_policy: ToolPolicy,
    pub internal: bool,
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_boundary_seq: Option<u64>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_required: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskTrackItem>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_handoff: Option<String>,
}

/// Request parameters for creating a new agent session.
#[derive(Debug, Clone)]
pub struct CreateAgentInput {
    pub id: Option<String>,
    pub provider: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<String>,
    pub provider_options: BTreeMap<String, Value>,
    pub tool_policy: ToolPolicy,
    pub background: bool,
    pub internal: bool,
    pub parent_agent_id: Option<String>,
}

/// Request parameters for importing an existing external provider session.
#[derive(Debug, Clone)]
pub struct ImportAgentInput {
    pub id: Option<String>,
    pub provider: String,
    pub session_id: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<String>,
    pub labels: BTreeMap<String, String>,
}

/// Request parameters for forking an existing agent session.
#[derive(Debug, Clone)]
pub struct ForkAgentInput {
    pub source_agent_id: String,
    /// When `None` and `boundary_message_id` is `None`, performs a mid-run fork.
    pub boundary_seq: Option<u64>,
    pub boundary_epoch: Option<String>,
    pub boundary_message_id: Option<String>,
    pub title: Option<String>,
    pub background: bool,
}

/// Request parameters for switching an existing agent session to another provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchAgentProviderInput {
    pub to_provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode_id: Option<String>,
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    #[serde(default)]
    pub provider_options: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub interrupt_running: bool,
    #[serde(default)]
    pub clear_pending_permissions: bool,
}

/// Outcome of a compound `agent.provider.switch.request` that includes a prompt (`text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchProviderAndSendOutcome {
    Started {
        agent: Box<AgentRecord>,
        turn_id: String,
    },
    Queued {
        agent: Box<AgentRecord>,
        item: Box<QueuedMessage>,
    },
}

/// Bundled configuration patch applied in order (`model -> mode -> thinking -> options`)
/// via [`AgentManager::apply_agent_config`].
#[derive(Debug, Clone, Default)]
pub struct AgentConfigPatch {
    /// `None` = leave unchanged; `Some(None)` = clear model preference; `Some(Some(id))` = set model.
    pub model: Option<Option<String>>,
    /// `Some(mode_id)` = set mode.
    pub mode: Option<String>,
    /// `None` = leave unchanged; `Some(None)` = clear thinking; `Some(Some(id))` = set thinking.
    pub thinking: Option<Option<String>>,
    /// Provider-native option patch (`Value::Null` removes keys).
    pub options: Option<BTreeMap<String, Value>>,
    /// Optional expected current provider guard (`stale_provider_session` on mismatch).
    pub expected_provider: Option<String>,
}

/// Outcome of sending a message to an agent session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SendMessageOutcome {
    OutOfBand(OutOfBandCommandResult),
    Started { turn_id: String },
    Steered(SteerResult),
    Queued { item: Box<QueuedMessage> },
}

/// Outcome of interrupting/stopping an agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterruptOutcome {
    pub agent_id: String,
    pub queue_held: bool,
    pub retracted_steer_texts: Vec<String>,
}

/// Live events fanned out by [`AgentManager`] to WebSocket transport subscribers.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentManagerEvent {
    AgentUpdated {
        agent: Box<AgentRecord>,
    },
    AgentStatus {
        agent_id: String,
        status: AgentStatus,
    },
    AgentStream {
        agent_id: String,
        payload: Value,
    },
    PermissionRequested {
        agent_id: String,
        request: Box<PermissionRequest>,
    },
    PermissionResolved {
        agent_id: String,
        permission_id: String,
        option_id: Option<String>,
        cancelled: bool,
        auto_denied_for_steer: bool,
        message: Option<String>,
    },
    TimelineRewind {
        agent_id: String,
        retirement: TimelineRetirement,
        scope: RewindScope,
    },
    SubagentUpdated {
        agent_id: String,
        subagent_id: String,
        title: Option<String>,
        retired: bool,
    },
    QueueUpdated {
        agent_id: String,
        held: bool,
    },
}

/// Errors returned by [`AgentManager`].
#[derive(Debug, Error)]
pub enum AgentManagerError {
    #[error("Agent '{0}' not found")]
    NotFound(String),
    #[error(transparent)]
    Provider(#[from] AgentProviderError),
    #[error(transparent)]
    ToolPolicy(#[from] ToolPolicyError),
    #[error(transparent)]
    Timeline(#[from] TimelineError),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("Agent serialization error: {0}")]
    Serialization(String),
    #[error(transparent)]
    Hook(#[from] PluginHookError),
}

impl AgentManagerError {
    pub fn code(&self) -> &str {
        match self {
            Self::NotFound(_) => "agent_not_found",
            Self::Provider(e) => e.code(),
            Self::ToolPolicy(e) => e.code(),
            Self::Timeline(e) => e.code(),
            Self::Queue(e) => e.code(),
            Self::Database(_) => "agent_database_error",
            Self::Serialization(_) => "agent_serialization_error",
            Self::Hook(e) => e.code(),
        }
    }
}

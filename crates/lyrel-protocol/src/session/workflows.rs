//! Lyrel-owned `lyrel.workflow.*` extension Session RPC contracts (`8` inbound / `9` outbound).
//!
//! These tags are intentionally **excluded** from [`super::ALL_INBOUND_TAGS`] and
//! [`super::ALL_OUTBOUND_TAGS`] so exact Paseo `v0.22.4` parity (`288` / `322`) remains
//! unchanged. Every tag uses dotted `lyrel.` naming validated by
//! [`crate::extension_tags::validate_lyrel_extension_tag`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Lyrel extension inbound wire tags owned by [`WorkflowsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "lyrel.workflow.definitions.list.request",
    "lyrel.workflow.definition.save.request",
    "lyrel.workflow.yaml.validate.request",
    "lyrel.workflow.runs.list.request",
    "lyrel.workflow.runs.inspect.request",
    "lyrel.workflow.runs.trigger.request",
    "lyrel.workflow.runs.cancel.request",
    "lyrel.workflow.gate.resolve.request",
];

/// Lyrel extension outbound wire tags owned by [`WorkflowsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "lyrel.workflow.definitions.list.response",
    "lyrel.workflow.definition.save.response",
    "lyrel.workflow.yaml.validate.response",
    "lyrel.workflow.runs.list.response",
    "lyrel.workflow.runs.inspect.response",
    "lyrel.workflow.runs.trigger.response",
    "lyrel.workflow.runs.cancel.response",
    "lyrel.workflow.gate.resolve.response",
    "lyrel.workflow.run.update",
];

/// Severity level for a workflow YAML/IR diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDiagnosticSeverity {
    /// Blocking validation or compilation error.
    Error,
    /// Non-blocking warning.
    Warning,
}

/// Structured diagnostic returned by workflow YAML compilation or static validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDiagnostic {
    /// Error or warning severity.
    pub severity: WorkflowDiagnosticSeverity,
    /// Stable diagnostic code.
    pub code: String,
    /// Dot/index path inside the workflow document.
    pub path: String,
    /// Optional 1-indexed source line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Optional 1-indexed source column number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// Human-readable message describing the issue.
    pub message: String,
}

/// Origin of a registered workflow definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDefinitionSource {
    /// Loaded from `.lyrel/triggers/`.
    LyrelTriggers,
    /// Loaded via legacy fallback from `.paseo/triggers/`.
    PaseoTriggers,
    /// Registered directly in the daemon store.
    Daemon,
}

/// Subject conflict resolution policy declared by a workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowConflictPolicy {
    /// Signal the currently active run for the same subject key.
    Signal,
    /// Queue the new run behind the active run.
    Queue,
    /// Ignore duplicate trigger while an active run exists.
    Ignore,
    /// Cancel the previous active run and start the new one.
    CancelPrevious,
}

/// Lifecycle status of a durable workflow run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowRunStatus {
    /// Waiting behind another run for the same subject key.
    Queued,
    /// Actively executing a step.
    Running,
    /// Parked waiting on sleep, gate, integration, workflow output, or retry timer.
    Waiting,
    /// Explicitly paused.
    Paused,
    /// Reached terminal completion.
    Done,
    /// Terminated with failure.
    Failed,
    /// Cancelled before completion.
    Cancelled,
}

/// Lifecycle status of a human-in-the-loop workflow gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowGateStatus {
    /// Awaiting human decision.
    Open,
    /// Resolved with a chosen option.
    Resolved,
    /// Timed out before receiving a decision.
    Expired,
    /// Cancelled because the owning run ended.
    Cancelled,
}

/// Selectable option presented on an open workflow gate card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateChoice {
    /// Stable option identifier submitted on resolve.
    pub id: String,
    /// Human-readable button label.
    pub label: String,
}

/// Serializable summary of a workflow gate record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateSummary {
    /// Unique gate identifier.
    pub id: String,
    /// Owning workflow run identifier.
    pub run_id: String,
    /// Owning workflow definition identifier.
    pub workflow_id: String,
    /// Step identifier that opened the gate.
    pub step_id: String,
    /// Display title shown in the gate approval card.
    pub title: String,
    /// Optional supporting summary markdown/text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Optional recommended choice identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<String>,
    /// Available choices presented to the reviewer.
    pub choices: Vec<WorkflowGateChoice>,
    /// Current gate status.
    pub status: WorkflowGateStatus,
    /// Selected choice identifier once resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Optional reviewer note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Optional reviewer identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Epoch timestamp in milliseconds when the gate opened.
    pub opened_at_ms: u64,
    /// Optional epoch expiry timestamp in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// Optional epoch resolution timestamp in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at_ms: Option<u64>,
}

/// Summary of a discovered or registered workflow definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionSummary {
    /// Workflow definition identifier.
    pub id: String,
    /// Optional human-readable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Source from which this definition was loaded.
    pub source: WorkflowDefinitionSource,
    /// Optional relative or display path of the source YAML file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// Optional subject conflict policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_conflict: Option<WorkflowConflictPolicy>,
    /// Whether the definition passed static compilation and cycle-safety validation.
    pub valid: bool,
    /// Validation errors or warnings associated with the definition.
    #[serde(default)]
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

/// Summary of a single step execution attempt inside a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepAttemptSummary {
    /// Unique attempt identifier.
    pub id: String,
    /// Step identifier within the workflow definition.
    pub step_id: String,
    /// 1-indexed attempt number for this step.
    pub attempt: u32,
    /// Attempt lifecycle status string.
    pub status: String,
    /// Business outcome emitted by the step, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Engine-level result (e.g. `"timed_out"`, `"skipped"`, `"max_loops_exceeded"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_result: Option<String>,
    /// Error message when the attempt failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Epoch start timestamp in milliseconds.
    pub started_at_ms: u64,
    /// Optional epoch end timestamp in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
}

/// Summary of a durable workflow run and its open gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunSummary {
    /// Unique run identifier.
    pub id: String,
    /// Owning workflow definition identifier.
    pub workflow_id: String,
    /// Current run lifecycle status.
    pub status: WorkflowRunStatus,
    /// Current workflow state identifier.
    pub current_state: String,
    /// Optional subject deduplication/conflict key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_key: Option<String>,
    /// Optional terminal reason when finished/failed/cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_reason: Option<String>,
    /// Recorded step attempts.
    #[serde(default)]
    pub attempts: Vec<WorkflowStepAttemptSummary>,
    /// Currently open or relevant gates associated with the run.
    #[serde(default)]
    pub open_gates: Vec<WorkflowGateSummary>,
    /// Epoch creation timestamp in milliseconds.
    pub created_at_ms: u64,
    /// Epoch last-update timestamp in milliseconds.
    pub updated_at_ms: u64,
}

/// Request payload for `lyrel.workflow.definitions.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional project root path to include triggers from `.lyrel/triggers/` or `.paseo/triggers/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
}

/// Request payload for `lyrel.workflow.yaml.validate.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowYamlValidateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Raw YAML workflow definition text.
    pub yaml: String,
    /// Optional display source path used in diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

/// Request payload for `lyrel.workflow.runs.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional workflow definition identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    /// Optional run lifecycle status filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkflowRunStatus>,
    /// Optional maximum number of runs to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Request payload carrying `requestId` and `runId` (`inspect`, `cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunIdRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workflow run identifier.
    pub run_id: String,
}

/// Request payload for `lyrel.workflow.runs.trigger.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunTriggerRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workflow definition identifier.
    pub workflow_id: String,
    /// Optional subject conflict key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_key: Option<String>,
    /// Optional JSON object providing subject context fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_data: Option<Value>,
    /// Optional workflow input map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Value>,
    /// Optional raw event payload JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_payload: Option<Value>,
    /// Optional event prompt string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_prompt: Option<String>,
}

/// Request payload for `lyrel.workflow.gate.resolve.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateResolveRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target gate identifier.
    pub gate_id: String,
    /// Chosen option identifier.
    pub choice: String,
    /// Optional reviewer note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Optional reviewer identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// Payload for `lyrel.workflow.definitions.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionsListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Discovered and registered workflow definitions.
    pub definitions: Vec<WorkflowDefinitionSummary>,
}

/// Payload for `lyrel.workflow.yaml.validate.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowYamlValidateResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Whether the YAML passed compilation and cycle-safety validation with zero errors.
    pub valid: bool,
    /// Parsed workflow identifier when compilation succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    /// Structured errors and warnings.
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

/// Payload for `lyrel.workflow.runs.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunsListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Matching workflow run summaries.
    pub runs: Vec<WorkflowRunSummary>,
}

/// Payload for `lyrel.workflow.runs.inspect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunInspectResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Full run summary with attempts and open gates.
    pub run: WorkflowRunSummary,
}

/// Payload for `lyrel.workflow.runs.trigger.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunTriggerResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Whether a run was accepted (started, queued, signalled, or replaced).
    pub accepted: bool,
    /// Conflict-policy decision (`"started"`, `"queued"`, `"signal"`, `"ignored"`, `"replaced"`).
    pub decision: String,
    /// Resulting or existing run summary when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<WorkflowRunSummary>,
}

/// Payload for `lyrel.workflow.runs.cancel.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunCancelResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Updated run snapshot after cancellation.
    pub run: WorkflowRunSummary,
}

/// Payload for `lyrel.workflow.gate.resolve.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateResolveResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Updated gate snapshot after resolution.
    pub gate: WorkflowGateSummary,
    /// Updated owning run snapshot after advancing past the gate.
    pub run: WorkflowRunSummary,
}

/// Payload for `lyrel.workflow.run.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunUpdatePayload {
    /// Latest snapshot of the updated workflow run.
    pub run: WorkflowRunSummary,
}

/// Payload for `lyrel.workflow.definition.save.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionSaveRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Project root directory whose `.lyrel/triggers/` directory will receive the file.
    pub project_root: String,
    /// Trigger YAML filename (single segment ending in `.yml` or `.yaml`).
    pub filename: String,
    /// Workflow YAML source text.
    pub yaml: String,
    /// Whether an existing file may be overwritten.
    #[serde(default)]
    pub overwrite: bool,
}

/// Payload for `lyrel.workflow.definition.save.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionSaveResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Saved workflow definition summary.
    pub definition: WorkflowDefinitionSummary,
}

/// Inbound `lyrel.workflow.*` extension Session RPC messages (`8` variants).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WorkflowsInbound {
    /// `lyrel.workflow.definitions.list.request`
    #[serde(rename = "lyrel.workflow.definitions.list.request")]
    DefinitionsListRequest(WorkflowDefinitionsListRequest),
    /// `lyrel.workflow.definition.save.request`
    #[serde(rename = "lyrel.workflow.definition.save.request")]
    DefinitionSaveRequest(WorkflowDefinitionSaveRequest),
    /// `lyrel.workflow.yaml.validate.request`
    #[serde(rename = "lyrel.workflow.yaml.validate.request")]
    YamlValidateRequest(WorkflowYamlValidateRequest),
    /// `lyrel.workflow.runs.list.request`
    #[serde(rename = "lyrel.workflow.runs.list.request")]
    RunsListRequest(WorkflowRunsListRequest),
    /// `lyrel.workflow.runs.inspect.request`
    #[serde(rename = "lyrel.workflow.runs.inspect.request")]
    RunsInspectRequest(WorkflowRunIdRequest),
    /// `lyrel.workflow.runs.trigger.request`
    #[serde(rename = "lyrel.workflow.runs.trigger.request")]
    RunsTriggerRequest(WorkflowRunTriggerRequest),
    /// `lyrel.workflow.runs.cancel.request`
    #[serde(rename = "lyrel.workflow.runs.cancel.request")]
    RunsCancelRequest(WorkflowRunIdRequest),
    /// `lyrel.workflow.gate.resolve.request`
    #[serde(rename = "lyrel.workflow.gate.resolve.request")]
    GateResolveRequest(WorkflowGateResolveRequest),
}

impl WorkflowsInbound {
    /// Returns the exact dotted `lyrel.workflow.*` wire tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DefinitionsListRequest(_) => "lyrel.workflow.definitions.list.request",
            Self::DefinitionSaveRequest(_) => "lyrel.workflow.definition.save.request",
            Self::YamlValidateRequest(_) => "lyrel.workflow.yaml.validate.request",
            Self::RunsListRequest(_) => "lyrel.workflow.runs.list.request",
            Self::RunsInspectRequest(_) => "lyrel.workflow.runs.inspect.request",
            Self::RunsTriggerRequest(_) => "lyrel.workflow.runs.trigger.request",
            Self::RunsCancelRequest(_) => "lyrel.workflow.runs.cancel.request",
            Self::GateResolveRequest(_) => "lyrel.workflow.gate.resolve.request",
        }
    }
}

/// Outbound `lyrel.workflow.*` extension Session RPC messages (`8` variants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WorkflowsOutbound {
    /// `lyrel.workflow.definitions.list.response`
    #[serde(rename = "lyrel.workflow.definitions.list.response")]
    DefinitionsListResponse {
        /// Response payload.
        payload: WorkflowDefinitionsListResponsePayload,
    },
    /// `lyrel.workflow.definition.save.response`
    #[serde(rename = "lyrel.workflow.definition.save.response")]
    DefinitionSaveResponse {
        /// Response payload.
        payload: WorkflowDefinitionSaveResponsePayload,
    },
    /// `lyrel.workflow.yaml.validate.response`
    #[serde(rename = "lyrel.workflow.yaml.validate.response")]
    YamlValidateResponse {
        /// Response payload.
        payload: WorkflowYamlValidateResponsePayload,
    },
    /// `lyrel.workflow.runs.list.response`
    #[serde(rename = "lyrel.workflow.runs.list.response")]
    RunsListResponse {
        /// Response payload.
        payload: WorkflowRunsListResponsePayload,
    },
    /// `lyrel.workflow.runs.inspect.response`
    #[serde(rename = "lyrel.workflow.runs.inspect.response")]
    RunsInspectResponse {
        /// Response payload.
        payload: WorkflowRunInspectResponsePayload,
    },
    /// `lyrel.workflow.runs.trigger.response`
    #[serde(rename = "lyrel.workflow.runs.trigger.response")]
    RunsTriggerResponse {
        /// Response payload.
        payload: WorkflowRunTriggerResponsePayload,
    },
    /// `lyrel.workflow.runs.cancel.response`
    #[serde(rename = "lyrel.workflow.runs.cancel.response")]
    RunsCancelResponse {
        /// Response payload.
        payload: WorkflowRunCancelResponsePayload,
    },
    /// `lyrel.workflow.gate.resolve.response`
    #[serde(rename = "lyrel.workflow.gate.resolve.response")]
    GateResolveResponse {
        /// Response payload.
        payload: Box<WorkflowGateResolveResponsePayload>,
    },
    /// `lyrel.workflow.run.update`
    #[serde(rename = "lyrel.workflow.run.update")]
    RunUpdate {
        /// Event payload.
        payload: WorkflowRunUpdatePayload,
    },
}

impl WorkflowsOutbound {
    /// Returns the exact dotted `lyrel.workflow.*` wire tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DefinitionsListResponse { .. } => "lyrel.workflow.definitions.list.response",
            Self::DefinitionSaveResponse { .. } => "lyrel.workflow.definition.save.response",
            Self::YamlValidateResponse { .. } => "lyrel.workflow.yaml.validate.response",
            Self::RunsListResponse { .. } => "lyrel.workflow.runs.list.response",
            Self::RunsInspectResponse { .. } => "lyrel.workflow.runs.inspect.response",
            Self::RunsTriggerResponse { .. } => "lyrel.workflow.runs.trigger.response",
            Self::RunsCancelResponse { .. } => "lyrel.workflow.runs.cancel.response",
            Self::GateResolveResponse { .. } => "lyrel.workflow.gate.resolve.response",
            Self::RunUpdate { .. } => "lyrel.workflow.run.update",
        }
    }
}

/// Decodes a `lyrel.workflow.*` inbound message, returning `Ok(None)` for unrelated tags.
pub fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<WorkflowsInbound>, WireDecodeError> {
    if !INBOUND_TAGS.contains(&tag) {
        return Ok(None);
    }
    let msg: WorkflowsInbound = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    Ok(Some(msg))
}

/// Decodes a `lyrel.workflow.*` outbound message, returning `Ok(None)` for unrelated tags.
pub fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<WorkflowsOutbound>, WireDecodeError> {
    if !OUTBOUND_TAGS.contains(&tag) {
        return Ok(None);
    }
    let msg: WorkflowsOutbound = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    Ok(Some(msg))
}

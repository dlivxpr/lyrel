//! Agents, Timeline, Queue actions & Skills Session RPC domain (`45` inbound / `51` outbound).
//!
//! The `agent.queue` and `agent.archive` sync collection triplets live in [`super::sync`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::{SkipUnknownVec, WireDecodeError, WireDeserialize, WirePathSegment};

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`AgentsTimelineInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "fetch_agents_request",
    "fetch_agent_history_request",
    "fetch_recent_provider_sessions_request",
    "fetch_agent_request",
    "delete_agent_request",
    "archive_agent_request",
    "agent.unarchive.request",
    "update_agent_request",
    "agent.metadata.update.request",
    "send_agent_message_request",
    "agent.provider.switch.request",
    "wait_for_finish_request",
    "agent.timeline.append.request",
    "agent.skills.get_status.request",
    "agent.skills.reconcile.request",
    "agent.skills.uninstall.request",
    "agent.skills.save_selection.request",
    "agent.skills.import_legacy_selection.request",
    "create_agent_request",
    "resume_agent_request",
    "import_agent_request",
    "refresh_agent_request",
    "cancel_agent_request",
    "fetch_agent_timeline_request",
    "agent.timeline.search.request",
    "agent.timeline.list_prompts.request",
    "agent.provider_subagents.list.request",
    "agent.provider_subagents.archive.request",
    "agent.background_work.list.request",
    "agent.background_work.stop.request",
    "agent.queue.withdraw.request",
    "agent.queue.promote.request",
    "agent.provider_subagents.timeline.get.request",
    "agent.timeline.set_subscription.request",
    "agent.fork_context.request",
    "set_agent_mode_request",
    "set_agent_model_request",
    "set_agent_thinking_request",
    "set_agent_feature_request",
    "agent.config.apply.request",
    "agent.detach.request",
    "agent.rewind.request",
    "agent_permission_response",
    "agent.create.request",
    "clear_agent_attention",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`AgentsTimelineOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "agent.timeline.append.response",
    "agent.skills.get_status.response",
    "agent.skills.reconcile.response",
    "agent.skills.uninstall.response",
    "agent.skills.save_selection.response",
    "agent.skills.import_legacy_selection.response",
    "agent_update",
    "agent_stream",
    "agent_status",
    "fetch_agents_response",
    "fetch_agent_history_response",
    "fetch_recent_provider_sessions_response",
    "fetch_agent_response",
    "fetch_agent_timeline_response",
    "agent.timeline.replacement",
    "agent.timeline.rewind",
    "agent.timeline.search.response",
    "agent.timeline.list_prompts.response",
    "agent.provider_subagents.list.response",
    "agent.provider_subagents.archive.response",
    "agent.provider_subagents.timeline.get.response",
    "agent.provider_subagents.update",
    "agent.background_work.list.response",
    "agent.background_work.stop.response",
    "agent.background_work.update",
    "agent.queue.withdraw.response",
    "agent.queue.promote.response",
    "agent.timeline.set_subscription.response",
    "agent_attention_required",
    "agent.fork_context.response",
    "cancel_agent_response",
    "clear_agent_attention_response",
    "agent.create.response",
    "agent.create.update",
    "send_agent_message_response",
    "agent.provider.switch.response",
    "set_agent_mode_response",
    "set_agent_model_response",
    "set_agent_thinking_response",
    "set_agent_feature_response",
    "agent.config.apply.response",
    "agent.detach.response",
    "agent.rewind.response",
    "update_agent_response",
    "agent.metadata.update.response",
    "wait_for_finish_response",
    "agent_permission_request",
    "agent_permission_resolved",
    "agent_deleted",
    "agent_archived",
    "agent.unarchive.response",
];

/// Closed enum of known Paseo `v0.22.4` timeline item payloads.
///
/// Unknown future item `type` tags are pruned cleanly when contained inside a
/// [`SkipUnknownVec<AgentTimelineEntry>`], while malformed known items fail decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentTimelineItem {
    /// User message item.
    #[serde(rename_all = "camelCase")]
    UserMessage {
        /// Message text.
        text: String,
        /// Optional server message identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        /// Optional client idempotency message identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_message_id: Option<String>,
        /// Optional attached images.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<Value>>,
        /// Optional author metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<Value>,
    },
    /// Assistant message item.
    #[serde(rename_all = "camelCase")]
    AssistantMessage {
        /// Message text.
        text: String,
        /// Optional server message identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    /// Model reasoning text item.
    Reasoning {
        /// Reasoning text.
        text: String,
    },
    /// Tool call lifecycle item (`running`, `completed`, `failed`, `canceled`).
    ToolCall {
        /// Lifecycle status discriminator.
        status: String,
        /// Remaining tool call fields preserved losslessly.
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    /// Todo checklist item.
    Todo {
        /// Checklist entries.
        items: Vec<Value>,
    },
    /// Error timeline item.
    Error {
        /// Error message.
        message: String,
    },
    /// Notification timeline item.
    Notification {
        /// Severity level (`"info"`, `"warning"`, or `"error"`).
        level: String,
        /// Notification message.
        message: String,
    },
    /// Context compaction item.
    #[serde(rename_all = "camelCase")]
    Compaction {
        /// Status (`"loading"` or `"completed"`).
        status: String,
        /// Optional trigger (`"auto"` or `"manual"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
        /// Optional pre-compaction token count.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<f64>,
    },
    /// Plugin timeline item.
    #[serde(rename_all = "camelCase")]
    Plugin {
        /// Item identifier.
        id: String,
        /// Owning plugin identifier.
        plugin_id: String,
        /// Plugin item kind.
        kind: String,
        /// Plugin item schema version.
        version: f64,
        /// Opaque JSON plugin data.
        data: Value,
    },
    /// Provider switch marker item.
    #[serde(rename_all = "camelCase")]
    ProviderSwitch {
        /// Previous provider identifier.
        from_provider: String,
        /// Target provider identifier.
        to_provider: String,
        /// Context transfer summary.
        context: Value,
        /// Optional extra provider switch fields.
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
}

const KNOWN_TIMELINE_ITEM_TYPES: [&str; 10] = [
    "user_message",
    "assistant_message",
    "reasoning",
    "tool_call",
    "todo",
    "error",
    "notification",
    "compaction",
    "plugin",
    "provider_switch",
];

impl WireDeserialize for AgentTimelineItem {
    fn deserialize_wire(value: Value) -> Result<Self, WireDecodeError> {
        let obj = value
            .as_object()
            .ok_or_else(|| WireDecodeError::malformed("expected timeline item object"))?;
        let tag = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| WireDecodeError::malformed("missing or non-string item 'type'"))?;
        if !KNOWN_TIMELINE_ITEM_TYPES.contains(&tag) {
            return Err(WireDecodeError::unknown_variant(tag));
        }
        serde_json::from_value(value).map_err(|err| WireDecodeError::malformed(err.to_string()))
    }
}

/// One timeline entry returned in `fetch_agent_timeline_response.payload.entries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTimelineEntry {
    /// Owning provider identifier.
    pub provider: String,
    /// Discriminated timeline item payload.
    pub item: AgentTimelineItem,
    /// Optional turn identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// ISO timestamp.
    pub timestamp: String,
    /// Starting sequence number.
    pub seq_start: u64,
    /// Ending sequence number.
    pub seq_end: u64,
    /// Source sequence ranges merged into this entry.
    pub source_seq_ranges: Vec<Value>,
    /// Applied projection collapse markers.
    pub collapsed: Vec<String>,
    /// Optional turn metrics footer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_metrics: Option<Vec<Value>>,
}

impl WireDeserialize for AgentTimelineEntry {
    fn deserialize_wire(value: Value) -> Result<Self, WireDecodeError> {
        let mut obj = match value {
            Value::Object(map) => map,
            _ => return Err(WireDecodeError::malformed("expected timeline entry object")),
        };
        let raw_item = obj
            .remove("item")
            .ok_or_else(|| WireDecodeError::malformed("missing timeline entry 'item'"))?;
        let item = AgentTimelineItem::deserialize_wire(raw_item).map_err(|err| {
            err.with_path(
                crate::validation::WirePath::root().join(WirePathSegment::Field("item".to_owned())),
            )
        })?;
        // Re-validate outer envelope fields using serde.
        let mut partial = obj;
        partial.insert("item".to_owned(), Value::Null);
        let provider = partial
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| WireDecodeError::malformed("missing or invalid 'provider'"))?
            .to_owned();
        let timestamp = partial
            .get("timestamp")
            .and_then(Value::as_str)
            .ok_or_else(|| WireDecodeError::malformed("missing or invalid 'timestamp'"))?
            .to_owned();
        let seq_start = partial
            .get("seqStart")
            .and_then(Value::as_u64)
            .ok_or_else(|| WireDecodeError::malformed("missing or invalid 'seqStart'"))?;
        let seq_end = partial
            .get("seqEnd")
            .and_then(Value::as_u64)
            .ok_or_else(|| WireDecodeError::malformed("missing or invalid 'seqEnd'"))?;
        let source_seq_ranges = match partial.remove("sourceSeqRanges") {
            Some(Value::Array(items)) => items,
            _ => {
                return Err(WireDecodeError::malformed(
                    "missing or invalid 'sourceSeqRanges'",
                ));
            }
        };
        let collapsed = match partial.remove("collapsed") {
            Some(Value::Array(items)) => items
                .into_iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| WireDecodeError::malformed("expected string in 'collapsed'"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(WireDecodeError::malformed("missing or invalid 'collapsed'")),
        };
        let turn_id = match partial.remove("turnId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => return Err(WireDecodeError::malformed("invalid 'turnId'")),
        };
        let turn_metrics = match partial.remove("turnMetrics") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(items),
            Some(_) => return Err(WireDecodeError::malformed("invalid 'turnMetrics'")),
        };

        Ok(Self {
            provider,
            item,
            turn_id,
            timestamp,
            seq_start,
            seq_end,
            source_seq_ranges,
            collapsed,
            turn_metrics,
        })
    }
}

/// Sequence window bounds returned by `fetch_agent_timeline_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineWindow {
    /// Minimum retained sequence number.
    pub min_seq: u64,
    /// Maximum retained sequence number.
    pub max_seq: u64,
    /// Next sequence number to be assigned.
    pub next_seq: u64,
}

/// Payload for `fetch_agent_timeline_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentTimelineResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target agent identifier.
    pub agent_id: String,
    /// Optional agent snapshot.
    pub agent: Option<Value>,
    /// Traversal direction (`"tail"`, `"before"`, `"after"`).
    pub direction: String,
    /// Projection mode (`"projected"` or `"canonical"`).
    pub projection: String,
    /// Active timeline epoch.
    pub epoch: String,
    /// Whether the client should reset cached entries.
    pub reset: bool,
    /// Whether the requested cursor was stale.
    pub stale_cursor: bool,
    /// Whether a gap exists in the returned slice.
    pub gap: bool,
    /// Retained window bounds.
    pub window: TimelineWindow,
    /// Starting cursor if present.
    pub start_cursor: Option<Value>,
    /// Ending cursor if present.
    pub end_cursor: Option<Value>,
    /// Whether older entries exist.
    pub has_older: bool,
    /// Whether newer entries exist.
    pub has_newer: bool,
    /// Optional merge window flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_window: Option<bool>,
    /// Timeline entries (unknown future item variants pruned via [`SkipUnknownVec`]).
    pub entries: SkipUnknownVec<AgentTimelineEntry>,
    /// Optional retirements list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirements: Option<Vec<Value>>,
    /// Optional active segment starting sequence number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_segment_start_seq: Option<u64>,
    /// Optional error message.
    pub error: Option<String>,
}

/// Generic request containing only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestIdOnly {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Generic request scoped to `agentId` and `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentIdRequest {
    /// Target agent identifier.
    pub agent_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Generic request scoped to `agentId` with optional `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentIdOptionalRequestId {
    /// Target agent identifier.
    pub agent_id: String,
    /// Optional correlating request identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Request payload for `send_agent_message_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAgentMessageRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target agent identifier.
    pub agent_id: String,
    /// User message text.
    pub text: String,
    /// Attachments list.
    pub attachments: Vec<Value>,
    /// Optional extra fields (`sourceAgentId`, `sessionMode`, `images`, etc.).
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Request payload for `fetch_agent_timeline_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentTimelineRequest {
    /// Target agent identifier.
    pub agent_id: String,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional pagination direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// Optional cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Value>,
    /// Optional limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Optional remaining timeline request fields.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Open request payload capturing required `requestId` plus remaining typed fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenericAgentRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Remaining request properties preserved losslessly.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Inbound Session RPC variants for the `AgentsTimeline` domain (`45` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AgentsTimelineInbound {
    /// `fetch_agents_request`
    #[serde(rename = "fetch_agents_request")]
    FetchAgentsRequest(GenericAgentRequest),
    /// `fetch_agent_history_request`
    #[serde(rename = "fetch_agent_history_request")]
    FetchAgentHistoryRequest(GenericAgentRequest),
    /// `fetch_recent_provider_sessions_request`
    #[serde(rename = "fetch_recent_provider_sessions_request")]
    FetchRecentProviderSessionsRequest(GenericAgentRequest),
    /// `fetch_agent_request`
    #[serde(rename = "fetch_agent_request")]
    FetchAgentRequest(AgentIdRequest),
    /// `delete_agent_request`
    #[serde(rename = "delete_agent_request")]
    DeleteAgentRequest(AgentIdRequest),
    /// `archive_agent_request`
    #[serde(rename = "archive_agent_request")]
    ArchiveAgentRequest(AgentIdRequest),
    /// `agent.unarchive.request`
    #[serde(rename = "agent.unarchive.request")]
    AgentUnarchiveRequest(AgentIdRequest),
    /// `update_agent_request`
    #[serde(rename = "update_agent_request")]
    UpdateAgentRequest(GenericAgentRequest),
    /// `agent.metadata.update.request`
    #[serde(rename = "agent.metadata.update.request")]
    AgentMetadataUpdateRequest(GenericAgentRequest),
    /// `send_agent_message_request`
    #[serde(rename = "send_agent_message_request")]
    SendAgentMessageRequest(SendAgentMessageRequest),
    /// `agent.provider.switch.request`
    #[serde(rename = "agent.provider.switch.request")]
    AgentProviderSwitchRequest(GenericAgentRequest),
    /// `wait_for_finish_request`
    #[serde(rename = "wait_for_finish_request")]
    WaitForFinishRequest(GenericAgentRequest),
    /// `agent.timeline.append.request`
    #[serde(rename = "agent.timeline.append.request")]
    AgentTimelineAppendRequest(GenericAgentRequest),
    /// `agent.skills.get_status.request`
    #[serde(rename = "agent.skills.get_status.request")]
    AgentSkillsGetStatusRequest(RequestIdOnly),
    /// `agent.skills.reconcile.request`
    #[serde(rename = "agent.skills.reconcile.request")]
    AgentSkillsReconcileRequest(RequestIdOnly),
    /// `agent.skills.uninstall.request`
    #[serde(rename = "agent.skills.uninstall.request")]
    AgentSkillsUninstallRequest(RequestIdOnly),
    /// `agent.skills.save_selection.request`
    #[serde(rename = "agent.skills.save_selection.request")]
    AgentSkillsSaveSelectionRequest(GenericAgentRequest),
    /// `agent.skills.import_legacy_selection.request`
    #[serde(rename = "agent.skills.import_legacy_selection.request")]
    AgentSkillsImportLegacySelectionRequest(GenericAgentRequest),
    /// `create_agent_request`
    #[serde(rename = "create_agent_request")]
    CreateAgentRequest(GenericAgentRequest),
    /// `resume_agent_request`
    #[serde(rename = "resume_agent_request")]
    ResumeAgentRequest(GenericAgentRequest),
    /// `import_agent_request`
    #[serde(rename = "import_agent_request")]
    ImportAgentRequest(GenericAgentRequest),
    /// `refresh_agent_request`
    #[serde(rename = "refresh_agent_request")]
    RefreshAgentRequest(AgentIdRequest),
    /// `cancel_agent_request`
    #[serde(rename = "cancel_agent_request")]
    CancelAgentRequest(AgentIdOptionalRequestId),
    /// `fetch_agent_timeline_request`
    #[serde(rename = "fetch_agent_timeline_request")]
    FetchAgentTimelineRequest(FetchAgentTimelineRequest),
    /// `agent.timeline.search.request`
    #[serde(rename = "agent.timeline.search.request")]
    AgentTimelineSearchRequest(GenericAgentRequest),
    /// `agent.timeline.list_prompts.request`
    #[serde(rename = "agent.timeline.list_prompts.request")]
    AgentTimelineListPromptsRequest(AgentIdRequest),
    /// `agent.provider_subagents.list.request`
    #[serde(rename = "agent.provider_subagents.list.request")]
    ProviderSubagentListRequest(GenericAgentRequest),
    /// `agent.provider_subagents.archive.request`
    #[serde(rename = "agent.provider_subagents.archive.request")]
    ProviderSubagentsArchiveRequest(GenericAgentRequest),
    /// `agent.background_work.list.request`
    #[serde(rename = "agent.background_work.list.request")]
    AgentBackgroundWorkListRequest(AgentIdRequest),
    /// `agent.background_work.stop.request`
    #[serde(rename = "agent.background_work.stop.request")]
    AgentBackgroundWorkStopRequest(GenericAgentRequest),
    /// `agent.queue.withdraw.request`
    #[serde(rename = "agent.queue.withdraw.request")]
    AgentQueueWithdrawRequest(GenericAgentRequest),
    /// `agent.queue.promote.request`
    #[serde(rename = "agent.queue.promote.request")]
    AgentQueuePromoteRequest(GenericAgentRequest),
    /// `agent.provider_subagents.timeline.get.request`
    #[serde(rename = "agent.provider_subagents.timeline.get.request")]
    ProviderSubagentTimelineRequest(GenericAgentRequest),
    /// `agent.timeline.set_subscription.request`
    #[serde(rename = "agent.timeline.set_subscription.request")]
    SetAgentTimelineSubscriptionRequest(GenericAgentRequest),
    /// `agent.fork_context.request`
    #[serde(rename = "agent.fork_context.request")]
    AgentForkContextRequest(GenericAgentRequest),
    /// `set_agent_mode_request`
    #[serde(rename = "set_agent_mode_request")]
    SetAgentModeRequest(GenericAgentRequest),
    /// `set_agent_model_request`
    #[serde(rename = "set_agent_model_request")]
    SetAgentModelRequest(GenericAgentRequest),
    /// `set_agent_thinking_request`
    #[serde(rename = "set_agent_thinking_request")]
    SetAgentThinkingRequest(GenericAgentRequest),
    /// `set_agent_feature_request`
    #[serde(rename = "set_agent_feature_request")]
    SetAgentFeatureRequest(GenericAgentRequest),
    /// `agent.config.apply.request`
    #[serde(rename = "agent.config.apply.request")]
    AgentConfigApplyRequest(GenericAgentRequest),
    /// `agent.detach.request`
    #[serde(rename = "agent.detach.request")]
    AgentDetachRequest(AgentIdRequest),
    /// `agent.rewind.request`
    #[serde(rename = "agent.rewind.request")]
    AgentRewindRequest(GenericAgentRequest),
    /// `agent_permission_response`
    #[serde(rename = "agent_permission_response")]
    AgentPermissionResponse(GenericAgentRequest),
    /// `agent.create.request`
    #[serde(rename = "agent.create.request")]
    AgentCreateRequest(GenericAgentRequest),
    /// `clear_agent_attention`
    #[serde(rename = "clear_agent_attention")]
    ClearAgentAttention(AgentIdOptionalRequestId),
}

impl AgentsTimelineInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::FetchAgentsRequest(_) => "fetch_agents_request",
            Self::FetchAgentHistoryRequest(_) => "fetch_agent_history_request",
            Self::FetchRecentProviderSessionsRequest(_) => "fetch_recent_provider_sessions_request",
            Self::FetchAgentRequest(_) => "fetch_agent_request",
            Self::DeleteAgentRequest(_) => "delete_agent_request",
            Self::ArchiveAgentRequest(_) => "archive_agent_request",
            Self::AgentUnarchiveRequest(_) => "agent.unarchive.request",
            Self::UpdateAgentRequest(_) => "update_agent_request",
            Self::AgentMetadataUpdateRequest(_) => "agent.metadata.update.request",
            Self::SendAgentMessageRequest(_) => "send_agent_message_request",
            Self::AgentProviderSwitchRequest(_) => "agent.provider.switch.request",
            Self::WaitForFinishRequest(_) => "wait_for_finish_request",
            Self::AgentTimelineAppendRequest(_) => "agent.timeline.append.request",
            Self::AgentSkillsGetStatusRequest(_) => "agent.skills.get_status.request",
            Self::AgentSkillsReconcileRequest(_) => "agent.skills.reconcile.request",
            Self::AgentSkillsUninstallRequest(_) => "agent.skills.uninstall.request",
            Self::AgentSkillsSaveSelectionRequest(_) => "agent.skills.save_selection.request",
            Self::AgentSkillsImportLegacySelectionRequest(_) => {
                "agent.skills.import_legacy_selection.request"
            }
            Self::CreateAgentRequest(_) => "create_agent_request",
            Self::ResumeAgentRequest(_) => "resume_agent_request",
            Self::ImportAgentRequest(_) => "import_agent_request",
            Self::RefreshAgentRequest(_) => "refresh_agent_request",
            Self::CancelAgentRequest(_) => "cancel_agent_request",
            Self::FetchAgentTimelineRequest(_) => "fetch_agent_timeline_request",
            Self::AgentTimelineSearchRequest(_) => "agent.timeline.search.request",
            Self::AgentTimelineListPromptsRequest(_) => "agent.timeline.list_prompts.request",
            Self::ProviderSubagentListRequest(_) => "agent.provider_subagents.list.request",
            Self::ProviderSubagentsArchiveRequest(_) => "agent.provider_subagents.archive.request",
            Self::AgentBackgroundWorkListRequest(_) => "agent.background_work.list.request",
            Self::AgentBackgroundWorkStopRequest(_) => "agent.background_work.stop.request",
            Self::AgentQueueWithdrawRequest(_) => "agent.queue.withdraw.request",
            Self::AgentQueuePromoteRequest(_) => "agent.queue.promote.request",
            Self::ProviderSubagentTimelineRequest(_) => {
                "agent.provider_subagents.timeline.get.request"
            }
            Self::SetAgentTimelineSubscriptionRequest(_) => {
                "agent.timeline.set_subscription.request"
            }
            Self::AgentForkContextRequest(_) => "agent.fork_context.request",
            Self::SetAgentModeRequest(_) => "set_agent_mode_request",
            Self::SetAgentModelRequest(_) => "set_agent_model_request",
            Self::SetAgentThinkingRequest(_) => "set_agent_thinking_request",
            Self::SetAgentFeatureRequest(_) => "set_agent_feature_request",
            Self::AgentConfigApplyRequest(_) => "agent.config.apply.request",
            Self::AgentDetachRequest(_) => "agent.detach.request",
            Self::AgentRewindRequest(_) => "agent.rewind.request",
            Self::AgentPermissionResponse(_) => "agent_permission_response",
            Self::AgentCreateRequest(_) => "agent.create.request",
            Self::ClearAgentAttention(_) => "clear_agent_attention",
        }
    }
}

/// Outbound Session RPC variants for the `AgentsTimeline` domain (`51` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AgentsTimelineOutbound {
    /// `agent.timeline.append.response`
    #[serde(rename = "agent.timeline.append.response")]
    AgentTimelineAppendResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.skills.get_status.response`
    #[serde(rename = "agent.skills.get_status.response")]
    AgentSkillsGetStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.skills.reconcile.response`
    #[serde(rename = "agent.skills.reconcile.response")]
    AgentSkillsReconcileResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.skills.uninstall.response`
    #[serde(rename = "agent.skills.uninstall.response")]
    AgentSkillsUninstallResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.skills.save_selection.response`
    #[serde(rename = "agent.skills.save_selection.response")]
    AgentSkillsSaveSelectionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.skills.import_legacy_selection.response`
    #[serde(rename = "agent.skills.import_legacy_selection.response")]
    AgentSkillsImportLegacySelectionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent_update`
    #[serde(rename = "agent_update")]
    AgentUpdate {
        /// Event payload.
        payload: Value,
    },
    /// `agent_stream`
    #[serde(rename = "agent_stream")]
    AgentStream {
        /// Event payload.
        payload: Value,
    },
    /// `agent_status`
    #[serde(rename = "agent_status")]
    AgentStatus {
        /// Event payload.
        payload: Value,
    },
    /// `fetch_agents_response`
    #[serde(rename = "fetch_agents_response")]
    FetchAgentsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_agent_history_response`
    #[serde(rename = "fetch_agent_history_response")]
    FetchAgentHistoryResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_recent_provider_sessions_response`
    #[serde(rename = "fetch_recent_provider_sessions_response")]
    FetchRecentProviderSessionsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_agent_response`
    #[serde(rename = "fetch_agent_response")]
    FetchAgentResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_agent_timeline_response`
    #[serde(rename = "fetch_agent_timeline_response")]
    FetchAgentTimelineResponse {
        /// Typed timeline response payload with `SkipUnknownVec<AgentTimelineEntry>`.
        payload: Box<FetchAgentTimelineResponsePayload>,
    },
    /// `agent.timeline.replacement`
    #[serde(rename = "agent.timeline.replacement")]
    AgentTimelineReplacement {
        /// Event payload.
        payload: Value,
    },
    /// `agent.timeline.rewind`
    #[serde(rename = "agent.timeline.rewind")]
    AgentTimelineRewind {
        /// Event payload.
        payload: Value,
    },
    /// `agent.timeline.search.response`
    #[serde(rename = "agent.timeline.search.response")]
    AgentTimelineSearchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.timeline.list_prompts.response`
    #[serde(rename = "agent.timeline.list_prompts.response")]
    AgentTimelineListPromptsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.provider_subagents.list.response`
    #[serde(rename = "agent.provider_subagents.list.response")]
    ProviderSubagentListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.provider_subagents.archive.response`
    #[serde(rename = "agent.provider_subagents.archive.response")]
    ProviderSubagentsArchiveResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.provider_subagents.timeline.get.response`
    #[serde(rename = "agent.provider_subagents.timeline.get.response")]
    ProviderSubagentTimelineResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.provider_subagents.update`
    #[serde(rename = "agent.provider_subagents.update")]
    ProviderSubagentUpdate {
        /// Event payload.
        payload: Value,
    },
    /// `agent.background_work.list.response`
    #[serde(rename = "agent.background_work.list.response")]
    AgentBackgroundWorkListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.background_work.stop.response`
    #[serde(rename = "agent.background_work.stop.response")]
    AgentBackgroundWorkStopResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.background_work.update`
    #[serde(rename = "agent.background_work.update")]
    AgentBackgroundWorkUpdate {
        /// Event payload.
        payload: Value,
    },
    /// `agent.queue.withdraw.response`
    #[serde(rename = "agent.queue.withdraw.response")]
    AgentQueueWithdrawResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.queue.promote.response`
    #[serde(rename = "agent.queue.promote.response")]
    AgentQueuePromoteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.timeline.set_subscription.response`
    #[serde(rename = "agent.timeline.set_subscription.response")]
    SetAgentTimelineSubscriptionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent_attention_required`
    #[serde(rename = "agent_attention_required")]
    AgentAttentionRequired {
        /// Notification payload.
        payload: Value,
    },
    /// `agent.fork_context.response`
    #[serde(rename = "agent.fork_context.response")]
    AgentForkContextResponse {
        /// Response payload.
        payload: Value,
    },
    /// `cancel_agent_response`
    #[serde(rename = "cancel_agent_response")]
    CancelAgentResponse {
        /// Response payload.
        payload: Value,
    },
    /// `clear_agent_attention_response`
    #[serde(rename = "clear_agent_attention_response")]
    ClearAgentAttentionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.create.response`
    #[serde(rename = "agent.create.response")]
    AgentCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.create.update`
    #[serde(rename = "agent.create.update")]
    AgentCreateUpdate {
        /// Creation progress payload.
        payload: Value,
    },
    /// `send_agent_message_response`
    #[serde(rename = "send_agent_message_response")]
    SendAgentMessageResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.provider.switch.response`
    #[serde(rename = "agent.provider.switch.response")]
    AgentProviderSwitchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `set_agent_mode_response`
    #[serde(rename = "set_agent_mode_response")]
    SetAgentModeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `set_agent_model_response`
    #[serde(rename = "set_agent_model_response")]
    SetAgentModelResponse {
        /// Response payload.
        payload: Value,
    },
    /// `set_agent_thinking_response`
    #[serde(rename = "set_agent_thinking_response")]
    SetAgentThinkingResponse {
        /// Response payload.
        payload: Value,
    },
    /// `set_agent_feature_response`
    #[serde(rename = "set_agent_feature_response")]
    SetAgentFeatureResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.config.apply.response`
    #[serde(rename = "agent.config.apply.response")]
    AgentConfigApplyResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.detach.response`
    #[serde(rename = "agent.detach.response")]
    AgentDetachResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.rewind.response`
    #[serde(rename = "agent.rewind.response")]
    AgentRewindResponse {
        /// Response payload.
        payload: Value,
    },
    /// `update_agent_response`
    #[serde(rename = "update_agent_response")]
    UpdateAgentResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent.metadata.update.response`
    #[serde(rename = "agent.metadata.update.response")]
    AgentMetadataUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `wait_for_finish_response`
    #[serde(rename = "wait_for_finish_response")]
    WaitForFinishResponse {
        /// Response payload.
        payload: Value,
    },
    /// `agent_permission_request`
    #[serde(rename = "agent_permission_request")]
    AgentPermissionRequest {
        /// Permission request payload.
        payload: Value,
    },
    /// `agent_permission_resolved`
    #[serde(rename = "agent_permission_resolved")]
    AgentPermissionResolved {
        /// Permission resolved payload.
        payload: Value,
    },
    /// `agent_deleted`
    #[serde(rename = "agent_deleted")]
    AgentDeleted {
        /// Deletion event payload.
        payload: Value,
    },
    /// `agent_archived`
    #[serde(rename = "agent_archived")]
    AgentArchived {
        /// Archival event payload.
        payload: Value,
    },
    /// `agent.unarchive.response`
    #[serde(rename = "agent.unarchive.response")]
    AgentUnarchiveResponse {
        /// Response payload.
        payload: Value,
    },
}

impl AgentsTimelineOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::AgentTimelineAppendResponse { .. } => "agent.timeline.append.response",
            Self::AgentSkillsGetStatusResponse { .. } => "agent.skills.get_status.response",
            Self::AgentSkillsReconcileResponse { .. } => "agent.skills.reconcile.response",
            Self::AgentSkillsUninstallResponse { .. } => "agent.skills.uninstall.response",
            Self::AgentSkillsSaveSelectionResponse { .. } => "agent.skills.save_selection.response",
            Self::AgentSkillsImportLegacySelectionResponse { .. } => {
                "agent.skills.import_legacy_selection.response"
            }
            Self::AgentUpdate { .. } => "agent_update",
            Self::AgentStream { .. } => "agent_stream",
            Self::AgentStatus { .. } => "agent_status",
            Self::FetchAgentsResponse { .. } => "fetch_agents_response",
            Self::FetchAgentHistoryResponse { .. } => "fetch_agent_history_response",
            Self::FetchRecentProviderSessionsResponse { .. } => {
                "fetch_recent_provider_sessions_response"
            }
            Self::FetchAgentResponse { .. } => "fetch_agent_response",
            Self::FetchAgentTimelineResponse { .. } => "fetch_agent_timeline_response",
            Self::AgentTimelineReplacement { .. } => "agent.timeline.replacement",
            Self::AgentTimelineRewind { .. } => "agent.timeline.rewind",
            Self::AgentTimelineSearchResponse { .. } => "agent.timeline.search.response",
            Self::AgentTimelineListPromptsResponse { .. } => "agent.timeline.list_prompts.response",
            Self::ProviderSubagentListResponse { .. } => "agent.provider_subagents.list.response",
            Self::ProviderSubagentsArchiveResponse { .. } => {
                "agent.provider_subagents.archive.response"
            }
            Self::ProviderSubagentTimelineResponse { .. } => {
                "agent.provider_subagents.timeline.get.response"
            }
            Self::ProviderSubagentUpdate { .. } => "agent.provider_subagents.update",
            Self::AgentBackgroundWorkListResponse { .. } => "agent.background_work.list.response",
            Self::AgentBackgroundWorkStopResponse { .. } => "agent.background_work.stop.response",
            Self::AgentBackgroundWorkUpdate { .. } => "agent.background_work.update",
            Self::AgentQueueWithdrawResponse { .. } => "agent.queue.withdraw.response",
            Self::AgentQueuePromoteResponse { .. } => "agent.queue.promote.response",
            Self::SetAgentTimelineSubscriptionResponse { .. } => {
                "agent.timeline.set_subscription.response"
            }
            Self::AgentAttentionRequired { .. } => "agent_attention_required",
            Self::AgentForkContextResponse { .. } => "agent.fork_context.response",
            Self::CancelAgentResponse { .. } => "cancel_agent_response",
            Self::ClearAgentAttentionResponse { .. } => "clear_agent_attention_response",
            Self::AgentCreateResponse { .. } => "agent.create.response",
            Self::AgentCreateUpdate { .. } => "agent.create.update",
            Self::SendAgentMessageResponse { .. } => "send_agent_message_response",
            Self::AgentProviderSwitchResponse { .. } => "agent.provider.switch.response",
            Self::SetAgentModeResponse { .. } => "set_agent_mode_response",
            Self::SetAgentModelResponse { .. } => "set_agent_model_response",
            Self::SetAgentThinkingResponse { .. } => "set_agent_thinking_response",
            Self::SetAgentFeatureResponse { .. } => "set_agent_feature_response",
            Self::AgentConfigApplyResponse { .. } => "agent.config.apply.response",
            Self::AgentDetachResponse { .. } => "agent.detach.response",
            Self::AgentRewindResponse { .. } => "agent.rewind.response",
            Self::UpdateAgentResponse { .. } => "update_agent_response",
            Self::AgentMetadataUpdateResponse { .. } => "agent.metadata.update.response",
            Self::WaitForFinishResponse { .. } => "wait_for_finish_response",
            Self::AgentPermissionRequest { .. } => "agent_permission_request",
            Self::AgentPermissionResolved { .. } => "agent_permission_resolved",
            Self::AgentDeleted { .. } => "agent_deleted",
            Self::AgentArchived { .. } => "agent_archived",
            Self::AgentUnarchiveResponse { .. } => "agent.unarchive.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

fn parse_send_message(raw_json: &str) -> Result<SendAgentMessageRequest, WireDecodeError> {
    let mut msg: SendAgentMessageRequest = parse(raw_json)?;
    msg.extra.remove("type");
    Ok(msg)
}

fn parse_fetch_timeline(raw_json: &str) -> Result<FetchAgentTimelineRequest, WireDecodeError> {
    let mut msg: FetchAgentTimelineRequest = parse(raw_json)?;
    msg.extra.remove("type");
    Ok(msg)
}

fn parse_generic(raw_json: &str) -> Result<GenericAgentRequest, WireDecodeError> {
    let mut msg: GenericAgentRequest = parse(raw_json)?;
    msg.extra.remove("type");
    Ok(msg)
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<AgentsTimelineInbound>, WireDecodeError> {
    let msg = match tag {
        "fetch_agents_request" => {
            AgentsTimelineInbound::FetchAgentsRequest(parse_generic(raw_json)?)
        }
        "fetch_agent_history_request" => {
            AgentsTimelineInbound::FetchAgentHistoryRequest(parse_generic(raw_json)?)
        }
        "fetch_recent_provider_sessions_request" => {
            AgentsTimelineInbound::FetchRecentProviderSessionsRequest(parse_generic(raw_json)?)
        }
        "fetch_agent_request" => AgentsTimelineInbound::FetchAgentRequest(parse(raw_json)?),
        "delete_agent_request" => AgentsTimelineInbound::DeleteAgentRequest(parse(raw_json)?),
        "archive_agent_request" => AgentsTimelineInbound::ArchiveAgentRequest(parse(raw_json)?),
        "agent.unarchive.request" => AgentsTimelineInbound::AgentUnarchiveRequest(parse(raw_json)?),
        "update_agent_request" => {
            AgentsTimelineInbound::UpdateAgentRequest(parse_generic(raw_json)?)
        }
        "agent.metadata.update.request" => {
            AgentsTimelineInbound::AgentMetadataUpdateRequest(parse_generic(raw_json)?)
        }
        "send_agent_message_request" => {
            AgentsTimelineInbound::SendAgentMessageRequest(parse_send_message(raw_json)?)
        }
        "agent.provider.switch.request" => {
            AgentsTimelineInbound::AgentProviderSwitchRequest(parse_generic(raw_json)?)
        }
        "wait_for_finish_request" => {
            AgentsTimelineInbound::WaitForFinishRequest(parse_generic(raw_json)?)
        }
        "agent.timeline.append.request" => {
            AgentsTimelineInbound::AgentTimelineAppendRequest(parse_generic(raw_json)?)
        }
        "agent.skills.get_status.request" => {
            AgentsTimelineInbound::AgentSkillsGetStatusRequest(parse(raw_json)?)
        }
        "agent.skills.reconcile.request" => {
            AgentsTimelineInbound::AgentSkillsReconcileRequest(parse(raw_json)?)
        }
        "agent.skills.uninstall.request" => {
            AgentsTimelineInbound::AgentSkillsUninstallRequest(parse(raw_json)?)
        }
        "agent.skills.save_selection.request" => {
            AgentsTimelineInbound::AgentSkillsSaveSelectionRequest(parse_generic(raw_json)?)
        }
        "agent.skills.import_legacy_selection.request" => {
            AgentsTimelineInbound::AgentSkillsImportLegacySelectionRequest(parse_generic(raw_json)?)
        }
        "create_agent_request" => {
            AgentsTimelineInbound::CreateAgentRequest(parse_generic(raw_json)?)
        }
        "resume_agent_request" => {
            AgentsTimelineInbound::ResumeAgentRequest(parse_generic(raw_json)?)
        }
        "import_agent_request" => {
            AgentsTimelineInbound::ImportAgentRequest(parse_generic(raw_json)?)
        }
        "refresh_agent_request" => AgentsTimelineInbound::RefreshAgentRequest(parse(raw_json)?),
        "cancel_agent_request" => AgentsTimelineInbound::CancelAgentRequest(parse(raw_json)?),
        "fetch_agent_timeline_request" => {
            AgentsTimelineInbound::FetchAgentTimelineRequest(parse_fetch_timeline(raw_json)?)
        }
        "agent.timeline.search.request" => {
            AgentsTimelineInbound::AgentTimelineSearchRequest(parse_generic(raw_json)?)
        }
        "agent.timeline.list_prompts.request" => {
            AgentsTimelineInbound::AgentTimelineListPromptsRequest(parse(raw_json)?)
        }
        "agent.provider_subagents.list.request" => {
            AgentsTimelineInbound::ProviderSubagentListRequest(parse_generic(raw_json)?)
        }
        "agent.provider_subagents.archive.request" => {
            AgentsTimelineInbound::ProviderSubagentsArchiveRequest(parse_generic(raw_json)?)
        }
        "agent.background_work.list.request" => {
            AgentsTimelineInbound::AgentBackgroundWorkListRequest(parse(raw_json)?)
        }
        "agent.background_work.stop.request" => {
            AgentsTimelineInbound::AgentBackgroundWorkStopRequest(parse_generic(raw_json)?)
        }
        "agent.queue.withdraw.request" => {
            AgentsTimelineInbound::AgentQueueWithdrawRequest(parse_generic(raw_json)?)
        }
        "agent.queue.promote.request" => {
            AgentsTimelineInbound::AgentQueuePromoteRequest(parse_generic(raw_json)?)
        }
        "agent.provider_subagents.timeline.get.request" => {
            AgentsTimelineInbound::ProviderSubagentTimelineRequest(parse_generic(raw_json)?)
        }
        "agent.timeline.set_subscription.request" => {
            AgentsTimelineInbound::SetAgentTimelineSubscriptionRequest(parse_generic(raw_json)?)
        }
        "agent.fork_context.request" => {
            AgentsTimelineInbound::AgentForkContextRequest(parse_generic(raw_json)?)
        }
        "set_agent_mode_request" => {
            AgentsTimelineInbound::SetAgentModeRequest(parse_generic(raw_json)?)
        }
        "set_agent_model_request" => {
            AgentsTimelineInbound::SetAgentModelRequest(parse_generic(raw_json)?)
        }
        "set_agent_thinking_request" => {
            AgentsTimelineInbound::SetAgentThinkingRequest(parse_generic(raw_json)?)
        }
        "set_agent_feature_request" => {
            AgentsTimelineInbound::SetAgentFeatureRequest(parse_generic(raw_json)?)
        }
        "agent.config.apply.request" => {
            AgentsTimelineInbound::AgentConfigApplyRequest(parse_generic(raw_json)?)
        }
        "agent.detach.request" => AgentsTimelineInbound::AgentDetachRequest(parse(raw_json)?),
        "agent.rewind.request" => {
            AgentsTimelineInbound::AgentRewindRequest(parse_generic(raw_json)?)
        }
        "agent_permission_response" => {
            AgentsTimelineInbound::AgentPermissionResponse(parse_generic(raw_json)?)
        }
        "agent.create.request" => {
            AgentsTimelineInbound::AgentCreateRequest(parse_generic(raw_json)?)
        }
        "clear_agent_attention" => AgentsTimelineInbound::ClearAgentAttention(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<AgentsTimelineOutbound>, WireDecodeError> {
    let msg = match tag {
        "agent.timeline.append.response" => AgentsTimelineOutbound::AgentTimelineAppendResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.skills.get_status.response" => {
            AgentsTimelineOutbound::AgentSkillsGetStatusResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.skills.reconcile.response" => AgentsTimelineOutbound::AgentSkillsReconcileResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.skills.uninstall.response" => AgentsTimelineOutbound::AgentSkillsUninstallResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.skills.save_selection.response" => {
            AgentsTimelineOutbound::AgentSkillsSaveSelectionResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.skills.import_legacy_selection.response" => {
            AgentsTimelineOutbound::AgentSkillsImportLegacySelectionResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent_update" => AgentsTimelineOutbound::AgentUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_stream" => AgentsTimelineOutbound::AgentStream {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_status" => AgentsTimelineOutbound::AgentStatus {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_agents_response" => AgentsTimelineOutbound::FetchAgentsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_agent_history_response" => AgentsTimelineOutbound::FetchAgentHistoryResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_recent_provider_sessions_response" => {
            AgentsTimelineOutbound::FetchRecentProviderSessionsResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "fetch_agent_response" => AgentsTimelineOutbound::FetchAgentResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_agent_timeline_response" => AgentsTimelineOutbound::FetchAgentTimelineResponse {
            payload: Box::new(parse::<PayloadWrapper<_>>(raw_json)?.payload),
        },
        "agent.timeline.replacement" => AgentsTimelineOutbound::AgentTimelineReplacement {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.timeline.rewind" => AgentsTimelineOutbound::AgentTimelineRewind {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.timeline.search.response" => AgentsTimelineOutbound::AgentTimelineSearchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.timeline.list_prompts.response" => {
            AgentsTimelineOutbound::AgentTimelineListPromptsResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.provider_subagents.list.response" => {
            AgentsTimelineOutbound::ProviderSubagentListResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.provider_subagents.archive.response" => {
            AgentsTimelineOutbound::ProviderSubagentsArchiveResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.provider_subagents.timeline.get.response" => {
            AgentsTimelineOutbound::ProviderSubagentTimelineResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.provider_subagents.update" => AgentsTimelineOutbound::ProviderSubagentUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.background_work.list.response" => {
            AgentsTimelineOutbound::AgentBackgroundWorkListResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.background_work.stop.response" => {
            AgentsTimelineOutbound::AgentBackgroundWorkStopResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent.background_work.update" => AgentsTimelineOutbound::AgentBackgroundWorkUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.queue.withdraw.response" => AgentsTimelineOutbound::AgentQueueWithdrawResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.queue.promote.response" => AgentsTimelineOutbound::AgentQueuePromoteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.timeline.set_subscription.response" => {
            AgentsTimelineOutbound::SetAgentTimelineSubscriptionResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "agent_attention_required" => AgentsTimelineOutbound::AgentAttentionRequired {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.fork_context.response" => AgentsTimelineOutbound::AgentForkContextResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "cancel_agent_response" => AgentsTimelineOutbound::CancelAgentResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "clear_agent_attention_response" => AgentsTimelineOutbound::ClearAgentAttentionResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.create.response" => AgentsTimelineOutbound::AgentCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.create.update" => AgentsTimelineOutbound::AgentCreateUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "send_agent_message_response" => AgentsTimelineOutbound::SendAgentMessageResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.provider.switch.response" => AgentsTimelineOutbound::AgentProviderSwitchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_agent_mode_response" => AgentsTimelineOutbound::SetAgentModeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_agent_model_response" => AgentsTimelineOutbound::SetAgentModelResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_agent_thinking_response" => AgentsTimelineOutbound::SetAgentThinkingResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_agent_feature_response" => AgentsTimelineOutbound::SetAgentFeatureResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.config.apply.response" => AgentsTimelineOutbound::AgentConfigApplyResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.detach.response" => AgentsTimelineOutbound::AgentDetachResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.rewind.response" => AgentsTimelineOutbound::AgentRewindResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "update_agent_response" => AgentsTimelineOutbound::UpdateAgentResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.metadata.update.response" => AgentsTimelineOutbound::AgentMetadataUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "wait_for_finish_response" => AgentsTimelineOutbound::WaitForFinishResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_permission_request" => AgentsTimelineOutbound::AgentPermissionRequest {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_permission_resolved" => AgentsTimelineOutbound::AgentPermissionResolved {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_deleted" => AgentsTimelineOutbound::AgentDeleted {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent_archived" => AgentsTimelineOutbound::AgentArchived {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.unarchive.response" => AgentsTimelineOutbound::AgentUnarchiveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

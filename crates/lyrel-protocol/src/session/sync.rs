//! Sync collection Session RPC domain (`3` inbound / `6` outbound).
//!
//! Covers the three Paseo `v0.22.4` versioned sync collections extracted from
//! `AgentsTimeline` and `Workspaces`: `agent.queue`, `workspace.archive`, and `agent.archive`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Maximum archived entries retained per head collection (`workspace.archive`, `agent.archive`).
pub const ARCHIVE_HEAD_LIMIT: usize = 100;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`SyncInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "agent.queue.sync.request",
    "workspace.archive.sync.request",
    "agent.archive.sync.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`SyncOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "agent.queue.sync.response",
    "agent.queue.update",
    "workspace.archive.sync.response",
    "workspace.archive.update",
    "agent.archive.sync.response",
    "agent.archive.update",
];

/// Cursor identifying the client's last observed sequence inside a sync epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursor {
    /// Epoch identifier assigned by the daemon.
    pub epoch: String,
    /// Last applied sequence number.
    pub after_seq: u64,
}

/// Optional subscription options attached to a sync request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSubscribe {
    /// Optional client-supplied subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Pagination direction for sync collection reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncPageDirection {
    /// Read from the head/tail.
    Tail,
    /// Read forward from `cursor`.
    After,
    /// Read backward from `cursor`.
    Before,
}

/// Optional page window parameters for a sync request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPageRequest {
    /// Traversal direction.
    pub direction: SyncPageDirection,
    /// Optional sequence cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    /// Optional page size limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Optional whole-turn boundary hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_turns: Option<bool>,
}

/// Response mode returned in sync metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncResponseMode {
    /// Full snapshot replacement.
    Snapshot,
    /// Incremental delta since cursor.
    Changes,
}

/// Reason explaining why a sync response returned a snapshot instead of changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncFallbackReason {
    /// Client sent no cursor.
    NoCursor,
    /// Server epoch changed.
    EpochChanged,
    /// Cursor predates retained history.
    CursorExpired,
    /// Pending delta exceeded budget.
    ChangesTooLarge,
}

/// Synchronization metadata returned with sync responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResponseMeta {
    /// Snapshot or incremental changes mode.
    pub mode: SyncResponseMode,
    /// Active server epoch.
    pub epoch: String,
    /// Latest sequence number on the server.
    pub head_seq: u64,
    /// Starting sequence number when provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_seq: Option<u64>,
    /// Whether older items exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_older: Option<bool>,
    /// Whether newer items exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_newer: Option<bool>,
    /// Optional fallback reason when `mode` is `snapshot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<SyncFallbackReason>,
}

/// One versioned item removal inside a sync delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionedRemoval {
    /// Identifier of the removed item.
    pub id: String,
    /// Sequence number of the removal.
    pub seq: u64,
}

/// One versioned item upsert inside a sync snapshot or delta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionedItem<T = Value> {
    /// Sequence number of the item version.
    pub seq: u64,
    /// Item value payload.
    pub value: T,
}

/// Collection delta payload carried in sync responses and live updates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncCollectionDelta<T = Value, M = Value> {
    /// Added or updated items.
    pub upserts: Vec<VersionedItem<T>>,
    /// Removed item tombstones.
    pub removals: Vec<VersionedRemoval>,
    /// Optional updated collection metadata.
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    pub meta: Option<M>,
}

/// Collection snapshot payload carried in full sync responses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncCollectionSnapshot<T = Value, M = Value> {
    /// Full set of versioned items.
    pub items: Vec<VersionedItem<T>>,
    /// Collection metadata.
    pub meta: M,
}

/// Arguments for `agent.queue.sync.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentQueueSyncArgs {
    /// Target agent identifier.
    pub agent_id: String,
}

/// Arguments for `workspace.archive.sync.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArchiveSyncArgs {}

/// Arguments for `agent.archive.sync.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentArchiveSyncArgs {
    /// Target workspace identifier.
    pub workspace_id: String,
}

/// Metadata attached to the `agent.queue` sync collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQueueMeta {
    /// Whether queued messages wait for the next prompt.
    pub held: bool,
}

/// Generic request payload for a sync collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRequest<TArgs> {
    /// Correlating request identifier.
    pub request_id: String,
    /// Collection key arguments.
    pub args: TArgs,
    /// Optional live subscription parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<SyncSubscribe>,
    /// Optional incremental cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncCursor>,
    /// Optional page request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<SyncPageRequest>,
}

/// Generic response payload for a sync collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResponsePayload<TMeta = Value> {
    /// Correlating request identifier.
    pub request_id: String,
    /// Active subscription identifier when subscribed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Synchronization metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncResponseMeta>,
    /// Full snapshot payload when `mode == "snapshot"`.
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SyncCollectionSnapshot<Value, TMeta>>,
    /// Incremental delta payload when `mode == "changes"`.
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    pub delta: Option<SyncCollectionDelta<Value, TMeta>>,
    /// Optional error message.
    pub error: Option<String>,
}

/// Generic live update payload for a sync collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncUpdatePayload<TMeta = Value> {
    /// Active subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Active epoch.
    pub epoch: String,
    /// Previous sequence number before this delta.
    pub prev_seq: u64,
    /// New sequence number after this delta.
    pub seq: u64,
    /// Incremental collection delta.
    pub event: SyncCollectionDelta<Value, TMeta>,
}

/// Inbound Session RPC variants for the `Sync` domain (`3` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum SyncInbound {
    /// `agent.queue.sync.request`
    #[serde(rename = "agent.queue.sync.request")]
    AgentQueueSyncRequest(SyncRequest<AgentQueueSyncArgs>),
    /// `workspace.archive.sync.request`
    #[serde(rename = "workspace.archive.sync.request")]
    WorkspaceArchiveSyncRequest(SyncRequest<WorkspaceArchiveSyncArgs>),
    /// `agent.archive.sync.request`
    #[serde(rename = "agent.archive.sync.request")]
    AgentArchiveSyncRequest(SyncRequest<AgentArchiveSyncArgs>),
}

impl SyncInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::AgentQueueSyncRequest(_) => "agent.queue.sync.request",
            Self::WorkspaceArchiveSyncRequest(_) => "workspace.archive.sync.request",
            Self::AgentArchiveSyncRequest(_) => "agent.archive.sync.request",
        }
    }
}

/// Outbound Session RPC variants for the `Sync` domain (`6` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum SyncOutbound {
    /// `agent.queue.sync.response`
    #[serde(rename = "agent.queue.sync.response")]
    AgentQueueSyncResponse {
        /// Response payload.
        payload: SyncResponsePayload<AgentQueueMeta>,
    },
    /// `agent.queue.update`
    #[serde(rename = "agent.queue.update")]
    AgentQueueUpdate {
        /// Update payload.
        payload: SyncUpdatePayload<AgentQueueMeta>,
    },
    /// `workspace.archive.sync.response`
    #[serde(rename = "workspace.archive.sync.response")]
    WorkspaceArchiveSyncResponse {
        /// Response payload.
        payload: SyncResponsePayload,
    },
    /// `workspace.archive.update`
    #[serde(rename = "workspace.archive.update")]
    WorkspaceArchiveUpdate {
        /// Update payload.
        payload: SyncUpdatePayload,
    },
    /// `agent.archive.sync.response`
    #[serde(rename = "agent.archive.sync.response")]
    AgentArchiveSyncResponse {
        /// Response payload.
        payload: SyncResponsePayload,
    },
    /// `agent.archive.update`
    #[serde(rename = "agent.archive.update")]
    AgentArchiveUpdate {
        /// Update payload.
        payload: SyncUpdatePayload,
    },
}

impl SyncOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::AgentQueueSyncResponse { .. } => "agent.queue.sync.response",
            Self::AgentQueueUpdate { .. } => "agent.queue.update",
            Self::WorkspaceArchiveSyncResponse { .. } => "workspace.archive.sync.response",
            Self::WorkspaceArchiveUpdate { .. } => "workspace.archive.update",
            Self::AgentArchiveSyncResponse { .. } => "agent.archive.sync.response",
            Self::AgentArchiveUpdate { .. } => "agent.archive.update",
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

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<SyncInbound>, WireDecodeError> {
    let msg = match tag {
        "agent.queue.sync.request" => SyncInbound::AgentQueueSyncRequest(parse(raw_json)?),
        "workspace.archive.sync.request" => {
            SyncInbound::WorkspaceArchiveSyncRequest(parse(raw_json)?)
        }
        "agent.archive.sync.request" => SyncInbound::AgentArchiveSyncRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<SyncOutbound>, WireDecodeError> {
    let msg = match tag {
        "agent.queue.sync.response" => SyncOutbound::AgentQueueSyncResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.queue.update" => SyncOutbound::AgentQueueUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.archive.sync.response" => SyncOutbound::WorkspaceArchiveSyncResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.archive.update" => SyncOutbound::WorkspaceArchiveUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.archive.sync.response" => SyncOutbound::AgentArchiveSyncResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "agent.archive.update" => SyncOutbound::AgentArchiveUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

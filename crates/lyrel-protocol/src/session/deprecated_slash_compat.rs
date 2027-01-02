//! Deprecated unimplemented slash-named Session RPC compatibility stubs (`12` inbound / `12` outbound).
//!
//! Preserves exact Paseo `v0.22.4` slash wire tags for removed `chat/*` and `loop/*` operations
//! so mixed-version peers receive structured `not_implemented` responses. Active `schedule/*`
//! messages live in [`crate::session::schedules`]. New Lyrel extensions must never use slash
//! naming; see [`crate::extension_tags::validate_lyrel_extension_tag`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

// COMPAT(chatRooms): retained after v0.3.0 removal; remove after 2027-02-09.
// COMPAT(agentLoops): retained after v0.3.0 removal; remove after 2027-02-09.

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`DeprecatedSlashCompatInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "chat/create",
    "chat/list",
    "chat/inspect",
    "chat/delete",
    "chat/post",
    "chat/read",
    "chat/wait",
    "loop/run",
    "loop/list",
    "loop/inspect",
    "loop/logs",
    "loop/stop",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`DeprecatedSlashCompatOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "chat/create/response",
    "chat/list/response",
    "chat/inspect/response",
    "chat/delete/response",
    "chat/post/response",
    "chat/read/response",
    "chat/wait/response",
    "loop/run/response",
    "loop/list/response",
    "loop/inspect/response",
    "loop/logs/response",
    "loop/stop/response",
];

/// Simple request carrying only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeprecatedSlashSimpleRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `chat/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Chat room name.
    pub name: String,
    /// Optional room purpose description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

/// Request payload for `chat/inspect` and `chat/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRoomRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Chat room name or identifier.
    pub room: String,
}

/// Request payload for `chat/post`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPostRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Chat room name or identifier.
    pub room: String,
    /// Message body text.
    pub body: String,
    /// Optional author agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_agent_id: Option<String>,
    /// Optional parent message identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
}

/// Request payload for `chat/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatReadRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Chat room name or identifier.
    pub room: String,
    /// Optional maximum message count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Optional cursor timestamp or message id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Optional author agent filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_agent_id: Option<String>,
}

/// Request payload for `chat/wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatWaitRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Chat room name or identifier.
    pub room: String,
    /// Optional message id cursor to wait after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_message_id: Option<String>,
    /// Optional wait timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Request payload for `loop/run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopRunRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Task prompt for each loop iteration.
    pub prompt: String,
    /// Working directory path.
    pub cwd: String,
    /// Optional default provider identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional default model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional default mode identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Optional worker provider identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_provider: Option<String>,
    /// Optional worker model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_model: Option<String>,
    /// Optional verifier provider identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_provider: Option<String>,
    /// Optional verifier model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_model: Option<String>,
    /// Optional verifier mode identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_mode_id: Option<String>,
    /// Optional verifier prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_prompt: Option<String>,
    /// Optional shell verification commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_checks: Option<Vec<String>>,
    /// Optional auto-archive toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<bool>,
    /// Optional loop display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional delay between iterations in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_ms: Option<u64>,
    /// Optional max iteration count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u64>,
    /// Optional max total runtime in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_time_ms: Option<u64>,
}

/// Request payload carrying `requestId` and loop `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopIdRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Loop identifier.
    pub id: String,
}

/// Request payload for `loop/logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopLogsRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Loop identifier.
    pub id: String,
    /// Optional log sequence cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
}

/// Inbound Session RPC variants for the `DeprecatedSlashCompat` domain (`12` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum DeprecatedSlashCompatInbound {
    /// `chat/create`
    #[serde(rename = "chat/create")]
    ChatCreate(ChatCreateRequest),
    /// `chat/list`
    #[serde(rename = "chat/list")]
    ChatList(DeprecatedSlashSimpleRequest),
    /// `chat/inspect`
    #[serde(rename = "chat/inspect")]
    ChatInspect(ChatRoomRequest),
    /// `chat/delete`
    #[serde(rename = "chat/delete")]
    ChatDelete(ChatRoomRequest),
    /// `chat/post`
    #[serde(rename = "chat/post")]
    ChatPost(ChatPostRequest),
    /// `chat/read`
    #[serde(rename = "chat/read")]
    ChatRead(ChatReadRequest),
    /// `chat/wait`
    #[serde(rename = "chat/wait")]
    ChatWait(ChatWaitRequest),
    /// `loop/run`
    #[serde(rename = "loop/run")]
    LoopRun(Box<LoopRunRequest>),
    /// `loop/list`
    #[serde(rename = "loop/list")]
    LoopList(DeprecatedSlashSimpleRequest),
    /// `loop/inspect`
    #[serde(rename = "loop/inspect")]
    LoopInspect(LoopIdRequest),
    /// `loop/logs`
    #[serde(rename = "loop/logs")]
    LoopLogs(LoopLogsRequest),
    /// `loop/stop`
    #[serde(rename = "loop/stop")]
    LoopStop(LoopIdRequest),
}

impl DeprecatedSlashCompatInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ChatCreate(_) => "chat/create",
            Self::ChatList(_) => "chat/list",
            Self::ChatInspect(_) => "chat/inspect",
            Self::ChatDelete(_) => "chat/delete",
            Self::ChatPost(_) => "chat/post",
            Self::ChatRead(_) => "chat/read",
            Self::ChatWait(_) => "chat/wait",
            Self::LoopRun(_) => "loop/run",
            Self::LoopList(_) => "loop/list",
            Self::LoopInspect(_) => "loop/inspect",
            Self::LoopLogs(_) => "loop/logs",
            Self::LoopStop(_) => "loop/stop",
        }
    }
}

/// Outbound Session RPC variants for the `DeprecatedSlashCompat` domain (`12` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum DeprecatedSlashCompatOutbound {
    /// `chat/create/response`
    #[serde(rename = "chat/create/response")]
    ChatCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/list/response`
    #[serde(rename = "chat/list/response")]
    ChatListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/inspect/response`
    #[serde(rename = "chat/inspect/response")]
    ChatInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/delete/response`
    #[serde(rename = "chat/delete/response")]
    ChatDeleteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/post/response`
    #[serde(rename = "chat/post/response")]
    ChatPostResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/read/response`
    #[serde(rename = "chat/read/response")]
    ChatReadResponse {
        /// Response payload.
        payload: Value,
    },
    /// `chat/wait/response`
    #[serde(rename = "chat/wait/response")]
    ChatWaitResponse {
        /// Response payload.
        payload: Value,
    },
    /// `loop/run/response`
    #[serde(rename = "loop/run/response")]
    LoopRunResponse {
        /// Response payload.
        payload: Value,
    },
    /// `loop/list/response`
    #[serde(rename = "loop/list/response")]
    LoopListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `loop/inspect/response`
    #[serde(rename = "loop/inspect/response")]
    LoopInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `loop/logs/response`
    #[serde(rename = "loop/logs/response")]
    LoopLogsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `loop/stop/response`
    #[serde(rename = "loop/stop/response")]
    LoopStopResponse {
        /// Response payload.
        payload: Value,
    },
}

impl DeprecatedSlashCompatOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ChatCreateResponse { .. } => "chat/create/response",
            Self::ChatListResponse { .. } => "chat/list/response",
            Self::ChatInspectResponse { .. } => "chat/inspect/response",
            Self::ChatDeleteResponse { .. } => "chat/delete/response",
            Self::ChatPostResponse { .. } => "chat/post/response",
            Self::ChatReadResponse { .. } => "chat/read/response",
            Self::ChatWaitResponse { .. } => "chat/wait/response",
            Self::LoopRunResponse { .. } => "loop/run/response",
            Self::LoopListResponse { .. } => "loop/list/response",
            Self::LoopInspectResponse { .. } => "loop/inspect/response",
            Self::LoopLogsResponse { .. } => "loop/logs/response",
            Self::LoopStopResponse { .. } => "loop/stop/response",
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
) -> Result<Option<DeprecatedSlashCompatInbound>, WireDecodeError> {
    let msg = match tag {
        "chat/create" => DeprecatedSlashCompatInbound::ChatCreate(parse(raw_json)?),
        "chat/list" => DeprecatedSlashCompatInbound::ChatList(parse(raw_json)?),
        "chat/inspect" => DeprecatedSlashCompatInbound::ChatInspect(parse(raw_json)?),
        "chat/delete" => DeprecatedSlashCompatInbound::ChatDelete(parse(raw_json)?),
        "chat/post" => DeprecatedSlashCompatInbound::ChatPost(parse(raw_json)?),
        "chat/read" => DeprecatedSlashCompatInbound::ChatRead(parse(raw_json)?),
        "chat/wait" => DeprecatedSlashCompatInbound::ChatWait(parse(raw_json)?),
        "loop/run" => DeprecatedSlashCompatInbound::LoopRun(Box::new(parse(raw_json)?)),
        "loop/list" => DeprecatedSlashCompatInbound::LoopList(parse(raw_json)?),
        "loop/inspect" => DeprecatedSlashCompatInbound::LoopInspect(parse(raw_json)?),
        "loop/logs" => DeprecatedSlashCompatInbound::LoopLogs(parse(raw_json)?),
        "loop/stop" => DeprecatedSlashCompatInbound::LoopStop(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<DeprecatedSlashCompatOutbound>, WireDecodeError> {
    let msg = match tag {
        "chat/create/response" => DeprecatedSlashCompatOutbound::ChatCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/list/response" => DeprecatedSlashCompatOutbound::ChatListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/inspect/response" => DeprecatedSlashCompatOutbound::ChatInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/delete/response" => DeprecatedSlashCompatOutbound::ChatDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/post/response" => DeprecatedSlashCompatOutbound::ChatPostResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/read/response" => DeprecatedSlashCompatOutbound::ChatReadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/wait/response" => DeprecatedSlashCompatOutbound::ChatWaitResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/run/response" => DeprecatedSlashCompatOutbound::LoopRunResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/list/response" => DeprecatedSlashCompatOutbound::LoopListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/inspect/response" => DeprecatedSlashCompatOutbound::LoopInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/logs/response" => DeprecatedSlashCompatOutbound::LoopLogsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/stop/response" => DeprecatedSlashCompatOutbound::LoopStopResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

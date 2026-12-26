//! Legacy slash-named Session RPC domain (`21` inbound / `21` outbound).
//!
//! Preserves exact Paseo `v0.22.4` slash wire tags for `chat/*`, `schedule/*`, and `loop/*`
//! for mixed-version compatibility. New Lyrel extensions must never use slash naming; see
//! [`crate::compat::validate_lyrel_extension_tag`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

// COMPAT(chatRooms): retained after v0.3.0 removal; remove after 2027-02-09.
// COMPAT(agentLoops): retained after v0.3.0 removal; remove after 2027-02-09.
// COMPAT(scheduleEveryMs): legacy interval cadence retained for mixed peers; remove after 2027-01-17.

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`LegacySlashInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "chat/create",
    "chat/list",
    "chat/inspect",
    "chat/delete",
    "chat/post",
    "chat/read",
    "chat/wait",
    "schedule/create",
    "schedule/list",
    "schedule/inspect",
    "schedule/logs",
    "schedule/pause",
    "schedule/resume",
    "schedule/delete",
    "schedule/run-once",
    "schedule/update",
    "loop/run",
    "loop/list",
    "loop/inspect",
    "loop/logs",
    "loop/stop",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`LegacySlashOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "chat/create/response",
    "chat/list/response",
    "chat/inspect/response",
    "chat/delete/response",
    "chat/post/response",
    "chat/read/response",
    "chat/wait/response",
    "schedule/create/response",
    "schedule/list/response",
    "schedule/inspect/response",
    "schedule/logs/response",
    "schedule/pause/response",
    "schedule/resume/response",
    "schedule/delete/response",
    "schedule/run-once/response",
    "schedule/update/response",
    "loop/run/response",
    "loop/list/response",
    "loop/inspect/response",
    "loop/logs/response",
    "loop/stop/response",
];

/// Simple request carrying only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacySimpleRequest {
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

/// Request payload for `schedule/create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Prompt to execute.
    pub prompt: String,
    /// Optional schedule display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Cadence descriptor (`cron`, `once`, or legacy `everyMs`).
    pub cadence: Value,
    /// Target agent descriptor.
    pub target: Value,
    /// Optional maximum number of runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u64>,
    /// Optional ISO expiry timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Optional immediate execution flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_on_create: Option<bool>,
}

/// Request payload carrying `requestId` and `scheduleId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleIdRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Schedule identifier.
    pub schedule_id: String,
}

/// Request payload for `schedule/update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleUpdateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Schedule identifier.
    pub schedule_id: String,
    /// Optional updated schedule name (`null` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional updated prompt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Optional updated cadence descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cadence: Option<Value>,
    /// Optional updated new-agent configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_agent_config: Option<Value>,
    /// Optional updated max run count (`null` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u64>,
    /// Optional updated expiry timestamp (`null` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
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

/// Inbound Session RPC variants for the `LegacySlash` domain (`21` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum LegacySlashInbound {
    /// `chat/create`
    #[serde(rename = "chat/create")]
    ChatCreate(ChatCreateRequest),
    /// `chat/list`
    #[serde(rename = "chat/list")]
    ChatList(LegacySimpleRequest),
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
    /// `schedule/create`
    #[serde(rename = "schedule/create")]
    ScheduleCreate(ScheduleCreateRequest),
    /// `schedule/list`
    #[serde(rename = "schedule/list")]
    ScheduleList(LegacySimpleRequest),
    /// `schedule/inspect`
    #[serde(rename = "schedule/inspect")]
    ScheduleInspect(ScheduleIdRequest),
    /// `schedule/logs`
    #[serde(rename = "schedule/logs")]
    ScheduleLogs(ScheduleIdRequest),
    /// `schedule/pause`
    #[serde(rename = "schedule/pause")]
    SchedulePause(ScheduleIdRequest),
    /// `schedule/resume`
    #[serde(rename = "schedule/resume")]
    ScheduleResume(ScheduleIdRequest),
    /// `schedule/delete`
    #[serde(rename = "schedule/delete")]
    ScheduleDelete(ScheduleIdRequest),
    /// `schedule/run-once`
    #[serde(rename = "schedule/run-once")]
    ScheduleRunOnce(ScheduleIdRequest),
    /// `schedule/update`
    #[serde(rename = "schedule/update")]
    ScheduleUpdate(ScheduleUpdateRequest),
    /// `loop/run`
    #[serde(rename = "loop/run")]
    LoopRun(LoopRunRequest),
    /// `loop/list`
    #[serde(rename = "loop/list")]
    LoopList(LegacySimpleRequest),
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

impl LegacySlashInbound {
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
            Self::ScheduleCreate(_) => "schedule/create",
            Self::ScheduleList(_) => "schedule/list",
            Self::ScheduleInspect(_) => "schedule/inspect",
            Self::ScheduleLogs(_) => "schedule/logs",
            Self::SchedulePause(_) => "schedule/pause",
            Self::ScheduleResume(_) => "schedule/resume",
            Self::ScheduleDelete(_) => "schedule/delete",
            Self::ScheduleRunOnce(_) => "schedule/run-once",
            Self::ScheduleUpdate(_) => "schedule/update",
            Self::LoopRun(_) => "loop/run",
            Self::LoopList(_) => "loop/list",
            Self::LoopInspect(_) => "loop/inspect",
            Self::LoopLogs(_) => "loop/logs",
            Self::LoopStop(_) => "loop/stop",
        }
    }
}

/// Outbound Session RPC variants for the `LegacySlash` domain (`21` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum LegacySlashOutbound {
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
    /// `schedule/create/response`
    #[serde(rename = "schedule/create/response")]
    ScheduleCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/list/response`
    #[serde(rename = "schedule/list/response")]
    ScheduleListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/inspect/response`
    #[serde(rename = "schedule/inspect/response")]
    ScheduleInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/logs/response`
    #[serde(rename = "schedule/logs/response")]
    ScheduleLogsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/pause/response`
    #[serde(rename = "schedule/pause/response")]
    SchedulePauseResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/resume/response`
    #[serde(rename = "schedule/resume/response")]
    ScheduleResumeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/delete/response`
    #[serde(rename = "schedule/delete/response")]
    ScheduleDeleteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/run-once/response`
    #[serde(rename = "schedule/run-once/response")]
    ScheduleRunOnceResponse {
        /// Response payload.
        payload: Value,
    },
    /// `schedule/update/response`
    #[serde(rename = "schedule/update/response")]
    ScheduleUpdateResponse {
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

impl LegacySlashOutbound {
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
            Self::ScheduleCreateResponse { .. } => "schedule/create/response",
            Self::ScheduleListResponse { .. } => "schedule/list/response",
            Self::ScheduleInspectResponse { .. } => "schedule/inspect/response",
            Self::ScheduleLogsResponse { .. } => "schedule/logs/response",
            Self::SchedulePauseResponse { .. } => "schedule/pause/response",
            Self::ScheduleResumeResponse { .. } => "schedule/resume/response",
            Self::ScheduleDeleteResponse { .. } => "schedule/delete/response",
            Self::ScheduleRunOnceResponse { .. } => "schedule/run-once/response",
            Self::ScheduleUpdateResponse { .. } => "schedule/update/response",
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
) -> Result<Option<LegacySlashInbound>, WireDecodeError> {
    let msg = match tag {
        "chat/create" => LegacySlashInbound::ChatCreate(parse(raw_json)?),
        "chat/list" => LegacySlashInbound::ChatList(parse(raw_json)?),
        "chat/inspect" => LegacySlashInbound::ChatInspect(parse(raw_json)?),
        "chat/delete" => LegacySlashInbound::ChatDelete(parse(raw_json)?),
        "chat/post" => LegacySlashInbound::ChatPost(parse(raw_json)?),
        "chat/read" => LegacySlashInbound::ChatRead(parse(raw_json)?),
        "chat/wait" => LegacySlashInbound::ChatWait(parse(raw_json)?),
        "schedule/create" => LegacySlashInbound::ScheduleCreate(parse(raw_json)?),
        "schedule/list" => LegacySlashInbound::ScheduleList(parse(raw_json)?),
        "schedule/inspect" => LegacySlashInbound::ScheduleInspect(parse(raw_json)?),
        "schedule/logs" => LegacySlashInbound::ScheduleLogs(parse(raw_json)?),
        "schedule/pause" => LegacySlashInbound::SchedulePause(parse(raw_json)?),
        "schedule/resume" => LegacySlashInbound::ScheduleResume(parse(raw_json)?),
        "schedule/delete" => LegacySlashInbound::ScheduleDelete(parse(raw_json)?),
        "schedule/run-once" => LegacySlashInbound::ScheduleRunOnce(parse(raw_json)?),
        "schedule/update" => LegacySlashInbound::ScheduleUpdate(parse(raw_json)?),
        "loop/run" => LegacySlashInbound::LoopRun(parse(raw_json)?),
        "loop/list" => LegacySlashInbound::LoopList(parse(raw_json)?),
        "loop/inspect" => LegacySlashInbound::LoopInspect(parse(raw_json)?),
        "loop/logs" => LegacySlashInbound::LoopLogs(parse(raw_json)?),
        "loop/stop" => LegacySlashInbound::LoopStop(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<LegacySlashOutbound>, WireDecodeError> {
    let msg = match tag {
        "chat/create/response" => LegacySlashOutbound::ChatCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/list/response" => LegacySlashOutbound::ChatListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/inspect/response" => LegacySlashOutbound::ChatInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/delete/response" => LegacySlashOutbound::ChatDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/post/response" => LegacySlashOutbound::ChatPostResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/read/response" => LegacySlashOutbound::ChatReadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "chat/wait/response" => LegacySlashOutbound::ChatWaitResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/create/response" => LegacySlashOutbound::ScheduleCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/list/response" => LegacySlashOutbound::ScheduleListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/inspect/response" => LegacySlashOutbound::ScheduleInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/logs/response" => LegacySlashOutbound::ScheduleLogsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/pause/response" => LegacySlashOutbound::SchedulePauseResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/resume/response" => LegacySlashOutbound::ScheduleResumeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/delete/response" => LegacySlashOutbound::ScheduleDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/run-once/response" => LegacySlashOutbound::ScheduleRunOnceResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/update/response" => LegacySlashOutbound::ScheduleUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/run/response" => LegacySlashOutbound::LoopRunResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/list/response" => LegacySlashOutbound::LoopListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/inspect/response" => LegacySlashOutbound::LoopInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/logs/response" => LegacySlashOutbound::LoopLogsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "loop/stop/response" => LegacySlashOutbound::LoopStopResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

//! Active **Schedule** Session RPC domain (`9` inbound / `9` outbound).
//!
//! Preserves exact Paseo `v0.22.4` slash wire tags (`schedule/*`) for the active
//! cron/one-shot scheduling service. New Lyrel extensions must never use slash naming;
//! see [`crate::extension_tags::validate_lyrel_extension_tag`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

// COMPAT(scheduleEveryMs): legacy interval cadence retained for mixed peers; remove after 2027-01-17.

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`SchedulesInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "schedule/create",
    "schedule/list",
    "schedule/inspect",
    "schedule/logs",
    "schedule/pause",
    "schedule/resume",
    "schedule/delete",
    "schedule/run-once",
    "schedule/update",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`SchedulesOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "schedule/create/response",
    "schedule/list/response",
    "schedule/inspect/response",
    "schedule/logs/response",
    "schedule/pause/response",
    "schedule/resume/response",
    "schedule/delete/response",
    "schedule/run-once/response",
    "schedule/update/response",
];

/// Simple request carrying only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Schedule trigger cadence (`cron`, `once`, or legacy `everyMs`).
///
/// UI creation and editing flows use standard 5-field `cron` (or `once`).
/// `EveryMs` is retained only for wire parsing compatibility — see
/// `COMPAT(scheduleEveryMs)` (remove after 2027-01-17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleCadence {
    /// Recurring 5-field cron expression bound to an optional IANA timezone.
    Cron {
        /// Standard 5-field cron expression.
        expression: String,
        /// Optional IANA timezone identifier (defaults to UTC when omitted).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    /// One-shot trigger at an ISO-8601 timestamp.
    Once {
        /// ISO-8601 execution timestamp.
        #[serde(rename = "runAt")]
        run_at: String,
    },
    /// Legacy fixed-interval cadence retained for mixed-version peers.
    // COMPAT(scheduleEveryMs): retained for wire parsing compatibility; remove after 2027-01-17.
    EveryMs {
        /// Positive interval in milliseconds.
        #[serde(rename = "everyMs")]
        every_ms: u64,
    },
}

impl ScheduleCadence {
    /// Returns `true` when this cadence uses the deprecated legacy `everyMs` interval form.
    pub const fn is_legacy_every_ms(&self) -> bool {
        matches!(self, Self::EveryMs { .. })
    }

    /// Performs basic structural validation on this cadence descriptor.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Cron {
                expression,
                timezone,
            } => {
                if expression.trim().is_empty() {
                    return Err("schedule cron expression must not be empty");
                }
                if let Some(tz) = timezone
                    && tz.trim().is_empty()
                {
                    return Err("schedule cron timezone must not be empty when specified");
                }
                Ok(())
            }
            Self::Once { run_at } => {
                if run_at.trim().is_empty() {
                    return Err("schedule once runAt timestamp must not be empty");
                }
                Ok(())
            }
            Self::EveryMs { every_ms } => {
                if *every_ms == 0 {
                    return Err("schedule everyMs interval must be greater than zero");
                }
                Ok(())
            }
        }
    }
}

/// Lifecycle state of a persisted schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    /// Eligible to fire on its next scheduled time.
    Active,
    /// Temporarily paused by the user.
    Paused,
    /// Finished (reached `maxRuns`, `expiresAt`, one-shot completion, or permanent target loss).
    Completed,
}

/// Target agent descriptor executed when a schedule fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTarget {
    /// Send the prompt to an existing agent session.
    #[serde(rename_all = "camelCase")]
    ExistingAgent {
        /// Target agent identifier.
        agent_id: String,
    },
    /// Spawn a new agent session for each scheduled run.
    #[serde(rename_all = "camelCase")]
    NewAgent {
        /// Working directory for the spawned agent.
        cwd: String,
        /// Optional provider identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// Optional model identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Optional mode identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode_id: Option<String>,
    },
}

/// Serializable summary of a persisted schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRecord {
    /// Stable 8-hex schedule identifier.
    pub id: String,
    /// Optional human-readable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Prompt executed when the schedule triggers.
    pub prompt: String,
    /// Schedule trigger cadence.
    pub cadence: ScheduleCadence,
    /// Target agent configuration.
    pub target: ScheduleTarget,
    /// Current lifecycle status.
    pub status: ScheduleStatus,
    /// Total number of recorded runs so far.
    pub run_count: u64,
    /// Optional maximum run cap (loop convergence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u64>,
    /// Optional ISO-8601 expiry timestamp (loop convergence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Whether spawned agents are archived upon completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_on_finish: Option<bool>,
    /// Next scheduled ISO-8601 execution timestamp, if active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    /// Timestamp of the most recent run attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    /// Error summary from the most recent failure, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Single execution log entry for a schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunLogEntry {
    /// Unique run identifier.
    pub run_id: String,
    /// Run status (e.g. `"running"`, `"succeeded"`, `"failed"`, `"interrupted"`).
    pub status: String,
    /// ISO-8601 start timestamp.
    pub started_at: String,
    /// Optional ISO-8601 finish timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Optional agent identifier associated with this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional failure message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `schedule/list/response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Persisted schedules.
    pub schedules: Vec<ScheduleRecord>,
}

/// Payload for `schedule/inspect/response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInspectResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Detailed schedule record.
    pub schedule: ScheduleRecord,
}

/// Payload for `schedule/logs/response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLogsResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Schedule identifier.
    pub schedule_id: String,
    /// Run log entries ordered by recency.
    pub logs: Vec<ScheduleRunLogEntry>,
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
    /// Optional flag to archive spawned agents on completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_on_finish: Option<bool>,
}

impl ScheduleCreateRequest {
    /// Parses and validates the raw wire `cadence` field into a strongly-typed [`ScheduleCadence`].
    pub fn parse_cadence(&self) -> Result<ScheduleCadence, WireDecodeError> {
        let cadence: ScheduleCadence = serde_json::from_value(self.cadence.clone())
            .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
        cadence.validate().map_err(WireDecodeError::malformed)?;
        Ok(cadence)
    }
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
    /// Optional flag to archive spawned agents on completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_on_finish: Option<bool>,
}

impl ScheduleUpdateRequest {
    /// Parses and validates the optional raw wire `cadence` field into a strongly-typed [`ScheduleCadence`].
    pub fn parse_cadence(&self) -> Result<Option<ScheduleCadence>, WireDecodeError> {
        let Some(ref raw) = self.cadence else {
            return Ok(None);
        };
        let cadence: ScheduleCadence = serde_json::from_value(raw.clone())
            .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
        cadence.validate().map_err(WireDecodeError::malformed)?;
        Ok(Some(cadence))
    }
}

/// Inbound Session RPC variants for the `Schedules` domain (`9` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum SchedulesInbound {
    /// `schedule/create`
    #[serde(rename = "schedule/create")]
    ScheduleCreate(ScheduleCreateRequest),
    /// `schedule/list`
    #[serde(rename = "schedule/list")]
    ScheduleList(ScheduleListRequest),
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
}

impl SchedulesInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ScheduleCreate(_) => "schedule/create",
            Self::ScheduleList(_) => "schedule/list",
            Self::ScheduleInspect(_) => "schedule/inspect",
            Self::ScheduleLogs(_) => "schedule/logs",
            Self::SchedulePause(_) => "schedule/pause",
            Self::ScheduleResume(_) => "schedule/resume",
            Self::ScheduleDelete(_) => "schedule/delete",
            Self::ScheduleRunOnce(_) => "schedule/run-once",
            Self::ScheduleUpdate(_) => "schedule/update",
        }
    }
}

/// Outbound Session RPC variants for the `Schedules` domain (`9` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum SchedulesOutbound {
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
}

impl SchedulesOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ScheduleCreateResponse { .. } => "schedule/create/response",
            Self::ScheduleListResponse { .. } => "schedule/list/response",
            Self::ScheduleInspectResponse { .. } => "schedule/inspect/response",
            Self::ScheduleLogsResponse { .. } => "schedule/logs/response",
            Self::SchedulePauseResponse { .. } => "schedule/pause/response",
            Self::ScheduleResumeResponse { .. } => "schedule/resume/response",
            Self::ScheduleDeleteResponse { .. } => "schedule/delete/response",
            Self::ScheduleRunOnceResponse { .. } => "schedule/run-once/response",
            Self::ScheduleUpdateResponse { .. } => "schedule/update/response",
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
) -> Result<Option<SchedulesInbound>, WireDecodeError> {
    let msg = match tag {
        "schedule/create" => SchedulesInbound::ScheduleCreate(parse(raw_json)?),
        "schedule/list" => SchedulesInbound::ScheduleList(parse(raw_json)?),
        "schedule/inspect" => SchedulesInbound::ScheduleInspect(parse(raw_json)?),
        "schedule/logs" => SchedulesInbound::ScheduleLogs(parse(raw_json)?),
        "schedule/pause" => SchedulesInbound::SchedulePause(parse(raw_json)?),
        "schedule/resume" => SchedulesInbound::ScheduleResume(parse(raw_json)?),
        "schedule/delete" => SchedulesInbound::ScheduleDelete(parse(raw_json)?),
        "schedule/run-once" => SchedulesInbound::ScheduleRunOnce(parse(raw_json)?),
        "schedule/update" => SchedulesInbound::ScheduleUpdate(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<SchedulesOutbound>, WireDecodeError> {
    let msg = match tag {
        "schedule/create/response" => SchedulesOutbound::ScheduleCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/list/response" => SchedulesOutbound::ScheduleListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/inspect/response" => SchedulesOutbound::ScheduleInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/logs/response" => SchedulesOutbound::ScheduleLogsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/pause/response" => SchedulesOutbound::SchedulePauseResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/resume/response" => SchedulesOutbound::ScheduleResumeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/delete/response" => SchedulesOutbound::ScheduleDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/run-once/response" => SchedulesOutbound::ScheduleRunOnceResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "schedule/update/response" => SchedulesOutbound::ScheduleUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

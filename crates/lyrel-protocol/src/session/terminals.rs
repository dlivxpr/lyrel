//! Terminals Session RPC domain (`10` inbound / `9` outbound).
//!
//! Only `terminal.rename.request` / `terminal.rename.response` use dotted naming;
//! all other terminal RPCs preserve legacy flat `snake_case` tags.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`TerminalsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "list_terminals_request",
    "subscribe_terminals_request",
    "unsubscribe_terminals_request",
    "create_terminal_request",
    "terminal.rename.request",
    "subscribe_terminal_request",
    "unsubscribe_terminal_request",
    "terminal_input",
    "kill_terminal_request",
    "capture_terminal_request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`TerminalsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "list_terminals_response",
    "terminals_changed",
    "create_terminal_response",
    "terminal.rename.response",
    "subscribe_terminal_response",
    "kill_terminal_response",
    "capture_terminal_response",
    "terminal_stream_exit",
    "terminal_attention_required",
];

/// Request payload for `list_terminals_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTerminalsRequest {
    /// Optional working directory filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional workspace identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `subscribe_terminals_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTerminalsRequest {
    /// Optional correlating request identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Optional working directory filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional workspace identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Request payload for `unsubscribe_terminals_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeTerminalsRequest {
    /// Optional working directory filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional workspace identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Request payload for `create_terminal_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTerminalRequest {
    /// Working directory path.
    pub cwd: String,
    /// Optional workspace identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Optional terminal display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional owning agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional startup command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Optional startup command arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// Optional initial active color palette.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_colors: Option<Value>,
    /// Optional initial PTY size (`rows`, `cols`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Value>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `terminal.rename.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameTerminalRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
    /// New title.
    pub title: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `subscribe_terminal_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTerminalRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional replay/restore policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Value>,
}

/// Request payload for `unsubscribe_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeTerminalRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
}

/// Terminal input client message union.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TerminalClientMessage {
    /// Raw UTF-8 keyboard input.
    Input {
        /// Keystroke bytes encoded as UTF-8.
        data: String,
    },
    /// PTY resize notification.
    Resize {
        /// Row count.
        rows: f64,
        /// Column count.
        cols: f64,
        /// Optional ownership intent (`"claim"` or `"update"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
    },
    /// Mouse event forwarded to PTY.
    Mouse {
        /// Row coordinate.
        row: f64,
        /// Column coordinate.
        col: f64,
        /// Button code.
        button: f64,
        /// Action (`"down"`, `"up"`, or `"move"`).
        action: String,
    },
    /// Palette update notification.
    #[serde(rename_all = "camelCase")]
    Palette {
        /// Default colors payload.
        default_colors: Value,
        /// Optional ownership intent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
    },
}

/// Request payload for `terminal_input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInputRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
    /// Client terminal message.
    pub message: TerminalClientMessage,
}

/// Request payload for `kill_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillTerminalRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `capture_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTerminalRequest {
    /// Target terminal identifier.
    pub terminal_id: String,
    /// Optional start line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    /// Optional end line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    /// Whether to strip ANSI escape sequences (defaults to `true`).
    #[serde(default = "default_true")]
    pub strip_ansi: bool,
    /// Correlating request identifier.
    pub request_id: String,
}

const fn default_true() -> bool {
    true
}

/// Inbound Session RPC variants for the `Terminals` domain (`10` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum TerminalsInbound {
    /// `list_terminals_request`
    #[serde(rename = "list_terminals_request")]
    ListTerminalsRequest(ListTerminalsRequest),
    /// `subscribe_terminals_request`
    #[serde(rename = "subscribe_terminals_request")]
    SubscribeTerminalsRequest(SubscribeTerminalsRequest),
    /// `unsubscribe_terminals_request`
    #[serde(rename = "unsubscribe_terminals_request")]
    UnsubscribeTerminalsRequest(UnsubscribeTerminalsRequest),
    /// `create_terminal_request`
    #[serde(rename = "create_terminal_request")]
    CreateTerminalRequest(CreateTerminalRequest),
    /// `terminal.rename.request` (only dotted terminal request in Paseo `v0.22.4`)
    #[serde(rename = "terminal.rename.request")]
    RenameTerminalRequest(RenameTerminalRequest),
    /// `subscribe_terminal_request`
    #[serde(rename = "subscribe_terminal_request")]
    SubscribeTerminalRequest(SubscribeTerminalRequest),
    /// `unsubscribe_terminal_request`
    #[serde(rename = "unsubscribe_terminal_request")]
    UnsubscribeTerminalRequest(UnsubscribeTerminalRequest),
    /// `terminal_input`
    #[serde(rename = "terminal_input")]
    TerminalInput(TerminalInputRequest),
    /// `kill_terminal_request`
    #[serde(rename = "kill_terminal_request")]
    KillTerminalRequest(KillTerminalRequest),
    /// `capture_terminal_request`
    #[serde(rename = "capture_terminal_request")]
    CaptureTerminalRequest(CaptureTerminalRequest),
}

impl TerminalsInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListTerminalsRequest(_) => "list_terminals_request",
            Self::SubscribeTerminalsRequest(_) => "subscribe_terminals_request",
            Self::UnsubscribeTerminalsRequest(_) => "unsubscribe_terminals_request",
            Self::CreateTerminalRequest(_) => "create_terminal_request",
            Self::RenameTerminalRequest(_) => "terminal.rename.request",
            Self::SubscribeTerminalRequest(_) => "subscribe_terminal_request",
            Self::UnsubscribeTerminalRequest(_) => "unsubscribe_terminal_request",
            Self::TerminalInput(_) => "terminal_input",
            Self::KillTerminalRequest(_) => "kill_terminal_request",
            Self::CaptureTerminalRequest(_) => "capture_terminal_request",
        }
    }
}

/// Outbound Session RPC variants for the `Terminals` domain (`9` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum TerminalsOutbound {
    /// `list_terminals_response`
    #[serde(rename = "list_terminals_response")]
    ListTerminalsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `terminals_changed`
    #[serde(rename = "terminals_changed")]
    TerminalsChanged {
        /// Event payload.
        payload: Value,
    },
    /// `create_terminal_response`
    #[serde(rename = "create_terminal_response")]
    CreateTerminalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `terminal.rename.response`
    #[serde(rename = "terminal.rename.response")]
    RenameTerminalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `subscribe_terminal_response`
    #[serde(rename = "subscribe_terminal_response")]
    SubscribeTerminalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `kill_terminal_response`
    #[serde(rename = "kill_terminal_response")]
    KillTerminalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `capture_terminal_response`
    #[serde(rename = "capture_terminal_response")]
    CaptureTerminalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `terminal_stream_exit`
    #[serde(rename = "terminal_stream_exit")]
    TerminalStreamExit {
        /// Event payload.
        payload: Value,
    },
    /// `terminal_attention_required`
    #[serde(rename = "terminal_attention_required")]
    TerminalAttentionRequired {
        /// Notification payload.
        payload: Value,
    },
}

impl TerminalsOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListTerminalsResponse { .. } => "list_terminals_response",
            Self::TerminalsChanged { .. } => "terminals_changed",
            Self::CreateTerminalResponse { .. } => "create_terminal_response",
            Self::RenameTerminalResponse { .. } => "terminal.rename.response",
            Self::SubscribeTerminalResponse { .. } => "subscribe_terminal_response",
            Self::KillTerminalResponse { .. } => "kill_terminal_response",
            Self::CaptureTerminalResponse { .. } => "capture_terminal_response",
            Self::TerminalStreamExit { .. } => "terminal_stream_exit",
            Self::TerminalAttentionRequired { .. } => "terminal_attention_required",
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
) -> Result<Option<TerminalsInbound>, WireDecodeError> {
    let msg = match tag {
        "list_terminals_request" => TerminalsInbound::ListTerminalsRequest(parse(raw_json)?),
        "subscribe_terminals_request" => {
            TerminalsInbound::SubscribeTerminalsRequest(parse(raw_json)?)
        }
        "unsubscribe_terminals_request" => {
            TerminalsInbound::UnsubscribeTerminalsRequest(parse(raw_json)?)
        }
        "create_terminal_request" => TerminalsInbound::CreateTerminalRequest(parse(raw_json)?),
        "terminal.rename.request" => TerminalsInbound::RenameTerminalRequest(parse(raw_json)?),
        "subscribe_terminal_request" => {
            TerminalsInbound::SubscribeTerminalRequest(parse(raw_json)?)
        }
        "unsubscribe_terminal_request" => {
            TerminalsInbound::UnsubscribeTerminalRequest(parse(raw_json)?)
        }
        "terminal_input" => TerminalsInbound::TerminalInput(parse(raw_json)?),
        "kill_terminal_request" => TerminalsInbound::KillTerminalRequest(parse(raw_json)?),
        "capture_terminal_request" => TerminalsInbound::CaptureTerminalRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<TerminalsOutbound>, WireDecodeError> {
    let msg = match tag {
        "list_terminals_response" => TerminalsOutbound::ListTerminalsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "terminals_changed" => TerminalsOutbound::TerminalsChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "create_terminal_response" => TerminalsOutbound::CreateTerminalResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "terminal.rename.response" => TerminalsOutbound::RenameTerminalResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "subscribe_terminal_response" => TerminalsOutbound::SubscribeTerminalResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "kill_terminal_response" => TerminalsOutbound::KillTerminalResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "capture_terminal_response" => TerminalsOutbound::CaptureTerminalResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "terminal_stream_exit" => TerminalsOutbound::TerminalStreamExit {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "terminal_attention_required" => TerminalsOutbound::TerminalAttentionRequired {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

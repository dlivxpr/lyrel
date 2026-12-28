//! Authentication Session RPC domain (`7` inbound / `9` outbound).
//!
//! Covers authentication source discovery, interactive sign-in attempts, input submission,
//! cancellation, disconnection, and credential revocation.

use serde::{Deserialize, Serialize};

use crate::validation::WireDecodeError;

/// Connection status of an authentication source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthenticationSourceStatus {
    /// Source has valid credentials connected.
    Connected,
    /// Source is currently disconnected.
    Disconnected,
    /// Source requires interactive attention or re-authentication.
    NeedsAttention,
    /// Source credentials were revoked.
    Revoked,
    /// Status could not be determined.
    Unknown,
}

/// Interactive sign-in method kind advertised by an authentication source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthenticationMethodKind {
    /// Browser OAuth flow.
    Oauth,
    /// Device authorization code flow.
    DeviceCode,
    /// Direct API key entry.
    ApiKey,
    /// Multi-step interactive prompt flow.
    Interactive,
    /// External CLI or system login flow.
    External,
    /// Bearer or personal access token flow.
    Token,
}

/// One selectable login method exposed by an authentication source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationMethod {
    /// Method identifier unique within its source.
    pub id: String,
    /// Human-readable method label.
    pub label: String,
    /// Method flow kind.
    pub kind: AuthenticationMethodKind,
    /// Optional helper description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether this method must be started from a local client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_local_client: Option<bool>,
}

/// Descriptor for an authentication source registered by a plugin or built-in module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationSource {
    /// Unique authentication source identifier.
    pub id: String,
    /// Owning plugin or built-in module identifier.
    pub plugin_id: String,
    /// Human-readable display label.
    pub label: String,
    /// Current connection status.
    pub status: AuthenticationSourceStatus,
    /// Optional source description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional connected account display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    /// Available interactive sign-in methods.
    pub methods: Vec<AuthenticationMethod>,
    /// Optional RFC-3339 last-updated timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Lifecycle state of an interactive authentication attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthenticationAttemptState {
    /// Waiting for user input or external browser completion.
    Waiting,
    /// Attempt is actively progressing.
    Pending,
    /// Attempt completed and credentials are stored.
    Succeeded,
    /// Attempt failed with an error.
    Failed,
    /// Attempt was cancelled by the user or host.
    Cancelled,
    /// Attempt expired before completion.
    Expired,
}

/// Interactive prompt kind emitted during an authentication attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthenticationPromptKind {
    /// Plain text prompt.
    Text,
    /// Masked secret/password/API-key prompt.
    Secret,
    /// Verification or device code display/entry.
    Code,
    /// Boolean confirmation prompt.
    Confirm,
    /// External URL to open in a browser.
    Url,
}

/// Prompt details attached to a waiting authentication attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationPrompt {
    /// Prompt identifier echoed back in `authentication.input.request`.
    pub id: String,
    /// Prompt kind.
    pub kind: AuthenticationPromptKind,
    /// Short field or action label.
    pub label: String,
    /// Optional explanatory instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional verification or OAuth URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional user code for device authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
    /// Optional input placeholder text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Optional RFC-3339 prompt expiry timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// Snapshot of an interactive authentication attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationAttempt {
    /// Unique attempt identifier.
    pub id: String,
    /// Current attempt state.
    pub state: AuthenticationAttemptState,
    /// Optional owning authentication source identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Optional selected method identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
    /// Optional active prompt when `state` is [`AuthenticationAttemptState::Waiting`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<AuthenticationPrompt>,
    /// Optional status message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional error message when `state` is [`AuthenticationAttemptState::Failed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional RFC-3339 last-updated timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Recoverable structured error returned inside `Authentication` wire responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationWireError {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Optional hint indicating whether retrying may succeed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

/// Response payload for `authentication.list_sources.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationListSourcesResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Registered authentication sources.
    pub sources: Vec<AuthenticationSource>,
    /// Optional subscription identifier when `subscribe: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.start.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationStartResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Created attempt snapshot when accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AuthenticationAttempt>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.observe_attempt.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationObserveAttemptResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Current attempt snapshot if found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AuthenticationAttempt>,
    /// Optional subscription identifier for `authentication.attempt.update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.input.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationInputResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target attempt identifier.
    pub attempt_id: String,
    /// Whether the input was accepted.
    pub accepted: bool,
    /// Optional updated attempt snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AuthenticationAttempt>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.cancel.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationCancelResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target attempt identifier.
    pub attempt_id: String,
    /// Whether cancellation succeeded.
    pub cancelled: bool,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.disconnect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationDisconnectResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target source identifier.
    pub source_id: String,
    /// Whether disconnection succeeded.
    pub disconnected: bool,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Response payload for `authentication.revoke.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationRevokeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target source identifier.
    pub source_id: String,
    /// Whether revocation succeeded.
    pub revoked: bool,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AuthenticationWireError>,
}

/// Update event payload for `authentication.sources.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationSourcesUpdatePayload {
    /// Optional owning subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Updated authentication source list.
    pub sources: Vec<AuthenticationSource>,
}

/// Update event payload for `authentication.attempt.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationAttemptUpdatePayload {
    /// Optional owning subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Updated attempt snapshot.
    pub attempt: AuthenticationAttempt,
}

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`AuthenticationInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "authentication.list_sources.request",
    "authentication.start.request",
    "authentication.observe_attempt.request",
    "authentication.input.request",
    "authentication.cancel.request",
    "authentication.disconnect.request",
    "authentication.revoke.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`AuthenticationOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "authentication.list_sources.response",
    "authentication.start.response",
    "authentication.observe_attempt.response",
    "authentication.input.response",
    "authentication.cancel.response",
    "authentication.disconnect.response",
    "authentication.revoke.response",
    "authentication.sources.update",
    "authentication.attempt.update",
];

/// Request payload for `authentication.list_sources.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationListSourcesRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional flag to subscribe for source updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<bool>,
}

/// Request payload for `authentication.start.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationStartRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication source identifier.
    pub source_id: String,
    /// Selected authentication method identifier.
    pub method_id: String,
    /// Optional hint indicating a local client connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_local_client: Option<bool>,
}

/// Request payload for `authentication.observe_attempt.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationObserveAttemptRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication attempt identifier.
    pub attempt_id: String,
}

/// Request payload for `authentication.input.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationInputRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication attempt identifier.
    pub attempt_id: String,
    /// Prompt identifier being answered.
    pub prompt_id: String,
    /// Submitted value.
    pub value: String,
}

/// Request payload for `authentication.cancel.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationCancelRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication attempt identifier.
    pub attempt_id: String,
}

/// Request payload for `authentication.disconnect.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationDisconnectRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication source identifier.
    pub source_id: String,
}

/// Request payload for `authentication.revoke.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationRevokeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target authentication source identifier.
    pub source_id: String,
}

/// Inbound Session RPC variants for the `Authentication` domain (`7` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AuthenticationInbound {
    /// `authentication.list_sources.request`
    #[serde(rename = "authentication.list_sources.request")]
    ListSourcesRequest(AuthenticationListSourcesRequest),
    /// `authentication.start.request`
    #[serde(rename = "authentication.start.request")]
    StartRequest(AuthenticationStartRequest),
    /// `authentication.observe_attempt.request`
    #[serde(rename = "authentication.observe_attempt.request")]
    ObserveAttemptRequest(AuthenticationObserveAttemptRequest),
    /// `authentication.input.request`
    #[serde(rename = "authentication.input.request")]
    InputRequest(AuthenticationInputRequest),
    /// `authentication.cancel.request`
    #[serde(rename = "authentication.cancel.request")]
    CancelRequest(AuthenticationCancelRequest),
    /// `authentication.disconnect.request`
    #[serde(rename = "authentication.disconnect.request")]
    DisconnectRequest(AuthenticationDisconnectRequest),
    /// `authentication.revoke.request`
    #[serde(rename = "authentication.revoke.request")]
    RevokeRequest(AuthenticationRevokeRequest),
}

impl AuthenticationInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListSourcesRequest(_) => "authentication.list_sources.request",
            Self::StartRequest(_) => "authentication.start.request",
            Self::ObserveAttemptRequest(_) => "authentication.observe_attempt.request",
            Self::InputRequest(_) => "authentication.input.request",
            Self::CancelRequest(_) => "authentication.cancel.request",
            Self::DisconnectRequest(_) => "authentication.disconnect.request",
            Self::RevokeRequest(_) => "authentication.revoke.request",
        }
    }
}

/// Outbound Session RPC variants for the `Authentication` domain (`9` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AuthenticationOutbound {
    /// `authentication.list_sources.response`
    #[serde(rename = "authentication.list_sources.response")]
    ListSourcesResponse {
        /// Response payload.
        payload: AuthenticationListSourcesResponsePayload,
    },
    /// `authentication.start.response`
    #[serde(rename = "authentication.start.response")]
    StartResponse {
        /// Response payload.
        payload: AuthenticationStartResponsePayload,
    },
    /// `authentication.observe_attempt.response`
    #[serde(rename = "authentication.observe_attempt.response")]
    ObserveAttemptResponse {
        /// Response payload.
        payload: AuthenticationObserveAttemptResponsePayload,
    },
    /// `authentication.input.response`
    #[serde(rename = "authentication.input.response")]
    InputResponse {
        /// Response payload.
        payload: AuthenticationInputResponsePayload,
    },
    /// `authentication.cancel.response`
    #[serde(rename = "authentication.cancel.response")]
    CancelResponse {
        /// Response payload.
        payload: AuthenticationCancelResponsePayload,
    },
    /// `authentication.disconnect.response`
    #[serde(rename = "authentication.disconnect.response")]
    DisconnectResponse {
        /// Response payload.
        payload: AuthenticationDisconnectResponsePayload,
    },
    /// `authentication.revoke.response`
    #[serde(rename = "authentication.revoke.response")]
    RevokeResponse {
        /// Response payload.
        payload: AuthenticationRevokeResponsePayload,
    },
    /// `authentication.sources.update`
    #[serde(rename = "authentication.sources.update")]
    SourcesUpdate {
        /// Update payload.
        payload: AuthenticationSourcesUpdatePayload,
    },
    /// `authentication.attempt.update`
    #[serde(rename = "authentication.attempt.update")]
    AttemptUpdate {
        /// Update payload.
        payload: AuthenticationAttemptUpdatePayload,
    },
}

impl AuthenticationOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListSourcesResponse { .. } => "authentication.list_sources.response",
            Self::StartResponse { .. } => "authentication.start.response",
            Self::ObserveAttemptResponse { .. } => "authentication.observe_attempt.response",
            Self::InputResponse { .. } => "authentication.input.response",
            Self::CancelResponse { .. } => "authentication.cancel.response",
            Self::DisconnectResponse { .. } => "authentication.disconnect.response",
            Self::RevokeResponse { .. } => "authentication.revoke.response",
            Self::SourcesUpdate { .. } => "authentication.sources.update",
            Self::AttemptUpdate { .. } => "authentication.attempt.update",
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
) -> Result<Option<AuthenticationInbound>, WireDecodeError> {
    let msg = match tag {
        "authentication.list_sources.request" => {
            AuthenticationInbound::ListSourcesRequest(parse(raw_json)?)
        }
        "authentication.start.request" => AuthenticationInbound::StartRequest(parse(raw_json)?),
        "authentication.observe_attempt.request" => {
            AuthenticationInbound::ObserveAttemptRequest(parse(raw_json)?)
        }
        "authentication.input.request" => AuthenticationInbound::InputRequest(parse(raw_json)?),
        "authentication.cancel.request" => AuthenticationInbound::CancelRequest(parse(raw_json)?),
        "authentication.disconnect.request" => {
            AuthenticationInbound::DisconnectRequest(parse(raw_json)?)
        }
        "authentication.revoke.request" => AuthenticationInbound::RevokeRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<AuthenticationOutbound>, WireDecodeError> {
    let msg = match tag {
        "authentication.list_sources.response" => AuthenticationOutbound::ListSourcesResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.start.response" => AuthenticationOutbound::StartResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.observe_attempt.response" => {
            AuthenticationOutbound::ObserveAttemptResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "authentication.input.response" => AuthenticationOutbound::InputResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.cancel.response" => AuthenticationOutbound::CancelResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.disconnect.response" => AuthenticationOutbound::DisconnectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.revoke.response" => AuthenticationOutbound::RevokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.sources.update" => AuthenticationOutbound::SourcesUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "authentication.attempt.update" => AuthenticationOutbound::AttemptUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

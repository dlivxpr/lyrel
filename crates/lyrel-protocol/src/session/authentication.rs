//! Authentication Session RPC domain (`7` inbound / `9` outbound).
//!
//! Covers authentication source discovery, interactive sign-in attempts, input submission,
//! cancellation, disconnection, and credential revocation.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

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
        payload: Value,
    },
    /// `authentication.start.response`
    #[serde(rename = "authentication.start.response")]
    StartResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.observe_attempt.response`
    #[serde(rename = "authentication.observe_attempt.response")]
    ObserveAttemptResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.input.response`
    #[serde(rename = "authentication.input.response")]
    InputResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.cancel.response`
    #[serde(rename = "authentication.cancel.response")]
    CancelResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.disconnect.response`
    #[serde(rename = "authentication.disconnect.response")]
    DisconnectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.revoke.response`
    #[serde(rename = "authentication.revoke.response")]
    RevokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `authentication.sources.update`
    #[serde(rename = "authentication.sources.update")]
    SourcesUpdate {
        /// Update payload.
        payload: Value,
    },
    /// `authentication.attempt.update`
    #[serde(rename = "authentication.attempt.update")]
    AttemptUpdate {
        /// Update payload.
        payload: Value,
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

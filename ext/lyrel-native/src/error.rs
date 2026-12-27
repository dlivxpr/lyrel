//! Structured client runtime error codes and JSON serialization helpers.
//!
//! All fallible TSX-facing exports return `Result<_, String>` formatted as
//! `<code>: <json>` so Web builds compiled with `panic = "abort"` never rely
//! on panic catching while preserving machine-readable metadata.

use serde::{Deserialize, Serialize};

/// Stable error code when a non-idempotent write loses its socket before reply.
pub const CODE_DAEMON_CONNECTION_LOST: &str = "DAEMON_CONNECTION_LOST";

/// Stable error code returned on platforms lacking a native capability (e.g. `DesktopDaemon` on Web).
pub const CODE_FEATURE_UNAVAILABLE_ON_PLATFORM: &str = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";

/// Stable error code emitted by NSH capability enforcement.
pub const CODE_ACCESS_DENIED: &str = "ERR_ACCESS_DENIED";

/// Stable error code when a single RPC exceeds its timeout (does NOT imply connection death).
pub const CODE_RPC_TIMEOUT: &str = "RPC_TIMEOUT";

/// Stable error code for server-side `rpc_error` responses.
pub const CODE_RPC_ERROR: &str = "RPC_ERROR";

/// Stable error code when authentication / admission is rejected.
pub const CODE_AUTH_REJECTED: &str = "AUTH_REJECTED";

/// Stable error code for invalid client arguments or state transitions.
pub const CODE_INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";

/// Stable error code for `SecureStore` state machine or persistence failures.
pub const CODE_SECURE_STORE_ERROR: &str = "SECURE_STORE_ERROR";

/// Stable error code for `ReplicaCache` persistence or consistency failures.
pub const CODE_CACHE_ERROR: &str = "CACHE_ERROR";

/// Stable error code for `DesktopDaemon` lifecycle/probing failures.
pub const CODE_DAEMON_MANAGER_ERROR: &str = "DAEMON_MANAGER_ERROR";

/// Stable error code when refusing to kill/replace an external attach-only daemon.
pub const CODE_EXTERNAL_DAEMON_ATTACH_ONLY: &str = "EXTERNAL_DAEMON_ATTACH_ONLY";

/// Structured error envelope encoded into `Result<_, String>` error messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientErrorPayload {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error detail.
    pub message: String,
    /// Explicit delivery outcome (`"unknown"` when a non-idempotent write disconnected mid-flight).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Daemon `server_id` (snake_case key also included inside `server_id` for protocol parity).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    /// Request correlation ID if the error came from an in-flight RPC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Underlying daemon `rpc_error.code`, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_code: Option<String>,
    /// Browser-safe WebSocket close code (e.g. `4002` or `4003` for Relay protected transport).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_code: Option<u16>,
    /// Whether retrying automatically is safe (`false` whenever `outcome == "unknown"`).
    pub retryable: bool,
}

impl ClientErrorPayload {
    /// Formats this structured error as `<code>: <json>` for `Result<_, String>`.
    pub fn to_error_string(&self) -> String {
        match serde_json::to_string(self) {
            Ok(json) => format!("{}: {json}", self.code),
            Err(_) => format!("{}: {}", self.code, self.message),
        }
    }
}

/// Encodes a structured error string with a stable machine-readable code.
pub fn coded_error(code: &str, message: impl Into<String>, retryable: bool) -> String {
    ClientErrorPayload {
        code: code.to_owned(),
        message: message.into(),
        outcome: None,
        server_id: None,
        request_id: None,
        daemon_code: None,
        close_code: None,
        retryable,
    }
    .to_error_string()
}

/// Encodes a structured error associated with a browser-safe Relay client close code
/// (`4002` `ProtectedHandshakeFailed` or `4003` `ProtectedRecordFailed`).
pub fn relay_close_error(code: &str, close_code: u16, message: impl Into<String>) -> String {
    ClientErrorPayload {
        code: code.to_owned(),
        message: format!("close {close_code}: {}", message.into()),
        outcome: None,
        server_id: None,
        request_id: None,
        daemon_code: None,
        close_code: Some(close_code),
        retryable: false,
    }
    .to_error_string()
}

/// Encodes a `DAEMON_CONNECTION_LOST` error for disconnects during non-idempotent writes.
///
/// Guarantees `outcome: "unknown"`, carries `server_id`, and sets `retryable: false`
/// so callers never auto-replay the request.
pub fn connection_lost_error(
    server_id: &str,
    request_id: Option<&str>,
    message: impl Into<String>,
) -> String {
    ClientErrorPayload {
        code: CODE_DAEMON_CONNECTION_LOST.to_owned(),
        message: message.into(),
        outcome: Some("unknown".to_owned()),
        server_id: Some(server_id.to_owned()),
        request_id: request_id.map(ToOwned::to_owned),
        daemon_code: None,
        close_code: None,
        retryable: false,
    }
    .to_error_string()
}

/// Encodes a single-RPC timeout error (distinct from connection death).
pub fn rpc_timeout_error(
    server_id: Option<&str>,
    request_id: Option<&str>,
    timeout_ms: u64,
) -> String {
    ClientErrorPayload {
        code: CODE_RPC_TIMEOUT.to_owned(),
        message: format!("RPC timed out after {timeout_ms}ms; connection remains open"),
        outcome: None,
        server_id: server_id.map(ToOwned::to_owned),
        request_id: request_id.map(ToOwned::to_owned),
        daemon_code: None,
        close_code: None,
        retryable: false,
    }
    .to_error_string()
}

/// Encodes a daemon `rpc_error` response with its original code preserved.
pub fn daemon_rpc_error(
    server_id: Option<&str>,
    request_id: Option<&str>,
    daemon_code: Option<&str>,
    message: impl Into<String>,
) -> String {
    ClientErrorPayload {
        code: CODE_RPC_ERROR.to_owned(),
        message: message.into(),
        outcome: None,
        server_id: server_id.map(ToOwned::to_owned),
        request_id: request_id.map(ToOwned::to_owned),
        daemon_code: daemon_code.map(ToOwned::to_owned),
        close_code: None,
        retryable: false,
    }
    .to_error_string()
}

/// Encodes a platform-unavailable error (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`).
pub fn feature_unavailable_error(feature: &str, detail: &str) -> String {
    coded_error(
        CODE_FEATURE_UNAVAILABLE_ON_PLATFORM,
        format!("{feature}: {detail}"),
        false,
    )
}

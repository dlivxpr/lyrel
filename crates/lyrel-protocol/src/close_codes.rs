//! WebSocket close codes split into separate daemon and relay-client namespaces.
//!
//! Numeric codes `4002` and `4003` carry distinct meanings depending on whether they
//! are sent by the daemon server or by a relay client enforcing protected E2EE framing.
//! Hub-to-daemon relationship closes use [`HUB_CLOSE_CODE_FORBIDDEN`] (`4403`), which is
//! kept outside [`DaemonCloseCode`] because it is emitted by the **Hub**, not the daemon.

/// WebSocket close code emitted by the **Hub** when rejecting a daemon relationship (`4403`).
///
/// Callers MUST inspect the close reason string: when it equals
/// [`HUB_PERMISSION_MISMATCH_REASON`], keep local relationship credentials and retry after
/// reconciling permissions; any other `4403` reason revokes the relationship permanently.
pub const HUB_CLOSE_CODE_FORBIDDEN: u16 = 4403;

/// Exact **Hub** `4403` close reason indicating a recoverable enrollment permission mismatch.
pub const HUB_PERMISSION_MISMATCH_REASON: &str =
    "daemon session permissions do not match enrollment";

/// WebSocket close codes emitted by the daemon server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum DaemonCloseCode {
    /// Daemon process is shutting down gracefully.
    ServerShutdown = 1001,
    /// Protocol or `FrameTransport` (`0x31`) framing error.
    ProtocolError = 1002,
    /// Policy violation (such as invalid `host-route` header or protected-mode mismatch).
    PolicyViolation = 1008,
    /// Inbound WebSocket message exceeded `MAX_WEBSOCKET_MESSAGE_BYTES`.
    MessageTooBig = 1009,
    /// Internal server error (including daemon-side protected record failure).
    InternalError = 1011,
    /// Server is temporarily unable to accept the request or connection.
    TryAgainLater = 1013,
    /// Client failed to complete `hello` before `HELLO_TIMEOUT_MS`.
    HelloTimeout = 4001,
    /// Malformed or invalid `hello` message (distinct from [`RelayClientCloseCode::ProtectedHandshakeFailed`]).
    InvalidHello = 4002,
    /// Unsupported or incompatible protocol version (distinct from [`RelayClientCloseCode::ProtectedRecordFailed`]).
    IncompatibleProtocol = 4003,
    /// Daemon refused or revoked caller authentication/access.
    DaemonAuthFailed = 4401,
}

impl DaemonCloseCode {
    /// Returns the numeric RFC 6455 close code.
    pub const fn code(self) -> u16 {
        self as u16
    }

    /// Resolves a numeric close code within the daemon namespace.
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            1001 => Some(Self::ServerShutdown),
            1002 => Some(Self::ProtocolError),
            1008 => Some(Self::PolicyViolation),
            1009 => Some(Self::MessageTooBig),
            1011 => Some(Self::InternalError),
            1013 => Some(Self::TryAgainLater),
            4001 => Some(Self::HelloTimeout),
            4002 => Some(Self::InvalidHello),
            4003 => Some(Self::IncompatibleProtocol),
            4401 => Some(Self::DaemonAuthFailed),
            _ => None,
        }
    }

    /// Returns a stable variant identifier string.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ServerShutdown => "server_shutdown",
            Self::ProtocolError => "protocol_error",
            Self::PolicyViolation => "policy_violation",
            Self::MessageTooBig => "message_too_big",
            Self::InternalError => "internal_error",
            Self::TryAgainLater => "try_again_later",
            Self::HelloTimeout => "hello_timeout",
            Self::InvalidHello => "invalid_hello",
            Self::IncompatibleProtocol => "incompatible_protocol",
            Self::DaemonAuthFailed => "daemon_auth_failed",
        }
    }

    /// Returns a concise human-readable description of the close code.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::ServerShutdown => "Daemon shutting down",
            Self::ProtocolError => "Protocol or framing error",
            Self::PolicyViolation => "Policy violation",
            Self::MessageTooBig => "WebSocket message exceeds maximum size",
            Self::InternalError => "Internal daemon error",
            Self::TryAgainLater => "Try again later",
            Self::HelloTimeout => "Hello handshake timed out",
            Self::InvalidHello => "Invalid hello message",
            Self::IncompatibleProtocol => "Incompatible protocol version",
            Self::DaemonAuthFailed => "Daemon authentication failed",
        }
    }
}

/// Browser-safe WebSocket close codes emitted by a relay client enforcing Noise `NK` protection.
///
/// Browser WebSocket `close()` accepts only `1000` or `3000..=4999`, so client-side
/// handshake and record failures reuse `4002` and `4003` rather than `1011`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum RelayClientCloseCode {
    /// Protected endpoint security required or re-handshake transcript mismatch.
    ProtectedModeRequired = 1008,
    /// Protected Noise `NK` handshake failed (distinct from [`DaemonCloseCode::InvalidHello`]).
    ProtectedHandshakeFailed = 4002,
    /// Inbound protected record failed AEAD authentication or framing (distinct from [`DaemonCloseCode::IncompatibleProtocol`]).
    ProtectedRecordFailed = 4003,
}

impl RelayClientCloseCode {
    /// Returns the numeric RFC 6455 close code.
    pub const fn code(self) -> u16 {
        self as u16
    }

    /// Resolves a numeric close code within the relay-client namespace.
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            1008 => Some(Self::ProtectedModeRequired),
            4002 => Some(Self::ProtectedHandshakeFailed),
            4003 => Some(Self::ProtectedRecordFailed),
            _ => None,
        }
    }

    /// Returns a stable variant identifier string.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ProtectedModeRequired => "protected_mode_required",
            Self::ProtectedHandshakeFailed => "protected_handshake_failed",
            Self::ProtectedRecordFailed => "protected_record_failed",
        }
    }

    /// Returns a concise human-readable description of the close code.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::ProtectedModeRequired => "Protected endpoint security required",
            Self::ProtectedHandshakeFailed => "Protected handshake failed",
            Self::ProtectedRecordFailed => "Protected record authentication or framing failed",
        }
    }
}

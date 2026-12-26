//! Network tunnel binary frame codec for dedicated tunnel WebSockets.
//!
//! Fixed 16-byte big-endian header:
//! `[version: u8 == 1][frameType: u8 (1..=8)][flags: u16 BE][streamId: u32 BE][payloadLength: u32 BE][reserved: u32 BE == 0]`.

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};

/// Wire version expected in all network tunnel frames.
pub const NETWORK_TUNNEL_PROTOCOL_VERSION: u8 = 1;
/// Fixed header size in bytes for every network tunnel frame.
pub const NETWORK_TUNNEL_HEADER_BYTES: usize = 16;
/// Maximum payload bytes carried in a single `Data` (`3`) frame (`64 KiB`).
pub const NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES: usize = 64 * 1024;
/// Default initial per-stream flow-control window (`512 KiB`).
pub const NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES: u32 = 512 * 1024;
/// Default initial connection-level flow-control window (`4 MiB`).
pub const NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES: u32 = 4 * 1024 * 1024;
/// Maximum allowed flow-control window value (`0x7fffffff`).
pub const NETWORK_TUNNEL_MAX_WINDOW_BYTES: u32 = 0x7fff_ffff;
/// Maximum concurrent open streams permitted per tunnel connection.
pub const NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS: u32 = 256;
/// Maximum UTF-8 byte length of the target hostname in an `Open` frame.
pub const NETWORK_TUNNEL_MAX_HOST_BYTES: usize = 1024;
/// Maximum UTF-8 byte length of the optional message in a `Close` frame.
pub const NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES: usize = 1024;
/// Maximum payload byte length in `Ping`/`Pong` frames.
pub const NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES: usize = 64;

/// Numeric frame types for the network tunnel binary protocol (`1..=8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NetworkTunnelFrameType {
    /// Opens a new tunneled TCP stream (`1`).
    Open = 1,
    /// Acknowledges an opened stream with its initial receive window (`2`).
    Opened = 2,
    /// Carries raw stream payload bytes (`3`, max `64 KiB`).
    Data = 3,
    /// Grants additional flow-control credit to a stream or connection (`streamId == 0`) (`4`).
    WindowUpdate = 4,
    /// Signals EOF in one direction (`5`).
    HalfClose = 5,
    /// Terminates a stream with a reason code and optional message (`6`).
    Close = 6,
    /// Connection-level keepalive ping (`streamId == 0`) (`7`).
    Ping = 7,
    /// Connection-level keepalive pong (`streamId == 0`) (`8`).
    Pong = 8,
}

impl NetworkTunnelFrameType {
    /// Converts a wire frame type byte into a [`NetworkTunnelFrameType`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Open),
            2 => Some(Self::Opened),
            3 => Some(Self::Data),
            4 => Some(Self::WindowUpdate),
            5 => Some(Self::HalfClose),
            6 => Some(Self::Close),
            7 => Some(Self::Ping),
            8 => Some(Self::Pong),
            _ => None,
        }
    }
}

/// Stream close reason codes (`0..=11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum NetworkTunnelCloseReason {
    /// Clean normal shutdown (`0`).
    Normal = 0,
    /// Remote endpoint closed the stream (`1`).
    RemoteClosed = 1,
    /// Target TCP connection was refused (`2`).
    ConnectRefused = 2,
    /// Target host was unreachable (`3`).
    HostUnreachable = 3,
    /// DNS resolution failed (`4`).
    DnsFailed = 4,
    /// Target denied by policy (`5`).
    PolicyDenied = 5,
    /// Connection or operation timed out (`6`).
    Timeout = 6,
    /// Exceeded maximum concurrent streams (`7`).
    StreamLimitExceeded = 7,
    /// Flow-control violation (`8`).
    FlowControlError = 8,
    /// Tunnel protocol violation (`9`).
    ProtocolError = 9,
    /// Internal peer error (`10`).
    InternalError = 10,
    /// Abrupt reset (`11`).
    Reset = 11,
}

impl NetworkTunnelCloseReason {
    /// All 12 close reason codes ordered by wire value (`0..=11`).
    pub const ALL: [Self; 12] = [
        Self::Normal,
        Self::RemoteClosed,
        Self::ConnectRefused,
        Self::HostUnreachable,
        Self::DnsFailed,
        Self::PolicyDenied,
        Self::Timeout,
        Self::StreamLimitExceeded,
        Self::FlowControlError,
        Self::ProtocolError,
        Self::InternalError,
        Self::Reset,
    ];

    /// Converts a wire `u16` reason code into a [`NetworkTunnelCloseReason`].
    pub const fn from_u16(value: u16) -> Option<Self> {
        let index = value as usize;
        if index < Self::ALL.len() {
            Some(Self::ALL[index])
        } else {
            None
        }
    }
}

/// Stable error codes matching Paseo's `NetworkTunnelCodecErrorCode` (10 variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkTunnelCodecErrorCode {
    /// Buffer had fewer than 16 bytes.
    TruncatedHeader,
    /// Header version byte was not `1`.
    UnsupportedVersion,
    /// Header frame type byte was not `1..=8`.
    UnknownFrameType,
    /// Declared `payloadLength` did not match remaining bytes.
    LengthMismatch,
    /// Payload exceeded its frame-type maximum size.
    PayloadTooLarge,
    /// `streamId` was `0` on a stream frame or non-zero on `Ping`/`Pong`.
    InvalidStreamId,
    /// Header flags were invalid.
    InvalidFlags,
    /// Header `reserved` field was non-zero.
    InvalidReserved,
    /// Frame payload violated structural or numeric constraints.
    InvalidPayload,
    /// UTF-8 host or close message failed strict decoding.
    InvalidUtf8,
}

impl NetworkTunnelCodecErrorCode {
    /// Returns the exact snake_case wire error code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TruncatedHeader => "truncated_header",
            Self::UnsupportedVersion => "unsupported_version",
            Self::UnknownFrameType => "unknown_frame_type",
            Self::LengthMismatch => "length_mismatch",
            Self::PayloadTooLarge => "payload_too_large",
            Self::InvalidStreamId => "invalid_stream_id",
            Self::InvalidFlags => "invalid_flags",
            Self::InvalidReserved => "invalid_reserved",
            Self::InvalidPayload => "invalid_payload",
            Self::InvalidUtf8 => "invalid_utf8",
        }
    }
}

/// Codec error carrying a stable [`NetworkTunnelCodecErrorCode`] and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkTunnelCodecError {
    /// Stable programmatic error code.
    pub code: NetworkTunnelCodecErrorCode,
    /// Human-readable error detail.
    pub message: String,
}

impl NetworkTunnelCodecError {
    fn new(code: NetworkTunnelCodecErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for NetworkTunnelCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for NetworkTunnelCodecError {}

/// Decoded network tunnel binary frame using zero-copy [`Bytes`] for opaque payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkTunnelFrame {
    /// `Open` (`1`) frame.
    Open {
        /// Stream ID (`>= 1`).
        stream_id: u32,
        /// Target hostname (`1..=1024` UTF-8 bytes).
        host: String,
        /// Target TCP port (`>= 1`).
        port: u16,
        /// Header flags.
        flags: u16,
    },
    /// `Opened` (`2`) frame.
    Opened {
        /// Stream ID (`>= 1`).
        stream_id: u32,
        /// Initial stream receive window in bytes.
        initial_window_bytes: u32,
        /// Header flags.
        flags: u16,
    },
    /// `Data` (`3`) frame.
    Data {
        /// Stream ID (`>= 1`).
        stream_id: u32,
        /// Zero-copy stream payload (`<= 64 KiB`).
        data: Bytes,
        /// Header flags.
        flags: u16,
    },
    /// `WindowUpdate` (`4`) frame (`stream_id == 0` updates the connection window).
    WindowUpdate {
        /// Stream ID (`0` for connection window, `>= 1` for a stream).
        stream_id: u32,
        /// Positive flow-control credit increment.
        credit_bytes: u32,
        /// Header flags.
        flags: u16,
    },
    /// `HalfClose` (`5`) frame.
    HalfClose {
        /// Stream ID (`>= 1`).
        stream_id: u32,
        /// Header flags.
        flags: u16,
    },
    /// `Close` (`6`) frame.
    Close {
        /// Stream ID (`>= 1`).
        stream_id: u32,
        /// Close reason code (`0..=11`).
        reason: NetworkTunnelCloseReason,
        /// Optional strict UTF-8 diagnostic message (`<= 1024` bytes).
        message: Option<String>,
        /// Header flags.
        flags: u16,
    },
    /// `Ping` (`7`) frame (`stream_id` is always `0`).
    Ping {
        /// Zero-copy opaque ping payload (`<= 64` bytes).
        payload: Bytes,
        /// Header flags.
        flags: u16,
    },
    /// `Pong` (`8`) frame (`stream_id` is always `0`).
    Pong {
        /// Zero-copy opaque pong payload (`<= 64` bytes).
        payload: Bytes,
        /// Header flags.
        flags: u16,
    },
}

fn require_nonzero_stream_id(stream_id: u32) -> Result<(), NetworkTunnelCodecError> {
    if stream_id == 0 {
        return Err(NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::InvalidStreamId,
            "stream frame requires streamId >= 1",
        ));
    }
    Ok(())
}

fn write_header(
    out: &mut BytesMut,
    frame_type: NetworkTunnelFrameType,
    flags: u16,
    stream_id: u32,
    payload_len: usize,
) -> Result<(), NetworkTunnelCodecError> {
    let payload_len_u32 = u32::try_from(payload_len).map_err(|_| {
        NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::PayloadTooLarge,
            format!("payload length {payload_len} exceeds u32::MAX"),
        )
    })?;
    out.put_u8(NETWORK_TUNNEL_PROTOCOL_VERSION);
    out.put_u8(frame_type as u8);
    out.put_u16(flags);
    out.put_u32(stream_id);
    out.put_u32(payload_len_u32);
    out.put_u32(0); // reserved
    Ok(())
}

/// Encodes a [`NetworkTunnelFrame`] with its fixed 16-byte big-endian header.
pub fn encode_network_tunnel_frame(
    frame: &NetworkTunnelFrame,
) -> Result<Bytes, NetworkTunnelCodecError> {
    match frame {
        NetworkTunnelFrame::Open {
            stream_id,
            host,
            port,
            flags,
        } => {
            require_nonzero_stream_id(*stream_id)?;
            if *port == 0 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Open port must be >= 1",
                ));
            }
            let host_bytes = host.as_bytes();
            if host_bytes.is_empty() || host_bytes.len() > NETWORK_TUNNEL_MAX_HOST_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    format!("invalid Open host length: {}", host_bytes.len()),
                ));
            }
            let payload_len = 4 + host_bytes.len();
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + payload_len);
            write_header(
                &mut out,
                NetworkTunnelFrameType::Open,
                *flags,
                *stream_id,
                payload_len,
            )?;
            out.put_u16(*port);
            out.put_u16(host_bytes.len() as u16);
            out.extend_from_slice(host_bytes);
            Ok(out.freeze())
        }
        NetworkTunnelFrame::Opened {
            stream_id,
            initial_window_bytes,
            flags,
        } => {
            require_nonzero_stream_id(*stream_id)?;
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + 4);
            write_header(
                &mut out,
                NetworkTunnelFrameType::Opened,
                *flags,
                *stream_id,
                4,
            )?;
            out.put_u32(*initial_window_bytes);
            Ok(out.freeze())
        }
        NetworkTunnelFrame::Data {
            stream_id,
            data,
            flags,
        } => {
            require_nonzero_stream_id(*stream_id)?;
            if data.len() > NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    format!(
                        "Data payload {} exceeds max {NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES}",
                        data.len()
                    ),
                ));
            }
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + data.len());
            write_header(
                &mut out,
                NetworkTunnelFrameType::Data,
                *flags,
                *stream_id,
                data.len(),
            )?;
            out.extend_from_slice(data);
            Ok(out.freeze())
        }
        NetworkTunnelFrame::WindowUpdate {
            stream_id,
            credit_bytes,
            flags,
        } => {
            if *credit_bytes == 0 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "WindowUpdate creditBytes must be > 0",
                ));
            }
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + 4);
            write_header(
                &mut out,
                NetworkTunnelFrameType::WindowUpdate,
                *flags,
                *stream_id,
                4,
            )?;
            out.put_u32(*credit_bytes);
            Ok(out.freeze())
        }
        NetworkTunnelFrame::HalfClose { stream_id, flags } => {
            require_nonzero_stream_id(*stream_id)?;
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES);
            write_header(
                &mut out,
                NetworkTunnelFrameType::HalfClose,
                *flags,
                *stream_id,
                0,
            )?;
            Ok(out.freeze())
        }
        NetworkTunnelFrame::Close {
            stream_id,
            reason,
            message,
            flags,
        } => {
            require_nonzero_stream_id(*stream_id)?;
            let msg_bytes = message.as_deref().unwrap_or("").as_bytes();
            if msg_bytes.len() > NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    format!(
                        "Close message {} exceeds max {NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES}",
                        msg_bytes.len()
                    ),
                ));
            }
            let payload_len = 2 + msg_bytes.len();
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + payload_len);
            write_header(
                &mut out,
                NetworkTunnelFrameType::Close,
                *flags,
                *stream_id,
                payload_len,
            )?;
            out.put_u16(*reason as u16);
            out.extend_from_slice(msg_bytes);
            Ok(out.freeze())
        }
        NetworkTunnelFrame::Ping { payload, flags }
        | NetworkTunnelFrame::Pong { payload, flags } => {
            if payload.len() > NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    format!(
                        "Ping/Pong payload {} exceeds max {NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES}",
                        payload.len()
                    ),
                ));
            }
            let frame_type = if matches!(frame, NetworkTunnelFrame::Ping { .. }) {
                NetworkTunnelFrameType::Ping
            } else {
                NetworkTunnelFrameType::Pong
            };
            let mut out = BytesMut::with_capacity(NETWORK_TUNNEL_HEADER_BYTES + payload.len());
            write_header(&mut out, frame_type, *flags, 0, payload.len())?;
            out.extend_from_slice(payload);
            Ok(out.freeze())
        }
    }
}

/// Decodes and strictly validates a network tunnel binary frame using zero-copy slices.
pub fn decode_network_tunnel_frame(
    bytes: Bytes,
) -> Result<NetworkTunnelFrame, NetworkTunnelCodecError> {
    if bytes.len() < NETWORK_TUNNEL_HEADER_BYTES {
        return Err(NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::TruncatedHeader,
            format!(
                "expected at least {NETWORK_TUNNEL_HEADER_BYTES} bytes, got {}",
                bytes.len()
            ),
        ));
    }

    let version = bytes[0];
    if version != NETWORK_TUNNEL_PROTOCOL_VERSION {
        return Err(NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::UnsupportedVersion,
            format!("unsupported network tunnel version: {version}"),
        ));
    }

    let frame_type_byte = bytes[1];
    let flags = u16::from_be_bytes([bytes[2], bytes[3]]);
    let stream_id = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let payload_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let reserved = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    if reserved != 0 {
        return Err(NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::InvalidReserved,
            "reserved header bytes must be zero",
        ));
    }

    let actual_len = bytes.len() - NETWORK_TUNNEL_HEADER_BYTES;
    if payload_len != actual_len {
        return Err(NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::LengthMismatch,
            format!("header payloadLength {payload_len} != actual {actual_len}"),
        ));
    }

    let frame_type = NetworkTunnelFrameType::from_byte(frame_type_byte).ok_or_else(|| {
        NetworkTunnelCodecError::new(
            NetworkTunnelCodecErrorCode::UnknownFrameType,
            format!("unknown frame type: {frame_type_byte}"),
        )
    })?;

    let payload = bytes.slice(NETWORK_TUNNEL_HEADER_BYTES..);

    match frame_type {
        NetworkTunnelFrameType::Open => {
            require_nonzero_stream_id(stream_id)?;
            if payload.len() < 4 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Open payload too short",
                ));
            }
            let port = u16::from_be_bytes([payload[0], payload[1]]);
            let host_len = usize::from(u16::from_be_bytes([payload[2], payload[3]]));
            if port == 0 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Open port must be >= 1",
                ));
            }
            if host_len == 0 || host_len > NETWORK_TUNNEL_MAX_HOST_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    format!("invalid Open host length: {host_len}"),
                ));
            }
            if payload.len() != 4 + host_len {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Open payload length does not match host length",
                ));
            }
            let host = std::str::from_utf8(&payload[4..4 + host_len])
                .map_err(|_| {
                    NetworkTunnelCodecError::new(
                        NetworkTunnelCodecErrorCode::InvalidUtf8,
                        "invalid UTF-8 in Open host",
                    )
                })?
                .to_owned();
            Ok(NetworkTunnelFrame::Open {
                stream_id,
                host,
                port,
                flags,
            })
        }
        NetworkTunnelFrameType::Opened => {
            require_nonzero_stream_id(stream_id)?;
            if payload.len() != 4 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Opened payload must be 4 bytes",
                ));
            }
            let initial_window_bytes =
                u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            Ok(NetworkTunnelFrame::Opened {
                stream_id,
                initial_window_bytes,
                flags,
            })
        }
        NetworkTunnelFrameType::Data => {
            require_nonzero_stream_id(stream_id)?;
            if payload.len() > NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    format!(
                        "Data payload {} exceeds max {NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES}",
                        payload.len()
                    ),
                ));
            }
            Ok(NetworkTunnelFrame::Data {
                stream_id,
                data: payload,
                flags,
            })
        }
        NetworkTunnelFrameType::WindowUpdate => {
            if payload.len() != 4 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "WindowUpdate payload must be 4 bytes",
                ));
            }
            let credit_bytes = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            if credit_bytes == 0 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "WindowUpdate creditBytes must be > 0",
                ));
            }
            Ok(NetworkTunnelFrame::WindowUpdate {
                stream_id,
                credit_bytes,
                flags,
            })
        }
        NetworkTunnelFrameType::HalfClose => {
            require_nonzero_stream_id(stream_id)?;
            if !payload.is_empty() {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "HalfClose payload must be empty",
                ));
            }
            Ok(NetworkTunnelFrame::HalfClose { stream_id, flags })
        }
        NetworkTunnelFrameType::Close => {
            require_nonzero_stream_id(stream_id)?;
            if payload.len() < 2 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    "Close payload too short",
                ));
            }
            if payload.len() - 2 > NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    "Close message exceeds maximum length",
                ));
            }
            let reason_raw = u16::from_be_bytes([payload[0], payload[1]]);
            let reason = NetworkTunnelCloseReason::from_u16(reason_raw).ok_or_else(|| {
                NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidPayload,
                    format!("unknown close reason: {reason_raw}"),
                )
            })?;
            let message = if payload.len() == 2 {
                None
            } else {
                let text = std::str::from_utf8(&payload[2..]).map_err(|_| {
                    NetworkTunnelCodecError::new(
                        NetworkTunnelCodecErrorCode::InvalidUtf8,
                        "invalid UTF-8 in Close message",
                    )
                })?;
                Some(text.to_owned())
            };
            Ok(NetworkTunnelFrame::Close {
                stream_id,
                reason,
                message,
                flags,
            })
        }
        NetworkTunnelFrameType::Ping | NetworkTunnelFrameType::Pong => {
            if stream_id != 0 {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::InvalidStreamId,
                    "Ping/Pong requires streamId == 0",
                ));
            }
            if payload.len() > NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES {
                return Err(NetworkTunnelCodecError::new(
                    NetworkTunnelCodecErrorCode::PayloadTooLarge,
                    "Ping/Pong payload exceeds maximum length",
                ));
            }
            if frame_type == NetworkTunnelFrameType::Ping {
                Ok(NetworkTunnelFrame::Ping { payload, flags })
            } else {
                Ok(NetworkTunnelFrame::Pong { payload, flags })
            }
        }
    }
}

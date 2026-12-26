//! Terminal stream binary frame codec (opcodes `0x01`–`0x08`).
//!
//! Wire layout: `[opcode: u8][slot: u8][payload...]`.

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

/// Opcodes for binary terminal stream frames (`0x01`–`0x08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TerminalStreamOpcode {
    /// PTY stdout/stderr output stream bytes.
    Output = 0x01,
    /// Client keyboard/input bytes sent to the PTY.
    Input = 0x02,
    /// JSON resize command (`{ rows, cols, intent? }`).
    Resize = 0x03,
    /// Legacy snapshot frame retained strictly for wire compatibility.
    Snapshot = 0x04,
    /// Terminal restore state payload.
    Restore = 0x05,
    /// JSON metadata opening a chunked terminal replay (`{ rows, cols, retainedHistoryLines }`).
    ReplayBegin = 0x06,
    /// Raw replay chunk bytes.
    ReplayData = 0x07,
    /// Marker closing a chunked terminal replay.
    ReplayEnd = 0x08,
}

impl TerminalStreamOpcode {
    /// Converts a raw opcode byte into a [`TerminalStreamOpcode`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Output),
            0x02 => Some(Self::Input),
            0x03 => Some(Self::Resize),
            0x04 => Some(Self::Snapshot),
            0x05 => Some(Self::Restore),
            0x06 => Some(Self::ReplayBegin),
            0x07 => Some(Self::ReplayData),
            0x08 => Some(Self::ReplayEnd),
            _ => None,
        }
    }
}

/// Decoded terminal stream frame referencing a zero-copy payload slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalStreamFrame {
    /// Terminal frame opcode (`0x01`–`0x08`).
    pub opcode: TerminalStreamOpcode,
    /// Multiplexed terminal slot byte.
    pub slot: u8,
    /// Zero-copy slice of the frame payload.
    pub payload: Bytes,
}

/// Wire-compat-only wrapper for legacy `Snapshot` (`0x04`) payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSnapshotWire {
    /// Opaque raw snapshot bytes; not actively interpreted by Lyrel.
    pub raw: Bytes,
}

/// Optional ownership intent attached to a terminal resize command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalResizeIntent {
    /// Claim active size ownership for this client.
    Claim,
    /// Update dimensions without changing ownership policy.
    Update,
}

/// JSON payload carried inside a [`TerminalStreamOpcode::Resize`] (`0x03`) frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalResizePayload {
    /// Terminal row count (must be `>= 1`).
    pub rows: u32,
    /// Terminal column count (must be `>= 1`).
    pub cols: u32,
    /// Optional size ownership intent (`"claim"` or `"update"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<TerminalResizeIntent>,
}

/// JSON metadata carried inside a [`TerminalStreamOpcode::ReplayBegin`] (`0x06`) frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalReplayMetadata {
    /// Terminal row count (must be `>= 1`).
    pub rows: u32,
    /// Terminal column count (must be `>= 1`).
    pub cols: u32,
    /// Number of retained scrollback lines preceding the visible viewport.
    pub retained_history_lines: u64,
}

/// Errors produced when encoding or decoding terminal binary frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalFrameError {
    /// Frame has fewer than 2 bytes.
    Truncated,
    /// Byte 0 is not a recognized terminal opcode (`0x01`–`0x08`).
    UnknownOpcode(u8),
    /// Payload failed strict UTF-8 decoding.
    InvalidUtf8,
    /// JSON payload failed parsing or field validation.
    InvalidJson(String),
    /// Resize or replay dimensions had `rows == 0` or `cols == 0`.
    InvalidDimensions,
}

impl fmt::Display for TerminalFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("terminal frame truncated (< 2 bytes)"),
            Self::UnknownOpcode(op) => write!(f, "unknown terminal opcode: 0x{op:02x}"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in terminal frame payload"),
            Self::InvalidJson(msg) => write!(f, "invalid terminal JSON payload: {msg}"),
            Self::InvalidDimensions => f.write_str("terminal rows and cols must be >= 1"),
        }
    }
}

impl std::error::Error for TerminalFrameError {}

/// Encodes a terminal stream frame with its 2-byte `[opcode, slot]` header.
pub fn encode_terminal_stream_frame(frame: &TerminalStreamFrame) -> Bytes {
    let mut out = BytesMut::with_capacity(2 + frame.payload.len());
    out.put_u8(frame.opcode as u8);
    out.put_u8(frame.slot);
    out.extend_from_slice(&frame.payload);
    out.freeze()
}

/// Decodes a terminal stream frame, returning a zero-copy slice for `payload`.
pub fn decode_terminal_stream_frame(
    bytes: Bytes,
) -> Result<TerminalStreamFrame, TerminalFrameError> {
    if bytes.len() < 2 {
        return Err(TerminalFrameError::Truncated);
    }
    let opcode = TerminalStreamOpcode::from_byte(bytes[0])
        .ok_or(TerminalFrameError::UnknownOpcode(bytes[0]))?;
    let slot = bytes[1];
    Ok(TerminalStreamFrame {
        opcode,
        slot,
        payload: bytes.slice(2..),
    })
}

/// Encodes a validated [`TerminalResizePayload`] as UTF-8 JSON bytes.
pub fn encode_terminal_resize_payload(
    payload: &TerminalResizePayload,
) -> Result<Bytes, TerminalFrameError> {
    if payload.rows == 0 || payload.cols == 0 {
        return Err(TerminalFrameError::InvalidDimensions);
    }
    let encoded = serde_json::to_vec(payload)
        .map_err(|err| TerminalFrameError::InvalidJson(err.to_string()))?;
    Ok(Bytes::from(encoded))
}

/// Decodes and validates a strict UTF-8 JSON [`TerminalResizePayload`].
pub fn decode_terminal_resize_payload(
    bytes: &[u8],
) -> Result<TerminalResizePayload, TerminalFrameError> {
    let text = std::str::from_utf8(bytes).map_err(|_| TerminalFrameError::InvalidUtf8)?;
    let parsed: TerminalResizePayload = serde_json::from_str(text)
        .map_err(|err| TerminalFrameError::InvalidJson(err.to_string()))?;
    if parsed.rows == 0 || parsed.cols == 0 {
        return Err(TerminalFrameError::InvalidDimensions);
    }
    Ok(parsed)
}

/// Encodes a validated [`TerminalReplayMetadata`] as UTF-8 JSON bytes.
pub fn encode_terminal_replay_metadata(
    metadata: &TerminalReplayMetadata,
) -> Result<Bytes, TerminalFrameError> {
    if metadata.rows == 0 || metadata.cols == 0 {
        return Err(TerminalFrameError::InvalidDimensions);
    }
    let encoded = serde_json::to_vec(metadata)
        .map_err(|err| TerminalFrameError::InvalidJson(err.to_string()))?;
    Ok(Bytes::from(encoded))
}

/// Decodes and validates a strict UTF-8 JSON [`TerminalReplayMetadata`].
pub fn decode_terminal_replay_metadata(
    bytes: &[u8],
) -> Result<TerminalReplayMetadata, TerminalFrameError> {
    let text = std::str::from_utf8(bytes).map_err(|_| TerminalFrameError::InvalidUtf8)?;
    let parsed: TerminalReplayMetadata = serde_json::from_str(text)
        .map_err(|err| TerminalFrameError::InvalidJson(err.to_string()))?;
    if parsed.rows == 0 || parsed.cols == 0 {
        return Err(TerminalFrameError::InvalidDimensions);
    }
    Ok(parsed)
}

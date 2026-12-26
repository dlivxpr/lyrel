//! Plugin binary frame codec (opcodes `0x20`–`0x22`, reserved range `0x20`–`0x2f`).
//!
//! Wire layouts:
//! - `0x20 Event`:  `[0x20][idLen: u8 (1..=255)][subscriptionId: UTF-8][payload...]`
//! - `0x21 Output`: `[0x21][idLen: u8 (1..=255)][requestId: UTF-8][payload...]`
//! - `0x22 Input`:  `[0x22][idLen: u8 (1..=255)][requestId: UTF-8][headerLen: u16 BE][headerJSON][payload...]`

use std::collections::BTreeMap;
use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

use crate::limits::MAX_PLUGIN_PAYLOAD_BYTES;

/// Start of the opcode range reserved for plugin binary traffic.
pub const PLUGIN_OPCODE_RESERVED_START: u8 = 0x20;
/// Inclusive end of the opcode range reserved for plugin binary traffic.
pub const PLUGIN_OPCODE_RESERVED_END: u8 = 0x2f;

/// Active plugin binary frame opcodes (`0x20`–`0x22`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PluginFrameOpcode {
    /// Subscription event carrying raw binary payload bytes.
    Event = 0x20,
    /// RPC binary output frame; no JSON response follows.
    Output = 0x21,
    /// RPC binary input frame prefixed with `{ pluginId, method }` JSON header.
    Input = 0x22,
}

impl PluginFrameOpcode {
    /// Converts a raw opcode byte into a [`PluginFrameOpcode`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x20 => Some(Self::Event),
            0x21 => Some(Self::Output),
            0x22 => Some(Self::Input),
            _ => None,
        }
    }
}

/// Decoded plugin binary frame referencing zero-copy payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFrame {
    /// `0x20 Event` subscription delivery.
    Event {
        /// Subscription ID (`1..=255` strict UTF-8 bytes).
        subscription_id: String,
        /// Zero-copy raw binary payload (`<= MAX_PLUGIN_PAYLOAD_BYTES`).
        payload: Bytes,
    },
    /// `0x21 Output` RPC result frame.
    Output {
        /// Request ID (`1..=255` strict UTF-8 bytes).
        request_id: String,
        /// Zero-copy raw binary payload (`<= MAX_PLUGIN_PAYLOAD_BYTES`).
        payload: Bytes,
    },
    /// `0x22 Input` RPC invocation frame.
    Input {
        /// Request ID (`1..=255` strict UTF-8 bytes).
        request_id: String,
        /// Non-empty target plugin identifier.
        plugin_id: String,
        /// Non-empty target method name.
        method: String,
        /// Zero-copy raw binary payload (`<= MAX_PLUGIN_PAYLOAD_BYTES`).
        payload: Bytes,
    },
}

/// Structured plugin wire value used to enforce the top-level-only binary rule.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginValue {
    /// JSON null.
    Null,
    /// JSON boolean.
    Bool(bool),
    /// JSON number.
    Number(serde_json::Number),
    /// JSON string.
    String(String),
    /// Raw binary bytes (permitted only as the entire top-level wire value).
    Bytes(Bytes),
    /// JSON array (must not contain nested [`PluginValue::Bytes`]).
    Array(Vec<PluginValue>),
    /// JSON object (must not contain nested [`PluginValue::Bytes`]).
    Object(BTreeMap<String, PluginValue>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginInputHeader {
    plugin_id: String,
    method: String,
}

/// Errors produced when encoding, decoding, or validating plugin binary values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFrameError {
    /// Frame ended prematurely.
    Truncated,
    /// Byte 0 is not `0x20`–`0x22`.
    UnknownOpcode(u8),
    /// Identifier UTF-8 byte length is outside `1..=255`.
    InvalidIdLength(usize),
    /// Identifier or input header JSON failed strict UTF-8 decoding.
    InvalidUtf8,
    /// `Input` JSON header length exceeded `u16::MAX` or remaining frame length.
    InvalidHeaderLength(usize),
    /// `Input` JSON header failed parsing or had empty `pluginId`/`method`.
    InvalidHeader(String),
    /// Payload exceeded `MAX_PLUGIN_PAYLOAD_BYTES`.
    PayloadTooLarge(usize),
    /// Binary bytes appeared nested inside a JSON object or array.
    NestedBytes {
        /// Dotted/indexed path pointing to the illegal nested bytes.
        path: String,
    },
}

impl fmt::Display for PluginFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("plugin binary frame truncated"),
            Self::UnknownOpcode(op) => write!(f, "unknown plugin frame opcode: 0x{op:02x}"),
            Self::InvalidIdLength(len) => write!(f, "invalid plugin frame ID length: {len}"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in plugin binary frame"),
            Self::InvalidHeaderLength(len) => {
                write!(f, "invalid plugin input header length: {len}")
            }
            Self::InvalidHeader(msg) => write!(f, "invalid plugin input header: {msg}"),
            Self::PayloadTooLarge(len) => {
                write!(
                    f,
                    "plugin payload length {len} exceeds max {MAX_PLUGIN_PAYLOAD_BYTES}"
                )
            }
            Self::NestedBytes { path } => {
                write!(
                    f,
                    "nested binary value at '{path}' is forbidden; bytes may only be the top-level value"
                )
            }
        }
    }
}

impl std::error::Error for PluginFrameError {}

fn validate_id(id: &str) -> Result<&[u8], PluginFrameError> {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > usize::from(u8::MAX) {
        return Err(PluginFrameError::InvalidIdLength(bytes.len()));
    }
    Ok(bytes)
}

fn validate_payload_len(len: usize) -> Result<(), PluginFrameError> {
    if len > MAX_PLUGIN_PAYLOAD_BYTES {
        return Err(PluginFrameError::PayloadTooLarge(len));
    }
    Ok(())
}

/// Encodes a [`PluginFrame`] into wire bytes.
pub fn encode_plugin_frame(frame: &PluginFrame) -> Result<Bytes, PluginFrameError> {
    match frame {
        PluginFrame::Event {
            subscription_id,
            payload,
        } => {
            let id_bytes = validate_id(subscription_id)?;
            validate_payload_len(payload.len())?;
            let mut out = BytesMut::with_capacity(2 + id_bytes.len() + payload.len());
            out.put_u8(PluginFrameOpcode::Event as u8);
            out.put_u8(id_bytes.len() as u8);
            out.extend_from_slice(id_bytes);
            out.extend_from_slice(payload);
            Ok(out.freeze())
        }
        PluginFrame::Output {
            request_id,
            payload,
        } => {
            let id_bytes = validate_id(request_id)?;
            validate_payload_len(payload.len())?;
            let mut out = BytesMut::with_capacity(2 + id_bytes.len() + payload.len());
            out.put_u8(PluginFrameOpcode::Output as u8);
            out.put_u8(id_bytes.len() as u8);
            out.extend_from_slice(id_bytes);
            out.extend_from_slice(payload);
            Ok(out.freeze())
        }
        PluginFrame::Input {
            request_id,
            plugin_id,
            method,
            payload,
        } => {
            let id_bytes = validate_id(request_id)?;
            validate_payload_len(payload.len())?;
            if plugin_id.is_empty() || method.is_empty() {
                return Err(PluginFrameError::InvalidHeader(
                    "pluginId and method must be non-empty".to_owned(),
                ));
            }
            let header = serde_json::to_vec(&PluginInputHeader {
                plugin_id: plugin_id.clone(),
                method: method.clone(),
            })
            .map_err(|err| PluginFrameError::InvalidHeader(err.to_string()))?;
            if header.len() > usize::from(u16::MAX) {
                return Err(PluginFrameError::InvalidHeaderLength(header.len()));
            }
            let mut out =
                BytesMut::with_capacity(4 + id_bytes.len() + header.len() + payload.len());
            out.put_u8(PluginFrameOpcode::Input as u8);
            out.put_u8(id_bytes.len() as u8);
            out.extend_from_slice(id_bytes);
            out.put_u16(header.len() as u16);
            out.extend_from_slice(&header);
            out.extend_from_slice(payload);
            Ok(out.freeze())
        }
    }
}

/// Decodes a plugin binary frame, returning a zero-copy slice for `payload`.
pub fn decode_plugin_frame(bytes: Bytes) -> Result<PluginFrame, PluginFrameError> {
    if bytes.len() < 2 {
        return Err(PluginFrameError::Truncated);
    }
    let opcode =
        PluginFrameOpcode::from_byte(bytes[0]).ok_or(PluginFrameError::UnknownOpcode(bytes[0]))?;
    let id_len = usize::from(bytes[1]);
    if id_len == 0 || id_len > bytes.len() - 2 {
        return Err(PluginFrameError::InvalidIdLength(id_len));
    }
    let body_start = 2 + id_len;
    let id = std::str::from_utf8(&bytes[2..body_start])
        .map_err(|_| PluginFrameError::InvalidUtf8)?
        .to_owned();
    let body = bytes.slice(body_start..);

    match opcode {
        PluginFrameOpcode::Event => {
            validate_payload_len(body.len())?;
            Ok(PluginFrame::Event {
                subscription_id: id,
                payload: body,
            })
        }
        PluginFrameOpcode::Output => {
            validate_payload_len(body.len())?;
            Ok(PluginFrame::Output {
                request_id: id,
                payload: body,
            })
        }
        PluginFrameOpcode::Input => {
            if body.len() < 2 {
                return Err(PluginFrameError::Truncated);
            }
            let header_len = usize::from(u16::from_be_bytes([body[0], body[1]]));
            if header_len > body.len() - 2 {
                return Err(PluginFrameError::InvalidHeaderLength(header_len));
            }
            let header_text = std::str::from_utf8(&body[2..2 + header_len])
                .map_err(|_| PluginFrameError::InvalidUtf8)?;
            let header: PluginInputHeader = serde_json::from_str(header_text)
                .map_err(|err| PluginFrameError::InvalidHeader(err.to_string()))?;
            if header.plugin_id.is_empty() || header.method.is_empty() {
                return Err(PluginFrameError::InvalidHeader(
                    "pluginId and method must be non-empty".to_owned(),
                ));
            }
            let payload = body.slice(2 + header_len..);
            validate_payload_len(payload.len())?;
            Ok(PluginFrame::Input {
                request_id: id,
                plugin_id: header.plugin_id,
                method: header.method,
                payload,
            })
        }
    }
}

/// Validates Paseo's plugin wire byte rule: bytes are allowed only as the whole top-level value.
pub fn assert_plugin_wire_value(value: &PluginValue, label: &str) -> Result<(), PluginFrameError> {
    if let PluginValue::Bytes(bytes) = value {
        return validate_payload_len(bytes.len());
    }
    if let Some(path) = find_nested_bytes(value, label) {
        return Err(PluginFrameError::NestedBytes { path });
    }
    Ok(())
}

fn find_nested_bytes(value: &PluginValue, path: &str) -> Option<String> {
    match value {
        PluginValue::Bytes(_) => Some(path.to_owned()),
        PluginValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                if let Some(found) = find_nested_bytes(item, &format!("{path}[{index}]")) {
                    return Some(found);
                }
            }
            None
        }
        PluginValue::Object(entries) => {
            for (key, entry) in entries {
                if let Some(found) = find_nested_bytes(entry, &format!("{path}.{key}")) {
                    return Some(found);
                }
            }
            None
        }
        PluginValue::Null
        | PluginValue::Bool(_)
        | PluginValue::Number(_)
        | PluginValue::String(_) => None,
    }
}

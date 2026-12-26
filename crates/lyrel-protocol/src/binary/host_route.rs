//! Connected-host routing binary frame codec (opcode `0x30`).
//!
//! Wire layout: `[0x30][routeIdLen: u16 BE (1..=256)][routeId: UTF-8][payload...]`.

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};

use crate::limits::{MAX_HOST_ROUTE_ID_BYTES, MAX_ROUTED_PAYLOAD_BYTES};

/// Binary opcode for routed connected-host frames.
pub const HOST_ROUTE_OPCODE: u8 = 0x30;

/// Decoded `host-route` frame containing an owned route identifier and zero-copy payload slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRouteFrame {
    /// Strict UTF-8 destination/source route identifier (`1..=256` bytes).
    pub route_id: String,
    /// Zero-copy slice of the enclosed routed payload (`<= MAX_ROUTED_PAYLOAD_BYTES`).
    pub payload: Bytes,
}

/// Errors produced when encoding or decoding `host-route` (`0x30`) frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRouteError {
    /// Frame has fewer than 3 bytes or fewer bytes than declared by `routeIdLen`.
    Truncated,
    /// Byte 0 is not `0x30`.
    InvalidOpcode(u8),
    /// `routeId` UTF-8 byte length is outside `1..=256`.
    InvalidRouteIdLength(usize),
    /// `routeId` bytes are not valid strict UTF-8.
    InvalidUtf8,
    /// Enclosed payload exceeds `MAX_ROUTED_PAYLOAD_BYTES` (`100 MiB - 259`).
    PayloadTooLarge(usize),
}

impl fmt::Display for HostRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("host-route frame truncated"),
            Self::InvalidOpcode(op) => write!(f, "invalid host-route opcode: 0x{op:02x}"),
            Self::InvalidRouteIdLength(len) => {
                write!(
                    f,
                    "invalid host-route ID length {len} (expected 1..={MAX_HOST_ROUTE_ID_BYTES})"
                )
            }
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in host-route ID"),
            Self::PayloadTooLarge(len) => {
                write!(
                    f,
                    "host-route payload length {len} exceeds max {MAX_ROUTED_PAYLOAD_BYTES}"
                )
            }
        }
    }
}

impl std::error::Error for HostRouteError {}

/// Encodes a `host-route` (`0x30`) frame without re-encoding `payload`.
pub fn encode_host_route_frame(route_id: &str, payload: &[u8]) -> Result<Bytes, HostRouteError> {
    let id_bytes = route_id.as_bytes();
    if id_bytes.is_empty() || id_bytes.len() > MAX_HOST_ROUTE_ID_BYTES {
        return Err(HostRouteError::InvalidRouteIdLength(id_bytes.len()));
    }
    if payload.len() > MAX_ROUTED_PAYLOAD_BYTES {
        return Err(HostRouteError::PayloadTooLarge(payload.len()));
    }
    let mut out = BytesMut::with_capacity(3 + id_bytes.len() + payload.len());
    out.put_u8(HOST_ROUTE_OPCODE);
    out.put_u16(id_bytes.len() as u16);
    out.extend_from_slice(id_bytes);
    out.extend_from_slice(payload);
    Ok(out.freeze())
}

/// Decodes a `host-route` (`0x30`) frame, returning a zero-copy slice for `payload`.
pub fn decode_host_route_frame(bytes: Bytes) -> Result<HostRouteFrame, HostRouteError> {
    if bytes.is_empty() {
        return Err(HostRouteError::Truncated);
    }
    if bytes[0] != HOST_ROUTE_OPCODE {
        return Err(HostRouteError::InvalidOpcode(bytes[0]));
    }
    if bytes.len() < 3 {
        return Err(HostRouteError::Truncated);
    }
    let id_len = usize::from(u16::from_be_bytes([bytes[1], bytes[2]]));
    if id_len == 0 || id_len > MAX_HOST_ROUTE_ID_BYTES {
        return Err(HostRouteError::InvalidRouteIdLength(id_len));
    }
    let payload_start = 3usize
        .checked_add(id_len)
        .ok_or(HostRouteError::Truncated)?;
    if bytes.len() < payload_start {
        return Err(HostRouteError::Truncated);
    }
    let payload_len = bytes.len() - payload_start;
    if payload_len > MAX_ROUTED_PAYLOAD_BYTES {
        return Err(HostRouteError::PayloadTooLarge(payload_len));
    }
    let route_id = std::str::from_utf8(&bytes[3..payload_start])
        .map_err(|_| HostRouteError::InvalidUtf8)?
        .to_owned();
    Ok(HostRouteFrame {
        route_id,
        payload: bytes.slice(payload_start..),
    })
}

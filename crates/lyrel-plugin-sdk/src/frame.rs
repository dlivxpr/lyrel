//! Language-agnostic length-prefixed stdio/IPC framing.
//!
//! Frame layout: `[length: u32 BE][kind: u8][payload: length - 1 bytes]`
//! - `kind = 0x01`: UTF-8 JSON [`IpcControlMessage`]
//! - `kind = 0x02`: Zero-copy raw binary [`PluginFrame`] (opcodes `0x20`–`0x22`)

use std::fmt;
use std::io::{self, Read, Write};

use bytes::Bytes;
use lyrel_protocol::binary::plugin::{
    PluginFrame, PluginFrameError, PluginValue, assert_plugin_wire_value, decode_plugin_frame,
    encode_plugin_frame,
};
use lyrel_protocol::limits::MAX_WEBSOCKET_MESSAGE_BYTES;

use crate::protocol::IpcControlMessage;

/// Frame kind byte for UTF-8 JSON control envelopes.
pub const IPC_KIND_CONTROL_JSON: u8 = 0x01;
/// Frame kind byte for raw `0x20`–`0x22` plugin binary payloads.
pub const IPC_KIND_BINARY: u8 = 0x02;

/// Maximum permitted length of a single IPC frame (including the kind byte).
pub const MAX_IPC_FRAME_BYTES: usize = MAX_WEBSOCKET_MESSAGE_BYTES;

/// Decoded IPC frame exchanged over stdio or any byte-stream transport.
#[derive(Debug, Clone, PartialEq)]
pub enum IpcFrame {
    /// JSON control envelope (`kind = 0x01`).
    Control(IpcControlMessage),
    /// Raw plugin binary frame (`kind = 0x02`, opcode `0x20`–`0x22`).
    Binary(PluginFrame),
}

/// Errors produced while reading, writing, or validating IPC frames.
#[derive(Debug)]
pub enum IpcFrameError {
    /// Underlying I/O error.
    Io(io::Error),
    /// Frame declared length `0` or exceeded [`MAX_IPC_FRAME_BYTES`].
    InvalidLength(usize),
    /// Unknown frame kind byte.
    UnknownKind(u8),
    /// JSON control envelope failed serialization or deserialization.
    Json(serde_json::Error),
    /// Binary frame or top-level-only bytes validation failed.
    Binary(PluginFrameError),
}

impl fmt::Display for IpcFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "IPC I/O error: {err}"),
            Self::InvalidLength(len) => write!(f, "invalid IPC frame length: {len}"),
            Self::UnknownKind(kind) => write!(f, "unknown IPC frame kind: 0x{kind:02x}"),
            Self::Json(err) => write!(f, "IPC JSON error: {err}"),
            Self::Binary(err) => write!(f, "IPC binary frame error: {err}"),
        }
    }
}

impl std::error::Error for IpcFrameError {}

impl From<io::Error> for IpcFrameError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for IpcFrameError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<PluginFrameError> for IpcFrameError {
    fn from(err: PluginFrameError) -> Self {
        Self::Binary(err)
    }
}

/// Validates a structured [`PluginValue`] against the top-level-only binary rule.
pub fn validate_plugin_value(value: &PluginValue, label: &str) -> Result<(), IpcFrameError> {
    assert_plugin_wire_value(value, label).map_err(IpcFrameError::Binary)
}

/// Writes one length-prefixed [`IpcFrame`] and flushes the stream.
pub fn write_ipc_frame<W: Write>(writer: &mut W, frame: &IpcFrame) -> Result<(), IpcFrameError> {
    let (kind, payload_bytes) = match frame {
        IpcFrame::Control(msg) => (IPC_KIND_CONTROL_JSON, serde_json::to_vec(msg)?),
        IpcFrame::Binary(bin) => (IPC_KIND_BINARY, encode_plugin_frame(bin)?.to_vec()),
    };
    let frame_len = 1usize
        .checked_add(payload_bytes.len())
        .ok_or(IpcFrameError::InvalidLength(usize::MAX))?;
    if frame_len > MAX_IPC_FRAME_BYTES || frame_len > u32::MAX as usize {
        return Err(IpcFrameError::InvalidLength(frame_len));
    }
    writer.write_all(&(frame_len as u32).to_be_bytes())?;
    writer.write_all(&[kind])?;
    writer.write_all(&payload_bytes)?;
    writer.flush()?;
    Ok(())
}

/// Reads one length-prefixed [`IpcFrame`].
///
/// Returns `Ok(None)` on clean EOF at a frame boundary. Truncated frames return
/// [`IpcFrameError::Io`] with [`io::ErrorKind::UnexpectedEof`].
pub fn read_ipc_frame<R: Read>(reader: &mut R) -> Result<Option<IpcFrame>, IpcFrameError> {
    let mut len_buf = [0u8; 4];
    if !read_exact_or_eof(reader, &mut len_buf)? {
        return Ok(None);
    }
    let frame_len = u32::from_be_bytes(len_buf) as usize;
    if frame_len == 0 || frame_len > MAX_IPC_FRAME_BYTES {
        return Err(IpcFrameError::InvalidLength(frame_len));
    }
    let mut kind_buf = [0u8; 1];
    reader.read_exact(&mut kind_buf)?;
    let payload_len = frame_len - 1;
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;

    match kind_buf[0] {
        IPC_KIND_CONTROL_JSON => {
            let msg: IpcControlMessage = serde_json::from_slice(&payload)?;
            Ok(Some(IpcFrame::Control(msg)))
        }
        IPC_KIND_BINARY => {
            let bin = decode_plugin_frame(Bytes::from(payload))?;
            Ok(Some(IpcFrame::Binary(bin)))
        }
        other => Err(IpcFrameError::UnknownKind(other)),
    }
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut read_total = 0usize;
    while read_total < buf.len() {
        match reader.read(&mut buf[read_total..]) {
            Ok(0) => {
                if read_total == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated IPC frame length header",
                ));
            }
            Ok(n) => read_total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

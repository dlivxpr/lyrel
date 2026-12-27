//! Terminal worker binary framing (`4B u32 BE length` + `1B frame_kind`) and frozen JSON control envelopes.
//!
//! Wire layout:
//! - `[length: u32 BE][kind: u8][payload: length bytes]`
//! - `length` is capped at [`MAX_FRAME_BYTES`] (`256 MiB`).
//! - `kind = 0x01`: UTF-8 JSON [`ControlMessage`].
//! - `kind = 0x02`: Raw binary PTY payload `[terminal_slot: u32 BE][revision: u64 BE][raw bytes...]`.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::MAX_FRAME_BYTES;

/// Byte header size for every terminal worker frame (`4B length + 1B kind`).
pub const FRAME_HEADER_BYTES: usize = 5;

/// Minimum payload size for a `0x02` PTY binary or `0x05`–`0x08` replay frame
/// (`4B terminal_slot + 8B revision`).
pub const PTY_BINARY_HEADER_BYTES: usize = 12;

/// Hard limit on unauthenticated pre-auth `hello` frames (`64 KiB`).
pub const MAX_PRE_AUTH_HELLO_BYTES: usize = 64 * 1024;

/// Frame kind discriminator byte following the `4B u32 BE` length prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// UTF-8 JSON control envelope (`0x01`).
    Control = 0x01,
    /// Raw binary PTY stream payload (`0x02`).
    PtyBinary = 0x02,
    /// Legacy single-frame terminal restore payload (`0x05`).
    Restore = 0x05,
    /// JSON metadata opening a chunked terminal replay (`0x06`).
    ReplayBegin = 0x06,
    /// Raw replay chunk bytes (`0x07`, `<= 64 KiB`).
    ReplayData = 0x07,
    /// Marker closing a chunked terminal replay (`0x08`).
    ReplayEnd = 0x08,
}

impl FrameKind {
    /// Converts a wire discriminator byte into a [`FrameKind`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Control),
            0x02 => Some(Self::PtyBinary),
            0x05 => Some(Self::Restore),
            0x06 => Some(Self::ReplayBegin),
            0x07 => Some(Self::ReplayData),
            0x08 => Some(Self::ReplayEnd),
            _ => None,
        }
    }

    /// Returns `true` for replay frame kinds (`0x05`–`0x08`).
    pub const fn is_replay(self) -> bool {
        matches!(
            self,
            Self::Restore | Self::ReplayBegin | Self::ReplayData | Self::ReplayEnd
        )
    }
}

/// Replay binary frame carried in `0x05`–`0x08` wire frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayBinaryFrame {
    /// One of [`FrameKind::Restore`], [`FrameKind::ReplayBegin`], [`FrameKind::ReplayData`], or [`FrameKind::ReplayEnd`].
    pub kind: FrameKind,
    /// Numeric terminal slot assigned by the worker.
    pub terminal_slot: u32,
    /// Exact `replayRevision` boundary captured after flushing pending output.
    pub revision: u64,
    /// Frame payload bytes (JSON metadata for `0x06`, raw ANSI bytes for `0x05`/`0x07`, empty for `0x08`).
    pub data: Vec<u8>,
}

/// Decoded raw wire frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// Frame kind (`0x01` control JSON or `0x02` PTY binary).
    pub kind: FrameKind,
    /// Raw payload bytes (excluding the 5-byte header).
    pub payload: Vec<u8>,
}

/// Raw binary PTY payload carried in [`FrameKind::PtyBinary`] (`0x02`) frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyBinaryFrame {
    /// Numeric terminal slot assigned by the worker.
    pub terminal_slot: u32,
    /// Monotonic revision sequence for output ordering and replay deduplication.
    pub revision: u64,
    /// Raw PTY stdout/stderr bytes (worker -> controller) or stdin bytes (controller -> worker).
    pub data: Vec<u8>,
}

/// Public summary of a terminal hosted by a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    /// Stable domain terminal identifier.
    pub terminal_id: String,
    /// Numeric slot used in `0x02` binary frames.
    pub terminal_slot: u32,
    /// Display title (initial or updated via `setTitle` / OSC).
    pub title: String,
    /// Child process PID when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Current terminal rows.
    pub rows: u16,
    /// Current terminal columns.
    pub cols: u16,
    /// Initial working directory when specified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Creation timestamp (ISO-8601 UTC ms).
    pub created_at: String,
    /// Whether the underlying PTY process is currently alive.
    pub alive: bool,
    /// Exit code once the PTY process terminates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Latest emitted output revision.
    pub latest_revision: u64,
}

/// Frozen UTF-8 JSON control envelope carried in [`FrameKind::Control`] (`0x01`) frames.
///
/// The handshake (`hello`, `helloAck`) and lifecycle commands (`listTerminals`, `shutdown`,
/// `setTitle`) remain permanently frozen across worker protocol versions so newer daemons can
/// inspect, retitle, or drain older workers safely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ControlMessage {
    /// First-frame authentication handshake from controller to worker (`HELLO_TIMEOUT = 5s`).
    Hello {
        /// Shared secret read from `<pid>.json`.
        secret: String,
        /// Controller protocol version.
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
    },
    /// Successful handshake acknowledgement from worker to controller.
    HelloAck {
        /// Worker OS PID.
        pid: u32,
        /// Worker protocol version.
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
    },
    /// Frozen command requesting the worker's live and exited terminal inventory.
    ListTerminals,
    /// Reply to [`ControlMessage::ListTerminals`].
    ListTerminalsResult {
        /// Terminals known to the worker.
        terminals: Vec<TerminalInfo>,
    },
    /// Frozen command requesting graceful worker shutdown.
    Shutdown {
        /// Optional audit reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Reply acknowledging [`ControlMessage::Shutdown`].
    ShutdownAck,
    /// Frozen command updating a terminal's display title.
    SetTitle {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// New title string.
        title: String,
    },
    /// Reply acknowledging [`ControlMessage::SetTitle`].
    SetTitleAck {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Applied title string.
        title: String,
    },
    /// Spawns a new PTY terminal (rejected when worker is draining as `previous`).
    CreateTerminal {
        /// Optional caller-supplied terminal identifier (UUID generated if omitted).
        #[serde(
            default,
            rename = "terminalId",
            skip_serializing_if = "Option::is_none"
        )]
        terminal_id: Option<String>,
        /// Optional command executable (defaults to platform shell).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Command arguments (`shell: false`).
        #[serde(default)]
        args: Vec<String>,
        /// Optional initial working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Additional environment variables.
        #[serde(default)]
        env: BTreeMap<String, String>,
        /// Initial column count (clamped to `>= 1`).
        #[serde(default = "default_cols")]
        cols: u16,
        /// Initial row count (clamped to `>= 1`).
        #[serde(default = "default_rows")]
        rows: u16,
        /// Optional initial title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Reply containing the newly created terminal descriptor.
    CreateTerminalResult {
        /// Created terminal summary.
        terminal: TerminalInfo,
    },
    /// Subscribes the current controller connection to a terminal's `0x02` output stream.
    AttachTerminal {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    /// Reply acknowledging [`ControlMessage::AttachTerminal`].
    AttachTerminalResult {
        /// Current terminal summary.
        terminal: TerminalInfo,
        /// Latest output revision already emitted by the terminal.
        #[serde(rename = "latestRevision")]
        latest_revision: u64,
    },
    /// Unsubscribes the current controller connection from a terminal's output stream.
    DetachTerminal {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    /// Resizes an active PTY terminal.
    Resize {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// New column count (`>= 1`).
        cols: u16,
        /// New row count (`>= 1`).
        rows: u16,
    },
    /// Terminates a PTY terminal.
    KillTerminal {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    /// Reply acknowledging [`ControlMessage::KillTerminal`].
    KillTerminalAck {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    /// Notification emitted when a terminal's PTY process exits.
    TerminalExit {
        /// Terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Terminal numeric slot.
        #[serde(rename = "terminalSlot")]
        terminal_slot: u32,
        /// Process exit code when reported.
        #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Signal name when reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        /// Revision associated with the exit boundary.
        revision: u64,
    },
    /// Notification emitted when a terminal's title changes.
    TerminalTitleChanged {
        /// Terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Terminal numeric slot.
        #[serde(rename = "terminalSlot")]
        terminal_slot: u32,
        /// Updated title.
        title: String,
        /// Revision associated with the title change.
        revision: u64,
    },
    /// Advertises optional connection capabilities (e.g. `"terminal_chunked_replay"`) and
    /// slow-client catch-up policy without altering the frozen `hello` envelope.
    SetCapabilities {
        /// Capability tokens supported by this controller/client.
        #[serde(default)]
        capabilities: Vec<String>,
        /// When `true`, exceeding `> 256 KiB` output AND `> 4 MiB` queued switches this viewer
        /// to a `500`-line + current screen catch-up replay instead of immediately disconnecting.
        #[serde(default, rename = "catchUpOnSlow")]
        catch_up_on_slow: bool,
    },
    /// Reply acknowledging [`ControlMessage::SetCapabilities`].
    SetCapabilitiesAck {
        /// Negotiated chunked replay support (`true` when `"terminal_chunked_replay"` advertised).
        #[serde(rename = "chunkedReplay")]
        chunked_replay: bool,
        /// Whether slow-client catch-up replay is enabled on this connection.
        #[serde(rename = "catchUpOnSlow")]
        catch_up_on_slow: bool,
    },
    /// Requests a flushed, one-shot ANSI replay snapshot for `terminalId`.
    ///
    /// Emits `snapshotReady` followed by either `ReplayBegin (0x06)` -> `ReplayData (0x07)` ->
    /// `ReplayEnd (0x08)` or legacy single-frame `Restore (0x05)`.
    RequestReplay {
        /// Target terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Optional override for chunked replay (`None` uses connection capability).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chunked: Option<bool>,
        /// Optional cap on trailing scrollback lines (e.g. `500` for catch-up replay).
        #[serde(
            default,
            rename = "maxHistoryLines",
            skip_serializing_if = "Option::is_none"
        )]
        max_history_lines: Option<usize>,
    },
    /// Boundary marker emitted immediately after flushing pending output and before replay frames.
    SnapshotReady {
        /// Terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Terminal numeric slot.
        #[serde(rename = "terminalSlot")]
        terminal_slot: u32,
        /// All PTY output frames with `revision <= replayRevision` are already included in the snapshot.
        #[serde(rename = "replayRevision")]
        replay_revision: u64,
        /// Viewport rows.
        rows: u32,
        /// Viewport columns.
        cols: u32,
        /// Scrollback history lines included in the replay snapshot.
        #[serde(rename = "retainedHistoryLines")]
        retained_history_lines: u64,
        /// True when triggered unsolicited by slow-client catch-up rather than `requestReplay`.
        #[serde(
            default,
            rename = "catchUp",
            skip_serializing_if = "std::ops::Not::not"
        )]
        catch_up: bool,
    },
    /// Notification emitted when a single terminal's VT engine panicked and was isolated/reset.
    TerminalFaultReset {
        /// Terminal identifier.
        #[serde(rename = "terminalId")]
        terminal_id: String,
        /// Terminal numeric slot.
        #[serde(rename = "terminalSlot")]
        terminal_slot: u32,
        /// Phase where the panic was caught (`"parse"` or `"serialize"`).
        phase: String,
        /// Revision boundary of the reset.
        revision: u64,
    },
    /// Structured error response with a stable machine-readable `code`.
    Error {
        /// Stable error code.
        code: String,
        /// Human-readable description.
        message: String,
    },
}

const fn default_cols() -> u16 {
    80
}

const fn default_rows() -> u16 {
    24
}

/// Errors produced during frame encoding, decoding, or stream transport.
#[derive(Debug, Error)]
pub enum FrameError {
    /// Underlying IO error.
    #[error("frame IO error: {0}")]
    Io(#[from] io::Error),
    /// Peer closed the stream before completing a frame.
    #[error("frame stream closed")]
    Closed,
    /// Frame payload exceeded [`MAX_FRAME_BYTES`] (`256 MiB`).
    #[error("frame payload length {len} exceeds limit of {limit} bytes")]
    FrameTooLarge {
        /// Declared or provided payload byte length.
        len: usize,
        /// Maximum allowed length (`256 MiB`).
        limit: usize,
    },
    /// Unknown frame kind byte.
    #[error("unknown frame kind byte: 0x{0:02x}")]
    UnknownKind(u8),
    /// `0x02` PTY binary frame payload shorter than `12` bytes.
    #[error("PTY binary frame truncated ({0} bytes < 12)")]
    TruncatedPtyPayload(usize),
    /// JSON control envelope serialization/deserialization error.
    #[error("control JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Compares two handshake secrets in constant time using SHA-256 digests and `subtle::ConstantTimeEq`.
///
/// Hashing both inputs avoids leaking expected secret length via early return.
pub fn verify_secret_constant_time(expected: &str, provided: &str) -> bool {
    let expected_hash = Sha256::digest(expected.as_bytes());
    let provided_hash = Sha256::digest(provided.as_bytes());
    bool::from(expected_hash.ct_eq(&provided_hash))
}

/// Encodes a [`PtyBinaryFrame`] payload as `[slot: u32 BE][revision: u64 BE][data...]`.
pub fn encode_pty_binary(frame: &PtyBinaryFrame) -> Vec<u8> {
    let mut out = Vec::with_capacity(PTY_BINARY_HEADER_BYTES + frame.data.len());
    out.extend_from_slice(&frame.terminal_slot.to_be_bytes());
    out.extend_from_slice(&frame.revision.to_be_bytes());
    out.extend_from_slice(&frame.data);
    out
}

/// Decodes a [`PtyBinaryFrame`] from a `0x02` frame payload.
pub fn decode_pty_binary(payload: &[u8]) -> Result<PtyBinaryFrame, FrameError> {
    if payload.len() < PTY_BINARY_HEADER_BYTES {
        return Err(FrameError::TruncatedPtyPayload(payload.len()));
    }
    let terminal_slot = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let revision = u64::from_be_bytes([
        payload[4],
        payload[5],
        payload[6],
        payload[7],
        payload[8],
        payload[9],
        payload[10],
        payload[11],
    ]);
    Ok(PtyBinaryFrame {
        terminal_slot,
        revision,
        data: payload[PTY_BINARY_HEADER_BYTES..].to_vec(),
    })
}

/// Encodes a complete framed packet `[len: u32 BE][kind: u8][payload...]`.
pub fn encode_frame(kind: FrameKind, payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::FrameTooLarge {
            len: payload.len(),
            limit: MAX_FRAME_BYTES,
        });
    }
    let mut buf = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.push(kind as u8);
    buf.extend_from_slice(payload);
    Ok(buf)
}

/// Writes one framed packet to `writer` and flushes it.
pub fn write_frame<W: Write>(
    writer: &mut W,
    kind: FrameKind,
    payload: &[u8],
) -> Result<(), FrameError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::FrameTooLarge {
            len: payload.len(),
            limit: MAX_FRAME_BYTES,
        });
    }
    let mut header = [0u8; FRAME_HEADER_BYTES];
    header[..4].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    header[4] = kind as u8;
    writer.write_all(&header)?;
    if !payload.is_empty() {
        writer.write_all(payload)?;
    }
    writer.flush()?;
    Ok(())
}

/// Writes a [`ControlMessage`] as a `0x01` UTF-8 JSON frame.
pub fn write_control<W: Write>(writer: &mut W, msg: &ControlMessage) -> Result<(), FrameError> {
    let bytes = serde_json::to_vec(msg)?;
    write_frame(writer, FrameKind::Control, &bytes)
}

/// Encodes a [`ReplayBinaryFrame`] payload as `[slot: u32 BE][revision: u64 BE][data...]`.
pub fn encode_replay_binary(frame: &ReplayBinaryFrame) -> Vec<u8> {
    let mut out = Vec::with_capacity(PTY_BINARY_HEADER_BYTES + frame.data.len());
    out.extend_from_slice(&frame.terminal_slot.to_be_bytes());
    out.extend_from_slice(&frame.revision.to_be_bytes());
    out.extend_from_slice(&frame.data);
    out
}

/// Decodes a [`ReplayBinaryFrame`] from a `0x05`–`0x08` frame payload.
pub fn decode_replay_binary(
    kind: FrameKind,
    payload: &[u8],
) -> Result<ReplayBinaryFrame, FrameError> {
    if !kind.is_replay() {
        return Err(FrameError::UnknownKind(kind as u8));
    }
    if payload.len() < PTY_BINARY_HEADER_BYTES {
        return Err(FrameError::TruncatedPtyPayload(payload.len()));
    }
    let terminal_slot = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let revision = u64::from_be_bytes([
        payload[4],
        payload[5],
        payload[6],
        payload[7],
        payload[8],
        payload[9],
        payload[10],
        payload[11],
    ]);
    Ok(ReplayBinaryFrame {
        kind,
        terminal_slot,
        revision,
        data: payload[PTY_BINARY_HEADER_BYTES..].to_vec(),
    })
}

/// Writes a [`ReplayBinaryFrame`] (`0x05`–`0x08`) to `writer`.
pub fn write_replay_binary<W: Write>(
    writer: &mut W,
    frame: &ReplayBinaryFrame,
) -> Result<(), FrameError> {
    let payload = encode_replay_binary(frame);
    write_frame(writer, frame.kind, &payload)
}

/// Writes a [`PtyBinaryFrame`] as a `0x02` raw binary PTY frame.
pub fn write_pty_binary<W: Write>(
    writer: &mut W,
    frame: &PtyBinaryFrame,
) -> Result<(), FrameError> {
    let payload = encode_pty_binary(frame);
    write_frame(writer, FrameKind::PtyBinary, &payload)
}

/// Reads a single frame from `reader`, rejecting payloads above [`MAX_FRAME_BYTES`].
pub fn read_frame<R: Read>(reader: &mut R) -> Result<RawFrame, FrameError> {
    read_frame_bounded(reader, MAX_FRAME_BYTES)
}

/// Reads a single frame from `reader`, rejecting payloads above `limit`.
pub fn read_frame_bounded<R: Read>(reader: &mut R, limit: usize) -> Result<RawFrame, FrameError> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    if !read_exact_or_eof(reader, &mut header)? {
        return Err(FrameError::Closed);
    }
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > limit {
        return Err(FrameError::FrameTooLarge { len, limit });
    }
    let kind = FrameKind::from_byte(header[4]).ok_or(FrameError::UnknownKind(header[4]))?;
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload)?;
    }
    Ok(RawFrame { kind, payload })
}

/// Parses a `0x01` frame payload as a [`ControlMessage`].
pub fn decode_control(payload: &[u8]) -> Result<ControlMessage, FrameError> {
    Ok(serde_json::from_slice(payload)?)
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut offset = 0usize;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => {
                if offset == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated frame header",
                ));
            }
            Ok(n) => offset += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_frame_bounded_rejects_oversized_pre_auth_hello() {
        let mut header = [0u8; FRAME_HEADER_BYTES];
        let oversized = (MAX_PRE_AUTH_HELLO_BYTES + 1) as u32;
        header[..4].copy_from_slice(&oversized.to_be_bytes());
        header[4] = FrameKind::Control as u8;
        let mut cursor = Cursor::new(header);
        let err = read_frame_bounded(&mut cursor, MAX_PRE_AUTH_HELLO_BYTES)
            .expect_err("oversized hello must be rejected");
        assert!(matches!(
            err,
            FrameError::FrameTooLarge {
                len,
                limit: MAX_PRE_AUTH_HELLO_BYTES
            } if len == MAX_PRE_AUTH_HELLO_BYTES + 1
        ));
    }
}

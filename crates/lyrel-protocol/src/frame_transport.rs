//! Sans-I/O `FrameTransport` (`0x31`) framing, chunking, and per-frame compression state machine.
//!
//! Sits immediately above [`crate::binary::demux`]. Default [`DeflateRawCodec`] is pure Rust
//! (`miniz_oxide`) and `wasm32-unknown-unknown`-clean, enforcing `max_output_bytes` **during**
//! streaming decompression to block decompression bombs without unbounded allocation.

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};
use miniz_oxide::deflate::compress_to_vec;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::binary::host_route::{HOST_ROUTE_OPCODE, decode_host_route_frame};
use crate::limits::{DEFAULT_FRAME_COMPRESSION_MIN_BYTES, MAX_WEBSOCKET_MESSAGE_BYTES};

/// Envelope opcode reserved for `FrameTransport` (`0x31`).
pub const FRAME_TRANSPORT_OPCODE: u8 = 0x31;
/// Wire format version for `FrameTransport` envelopes.
pub const FRAME_TRANSPORT_VERSION: u8 = 1;
/// Fixed envelope header length: `[opcode, version, kind, flags]`.
pub const FRAME_TRANSPORT_HEADER_BYTES: usize = 4;

/// Flag marking the first frame of a logical message.
pub const FRAME_FLAG_START: u8 = 0x01;
/// Flag marking the final frame of a logical message.
pub const FRAME_FLAG_END: u8 = 0x02;
/// Flag marking a compressed/encoded payload.
pub const FRAME_FLAG_ENCODED: u8 = 0x04;
/// Mask of all defined flag bits (`START | END | ENCODED`).
pub const FRAME_VALID_FLAGS_MASK: u8 = FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED;

/// Wire codec identifier for raw DEFLATE compression.
pub const FRAME_CODEC_DEFLATE_RAW: &str = "deflate-raw";

const INFLATE_CHUNK_BYTES: usize = 32 * 1024;

/// Payload kind encoded in byte `[2]` of a `0x31` frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// Strict UTF-8 text message (`0`).
    Text = 0,
    /// Opaque binary message (`1`).
    Binary = 1,
}

impl FrameKind {
    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Text),
            1 => Some(Self::Binary),
            _ => None,
        }
    }
}

/// Logical or wire frame carried by [`FrameTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFrame {
    /// WebSocket text frame.
    Text(String),
    /// WebSocket binary frame.
    Binary(Bytes),
}

impl TransportFrame {
    /// Returns the UTF-8 byte length for text or raw byte length for binary frames.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Binary(bytes) => bytes.len(),
        }
    }
}

/// Stateless per-frame byte transform plugged into [`FrameTransport`].
pub trait FrameCodec: Send + Sync {
    /// Wire codec ID negotiated in `frameCodecs` (e.g. `"deflate-raw"`).
    fn id(&self) -> &str;

    /// Compresses a complete raw logical payload.
    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, FrameTransportError>;

    /// Decompresses `input` while strictly refusing output exceeding `max_output_bytes`.
    fn decode(&self, input: &[u8], max_output_bytes: usize)
    -> Result<Vec<u8>, FrameTransportError>;
}

/// Default pure-Rust `deflate-raw` codec compatible with native and `wasm32-unknown-unknown`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeflateRawCodec;

impl FrameCodec for DeflateRawCodec {
    fn id(&self) -> &str {
        FRAME_CODEC_DEFLATE_RAW
    }

    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, FrameTransportError> {
        Ok(compress_to_vec(input, 6))
    }

    fn decode(
        &self,
        input: &[u8],
        max_output_bytes: usize,
    ) -> Result<Vec<u8>, FrameTransportError> {
        let mut state = InflateState::new_boxed(DataFormat::Raw);
        let mut output = Vec::with_capacity(
            input
                .len()
                .saturating_mul(2)
                .min(max_output_bytes)
                .min(INFLATE_CHUNK_BYTES),
        );
        let mut chunk = [0u8; INFLATE_CHUNK_BYTES];
        let mut in_pos = 0usize;

        loop {
            let result = inflate(&mut state, &input[in_pos..], &mut chunk, MZFlush::None);
            in_pos = in_pos.saturating_add(result.bytes_consumed);

            if result.bytes_written > 0 {
                let new_len = output
                    .len()
                    .checked_add(result.bytes_written)
                    .ok_or(FrameTransportError::MessageTooLarge)?;
                if new_len > max_output_bytes {
                    return Err(FrameTransportError::MessageTooLarge);
                }
                output.extend_from_slice(&chunk[..result.bytes_written]);
            }

            match result.status {
                Ok(MZStatus::StreamEnd) => return Ok(output),
                Ok(MZStatus::Ok) | Ok(MZStatus::NeedDict) => {
                    if result.bytes_consumed == 0 && result.bytes_written == 0 {
                        if in_pos >= input.len() {
                            return Err(FrameTransportError::Codec(
                                "truncated deflate-raw stream".to_owned(),
                            ));
                        }
                        return Err(FrameTransportError::Codec(
                            "deflate-raw stream made no progress".to_owned(),
                        ));
                    }
                }
                Err(MZError::Buf) => {
                    if result.bytes_consumed == 0 && result.bytes_written == 0 {
                        return Err(FrameTransportError::Codec(
                            "truncated or stalled deflate-raw stream".to_owned(),
                        ));
                    }
                }
                Err(err) => {
                    return Err(FrameTransportError::Codec(format!(
                        "deflate-raw decode error: {err:?}"
                    )));
                }
            }
        }
    }
}

/// Deterministic codec selection: picks the first server-advertised codec ID present locally.
pub fn select_frame_codec<'a>(
    server_codecs: &[String],
    local_codecs: &[&'a str],
) -> Option<&'a str> {
    for server_id in server_codecs {
        if let Some(&matched) = local_codecs
            .iter()
            .find(|&&local| local == server_id.as_str())
        {
            return Some(matched);
        }
    }
    None
}

/// Configuration for [`FrameTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTransportConfig {
    /// Maximum wire frame budget in bytes (must be `> 4`).
    pub frame_bytes: usize,
    /// Minimum raw message byte length before compression is attempted.
    pub min_compress_bytes: usize,
    /// Maximum logical or decoded message byte length (defaults to `100 MiB`).
    pub max_message_bytes: usize,
    /// Whether multi-chunk framing and raw `0x31` envelopes are permitted.
    pub outbound_chunking_enabled: bool,
}

impl Default for FrameTransportConfig {
    fn default() -> Self {
        Self {
            frame_bytes: 64 * 1024,
            min_compress_bytes: DEFAULT_FRAME_COMPRESSION_MIN_BYTES,
            max_message_bytes: MAX_WEBSOCKET_MESSAGE_BYTES,
            outbound_chunking_enabled: true,
        }
    }
}

/// Errors returned by [`FrameTransport`] and [`FrameCodec`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameTransportError {
    /// Configuration had `frame_bytes <= 4`.
    InvalidConfig(&'static str),
    /// Transport has already been closed.
    Closed,
    /// Message or decompressed output exceeded configured size limit.
    MessageTooLarge,
    /// Malformed `0x31` header or disallowed frame mode when chunking is disabled.
    InvalidHeader(&'static str),
    /// Invalid `START`/`END` chunk ordering.
    InvalidSequence(&'static str),
    /// Non-`0x31` frame arrived while a chunked sequence was in progress.
    InterruptedSequence,
    /// Frame `kind` (`text` vs `binary`) changed mid-sequence.
    KindChanged,
    /// `FLAG_ENCODED` flipped mid-sequence.
    EncodingChanged,
    /// Encoded frame arrived without a negotiated codec.
    MissingCodec,
    /// Reassembled/decompressed text payload failed strict UTF-8 validation.
    InvalidUtf8,
    /// Underlying codec compression or decompression failure.
    Codec(String),
}

impl fmt::Display for FrameTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid frame transport config: {msg}"),
            Self::Closed => f.write_str("frame transport is closed"),
            Self::MessageTooLarge => f.write_str("frame message exceeds maximum size"),
            Self::InvalidHeader(msg) => write!(f, "invalid 0x31 frame header: {msg}"),
            Self::InvalidSequence(msg) => write!(f, "invalid chunk sequence: {msg}"),
            Self::InterruptedSequence => {
                f.write_str("non-0x31 frame interleaved during chunked reassembly")
            }
            Self::KindChanged => f.write_str("chunk frame kind changed mid-sequence"),
            Self::EncodingChanged => f.write_str("chunk ENCODED flag flipped mid-sequence"),
            Self::MissingCodec => f.write_str("encoded frame received without negotiated codec"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 after frame reassembly"),
            Self::Codec(msg) => write!(f, "frame codec error: {msg}"),
        }
    }
}

impl std::error::Error for FrameTransportError {}

/// Returns `true` when `frame` is a `host-route` (`0x30`) frame whose enclosed payload is
/// already wrapped in a `0x31 v1` envelope with `FLAG_ENCODED` set.
pub fn inner_already_encoded(frame: &TransportFrame) -> bool {
    let TransportFrame::Binary(bytes) = frame else {
        return false;
    };
    if bytes.first() != Some(&HOST_ROUTE_OPCODE) {
        return false;
    }
    let Ok(routed) = decode_host_route_frame(bytes.clone()) else {
        return false;
    };
    let inner = routed.payload;
    inner.len() > FRAME_TRANSPORT_HEADER_BYTES
        && inner[0] == FRAME_TRANSPORT_OPCODE
        && inner[1] == FRAME_TRANSPORT_VERSION
        && (inner[3] & FRAME_FLAG_ENCODED) != 0
}

struct AssemblyState {
    kind: FrameKind,
    encoded: bool,
    buffer: Vec<u8>,
}

/// Sans-I/O ordered framing and optional per-frame compression state machine (`0x31`).
pub struct FrameTransport {
    config: FrameTransportConfig,
    codec: Option<Box<dyn FrameCodec>>,
    assembly: Option<AssemblyState>,
    closed: bool,
}

impl FrameTransport {
    /// Creates a new transport with an optional negotiated [`FrameCodec`].
    pub fn new(
        config: FrameTransportConfig,
        codec: Option<Box<dyn FrameCodec>>,
    ) -> Result<Self, FrameTransportError> {
        if config.frame_bytes <= FRAME_TRANSPORT_HEADER_BYTES {
            return Err(FrameTransportError::InvalidConfig(
                "frame_bytes must be > 4",
            ));
        }
        Ok(Self {
            config,
            codec,
            assembly: None,
            closed: false,
        })
    }

    /// Creates a new transport using the default pure-Rust [`DeflateRawCodec`].
    pub fn with_deflate_raw(config: FrameTransportConfig) -> Result<Self, FrameTransportError> {
        Self::new(config, Some(Box::new(DeflateRawCodec)))
    }

    /// Updates whether multi-chunk outbound/inbound framing is enabled.
    pub fn set_outbound_chunking_enabled(&mut self, enabled: bool) {
        self.config.outbound_chunking_enabled = enabled;
    }

    /// Replaces the negotiated frame codec.
    pub fn set_codec(&mut self, codec: Option<Box<dyn FrameCodec>>) {
        self.codec = codec;
    }

    /// Returns `true` when an incomplete chunked inbound sequence is buffered.
    pub fn is_assembling(&self) -> bool {
        self.assembly.is_some()
    }

    /// Returns `true` after [`Self::close`] has been called.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Clears any partial inbound chunk reassembly state without closing the transport.
    pub fn reset(&mut self) {
        self.assembly = None;
    }

    /// Clears partial reassembly state and permanently closes the transport.
    pub fn close(&mut self) {
        self.assembly = None;
        self.codec = None;
        self.closed = true;
    }

    /// Encodes one logical outbound frame into one or more wire frames.
    pub fn encode_outbound(
        &self,
        frame: TransportFrame,
    ) -> Result<Vec<TransportFrame>, FrameTransportError> {
        if self.closed {
            return Err(FrameTransportError::Closed);
        }
        let byte_len = frame.byte_len();
        if byte_len > self.config.max_message_bytes {
            return Err(FrameTransportError::MessageTooLarge);
        }

        let can_chunk = self.config.outbound_chunking_enabled;
        let should_encode = self.codec.is_some()
            && byte_len >= self.config.min_compress_bytes
            && !inner_already_encoded(&frame);

        if should_encode && let Some(codec) = &self.codec {
            let (kind, raw_bytes): (FrameKind, &[u8]) = match &frame {
                TransportFrame::Text(text) => (FrameKind::Text, text.as_bytes()),
                TransportFrame::Binary(bytes) => (FrameKind::Binary, bytes.as_ref()),
            };
            let encoded = codec.encode(raw_bytes)?;
            if encoded.len().saturating_add(FRAME_TRANSPORT_HEADER_BYTES) < raw_bytes.len() {
                let single_wire_len = encoded.len().saturating_add(FRAME_TRANSPORT_HEADER_BYTES);
                if single_wire_len <= self.config.frame_bytes || !can_chunk {
                    if !can_chunk && single_wire_len > self.config.frame_bytes {
                        return Err(FrameTransportError::MessageTooLarge);
                    }
                    return Ok(vec![wrap_envelope(
                        kind,
                        FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED,
                        &encoded,
                    )]);
                }
                return Ok(chunk_bytes(&encoded, kind, true, self.config.frame_bytes));
            }
        }

        // Send raw (uncompressed) or chunk if enabled and over frame budget.
        if can_chunk && byte_len > self.config.frame_bytes {
            let (kind, raw_bytes): (FrameKind, &[u8]) = match &frame {
                TransportFrame::Text(text) => (FrameKind::Text, text.as_bytes()),
                TransportFrame::Binary(bytes) => (FrameKind::Binary, bytes.as_ref()),
            };
            return Ok(chunk_bytes(raw_bytes, kind, false, self.config.frame_bytes));
        }

        if !can_chunk && byte_len > self.config.frame_bytes {
            return Err(FrameTransportError::MessageTooLarge);
        }

        Ok(vec![frame])
    }

    /// Consumes one inbound wire frame, returning `Ok(Some(frame))` once a logical frame completes.
    ///
    /// On any protocol error, partial assembly state is cleared via [`Self::reset`] so corrupt
    /// fragments cannot leak into subsequent calls.
    pub fn decode_inbound(
        &mut self,
        frame: TransportFrame,
    ) -> Result<Option<TransportFrame>, FrameTransportError> {
        if self.closed {
            return Err(FrameTransportError::Closed);
        }
        let result = self.decode_inbound_inner(frame);
        if result.is_err() {
            self.reset();
        }
        result
    }

    fn decode_inbound_inner(
        &mut self,
        frame: TransportFrame,
    ) -> Result<Option<TransportFrame>, FrameTransportError> {
        let is_envelope = matches!(
            &frame,
            TransportFrame::Binary(bytes) if bytes.first() == Some(&FRAME_TRANSPORT_OPCODE)
        );
        if !is_envelope {
            if self.assembly.is_some() {
                return Err(FrameTransportError::InterruptedSequence);
            }
            if frame.byte_len() > self.config.max_message_bytes {
                return Err(FrameTransportError::MessageTooLarge);
            }
            return Ok(Some(frame));
        }

        let TransportFrame::Binary(bytes) = frame else {
            return Err(FrameTransportError::InvalidHeader("expected binary frame"));
        };
        if bytes.len() <= FRAME_TRANSPORT_HEADER_BYTES {
            return Err(FrameTransportError::InvalidHeader("envelope too short"));
        }
        if bytes[1] != FRAME_TRANSPORT_VERSION {
            return Err(FrameTransportError::InvalidHeader("unsupported version"));
        }
        let kind = FrameKind::from_byte(bytes[2])
            .ok_or(FrameTransportError::InvalidHeader("invalid frame kind"))?;
        let flags = bytes[3];
        if (flags & !FRAME_VALID_FLAGS_MASK) != 0 {
            return Err(FrameTransportError::InvalidHeader("unknown flag bits set"));
        }

        let start = (flags & FRAME_FLAG_START) != 0;
        let end = (flags & FRAME_FLAG_END) != 0;
        let encoded = (flags & FRAME_FLAG_ENCODED) != 0;

        if encoded && self.codec.is_none() {
            return Err(FrameTransportError::MissingCodec);
        }
        if (!encoded || !(start && end)) && !self.config.outbound_chunking_enabled {
            return Err(FrameTransportError::InvalidHeader(
                "chunked or raw 0x31 frames rejected when chunking is disabled",
            ));
        }
        if start == self.assembly.is_some() {
            return Err(FrameTransportError::InvalidSequence(
                "START flag does not match assembly state",
            ));
        }

        let payload = &bytes[FRAME_TRANSPORT_HEADER_BYTES..];

        // Single-frame encoded fast path (0x07).
        if start && end && encoded {
            if payload.len() > self.config.max_message_bytes {
                return Err(FrameTransportError::MessageTooLarge);
            }
            let decoded = self.decompress(payload)?;
            return finalize_frame(kind, decoded).map(Some);
        }

        if start {
            self.assembly = Some(AssemblyState {
                kind,
                encoded,
                buffer: Vec::new(),
            });
        }

        let Some(state) = self.assembly.as_mut() else {
            return Err(FrameTransportError::InvalidSequence(
                "missing assembly state",
            ));
        };
        if kind != state.kind {
            return Err(FrameTransportError::KindChanged);
        }
        if encoded != state.encoded {
            return Err(FrameTransportError::EncodingChanged);
        }

        let new_len = state
            .buffer
            .len()
            .checked_add(payload.len())
            .ok_or(FrameTransportError::MessageTooLarge)?;
        if new_len > self.config.max_message_bytes {
            return Err(FrameTransportError::MessageTooLarge);
        }
        state.buffer.extend_from_slice(payload);

        if !end {
            return Ok(None);
        }

        let finished = self
            .assembly
            .take()
            .ok_or(FrameTransportError::InvalidSequence(
                "missing assembly state",
            ))?;
        let final_bytes = if finished.encoded {
            self.decompress(&finished.buffer)?
        } else {
            finished.buffer
        };
        finalize_frame(finished.kind, final_bytes).map(Some)
    }

    fn decompress(&self, input: &[u8]) -> Result<Vec<u8>, FrameTransportError> {
        let Some(codec) = &self.codec else {
            return Err(FrameTransportError::MissingCodec);
        };
        let decoded = codec.decode(input, self.config.max_message_bytes)?;
        if decoded.len() > self.config.max_message_bytes {
            return Err(FrameTransportError::MessageTooLarge);
        }
        Ok(decoded)
    }
}

fn wrap_envelope(kind: FrameKind, flags: u8, payload: &[u8]) -> TransportFrame {
    let mut out = BytesMut::with_capacity(FRAME_TRANSPORT_HEADER_BYTES + payload.len());
    out.put_u8(FRAME_TRANSPORT_OPCODE);
    out.put_u8(FRAME_TRANSPORT_VERSION);
    out.put_u8(kind as u8);
    out.put_u8(flags);
    out.extend_from_slice(payload);
    TransportFrame::Binary(out.freeze())
}

fn chunk_bytes(
    bytes: &[u8],
    kind: FrameKind,
    encoded: bool,
    frame_bytes: usize,
) -> Vec<TransportFrame> {
    let capacity = frame_bytes - FRAME_TRANSPORT_HEADER_BYTES;
    let encoded_bit = if encoded { FRAME_FLAG_ENCODED } else { 0 };
    let mut frames = Vec::with_capacity(bytes.len().div_ceil(capacity));
    let mut offset = 0usize;

    while offset < bytes.len() {
        let end = (offset + capacity).min(bytes.len());
        let mut flags = encoded_bit;
        if offset == 0 {
            flags |= FRAME_FLAG_START;
        }
        if end == bytes.len() {
            flags |= FRAME_FLAG_END;
        }
        frames.push(wrap_envelope(kind, flags, &bytes[offset..end]));
        offset = end;
    }

    frames
}

fn finalize_frame(kind: FrameKind, bytes: Vec<u8>) -> Result<TransportFrame, FrameTransportError> {
    match kind {
        FrameKind::Text => {
            let text = String::from_utf8(bytes).map_err(|_| FrameTransportError::InvalidUtf8)?;
            Ok(TransportFrame::Text(text))
        }
        FrameKind::Binary => Ok(TransportFrame::Binary(Bytes::from(bytes))),
    }
}

//! Authenticated application-frame framing over Noise transport messages.
//!
//! Wire layout:
//! ```text
//! chunk plaintext = kind(1) || flags(1) || totalLength(u32 BE) || data(<=65513)
//! wire record     = (ciphertextLength(u16 BE) || ciphertext(plaintext + 16B tag))+
//! ```
//!
//! Transport associated data is always empty (`&[]`) per Noise spec §5.

use crate::error::{CryptoError, CryptoErrorCode};
use crate::noise::CipherState;

pub use crate::noise::{NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES};

const KIND_TEXT: u8 = 0x00;
const KIND_BINARY: u8 = 0x01;
const FLAG_FIRST: u8 = 0x01;
const FLAG_FINAL: u8 = 0x02;
const EMPTY_AD: &[u8] = &[];

/// Chunk header size inside the authenticated plaintext (`kind + flags + totalLength`).
pub const HEADER_BYTES: usize = 6;
/// Wire length prefix size in bytes (`ciphertextLength: u16 BE`).
pub const LENGTH_PREFIX_BYTES: usize = 2;
/// Maximum application payload bytes carried in a single Noise chunk (`65513`).
pub const MAX_CHUNK_DATA_BYTES: usize = NOISE_MAX_MESSAGE_BYTES - NOISE_TAG_BYTES - HEADER_BYTES;
/// Per-chunk wire overhead (`LENGTH_PREFIX_BYTES + HEADER_BYTES + NOISE_TAG_BYTES = 24`).
pub const CHUNK_OVERHEAD_BYTES: usize = LENGTH_PREFIX_BYTES + HEADER_BYTES + NOISE_TAG_BYTES;
/// Maximum application frame size expressible in the 32-bit `totalLength` field.
pub const MAX_FRAME_BYTES: u32 = 0xffff_ffff;

/// Application frame kind encoded in byte 0 of each chunk header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// UTF-8 text frame (`0x00`).
    Text = KIND_TEXT,
    /// Raw binary frame (`0x01`).
    Binary = KIND_BINARY,
}

impl FrameKind {
    fn from_byte(byte: u8) -> Result<Self, CryptoError> {
        match byte {
            KIND_TEXT => Ok(Self::Text),
            KIND_BINARY => Ok(Self::Binary),
            _ => Err(CryptoError::new(
                CryptoErrorCode::InvalidFrameKind,
                "invalid frame kind",
            )),
        }
    }
}

/// Reassembled authenticated application frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    /// Frame kind (`Text` or `Binary`).
    pub kind: FrameKind,
    /// Reassembled plaintext bytes.
    pub data: Vec<u8>,
}

/// Returns the number of Noise chunks required for a frame of `frame_bytes`.
pub fn chunk_count(frame_bytes: u64) -> u64 {
    if frame_bytes == 0 {
        return 1;
    }
    let chunk_size = MAX_CHUNK_DATA_BYTES as u64;
    frame_bytes.div_ceil(chunk_size)
}

/// Returns the exact protected wire byte length for a frame of `frame_bytes`.
///
/// Uses checked `u64` arithmetic so 32-bit `wasm32` targets cannot overflow.
pub fn protected_record_byte_length(frame_bytes: u64) -> Result<u64, CryptoError> {
    if frame_bytes > u64::from(MAX_FRAME_BYTES) {
        return Err(CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "frame exceeds MAX_FRAME_BYTES",
        ));
    }
    let overhead = chunk_count(frame_bytes)
        .checked_mul(CHUNK_OVERHEAD_BYTES as u64)
        .ok_or_else(|| {
            CryptoError::new(
                CryptoErrorCode::FrameTooLarge,
                "record byte length overflow",
            )
        })?;
    frame_bytes.checked_add(overhead).ok_or_else(|| {
        CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "record byte length overflow",
        )
    })
}

/// Encodes one application frame into a protected wire record.
///
/// Nonces are reserved synchronously per chunk via `sender.encrypt_with_ad`.
pub fn encode_protected_record(
    kind: FrameKind,
    frame: &[u8],
    sender: &mut CipherState,
) -> Result<Vec<u8>, CryptoError> {
    let frame_len = frame.len() as u64;
    let total_wire = protected_record_byte_length(frame_len)?;
    let total_wire_usize = usize::try_from(total_wire).map_err(|_| {
        CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "record exceeds platform usize",
        )
    })?;
    let total_len_u32 = u32::try_from(frame.len()).map_err(|_| {
        CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "frame exceeds MAX_FRAME_BYTES",
        )
    })?;

    let chunks = chunk_count(frame_len) as usize;
    let mut out = Vec::with_capacity(total_wire_usize);
    let mut plaintext = Vec::with_capacity(HEADER_BYTES + frame.len().min(MAX_CHUNK_DATA_BYTES));

    for index in 0..chunks {
        let start = index * MAX_CHUNK_DATA_BYTES;
        let end = frame.len().min(start + MAX_CHUNK_DATA_BYTES);
        let data = &frame[start..end];

        let mut flags = 0u8;
        if index == 0 {
            flags |= FLAG_FIRST;
        }
        if index == chunks - 1 {
            flags |= FLAG_FINAL;
        }

        plaintext.clear();
        plaintext.push(kind as u8);
        plaintext.push(flags);
        plaintext.extend_from_slice(&total_len_u32.to_be_bytes());
        plaintext.extend_from_slice(data);

        let ciphertext = sender.encrypt_with_ad(EMPTY_AD, &plaintext)?;
        let ct_len = u16::try_from(ciphertext.len()).map_err(|_| {
            CryptoError::new(
                CryptoErrorCode::InvalidChunkLength,
                "ciphertext exceeds u16 length prefix",
            )
        })?;
        out.extend_from_slice(&ct_len.to_be_bytes());
        out.extend_from_slice(&ciphertext);
    }

    debug_assert_eq!(out.len(), total_wire_usize);
    Ok(out)
}

/// Decodes one protected wire record enforcing `MAX_FRAME_BYTES`.
///
/// Chunks are authenticated strictly in order; on error, callers must close the channel.
pub fn decode_protected_record(
    record: &[u8],
    receiver: &mut CipherState,
) -> Result<DecodedFrame, CryptoError> {
    decode_protected_record_with_limit(record, receiver, MAX_FRAME_BYTES as usize)
}

/// Decodes one protected wire record enforcing `max_frame_bytes` before allocation.
pub fn decode_protected_record_with_limit(
    record: &[u8],
    receiver: &mut CipherState,
    max_frame_bytes: usize,
) -> Result<DecodedFrame, CryptoError> {
    let mut offset = 0usize;
    let mut assembly: Option<RecordAssembly> = None;

    while offset < record.len() {
        if let Some(ref state) = assembly
            && state.index >= state.expected_chunks
        {
            return Err(CryptoError::new(
                CryptoErrorCode::UnexpectedChunkAfterFinal,
                "unexpected chunk after final",
            ));
        }

        let (chunk, next) = read_chunk(record, offset, receiver)?;
        offset = next;
        assembly = Some(match assembly {
            None => start_assembly(chunk, record.len(), max_frame_bytes)?,
            Some(state) => continue_assembly(state, chunk)?,
        });
    }

    let state =
        assembly.ok_or_else(|| CryptoError::new(CryptoErrorCode::EmptyRecord, "empty record"))?;
    if state.index != state.expected_chunks || state.frame.len() != state.total_length {
        return Err(CryptoError::new(
            CryptoErrorCode::RecordIncomplete,
            "record incomplete",
        ));
    }
    Ok(DecodedFrame {
        kind: state.kind,
        data: state.frame,
    })
}

struct Chunk {
    kind: FrameKind,
    is_first: bool,
    is_final: bool,
    total_length: u32,
    data: Vec<u8>,
}

struct RecordAssembly {
    kind: FrameKind,
    total_length: usize,
    expected_chunks: u64,
    frame: Vec<u8>,
    index: u64,
}

fn read_chunk(
    record: &[u8],
    offset: usize,
    receiver: &mut CipherState,
) -> Result<(Chunk, usize), CryptoError> {
    if record.len() - offset < LENGTH_PREFIX_BYTES {
        return Err(CryptoError::new(
            CryptoErrorCode::RecordTruncated,
            "record truncated before length prefix",
        ));
    }
    let ciphertext_len = usize::from(u16::from_be_bytes([record[offset], record[offset + 1]]));
    let start = offset + LENGTH_PREFIX_BYTES;
    if !(NOISE_TAG_BYTES + HEADER_BYTES..=NOISE_MAX_MESSAGE_BYTES).contains(&ciphertext_len) {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidChunkLength,
            "invalid chunk length",
        ));
    }
    if record.len() - start < ciphertext_len {
        return Err(CryptoError::new(
            CryptoErrorCode::RecordTruncated,
            "record truncated inside chunk ciphertext",
        ));
    }

    let plaintext = receiver.decrypt_with_ad(EMPTY_AD, &record[start..start + ciphertext_len])?;
    if plaintext.len() < HEADER_BYTES {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidChunkLength,
            "decrypted chunk shorter than header",
        ));
    }
    let flags = plaintext[1];
    if (flags & !(FLAG_FIRST | FLAG_FINAL)) != 0 {
        return Err(CryptoError::new(
            CryptoErrorCode::ReservedChunkFlagSet,
            "reserved chunk flag set",
        ));
    }
    let kind = FrameKind::from_byte(plaintext[0])?;
    let total_length = u32::from_be_bytes([plaintext[2], plaintext[3], plaintext[4], plaintext[5]]);
    let data = plaintext[HEADER_BYTES..].to_vec();

    Ok((
        Chunk {
            kind,
            is_first: (flags & FLAG_FIRST) != 0,
            is_final: (flags & FLAG_FINAL) != 0,
            total_length,
            data,
        },
        start + ciphertext_len,
    ))
}

fn start_assembly(
    chunk: Chunk,
    record_byte_length: usize,
    max_frame_bytes: usize,
) -> Result<RecordAssembly, CryptoError> {
    if !chunk.is_first {
        return Err(CryptoError::new(
            CryptoErrorCode::MissingFirstFlag,
            "record does not start with FIRST flag",
        ));
    }
    let total_len_u64 = u64::from(chunk.total_length);
    let expected_wire = protected_record_byte_length(total_len_u64)?;
    // Anti-OOM check: verify exact wire size AND caller limit before allocating `frame`.
    if expected_wire != record_byte_length as u64 {
        return Err(CryptoError::new(
            CryptoErrorCode::RecordLengthMismatch,
            "record length mismatch",
        ));
    }
    let total_length = usize::try_from(total_len_u64).map_err(|_| {
        CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "frame exceeds platform usize",
        )
    })?;
    if total_length > max_frame_bytes {
        return Err(CryptoError::new(
            CryptoErrorCode::FrameTooLarge,
            "frame exceeds configured max_frame_bytes",
        ));
    }
    let assembly = RecordAssembly {
        kind: chunk.kind,
        total_length,
        expected_chunks: chunk_count(total_len_u64),
        frame: Vec::with_capacity(total_length),
        index: 0,
    };
    append_chunk(assembly, chunk)
}

fn continue_assembly(
    assembly: RecordAssembly,
    chunk: Chunk,
) -> Result<RecordAssembly, CryptoError> {
    if chunk.is_first {
        return Err(CryptoError::new(
            CryptoErrorCode::RepeatedFirstFlag,
            "FIRST flag repeated inside record",
        ));
    }
    if chunk.kind != assembly.kind {
        return Err(CryptoError::new(
            CryptoErrorCode::FrameKindChanged,
            "frame kind changed inside record",
        ));
    }
    if chunk.total_length as usize != assembly.total_length {
        return Err(CryptoError::new(
            CryptoErrorCode::FrameLengthChanged,
            "frame length changed inside record",
        ));
    }
    append_chunk(assembly, chunk)
}

fn append_chunk(mut assembly: RecordAssembly, chunk: Chunk) -> Result<RecordAssembly, CryptoError> {
    let is_last_expected = assembly.index == assembly.expected_chunks - 1;
    if chunk.is_final != is_last_expected {
        return Err(CryptoError::new(
            CryptoErrorCode::FinalFlagMismatch,
            "FINAL flag mismatch",
        ));
    }
    let expected_data = if is_last_expected {
        assembly.total_length - (assembly.index as usize) * MAX_CHUNK_DATA_BYTES
    } else {
        MAX_CHUNK_DATA_BYTES
    };
    if chunk.data.len() != expected_data {
        return Err(CryptoError::new(
            CryptoErrorCode::ChunkSizeMismatch,
            "chunk size mismatch",
        ));
    }
    assembly.frame.extend_from_slice(&chunk.data);
    assembly.index += 1;
    Ok(assembly)
}

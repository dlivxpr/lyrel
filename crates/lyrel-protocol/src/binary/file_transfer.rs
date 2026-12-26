//! File transfer binary frame codec (opcodes `0x10`–`0x12`).
//!
//! Wire layouts:
//! - `0x10 FileBegin`: `[0x10][reqIdLen: u8 (1..=255)][reqId: UTF-8][metaLen: u16 BE][metaJSON]`
//! - `0x11 FileChunk`: `[0x11][reqIdLen: u8 (1..=255)][reqId: UTF-8][payload...]`
//! - `0x12 FileEnd`:   `[0x12][reqIdLen: u8 (1..=255)][reqId: UTF-8]` (no trailing bytes)

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

/// Opcodes for binary file transfer frames (`0x10`–`0x12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FileTransferOpcode {
    /// Begins a streamed file transfer with JSON metadata.
    FileBegin = 0x10,
    /// Carries raw file bytes for an active transfer.
    FileChunk = 0x11,
    /// Completes a streamed file transfer (must have zero trailing bytes).
    FileEnd = 0x12,
}

impl FileTransferOpcode {
    /// Converts a raw opcode byte into a [`FileTransferOpcode`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x10 => Some(Self::FileBegin),
            0x11 => Some(Self::FileChunk),
            0x12 => Some(Self::FileEnd),
            _ => None,
        }
    }
}

/// Content encoding advertised in [`FileBeginMetadata`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileEncoding {
    /// UTF-8 text file content.
    #[serde(rename = "utf-8")]
    Utf8,
    /// Opaque binary file content.
    #[serde(rename = "binary")]
    Binary,
}

/// Metadata JSON header carried by a [`FileTransferFrame::Begin`] (`0x10`) frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileBeginMetadata {
    /// Non-empty MIME type string.
    pub mime: String,
    /// Declared total file size in bytes.
    pub size: u64,
    /// Transfer encoding (`"utf-8"` or `"binary"`).
    pub encoding: FileEncoding,
    /// Last-modified timestamp string.
    pub modified_at: String,
    /// Optional revision or ETag token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Optional suggested filename.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

/// Decoded file transfer binary frame using zero-copy [`Bytes`] for chunk payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTransferFrame {
    /// `0x10 FileBegin` frame.
    Begin {
        /// Transfer request ID (`1..=255` UTF-8 bytes).
        request_id: String,
        /// Parsed file metadata.
        metadata: FileBeginMetadata,
    },
    /// `0x11 FileChunk` frame.
    Chunk {
        /// Transfer request ID (`1..=255` UTF-8 bytes).
        request_id: String,
        /// Zero-copy slice of raw chunk bytes.
        payload: Bytes,
    },
    /// `0x12 FileEnd` frame (zero trailing bytes).
    End {
        /// Transfer request ID (`1..=255` UTF-8 bytes).
        request_id: String,
    },
}

/// Errors produced when encoding or decoding file transfer frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTransferError {
    /// Frame ended prematurely.
    Truncated,
    /// Byte 0 is not `0x10`–`0x12`.
    UnknownOpcode(u8),
    /// `requestId` UTF-8 byte length is outside `1..=255`.
    InvalidRequestIdLength(usize),
    /// `requestId` or metadata JSON failed strict UTF-8 decoding.
    InvalidUtf8,
    /// `FileBegin` metadata length exceeded `u16::MAX` during encoding.
    MetadataTooLarge(usize),
    /// `FileBegin` declared `metaLen` did not exactly match remaining bytes.
    MetadataLengthMismatch {
        /// Length encoded in the `u16 BE` field.
        declared: usize,
        /// Actual remaining byte count after the 2-byte length field.
        actual: usize,
    },
    /// `FileBegin` metadata JSON failed parsing or validation (e.g. empty `mime`).
    InvalidMetadata(String),
    /// `FileEnd` frame contained forbidden trailing bytes.
    TrailingBytes(usize),
}

impl fmt::Display for FileTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("file transfer frame truncated"),
            Self::UnknownOpcode(op) => write!(f, "unknown file transfer opcode: 0x{op:02x}"),
            Self::InvalidRequestIdLength(len) => {
                write!(f, "invalid file transfer requestId length: {len}")
            }
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in file transfer frame"),
            Self::MetadataTooLarge(len) => {
                write!(f, "file transfer metadata length {len} exceeds 65535")
            }
            Self::MetadataLengthMismatch { declared, actual } => {
                write!(
                    f,
                    "file transfer metadata length mismatch: declared {declared}, actual {actual}"
                )
            }
            Self::InvalidMetadata(msg) => write!(f, "invalid file transfer metadata: {msg}"),
            Self::TrailingBytes(count) => {
                write!(f, "file transfer FileEnd has {count} trailing bytes")
            }
        }
    }
}

impl std::error::Error for FileTransferError {}

fn validate_request_id(request_id: &str) -> Result<&[u8], FileTransferError> {
    let bytes = request_id.as_bytes();
    if bytes.is_empty() || bytes.len() > usize::from(u8::MAX) {
        return Err(FileTransferError::InvalidRequestIdLength(bytes.len()));
    }
    Ok(bytes)
}

/// Encodes a [`FileTransferFrame`] into wire bytes.
pub fn encode_file_transfer_frame(frame: &FileTransferFrame) -> Result<Bytes, FileTransferError> {
    match frame {
        FileTransferFrame::Begin {
            request_id,
            metadata,
        } => {
            let req_bytes = validate_request_id(request_id)?;
            if metadata.mime.is_empty() {
                return Err(FileTransferError::InvalidMetadata(
                    "mime must be non-empty".to_owned(),
                ));
            }
            let meta_bytes = serde_json::to_vec(metadata)
                .map_err(|err| FileTransferError::InvalidMetadata(err.to_string()))?;
            if meta_bytes.len() > usize::from(u16::MAX) {
                return Err(FileTransferError::MetadataTooLarge(meta_bytes.len()));
            }
            let mut out = BytesMut::with_capacity(4 + req_bytes.len() + meta_bytes.len());
            out.put_u8(FileTransferOpcode::FileBegin as u8);
            out.put_u8(req_bytes.len() as u8);
            out.extend_from_slice(req_bytes);
            out.put_u16(meta_bytes.len() as u16);
            out.extend_from_slice(&meta_bytes);
            Ok(out.freeze())
        }
        FileTransferFrame::Chunk {
            request_id,
            payload,
        } => {
            let req_bytes = validate_request_id(request_id)?;
            let mut out = BytesMut::with_capacity(2 + req_bytes.len() + payload.len());
            out.put_u8(FileTransferOpcode::FileChunk as u8);
            out.put_u8(req_bytes.len() as u8);
            out.extend_from_slice(req_bytes);
            out.extend_from_slice(payload);
            Ok(out.freeze())
        }
        FileTransferFrame::End { request_id } => {
            let req_bytes = validate_request_id(request_id)?;
            let mut out = BytesMut::with_capacity(2 + req_bytes.len());
            out.put_u8(FileTransferOpcode::FileEnd as u8);
            out.put_u8(req_bytes.len() as u8);
            out.extend_from_slice(req_bytes);
            Ok(out.freeze())
        }
    }
}

/// Decodes a file transfer frame, returning a zero-copy slice for chunk payloads.
pub fn decode_file_transfer_frame(bytes: Bytes) -> Result<FileTransferFrame, FileTransferError> {
    if bytes.len() < 2 {
        return Err(FileTransferError::Truncated);
    }
    let opcode = FileTransferOpcode::from_byte(bytes[0])
        .ok_or(FileTransferError::UnknownOpcode(bytes[0]))?;
    let req_len = usize::from(bytes[1]);
    if req_len == 0 || req_len > bytes.len() - 2 {
        return Err(FileTransferError::InvalidRequestIdLength(req_len));
    }
    let body_start = 2 + req_len;
    let request_id = std::str::from_utf8(&bytes[2..body_start])
        .map_err(|_| FileTransferError::InvalidUtf8)?
        .to_owned();
    let body = bytes.slice(body_start..);

    match opcode {
        FileTransferOpcode::FileBegin => {
            if body.len() < 2 {
                return Err(FileTransferError::Truncated);
            }
            let declared = usize::from(u16::from_be_bytes([body[0], body[1]]));
            let actual = body.len() - 2;
            if declared != actual {
                return Err(FileTransferError::MetadataLengthMismatch { declared, actual });
            }
            let meta_text =
                std::str::from_utf8(&body[2..]).map_err(|_| FileTransferError::InvalidUtf8)?;
            let metadata: FileBeginMetadata = serde_json::from_str(meta_text)
                .map_err(|err| FileTransferError::InvalidMetadata(err.to_string()))?;
            if metadata.mime.is_empty() {
                return Err(FileTransferError::InvalidMetadata(
                    "mime must be non-empty".to_owned(),
                ));
            }
            Ok(FileTransferFrame::Begin {
                request_id,
                metadata,
            })
        }
        FileTransferOpcode::FileChunk => Ok(FileTransferFrame::Chunk {
            request_id,
            payload: body,
        }),
        FileTransferOpcode::FileEnd => {
            if !body.is_empty() {
                return Err(FileTransferError::TrailingBytes(body.len()));
            }
            Ok(FileTransferFrame::End { request_id })
        }
    }
}

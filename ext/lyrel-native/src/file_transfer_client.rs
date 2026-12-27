//! `256 KiB` streaming binary `file-transfer` (`0x10`–`0x12`) send/receive helpers.
//!
//! Pure framing/reassembly layer reusing [`lyrel_protocol::binary::file_transfer`] directly —
//! `wasm32`-clean with zero panics.

use std::collections::HashMap;

use bytes::Bytes;
use lyrel_protocol::binary::file_transfer::{
    FileBeginMetadata, FileEncoding, FileTransferFrame, decode_file_transfer_frame,
    encode_file_transfer_frame,
};

/// Sequential `file-transfer` streaming chunk size (`256 KiB`) matching `lyrel-daemon`.
pub const FILE_TRANSFER_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum permitted filename byte length (`255B`).
pub const MAX_TRANSFER_FILE_NAME_BYTES: usize = 255;

/// Default non-image transfer ceiling (`16 MiB`).
pub const MAX_TRANSFER_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Default image transfer ceiling (`50 MiB`).
pub const MAX_TRANSFER_IMAGE_BYTES: u64 = 50 * 1024 * 1024;

/// Encodes a complete binary upload into sequential `0x10 Begin` -> `0x11 Chunk (<= 256 KiB)` ->
/// `0x12 End` wire frames.
pub fn encode_upload_frames(
    request_id: &str,
    file_name: &str,
    mime_type: &str,
    bytes: &[u8],
    modified_at: &str,
) -> Result<Vec<Bytes>, String> {
    if file_name.is_empty() || file_name.len() > MAX_TRANSFER_FILE_NAME_BYTES {
        return Err(format!(
            "fileName must be between 1 and {MAX_TRANSFER_FILE_NAME_BYTES} UTF-8 bytes"
        ));
    }
    if mime_type.trim().is_empty() {
        return Err("mimeType must be non-empty".to_owned());
    }
    let limit = if mime_type.trim().to_ascii_lowercase().starts_with("image/") {
        MAX_TRANSFER_IMAGE_BYTES
    } else {
        MAX_TRANSFER_FILE_BYTES
    };
    if (bytes.len() as u64) > limit {
        return Err(format!(
            "file payload {} bytes exceeds maximum allowed size of {limit} bytes",
            bytes.len()
        ));
    }

    let begin = FileTransferFrame::Begin {
        request_id: request_id.to_owned(),
        metadata: FileBeginMetadata {
            mime: mime_type.trim().to_owned(),
            size: bytes.len() as u64,
            encoding: FileEncoding::Binary,
            modified_at: modified_at.to_owned(),
            revision: None,
            file_name: Some(file_name.to_owned()),
        },
    };

    let chunk_count = bytes.len().div_ceil(FILE_TRANSFER_CHUNK_BYTES);
    let mut out = Vec::with_capacity(2 + chunk_count);
    out.push(
        encode_file_transfer_frame(&begin)
            .map_err(|err| format!("failed to encode file begin frame: {err}"))?,
    );
    for slice in bytes.chunks(FILE_TRANSFER_CHUNK_BYTES) {
        let chunk = FileTransferFrame::Chunk {
            request_id: request_id.to_owned(),
            payload: Bytes::copy_from_slice(slice),
        };
        out.push(
            encode_file_transfer_frame(&chunk)
                .map_err(|err| format!("failed to encode file chunk frame: {err}"))?,
        );
    }
    out.push(
        encode_file_transfer_frame(&FileTransferFrame::End {
            request_id: request_id.to_owned(),
        })
        .map_err(|err| format!("failed to encode file end frame: {err}"))?,
    );
    Ok(out)
}

/// Completed inbound file transfer reassembled from `0x10`–`0x12` frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFileTransfer {
    /// Transfer correlation request ID.
    pub request_id: String,
    /// Metadata declared in `0x10 Begin`.
    pub metadata: FileBeginMetadata,
    /// Reassembled file bytes.
    pub bytes: Vec<u8>,
}

struct ActiveReceive {
    metadata: FileBeginMetadata,
    buffer: Vec<u8>,
}

/// Client-side reassembler for inbound binary `file-transfer` (`0x10`–`0x12`) frames.
#[derive(Default)]
pub struct FileTransferReceiver {
    active: HashMap<String, ActiveReceive>,
    max_bytes: u64,
}

impl FileTransferReceiver {
    /// Creates a receiver enforcing `max_bytes` per transfer (defaults to `50 MiB`).
    pub fn new(max_bytes: u64) -> Self {
        Self {
            active: HashMap::new(),
            max_bytes,
        }
    }

    /// Decodes and ingests one raw wire frame, returning the completed file on `0x12 End`.
    pub fn ingest_bytes(&mut self, raw: Bytes) -> Result<Option<ReceivedFileTransfer>, String> {
        let frame = decode_file_transfer_frame(raw)
            .map_err(|err| format!("invalid file transfer frame: {err}"))?;
        match frame {
            FileTransferFrame::Begin {
                request_id,
                metadata,
            } => {
                if metadata.size > self.max_bytes {
                    return Err(format!(
                        "incoming file transfer {} bytes exceeds limit of {} bytes",
                        metadata.size, self.max_bytes
                    ));
                }
                if self.active.contains_key(&request_id) {
                    return Err(format!(
                        "duplicate file transfer begin for request '{request_id}'"
                    ));
                }
                let reserve = (metadata.size as usize).min(FILE_TRANSFER_CHUNK_BYTES);
                self.active.insert(
                    request_id,
                    ActiveReceive {
                        metadata,
                        buffer: Vec::with_capacity(reserve),
                    },
                );
                Ok(None)
            }
            FileTransferFrame::Chunk {
                request_id,
                payload,
            } => {
                let entry = self.active.get_mut(&request_id).ok_or_else(|| {
                    format!("received chunk for unknown file transfer '{request_id}'")
                })?;
                if payload.len() > FILE_TRANSFER_CHUNK_BYTES {
                    self.active.remove(&request_id);
                    return Err(format!(
                        "file transfer chunk {} bytes exceeds {FILE_TRANSFER_CHUNK_BYTES} bytes",
                        payload.len()
                    ));
                }
                let declared_size = entry.metadata.size;
                let next_len = entry.buffer.len() as u64 + payload.len() as u64;
                if next_len > declared_size || next_len > self.max_bytes {
                    self.active.remove(&request_id);
                    return Err(format!(
                        "file transfer '{request_id}' exceeded declared size {declared_size}"
                    ));
                }
                entry.buffer.extend_from_slice(&payload);
                Ok(None)
            }
            FileTransferFrame::End { request_id } => {
                let entry = self.active.remove(&request_id).ok_or_else(|| {
                    format!("received end for unknown file transfer '{request_id}'")
                })?;
                if entry.buffer.len() as u64 != entry.metadata.size {
                    return Err(format!(
                        "file transfer '{request_id}' size mismatch: expected {}, got {}",
                        entry.metadata.size,
                        entry.buffer.len()
                    ));
                }
                Ok(Some(ReceivedFileTransfer {
                    request_id,
                    metadata: entry.metadata,
                    bytes: entry.buffer,
                }))
            }
        }
    }

    /// Drops any incomplete in-flight transfers.
    pub fn clear(&mut self) {
        self.active.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_multi_chunk_256k_streaming_file_transfer() {
        let size = FILE_TRANSFER_CHUNK_BYTES * 2 + 123;
        let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let frames = encode_upload_frames(
            "tx_1",
            "patch.bin",
            "application/octet-stream",
            &payload,
            "1735000000000",
        )
        .expect("encode upload frames");

        // 1 Begin + 3 Chunks (256 KiB, 256 KiB, 123 B) + 1 End = 5 frames.
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[0][0], 0x10);
        assert_eq!(frames[1][0], 0x11);
        assert_eq!(frames[4][0], 0x12);

        let mut rx = FileTransferReceiver::new(MAX_TRANSFER_IMAGE_BYTES);
        for frame in &frames[..frames.len() - 1] {
            assert!(rx.ingest_bytes(frame.clone()).expect("chunk ok").is_none());
        }
        let done = rx
            .ingest_bytes(frames[frames.len() - 1].clone())
            .expect("end ok")
            .expect("completed transfer");
        assert_eq!(done.request_id, "tx_1");
        assert_eq!(done.metadata.file_name.as_deref(), Some("patch.bin"));
        assert_eq!(done.bytes, payload);
    }

    #[test]
    fn rejects_oversized_chunk_and_filename_over_255_bytes() {
        let long_name = "a".repeat(256);
        assert!(encode_upload_frames("tx_bad", &long_name, "text/plain", b"hi", "0").is_err());

        let mut rx = FileTransferReceiver::new(MAX_TRANSFER_IMAGE_BYTES);
        let begin = encode_file_transfer_frame(&FileTransferFrame::Begin {
            request_id: "tx_2".to_owned(),
            metadata: FileBeginMetadata {
                mime: "application/octet-stream".to_owned(),
                size: (FILE_TRANSFER_CHUNK_BYTES + 1) as u64,
                encoding: FileEncoding::Binary,
                modified_at: "0".to_owned(),
                revision: None,
                file_name: Some("big.bin".to_owned()),
            },
        })
        .expect("begin");
        rx.ingest_bytes(begin).expect("begin accepted");

        let oversized_chunk = encode_file_transfer_frame(&FileTransferFrame::Chunk {
            request_id: "tx_2".to_owned(),
            payload: Bytes::from(vec![0u8; FILE_TRANSFER_CHUNK_BYTES + 1]),
        })
        .expect("oversized chunk");
        assert!(rx.ingest_bytes(oversized_chunk).is_err());
    }
}

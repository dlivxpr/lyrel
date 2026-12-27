//! Small-file binary `file-transfer` (`0x10..=0x12`) upload/download store and session assembler.
//!
//! Hard-rejects `$LYREL_HOME` sensitive paths, `client-keypair.json*` prefixes, traversal,
//! symlink escapes, and oversized payloads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lyrel_protocol::binary::file_transfer::{FileBeginMetadata, FileTransferFrame};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, write_file_atomic};
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard, validate_safe_file_name,
};

/// Default small-file upload size limit (`16 MiB`).
pub const MAX_SMALL_FILE_UPLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Default lifetime of one-shot HTTP file download tokens (`5 minutes`).
pub const DOWNLOAD_TOKEN_TTL: Duration = Duration::from_secs(300);

/// Result returned when an upload finishes successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFileRecord {
    /// Server-assigned upload identifier.
    pub upload_id: String,
    /// Original validated filename.
    pub file_name: String,
    /// Declared MIME type.
    pub mime_type: String,
    /// Total persisted byte count.
    pub size: u64,
    /// Absolute path stored under `$LYREL_HOME/uploads`.
    pub stored_path: PathBuf,
}

/// Errors produced by file upload/download operations.
#[derive(Debug, Error)]
pub enum FileTransferError {
    /// Path or filename violated `$LYREL_HOME` secret or traversal boundaries.
    #[error("{message}")]
    Forbidden {
        /// Stable error code (`"path_forbidden"`).
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Invalid transfer state or metadata.
    #[error("{0}")]
    Invalid(String),
    /// Uploaded payload exceeded size ceiling.
    #[error("file upload exceeds maximum allowed size of {max_bytes} bytes")]
    TooLarge {
        /// Configured ceiling in bytes.
        max_bytes: usize,
    },
    /// Download token missing or expired.
    #[error("invalid or expired download token")]
    InvalidToken,
    /// Filesystem persistence failure.
    #[error("file transfer IO error: {0}")]
    Io(#[from] crate::atomic_fs::AtomicFsError),
}

struct TokenEntry {
    path: PathBuf,
    expires_at: Instant,
}

/// Shared daemon store persisting small uploaded files under `$LYREL_HOME/uploads`
/// and issuing short-lived opaque download tokens.
pub struct FileTransferStore {
    uploads_dir: PathBuf,
    guard: DaemonStateGuard,
    tokens: Mutex<HashMap<String, TokenEntry>>,
    max_upload_bytes: usize,
}

impl FileTransferStore {
    /// Creates a new [`FileTransferStore`] rooted at `$LYREL_HOME/uploads`.
    pub fn new(lyrel_home: PathBuf, guard: DaemonStateGuard) -> Self {
        Self::with_max_bytes(lyrel_home, guard, MAX_SMALL_FILE_UPLOAD_BYTES)
    }

    /// Creates a new store with an explicit small-file upload byte limit.
    pub fn with_max_bytes(
        lyrel_home: PathBuf,
        guard: DaemonStateGuard,
        max_upload_bytes: usize,
    ) -> Self {
        Self {
            uploads_dir: lyrel_home.join("uploads"),
            guard,
            tokens: Mutex::new(HashMap::new()),
            max_upload_bytes,
        }
    }

    /// Returns the configured maximum upload size in bytes.
    pub fn max_upload_bytes(&self) -> usize {
        self.max_upload_bytes
    }

    /// Returns the guard used to enforce `$LYREL_HOME` secret path denial.
    pub fn guard(&self) -> &DaemonStateGuard {
        &self.guard
    }

    /// Persists a validated small file under `$LYREL_HOME/uploads`.
    pub fn save_upload(
        &self,
        raw_file_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<UploadedFileRecord, FileTransferError> {
        let file_name =
            validate_safe_file_name(raw_file_name).map_err(|msg| FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: msg.to_owned(),
            })?;
        if mime_type.trim().is_empty() {
            return Err(FileTransferError::Invalid(
                "mimeType must be non-empty".to_owned(),
            ));
        }
        if bytes.len() > self.max_upload_bytes {
            return Err(FileTransferError::TooLarge {
                max_bytes: self.max_upload_bytes,
            });
        }
        ensure_private_dir(&self.uploads_dir).map_err(crate::atomic_fs::AtomicFsError::Io)?;

        let upload_id = format!("upl_{}", Uuid::new_v4().simple());
        let stored_path = self.uploads_dir.join(format!("{upload_id}-{file_name}"));
        if self.guard.is_path_refused(&stored_path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }
        write_file_atomic(&stored_path, bytes)?;
        Ok(UploadedFileRecord {
            upload_id,
            file_name,
            mime_type: mime_type.trim().to_owned(),
            size: bytes.len() as u64,
            stored_path,
        })
    }

    /// Validates `target_path` against [`DaemonStateGuard`] and issues a short-lived download token.
    pub fn issue_download_token(&self, target_path: &Path) -> Result<String, FileTransferError> {
        if self.guard.is_path_refused(target_path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }
        if !target_path.is_file() {
            return Err(FileTransferError::Invalid("File does not exist".to_owned()));
        }
        let token = Uuid::new_v4().simple().to_string();
        let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        guard.retain(|_, v| v.expires_at > now);
        guard.insert(
            token.clone(),
            TokenEntry {
                path: target_path.to_path_buf(),
                expires_at: now + DOWNLOAD_TOKEN_TTL,
            },
        );
        Ok(token)
    }

    /// Consumes a one-shot download token and re-validates the resolved path against the guard.
    pub fn consume_download_token(&self, token: &str) -> Result<PathBuf, FileTransferError> {
        let entry = {
            let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(token)
        }
        .ok_or(FileTransferError::InvalidToken)?;

        if Instant::now() >= entry.expires_at {
            return Err(FileTransferError::InvalidToken);
        }
        if self.guard.is_path_refused(&entry.path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }
        Ok(entry.path)
    }
}

struct ActiveUpload {
    metadata: FileBeginMetadata,
    file_name: String,
    buffer: Vec<u8>,
}

/// Per-connection binary `file-transfer` (`0x10..=0x12`) frame assembler.
pub struct FileTransferSession {
    active: HashMap<String, ActiveUpload>,
    max_upload_bytes: usize,
}

impl FileTransferSession {
    /// Creates an empty per-connection assembler bounded by `max_upload_bytes`.
    pub fn new(max_upload_bytes: usize) -> Self {
        Self {
            active: HashMap::new(),
            max_upload_bytes,
        }
    }

    /// Processes one decoded `0x10..=0x12` frame; returns `Some(UploadedFileRecord)` on `FileEnd`.
    pub fn handle_frame(
        &mut self,
        frame: FileTransferFrame,
        store: &FileTransferStore,
    ) -> Result<Option<UploadedFileRecord>, FileTransferError> {
        match frame {
            FileTransferFrame::Begin {
                request_id,
                metadata,
            } => {
                if self.active.contains_key(&request_id) {
                    return Err(FileTransferError::Invalid(
                        "Duplicate FileBegin for active requestId".to_owned(),
                    ));
                }
                let raw_name = metadata.file_name.as_deref().unwrap_or("upload.bin");
                let file_name = validate_safe_file_name(raw_name).map_err(|msg| {
                    FileTransferError::Forbidden {
                        code: CODE_PATH_FORBIDDEN,
                        message: msg.to_owned(),
                    }
                })?;
                if metadata.size > self.max_upload_bytes as u64 {
                    return Err(FileTransferError::TooLarge {
                        max_bytes: self.max_upload_bytes,
                    });
                }
                self.active.insert(
                    request_id,
                    ActiveUpload {
                        file_name,
                        buffer: Vec::with_capacity((metadata.size as usize).min(64 * 1024)),
                        metadata,
                    },
                );
                Ok(None)
            }
            FileTransferFrame::Chunk {
                request_id,
                payload,
            } => {
                let upload = self.active.get_mut(&request_id).ok_or_else(|| {
                    FileTransferError::Invalid(
                        "FileChunk received without active FileBegin".to_owned(),
                    )
                })?;
                let next_len = upload.buffer.len().saturating_add(payload.len());
                if next_len > self.max_upload_bytes {
                    self.active.remove(&request_id);
                    return Err(FileTransferError::TooLarge {
                        max_bytes: self.max_upload_bytes,
                    });
                }
                upload.buffer.extend_from_slice(&payload);
                Ok(None)
            }
            FileTransferFrame::End { request_id } => {
                let upload = self.active.remove(&request_id).ok_or_else(|| {
                    FileTransferError::Invalid(
                        "FileEnd received without active FileBegin".to_owned(),
                    )
                })?;
                if upload.buffer.len() as u64 != upload.metadata.size {
                    return Err(FileTransferError::Invalid(format!(
                        "Uploaded byte count {} does not match declared size {}",
                        upload.buffer.len(),
                        upload.metadata.size
                    )));
                }
                let saved =
                    store.save_upload(&upload.file_name, &upload.metadata.mime, &upload.buffer)?;
                Ok(Some(saved))
            }
        }
    }
}

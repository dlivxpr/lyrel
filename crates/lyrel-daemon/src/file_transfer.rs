//! Streaming binary `file-transfer` (`0x10..=0x12`) upload/download store and session assembler.
//!
//! Uses a **single stable file handle** per transfer with sequential `256 KiB` backpressured
//! chunking (never buffering entire uploads or downloads in memory).
//! Hard-rejects `$LYREL_HOME` sensitive paths, `client-keypair.json*` prefixes, filenames > `255B`,
//! traversal segments, symlink/reparse escapes, and oversized payloads (images capped at `50 MiB`).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lyrel_protocol::binary::file_transfer::FileTransferFrame;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, ensure_private_file};
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard, is_symlink_or_reparse,
    validate_safe_file_name,
};

/// Sequential streaming chunk size (`256 KiB`).
pub const TRANSFER_CHUNK_BYTES: usize = 256 * 1024;

/// Default small-file upload size limit (`16 MiB`).
pub const MAX_SMALL_FILE_UPLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Default image upload size limit (`50 MiB`).
pub const MAX_IMAGE_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

/// Default lifetime of one-shot HTTP file download tokens (`5 minutes`).
pub const DOWNLOAD_TOKEN_TTL: Duration = Duration::from_secs(300);

/// Result returned when an upload finishes successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFileRecord {
    /// Server-assigned upload identifier.
    pub upload_id: String,
    /// Original validated filename (`<= 255` UTF-8 bytes).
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
    /// Path or filename violated `$LYREL_HOME` secret, length, symlink, or traversal boundaries.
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

/// Returns `true` when `mime_type` identifies an image MIME type (`image/*`).
pub fn is_image_mime_type(mime_type: &str) -> bool {
    mime_type.trim().to_ascii_lowercase().starts_with("image/")
}

/// Single-handle streaming upload writer anchored to a private temp file under `$LYREL_HOME/uploads`.
///
/// Writes sequentially in slices bounded by [`TRANSFER_CHUNK_BYTES`] (`256 KiB`). If dropped before
/// [`Self::finish`] succeeds, the partial temp file is automatically removed.
pub struct StreamUploadHandle {
    upload_id: String,
    file_name: String,
    mime_type: String,
    temp_path: PathBuf,
    final_path: PathBuf,
    file: Option<File>,
    bytes_written: u64,
    max_bytes: usize,
    expected_size: Option<u64>,
    finalized: bool,
}

impl StreamUploadHandle {
    /// Returns the server-assigned upload identifier.
    pub fn upload_id(&self) -> &str {
        &self.upload_id
    }

    /// Returns total bytes written so far.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Writes `payload` sequentially to the single open file handle in `<= 256 KiB` slices,
    /// enforcing the transfer size ceiling.
    pub fn write_chunk(&mut self, payload: &[u8]) -> Result<(), FileTransferError> {
        let next_len = self.bytes_written.saturating_add(payload.len() as u64);
        if next_len > self.max_bytes as u64 {
            self.abort();
            return Err(FileTransferError::TooLarge {
                max_bytes: self.max_bytes,
            });
        }
        if let Some(expected) = self.expected_size
            && next_len > expected
        {
            self.abort();
            return Err(FileTransferError::Invalid(format!(
                "Uploaded byte count {next_len} exceeds declared size {expected}"
            )));
        }
        let Some(file) = self.file.as_mut() else {
            return Err(FileTransferError::Invalid(
                "Upload handle is already closed".to_owned(),
            ));
        };
        for slice in payload.chunks(TRANSFER_CHUNK_BYTES) {
            if let Err(err) = file.write_all(slice) {
                self.abort();
                return Err(FileTransferError::Io(crate::atomic_fs::AtomicFsError::Io(
                    err,
                )));
            }
        }
        self.bytes_written = next_len;
        Ok(())
    }

    /// Validates final byte count, flushes/`sync_all`s, closes the handle, and atomically moves
    /// the completed temp file into its final `$LYREL_HOME/uploads/<uploadId>-<fileName>` path.
    pub fn finish(
        mut self,
        guard: &DaemonStateGuard,
    ) -> Result<UploadedFileRecord, FileTransferError> {
        if let Some(expected) = self.expected_size
            && self.bytes_written != expected
        {
            self.abort();
            return Err(FileTransferError::Invalid(format!(
                "Uploaded byte count {} does not match declared size {expected}",
                self.bytes_written
            )));
        }
        if guard.is_path_refused(&self.final_path, false) || is_symlink_or_reparse(&self.final_path)
        {
            self.abort();
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }

        let Some(file) = self.file.take() else {
            return Err(FileTransferError::Invalid(
                "Upload handle is already closed".to_owned(),
            ));
        };
        if let Err(err) = file.sync_all() {
            drop(file);
            self.abort();
            return Err(FileTransferError::Io(crate::atomic_fs::AtomicFsError::Io(
                err,
            )));
        }
        drop(file);

        if let Err(err) = ensure_private_file(&self.temp_path) {
            self.abort();
            return Err(FileTransferError::Io(crate::atomic_fs::AtomicFsError::Io(
                err,
            )));
        }
        if let Err(err) = rename_with_retry(&self.temp_path, &self.final_path) {
            self.abort();
            return Err(FileTransferError::Io(crate::atomic_fs::AtomicFsError::Io(
                err,
            )));
        }
        self.finalized = true;

        Ok(UploadedFileRecord {
            upload_id: self.upload_id.clone(),
            file_name: self.file_name.clone(),
            mime_type: self.mime_type.clone(),
            size: self.bytes_written,
            stored_path: self.final_path.clone(),
        })
    }

    /// Closes the handle and deletes the partial temp file immediately.
    pub fn abort(&mut self) {
        self.file.take();
        if !self.finalized {
            let _ = fs::remove_file(&self.temp_path);
            self.finalized = true;
        }
    }
}

impl Drop for StreamUploadHandle {
    fn drop(&mut self) {
        if !self.finalized {
            self.file.take();
            let _ = fs::remove_file(&self.temp_path);
        }
    }
}

/// Shared daemon store persisting uploaded files under `$LYREL_HOME/uploads`
/// and issuing short-lived opaque download tokens.
pub struct FileTransferStore {
    uploads_dir: PathBuf,
    guard: DaemonStateGuard,
    tokens: Mutex<HashMap<String, TokenEntry>>,
    max_upload_bytes: usize,
    max_image_upload_bytes: usize,
}

impl FileTransferStore {
    /// Creates a new [`FileTransferStore`] rooted at `$LYREL_HOME/uploads`
    /// (`16 MiB` default non-image cap, `50 MiB` image cap).
    pub fn new(lyrel_home: PathBuf, guard: DaemonStateGuard) -> Self {
        Self {
            uploads_dir: lyrel_home.join("uploads"),
            guard,
            tokens: Mutex::new(HashMap::new()),
            max_upload_bytes: MAX_SMALL_FILE_UPLOAD_BYTES,
            max_image_upload_bytes: MAX_IMAGE_UPLOAD_BYTES,
        }
    }

    /// Creates a new store with an explicit upload byte limit applied to all MIME types.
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
            max_image_upload_bytes: max_upload_bytes,
        }
    }

    /// Returns the configured default maximum upload size in bytes.
    pub fn max_upload_bytes(&self) -> usize {
        self.max_upload_bytes
    }

    /// Returns the configured maximum upload size in bytes for `mime_type`
    /// (`50 MiB` for `image/*` under default construction).
    pub fn max_bytes_for_mime(&self, mime_type: &str) -> usize {
        if is_image_mime_type(mime_type) {
            self.max_image_upload_bytes
        } else {
            self.max_upload_bytes
        }
    }

    /// Returns the guard used to enforce `$LYREL_HOME` secret path denial.
    pub fn guard(&self) -> &DaemonStateGuard {
        &self.guard
    }

    /// Opens a single stable private temp file handle for sequential `256 KiB` streaming upload.
    pub fn begin_stream_upload(
        &self,
        raw_file_name: &str,
        mime_type: &str,
        expected_size: Option<u64>,
    ) -> Result<StreamUploadHandle, FileTransferError> {
        let file_name =
            validate_safe_file_name(raw_file_name).map_err(|msg| FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: msg.to_owned(),
            })?;
        let mime_trimmed = mime_type.trim();
        if mime_trimmed.is_empty() {
            return Err(FileTransferError::Invalid(
                "mimeType must be non-empty".to_owned(),
            ));
        }
        let max_bytes = self.max_bytes_for_mime(mime_trimmed);
        if let Some(size) = expected_size
            && size > max_bytes as u64
        {
            return Err(FileTransferError::TooLarge { max_bytes });
        }

        ensure_private_dir(&self.uploads_dir).map_err(crate::atomic_fs::AtomicFsError::Io)?;

        let upload_id = format!("upl_{}", Uuid::new_v4().simple());
        let final_path = self.uploads_dir.join(format!("{upload_id}-{file_name}"));
        if self.guard.is_path_refused(&final_path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }

        let temp_path = self
            .uploads_dir
            .join(format!(".{upload_id}.{}.tmp", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(crate::atomic_fs::PRIVATE_FILE_MODE);
        }
        let file = opts
            .open(&temp_path)
            .map_err(crate::atomic_fs::AtomicFsError::Io)?;

        Ok(StreamUploadHandle {
            upload_id,
            file_name,
            mime_type: mime_trimmed.to_owned(),
            temp_path,
            final_path,
            file: Some(file),
            bytes_written: 0,
            max_bytes,
            expected_size,
            finalized: false,
        })
    }

    /// Persists a validated file under `$LYREL_HOME/uploads` via the single-handle streaming path.
    pub fn save_upload(
        &self,
        raw_file_name: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<UploadedFileRecord, FileTransferError> {
        let mut handle =
            self.begin_stream_upload(raw_file_name, mime_type, Some(bytes.len() as u64))?;
        handle.write_chunk(bytes)?;
        handle.finish(&self.guard)
    }

    /// Validates `target_path` against [`DaemonStateGuard`] and symlink rules, then issues a
    /// short-lived one-shot download token.
    pub fn issue_download_token(&self, target_path: &Path) -> Result<String, FileTransferError> {
        if self.guard.is_path_refused(target_path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }
        if is_symlink_or_reparse(target_path) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: "Refusing symlink download target".to_owned(),
            });
        }
        let meta = fs::symlink_metadata(target_path)
            .map_err(|_| FileTransferError::Invalid("File does not exist".to_owned()))?;
        if !meta.is_file() {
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
        if is_symlink_or_reparse(&entry.path) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: "Refusing symlink download target".to_owned(),
            });
        }
        Ok(entry.path)
    }

    /// Opens a single stable file handle for sequential `256 KiB` download streaming after
    /// re-checking guard and regular-file invariants.
    pub fn open_download_file(&self, path: &Path) -> Result<(File, u64), FileTransferError> {
        if self.guard.is_path_refused(path, false) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
            });
        }
        if is_symlink_or_reparse(path) {
            return Err(FileTransferError::Forbidden {
                code: CODE_PATH_FORBIDDEN,
                message: "Refusing symlink download target".to_owned(),
            });
        }
        let file = File::open(path).map_err(crate::atomic_fs::AtomicFsError::Io)?;
        let meta = file
            .metadata()
            .map_err(crate::atomic_fs::AtomicFsError::Io)?;
        if !meta.is_file() {
            return Err(FileTransferError::Invalid("File does not exist".to_owned()));
        }
        Ok((file, meta.len()))
    }
}

/// Reads the next `<= TRANSFER_CHUNK_BYTES` (`256 KiB`) chunk from an open download handle.
pub fn read_download_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let cap = buf.len().min(TRANSFER_CHUNK_BYTES);
    file.read(&mut buf[..cap])
}

struct ActiveUpload {
    handle: StreamUploadHandle,
}

/// Per-connection binary `file-transfer` (`0x10..=0x12`) frame assembler backed by one stable
/// temp file handle per active upload (zero full-file RAM buffering).
pub struct FileTransferSession {
    active: HashMap<String, ActiveUpload>,
    max_upload_bytes: usize,
    max_image_upload_bytes: usize,
}

impl FileTransferSession {
    /// Creates an empty per-connection assembler bounded by `max_upload_bytes` (with `image/*`
    /// permitted up to `max(max_upload_bytes, 50 MiB)` when using the default cap).
    pub fn new(max_upload_bytes: usize) -> Self {
        let max_image_upload_bytes = if max_upload_bytes == MAX_SMALL_FILE_UPLOAD_BYTES {
            MAX_IMAGE_UPLOAD_BYTES
        } else {
            max_upload_bytes
        };
        Self {
            active: HashMap::new(),
            max_upload_bytes,
            max_image_upload_bytes,
        }
    }

    /// Creates an empty per-connection assembler with explicit non-image and image caps.
    pub fn with_caps(max_upload_bytes: usize, max_image_upload_bytes: usize) -> Self {
        Self {
            active: HashMap::new(),
            max_upload_bytes,
            max_image_upload_bytes,
        }
    }

    fn effective_limit(&self, mime: &str, store: &FileTransferStore) -> usize {
        let session_cap = if is_image_mime_type(mime) {
            self.max_image_upload_bytes
        } else {
            self.max_upload_bytes
        };
        session_cap.min(store.max_bytes_for_mime(mime))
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
                let limit = self.effective_limit(&metadata.mime, store);
                if metadata.size > limit as u64 {
                    return Err(FileTransferError::TooLarge { max_bytes: limit });
                }
                let mut handle =
                    store.begin_stream_upload(raw_name, &metadata.mime, Some(metadata.size))?;
                handle.max_bytes = limit;
                self.active.insert(request_id, ActiveUpload { handle });
                Ok(None)
            }
            FileTransferFrame::Chunk {
                request_id,
                payload,
            } => {
                let res = {
                    let upload = self.active.get_mut(&request_id).ok_or_else(|| {
                        FileTransferError::Invalid(
                            "FileChunk received without active FileBegin".to_owned(),
                        )
                    })?;
                    upload.handle.write_chunk(&payload)
                };
                if res.is_err() {
                    self.active.remove(&request_id);
                }
                res?;
                Ok(None)
            }
            FileTransferFrame::End { request_id } => {
                let upload = self.active.remove(&request_id).ok_or_else(|| {
                    FileTransferError::Invalid(
                        "FileEnd received without active FileBegin".to_owned(),
                    )
                })?;
                let saved = upload.handle.finish(store.guard())?;
                Ok(Some(saved))
            }
        }
    }
}

impl Drop for FileTransferSession {
    fn drop(&mut self) {
        // ActiveUpload -> StreamUploadHandle::drop cleans up any incomplete temp files automatically.
        self.active.clear();
    }
}

fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && crate::atomic_fs::is_retryable_windows_error(&err)
                    && start.elapsed() < crate::atomic_fs::ATOMIC_RETRY_BUDGET =>
            {
                std::thread::sleep(crate::atomic_fs::ATOMIC_RETRY_STEP);
            }
            Err(err) => return Err(err),
        }
    }
}

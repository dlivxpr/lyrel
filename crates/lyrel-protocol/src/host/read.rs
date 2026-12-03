//! 版本一致的分段读取：一次打开，多段拉取，任何版本漂移都可见地作废。
//!
//! [`Host::open_read`] 把读取绑定到 Host 观察到的文件版本；本模块把该会话
//! 变成消费者可用的字节流。调用方给出的预算同时是内存上界和“读多少就够”的
//! 声明：文件超过预算时在分配前拒绝（沿用整个工作台图片输入的既有限额），
//! 不会先读完再发现太大。
//!
//! [`Host::open_read`]: super::Host::open_read

use std::fmt;
use std::io;
use std::path::Path;

use super::transfer::{self, CancelToken, Cancelled, WorkingPressure, transfer_admission};
use super::{Host, Meta};

/// 与这些字节同一版本的文件元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOutcome {
    pub meta: Meta,
    pub bytes: Vec<u8>,
}

/// 一段读完后的进度，两个数值的单位都是字节。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadProgress {
    pub read: u64,
    pub total: u64,
}

/// 读取会话绑定的文件已经不是打开时看到的版本。
///
/// 作为 [`io::Error`] 的自定义 payload 携带，既保持现有 `io::Result` 形状，
/// 也让本地与 wire 两侧能把它和普通 `InvalidData` 区分开。
#[derive(Debug)]
pub struct FileChanged {
    message: String,
}

impl fmt::Display for FileChanged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FileChanged {}

/// An [`io::Error`] marking a versioned read as invalidated.
pub fn file_changed(message: impl Into<String>) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        FileChanged {
            message: message.into(),
        },
    )
}

/// Whether `error` says the file changed under an open read session.
pub fn is_file_changed(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData
        && error
            .get_ref()
            .is_some_and(|inner| inner.is::<FileChanged>())
}

/// Reads `path` through one Host read session, at most `budget` bytes.
///
/// Cancellation is checked before every segment; a cancelled or failed read
/// drops the session (and its server handle) with the partially read buffer.
pub fn read_file_segmented(
    host: &dyn Host,
    path: &Path,
    budget: u64,
    cancel: &CancelToken,
    mut progress: impl FnMut(ReadProgress),
) -> io::Result<ReadOutcome> {
    cancel.check().map_err(Cancelled::into_io)?;
    let mut reader = host.open_read(path)?;
    let meta = reader.meta();
    if meta.is_dir {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{} is a directory", path.display()),
        ));
    }
    if let Err(exceeded) =
        transfer::preview_budget(meta.len <= budget, "the preview input budget was exceeded")
    {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{}: {exceeded}", path.display()),
        ));
    }
    let capacity = usize::try_from(meta.len).map_err(|_| {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!(
                "{} does not fit this platform's address space",
                path.display()
            ),
        )
    })?;
    // Account before allocating: concurrent previews share one transfer ledger,
    // and a read that cannot get its bytes back fails instead of shrinking.
    let _reservation =
        transfer_admission()
            .reserve(meta.len, meta.len)
            .map_err(|pressure: WorkingPressure| {
                io::Error::new(io::ErrorKind::OutOfMemory, pressure.to_string())
            })?;
    let mut bytes = Vec::with_capacity(capacity);
    while (bytes.len() as u64) < meta.len {
        cancel.check().map_err(Cancelled::into_io)?;
        let remaining = meta.len - bytes.len() as u64;
        let segment = reader.read_segment(remaining.min(transfer::SEGMENT_BYTES))?;
        if segment.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "host returned no bytes with {} of {} read from {}",
                    bytes.len(),
                    meta.len,
                    path.display()
                ),
            ));
        }
        if segment.len() as u64 > remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "host returned {} bytes for the {} left in the opened version of {}",
                    segment.len(),
                    remaining,
                    path.display()
                ),
            ));
        }
        bytes.extend_from_slice(&segment);
        progress(ReadProgress {
            read: bytes.len() as u64,
            total: meta.len,
        });
    }
    // A cancellation that lands after the last segment must not publish bytes
    // nobody is waiting for.
    cancel.check().map_err(Cancelled::into_io)?;
    Ok(ReadOutcome { meta, bytes })
}

/// Outcome of an ETag-validated segmented download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidatedDownload {
    /// The remote file's strong ETag matched `if_none_match`; callers can reuse
    /// their verified cached bytes without transferring payload data.
    NotModified { meta: Meta, etag: String },
    /// The remote file differed (or no cached ETag was provided); the downloaded
    /// bytes have been verified against `etag`.
    Downloaded {
        meta: Meta,
        etag: String,
        bytes: Vec<u8>,
    },
}

/// Download `path` with ETag validation and bounded chunked pulls.
///
/// When `if_none_match` matches the source's strong ETag, returns
/// [`ValidatedDownload::NotModified`] without transferring file contents.
/// Otherwise pulls bounded segments and verifies that the reassembled bytes
/// match the ETag digest before returning [`ValidatedDownload::Downloaded`].
pub fn download_file_validated(
    host: &dyn Host,
    path: &Path,
    if_none_match: Option<&str>,
    budget: u64,
    cancel: &CancelToken,
    mut progress: impl FnMut(ReadProgress),
) -> io::Result<ValidatedDownload> {
    cancel.check().map_err(Cancelled::into_io)?;
    let (mut reader, etag) = match host.open_read_validated(path, if_none_match)? {
        super::ValidatedRead::NotModified { meta, etag } => {
            return Ok(ValidatedDownload::NotModified { meta, etag });
        }
        super::ValidatedRead::Modified { reader, etag } => (reader, etag),
    };
    let meta = reader.meta();
    if meta.is_dir {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{} is a directory", path.display()),
        ));
    }
    if let Err(exceeded) =
        transfer::preview_budget(meta.len <= budget, "the preview input budget was exceeded")
    {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{}: {exceeded}", path.display()),
        ));
    }
    let capacity = usize::try_from(meta.len).map_err(|_| {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!(
                "{} does not fit this platform's address space",
                path.display()
            ),
        )
    })?;
    let _reservation =
        transfer_admission()
            .reserve(meta.len, meta.len)
            .map_err(|pressure: WorkingPressure| {
                io::Error::new(io::ErrorKind::OutOfMemory, pressure.to_string())
            })?;
    let mut bytes = Vec::with_capacity(capacity);
    while (bytes.len() as u64) < meta.len {
        cancel.check().map_err(Cancelled::into_io)?;
        let remaining = meta.len - bytes.len() as u64;
        let segment = reader.read_segment(remaining.min(transfer::SEGMENT_BYTES))?;
        if segment.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "host returned no bytes with {} of {} read from {}",
                    bytes.len(),
                    meta.len,
                    path.display()
                ),
            ));
        }
        if segment.len() as u64 > remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "host returned {} bytes for the {} left in the opened version of {}",
                    segment.len(),
                    remaining,
                    path.display()
                ),
            ));
        }
        bytes.extend_from_slice(&segment);
        progress(ReadProgress {
            read: bytes.len() as u64,
            total: meta.len,
        });
    }
    cancel.check().map_err(Cancelled::into_io)?;
    if !transfer::verify_etag(&bytes, &etag) {
        return Err(file_changed(format!(
            "{} digest did not match its validated ETag",
            path.display()
        )));
    }
    Ok(ValidatedDownload::Downloaded { meta, etag, bytes })
}

/// Upload raw bytes (arbitrary binary or image data) to `destination` via
/// bounded streaming segments, returning a unified [`transfer::FileTransferResult`].
pub fn upload_bytes_segmented(
    host: &dyn Host,
    source_label: impl Into<String>,
    destination: &Path,
    bytes: &[u8],
    chunk_bytes: usize,
    cancel: &CancelToken,
    mut progress: impl FnMut(ReadProgress),
) -> transfer::FileTransferResult {
    let source = source_label.into();
    let dest_str = Some(destination.to_string_lossy().into_owned());
    let total = bytes.len() as u64;

    if cancel.is_cancelled() {
        return transfer::FileTransferResult::with_outcome(
            source,
            dest_str,
            transfer::TransferOutcome::Cancelled,
            0,
            Some("transfer cancelled before start".into()),
        );
    }

    let mut writer = match host.open_write(destination) {
        Ok(writer) => writer,
        Err(err) => {
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Failed,
                0,
                Some(err.to_string()),
            );
        }
    };

    let chunk_size = chunk_bytes.clamp(1, transfer::SEGMENT_BYTES_MAX as usize);
    let mut written: u64 = 0;
    for chunk in transfer::split_byte_chunks(bytes, chunk_size) {
        if cancel.is_cancelled() {
            writer.cancel();
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Cancelled,
                written,
                Some("transfer cancelled".into()),
            );
        }
        if let Err(err) = writer.write_segment(chunk) {
            writer.cancel();
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Failed,
                written,
                Some(err.to_string()),
            );
        }
        written += chunk.len() as u64;
        progress(ReadProgress {
            read: written,
            total,
        });
    }

    if cancel.is_cancelled() {
        writer.cancel();
        return transfer::FileTransferResult::with_outcome(
            source,
            dest_str,
            transfer::TransferOutcome::Cancelled,
            written,
            Some("transfer cancelled before commit".into()),
        );
    }

    match writer.commit() {
        Ok(_meta) => {
            let digest = transfer::content_digest(bytes);
            let etag = transfer::strong_etag_from_digest(&digest);
            transfer::FileTransferResult::completed(
                source,
                dest_str,
                written,
                Some(digest),
                Some(etag),
            )
        }
        Err(err) => {
            // A transport disconnect during commit leaves the destination
            // ambiguous: the remote rename may have succeeded before the reply
            // was lost, so classify it as `ResultUnknown` rather than `Failed`.
            let outcome = if is_ambiguous_commit_error(&err) {
                transfer::TransferOutcome::ResultUnknown
            } else {
                transfer::TransferOutcome::Failed
            };
            transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                outcome,
                written,
                Some(err.to_string()),
            )
        }
    }
}

/// Upload UTF-8 text to `destination` split strictly on UTF-8 character
/// boundaries, returning a unified [`transfer::FileTransferResult`].
pub fn upload_utf8_segmented(
    host: &dyn Host,
    source_label: impl Into<String>,
    destination: &Path,
    text: &str,
    chunk_bytes: usize,
    cancel: &CancelToken,
    mut progress: impl FnMut(ReadProgress),
) -> transfer::FileTransferResult {
    let source = source_label.into();
    let dest_str = Some(destination.to_string_lossy().into_owned());
    let total = text.len() as u64;

    if cancel.is_cancelled() {
        return transfer::FileTransferResult::with_outcome(
            source,
            dest_str,
            transfer::TransferOutcome::Cancelled,
            0,
            Some("transfer cancelled before start".into()),
        );
    }

    let mut writer = match host.open_write(destination) {
        Ok(writer) => writer,
        Err(err) => {
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Failed,
                0,
                Some(err.to_string()),
            );
        }
    };

    let chunk_size = chunk_bytes.clamp(
        transfer::MIN_UTF8_CHUNK_BYTES,
        transfer::SEGMENT_BYTES_MAX as usize,
    );
    let mut written: u64 = 0;
    for chunk in transfer::split_utf8_chunks(text, chunk_size) {
        if cancel.is_cancelled() {
            writer.cancel();
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Cancelled,
                written,
                Some("transfer cancelled".into()),
            );
        }
        if let Err(err) = writer.write_segment(chunk.as_bytes()) {
            writer.cancel();
            return transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                transfer::TransferOutcome::Failed,
                written,
                Some(err.to_string()),
            );
        }
        written += chunk.len() as u64;
        progress(ReadProgress {
            read: written,
            total,
        });
    }

    if cancel.is_cancelled() {
        writer.cancel();
        return transfer::FileTransferResult::with_outcome(
            source,
            dest_str,
            transfer::TransferOutcome::Cancelled,
            written,
            Some("transfer cancelled before commit".into()),
        );
    }

    match writer.commit() {
        Ok(_meta) => {
            let digest = transfer::content_digest(text.as_bytes());
            let etag = transfer::strong_etag_from_digest(&digest);
            transfer::FileTransferResult::completed(
                source,
                dest_str,
                written,
                Some(digest),
                Some(etag),
            )
        }
        Err(err) => {
            let outcome = if is_ambiguous_commit_error(&err) {
                transfer::TransferOutcome::ResultUnknown
            } else {
                transfer::TransferOutcome::Failed
            };
            transfer::FileTransferResult::with_outcome(
                source,
                dest_str,
                outcome,
                written,
                Some(err.to_string()),
            )
        }
    }
}

fn is_ambiguous_commit_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::TimedOut
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::local::LocalHost;

    #[test]
    fn a_cancelled_read_stops_between_segments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("body.bin");
        std::fs::write(&path, vec![7u8; 600 * 1024]).unwrap();
        let host = LocalHost::new();
        let cancel = CancelToken::default();
        let progress_cancel = cancel.clone();
        let error = read_file_segmented(&*host, &path, 1024 * 1024, &cancel, move |progress| {
            if progress.read >= transfer::SEGMENT_BYTES {
                progress_cancel.cancel();
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");
    }

    #[test]
    fn a_file_over_the_budget_is_refused_without_reading_it_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("too-big.bin");
        std::fs::write(&path, vec![0u8; 4096]).unwrap();
        let host = LocalHost::new();
        let error =
            read_file_segmented(&*host, &path, 1024, &CancelToken::default(), |_| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
    }

    #[test]
    fn a_changed_file_is_not_reported_as_a_short_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changed.bin");
        std::fs::write(&path, vec![1u8; 2048]).unwrap();
        let host = LocalHost::new();
        let mut reader = host.open_read(&path).unwrap();
        let first = reader.read_segment(1024).unwrap();
        assert_eq!(first.len(), 1024);
        std::fs::write(&path, vec![2u8; 2048]).unwrap();
        let error = reader.read_segment(1024).unwrap_err();
        assert!(is_file_changed(&error), "{error}");
    }
}

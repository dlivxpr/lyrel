//! Whole-batch preflight, atomic streaming copy, per-file interruption
//! reporting, and post-reconnect verification for `lyrel cp` (#572).
//!
//! Operates purely through the [`Host`] seam (`open_read`, `open_read_validated`,
//! `open_write`, `stat`), keeping the CLI GPUI-free and lightweight while
//! supporting local-to-remote, remote-to-local, local-to-local, and
//! remote-to-remote transfers.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::chunking::strong_etag_from_digest;
use super::outcome::{BatchTransferSummary, FileTransferResult, TransferOutcome};
use super::{CancelToken, SEGMENT_BYTES, SEGMENT_BYTES_MAX};
use crate::host::{Host, SharedHost, ValidatedRead};

/// One resolved `(source, destination)` file copy item in a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyPair {
    /// Human/CLI label for the source (may include `<machine>:` prefix).
    pub source_label: String,
    /// Path on the source [`Host`].
    pub source_path: PathBuf,
    /// Human/CLI label for the destination (may include `<machine>:` prefix).
    pub destination_label: String,
    /// Path on the destination [`Host`].
    pub destination_path: PathBuf,
}

/// Options controlling batch preflight and streaming copy behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyOptions {
    /// When `true`, existing regular target files are rejected during preflight
    /// instead of atomically replaced (`--no-clobber`).
    pub no_clobber: bool,
    /// Maximum bytes per streaming segment.
    pub segment_bytes: usize,
}

impl Default for CopyOptions {
    fn default() -> Self {
        Self {
            no_clobber: false,
            segment_bytes: SEGMENT_BYTES as usize,
        }
    }
}

/// A target or source conflict discovered during whole-batch preflight before
/// any destination file is modified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightConflict {
    pub source: String,
    pub destination: String,
    pub reason: String,
}

/// Outcome of verifying a [`TransferOutcome::ResultUnknown`] destination after
/// reconnecting to the destination host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UnknownVerification {
    /// The target already contains bytes matching the expected strong ETag;
    /// retransmission must be skipped.
    AlreadyApplied { etag: String },
    /// The target is missing or holds different content; retransmission is safe.
    NeedsRetransmit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actual_etag: Option<String>,
    },
    /// Verification could not complete (for example, reconnect failed).
    Unverified { error: String },
}

/// Post-reconnect verification record for a file whose commit acknowledgement
/// was lost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostReconnectRecord {
    pub source: String,
    pub destination: String,
    pub verification: UnknownVerification,
    pub retransmitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_outcome: Option<TransferOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_error: Option<String>,
}

/// Full structured result of a `lyrel cp` batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchCopyReport {
    pub preflight_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<PreflightConflict>,
    pub summary: BatchTransferSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verifications: Vec<PostReconnectRecord>,
}

impl BatchCopyReport {
    /// `true` only when preflight passed and every file in the batch finished
    /// with [`TransferOutcome::Completed`].
    pub fn succeeded(&self) -> bool {
        self.preflight_ok && self.summary.all_completed()
    }
}

/// Check the entire batch before writing the first file.
///
/// Returns every conflict found across sources and resolved destinations.
/// Callers must abort without writing anything whenever the returned list is
/// non-empty.
pub fn preflight_batch(
    source_host: &dyn Host,
    dest_host: &dyn Host,
    pairs: &[CopyPair],
    options: CopyOptions,
) -> Vec<PreflightConflict> {
    let mut conflicts = Vec::new();
    let mut seen_destinations: HashSet<String> = HashSet::new();

    for pair in pairs {
        // 1. Source must exist and be a regular file (not a directory).
        match source_host.stat(&pair.source_path) {
            Ok(meta) if meta.is_dir => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!(
                        "source '{}' is a directory (only files are supported)",
                        pair.source_label
                    ),
                });
                continue;
            }
            Ok(_) => {}
            Err(err) => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!("source '{}': {err}", pair.source_label),
                });
                continue;
            }
        }

        // 2. Duplicate destination within the same batch.
        let dest_key = pair.destination_path.to_string_lossy().into_owned();
        if !seen_destinations.insert(dest_key) {
            conflicts.push(PreflightConflict {
                source: pair.source_label.clone(),
                destination: pair.destination_label.clone(),
                reason: format!(
                    "duplicate destination '{}' in batch",
                    pair.destination_label
                ),
            });
            continue;
        }

        // 3. Same-host identical path.
        if source_host.id() == dest_host.id() && pair.source_path == pair.destination_path {
            conflicts.push(PreflightConflict {
                source: pair.source_label.clone(),
                destination: pair.destination_label.clone(),
                reason: format!(
                    "source and destination '{}' are the same path",
                    pair.destination_label
                ),
            });
            continue;
        }

        // 4. Destination parent directory must exist and be a directory.
        if let Some(parent) =
            crate::host::path::parent(&pair.destination_path, dest_host.separator())
            && !parent.as_os_str().is_empty()
        {
            match dest_host.stat(&parent) {
                Ok(meta) if meta.is_dir => {}
                Ok(_) => {
                    conflicts.push(PreflightConflict {
                        source: pair.source_label.clone(),
                        destination: pair.destination_label.clone(),
                        reason: format!(
                            "destination parent '{}' is not a directory",
                            parent.display()
                        ),
                    });
                    continue;
                }
                Err(err) => {
                    conflicts.push(PreflightConflict {
                        source: pair.source_label.clone(),
                        destination: pair.destination_label.clone(),
                        reason: format!("destination parent '{}': {err}", parent.display()),
                    });
                    continue;
                }
            }
        }

        // 5. Destination itself: directory target is always a conflict;
        //    read-only target or existing file under --no-clobber is a conflict.
        match dest_host.stat(&pair.destination_path) {
            Ok(meta) if meta.is_dir => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!(
                        "destination '{}' is an existing directory",
                        pair.destination_label
                    ),
                });
            }
            Ok(meta) if meta.readonly => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!("destination '{}' is read-only", pair.destination_label),
                });
            }
            Ok(_) if options.no_clobber => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!(
                        "destination '{}' already exists (--no-clobber)",
                        pair.destination_label
                    ),
                });
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                conflicts.push(PreflightConflict {
                    source: pair.source_label.clone(),
                    destination: pair.destination_label.clone(),
                    reason: format!("destination '{}': {err}", pair.destination_label),
                });
            }
        }
    }

    conflicts
}

/// Verify a destination whose commit acknowledgement was lost
/// ([`TransferOutcome::ResultUnknown`]) after reconnecting to `dest_host`.
///
/// Uses [`Host::open_read_validated`] with `expected_etag` when available,
/// falling back to streaming read + SHA-256 hashing when the host does not
/// advertise ETag-validated reads.
pub fn verify_unknown_target(
    dest_host: &dyn Host,
    dest_path: &Path,
    expected_etag: &str,
) -> UnknownVerification {
    match dest_host.open_read_validated(dest_path, Some(expected_etag)) {
        Ok(ValidatedRead::NotModified { etag, .. }) => UnknownVerification::AlreadyApplied { etag },
        Ok(ValidatedRead::Modified { etag, .. }) => UnknownVerification::NeedsRetransmit {
            actual_etag: Some(etag),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            UnknownVerification::NeedsRetransmit { actual_etag: None }
        }
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            verify_unknown_target_via_read(dest_host, dest_path, expected_etag)
        }
        Err(err) => UnknownVerification::Unverified {
            error: err.to_string(),
        },
    }
}

fn verify_unknown_target_via_read(
    dest_host: &dyn Host,
    dest_path: &Path,
    expected_etag: &str,
) -> UnknownVerification {
    let mut hasher = Sha256::new();
    match dest_host.open_read(dest_path) {
        Ok(mut reader) => {
            let total = reader.meta().len;
            let mut read = 0u64;
            while read < total {
                let want = (total - read).min(SEGMENT_BYTES);
                match reader.read_segment(want) {
                    Ok(chunk) if chunk.is_empty() => {
                        return UnknownVerification::Unverified {
                            error: "unexpected EOF while verifying target".into(),
                        };
                    }
                    Ok(chunk) => {
                        hasher.update(&chunk);
                        read += chunk.len() as u64;
                    }
                    Err(err) => {
                        return UnknownVerification::Unverified {
                            error: err.to_string(),
                        };
                    }
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return UnknownVerification::NeedsRetransmit { actual_etag: None };
        }
        Err(err) => {
            return UnknownVerification::Unverified {
                error: err.to_string(),
            };
        }
    }
    let digest = format_hex_digest(&hasher.finalize());
    let actual_etag = strong_etag_from_digest(&digest);
    if actual_etag == expected_etag {
        UnknownVerification::AlreadyApplied { etag: actual_etag }
    } else {
        UnknownVerification::NeedsRetransmit {
            actual_etag: Some(actual_etag),
        }
    }
}

/// Execute a batch copy with whole-batch preflight, atomic temp-file
/// replacement per file, and per-file interruption reporting.
///
/// When a file's `commit()` fails with an ambiguous transport error, it is
/// reported as [`TransferOutcome::ResultUnknown`]. If `reconnect_dest` is
/// supplied, `copy_batch` reconnects and verifies the target before deciding
/// whether to retransmit (when `retransmit_on_mismatch` is `true`).
pub fn copy_batch(
    source_host: &dyn Host,
    dest_host: &dyn Host,
    pairs: &[CopyPair],
    options: CopyOptions,
    cancel: &CancelToken,
    mut reconnect_dest: Option<&mut dyn FnMut() -> io::Result<SharedHost>>,
    retransmit_on_mismatch: bool,
) -> BatchCopyReport {
    let conflicts = preflight_batch(source_host, dest_host, pairs, options);
    if !conflicts.is_empty() {
        let files = pairs
            .iter()
            .map(|pair| {
                let reason = conflicts
                    .iter()
                    .find(|c| {
                        c.destination == pair.destination_label && c.source == pair.source_label
                    })
                    .map(|c| c.reason.clone());
                FileTransferResult::with_outcome(
                    pair.source_label.clone(),
                    Some(pair.destination_label.clone()),
                    TransferOutcome::NotStarted,
                    0,
                    reason,
                )
            })
            .collect();
        return BatchCopyReport {
            preflight_ok: false,
            conflicts,
            summary: BatchTransferSummary::new(files),
            verifications: Vec::new(),
        };
    }

    let mut results = Vec::with_capacity(pairs.len());
    let mut verifications = Vec::new();
    let chunk_size = options.segment_bytes.clamp(1, SEGMENT_BYTES_MAX as usize) as u64;

    for (idx, pair) in pairs.iter().enumerate() {
        if cancel.is_cancelled() {
            results.push(FileTransferResult::with_outcome(
                pair.source_label.clone(),
                Some(pair.destination_label.clone()),
                TransferOutcome::Cancelled,
                0,
                Some("transfer cancelled before start".into()),
            ));
            push_not_started(&mut results, &pairs[idx + 1..]);
            break;
        }

        let res = copy_one_file(source_host, dest_host, pair, chunk_size, cancel);
        let outcome = res.outcome;
        let expected_etag = res.etag.clone();
        results.push(res);

        if outcome == TransferOutcome::ResultUnknown {
            if let (Some(reconnect), Some(etag)) = (reconnect_dest.as_deref_mut(), expected_etag) {
                let record = verify_and_maybe_retransmit(
                    source_host,
                    reconnect,
                    pair,
                    &etag,
                    chunk_size,
                    cancel,
                    retransmit_on_mismatch,
                );
                verifications.push(record);
            }
            push_not_started(&mut results, &pairs[idx + 1..]);
            break;
        }

        if !outcome.is_completed() {
            push_not_started(&mut results, &pairs[idx + 1..]);
            break;
        }
    }

    BatchCopyReport {
        preflight_ok: true,
        conflicts: Vec::new(),
        summary: BatchTransferSummary::new(results),
        verifications,
    }
}

fn verify_and_maybe_retransmit(
    source_host: &dyn Host,
    reconnect: &mut dyn FnMut() -> io::Result<SharedHost>,
    pair: &CopyPair,
    expected_etag: &str,
    chunk_size: u64,
    cancel: &CancelToken,
    retransmit_on_mismatch: bool,
) -> PostReconnectRecord {
    let reconnected = match reconnect() {
        Ok(host) => host,
        Err(err) => {
            return PostReconnectRecord {
                source: pair.source_label.clone(),
                destination: pair.destination_label.clone(),
                verification: UnknownVerification::Unverified {
                    error: format!("reconnect failed: {err}"),
                },
                retransmitted: false,
                retry_outcome: None,
                retry_error: None,
            };
        }
    };

    let verification = verify_unknown_target(&*reconnected, &pair.destination_path, expected_etag);
    match &verification {
        UnknownVerification::AlreadyApplied { .. } => PostReconnectRecord {
            source: pair.source_label.clone(),
            destination: pair.destination_label.clone(),
            verification,
            retransmitted: false,
            retry_outcome: None,
            retry_error: None,
        },
        UnknownVerification::NeedsRetransmit { .. } if retransmit_on_mismatch => {
            let retry = copy_one_file(source_host, &*reconnected, pair, chunk_size, cancel);
            PostReconnectRecord {
                source: pair.source_label.clone(),
                destination: pair.destination_label.clone(),
                verification,
                retransmitted: true,
                retry_outcome: Some(retry.outcome),
                retry_error: retry.error,
            }
        }
        UnknownVerification::NeedsRetransmit { .. } | UnknownVerification::Unverified { .. } => {
            PostReconnectRecord {
                source: pair.source_label.clone(),
                destination: pair.destination_label.clone(),
                verification,
                retransmitted: false,
                retry_outcome: None,
                retry_error: None,
            }
        }
    }
}

fn push_not_started(results: &mut Vec<FileTransferResult>, remaining: &[CopyPair]) {
    for pair in remaining {
        results.push(FileTransferResult::with_outcome(
            pair.source_label.clone(),
            Some(pair.destination_label.clone()),
            TransferOutcome::NotStarted,
            0,
            None,
        ));
    }
}

fn copy_one_file(
    source_host: &dyn Host,
    dest_host: &dyn Host,
    pair: &CopyPair,
    chunk_size: u64,
    cancel: &CancelToken,
) -> FileTransferResult {
    let dest_label = Some(pair.destination_label.clone());
    let mut reader = match source_host.open_read(&pair.source_path) {
        Ok(r) => r,
        Err(err) => {
            return FileTransferResult::with_outcome(
                pair.source_label.clone(),
                dest_label,
                TransferOutcome::Failed,
                0,
                Some(err.to_string()),
            );
        }
    };
    let total = reader.meta().len;

    let mut writer = match dest_host.open_write(&pair.destination_path) {
        Ok(w) => w,
        Err(err) => {
            return FileTransferResult::with_outcome(
                pair.source_label.clone(),
                dest_label,
                TransferOutcome::Failed,
                0,
                Some(err.to_string()),
            );
        }
    };

    let mut hasher = Sha256::new();
    let mut transferred = 0u64;

    while transferred < total {
        if cancel.is_cancelled() {
            writer.cancel();
            return FileTransferResult::with_outcome(
                pair.source_label.clone(),
                dest_label,
                TransferOutcome::Cancelled,
                transferred,
                Some("transfer cancelled".into()),
            );
        }
        let remaining = total - transferred;
        let segment = match reader.read_segment(remaining.min(chunk_size)) {
            Ok(bytes) if bytes.is_empty() => {
                writer.cancel();
                return FileTransferResult::with_outcome(
                    pair.source_label.clone(),
                    dest_label,
                    TransferOutcome::Failed,
                    transferred,
                    Some(format!(
                        "unexpected EOF after {transferred} of {total} bytes reading '{}'",
                        pair.source_label
                    )),
                );
            }
            Ok(bytes) => bytes,
            Err(err) => {
                writer.cancel();
                return FileTransferResult::with_outcome(
                    pair.source_label.clone(),
                    dest_label,
                    TransferOutcome::Failed,
                    transferred,
                    Some(err.to_string()),
                );
            }
        };
        if let Err(err) = writer.write_segment(&segment) {
            writer.cancel();
            return FileTransferResult::with_outcome(
                pair.source_label.clone(),
                dest_label,
                TransferOutcome::Failed,
                transferred,
                Some(err.to_string()),
            );
        }
        hasher.update(&segment);
        transferred += segment.len() as u64;
    }

    if cancel.is_cancelled() {
        writer.cancel();
        return FileTransferResult::with_outcome(
            pair.source_label.clone(),
            dest_label,
            TransferOutcome::Cancelled,
            transferred,
            Some("transfer cancelled before commit".into()),
        );
    }

    let digest = format_hex_digest(&hasher.finalize());
    let etag = strong_etag_from_digest(&digest);

    match writer.commit() {
        Ok(_meta) => FileTransferResult::completed(
            pair.source_label.clone(),
            dest_label,
            transferred,
            Some(digest),
            Some(etag),
        ),
        Err(err) => {
            if is_ambiguous_commit_error(&err) {
                FileTransferResult {
                    source: pair.source_label.clone(),
                    destination: dest_label,
                    outcome: TransferOutcome::ResultUnknown,
                    bytes_transferred: transferred,
                    digest: Some(digest),
                    etag: Some(etag),
                    error: Some(err.to_string()),
                }
            } else {
                FileTransferResult::with_outcome(
                    pair.source_label.clone(),
                    dest_label,
                    TransferOutcome::Failed,
                    transferred,
                    Some(err.to_string()),
                )
            }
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

fn format_hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::host::local::LocalHost;
    use crate::host::{
        ContentLimits, ContentQuery, ContentResults, Entry, HostId, HostRead, HostWrite, Meta,
        Output, SearchHit, ShellInventory, WatchSub,
    };

    /// Host wrapper over `LocalHost` that can inject a mid-transfer write error
    /// or an ambiguous commit error (either after committing locally or before
    /// committing locally) on a chosen file index.
    struct FaultyHost {
        id: HostId,
        inner: SharedHost,
        write_opens: AtomicUsize,
        mode: FaultMode,
        retransmit_count: Arc<AtomicUsize>,
    }

    #[derive(Clone, Copy)]
    enum FaultMode {
        /// Fail on the 2nd write_segment of the Nth opened file (1-based).
        FailMidWrite { target_open: usize },
        /// Commit the underlying file on disk, then return `ConnectionReset`
        /// as if the acknowledgement was lost on the wire.
        LostCommitAckApplied { target_open: usize },
        /// Cancel the underlying staging file (leaving the old version on disk),
        /// then return `ConnectionReset` as if the link dropped during commit.
        LostCommitAckNotApplied { target_open: usize },
        /// No faults; counts how many files are opened for writing.
        Healthy,
    }

    struct FaultyWrite {
        inner: Option<Box<dyn HostWrite>>,
        mode: FaultMode,
        open_idx: usize,
        segments_written: usize,
        retransmit_count: Arc<AtomicUsize>,
    }

    impl HostWrite for FaultyWrite {
        fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.segments_written += 1;
            if let FaultMode::FailMidWrite { target_open } = self.mode
                && self.open_idx == target_open
                && self.segments_written >= 2
            {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "simulated disconnect mid-transfer",
                ));
            }
            self.inner.as_mut().expect("writer").write_segment(bytes)
        }

        fn commit(mut self: Box<Self>) -> io::Result<Meta> {
            let inner = self.inner.take().expect("writer");
            match self.mode {
                FaultMode::LostCommitAckApplied { target_open } if self.open_idx == target_open => {
                    let _ = inner.commit()?;
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "connection dropped while waiting for commit ack",
                    ))
                }
                FaultMode::LostCommitAckNotApplied { target_open }
                    if self.open_idx == target_open =>
                {
                    inner.cancel();
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "connection dropped before remote commit",
                    ))
                }
                _ => {
                    self.retransmit_count.fetch_add(1, Ordering::SeqCst);
                    inner.commit()
                }
            }
        }

        fn cancel(mut self: Box<Self>) {
            if let Some(inner) = self.inner.take() {
                inner.cancel();
            }
        }
    }

    impl Host for FaultyHost {
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            self.inner.separator()
        }
        fn is_absolute(&self, p: &Path) -> bool {
            self.inner.is_absolute(p)
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
            self.inner.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<Meta> {
            self.inner.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.inner.read_file(p, max_bytes)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn HostRead>> {
            self.inner.open_read(p)
        }
        fn open_read_validated(
            &self,
            p: &Path,
            if_none_match: Option<&str>,
        ) -> io::Result<ValidatedRead> {
            self.inner.open_read_validated(p, if_none_match)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<SearchHit>> {
            self.inner
                .search(roots, query, limit, max_dirs, show_hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &ContentQuery,
            limits: &ContentLimits,
        ) -> io::Result<ContentResults> {
            self.inner.search_content(roots, query, limits)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
            self.inner.write_file(p, bytes)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn HostWrite>> {
            let open_idx = self.write_opens.fetch_add(1, Ordering::SeqCst) + 1;
            let inner = self.inner.open_write(p)?;
            Ok(Box::new(FaultyWrite {
                inner: Some(inner),
                mode: self.mode,
                open_idx,
                segments_written: 0,
                retransmit_count: Arc::clone(&self.retransmit_count),
            }))
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.inner.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.inner.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
            self.inner.git(cwd, args)
        }
        fn shells(&self) -> io::Result<ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
            self.inner.watch(dirs)
        }
    }

    fn pair(src: &Path, dst: &Path) -> CopyPair {
        CopyPair {
            source_label: src.to_string_lossy().into_owned(),
            source_path: src.to_path_buf(),
            destination_label: dst.to_string_lossy().into_owned(),
            destination_path: dst.to_path_buf(),
        }
    }

    #[test]
    fn preflight_checks_whole_batch_and_leaves_target_one_untouched_when_target_two_is_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("one.txt");
        let s2 = src_dir.join("two.txt");
        std::fs::write(&s1, b"new-one").unwrap();
        std::fs::write(&s2, b"new-two").unwrap();

        let d1 = dst_dir.join("one.txt");
        let d2 = dst_dir.join("two.txt");
        std::fs::write(&d1, b"original-one").unwrap();
        std::fs::create_dir(&d2).unwrap();
        std::fs::write(d2.join("keep.txt"), b"inside-dir").unwrap();

        let host = LocalHost::new();
        let report = copy_batch(
            &*host,
            &*host,
            &[pair(&s1, &d1), pair(&s2, &d2)],
            CopyOptions::default(),
            &CancelToken::default(),
            None,
            false,
        );

        assert!(!report.preflight_ok);
        assert!(!report.succeeded());
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].destination, d2.to_string_lossy());
        assert!(report.conflicts[0].reason.contains("directory"));
        assert_eq!(report.summary.files.len(), 2);
        assert_eq!(report.summary.files[0].outcome, TransferOutcome::NotStarted);
        assert_eq!(report.summary.files[1].outcome, TransferOutcome::NotStarted);
        // Target one still has its original content and target two directory is intact.
        assert_eq!(std::fs::read(&d1).unwrap(), b"original-one");
        assert!(d2.is_dir());
        assert_eq!(std::fs::read(d2.join("keep.txt")).unwrap(), b"inside-dir");
    }

    #[test]
    fn mid_transfer_interruption_on_file_two_preserves_old_version_and_marks_file_three_not_started()
     {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("one.bin");
        let s2 = src_dir.join("two.bin");
        let s3 = src_dir.join("three.bin");
        std::fs::write(&s1, vec![b'1'; 200]).unwrap();
        std::fs::write(&s2, vec![b'2'; 500]).unwrap();
        std::fs::write(&s3, vec![b'3'; 200]).unwrap();

        let d1 = dst_dir.join("one.bin");
        let d2 = dst_dir.join("two.bin");
        let d3 = dst_dir.join("three.bin");
        std::fs::write(&d1, b"old-1").unwrap();
        std::fs::write(&d2, b"old-2-preserved").unwrap();
        std::fs::write(&d3, b"old-3").unwrap();

        let src_host = LocalHost::new();
        let dst_host = FaultyHost {
            id: HostId(42),
            inner: LocalHost::new(),
            write_opens: AtomicUsize::new(0),
            mode: FaultMode::FailMidWrite { target_open: 2 },
            retransmit_count: Arc::new(AtomicUsize::new(0)),
        };

        let report = copy_batch(
            &*src_host,
            &dst_host,
            &[pair(&s1, &d1), pair(&s2, &d2), pair(&s3, &d3)],
            CopyOptions {
                no_clobber: false,
                segment_bytes: 128,
            },
            &CancelToken::default(),
            None,
            false,
        );

        assert!(report.preflight_ok);
        assert!(!report.succeeded());
        assert_eq!(report.summary.files.len(), 3);
        assert_eq!(report.summary.files[0].outcome, TransferOutcome::Completed);
        assert_eq!(report.summary.files[1].outcome, TransferOutcome::Failed);
        assert_eq!(report.summary.files[2].outcome, TransferOutcome::NotStarted);

        // File 1 has new version, file 2 kept old version, file 3 untouched.
        assert_eq!(std::fs::read(&d1).unwrap(), vec![b'1'; 200]);
        assert_eq!(std::fs::read(&d2).unwrap(), b"old-2-preserved");
        assert_eq!(std::fs::read(&d3).unwrap(), b"old-3");
    }

    #[test]
    fn lost_commit_ack_reports_result_unknown_and_skips_retransmit_when_verified_applied() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("one.txt");
        let s2 = src_dir.join("two.txt");
        let s3 = src_dir.join("three.txt");
        std::fs::write(&s1, b"new-1").unwrap();
        std::fs::write(&s2, b"new-2-applied").unwrap();
        std::fs::write(&s3, b"new-3").unwrap();

        let d1 = dst_dir.join("one.txt");
        let d2 = dst_dir.join("two.txt");
        let d3 = dst_dir.join("three.txt");
        std::fs::write(&d2, b"old-2").unwrap();

        let src_host = LocalHost::new();
        let retransmit_commits = Arc::new(AtomicUsize::new(0));
        let dst_host = FaultyHost {
            id: HostId(43),
            inner: LocalHost::new(),
            write_opens: AtomicUsize::new(0),
            mode: FaultMode::LostCommitAckApplied { target_open: 2 },
            retransmit_count: Arc::clone(&retransmit_commits),
        };
        let reconnect_commits = Arc::new(AtomicUsize::new(0));
        let reconnect_commits_clone = Arc::clone(&reconnect_commits);
        let mut reconnect = move || -> io::Result<SharedHost> {
            Ok(Arc::new(FaultyHost {
                id: HostId(43),
                inner: LocalHost::new(),
                write_opens: AtomicUsize::new(0),
                mode: FaultMode::Healthy,
                retransmit_count: Arc::clone(&reconnect_commits_clone),
            }))
        };

        let report = copy_batch(
            &*src_host,
            &dst_host,
            &[pair(&s1, &d1), pair(&s2, &d2), pair(&s3, &d3)],
            CopyOptions::default(),
            &CancelToken::default(),
            Some(&mut reconnect),
            true,
        );

        assert_eq!(report.summary.files[0].outcome, TransferOutcome::Completed);
        assert_eq!(
            report.summary.files[1].outcome,
            TransferOutcome::ResultUnknown
        );
        assert_eq!(report.summary.files[2].outcome, TransferOutcome::NotStarted);
        assert_eq!(report.verifications.len(), 1);
        assert!(matches!(
            report.verifications[0].verification,
            UnknownVerification::AlreadyApplied { .. }
        ));
        assert!(
            !report.verifications[0].retransmitted,
            "verified-applied target must not be retransmitted"
        );
        assert_eq!(reconnect_commits.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&d2).unwrap(), b"new-2-applied");
    }

    #[test]
    fn lost_commit_ack_verifies_and_retransmits_when_target_still_has_old_version() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("one.txt");
        let s2 = src_dir.join("two.txt");
        std::fs::write(&s1, b"new-1").unwrap();
        std::fs::write(&s2, b"new-2-needed").unwrap();

        let d1 = dst_dir.join("one.txt");
        let d2 = dst_dir.join("two.txt");
        std::fs::write(&d2, b"old-2").unwrap();

        let src_host = LocalHost::new();
        let dst_host = FaultyHost {
            id: HostId(44),
            inner: LocalHost::new(),
            write_opens: AtomicUsize::new(0),
            mode: FaultMode::LostCommitAckNotApplied { target_open: 2 },
            retransmit_count: Arc::new(AtomicUsize::new(0)),
        };
        let reconnect_commits = Arc::new(AtomicUsize::new(0));
        let reconnect_commits_clone = Arc::clone(&reconnect_commits);
        let verified_seen = Arc::new(Mutex::new(false));
        let verified_seen_clone = Arc::clone(&verified_seen);
        let mut reconnect = move || -> io::Result<SharedHost> {
            *verified_seen_clone.lock().unwrap() = true;
            Ok(Arc::new(FaultyHost {
                id: HostId(44),
                inner: LocalHost::new(),
                write_opens: AtomicUsize::new(0),
                mode: FaultMode::Healthy,
                retransmit_count: Arc::clone(&reconnect_commits_clone),
            }))
        };

        let report = copy_batch(
            &*src_host,
            &dst_host,
            &[pair(&s1, &d1), pair(&s2, &d2)],
            CopyOptions::default(),
            &CancelToken::default(),
            Some(&mut reconnect),
            true,
        );

        assert!(*verified_seen.lock().unwrap());
        assert_eq!(report.summary.files[0].outcome, TransferOutcome::Completed);
        assert_eq!(
            report.summary.files[1].outcome,
            TransferOutcome::ResultUnknown
        );
        assert_eq!(report.verifications.len(), 1);
        assert!(matches!(
            report.verifications[0].verification,
            UnknownVerification::NeedsRetransmit { .. }
        ));
        assert!(report.verifications[0].retransmitted);
        assert_eq!(
            report.verifications[0].retry_outcome,
            Some(TransferOutcome::Completed)
        );
        assert_eq!(reconnect_commits.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&d2).unwrap(), b"new-2-needed");
    }
}

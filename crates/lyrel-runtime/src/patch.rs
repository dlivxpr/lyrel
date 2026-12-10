//! Runtime-enforced Patch Approval Card execution (`CONTROL` channel, `MutateWorkspace`-gated).
//!
//! Per ADR-0012:
//! - Runs under the runtime's single-writer file lock (`Runtime.saves`).
//! - Validates raw disk byte Baseline Fingerprints (`sha256:<hex>` / `absent`) and normalized
//!   `patch_sha256` without invoking external `git`.
//! - Applies unified diffs / exact ranges with a built-in pure-Rust zero-fuzz applier.
//! - Pre-validates every file in a multi-file batch before writing any file (all-or-nothing).
//! - Enforces single-use idempotency by `(surface_id, node_id, patch_sha256)` + `op_id`.
//! - Requires explicit secondary confirmation (`confirmed_sensitive: true`) for paths outside
//!   the workspace root, cross-host writes, `.git/`, submodule configs, `.vscode/tasks.json`,
//!   or symlink-traversing paths.
//! - Normalizes trailing dots/spaces per component when matching sensitive segments and
//!   re-verifies the resolved canonical final path, so NTFS aliases (`.git.`, `.gitmodules.`)
//!   cannot slip past confirmation (#650).
//! - Hard-rejects NTFS alternate data streams (`:`) and 8.3 short-name components (`~`) in
//!   patch-author-controlled path components as `PatchApplyStatus::Invalid`, never overridable
//!   via secondary confirmation; environment-owned ancestors of the workspace root (e.g. the
//!   GH Actions `RUNNER~1` temp prefix) never veto a legal target (#650).
//! - Anchors baseline reads and atomic writes with `O_NOFOLLOW` / reparse-point handle
//!   verification so a concurrent symlink swap cannot redirect writes outside the workspace
//!   or into `.git/` (#650).
//! - Rejects bare SSH terminals and read-only observers; emits runtime-signed trusted
//!   `lyrel.patch_result` events back to the terminal process.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{Result, bail};
use lyrel_wire::patch::{
    ExactRangeEdit, PatchApplyRequest, PatchApplyResult, PatchApplyStatus, PatchBaseline,
    PatchEdit, PatchFileResult, PatchOrigin, SensitivePathWarning, SensitiveReason,
    compute_patch_sha256, normalize_patch_sha256,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{Runtime, store};

use anchored_io::TrustedRoot;

const PATCH_STORE: &str = "patch-approvals-v1.json";
const MAX_RECORDED_PATCHES: usize = 4096;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct PatchHistory {
    /// Consumed approvals keyed by `"{surface_id}\0{node_id}\0{normalized_patch_sha256}"`.
    consumed: HashMap<String, ConsumedPatch>,
    /// FIFO insertion order of keys in `consumed` for oldest-entry eviction.
    #[serde(default)]
    order: VecDeque<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ConsumedPatch {
    op_id: Uuid,
    result: PatchApplyResult,
}

impl PatchHistory {
    pub(crate) fn load(state: &Path) -> Result<Self> {
        let mut history: Self = store::read(state, PATCH_STORE)?.unwrap_or_default();
        if history.order.is_empty() && !history.consumed.is_empty() {
            history.order.extend(history.consumed.keys().cloned());
        }
        Ok(history)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.consumed.is_empty()
    }

    pub(crate) fn export_bytes(&self) -> Option<Vec<u8>> {
        if self.consumed.is_empty() {
            return None;
        }
        serde_json::to_vec(self).ok()
    }

    pub(crate) fn import_bytes(bytes: &[u8]) -> Option<Self> {
        let mut history: Self = serde_json::from_slice(bytes).ok()?;
        if history.order.is_empty() && !history.consumed.is_empty() {
            history.order.extend(history.consumed.keys().cloned());
        }
        Some(history)
    }

    fn key(surface_id: &str, node_id: &str, normalized_hash: &str) -> String {
        format!("{surface_id}\0{node_id}\0{normalized_hash}")
    }

    fn record_with_limit(&mut self, key: String, entry: ConsumedPatch, limit: usize) {
        if limit == 0 {
            self.consumed.clear();
            self.order.clear();
            return;
        }
        if !self.consumed.contains_key(&key) {
            while self.consumed.len() >= limit {
                if let Some(oldest) = self.order.pop_front() {
                    self.consumed.remove(&oldest);
                } else if let Some(any_key) = self.consumed.keys().next().cloned() {
                    self.consumed.remove(&any_key);
                } else {
                    break;
                }
            }
            self.order.push_back(key.clone());
        }
        self.consumed.insert(key, entry);
    }
}

struct PatchResultBuilder {
    op_id: Uuid,
    surface_id: String,
    node_id: String,
    patch_sha256: String,
}

impl PatchResultBuilder {
    fn build(
        &self,
        status: PatchApplyStatus,
        message: impl Into<String>,
        files: Vec<PatchFileResult>,
        sensitive_reasons: Vec<SensitivePathWarning>,
    ) -> PatchApplyResult {
        PatchApplyResult {
            status,
            op_id: self.op_id,
            surface_id: self.surface_id.clone(),
            node_id: self.node_id.clone(),
            patch_sha256: self.patch_sha256.clone(),
            idempotent_replay: false,
            files,
            sensitive_reasons,
            message: message.into(),
            trusted_event_delivered: false,
        }
    }

    fn simple(&self, status: PatchApplyStatus, message: impl Into<String>) -> PatchApplyResult {
        self.build(status, message, Vec::new(), Vec::new())
    }
}

enum ApplierError {
    FuzzRejected(String),
    Malformed(String),
}

impl Runtime {
    pub(crate) fn apply_patch(
        &self,
        client_id: Uuid,
        attached_terminal: Option<lyrel_wire::terminal::Terminal>,
        req: PatchApplyRequest,
    ) -> Result<PatchApplyResult> {
        let target_terminal = req.terminal.or(attached_terminal);
        let normalized_hash = normalize_patch_sha256(&req.patch_sha256);
        let res = PatchResultBuilder {
            op_id: req.op_id,
            surface_id: req.surface_id.clone(),
            node_id: req.node_id.clone(),
            patch_sha256: normalized_hash.clone(),
        };

        // 1. Require a live, non-bare-SSH, controlled managed terminal.
        //    Passing `terminal: None` or an unknown/forged Terminal UUID MUST NOT
        //    bypass controller, bare SSH, or tombstoned-surface checks.
        let Some(term) = target_terminal else {
            return Ok(res.simple(
                PatchApplyStatus::ReadOnlyRejected,
                "patch approval requires a live controlled managed terminal",
            ));
        };
        if self.bare.lock().unwrap().contains_key(&term) {
            return Ok(res.simple(
                PatchApplyStatus::BareSshReadOnly,
                "bare SSH terminals degrade Patch Approval Cards to read-only review",
            ));
        }
        let Ok(handle) = self.terminal(term) else {
            return Ok(res.simple(
                PatchApplyStatus::ReadOnlyRejected,
                "unknown or closed terminal cannot approve Patch Approval Cards",
            ));
        };
        let disk_history = {
            let local = handle.lock().unwrap();
            if local.controller != Some(client_id) {
                return Ok(res.simple(
                    PatchApplyStatus::ReadOnlyRejected,
                    "read-only observers cannot approve Patch Approval Cards",
                ));
            }
            match req.origin {
                PatchOrigin::TspSurface => {
                    let Some(surface) = local.tsp.surface(&req.surface_id) else {
                        return Ok(res.simple(
                            PatchApplyStatus::ReadOnlyRejected,
                            "unknown TSP surface cannot trigger patch approval",
                        ));
                    };
                    if surface.tombstone || !surface.listen {
                        return Ok(res.simple(
                            PatchApplyStatus::ReadOnlyRejected,
                            "history replay or closed surface cannot trigger patch approval",
                        ));
                    }
                }
                PatchOrigin::DiffBlock { block_id } => {
                    if !self.workspaces.lock().unwrap().has_diff_block(block_id) {
                        return Ok(res.simple(
                            PatchApplyStatus::ReadOnlyRejected,
                            "unknown diff block cannot trigger patch approval",
                        ));
                    }
                }
            }
            local.entry.disk_history
        };

        // Acquire the runtime's single-writer file lock.
        let _saves_guard = self.saves.lock().unwrap();
        if self.transferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            bail!("The file writer moved to the current Runtime");
        }

        // 3. Single-use idempotency by `(surface_id, node_id, patch_sha256)` + `op_id`.
        //    Privacy invariant: `disk_history == false` terminals keep approval
        //    idempotency strictly in memory and never touch `patch-approvals-v1.json`.
        let idempotency_key = PatchHistory::key(&req.surface_id, &req.node_id, &normalized_hash);
        {
            let existing = if disk_history {
                self.patches
                    .lock()
                    .unwrap()
                    .consumed
                    .get(&idempotency_key)
                    .cloned()
            } else {
                handle
                    .lock()
                    .unwrap()
                    .memory_patches
                    .consumed
                    .get(&idempotency_key)
                    .cloned()
            };
            if let Some(existing) = existing {
                if existing.op_id == req.op_id {
                    let mut replayed = existing.result;
                    replayed.idempotent_replay = true;
                    return Ok(replayed);
                }
                return Ok(res.build(
                    PatchApplyStatus::AlreadyConsumed,
                    "patch approval card was already consumed by a previous operation",
                    existing.result.files,
                    Vec::new(),
                ));
            }
        }

        // 4. Reject empty file list.
        if req.files.is_empty() {
            return Ok(res.simple(
                PatchApplyStatus::Error,
                "patch request contains no file edits",
            ));
        }

        // 5. Verify normalized `patch_sha256`.
        let actual_patch_hash = compute_patch_sha256(&req.files);
        if actual_patch_hash != normalized_hash {
            let mut result = res.simple(
                PatchApplyStatus::HashMismatch,
                format!(
                    "patch_sha256 mismatch: expected {}, computed {}",
                    req.patch_sha256, actual_patch_hash
                ),
            );
            result.trusted_event_delivered =
                self.deliver_trusted_patch_event(target_terminal, &result);
            return Ok(result);
        }

        // 6. Path resolution & sensitive path / symlink / workspace / cross-host guards.
        let mut resolved_paths = Vec::with_capacity(req.files.len());
        let mut sensitive_reasons = Vec::new();

        if let Some(target_host) = req.target_host_id.as_deref()
            && target_host != self.host_id
        {
            sensitive_reasons.push(SensitivePathWarning {
                path: target_host.to_owned(),
                reason: SensitiveReason::CrossHost,
            });
        }

        let workspace_root_norm = req
            .workspace_root
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| normalize_lexical(Path::new(s)));
        // Canonicalize the declared workspace root to anchor reads/writes:
        // everything at or below it is traversed without following links,
        // so a concurrent symlink swap cannot redirect the I/O (#650).
        let trusted_root = workspace_root_norm
            .as_deref()
            .and_then(anchored_io::TrustedRoot::new);

        let mut seen_paths = HashSet::with_capacity(req.files.len());
        for file in &req.files {
            if file.path.is_empty() || file.path.contains('\0') {
                return Ok(res.simple(PatchApplyStatus::Error, "invalid empty or NUL target path"));
            }
            let raw_path = Path::new(&file.path);
            let joined = if raw_path.is_absolute() {
                raw_path.to_path_buf()
            } else if let Some(root) = &workspace_root_norm {
                root.join(raw_path)
            } else {
                raw_path.to_path_buf()
            };
            let normalized = normalize_lexical(&joined);
            // NTFS ignores trailing dots/spaces in component names (and
            // CreateDirectoryW refuses trailing spaces outright): resolve to
            // the real on-disk spelling so a confirmed alias writes exactly
            // where its canonical name would (#650). Unix keeps the literal
            // spelling.
            #[cfg(windows)]
            let normalized = {
                let mut out = PathBuf::new();
                for comp in normalized.components() {
                    match comp {
                        Component::Normal(s) => {
                            out.push(s.to_string_lossy().trim_end_matches(['.', ' ']))
                        }
                        other => out.push(other),
                    }
                }
                out
            };
            // NTFS path aliases (#650 user stories 16-17 scope this to
            // Windows): alternate data streams and 8.3 short-name components
            // in patch-author-controlled components are Invalid there; on
            // Unix the same spellings are legal file names and stay untouched.
            // Ancestors of the workspace root (e.g. the GH Actions `RUNNER~1`
            // temp prefix) are environment-owned and never veto a legal
            // target.
            #[cfg(windows)]
            if let Some(violation) =
                windows_alias_violation(raw_path, &normalized, workspace_root_norm.as_deref())
            {
                return Ok(res.simple(
                    PatchApplyStatus::Invalid,
                    format!("invalid target path {}: {violation}", file.path),
                ));
            }
            if !seen_paths.insert(normalized.clone()) {
                return Ok(res.simple(
                    PatchApplyStatus::Error,
                    format!("duplicate target path in patch batch: {}", file.path),
                ));
            }

            collect_sensitive_reasons(
                &file.path,
                &normalized,
                workspace_root_norm.as_deref(),
                &mut sensitive_reasons,
            );
            // Re-verify sensitive segment rules against the resolved canonical
            // final path: a symlinked directory must not alias into `.git/`
            // after lexical validation (#650).
            if let Ok(canon) = fs::canonicalize(&normalized) {
                let canon = strip_verbatim_prefix(&canon);
                if canon != strip_verbatim_prefix(&normalized) {
                    let mut push_unique = |reason: SensitiveReason| {
                        if !sensitive_reasons
                            .iter()
                            .any(|w| w.path == file.path && w.reason == reason)
                        {
                            sensitive_reasons.push(SensitivePathWarning {
                                path: file.path.clone(),
                                reason,
                            });
                        }
                    };
                    collect_sensitive_segment_reasons(&file.path, &canon, &mut push_unique);
                }
            }
            resolved_paths.push(normalized);
        }

        if !sensitive_reasons.is_empty() && !req.confirmed_sensitive {
            return Ok(res.build(
                PatchApplyStatus::ConfirmationRequired,
                "target path requires explicit secondary confirmation",
                Vec::new(),
                sensitive_reasons,
            ));
        }

        // 7. Pre-validate ALL files (Baseline Fingerprint + pure-Rust zero-fuzz applier)
        //    before writing ANY file to disk (all-or-nothing multi-file batch).
        let mut prepared = Vec::with_capacity(req.files.len());

        for (file, disk_path) in req.files.iter().zip(resolved_paths.iter()) {
            let (existing_bytes, existing_permissions) =
                match anchored_io::read_existing(disk_path, trusted_root.as_ref()) {
                    Ok(Some((bytes, meta))) => (Some(bytes), Some(meta.permissions())),
                    Ok(None) => (None, None),
                    Err(err) => {
                        return Ok(res.simple(
                            PatchApplyStatus::Error,
                            format!("failed to read {}: {err}", file.path),
                        ));
                    }
                };

            let actual_baseline = PatchBaseline::of_bytes(existing_bytes.as_deref());
            if !file.baseline.matches(&actual_baseline) {
                let mut result = res.build(
                    PatchApplyStatus::Stale,
                    format!(
                        "baseline fingerprint mismatch for {}: expected {}, found {}",
                        file.path,
                        file.baseline.as_fingerprint(),
                        actual_baseline.as_fingerprint()
                    ),
                    vec![PatchFileResult {
                        path: file.path.clone(),
                        previous_fingerprint: actual_baseline.as_fingerprint(),
                        new_fingerprint: None,
                    }],
                    Vec::new(),
                );
                result.trusted_event_delivered =
                    self.deliver_trusted_patch_event(Some(term), &result);
                return Ok(result);
            }

            let new_bytes = match apply_edit_zero_fuzz(existing_bytes.as_deref(), &file.edit) {
                Ok(bytes) => bytes,
                Err(ApplierError::FuzzRejected(reason)) => {
                    let mut result = res.build(
                        PatchApplyStatus::FuzzRejected,
                        format!("zero-fuzz applier rejected {}: {reason}", file.path),
                        vec![PatchFileResult {
                            path: file.path.clone(),
                            previous_fingerprint: actual_baseline.as_fingerprint(),
                            new_fingerprint: None,
                        }],
                        Vec::new(),
                    );
                    result.trusted_event_delivered =
                        self.deliver_trusted_patch_event(Some(term), &result);
                    return Ok(result);
                }
                Err(ApplierError::Malformed(reason)) => {
                    return Ok(res.simple(
                        PatchApplyStatus::Error,
                        format!("malformed patch for {}: {reason}", file.path),
                    ));
                }
            };

            prepared.push(PreparedWrite {
                display_path: file.path.clone(),
                disk_path: disk_path.clone(),
                previous_fingerprint: actual_baseline.as_fingerprint(),
                previous_bytes: existing_bytes,
                previous_permissions: existing_permissions,
                new_bytes,
            });
        }

        // 8. Atomically replace all validated files on disk, rolling back any
        //    previously written files in reverse order on mid-batch failure.
        let file_results = match apply_prepared_writes(&prepared, trusted_root.as_ref()) {
            Ok(results) => results,
            Err((display_path, err)) => {
                return Ok(res.build(
                    PatchApplyStatus::Error,
                    format!("atomic write failed for {display_path}: {err}"),
                    Vec::new(),
                    Vec::new(),
                ));
            }
        };

        let mut result = res.build(
            PatchApplyStatus::Applied,
            "patch applied atomically",
            file_results,
            sensitive_reasons,
        );

        // 9. Deliver runtime-signed trusted event back to the terminal process.
        result.trusted_event_delivered = self.deliver_trusted_patch_event(Some(term), &result);

        // 10. Record single-use idempotency entry.
        //     Persist to disk ONLY when `disk_history == true`; memory-only terminals
        //     keep approvals strictly in RAM (and migrate them via MemoryHandoverPayload).
        let entry = ConsumedPatch {
            op_id: req.op_id,
            result: result.clone(),
        };
        if disk_history {
            let mut history = self.patches.lock().unwrap();
            history.record_with_limit(idempotency_key, entry, MAX_RECORDED_PATCHES);
            let _ = store::write(&self.root, PATCH_STORE, &*history);
        } else {
            let mut local = handle.lock().unwrap();
            local
                .memory_patches
                .record_with_limit(idempotency_key, entry, MAX_RECORDED_PATCHES);
        }

        Ok(result)
    }

    fn deliver_trusted_patch_event(
        &self,
        terminal: Option<lyrel_wire::terminal::Terminal>,
        result: &PatchApplyResult,
    ) -> bool {
        let Some(term) = terminal else {
            return false;
        };
        let Ok(handle) = self.terminal(term) else {
            return false;
        };
        let mut local = handle.lock().unwrap();
        let payload = json!({
            "ev": "lyrel.patch_result",
            "sf": result.surface_id,
            "id": result.node_id,
            "op_id": result.op_id,
            "patch_sha256": result.patch_sha256,
            "status": result.status.as_str(),
            "files": result.files,
            "message": result.message,
        });
        let Ok(bytes) = local.tsp.encode_trusted_event(&result.surface_id, payload) else {
            return false;
        };
        local.write_pty_bytes(&bytes).is_ok()
    }
}

struct PreparedWrite {
    display_path: String,
    disk_path: PathBuf,
    previous_fingerprint: String,
    previous_bytes: Option<Vec<u8>>,
    previous_permissions: Option<fs::Permissions>,
    new_bytes: Vec<u8>,
}

fn apply_prepared_writes(
    prepared: &[PreparedWrite],
    trusted_root: Option<&TrustedRoot>,
) -> std::result::Result<Vec<PatchFileResult>, (String, std::io::Error)> {
    let mut file_results = Vec::with_capacity(prepared.len());
    let mut applied_indices: Vec<usize> = Vec::with_capacity(prepared.len());
    for (idx, item) in prepared.iter().enumerate() {
        if let Err(err) = atomic_write_file(
            &item.disk_path,
            &item.new_bytes,
            item.previous_permissions.as_ref(),
            trusted_root,
        ) {
            // Best-effort reverse-order rollback so multi-file batches uphold all-or-nothing.
            for prev_idx in applied_indices.into_iter().rev() {
                let prev = &prepared[prev_idx];
                match &prev.previous_bytes {
                    Some(orig_bytes) => {
                        let _ = atomic_write_file(
                            &prev.disk_path,
                            orig_bytes,
                            prev.previous_permissions.as_ref(),
                            trusted_root,
                        );
                    }
                    None => {
                        let _ = anchored_io::remove_file(&prev.disk_path, trusted_root);
                    }
                }
            }
            return Err((item.display_path.clone(), err));
        }
        applied_indices.push(idx);
        let new_fp = PatchBaseline::of_bytes(Some(&item.new_bytes)).as_fingerprint();
        file_results.push(PatchFileResult {
            path: item.display_path.clone(),
            previous_fingerprint: item.previous_fingerprint.clone(),
            new_fingerprint: Some(new_fp),
        });
    }
    Ok(file_results)
}

fn atomic_write_file(
    path: &Path,
    bytes: &[u8],
    preserve_permissions: Option<&fs::Permissions>,
    trusted_root: Option<&TrustedRoot>,
) -> std::io::Result<()> {
    anchored_io::atomic_write(path, bytes, preserve_permissions, trusted_root)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Anchored filesystem I/O for Patch Approval Cards (ADR-0012, #650).
///
/// Baseline reads and atomic writes pin every parent directory so a
/// concurrent symlink swap fails closed instead of redirecting the I/O
/// outside the workspace or into `.git/`. On Unix every component is opened
/// with `openat(O_DIRECTORY | O_NOFOLLOW)` and the rename is a `renameat`
/// against the pinned parent fd; symlinked ancestors of the trusted root are
/// matched by canonical identity, while no links below it are followed. On
/// Windows the parent and
/// the final file are verified via `GetFinalPathNameByHandleW` (the final
/// check uses `FILE_FLAG_OPEN_REPARSE_POINT` so a swapped-in reparse point is
/// revealed) and any misdirected write is deleted before reporting failure.
mod anchored_io {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    pub(super) struct TrustedRoot {
        declared: PathBuf,
        canonical: PathBuf,
    }

    impl TrustedRoot {
        pub(super) fn new(declared: &Path) -> Option<Self> {
            Some(Self {
                declared: declared.to_path_buf(),
                canonical: fs::canonicalize(declared).ok()?,
            })
        }
    }

    /// Reads an existing file with fresh metadata, anchored against symlink
    /// swaps. Returns `Ok(None)` when the file does not exist.
    ///
    /// `trusted_root` retains the declared and canonical workspace roots. Paths
    /// at or below the root are opened `O_NOFOLLOW` / reparse-checked; confirmed
    /// paths beside an aliased workspace start strict traversal at the nearest
    /// shared canonical ancestor instead of rejecting the environment's link.
    pub(super) fn read_existing(
        path: &Path,
        trusted_root: Option<&TrustedRoot>,
    ) -> io::Result<Option<(Vec<u8>, fs::Metadata)>> {
        let mut file = match imp::open_file(path, trusted_root) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let meta = file.metadata()?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        io::Read::read_to_end(&mut file, &mut bytes)?;
        Ok(Some((bytes, meta)))
    }

    /// Atomically replaces `path` with `bytes` through an anchored temp file
    /// + rename inside the pinned parent directory.
    pub(super) fn atomic_write(
        path: &Path,
        bytes: &[u8],
        preserve_permissions: Option<&fs::Permissions>,
        trusted_root: Option<&TrustedRoot>,
    ) -> io::Result<()> {
        imp::atomic_write(path, bytes, preserve_permissions, trusted_root)
    }

    /// Removes `path` only after anchoring its parent directory chain and
    /// verifying that the target itself is not a symlink/reparse point.
    pub(super) fn remove_file(path: &Path, trusted_root: Option<&TrustedRoot>) -> io::Result<()> {
        imp::remove_file(path, trusted_root)
    }

    /// Splits `path` into the trusted base directory (opened plainly) and the
    /// strict tail that must be traversed without following any further link.
    fn split_at_root(
        path: &Path,
        trusted_root: Option<&TrustedRoot>,
    ) -> (PathBuf, Vec<std::ffi::OsString>) {
        let normal_components = |p: &Path| -> Vec<std::ffi::OsString> {
            p.components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_os_string()),
                    _ => None,
                })
                .collect()
        };
        if let Some(root) = trusted_root {
            if let Some(tail) = super::strip_prefix_ci(path, &root.declared)
                .or_else(|| super::strip_prefix_ci(path, &root.canonical))
            {
                return (root.canonical.clone(), normal_components(&tail));
            }
            let canonical_root = super::strip_verbatim_prefix(&root.canonical);
            for ancestor in path.ancestors() {
                // Never resolve a root-internal link into a trusted base: even
                // a link back to the root must leave its tail strictly checked.
                if super::path_starts_with_ci(ancestor, &root.declared) {
                    continue;
                }
                if let Ok(canonical) = fs::canonicalize(ancestor) {
                    let canonical = super::strip_verbatim_prefix(&canonical);
                    if super::strip_prefix_ci(&canonical_root, &canonical)
                        .is_some_and(|tail| !tail.as_os_str().is_empty())
                    {
                        let tail = path
                            .strip_prefix(ancestor)
                            .expect("common root ancestor is a lexical ancestor");
                        return (canonical, normal_components(tail));
                    }
                }
            }
        }
        // No trusted root (or an escaping path): traverse strictly from the
        // filesystem root so no symlink is ever followed.
        let base = if cfg!(windows) {
            let mut prefix = PathBuf::new();
            for comp in path.components() {
                match comp {
                    std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                        prefix.push(comp)
                    }
                    _ => break,
                }
            }
            prefix
        } else {
            PathBuf::from("/")
        };
        (base, normal_components(path))
    }

    #[cfg(unix)]
    mod imp {
        use std::ffi::CString;
        use std::fs::{self, File};
        use std::io::{self, Write as _};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::{AsRawFd, FromRawFd, RawFd};
        use std::path::Path;

        use super::TrustedRoot;

        const DIR_FLAGS: libc::c_int =
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

        fn c_name(name: &std::ffi::OsStr) -> io::Result<CString> {
            CString::new(name.as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path component"))
        }

        /// Opens the strict tail below `base` with `O_NOFOLLOW` per component.
        /// `trusted_root` decides where the strict region begins (see
        /// [`super::split_at_root`]).
        fn open_tail(
            base: &Path,
            comps: &[std::ffi::OsString],
            as_directory: bool,
            create_dirs: bool,
        ) -> io::Result<RawFd> {
            let c_base = c_name(base.as_os_str())?;
            let mut fd = unsafe { libc::open(c_base.as_ptr(), DIR_FLAGS) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            for (idx, comp) in comps.iter().enumerate() {
                let name = comp.as_os_str();
                let cname = match c_name(name) {
                    Ok(cname) => cname,
                    Err(err) => {
                        unsafe { libc::close(fd) };
                        return Err(err);
                    }
                };
                let is_last = idx + 1 == comps.len();
                let flags = if is_last && !as_directory {
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC
                } else {
                    DIR_FLAGS
                };
                let mut next = unsafe { libc::openat(fd, cname.as_ptr(), flags) };
                if next < 0 && create_dirs && as_directory {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::ENOENT) {
                        let mk = unsafe { libc::mkdirat(fd, cname.as_ptr(), 0o755) };
                        if mk != 0 {
                            let mk_err = io::Error::last_os_error();
                            if mk_err.raw_os_error() != Some(libc::EEXIST) {
                                unsafe { libc::close(fd) };
                                return Err(mk_err);
                            }
                        }
                        next = unsafe { libc::openat(fd, cname.as_ptr(), flags) };
                    }
                }
                if next < 0 {
                    let err = io::Error::last_os_error();
                    unsafe { libc::close(fd) };
                    return Err(err);
                }
                unsafe { libc::close(fd) };
                fd = next;
            }
            Ok(fd)
        }

        pub(super) fn open_file(
            path: &Path,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<File> {
            let (base, comps) = super::split_at_root(path, trusted_root);
            let fd = open_tail(&base, &comps, false, false)?;
            Ok(unsafe { File::from_raw_fd(fd) })
        }

        fn open_dir(path: &Path, trusted_root: Option<&TrustedRoot>) -> io::Result<RawFd> {
            let (base, comps) = super::split_at_root(path, trusted_root);
            open_tail(&base, &comps, true, false)
        }

        fn ensure_dir(path: &Path, trusted_root: Option<&TrustedRoot>) -> io::Result<RawFd> {
            let (base, comps) = super::split_at_root(path, trusted_root);
            open_tail(&base, &comps, true, true)
        }

        pub(super) fn remove_file(
            path: &Path,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<()> {
            let dir_path = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("/"));
            let dir_fd = open_dir(dir_path, trusted_root)?;
            let file_name = path.file_name().ok_or_else(|| {
                unsafe { libc::close(dir_fd) };
                io::Error::new(io::ErrorKind::InvalidInput, "target path has no file name")
            })?;
            let c_final = match c_name(file_name) {
                Ok(name) => name,
                Err(err) => {
                    unsafe { libc::close(dir_fd) };
                    return Err(err);
                }
            };
            let res = unsafe { libc::unlinkat(dir_fd, c_final.as_ptr(), 0) };
            let err = if res != 0 {
                Some(io::Error::last_os_error())
            } else {
                None
            };
            unsafe { libc::close(dir_fd) };
            match err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        pub(super) fn atomic_write(
            path: &Path,
            bytes: &[u8],
            preserve_permissions: Option<&fs::Permissions>,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<()> {
            let dir_path = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("/"));
            let dir_fd = ensure_dir(dir_path, trusted_root)?;
            let file_name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "target path has no file name")
            })?;
            let c_final = c_name(file_name)?;
            let tmp_name = format!(".lyrel-patch-{}.tmp", uuid::Uuid::new_v4());
            let c_tmp = c_name(std::ffi::OsStr::new(&tmp_name))?;
            let tmp_fd = unsafe {
                libc::openat(
                    dir_fd,
                    c_tmp.as_ptr(),
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if tmp_fd < 0 {
                unsafe { libc::close(dir_fd) };
                return Err(io::Error::last_os_error());
            }
            let write_res = (|| -> io::Result<()> {
                let mut file = unsafe { File::from_raw_fd(tmp_fd) };
                file.write_all(bytes)?;
                file.sync_all()?;
                if let Some(perms) = preserve_permissions {
                    let mode = std::os::unix::fs::PermissionsExt::mode(perms);
                    // `PermissionsExt::mode` is `u32` on every Unix, while
                    // `mode_t` is `u16` on macOS/*BSD and `u32` on Linux.
                    if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            })();
            if let Err(err) = write_res {
                unsafe { libc::unlinkat(dir_fd, c_tmp.as_ptr(), 0) };
                unsafe { libc::close(dir_fd) };
                return Err(err);
            }
            let renamed =
                unsafe { libc::renameat(dir_fd, c_tmp.as_ptr(), dir_fd, c_final.as_ptr()) };
            if renamed != 0 {
                let err = io::Error::last_os_error();
                unsafe { libc::unlinkat(dir_fd, c_tmp.as_ptr(), 0) };
                unsafe { libc::close(dir_fd) };
                return Err(err);
            }
            unsafe { libc::close(dir_fd) };
            Ok(())
        }
    }

    #[cfg(windows)]
    mod imp {
        use std::fs::{self, File, OpenOptions};
        use std::io::{self, Write as _};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
        use std::path::{Path, PathBuf};
        use std::ptr;

        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
        };

        use super::TrustedRoot;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FlushFileBuffers, GetFileInformationByHandleEx,
            GetFinalPathNameByHandleW, MOVEFILE_REPLACE_EXISTING, MoveFileExW, OPEN_EXISTING,
        };

        struct Handle(HANDLE);

        impl Handle {
            fn new(raw: HANDLE) -> io::Result<Self> {
                if raw == INVALID_HANDLE_VALUE {
                    Err(io::Error::from_raw_os_error(
                        unsafe { GetLastError() } as i32
                    ))
                } else {
                    Ok(Self(raw))
                }
            }
        }

        impl Drop for Handle {
            fn drop(&mut self) {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }

        fn wide(path: &Path) -> Vec<u16> {
            path.as_os_str().encode_wide().chain(Some(0)).collect()
        }

        fn normalize_final(name: &[u16]) -> String {
            let raw = String::from_utf16_lossy(name);
            let stripped = raw
                .strip_prefix("\\\\?\\UNC\\")
                .map(|s| format!("\\\\{s}"))
                .or_else(|| raw.strip_prefix("\\\\?\\").map(str::to_string))
                .unwrap_or(raw);
            stripped.trim_end_matches('\\').to_string()
        }

        fn final_path_name(handle: &Handle) -> io::Result<String> {
            let mut buf = vec![0u16; 4096];
            let n = unsafe {
                GetFinalPathNameByHandleW(handle.0, buf.as_mut_ptr(), buf.len() as u32, 0)
            };
            if n == 0 {
                return Err(io::Error::from_raw_os_error(
                    unsafe { GetLastError() } as i32
                ));
            }
            if n as usize >= buf.len() {
                buf.resize(n as usize + 1, 0);
                let n = unsafe {
                    GetFinalPathNameByHandleW(handle.0, buf.as_mut_ptr(), buf.len() as u32, 0)
                };
                if n == 0 {
                    return Err(io::Error::from_raw_os_error(
                        unsafe { GetLastError() } as i32
                    ));
                }
            }
            buf.truncate(n as usize);
            Ok(normalize_final(&buf))
        }

        fn canonical_name(path: &Path) -> io::Result<String> {
            let canon = fs::canonicalize(path)?;
            let raw = canon.as_os_str().encode_wide().collect::<Vec<u16>>();
            Ok(normalize_final(&raw))
        }

        fn open_reparse_checked_with_share(path: &Path, share_mode: u32) -> io::Result<Handle> {
            let raw = unsafe {
                CreateFileW(
                    wide(path).as_ptr(),
                    FILE_READ_ATTRIBUTES,
                    share_mode,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    ptr::null_mut(),
                )
            };
            Handle::new(raw)
        }

        fn open_reparse_checked(path: &Path) -> io::Result<Handle> {
            open_reparse_checked_with_share(
                path,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )
        }

        /// Opens a directory handle without `FILE_SHARE_DELETE`, pinning the
        /// directory entry against concurrent rename/delete/junction swap until
        /// the returned handle is dropped.
        fn open_reparse_checked_pinned(path: &Path) -> io::Result<Handle> {
            open_reparse_checked_with_share(path, FILE_SHARE_READ | FILE_SHARE_WRITE)
        }

        /// `true` when the opened object is a symlink/junction or any other
        /// reparse point. `GetFinalPathNameByHandleW` alone cannot be relied
        /// on here because it resolves reparse points when reporting names.
        fn is_reparse_point(handle: &Handle) -> io::Result<bool> {
            let mut info = FILE_ATTRIBUTE_TAG_INFO {
                FileAttributes: 0,
                ReparseTag: 0,
            };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle.0,
                    9, // FileAttributeTagInfo
                    &mut info as *mut _ as *mut _,
                    std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::from_raw_os_error(
                    unsafe { GetLastError() } as i32
                ));
            }
            Ok(info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        }

        /// Identity check shared by every anchored open/write: the opened
        /// object must live at exactly the canonical spelling of `path`
        /// (canonical comparison, so NTFS name normalization of trailing
        /// dots/spaces does not false-positive). A directory swapped between
        /// the canonicalization and this open reports its relocated final
        /// name and fails.
        fn verify_final_identity(handle: &Handle, path: &Path) -> io::Result<()> {
            let expected = canonical_name(path)?;
            let actual = final_path_name(handle)?;
            if actual.eq_ignore_ascii_case(&expected) {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "final object identity differs from canonical path: expected {expected}, landed at {actual}"
                    ),
                ))
            }
        }

        /// Verifies that no component at or below the trusted root is a
        /// symlink/junction: each component is opened with
        /// `FILE_FLAG_OPEN_REPARSE_POINT` and its handle identity must equal
        /// the lexical accumulated path.
        fn walk_strict_tail(
            base: &Path,
            tail: &[std::ffi::OsString],
            create_dirs: bool,
            pin: bool,
        ) -> io::Result<Vec<Handle>> {
            let mut acc: PathBuf = base.to_path_buf();
            let mut pinned = Vec::with_capacity(if pin { tail.len() } else { 0 });
            for comp in tail {
                let name = comp.as_os_str();
                if name.is_empty() {
                    continue;
                }
                acc.push(name);
                let open_one = |p: &Path| {
                    if pin {
                        open_reparse_checked_pinned(p)
                    } else {
                        open_reparse_checked(p)
                    }
                };
                let handle = match open_one(&acc) {
                    Ok(h) => h,
                    Err(err) if create_dirs && err.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&acc) {
                            Ok(()) => {}
                            Err(mk_err) if mk_err.kind() == io::ErrorKind::AlreadyExists => {}
                            Err(mk_err) => {
                                return Err(io::Error::new(
                                    mk_err.kind(),
                                    format!("anchored mkdir failed at {}: {mk_err}", acc.display()),
                                ));
                            }
                        }
                        open_one(&acc).map_err(|open_err| {
                            io::Error::new(
                                open_err.kind(),
                                format!(
                                    "anchored traversal failed at {}: {open_err}",
                                    acc.display()
                                ),
                            )
                        })?
                    }
                    Err(err) => {
                        return Err(io::Error::new(
                            err.kind(),
                            format!("anchored traversal failed at {}: {err}", acc.display()),
                        ));
                    }
                };
                if is_reparse_point(&handle)? {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "symlinked or reparse-point component redirected {}",
                            acc.display()
                        ),
                    ));
                }
                verify_final_identity(&handle, &acc).map_err(|err| {
                    io::Error::new(
                        err.kind(),
                        format!(
                            "directory identity changed between check and use at {}: {err}",
                            acc.display()
                        ),
                    )
                })?;
                if pin {
                    pinned.push(handle);
                }
            }
            Ok(pinned)
        }

        fn verify_strict_tail(base: &Path, tail: &[std::ffi::OsString]) -> io::Result<()> {
            let _ = walk_strict_tail(base, tail, false, false)?;
            Ok(())
        }

        fn ensure_strict_tail_pinned(
            base: &Path,
            tail: &[std::ffi::OsString],
        ) -> io::Result<Vec<Handle>> {
            walk_strict_tail(base, tail, true, true)
        }

        fn verify_existing_target_not_reparse(path: &Path) -> io::Result<()> {
            match open_reparse_checked(path) {
                Ok(handle) => {
                    if is_reparse_point(&handle)? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("refusing symlinked or reparse-point target {path:?}"),
                        ));
                    }
                    verify_final_identity(&handle, path)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err),
            }
        }

        pub(super) fn remove_file(
            path: &Path,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<()> {
            let dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(std::path::MAIN_SEPARATOR_STR));
            let (base, comps) = super::split_at_root(dir, trusted_root);
            let _pinned_dirs = walk_strict_tail(&base, &comps, false, true)?;
            verify_existing_target_not_reparse(path)?;
            fs::remove_file(path)
        }

        /// Opens the file for reading with reparse-point detection.
        pub(super) fn open_file(
            path: &Path,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<File> {
            let (base, comps) = super::split_at_root(path, trusted_root);
            verify_strict_tail(&base, &comps)?;
            let raw = unsafe {
                CreateFileW(
                    wide(path).as_ptr(),
                    FILE_GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    ptr::null_mut(),
                )
            };
            let handle = Handle::new(raw)?;
            if is_reparse_point(&handle)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlinked or reparse-point target {path:?}"),
                ));
            }
            verify_final_identity(&handle, path).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlinked or reparse-point target {path:?}"),
                )
            })?;
            let raw = handle.0;
            std::mem::forget(handle);
            Ok(unsafe { File::from_raw_handle(raw as RawHandle) })
        }

        pub(super) fn atomic_write(
            path: &Path,
            bytes: &[u8],
            preserve_permissions: Option<&fs::Permissions>,
            trusted_root: Option<&TrustedRoot>,
        ) -> io::Result<()> {
            let dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(std::path::MAIN_SEPARATOR_STR));
            let (base, comps) = super::split_at_root(dir, trusted_root);
            // Pin every strict directory component without FILE_SHARE_DELETE so
            // no parent directory can be swapped for a junction before rename.
            let _pinned_dirs = ensure_strict_tail_pinned(&base, &comps).map_err(|err| {
                io::Error::new(err.kind(), format!("anchored parent check failed: {err}"))
            })?;
            // Reject an existing reparse-point target BEFORE MoveFileExW so we
            // never overwrite an out-of-workspace victim file.
            verify_existing_target_not_reparse(path)?;

            let tmp_name = format!(".lyrel-patch-{}.tmp", uuid::Uuid::new_v4());
            let tmp_path = dir.join(&tmp_name);
            let write_res = (|| -> io::Result<()> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_path)?;
                file.write_all(bytes)?;
                unsafe {
                    if FlushFileBuffers(file.as_raw_handle() as HANDLE) == 0 {
                        return Err(io::Error::from_raw_os_error(GetLastError() as i32));
                    }
                }
                if let Some(perms) = preserve_permissions {
                    fs::set_permissions(&tmp_path, perms.clone())?;
                }
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = fs::remove_file(&tmp_path);
                return Err(io::Error::new(
                    err.kind(),
                    format!("temp write to {} failed: {err}", tmp_path.display()),
                ));
            }

            if unsafe {
                MoveFileExW(
                    wide(&tmp_path).as_ptr(),
                    wide(path).as_ptr(),
                    MOVEFILE_REPLACE_EXISTING,
                )
            } == 0
            {
                let err = io::Error::from_raw_os_error(unsafe { GetLastError() } as i32);
                let _ = fs::remove_file(&tmp_path);
                return Err(io::Error::new(
                    err.kind(),
                    format!(
                        "rename {} -> {} failed: {err}",
                        tmp_path.display(),
                        path.display()
                    ),
                ));
            }

            // Defense-in-depth post-check: verify the renamed target lives at
            // the canonical path and is not a reparse point. Never unlink
            // `path` on mismatch, as an unanchored delete could destroy an
            // unrelated file.
            let handle = open_reparse_checked(path)?;
            if is_reparse_point(&handle)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "renamed target is a reparse point",
                ));
            }
            verify_final_identity(&handle, path)?;
            Ok(())
        }
    }
}

fn collect_sensitive_reasons(
    display_path: &str,
    normalized: &Path,
    workspace_root: Option<&Path>,
    out: &mut Vec<SensitivePathWarning>,
) {
    let mut push_unique = |reason: SensitiveReason| {
        if !out
            .iter()
            .any(|w| w.path == display_path && w.reason == reason)
        {
            out.push(SensitivePathWarning {
                path: display_path.to_owned(),
                reason,
            });
        }
    };

    let canon_root = workspace_root.and_then(|root| fs::canonicalize(root).ok());
    let canon_root_plain = canon_root.as_deref().map(strip_verbatim_prefix);

    let relative_below_root: Option<(PathBuf, PathBuf)> = workspace_root.and_then(|root| {
        let root_plain = strip_verbatim_prefix(root);
        let normalized_plain = strip_verbatim_prefix(normalized);
        if let Some(tail) = strip_prefix_ci(normalized, root)
            .or_else(|| strip_prefix_ci(&normalized_plain, &root_plain))
        {
            let base = canon_root.as_deref().unwrap_or(root).to_path_buf();
            Some((base, tail))
        } else if let Some(canon_plain) = canon_root_plain.as_deref()
            && let Some(tail) = strip_prefix_ci(&normalized_plain, canon_plain)
        {
            let base = canon_root.as_deref().unwrap_or(canon_plain).to_path_buf();
            Some((base, tail))
        } else if let Some(canon) = canon_root.as_deref()
            && let Some(tail) = strip_prefix_ci(normalized, canon)
        {
            Some((canon.to_path_buf(), tail))
        } else {
            None
        }
    });

    // 1. Parent-by-parent symlink traversal check (never silently follow symlinks).
    // When the target is inside `workspace_root`, inspect only the components strictly below
    // the workspace root so OS-level ancestor symlinks (e.g. macOS `/var -> /private/var`,
    // `/tmp -> /private/tmp`) do not false-positive, while any symlink directory or file
    // inside the workspace is still caught.
    if let Some((mut prefix, tail)) = relative_below_root.clone() {
        for comp in tail.components() {
            prefix.push(comp);
            if let Ok(meta) = fs::symlink_metadata(&prefix)
                && meta.file_type().is_symlink()
            {
                push_unique(SensitiveReason::SymlinkTraversal);
                break;
            }
        }
    } else {
        let mut prefix = PathBuf::new();
        for comp in normalized.components() {
            prefix.push(comp);
            if let Ok(meta) = fs::symlink_metadata(&prefix)
                && meta.file_type().is_symlink()
            {
                push_unique(SensitiveReason::SymlinkTraversal);
                break;
            }
        }
    }

    // 2. Workspace root containment check.
    match workspace_root {
        None => push_unique(SensitiveReason::OutsideWorkspace),
        Some(_) => {
            if relative_below_root.is_none() {
                push_unique(SensitiveReason::OutsideWorkspace);
            } else if let Some(canon_root) = canon_root.as_deref() {
                // Also verify the deepest existing ancestor does not escape via symlink.
                let mut ancestor = normalized.to_path_buf();
                while !ancestor.exists() {
                    if !ancestor.pop() {
                        break;
                    }
                }
                if let Ok(canon_ancestor) = fs::canonicalize(&ancestor)
                    && !path_starts_with_ci(&canon_ancestor, canon_root)
                {
                    push_unique(SensitiveReason::OutsideWorkspace);
                }
            }
        }
    }

    // 3. Sensitive path pattern checks: `.git/`, submodule configs, `.vscode/tasks.json`.
    //    On Windows trailing dots and spaces are stripped per component first:
    //    NTFS ignores them, so `.git.` / `.gitmodules.` / `.vscode./tasks.json.`
    //    alias the canonical sensitive names (#650). Unix keeps the literal
    //    spelling, where those names are legal and distinct.
    collect_sensitive_segment_reasons(display_path, normalized, &mut push_unique);
}

/// Lowercases a path component; on Windows it also strips the trailing
/// dots/spaces NTFS ignores, so obfuscated aliases match the same sensitive
/// rules (#650 user story 17). Unix keeps the literal spelling: `.git.` is
/// a different, legal name there.
fn normalize_sensitive_segment(seg: &str) -> String {
    let lowered = seg.to_ascii_lowercase();
    #[cfg(windows)]
    let lowered = lowered.trim_end_matches(['.', ' ']);
    lowered.to_owned()
}

/// Applies the sensitive-segment rules (`.git/`, submodule configs,
/// `.vscode/tasks.json`) to any path, used for both the lexical target and
/// its resolved canonical final path (#650).
fn collect_sensitive_segment_reasons(
    display_path: &str,
    path: &Path,
    push_unique: &mut impl FnMut(SensitiveReason),
) {
    let _ = display_path;
    let segments: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(normalize_sensitive_segment(&s.to_string_lossy())),
            _ => None,
        })
        .collect();

    if segments.iter().any(|s| s == ".git") {
        push_unique(SensitiveReason::GitInternal);
    }
    if segments.last().is_some_and(|s| s == ".gitmodules")
        || segments
            .windows(2)
            .any(|w| w[0] == ".git" && w[1] == "modules")
    {
        push_unique(SensitiveReason::SubmoduleConfig);
    }
    if segments
        .windows(2)
        .any(|w| w[0] == ".vscode" && w[1] == "tasks.json")
    {
        push_unique(SensitiveReason::VscodeTasks);
    }
}

/// Hard-rejects NTFS path-alias obfuscations (#650): alternate data streams
/// (`:`) and 8.3 short-name components (`~` followed by a digit). Enforced
/// only on Windows, where those spellings alias canonical names; Unix keeps
/// them as legal file names (user stories 16-17).
///
/// Only components the patch author controls are inspected: a relative
/// declared path is checked verbatim, while an absolute target is checked
/// below the workspace root when it lies inside it and below its volume
/// prefix otherwise. Environment-owned ancestors of the workspace root —
/// such as the `RUNNER~1` 8.3 short name in the GitHub Actions temp
/// directory — must not veto an otherwise legal target.
#[cfg(windows)]
fn windows_alias_violation(
    declared: &Path,
    normalized: &Path,
    workspace_root: Option<&Path>,
) -> Option<&'static str> {
    let checked = if declared.is_absolute() {
        match workspace_root.and_then(|root| strip_prefix_ci(normalized, root)) {
            Some(rest) => rest,
            None => normalized.to_path_buf(),
        }
    } else {
        declared.to_path_buf()
    };
    for comp in checked.components() {
        let Component::Normal(s) = comp else {
            continue;
        };
        let s = s.to_string_lossy();
        if s.contains(':') {
            return Some("alternate data streams (':') are not permitted in patch targets");
        }
        if s.as_bytes()
            .windows(2)
            .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
        {
            return Some("8.3 short-name components ('~') are not permitted in patch targets");
        }
    }
    None
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

fn strip_prefix_ci(path: &Path, root: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let p_comps: Vec<_> = path.components().collect();
        let r_comps: Vec<_> = root.components().collect();
        if p_comps.len() < r_comps.len() {
            return None;
        }
        let matches = p_comps.iter().zip(r_comps.iter()).all(|(p, r)| {
            p.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&r.as_os_str().to_string_lossy())
        });
        if !matches {
            return None;
        }
        let mut tail = PathBuf::new();
        for comp in &p_comps[r_comps.len()..] {
            tail.push(comp);
        }
        Some(tail)
    } else {
        path.strip_prefix(root).ok().map(Path::to_path_buf)
    }
}

fn path_starts_with_ci(path: &Path, root: &Path) -> bool {
    strip_prefix_ci(path, root).is_some()
}

fn apply_edit_zero_fuzz(
    existing: Option<&[u8]>,
    edit: &PatchEdit,
) -> std::result::Result<Vec<u8>, ApplierError> {
    match edit {
        PatchEdit::CreateFile { content } => {
            if existing.is_some() {
                return Err(ApplierError::FuzzRejected(
                    "create_file cannot overwrite an existing file".into(),
                ));
            }
            Ok(content.as_bytes().to_vec())
        }
        PatchEdit::ExactRanges { ranges } => {
            let raw = existing.ok_or_else(|| {
                ApplierError::FuzzRejected("exact_ranges requires an existing file".into())
            })?;
            apply_exact_ranges(raw, ranges)
        }
        PatchEdit::UnifiedDiff { diff } => apply_unified_diff_zero_fuzz(existing, diff),
    }
}

fn apply_exact_ranges(
    raw: &[u8],
    ranges: &[ExactRangeEdit],
) -> std::result::Result<Vec<u8>, ApplierError> {
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(raw.len());
    for range in ranges {
        if range.start_byte < cursor
            || range.start_byte > range.end_byte
            || range.end_byte > raw.len()
        {
            return Err(ApplierError::FuzzRejected(format!(
                "invalid or overlapping byte range {}..{}",
                range.start_byte, range.end_byte
            )));
        }
        let slice = &raw[range.start_byte..range.end_byte];
        if slice != range.expected_text.as_bytes() {
            return Err(ApplierError::FuzzRejected(format!(
                "exact range {}..{} content mismatch",
                range.start_byte, range.end_byte
            )));
        }
        out.extend_from_slice(&raw[cursor..range.start_byte]);
        out.extend_from_slice(range.replacement.as_bytes());
        cursor = range.end_byte;
    }
    out.extend_from_slice(&raw[cursor..]);
    Ok(out)
}

#[derive(Debug)]
struct HunkHeader {
    old_start: usize,
    old_count: usize,
    new_count: usize,
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ -")?;
    let end = rest.find(" @@")?;
    let body = &rest[..end];
    let (old_part, new_part) = body.split_once(" +")?;
    let (old_start, old_count) = parse_range(old_part)?;
    let (_new_start, new_count) = parse_range(new_part)?;
    Some(HunkHeader {
        old_start,
        old_count,
        new_count,
    })
}

fn parse_range(part: &str) -> Option<(usize, usize)> {
    if let Some((start, count)) = part.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((part.parse().ok()?, 1))
    }
}

/// Pure-Rust strict zero-fuzz unified diff applier.
///
/// Rejects any hunk whose line offset, context line, or deleted line does not match
/// the exact original line at the exact 1-based line number.
fn apply_unified_diff_zero_fuzz(
    existing: Option<&[u8]>,
    diff: &str,
) -> std::result::Result<Vec<u8>, ApplierError> {
    let orig_text = match existing {
        Some(bytes) => std::str::from_utf8(bytes)
            .map_err(|_| ApplierError::Malformed("target file is not valid UTF-8".into()))?,
        None => "",
    };

    let line_ending = if orig_text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let orig_had_trailing_nl = orig_text.ends_with('\n');
    let orig_lines: Vec<&str> = if orig_text.is_empty() {
        Vec::new()
    } else {
        let trimmed = orig_text.strip_suffix('\n').unwrap_or(orig_text);
        trimmed
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect()
    };

    let diff_norm = diff.replace("\r\n", "\n");
    let diff_lines: Vec<&str> = diff_norm.lines().collect();

    let mut idx = 0usize;
    // Skip optional file headers (`diff --git`, `index`, `---`, `+++`).
    while idx < diff_lines.len() && !diff_lines[idx].starts_with("@@ ") {
        idx += 1;
    }
    if idx >= diff_lines.len() {
        return Err(ApplierError::Malformed(
            "unified diff contains no @@ hunk headers".into(),
        ));
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut orig_pos = 0usize;
    let mut final_trailing_nl = if existing.is_none() {
        true
    } else {
        orig_had_trailing_nl
    };

    while idx < diff_lines.len() {
        let header = parse_hunk_header(diff_lines[idx]).ok_or_else(|| {
            ApplierError::Malformed(format!("invalid hunk header: {}", diff_lines[idx]))
        })?;
        idx += 1;

        let target_orig_idx = if header.old_start == 0 {
            if header.old_count != 0 {
                return Err(ApplierError::Malformed(
                    "old_start=0 requires old_count=0".into(),
                ));
            }
            0
        } else {
            header.old_start - 1
        };

        if target_orig_idx < orig_pos || target_orig_idx > orig_lines.len() {
            return Err(ApplierError::FuzzRejected(format!(
                "hunk start line {} is out of bounds or overlaps previous hunk",
                header.old_start
            )));
        }

        // Copy untouched lines before this hunk.
        for line in &orig_lines[orig_pos..target_orig_idx] {
            out_lines.push((*line).to_owned());
        }
        orig_pos = target_orig_idx;

        let mut seen_old = 0usize;
        let mut seen_new = 0usize;
        let mut last_op = None::<char>;

        while idx < diff_lines.len() && !diff_lines[idx].starts_with("@@ ") {
            let raw_line = diff_lines[idx];
            idx += 1;
            if raw_line.starts_with("\\ No newline at end of file") {
                if matches!(last_op, Some('+') | Some(' ')) {
                    final_trailing_nl = false;
                }
                continue;
            }
            let Some(tag) = raw_line.chars().next() else {
                return Err(ApplierError::Malformed(
                    "empty line inside hunk without prefix".into(),
                ));
            };
            let content = &raw_line[tag.len_utf8()..];
            match tag {
                ' ' => {
                    let Some(actual) = orig_lines.get(orig_pos) else {
                        return Err(ApplierError::FuzzRejected(format!(
                            "context line past EOF at line {}",
                            orig_pos + 1
                        )));
                    };
                    if *actual != content {
                        return Err(ApplierError::FuzzRejected(format!(
                            "zero-fuzz context mismatch at line {}",
                            orig_pos + 1
                        )));
                    }
                    out_lines.push((*actual).to_owned());
                    orig_pos += 1;
                    seen_old += 1;
                    seen_new += 1;
                    last_op = Some(' ');
                }
                '-' => {
                    let Some(actual) = orig_lines.get(orig_pos) else {
                        return Err(ApplierError::FuzzRejected(format!(
                            "deletion line past EOF at line {}",
                            orig_pos + 1
                        )));
                    };
                    if *actual != content {
                        return Err(ApplierError::FuzzRejected(format!(
                            "zero-fuzz deletion mismatch at line {}",
                            orig_pos + 1
                        )));
                    }
                    orig_pos += 1;
                    seen_old += 1;
                    last_op = Some('-');
                }
                '+' => {
                    out_lines.push(content.to_owned());
                    seen_new += 1;
                    last_op = Some('+');
                }
                _ => {
                    return Err(ApplierError::Malformed(format!(
                        "unexpected hunk line prefix '{tag}'"
                    )));
                }
            }
        }

        if seen_old != header.old_count || seen_new != header.new_count {
            return Err(ApplierError::FuzzRejected(format!(
                "hunk line count mismatch: header -{}/+{}, actual -{}/+{}",
                header.old_count, header.new_count, seen_old, seen_new
            )));
        }
    }

    // Copy remaining untouched lines after the last hunk.
    for line in &orig_lines[orig_pos..] {
        out_lines.push((*line).to_owned());
    }

    let mut result = out_lines.join(line_ending);
    if final_trailing_nl && !out_lines.is_empty() {
        result.push_str(line_ending);
    }
    Ok(result.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_consumed(op_id: Uuid, node: &str) -> ConsumedPatch {
        ConsumedPatch {
            op_id,
            result: PatchApplyResult {
                status: PatchApplyStatus::Applied,
                op_id,
                surface_id: "sf-1".into(),
                node_id: node.into(),
                patch_sha256: "sha256:00".into(),
                idempotent_replay: false,
                files: Vec::new(),
                sensitive_reasons: Vec::new(),
                message: "ok".into(),
                trusted_event_delivered: true,
            },
        }
    }

    #[test]
    fn patch_history_evicts_oldest_instead_of_clearing_all() {
        let mut history = PatchHistory::default();
        let k1 = PatchHistory::key("sf", "n1", "h1");
        let k2 = PatchHistory::key("sf", "n2", "h2");
        let k3 = PatchHistory::key("sf", "n3", "h3");
        let k4 = PatchHistory::key("sf", "n4", "h4");

        history.record_with_limit(k1.clone(), dummy_consumed(Uuid::new_v4(), "n1"), 3);
        history.record_with_limit(k2.clone(), dummy_consumed(Uuid::new_v4(), "n2"), 3);
        history.record_with_limit(k3.clone(), dummy_consumed(Uuid::new_v4(), "n3"), 3);
        assert_eq!(history.consumed.len(), 3);

        // At capacity 3, inserting a 4th entry evicts ONLY k1 while preserving k2 & k3.
        history.record_with_limit(k4.clone(), dummy_consumed(Uuid::new_v4(), "n4"), 3);
        assert_eq!(history.consumed.len(), 3);
        assert!(!history.consumed.contains_key(&k1));
        assert!(history.consumed.contains_key(&k2));
        assert!(history.consumed.contains_key(&k3));
        assert!(history.consumed.contains_key(&k4));
    }

    fn create_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(target, link).is_ok() {
                return true;
            }
            // Fall back to an NTFS directory junction when Developer Mode is off:
            // `fs::symlink_metadata` reports junctions as symlinks on Windows.
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    #[test]
    fn symlinked_workspace_ancestor_does_not_false_positive_while_internal_symlink_is_caught() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let real_parent = sandbox.path().join("private_var");
        let real_workspace = real_parent.join("workspace");
        let real_sub = real_workspace.join("sub");
        fs::create_dir_all(&real_sub).unwrap();
        fs::write(real_workspace.join("demo.rs"), "fn main() {}\n").unwrap();
        fs::write(real_sub.join("nested.rs"), "pub fn x() {}\n").unwrap();

        // Mimic macOS `/var -> /private/var`: the workspace root sits under a symlinked parent.
        let symlink_parent = sandbox.path().join("var");
        assert!(
            create_dir_link(&real_parent, &symlink_parent),
            "test requires directory symlink or NTFS junction support"
        );
        let workspace_via_link = normalize_lexical(&symlink_parent.join("workspace"));

        // 1. Normal files under the symlinked workspace root MUST NOT trigger SymlinkTraversal
        //    or OutsideWorkspace.
        let mut reasons = Vec::new();
        let target_demo = normalize_lexical(&workspace_via_link.join("demo.rs"));
        collect_sensitive_reasons(
            "demo.rs",
            &target_demo,
            Some(&workspace_via_link),
            &mut reasons,
        );
        assert!(
            reasons.is_empty(),
            "normal file under symlinked ancestor should have no warnings, got: {reasons:?}"
        );

        let target_nested = normalize_lexical(&workspace_via_link.join("sub/nested.rs"));
        collect_sensitive_reasons(
            "sub/nested.rs",
            &target_nested,
            Some(&workspace_via_link),
            &mut reasons,
        );
        assert!(
            reasons.is_empty(),
            "nested file under symlinked ancestor should have no warnings, got: {reasons:?}"
        );

        // Absolute path pointing at the canonicalized workspace path must also pass cleanly.
        let canon_workspace_raw = fs::canonicalize(&real_workspace).unwrap();
        let canonical_workspace = strip_verbatim_prefix(&canon_workspace_raw);
        let target_canonical = normalize_lexical(&canonical_workspace.join("demo.rs"));
        collect_sensitive_reasons(
            "demo.rs",
            &target_canonical,
            Some(&workspace_via_link),
            &mut reasons,
        );
        assert!(
            reasons.is_empty(),
            "canonical path inside symlinked workspace should have no warnings, got: {reasons:?}"
        );

        let anchored_target = workspace_via_link.join("sub/anchored.txt");
        let root = anchored_io::TrustedRoot::new(&workspace_via_link).unwrap();
        atomic_write_file(&anchored_target, b"anchored", None, Some(&root)).unwrap();
        assert_eq!(
            anchored_io::read_existing(&anchored_target, Some(&root))
                .unwrap()
                .unwrap()
                .0,
            b"anchored"
        );

        #[cfg(windows)]
        {
            let target_verbatim = canon_workspace_raw.join("demo.rs");
            collect_sensitive_reasons(
                "demo.rs",
                &target_verbatim,
                Some(&workspace_via_link),
                &mut reasons,
            );
            assert!(
                reasons.is_empty(),
                "verbatim canonical path inside symlinked workspace should have no warnings, got: {reasons:?}"
            );
        }

        // 2. A symlink INSIDE the workspace MUST still trigger SymlinkTraversal.
        let internal_link = real_workspace.join("linked_dir");
        assert!(create_dir_link(&real_sub, &internal_link));
        let mut inside_link_reasons = Vec::new();
        let target_via_internal_link =
            normalize_lexical(&workspace_via_link.join("linked_dir/nested.rs"));
        collect_sensitive_reasons(
            "linked_dir/nested.rs",
            &target_via_internal_link,
            Some(&workspace_via_link),
            &mut inside_link_reasons,
        );
        assert!(
            inside_link_reasons
                .iter()
                .any(|w| w.reason == SensitiveReason::SymlinkTraversal),
            "symlink inside workspace must trigger SymlinkTraversal, got: {inside_link_reasons:?}"
        );

        // 3. A path escaping the symlinked workspace MUST still trigger OutsideWorkspace.
        let mut escape_reasons = Vec::new();
        let escaped = normalize_lexical(&workspace_via_link.join("../outside.txt"));
        collect_sensitive_reasons(
            "../outside.txt",
            &escaped,
            Some(&workspace_via_link),
            &mut escape_reasons,
        );
        assert!(
            escape_reasons
                .iter()
                .any(|w| w.reason == SensitiveReason::OutsideWorkspace),
            "path escaping workspace must trigger OutsideWorkspace, got: {escape_reasons:?}"
        );
    }

    #[test]
    fn apply_prepared_writes_rolls_back_all_earlier_files_on_mid_batch_failure() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let existing_path = sandbox.path().join("first.txt");
        fs::write(&existing_path, "original-first\n").unwrap();
        let created_path = sandbox.path().join("second-new.txt");
        // Create a regular file where the 3rd write expects a parent directory so
        // `create_dir_all` fails during step 8.
        let blocking_file = sandbox.path().join("blocker");
        fs::write(&blocking_file, "not-a-directory").unwrap();
        let failing_path = blocking_file.join("nested.txt");

        let prepared = vec![
            PreparedWrite {
                display_path: "first.txt".into(),
                disk_path: existing_path.clone(),
                previous_fingerprint: PatchBaseline::of_bytes(Some(b"original-first\n"))
                    .as_fingerprint(),
                previous_bytes: Some(b"original-first\n".to_vec()),
                previous_permissions: fs::metadata(&existing_path).ok().map(|m| m.permissions()),
                new_bytes: b"mutated-first\n".to_vec(),
            },
            PreparedWrite {
                display_path: "second-new.txt".into(),
                disk_path: created_path.clone(),
                previous_fingerprint: "absent".into(),
                previous_bytes: None,
                previous_permissions: None,
                new_bytes: b"created-second\n".to_vec(),
            },
            PreparedWrite {
                display_path: "blocker/nested.txt".into(),
                disk_path: failing_path,
                previous_fingerprint: "absent".into(),
                previous_bytes: None,
                previous_permissions: None,
                new_bytes: b"cannot-write\n".to_vec(),
            },
        ];

        let err = apply_prepared_writes(
            &prepared,
            Some(&anchored_io::TrustedRoot::new(sandbox.path()).unwrap()),
        )
        .unwrap_err();
        assert_eq!(err.0, "blocker/nested.txt");
        assert_eq!(
            fs::read_to_string(&existing_path).unwrap(),
            "original-first\n",
            "existing file must be rolled back to its exact original contents"
        );
        assert!(
            !created_path.exists(),
            "newly created file in failed batch must be removed on rollback"
        );
    }

    #[test]
    fn atomic_write_file_preserves_existing_permissions() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let script_path = sandbox.path().join("deploy.sh");
        fs::write(&script_path, "#!/bin/sh\necho old\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let perms = fs::metadata(&script_path).unwrap().permissions();
        let root = anchored_io::TrustedRoot::new(sandbox.path()).unwrap();
        atomic_write_file(
            &script_path,
            b"#!/bin/sh\necho new\n",
            Some(&perms),
            Some(&root),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&script_path).unwrap(),
            "#!/bin/sh\necho new\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&script_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "executable mode 0755 must be preserved");
        }
    }

    #[test]
    fn anchored_write_roundtrips_below_trusted_root() {
        // `apply_patch` normalizes NTFS-ignored trailing dots/spaces in
        // component names before resolving disk paths (#650); the anchored
        // primitive receives the normalized real path.
        let sandbox = tempfile::TempDir::new().unwrap();
        let ws = sandbox.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let root = anchored_io::TrustedRoot::new(&ws).unwrap();
        let target = ws.join(".git/hooks/pre-commit");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        atomic_write_file(&target, b"x", None, Some(&root)).unwrap();
        assert!(target.exists());
        let read_back = anchored_io::read_existing(&target, Some(&root))
            .unwrap()
            .unwrap();
        assert_eq!(read_back.0, b"x");
    }

    #[test]
    #[cfg(windows)]
    fn windows_alias_violation_scans_only_patch_author_components() {
        let runner_root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\ws");
        let normalized = runner_root.join("src/main.rs");

        // Relative declared paths are checked verbatim.
        assert!(
            windows_alias_violation(
                Path::new("ws/.git/config:stream"),
                &normalized,
                Some(runner_root),
            )
            .is_some(),
            "ADS via colon must be rejected"
        );
        assert!(
            windows_alias_violation(
                Path::new("ws/PROGRA~1/tools.txt"),
                &normalized,
                Some(runner_root),
            )
            .is_some(),
            "8.3 short-name component must be rejected"
        );
        assert!(
            windows_alias_violation(Path::new("ws/backup~.txt"), &normalized, Some(runner_root))
                .is_none(),
            "tilde not followed by a digit is a legitimate name"
        );
        assert!(
            windows_alias_violation(Path::new("ws/src/main.rs"), &normalized, Some(runner_root))
                .is_none(),
            "ordinary paths pass"
        );

        // Environment-owned 8.3 ancestors of the workspace root (the GitHub
        // Actions `RUNNER~1` temp directory) must not veto a legal target.
        assert!(
            windows_alias_violation(Path::new("src/main.rs"), &normalized, Some(runner_root))
                .is_none(),
            "legal target below an 8.3-named ancestor of the root must pass"
        );
        assert!(
            windows_alias_violation(&normalized, &normalized, Some(runner_root)).is_none(),
            "absolute target inside the root is checked only below the root"
        );
        assert!(
            windows_alias_violation(
                Path::new(r"D:\PROGRA~1\tools.txt"),
                Path::new(r"D:\PROGRA~1\tools.txt"),
                Some(runner_root),
            )
            .is_some(),
            "absolute target outside the root keeps full-component rejection"
        );
    }

    #[test]
    #[cfg(windows)]
    fn trailing_dot_and_space_aliases_match_sensitive_segments() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let root = sandbox.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let cases: &[(&str, SensitiveReason)] = &[
            (".git./config", SensitiveReason::GitInternal),
            (".git /hooks/pre-commit", SensitiveReason::GitInternal),
            (".gitmodules.", SensitiveReason::SubmoduleConfig),
            (".vscode./tasks.json.", SensitiveReason::VscodeTasks),
        ];
        for (rel, expected) in cases {
            let mut reasons = Vec::new();
            let target = normalize_lexical(&root.join(rel));
            collect_sensitive_reasons(rel, &target, Some(&root), &mut reasons);
            assert!(
                reasons.iter().any(|w| w.reason == *expected),
                "{rel}: expected {expected:?} in {reasons:?}"
            );
        }
        // Ordinary names stay clean.
        let mut reasons = Vec::new();
        let normal = normalize_lexical(&root.join("src/main.rs"));
        collect_sensitive_reasons("src/main.rs", &normal, Some(&root), &mut reasons);
        assert!(
            reasons.is_empty(),
            "ordinary path got warnings: {reasons:?}"
        );
    }

    #[test]
    fn canonical_reverify_catches_symlinked_git_alias() {
        // A directory that lexically is not `.git` but canonically resolves
        // into it must still trigger GitInternal (#650).
        let sandbox = tempfile::TempDir::new().unwrap();
        let root = sandbox.path().join("workspace");
        let git_dir = root.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        let alias_dir = root.join("alias");
        if !create_dir_link(&git_dir, &alias_dir) {
            return; // platform cannot create directory links
        }
        let target = normalize_lexical(&alias_dir.join("hooks/pre-commit"));
        // The file must exist so `canonicalize` can resolve the full final path.
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, "#!/bin/sh\n").unwrap();
        let canon = strip_verbatim_prefix(&fs::canonicalize(&target).unwrap());
        let mut reasons = Vec::new();
        let mut push_unique = |reason: SensitiveReason| {
            if !reasons
                .iter()
                .any(|w: &SensitivePathWarning| w.reason == reason)
            {
                reasons.push(SensitivePathWarning {
                    path: "alias/hooks/pre-commit".into(),
                    reason,
                });
            }
        };
        collect_sensitive_segment_reasons("alias/hooks/pre-commit", &canon, &mut push_unique);
        assert!(
            reasons
                .iter()
                .any(|w| w.reason == SensitiveReason::GitInternal),
            "canonical path under .git must trigger GitInternal: {reasons:?}"
        );
    }

    #[test]
    fn anchored_write_refuses_symlinked_parent_and_roundtrips_normal_paths() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let root = anchored_io::TrustedRoot::new(sandbox.path()).unwrap();
        let normal = sandbox.path().join("ws/nested/dir/file.txt");
        fs::create_dir_all(normal.parent().unwrap()).unwrap();
        atomic_write_file(&normal, b"hello", None, Some(&root)).unwrap();
        let (bytes, meta) = anchored_io::read_existing(&normal, Some(&root))
            .unwrap()
            .unwrap();
        assert_eq!(bytes, b"hello");
        assert!(meta.is_file());

        // A pre-existing symlinked parent directory below the workspace root
        // must not receive writes: the anchored rename refuses the link.
        let external = sandbox.path().join("external");
        fs::create_dir_all(&external).unwrap();
        let link = sandbox.path().join("ws/link-out");
        if create_dir_link(&external, &link) {
            let escaped = link.join("escaped.txt");
            let err = atomic_write_file(&escaped, b"nope", None, Some(&root))
                .expect_err("write through a symlinked parent must fail closed");
            assert!(matches!(
                err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotADirectory
            ));
            assert!(!external.join("escaped.txt").exists());
        }
    }
}

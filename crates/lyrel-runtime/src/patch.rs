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
//! - Rejects bare SSH terminals and read-only observers; emits runtime-signed trusted
//!   `lyrel.patch_result` events back to the terminal process.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{ErrorKind, Write as _};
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
            let existing_bytes = match fs::read(disk_path) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.kind() == ErrorKind::NotFound => None,
                Err(err) => {
                    return Ok(res.simple(
                        PatchApplyStatus::Error,
                        format!("failed to read {}: {err}", file.path),
                    ));
                }
            };
            let existing_permissions = if existing_bytes.is_some() {
                fs::metadata(disk_path).ok().map(|m| m.permissions())
            } else {
                None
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
        let file_results = match apply_prepared_writes(&prepared) {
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
) -> std::result::Result<Vec<PatchFileResult>, (String, std::io::Error)> {
    let mut file_results = Vec::with_capacity(prepared.len());
    let mut applied_indices: Vec<usize> = Vec::with_capacity(prepared.len());
    for (idx, item) in prepared.iter().enumerate() {
        if let Err(err) = atomic_write_file(
            &item.disk_path,
            &item.new_bytes,
            item.previous_permissions.as_ref(),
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
                        );
                    }
                    None => {
                        let _ = fs::remove_file(&prev.disk_path);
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
) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(".lyrel-patch-{}.tmp", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);
    let write_res = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if let Some(perms) = preserve_permissions {
            fs::set_permissions(&tmp_path, perms.clone())?;
        }
        Ok::<(), std::io::Error>(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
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
    let segments: Vec<String> = normalized
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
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

        let err = apply_prepared_writes(&prepared).unwrap_err();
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
        atomic_write_file(&script_path, b"#!/bin/sh\necho new\n", Some(&perms)).unwrap();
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
}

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

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{Result, bail};
use lyrel_wire::patch::{
    ExactRangeEdit, PatchApplyRequest, PatchApplyResult, PatchApplyStatus, PatchBaseline,
    PatchEdit, PatchFileResult, SensitivePathWarning, SensitiveReason, compute_patch_sha256,
    normalize_patch_sha256,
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
}

#[derive(Clone, Serialize, Deserialize)]
struct ConsumedPatch {
    op_id: Uuid,
    result: PatchApplyResult,
}

impl PatchHistory {
    pub(crate) fn load(state: &Path) -> Result<Self> {
        Ok(store::read(state, PATCH_STORE)?.unwrap_or_default())
    }

    fn key(surface_id: &str, node_id: &str, normalized_hash: &str) -> String {
        format!("{surface_id}\0{node_id}\0{normalized_hash}")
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

        // 1. Bare SSH degradation: no remote `lyrel-runtime`, always read-only review.
        if let Some(term) = target_terminal {
            if self.bare.lock().unwrap().contains_key(&term) {
                return Ok(PatchApplyResult {
                    status: PatchApplyStatus::BareSshReadOnly,
                    op_id: req.op_id,
                    surface_id: req.surface_id,
                    node_id: req.node_id,
                    patch_sha256: normalized_hash,
                    idempotent_replay: false,
                    files: Vec::new(),
                    sensitive_reasons: Vec::new(),
                    message: "bare SSH terminals degrade Patch Approval Cards to read-only review"
                        .into(),
                    trusted_event_delivered: false,
                });
            }
            // 2. Controller & surface replay/tombstone check on local terminals.
            if let Ok(handle) = self.terminal(term) {
                let local = handle.lock().unwrap();
                if local.controller != Some(client_id) {
                    return Ok(PatchApplyResult {
                        status: PatchApplyStatus::ReadOnlyRejected,
                        op_id: req.op_id,
                        surface_id: req.surface_id,
                        node_id: req.node_id,
                        patch_sha256: normalized_hash,
                        idempotent_replay: false,
                        files: Vec::new(),
                        sensitive_reasons: Vec::new(),
                        message: "read-only observers cannot approve Patch Approval Cards".into(),
                        trusted_event_delivered: false,
                    });
                }
                if let Some(surface) = local.tsp.surface(&req.surface_id)
                    && (surface.tombstone || !surface.listen)
                {
                    return Ok(PatchApplyResult {
                        status: PatchApplyStatus::ReadOnlyRejected,
                        op_id: req.op_id,
                        surface_id: req.surface_id,
                        node_id: req.node_id,
                        patch_sha256: normalized_hash,
                        idempotent_replay: false,
                        files: Vec::new(),
                        sensitive_reasons: Vec::new(),
                        message: "history replay or closed surface cannot trigger patch approval"
                            .into(),
                        trusted_event_delivered: false,
                    });
                }
            }
        }

        // Acquire the runtime's single-writer file lock.
        let _saves_guard = self.saves.lock().unwrap();
        if self.transferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            bail!("The file writer moved to the current Runtime");
        }

        // 3. Single-use idempotency by `(surface_id, node_id, patch_sha256)` + `op_id`.
        let idempotency_key = PatchHistory::key(&req.surface_id, &req.node_id, &normalized_hash);
        {
            let history = self.patches.lock().unwrap();
            if let Some(existing) = history.consumed.get(&idempotency_key) {
                if existing.op_id == req.op_id {
                    let mut replayed = existing.result.clone();
                    replayed.idempotent_replay = true;
                    return Ok(replayed);
                }
                return Ok(PatchApplyResult {
                    status: PatchApplyStatus::AlreadyConsumed,
                    op_id: req.op_id,
                    surface_id: req.surface_id,
                    node_id: req.node_id,
                    patch_sha256: normalized_hash,
                    idempotent_replay: false,
                    files: existing.result.files.clone(),
                    sensitive_reasons: Vec::new(),
                    message: "patch approval card was already consumed by a previous operation"
                        .into(),
                    trusted_event_delivered: false,
                });
            }
        }

        // 4. Reject empty file list.
        if req.files.is_empty() {
            return Ok(PatchApplyResult {
                status: PatchApplyStatus::Error,
                op_id: req.op_id,
                surface_id: req.surface_id,
                node_id: req.node_id,
                patch_sha256: normalized_hash,
                idempotent_replay: false,
                files: Vec::new(),
                sensitive_reasons: Vec::new(),
                message: "patch request contains no file edits".into(),
                trusted_event_delivered: false,
            });
        }

        // 5. Verify normalized `patch_sha256`.
        let actual_patch_hash = compute_patch_sha256(&req.files);
        if actual_patch_hash != normalized_hash {
            let mut result = PatchApplyResult {
                status: PatchApplyStatus::HashMismatch,
                op_id: req.op_id,
                surface_id: req.surface_id,
                node_id: req.node_id,
                patch_sha256: normalized_hash,
                idempotent_replay: false,
                files: Vec::new(),
                sensitive_reasons: Vec::new(),
                message: format!(
                    "patch_sha256 mismatch: expected {}, computed {}",
                    req.patch_sha256, actual_patch_hash
                ),
                trusted_event_delivered: false,
            };
            result.trusted_event_delivered = self.deliver_trusted_patch_event(
                target_terminal,
                &result,
            );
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

        for file in &req.files {
            if file.path.is_empty() || file.path.contains('\0') {
                return Ok(PatchApplyResult {
                    status: PatchApplyStatus::Error,
                    op_id: req.op_id,
                    surface_id: req.surface_id,
                    node_id: req.node_id,
                    patch_sha256: normalized_hash,
                    idempotent_replay: false,
                    files: Vec::new(),
                    sensitive_reasons: Vec::new(),
                    message: "invalid empty or NUL target path".into(),
                    trusted_event_delivered: false,
                });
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

            collect_sensitive_reasons(
                &file.path,
                &normalized,
                workspace_root_norm.as_deref(),
                &mut sensitive_reasons,
            );
            resolved_paths.push(normalized);
        }

        if !sensitive_reasons.is_empty() && !req.confirmed_sensitive {
            return Ok(PatchApplyResult {
                status: PatchApplyStatus::ConfirmationRequired,
                op_id: req.op_id,
                surface_id: req.surface_id,
                node_id: req.node_id,
                patch_sha256: normalized_hash,
                idempotent_replay: false,
                files: Vec::new(),
                sensitive_reasons,
                message: "target path requires explicit secondary confirmation".into(),
                trusted_event_delivered: false,
            });
        }

        // 7. Pre-validate ALL files (Baseline Fingerprint + pure-Rust zero-fuzz applier)
        //    before writing ANY file to disk (all-or-nothing multi-file batch).
        struct PreparedWrite {
            display_path: String,
            disk_path: PathBuf,
            previous_fingerprint: String,
            new_bytes: Vec<u8>,
        }
        let mut prepared = Vec::with_capacity(req.files.len());

        for (file, disk_path) in req.files.iter().zip(resolved_paths.iter()) {
            let existing_bytes = match fs::read(disk_path) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.kind() == ErrorKind::NotFound => None,
                Err(err) => {
                    return Ok(PatchApplyResult {
                        status: PatchApplyStatus::Error,
                        op_id: req.op_id,
                        surface_id: req.surface_id,
                        node_id: req.node_id,
                        patch_sha256: normalized_hash,
                        idempotent_replay: false,
                        files: Vec::new(),
                        sensitive_reasons: Vec::new(),
                        message: format!("failed to read {}: {err}", file.path),
                        trusted_event_delivered: false,
                    });
                }
            };

            let actual_baseline = PatchBaseline::of_bytes(existing_bytes.as_deref());
            if !file.baseline.matches(&actual_baseline) {
                let mut result = PatchApplyResult {
                    status: PatchApplyStatus::Stale,
                    op_id: req.op_id,
                    surface_id: req.surface_id,
                    node_id: req.node_id,
                    patch_sha256: normalized_hash,
                    idempotent_replay: false,
                    files: vec![PatchFileResult {
                        path: file.path.clone(),
                        previous_fingerprint: actual_baseline.as_fingerprint(),
                        new_fingerprint: None,
                    }],
                    sensitive_reasons: Vec::new(),
                    message: format!(
                        "baseline fingerprint mismatch for {}: expected {}, found {}",
                        file.path,
                        file.baseline.as_fingerprint(),
                        actual_baseline.as_fingerprint()
                    ),
                    trusted_event_delivered: false,
                };
                result.trusted_event_delivered =
                    self.deliver_trusted_patch_event(target_terminal, &result);
                return Ok(result);
            }

            let new_bytes = match apply_edit_zero_fuzz(existing_bytes.as_deref(), &file.edit) {
                Ok(bytes) => bytes,
                Err(ApplierError::FuzzRejected(reason)) => {
                    let mut result = PatchApplyResult {
                        status: PatchApplyStatus::FuzzRejected,
                        op_id: req.op_id,
                        surface_id: req.surface_id,
                        node_id: req.node_id,
                        patch_sha256: normalized_hash,
                        idempotent_replay: false,
                        files: vec![PatchFileResult {
                            path: file.path.clone(),
                            previous_fingerprint: actual_baseline.as_fingerprint(),
                            new_fingerprint: None,
                        }],
                        sensitive_reasons: Vec::new(),
                        message: format!("zero-fuzz applier rejected {}: {reason}", file.path),
                        trusted_event_delivered: false,
                    };
                    result.trusted_event_delivered =
                        self.deliver_trusted_patch_event(target_terminal, &result);
                    return Ok(result);
                }
                Err(ApplierError::Malformed(reason)) => {
                    return Ok(PatchApplyResult {
                        status: PatchApplyStatus::Error,
                        op_id: req.op_id,
                        surface_id: req.surface_id,
                        node_id: req.node_id,
                        patch_sha256: normalized_hash,
                        idempotent_replay: false,
                        files: Vec::new(),
                        sensitive_reasons: Vec::new(),
                        message: format!("malformed patch for {}: {reason}", file.path),
                        trusted_event_delivered: false,
                    });
                }
            };

            prepared.push(PreparedWrite {
                display_path: file.path.clone(),
                disk_path: disk_path.clone(),
                previous_fingerprint: actual_baseline.as_fingerprint(),
                new_bytes,
            });
        }

        // 8. Atomically replace all validated files on disk.
        let mut file_results = Vec::with_capacity(prepared.len());
        for item in prepared {
            if let Err(err) = atomic_write_file(&item.disk_path, &item.new_bytes) {
                return Ok(PatchApplyResult {
                    status: PatchApplyStatus::Error,
                    op_id: req.op_id,
                    surface_id: req.surface_id,
                    node_id: req.node_id,
                    patch_sha256: normalized_hash,
                    idempotent_replay: false,
                    files: file_results,
                    sensitive_reasons: Vec::new(),
                    message: format!("atomic write failed for {}: {err}", item.display_path),
                    trusted_event_delivered: false,
                });
            }
            let new_fp = PatchBaseline::of_bytes(Some(&item.new_bytes)).as_fingerprint();
            file_results.push(PatchFileResult {
                path: item.display_path,
                previous_fingerprint: item.previous_fingerprint,
                new_fingerprint: Some(new_fp),
            });
        }

        let mut result = PatchApplyResult {
            status: PatchApplyStatus::Applied,
            op_id: req.op_id,
            surface_id: req.surface_id,
            node_id: req.node_id,
            patch_sha256: normalized_hash,
            idempotent_replay: false,
            files: file_results,
            sensitive_reasons,
            message: "patch applied atomically".into(),
            trusted_event_delivered: false,
        };

        // 9. Deliver runtime-signed trusted event back to the terminal process.
        result.trusted_event_delivered =
            self.deliver_trusted_patch_event(target_terminal, &result);

        // 10. Persist single-use idempotency record.
        {
            let mut history = self.patches.lock().unwrap();
            if history.consumed.len() >= MAX_RECORDED_PATCHES {
                history.consumed.clear();
            }
            history.consumed.insert(
                idempotency_key,
                ConsumedPatch {
                    op_id: req.op_id,
                    result: result.clone(),
                },
            );
            let _ = store::write(&self.root, PATCH_STORE, &*history);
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

fn atomic_write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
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

    // 1. Parent-by-parent symlink traversal check (never silently follow symlinks).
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

    // 2. Workspace root containment check.
    match workspace_root {
        None => push_unique(SensitiveReason::OutsideWorkspace),
        Some(root) => {
            if !path_starts_with_ci(normalized, root) {
                push_unique(SensitiveReason::OutsideWorkspace);
            } else if let Ok(canon_root) = fs::canonicalize(root) {
                // Also verify the deepest existing ancestor does not escape via symlink.
                let mut ancestor = normalized.to_path_buf();
                while !ancestor.exists() {
                    if !ancestor.pop() {
                        break;
                    }
                }
                if let Ok(canon_ancestor) = fs::canonicalize(&ancestor)
                    && !path_starts_with_ci(&canon_ancestor, &canon_root)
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

fn path_starts_with_ci(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let p_comps: Vec<String> = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        let r_comps: Vec<String> = root
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        p_comps.len() >= r_comps.len() && p_comps[..r_comps.len()] == r_comps[..]
    } else {
        path.starts_with(root)
    }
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
        orig_text
            .split('\n')
            .enumerate()
            .filter_map(|(idx, line)| {
                if orig_had_trailing_nl && idx == orig_text.split('\n').count() - 1 && line.is_empty()
                {
                    None
                } else {
                    Some(line.strip_suffix('\r').unwrap_or(line))
                }
            })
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

//! Pure wire types for Patch Approval Card RPC (`CONTROL` channel, `MutateWorkspace`-gated).
//!
//! Per ADR-0012, Baseline Fingerprints use unified raw disk bytes (`sha256:<hex>` or `absent`)
//! identically across Git and non-Git directories.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::terminal::Terminal;

/// Raw disk byte Baseline Fingerprint for a target file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchBaseline {
    /// Target file must exist with exact raw disk byte SHA-256 hex digest (64 lowercase hex chars).
    Sha256(String),
    /// Target file must not exist on disk (new file creation).
    Absent,
}

impl PatchBaseline {
    /// Computes the baseline fingerprint from optional raw disk bytes.
    pub fn of_bytes(bytes: Option<&[u8]>) -> Self {
        match bytes {
            Some(raw) => Self::Sha256(sha256_hex(raw)),
            None => Self::Absent,
        }
    }

    /// Formats as canonical `"sha256:<hex>"` or `"absent"`.
    pub fn as_fingerprint(&self) -> String {
        match self {
            Self::Sha256(hex) => {
                let clean = hex
                    .strip_prefix("sha256:")
                    .unwrap_or(hex)
                    .to_ascii_lowercase();
                format!("sha256:{clean}")
            }
            Self::Absent => "absent".to_owned(),
        }
    }

    /// Parses `"sha256:<64-hex>"` or `"absent"`.
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.eq_ignore_ascii_case("absent") {
            return Some(Self::Absent);
        }
        let hex = trimmed.strip_prefix("sha256:")?;
        if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(Self::Sha256(hex.to_ascii_lowercase()))
        } else {
            None
        }
    }

    /// Compares two baselines case-insensitively on hex digests.
    pub fn matches(&self, actual: &Self) -> bool {
        self.as_fingerprint() == actual.as_fingerprint()
    }
}

/// Exact byte-range replacement for zero-fuzz editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExactRangeEdit {
    pub start_byte: usize,
    pub end_byte: usize,
    pub expected_text: String,
    pub replacement: String,
}

/// Patch edit payload for a single target file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PatchEdit {
    /// Standard unified diff applied with strict zero-fuzz line and context matching.
    UnifiedDiff { diff: String },
    /// Exact byte-range replacements verified against `expected_text`.
    ExactRanges { ranges: Vec<ExactRangeEdit> },
    /// Full content for creating a new file (requires `PatchBaseline::Absent`).
    CreateFile { content: String },
}

/// Single file entry inside a [`PatchApplyRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchFileEdit {
    pub path: String,
    pub baseline: PatchBaseline,
    pub edit: PatchEdit,
}

/// Explicit authorization origin for a [`PatchApplyRequest`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum PatchOrigin {
    /// Patch Approval Card originating from an in-stream TSP surface.
    /// Runtime requires `local.tsp.surface(&surface_id)` to be live (`listen && !tombstone`).
    #[default]
    TspSurface,
    /// Workbench `BlockView::Diff` patch approval referencing an authoritative `Block::Diff`
    /// in the runtime workspace and authorized by `MutateWorkspace` + live controlled terminal.
    DiffBlock { block_id: Uuid },
}

impl PatchOrigin {
    pub const fn is_tsp_surface(&self) -> bool {
        matches!(self, Self::TspSurface)
    }
}

/// `CONTROL`-channel `MutateWorkspace`-gated Patch Approval Card execution request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchApplyRequest {
    pub op_id: Uuid,
    pub surface_id: String,
    pub node_id: String,
    #[serde(default, skip_serializing_if = "PatchOrigin::is_tsp_surface")]
    pub origin: PatchOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Terminal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    pub patch_sha256: String,
    pub files: Vec<PatchFileEdit>,
    #[serde(default)]
    pub confirmed_sensitive: bool,
}

/// Outcome status of a Patch Approval Card execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchApplyStatus {
    Applied,
    Stale,
    HashMismatch,
    FuzzRejected,
    ConfirmationRequired,
    AlreadyConsumed,
    BareSshReadOnly,
    ReadOnlyRejected,
    /// Hard rejection for structurally forbidden target paths (NTFS alternate
    /// data streams, 8.3 short-name aliases). Never overridable via secondary
    /// confirmation (#650).
    Invalid,
    Error,
}

impl PatchApplyStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Stale => "stale",
            Self::HashMismatch => "hash_mismatch",
            Self::FuzzRejected => "fuzz_rejected",
            Self::ConfirmationRequired => "confirmation_required",
            Self::AlreadyConsumed => "already_consumed",
            Self::BareSshReadOnly => "bare_ssh_read_only",
            Self::ReadOnlyRejected => "read_only_rejected",
            Self::Invalid => "invalid",
            Self::Error => "error",
        }
    }
}

/// Reason a target path requires explicit secondary user confirmation (ADR-0012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveReason {
    OutsideWorkspace,
    CrossHost,
    GitInternal,
    SubmoduleConfig,
    VscodeTasks,
    SymlinkTraversal,
}

/// Per-path warning returned when `status == PatchApplyStatus::ConfirmationRequired`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitivePathWarning {
    pub path: String,
    pub reason: SensitiveReason,
}

/// Per-file fingerprint summary returned by `patch.apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchFileResult {
    pub path: String,
    pub previous_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_fingerprint: Option<String>,
}

/// Structured result of `patch.apply` returned over `CONTROL` and mirrored via
/// runtime-signed trusted `lyrel.patch_result` TSP event to the terminal process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchApplyResult {
    pub status: PatchApplyStatus,
    pub op_id: Uuid,
    pub surface_id: String,
    pub node_id: String,
    pub patch_sha256: String,
    #[serde(default)]
    pub idempotent_replay: bool,
    #[serde(default)]
    pub files: Vec<PatchFileResult>,
    #[serde(default)]
    pub sensitive_reasons: Vec<SensitivePathWarning>,
    pub message: String,
    #[serde(default)]
    pub trusted_event_delivered: bool,
}

/// Computes lowercase hex SHA-256 of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Normalizes a `patch_sha256` string to canonical `"sha256:<64-lowercase-hex>"`.
pub fn normalize_patch_sha256(input: &str) -> String {
    let trimmed = input.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    format!("sha256:{hex}")
}

fn normalize_lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Computes the canonical normalized `patch_sha256` (`"sha256:<hex>"`) over a slice of file edits.
///
/// Line endings (`\r\n` -> `\n`) and path separators (`\` -> `/`) are normalized so Windows,
/// macOS, and Linux clients agree on the exact digest.
pub fn compute_patch_sha256(files: &[PatchFileEdit]) -> String {
    let mut hasher = Sha256::new();
    for file in files {
        let norm_path = file.path.replace('\\', "/");
        hasher.update(b"file\0");
        hasher.update(norm_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(file.baseline.as_fingerprint().as_bytes());
        hasher.update(b"\0");
        match &file.edit {
            PatchEdit::UnifiedDiff { diff } => {
                hasher.update(b"unified_diff\0");
                hasher.update(normalize_lf(diff).as_bytes());
            }
            PatchEdit::ExactRanges { ranges } => {
                hasher.update(b"exact_ranges\0");
                for range in ranges {
                    hasher.update(range.start_byte.to_le_bytes());
                    hasher.update(range.end_byte.to_le_bytes());
                    hasher.update(normalize_lf(&range.expected_text).as_bytes());
                    hasher.update(b"\0");
                    hasher.update(normalize_lf(&range.replacement).as_bytes());
                    hasher.update(b"\0");
                }
            }
            PatchEdit::CreateFile { content } => {
                hasher.update(b"create_file\0");
                hasher.update(normalize_lf(content).as_bytes());
            }
        }
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("sha256:{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_fingerprint_formats_and_parses_sha256_and_absent() {
        let b = PatchBaseline::of_bytes(Some(b"hello\n"));
        let fp = b.as_fingerprint();
        assert!(fp.starts_with("sha256:"));
        assert_eq!(fp.len(), "sha256:".len() + 64);
        assert_eq!(PatchBaseline::parse(&fp), Some(b));

        let absent = PatchBaseline::of_bytes(None);
        assert_eq!(absent, PatchBaseline::Absent);
        assert_eq!(absent.as_fingerprint(), "absent");
        assert_eq!(PatchBaseline::parse("absent"), Some(PatchBaseline::Absent));
        assert_eq!(PatchBaseline::parse("sha256:short"), None);
    }

    #[test]
    fn compute_patch_sha256_normalizes_crlf_and_separators() {
        let a = vec![PatchFileEdit {
            path: "src\\lib.rs".into(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::UnifiedDiff {
                diff: "@@ -0,0 +1,1 @@\r\n+fn main() {}\r\n".into(),
            },
        }];
        let b = vec![PatchFileEdit {
            path: "src/lib.rs".into(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::UnifiedDiff {
                diff: "@@ -0,0 +1,1 @@\n+fn main() {}\n".into(),
            },
        }];
        assert_eq!(compute_patch_sha256(&a), compute_patch_sha256(&b));
        assert!(compute_patch_sha256(&a).starts_with("sha256:"));
    }
}

//! Real-time binary `diff` subscription subsystem (`0x40`–`0x42`, `256 KiB` batching,
//! Rust UTF-16 syntax highlighting, `compare`-key aggregation, and `RecordCache`).
//!
//! Integrates with:
//! - [`crate::file_observer::FileObserverService`] for debounced worktree recomputation.
//! - [`crate::owned_subscriptions::SessionDelivery`] so every subscription is automatically
//!   cleaned up on disconnect, revocation, or explicit unsubscribe.
//! - [`lyrel_protocol::binary::diff`] for strict Paseo `v0.22.4` binary framing where all
//!   highlight run lengths are measured in **UTF-16 code units**.

mod compare_spec;
mod git_diff_runner;
mod subscription_service;
mod syntax_highlighter;

use std::path::Path;
use std::time::Duration;

use lyrel_protocol::limits::DIFF_BATCH_BYTES;

pub use self::compare_spec::CompareSpec;
pub use self::git_diff_runner::{
    CachedFileRecord, ComputedDiffRevision, compute_diff_revision, parse_unified_diff_hunks,
};
pub use self::subscription_service::{DiffService, DiffServiceStats, encode_revision_frames};
pub use self::syntax_highlighter::highlight_line_utf16;

/// Default per-file body ceiling (`512 KiB`) before omitting the file body.
pub const DEFAULT_MAX_SINGLE_FILE_BODY_BYTES: usize = 512 * 1024;
/// Default aggregate body ceiling (`4 MiB`) before marking `diffTooLarge = true`.
pub const DEFAULT_MAX_TOTAL_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Default debounce window for file-observer-triggered diff recomputation.
pub const DEFAULT_RECOMPUTE_DEBOUNCE: Duration = Duration::from_millis(60);
/// Default cap for untracked file reading during working-tree diffs (`256 KiB`).
pub(super) const MAX_UNTRACKED_FILE_READ_BYTES: usize = 256 * 1024;

/// Configuration knobs for [`DiffService`].
#[derive(Debug, Clone)]
pub struct DiffServiceConfig {
    /// Target encoded size limit for each `0x41 Bodies` frame (`DIFF_BATCH_BYTES = 256 KiB`).
    pub batch_bytes: usize,
    /// Single-file encoded body limit; exceeding files are marked `omitted`.
    pub max_single_file_body_bytes: usize,
    /// Total encoded body limit across a revision; exceeding sets `diff_too_large = true`.
    pub max_total_body_bytes: usize,
    /// Debounce duration between watcher event bursts and recompute.
    pub recompute_debounce: Duration,
}

impl Default for DiffServiceConfig {
    fn default() -> Self {
        Self {
            batch_bytes: DIFF_BATCH_BYTES,
            max_single_file_body_bytes: DEFAULT_MAX_SINGLE_FILE_BODY_BYTES,
            max_total_body_bytes: DEFAULT_MAX_TOTAL_BODY_BYTES,
            recompute_debounce: DEFAULT_RECOMPUTE_DEBOUNCE,
        }
    }
}

/// Strips Windows `\\?\` / `\\.\` / `\\?\UNC\` verbatim prefixes and converts `\` to `/`.
pub fn strip_windows_verbatim_prefix(raw: &str) -> String {
    let slashed = raw.trim().replace('\\', "/");
    if let Some(rest) = slashed.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/unc/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/") {
        rest.to_owned()
    } else if let Some(rest) = slashed.strip_prefix("//./") {
        rest.to_owned()
    } else {
        slashed
    }
}

/// Normalizes a working directory path into a deterministic key (stripping `\\?\` and
/// normalizing `\` -> `/`).
pub fn normalize_diff_cwd_key(cwd: &Path) -> String {
    let resolved = crate::file_guard::resolve_best_effort(cwd);
    let mut s = strip_windows_verbatim_prefix(&resolved.to_string_lossy());
    while s.len() > 1 && s.ends_with('/') {
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            s.replace_range(0..1, &s[0..1].to_ascii_lowercase());
        }
        s
    }
}

/// Normalizes a repo-relative path to POSIX `/` separators, stripping `\\?\`, `./`, and leading `/`.
pub fn normalize_diff_rel_path(raw: &str) -> String {
    let stripped = strip_windows_verbatim_prefix(raw);
    let mut s = stripped.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s.to_owned()
}

/// Resolves the lowercase syntax extension from a path after normalizing Windows `\` and `\\?\`.
pub fn syntax_extension_for_path(path: &str) -> String {
    let norm = normalize_diff_rel_path(path);
    let basename = norm.rsplit('/').next().unwrap_or(&norm);
    match basename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use lyrel_protocol::binary::diff::{
        DiffBody, DiffChange, DiffContentKind, DiffEntry, DiffFrame, DiffHighlightStyle,
        decode_diff_frame,
    };

    use super::*;

    #[test]
    fn windows_verbatim_and_backslash_paths_normalize_before_lookup() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\dev\repo\"),
            "C:/Users/dev/repo/"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\repo"),
            "//server/share/repo"
        );
        assert_eq!(
            normalize_diff_rel_path(r".\src\components\App.tsx"),
            "src/components/App.tsx"
        );
        assert_eq!(normalize_diff_rel_path(r"\\?\src\lib.rs"), "src/lib.rs");

        assert_eq!(syntax_extension_for_path(r"C:\repo.v1\src\App.TSX"), "tsx");
        assert_eq!(
            syntax_extension_for_path(r"\\?\C:\repo.v1\packages.v2\README"),
            ""
        );
        assert_eq!(
            syntax_extension_for_path(r"crates\lyrel-daemon\src\diff_service.rs"),
            "rs"
        );
    }

    #[test]
    fn windows_diff_paths_receive_full_utf16_syntax_highlighting_and_binary_frames() {
        let patch = concat!(
            "@@ -1,2 +1,3 @@\n",
            " const base = 1;\n",
            "-const msg = \"old\";\n",
            "+const msg = \"🚀 你好\"; // ts comment\n",
            "+export { msg };\n",
        );
        let hunks = parse_unified_diff_hunks(patch, r"\\?\src\components\App.tsx", true);
        assert_eq!(hunks.len(), 1);
        let hunk = &hunks[0];
        assert_eq!(hunk.lines.len(), 5);

        for line in &hunk.lines {
            let runs = line.runs.as_ref().expect("highlight runs present");
            let total_utf16: u64 = runs.iter().map(|r| r.length).sum();
            assert_eq!(total_utf16, line.content.encode_utf16().count() as u64);
            assert!(runs.iter().all(|r| r.length >= 1));
        }

        let added_line = &hunk.lines[3];
        let added_runs = added_line.runs.as_ref().expect("added line runs");
        assert!(
            added_runs
                .iter()
                .any(|r| r.style == DiffHighlightStyle::Keyword)
        );
        assert!(
            added_runs
                .iter()
                .any(|r| r.style == DiffHighlightStyle::String)
        );
        assert!(
            added_runs
                .iter()
                .any(|r| r.style == DiffHighlightStyle::Comment)
        );

        // Verify 0x40..=0x42 binary framing preserves UTF-16 runs cleanly.
        let mut bodies = BTreeMap::new();
        bodies.insert(
            "src/components/App.tsx".to_owned(),
            DiffBody {
                path: "src/components/App.tsx".to_owned(),
                hunks: hunks.clone(),
            },
        );
        let computed = ComputedDiffRevision {
            revision: 1,
            base_sha: "aaa".to_owned(),
            head_sha: "WORKTREE".to_owned(),
            merge_base_sha: String::new(),
            entries: vec![DiffEntry {
                path: "src/components/App.tsx".to_owned(),
                old_path: None,
                change: DiffChange::Modified,
                content: DiffContentKind::Text,
                additions: 2,
                deletions: 1,
                body: true,
            }],
            bodies,
            omitted: Vec::new(),
            diff_too_large: false,
            changed_paths: BTreeSet::from(["src/components/App.tsx".to_owned()]),
            error: None,
            digest: "d1".to_owned(),
            cache_hits: 0,
            cache_misses: 1,
        };
        let frames = encode_revision_frames(1, 0, &computed, &DiffServiceConfig::default());
        assert_eq!(frames.len(), 3);
        assert!(matches!(
            decode_diff_frame(&frames[0]).unwrap(),
            DiffFrame::Begin(_)
        ));
        assert!(matches!(
            decode_diff_frame(&frames[1]).unwrap(),
            DiffFrame::Bodies(_)
        ));
        assert!(matches!(
            decode_diff_frame(&frames[2]).unwrap(),
            DiffFrame::End(_)
        ));
    }
}

//! Git diff execution, untracked file synthesis, unified hunk parsing, and per-file record caching.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lyrel_protocol::binary::diff::{
    DiffBodies, DiffBody, DiffChange, DiffContentKind, DiffEntry, DiffError, DiffErrorCode,
    DiffFrame, DiffLineKind, DiffStreamHunk, DiffStreamLine, encode_diff_frame,
};
use sha2::{Digest, Sha256};

use crate::checkout_ops::empty_tree_sha;
use crate::file_guard::{DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard};
use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, head_commit, run_git};

use super::syntax_highlighter::highlight_line_utf16;
use super::{
    CompareSpec, DiffServiceConfig, MAX_UNTRACKED_FILE_READ_BYTES, normalize_diff_rel_path,
    syntax_extension_for_path,
};

/// Cached per-file record stored in each compare group.
#[derive(Debug, Clone)]
pub struct CachedFileRecord {
    /// Content hash identifying metadata + raw unified diff + highlight setting.
    pub identity: String,
    /// Metadata entry for `0x40 Begin`.
    pub entry: DiffEntry,
    /// Parsed & syntax-highlighted body (`None` for binary or omitted files).
    pub body: Option<DiffBody>,
    /// Encoded wire byte size contribution of `body`.
    pub bytes: usize,
}

/// Complete computed revision snapshot for one [`CompareSpec`].
#[derive(Debug, Clone)]
pub struct ComputedDiffRevision {
    /// Monotonically increasing revision number.
    pub revision: u64,
    /// Resolved base SHA (empty string when absent).
    pub base_sha: String,
    /// Resolved head SHA (empty string when absent).
    pub head_sha: String,
    /// Resolved merge-base SHA (empty string when absent).
    pub merge_base_sha: String,
    /// Ordered metadata entries.
    pub entries: Vec<DiffEntry>,
    /// Bodies retained (excluding binary & omitted files).
    pub bodies: BTreeMap<String, DiffBody>,
    /// Paths omitted from body streaming due to size limits.
    pub omitted: Vec<String>,
    /// Whether aggregate diff exceeded `max_total_body_bytes`.
    pub diff_too_large: bool,
    /// Paths whose `identity` changed relative to the prior revision.
    pub changed_paths: BTreeSet<String>,
    /// Optional structured error.
    pub error: Option<DiffError>,
    /// Combined digest used to detect no-op recomputes.
    pub digest: String,
    /// Number of file records reused directly from `RecordCache`.
    pub cache_hits: usize,
    /// Number of file records freshly parsed/highlighted.
    pub cache_misses: usize,
}

/// Computes a full [`ComputedDiffRevision`], updating `record_cache` in place and tracking
/// `cache_hits` / `cache_misses` / `changed_paths`.
pub fn compute_diff_revision(
    spec: &CompareSpec,
    revision: u64,
    record_cache: &mut BTreeMap<String, CachedFileRecord>,
    config: &DiffServiceConfig,
    file_guard: &DaemonStateGuard,
) -> ComputedDiffRevision {
    let cwd = &spec.cwd;
    if file_guard.is_path_refused(cwd, false) {
        return error_revision(
            revision,
            DiffErrorCode::InvalidCompare,
            DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
        );
    }

    // Confirm cwd is inside a git repo.
    let top_out = run_git(
        ["rev-parse", "--show-toplevel"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    if !top_out.as_ref().is_ok_and(|o| o.success()) {
        return error_revision(
            revision,
            DiffErrorCode::NotGitRepo,
            format!("not a git repository: {}", cwd.display()),
        );
    }

    let head_sha_opt = head_commit(cwd).ok().flatten();
    let empty_tree = empty_tree_sha(cwd).unwrap_or_default();

    let (base_sha, head_sha, merge_base_sha, mut raw_files) = match spec.mode.as_str() {
        "working_tree" => {
            let base = head_sha_opt.clone().unwrap_or_else(|| empty_tree.clone());
            let mut files =
                collect_git_diff_files(cwd, &base, None, false, spec.ignore_whitespace, file_guard);
            append_untracked_files(cwd, &mut files, file_guard);
            (base, "WORKTREE".to_owned(), String::new(), files)
        }
        "staged" => {
            let base = head_sha_opt.clone().unwrap_or_else(|| empty_tree.clone());
            let files =
                collect_git_diff_files(cwd, &base, None, true, spec.ignore_whitespace, file_guard);
            (base, "INDEX".to_owned(), String::new(), files)
        }
        "unstaged" => {
            let files = collect_git_diff_files(
                cwd,
                "INDEX",
                None,
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (
                "INDEX".to_owned(),
                "WORKTREE".to_owned(),
                String::new(),
                files,
            )
        }
        "working_tree_vs_ref" => {
            let Some(base_sha) = resolve_ref_sha(cwd, &spec.base) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("ref not found: {}", spec.base),
                );
            };
            let mut files = collect_git_diff_files(
                cwd,
                &base_sha,
                None,
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            append_untracked_files(cwd, &mut files, file_guard);
            (base_sha, "WORKTREE".to_owned(), String::new(), files)
        }
        "commit" => {
            let rev_out = run_git(
                [
                    "rev-list",
                    "--parents",
                    "--max-count=1",
                    "--end-of-options",
                    &spec.head,
                ],
                GitRunOptions {
                    cwd: Some(cwd),
                    config_overrides: SAFE_INSPECT_CONFIG,
                    ..Default::default()
                },
            );
            let Ok(out) = rev_out else {
                return error_revision(
                    revision,
                    DiffErrorCode::Unknown,
                    "failed to run git rev-list".to_owned(),
                );
            };
            if !out.success() {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("commit not found: {}", spec.head),
                );
            }
            let text = out.stdout_lossy();
            let mut tokens = text.split_whitespace();
            let Some(resolved_head) = tokens.next().map(ToOwned::to_owned) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    "commit not found".to_owned(),
                );
            };
            let base_sha = tokens
                .next()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| empty_tree.clone());
            let files = collect_git_diff_files(
                cwd,
                &base_sha,
                Some(&resolved_head),
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (base_sha, resolved_head, String::new(), files)
        }
        _ => {
            let Some(base_sha) = resolve_ref_sha(cwd, &spec.base) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("base ref not found: {}", spec.base),
                );
            };
            let Some(head_sha) = resolve_ref_sha(cwd, &spec.head) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("head ref not found: {}", spec.head),
                );
            };
            let (effective_base, merge_base_sha) = if let Some(ref mb_opt) = spec.merge_base {
                if mb_opt == "auto" {
                    let mb = compute_merge_base(cwd, &base_sha, &head_sha).unwrap_or_default();
                    if mb.is_empty() {
                        (base_sha.clone(), String::new())
                    } else {
                        (mb.clone(), mb)
                    }
                } else if let Some(mb) = resolve_ref_sha(cwd, mb_opt) {
                    (mb.clone(), mb)
                } else {
                    (base_sha.clone(), String::new())
                }
            } else {
                (base_sha.clone(), String::new())
            };
            let files = collect_git_diff_files(
                cwd,
                &effective_base,
                Some(&head_sha),
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (base_sha, head_sha, merge_base_sha, files)
        }
    };

    raw_files.sort_by(|a, b| a.path.cmp(&b.path));

    let mut entries = Vec::with_capacity(raw_files.len());
    let mut bodies = BTreeMap::new();
    let mut omitted = Vec::new();
    let mut changed_paths = BTreeSet::new();
    let mut next_cache: BTreeMap<String, CachedFileRecord> = BTreeMap::new();
    let mut total_body_bytes: usize = 0;
    let mut diff_too_large = false;
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    let mut digest_hasher = Sha256::new();

    digest_hasher.update(base_sha.as_bytes());
    digest_hasher.update(b"\0");
    digest_hasher.update(head_sha.as_bytes());
    digest_hasher.update(b"\0");
    digest_hasher.update(merge_base_sha.as_bytes());
    digest_hasher.update(b"\0");

    for rf in raw_files {
        let identity = compute_file_identity(&rf, spec.highlight);
        digest_hasher.update(rf.path.as_bytes());
        digest_hasher.update(b"=");
        digest_hasher.update(identity.as_bytes());
        digest_hasher.update(b"\n");

        let cached_opt = record_cache
            .get(&rf.path)
            .filter(|c| c.identity == identity);
        let mut record = if let Some(hit) = cached_opt {
            cache_hits += 1;
            hit.clone()
        } else {
            cache_misses += 1;
            changed_paths.insert(rf.path.clone());
            if rf.is_binary {
                CachedFileRecord {
                    identity,
                    entry: DiffEntry {
                        path: rf.path.clone(),
                        old_path: rf.old_path.clone(),
                        change: rf.change,
                        content: DiffContentKind::Binary,
                        additions: 0,
                        deletions: 0,
                        body: false,
                    },
                    body: None,
                    bytes: 0,
                }
            } else {
                let hunks = parse_unified_diff_hunks(&rf.patch, &rf.path, spec.highlight);
                let mut additions = 0u64;
                let mut deletions = 0u64;
                for h in &hunks {
                    for l in &h.lines {
                        match l.kind {
                            DiffLineKind::Add => additions += 1,
                            DiffLineKind::Remove => deletions += 1,
                            _ => {}
                        }
                    }
                }
                let body = DiffBody {
                    path: rf.path.clone(),
                    hunks,
                };
                let est_bytes = estimate_body_bytes(&body);
                CachedFileRecord {
                    identity,
                    entry: DiffEntry {
                        path: rf.path.clone(),
                        old_path: rf.old_path.clone(),
                        change: rf.change,
                        content: DiffContentKind::Text,
                        additions,
                        deletions,
                        body: true,
                    },
                    body: Some(body),
                    bytes: est_bytes,
                }
            }
        };

        if record.entry.content == DiffContentKind::Binary {
            record.entry.body = false;
        } else if record.bytes > config.max_single_file_body_bytes {
            record.entry.body = false;
            omitted.push(rf.path.clone());
        } else if total_body_bytes.saturating_add(record.bytes) > config.max_total_body_bytes {
            record.entry.body = false;
            omitted.push(rf.path.clone());
            diff_too_large = true;
        } else {
            total_body_bytes = total_body_bytes.saturating_add(record.bytes);
            if let Some(ref b) = record.body {
                bodies.insert(rf.path.clone(), b.clone());
            }
        }

        entries.push(record.entry.clone());
        next_cache.insert(rf.path, record);
    }

    // Track deleted paths removed since the prior revision.
    for old_path in record_cache.keys() {
        if !next_cache.contains_key(old_path) {
            changed_paths.insert(old_path.clone());
        }
    }

    *record_cache = next_cache;
    let digest = format!("{:x}", digest_hasher.finalize());

    ComputedDiffRevision {
        revision,
        base_sha,
        head_sha,
        merge_base_sha,
        entries,
        bodies,
        omitted,
        diff_too_large,
        changed_paths,
        error: None,
        digest,
        cache_hits,
        cache_misses,
    }
}

fn error_revision(revision: u64, code: DiffErrorCode, message: String) -> ComputedDiffRevision {
    ComputedDiffRevision {
        revision,
        base_sha: String::new(),
        head_sha: String::new(),
        merge_base_sha: String::new(),
        entries: Vec::new(),
        bodies: BTreeMap::new(),
        omitted: Vec::new(),
        diff_too_large: false,
        changed_paths: BTreeSet::new(),
        error: Some(DiffError {
            code,
            message: message.clone(),
        }),
        digest: format!("error:{code:?}:{message}"),
        cache_hits: 0,
        cache_misses: 0,
    }
}

fn compute_file_identity(rf: &RawFileDiff, highlight: bool) -> String {
    let mut h = Sha256::new();
    h.update(rf.path.as_bytes());
    h.update(b"\0");
    h.update(rf.old_path.as_deref().unwrap_or("").as_bytes());
    h.update(b"\0");
    h.update([rf.change as u8, u8::from(rf.is_binary), u8::from(highlight)]);
    h.update(b"\0");
    h.update(rf.patch.as_bytes());
    format!("{:x}", h.finalize())
}

fn estimate_body_bytes(body: &DiffBody) -> usize {
    encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
        slot: 0,
        revision: 1,
        files: vec![body.clone()],
    }))
    .map(|b| b.len())
    .unwrap_or_else(|_| body.path.len() + 64)
}

fn resolve_ref_sha(cwd: &Path, rev: &str) -> Option<String> {
    let out = run_git(
        ["rev-parse", "--verify", "--end-of-options", rev],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() { None } else { Some(sha) }
}

fn compute_merge_base(cwd: &Path, base: &str, head: &str) -> Option<String> {
    let out = run_git(
        ["merge-base", base, head],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() { None } else { Some(sha) }
}

struct RawFileDiff {
    path: String,
    old_path: Option<String>,
    change: DiffChange,
    is_binary: bool,
    patch: String,
}

fn collect_git_diff_files(
    cwd: &Path,
    base: &str,
    head: Option<&str>,
    cached: bool,
    ignore_whitespace: bool,
    file_guard: &DaemonStateGuard,
) -> Vec<RawFileDiff> {
    let mut name_args = vec![
        "diff".to_owned(),
        "--name-status".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        "--no-textconv".to_owned(),
    ];
    if cached {
        name_args.push("--cached".to_owned());
    }
    if ignore_whitespace {
        name_args.push("-w".to_owned());
    }
    if base != "INDEX" {
        name_args.push(base.to_owned());
    }
    if let Some(h) = head {
        name_args.push(h.to_owned());
    }

    let Ok(ns_out) = run_git(
        &name_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    if !ns_out.success() {
        return Vec::new();
    }

    let mut numstat_args = vec![
        "diff".to_owned(),
        "--numstat".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        "--no-textconv".to_owned(),
    ];
    if cached {
        numstat_args.push("--cached".to_owned());
    }
    if ignore_whitespace {
        numstat_args.push("-w".to_owned());
    }
    if base != "INDEX" {
        numstat_args.push(base.to_owned());
    }
    if let Some(h) = head {
        numstat_args.push(h.to_owned());
    }

    let binary_paths = run_git(
        &numstat_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| parse_binary_paths_numstat_z(&o.stdout))
    .unwrap_or_default();

    let mut out = Vec::new();
    let mut parts = ns_out.stdout.split(|b| *b == 0);
    while let Some(status_raw) = parts.next() {
        if status_raw.is_empty() {
            continue;
        }
        let status = String::from_utf8_lossy(status_raw);
        let first_path = match parts.next() {
            Some(p) if !p.is_empty() => normalize_diff_rel_path(&String::from_utf8_lossy(p)),
            _ => continue,
        };
        let (change, path, old_path) = if status.starts_with('R') {
            let new_path = match parts.next() {
                Some(p) if !p.is_empty() => normalize_diff_rel_path(&String::from_utf8_lossy(p)),
                _ => first_path.clone(),
            };
            (DiffChange::Renamed, new_path, Some(first_path))
        } else if status.starts_with('A') {
            (DiffChange::Added, first_path, None)
        } else if status.starts_with('D') {
            (DiffChange::Deleted, first_path, None)
        } else {
            (DiffChange::Modified, first_path, None)
        };

        if file_guard.is_refused(cwd, Some(&path), false) {
            continue;
        }

        let is_binary = binary_paths.contains(&path);
        let patch = if is_binary {
            String::new()
        } else {
            let mut p_args = vec![
                "diff".to_owned(),
                "--no-ext-diff".to_owned(),
                "--no-color".to_owned(),
                "--no-textconv".to_owned(),
            ];
            if cached {
                p_args.push("--cached".to_owned());
            }
            if ignore_whitespace {
                p_args.push("-w".to_owned());
            }
            if base != "INDEX" {
                p_args.push(base.to_owned());
            }
            if let Some(h) = head {
                p_args.push(h.to_owned());
            }
            p_args.push("--".to_owned());
            if let Some(ref old_p) = old_path {
                p_args.push(old_p.clone());
            }
            p_args.push(path.clone());

            run_git(
                &p_args,
                GitRunOptions {
                    cwd: Some(cwd),
                    config_overrides: SAFE_INSPECT_CONFIG,
                    ..Default::default()
                },
            )
            .ok()
            .filter(|o| o.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
        };

        out.push(RawFileDiff {
            path,
            old_path,
            change,
            is_binary,
            patch,
        });
    }
    out
}

fn parse_binary_paths_numstat_z(bytes: &[u8]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        let mut cols = line.splitn(3, '\t');
        let Some(add_s) = cols.next() else { continue };
        let Some(del_s) = cols.next() else { continue };
        let Some(path_part) = cols.next() else {
            continue;
        };
        let is_binary = add_s == "-" || del_s == "-";
        let path = if path_part.is_empty() {
            let _old = parts.next();
            parts
                .next()
                .map(|p| normalize_diff_rel_path(&String::from_utf8_lossy(p)))
                .unwrap_or_default()
        } else {
            normalize_diff_rel_path(path_part)
        };
        if is_binary && !path.is_empty() {
            set.insert(path);
        }
    }
    set
}

fn append_untracked_files(cwd: &Path, out: &mut Vec<RawFileDiff>, file_guard: &DaemonStateGuard) {
    let existing: BTreeSet<String> = out.iter().map(|r| r.path.clone()).collect();
    let Ok(ls_out) = run_git(
        ["ls-files", "--others", "--exclude-standard", "-z"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return;
    };
    if !ls_out.success() {
        return;
    }
    for raw in ls_out.stdout.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rel = normalize_diff_rel_path(&String::from_utf8_lossy(raw));
        if rel.is_empty()
            || existing.contains(&rel)
            || file_guard.is_refused(cwd, Some(&rel), false)
        {
            continue;
        }
        let full = cwd.join(&rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(file_bytes) = read_file_bounded(&full, MAX_UNTRACKED_FILE_READ_BYTES) else {
            continue;
        };
        if file_bytes.contains(&0) {
            out.push(RawFileDiff {
                path: rel,
                old_path: None,
                change: DiffChange::Added,
                is_binary: true,
                patch: String::new(),
            });
            continue;
        }
        let text = String::from_utf8_lossy(&file_bytes);
        let lines: Vec<&str> = text.lines().collect();
        let line_count = lines.len();
        let mut patch = format!("@@ -0,0 +1,{line_count} @@\n");
        for l in lines {
            patch.push('+');
            patch.push_str(l);
            patch.push('\n');
        }
        out.push(RawFileDiff {
            path: rel,
            old_path: None,
            change: DiffChange::Added,
            is_binary: false,
            patch,
        });
    }
}

fn read_file_bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.take(limit as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Parses unified diff text into structured [`DiffStreamHunk`]s with optional UTF-16 syntax runs.
pub fn parse_unified_diff_hunks(patch: &str, path: &str, highlight: bool) -> Vec<DiffStreamHunk> {
    let ext = syntax_extension_for_path(path);
    let mut hunks: Vec<DiffStreamHunk> = Vec::new();
    let mut current: Option<DiffStreamHunk> = None;

    for raw_line in patch.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(hunk_hdr) = parse_hunk_header(line) {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            let header_runs = highlight.then(|| highlight_line_utf16(line, &ext));
            current = Some(DiffStreamHunk {
                old_start: hunk_hdr.0,
                old_count: hunk_hdr.1,
                new_start: hunk_hdr.2,
                new_count: hunk_hdr.3,
                lines: vec![DiffStreamLine {
                    kind: DiffLineKind::Header,
                    content: line.to_owned(),
                    runs: header_runs,
                }],
            });
            continue;
        }
        let Some(ref mut hunk) = current else {
            continue;
        };
        if line.starts_with("\\ No newline at end of file") {
            continue;
        }
        let (kind, content) = if let Some(rest) = line.strip_prefix('+') {
            (DiffLineKind::Add, rest)
        } else if let Some(rest) = line.strip_prefix('-') {
            (DiffLineKind::Remove, rest)
        } else if let Some(rest) = line.strip_prefix(' ') {
            (DiffLineKind::Context, rest)
        } else {
            continue;
        };
        let runs = highlight.then(|| highlight_line_utf16(content, &ext));
        hunk.lines.push(DiffStreamLine {
            kind,
            content: content.to_owned(),
            runs,
        });
    }
    if let Some(h) = current {
        hunks.push(h);
    }
    hunks
}

fn parse_hunk_header(line: &str) -> Option<(u64, u64, u64, u64)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old_s, new_s) = ranges.split_once(" +")?;
    let (old_start, old_count) = parse_range_pair(old_s)?;
    let (new_start, new_count) = parse_range_pair(new_s)?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range_pair(s: &str) -> Option<(u64, u64)> {
    if let Some((a, b)) = s.split_once(',') {
        Some((a.parse().ok()?, b.parse().ok()?))
    } else {
        Some((s.parse().ok()?, 1))
    }
}

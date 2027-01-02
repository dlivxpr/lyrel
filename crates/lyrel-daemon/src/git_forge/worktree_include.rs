//! Built-in pure-Rust `.worktreeinclude` copy hook (ADR-0004).
//!
//! Copies gitignored, untracked local files (e.g. `.env`, local caches) from a repository root
//! into a newly created managed worktree without Node.js, while defending against:
//! - untrusted repositories (`worktree.untrusted`)
//! - pathspec magic injection (`./` prefix on `check-ignore --stdin -z`)
//! - tracked file overwrites (confirmed untracked via `ls-files -z`)
//! - symlink escapes on both source and target parent directories / leaf files (and Windows junctions)
//!
//! Prefers copy-on-write cloning (macOS `clonefile`, Linux `FICLONE`) with automatic fallback to
//! regular file copying.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, is_worktree_untrusted, run_git};

/// Name of the worktree include manifest file.
pub const WORKTREE_INCLUDE_FILENAME: &str = ".worktreeinclude";

/// Maximum accepted `.worktreeinclude` manifest size (`256 KiB`).
pub const MAX_WORKTREE_INCLUDE_BYTES: usize = 256 * 1024;

/// Maximum number of candidate files processed in one hook run.
pub const MAX_INCLUDE_CANDIDATES: usize = 5_000;

/// Copy mechanism used for a single `.worktreeinclude` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncludeCopyMethod {
    /// Copy-on-write clone (`clonefile` on macOS, `FICLONE` on Linux).
    Cow,
    /// Standard byte-by-byte file copy fallback.
    Regular,
}

/// Record of one successfully copied file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedIncludeFile {
    /// POSIX-style relative path within the repository/worktree.
    pub relative_path: String,
    /// Copy method used (`cow` or `regular`).
    pub method: IncludeCopyMethod,
    /// File byte size.
    pub size: u64,
}

/// Record of one rejected (unsafe) `.worktreeinclude` candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedIncludeFile {
    /// Relative path (or pattern) rejected.
    pub relative_path: String,
    /// Stable machine-readable rejection reason.
    pub reason: String,
}

/// Summary report returned by [`apply_worktree_include`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeIncludeReport {
    /// `true` when skipped because the repository is marked `worktree.untrusted`.
    pub skipped_untrusted: bool,
    /// `true` when `.worktreeinclude` was absent.
    pub manifest_missing: bool,
    /// Files copied into the target worktree.
    pub copied: Vec<CopiedIncludeFile>,
    /// Files skipped benignly (already existed, not ignored, tracked, etc.).
    pub skipped: Vec<String>,
    /// Files rejected for security reasons (symlinks, traversal, invalid path).
    pub rejected: Vec<RejectedIncludeFile>,
}

/// Errors returned when `.worktreeinclude` execution fails fatally.
#[derive(Debug, Error)]
pub enum WorktreeIncludeError {
    /// I/O error reading manifest or creating target directories.
    #[error("worktreeinclude I/O error: {0}")]
    Io(#[from] io::Error),
    /// Git ignore/tracked validation failed unexpectedly.
    #[error("worktreeinclude git check failed: {0}")]
    Git(String),
}

/// Copies eligible `.worktreeinclude` files from `source_root` to `target_root`.
///
/// Always skips silently if `is_untrusted` is `true` or `git config worktree.untrusted` is truthy.
pub fn apply_worktree_include(
    source_root: &Path,
    target_root: &Path,
    is_untrusted: bool,
) -> Result<WorktreeIncludeReport, WorktreeIncludeError> {
    let source_root_clean = crate::worktrees::strip_verbatim_prefix(source_root);
    let target_root_clean = crate::worktrees::strip_verbatim_prefix(target_root);
    let source_root = source_root_clean.as_path();
    let target_root = target_root_clean.as_path();
    let mut report = WorktreeIncludeReport::default();

    if is_untrusted || is_worktree_untrusted(source_root) {
        report.skipped_untrusted = true;
        return Ok(report);
    }

    let manifest_path = source_root.join(WORKTREE_INCLUDE_FILENAME);
    let manifest_meta = match fs::symlink_metadata(&manifest_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            report.manifest_missing = true;
            return Ok(report);
        }
        Err(err) => return Err(WorktreeIncludeError::Io(err)),
    };

    if is_symlink_or_reparse(&manifest_meta) || !manifest_meta.is_file() {
        report.rejected.push(RejectedIncludeFile {
            relative_path: WORKTREE_INCLUDE_FILENAME.to_owned(),
            reason: "manifest_not_regular_file".to_owned(),
        });
        return Ok(report);
    }
    if manifest_meta.len() > MAX_WORKTREE_INCLUDE_BYTES as u64 {
        report.rejected.push(RejectedIncludeFile {
            relative_path: WORKTREE_INCLUDE_FILENAME.to_owned(),
            reason: "manifest_too_large".to_owned(),
        });
        return Ok(report);
    }

    let content = read_regular_bounded(&manifest_path, MAX_WORKTREE_INCLUDE_BYTES)?;
    let patterns = parse_patterns(&content);
    if patterns.is_empty() {
        return Ok(report);
    }

    // Walk source tree without following symlinks, collecting matching candidate files.
    let mut candidates = Vec::new();
    walk_source_candidates(
        source_root,
        source_root,
        &patterns,
        &mut candidates,
        &mut report.rejected,
    )?;
    if candidates.is_empty() {
        return Ok(report);
    }

    // Reject any path that fails structural validation or traverses a symlink/reparse point
    // on either source or target BEFORE invoking `git check-ignore` (Git itself errors with
    // exit 128 on pathspecs beyond a symbolic link).
    let mut safe_candidates = Vec::with_capacity(candidates.len());
    for rel in candidates {
        if !is_safe_relative_path(&rel) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: "unsafe_relative_path".to_owned(),
            });
            continue;
        }
        if let Err(reason) = validate_no_symlink_chain(source_root, &rel, true) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: reason.to_owned(),
            });
            continue;
        }
        if let Err(reason) = validate_no_symlink_chain(target_root, &rel, false) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: reason.to_owned(),
            });
            continue;
        }
        safe_candidates.push(rel);
    }
    if safe_candidates.is_empty() {
        return Ok(report);
    }

    // Confirm paths are gitignored on BOTH source and target using `./` prefix to defeat
    // Git pathspec magic injection (`:(top)`, `:!`, `:(glob)`, etc.).
    let source_ignored = git_check_ignored_batch(source_root, &safe_candidates)?;
    let target_ignored = git_check_ignored_batch(target_root, &safe_candidates)?;

    // Confirm paths are untracked on BOTH source and target.
    let source_tracked = git_tracked_files_set(source_root)?;
    let target_tracked = git_tracked_files_set(target_root)?;

    for rel in safe_candidates {
        if source_tracked.contains(&rel) || target_tracked.contains(&rel) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: "path_is_tracked".to_owned(),
            });
            continue;
        }
        if !source_ignored.contains(&rel) || !target_ignored.contains(&rel) {
            report.skipped.push(rel);
            continue;
        }

        // Verify no symlink/reparse point exists on ANY source ancestor or leaf.
        if let Err(reason) = validate_no_symlink_chain(source_root, &rel, true) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: reason.to_owned(),
            });
            continue;
        }

        // Strictly reject ANY symlink/reparse point on target parent directories or leaf!
        if let Err(reason) = validate_no_symlink_chain(target_root, &rel, false) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: reason.to_owned(),
            });
            continue;
        }

        let src_path = join_relative_posix(source_root, &rel);
        let dst_path = join_relative_posix(target_root, &rel);

        if let Ok(existing) = fs::symlink_metadata(&dst_path) {
            if is_symlink_or_reparse(&existing) {
                report.rejected.push(RejectedIncludeFile {
                    relative_path: rel,
                    reason: "target_leaf_symlink".to_owned(),
                });
            } else {
                report.skipped.push(rel);
            }
            continue;
        }

        // Create parent dirs step-by-step while checking no parent became a symlink.
        if let Err(reason) = ensure_safe_target_parents(target_root, &rel) {
            report.rejected.push(RejectedIncludeFile {
                relative_path: rel,
                reason: reason.to_owned(),
            });
            continue;
        }

        let src_meta = match fs::symlink_metadata(&src_path) {
            Ok(m) if !is_symlink_or_reparse(&m) && m.is_file() => m,
            Ok(_) => {
                report.rejected.push(RejectedIncludeFile {
                    relative_path: rel,
                    reason: "source_symlink".to_owned(),
                });
                continue;
            }
            Err(_) => {
                report.skipped.push(rel);
                continue;
            }
        };

        let size = src_meta.len();
        let method = match copy_file_cow_or_regular(&src_path, &dst_path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                report.skipped.push(rel);
                continue;
            }
            Err(err) => return Err(WorktreeIncludeError::Io(err)),
        };

        report.copied.push(CopiedIncludeFile {
            relative_path: rel,
            method,
            size,
        });
    }

    Ok(report)
}

#[derive(Debug, Clone)]
struct IncludePattern {
    negated: bool,
    anchored: bool,
    dir_only: bool,
    pattern: String,
}

fn parse_patterns(raw: &str) -> Vec<IncludePattern> {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line
            .trim_start_matches('\u{FEFF}')
            .trim_end_matches('\r')
            .trim()
            .replace('\\', "/");
        let trimmed = trimmed.as_str();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (negated, rest) = if let Some(r) = trimmed.strip_prefix('!') {
            (true, r)
        } else {
            (false, trimmed)
        };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        let dir_only = rest.ends_with('/');
        let rest = rest.trim_end_matches('/');
        let (anchored, pat) = if let Some(r) = rest.strip_prefix('/') {
            (true, r)
        } else if rest.contains('/') {
            (true, rest)
        } else {
            (false, rest)
        };
        if pat.is_empty() {
            continue;
        }
        out.push(IncludePattern {
            negated,
            anchored,
            dir_only,
            pattern: pat.to_owned(),
        });
    }
    out
}

fn matches_patterns(rel_path: &str, is_dir: bool, patterns: &[IncludePattern]) -> bool {
    let mut matched = false;
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    for pat in patterns {
        if pat.dir_only && !is_dir {
            // Also allow files residing inside a matched directory via ancestor check below.
            let mut ancestor_match = false;
            let mut cur = rel_path;
            while let Some((parent, _)) = cur.rsplit_once('/') {
                let p_name = parent.rsplit('/').next().unwrap_or(parent);
                let target = if pat.anchored { parent } else { p_name };
                if glob_match(&pat.pattern, target) {
                    ancestor_match = true;
                    break;
                }
                cur = parent;
            }
            if ancestor_match {
                matched = !pat.negated;
            }
            continue;
        }
        let hit = if pat.anchored {
            glob_match(&pat.pattern, rel_path)
        } else {
            glob_match(&pat.pattern, file_name) || glob_match(&pat.pattern, rel_path)
        };
        if hit {
            matched = !pat.negated;
        }
    }
    matched
}

/// Pure-Rust glob matcher supporting `*`, `**`, and `?` over POSIX `/` paths.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_inner(&p, &t)
}

fn glob_match_inner(pattern: &[char], text: &[char]) -> bool {
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    let mut star_crosses_slash = false;

    while ti < text.len() {
        if pi < pattern.len() && pattern[pi] == '*' {
            let is_double = pi + 1 < pattern.len() && pattern[pi + 1] == '*';
            if is_double {
                pi += 2;
                // Swallow optional `/` immediately following `**`.
                if pi < pattern.len() && pattern[pi] == '/' {
                    if glob_match_inner(&pattern[pi + 1..], &text[ti..]) {
                        return true;
                    }
                    star_crosses_slash = true;
                } else {
                    star_crosses_slash = true;
                }
            } else {
                pi += 1;
                star_crosses_slash = false;
            }
            star_pi = Some(pi);
            star_ti = ti;
        } else if pi < pattern.len()
            && (pattern[pi] == text[ti] || (pattern[pi] == '?' && text[ti] != '/'))
        {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            if !star_crosses_slash && text[star_ti] == '/' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
        if pi < pattern.len() && pattern[pi] == '/' && pi > 1 && pattern[pi - 2] == '*' {
            pi += 1;
        }
    }
    pi == pattern.len()
}

fn walk_source_candidates(
    root: &Path,
    dir: &Path,
    patterns: &[IncludePattern],
    candidates: &mut Vec<String>,
    rejected: &mut Vec<RejectedIncludeFile>,
) -> Result<(), WorktreeIncludeError> {
    if candidates.len() >= MAX_INCLUDE_CANDIDATES {
        return Ok(());
    }
    let entries = fs::read_dir(dir)?;
    for entry in entries {
        if candidates.len() >= MAX_INCLUDE_CANDIDATES {
            break;
        }
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let full_path = entry.path();
        let meta = fs::symlink_metadata(&full_path)?;
        let rel = full_path
            .strip_prefix(root)
            .ok()
            .map(|p| {
                p.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        if rel.is_empty() {
            continue;
        }
        if is_symlink_or_reparse(&meta) {
            if matches_patterns(&rel, false, patterns) || matches_patterns(&rel, true, patterns) {
                rejected.push(RejectedIncludeFile {
                    relative_path: rel,
                    reason: "source_symlink".to_owned(),
                });
            }
            continue;
        }
        if meta.is_dir() {
            walk_source_candidates(root, &full_path, patterns, candidates, rejected)?;
        } else if meta.is_file() && matches_patterns(&rel, false, patterns) {
            candidates.push(rel);
        }
    }
    Ok(())
}

fn git_check_ignored_batch(
    repo_root: &Path,
    rel_paths: &[String],
) -> Result<HashSet<String>, WorktreeIncludeError> {
    // Prefix every path with `./` so names starting with `:` (pathspec magic such as
    // `:(top)`, `:!`, `:(glob)`, `:(icase)`) are treated strictly as literal relative paths.
    let mut stdin_bytes = Vec::new();
    for rel in rel_paths {
        stdin_bytes.extend_from_slice(b"./");
        stdin_bytes.extend_from_slice(rel.as_bytes());
        stdin_bytes.push(0);
    }

    let out = run_git(
        ["check-ignore", "--stdin", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            stdin: Some(&stdin_bytes),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(|e| WorktreeIncludeError::Git(e.to_string()))?;

    // Exit status 0 = at least one ignored; 1 = none ignored; anything else = error.
    match out.exit_code() {
        Some(0) | Some(1) => {}
        other => {
            return Err(WorktreeIncludeError::Git(format!(
                "git check-ignore exited with {other:?}: {}",
                out.stderr_lossy().trim()
            )));
        }
    }

    let mut ignored = HashSet::new();
    for raw in out.stdout.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(raw);
        let stripped = s.strip_prefix("./").unwrap_or(&s);
        let normalized = stripped.replace('\\', "/");
        if !normalized.is_empty() {
            ignored.insert(normalized);
        }
    }
    Ok(ignored)
}

fn git_tracked_files_set(repo_root: &Path) -> Result<HashSet<String>, WorktreeIncludeError> {
    let out = run_git(
        ["ls-files", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(|e| WorktreeIncludeError::Git(e.to_string()))?;

    if !out.success() {
        return Err(WorktreeIncludeError::Git(format!(
            "git ls-files failed: {}",
            out.stderr_lossy().trim()
        )));
    }

    let mut set = HashSet::new();
    for raw in out.stdout.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        set.insert(String::from_utf8_lossy(raw).replace('\\', "/"));
    }
    Ok(set)
}

fn is_safe_relative_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.starts_with('/') {
        return false;
    }
    // Reject Windows drive prefixes like `C:...`.
    if rel.len() >= 2 && rel.as_bytes()[1] == b':' && rel.as_bytes()[0].is_ascii_alphabetic() {
        return false;
    }
    let path = Path::new(rel);
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                if seg.eq_ignore_ascii_case(".git") {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn validate_no_symlink_chain(root: &Path, rel: &str, is_source: bool) -> Result<(), &'static str> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.is_empty() {
        return Err("unsafe_relative_path");
    }
    let mut cur = root.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        cur.push(part);
        let is_leaf = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return if is_source {
                        Err("source_symlink")
                    } else if is_leaf {
                        Err("target_leaf_symlink")
                    } else {
                        Err("target_parent_symlink")
                    };
                }
                if !is_leaf && !meta.is_dir() {
                    return Err("target_parent_not_dir");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if is_source {
                    return Err("source_missing");
                }
                // Non-existent target parent/leaf is safe (we re-check when creating dirs).
                break;
            }
            Err(_) => return Err("stat_failed"),
        }
    }
    Ok(())
}

fn ensure_safe_target_parents(root: &Path, rel: &str) -> Result<(), &'static str> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() <= 1 {
        return Ok(());
    }
    let mut cur = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("target_parent_symlink");
                }
                if !meta.is_dir() {
                    return Err("target_parent_not_dir");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if fs::create_dir(&cur).is_err() {
                    // Check race where another path created a symlink.
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => {}
                        _ => return Err("target_parent_symlink"),
                    }
                }
            }
            Err(_) => return Err("stat_failed"),
        }
    }
    Ok(())
}

fn join_relative_posix(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        out.push(seg);
    }
    out
}

fn read_regular_bounded(path: &Path, max_bytes: usize) -> Result<String, WorktreeIncludeError> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(WorktreeIncludeError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        )));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Attempts CoW cloning (`clonefile` on macOS, `FICLONE` on Linux) and falls back to regular copy.
fn copy_file_cow_or_regular(src: &Path, dst: &Path) -> io::Result<IncludeCopyMethod> {
    if try_cow_clone(src, dst) {
        return Ok(IncludeCopyMethod::Cow);
    }
    copy_file_regular_no_overwrite(src, dst)?;
    Ok(IncludeCopyMethod::Regular)
}

#[cfg(target_os = "macos")]
fn try_cow_clone(src: &Path, dst: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    const CLONE_NOFOLLOW: u32 = 0x0001;
    unsafe extern "C" {
        fn clonefile(src: *const libc::c_char, dst: *const libc::c_char, flags: u32)
        -> libc::c_int;
    }
    let (Ok(src_c), Ok(dst_c)) = (
        CString::new(src.as_os_str().as_bytes()),
        CString::new(dst.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    unsafe { clonefile(src_c.as_ptr(), dst_c.as_ptr(), CLONE_NOFOLLOW) == 0 }
}

#[cfg(target_os = "linux")]
fn try_cow_clone(src: &Path, dst: &Path) -> bool {
    use std::os::unix::io::AsRawFd;
    // `_IOW(0x94, 9, int)` from `<linux/fs.h>`.
    const FICLONE: libc::c_ulong = 0x4004_9409;
    let Ok(src_file) = fs::File::open(src) else {
        return false;
    };
    let Ok(dst_file) = OpenOptions::new().write(true).create_new(true).open(dst) else {
        return false;
    };
    let rc = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
    if rc == 0 {
        if let Ok(meta) = src_file.metadata() {
            let _ = dst_file.set_permissions(meta.permissions());
        }
        true
    } else {
        drop(dst_file);
        let _ = fs::remove_file(dst);
        false
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn try_cow_clone(_src: &Path, _dst: &Path) -> bool {
    false
}

fn copy_file_regular_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    let mut reader = fs::File::open(src)?;
    let meta = reader.metadata()?;
    let mut writer = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let copy_res = (|| -> io::Result<()> {
        io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        Ok(())
    })();
    if let Err(err) = copy_res {
        drop(writer);
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    let _ = writer.set_permissions(meta.permissions());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_cli::{GitRunOptions, run_git_checked};
    use tempfile::TempDir;

    fn init_repo(dir: &Path) {
        run_git_checked(
            ["init", "-b", "main"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("git init");
        run_git_checked(
            ["config", "user.name", "Test"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("user.name");
        run_git_checked(
            ["config", "user.email", "t@local"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("user.email");
        fs::write(dir.join(".gitignore"), ".env\nlocal/\n").expect("gitignore");
        fs::write(dir.join("README.md"), "# test\n").expect("readme");
        run_git_checked(
            ["add", "."],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("add");
        run_git_checked(
            ["commit", "-m", "init"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("commit");
    }

    #[test]
    fn worktreeinclude_handles_windows_paths_and_reports_copied_and_skipped() {
        let tmp = TempDir::new().expect("tempdir");
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&repo).expect("mkdir repo");
        init_repo(&repo);

        fs::write(
            repo.join(".worktreeinclude"),
            ".env\nlocal\\**\\*.json\nREADME.md\nunignored.txt\n",
        )
        .expect("write manifest");
        fs::write(repo.join(".env"), "TOKEN=abc\n").expect("write .env");
        fs::write(repo.join("unignored.txt"), "not ignored\n").expect("write unignored");
        fs::create_dir_all(repo.join("local/nested")).expect("mkdir local");
        fs::write(repo.join("local/nested/dev.json"), "{}").expect("write dev.json");

        run_git_checked(
            [
                "worktree",
                "add",
                "-b",
                "feat/inc-win",
                &wt.to_string_lossy(),
                "main",
            ],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("worktree add");

        #[cfg(windows)]
        let (src_arg, dst_arg) = (
            fs::canonicalize(&repo).unwrap_or_else(|_| repo.clone()),
            fs::canonicalize(&wt).unwrap_or_else(|_| wt.clone()),
        );
        #[cfg(not(windows))]
        let (src_arg, dst_arg) = (repo.clone(), wt.clone());

        let report = apply_worktree_include(&src_arg, &dst_arg, false).expect("apply include");
        assert!(!report.manifest_missing);
        assert!(!report.skipped_untrusted);
        assert!(
            report
                .copied
                .iter()
                .any(|c| c.relative_path == ".env" && c.size > 0)
        );
        assert!(
            report
                .copied
                .iter()
                .any(|c| c.relative_path == "local/nested/dev.json")
        );
        assert!(report.skipped.iter().any(|s| s == "unignored.txt"));
        assert!(
            report
                .rejected
                .iter()
                .any(|r| r.relative_path == "README.md" && r.reason == "path_is_tracked")
        );
        assert_eq!(fs::read_to_string(wt.join(".env")).unwrap(), "TOKEN=abc\n");
        assert_eq!(
            fs::read_to_string(wt.join("local/nested/dev.json")).unwrap(),
            "{}"
        );
        assert!(!wt.join("unignored.txt").exists());
    }

    #[test]
    fn worktreeinclude_strips_utf8_bom_on_first_pattern() {
        let tmp = TempDir::new().expect("tempdir");
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&repo).expect("mkdir repo");
        init_repo(&repo);

        fs::write(repo.join(".gitignore"), ".env.local\n").expect("gitignore");
        run_git_checked(
            ["add", ".gitignore"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("add");
        run_git_checked(
            ["commit", "-m", "ignore env local"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("commit");

        // Write UTF-8 BOM (EF BB BF) before `.env.local`.
        fs::write(repo.join(".worktreeinclude"), b"\xEF\xBB\xBF.env.local\n")
            .expect("write bom manifest");
        fs::write(repo.join(".env.local"), "PORT=9999\n").expect("write .env.local");

        run_git_checked(
            [
                "worktree",
                "add",
                "-b",
                "feat/inc-bom",
                &wt.to_string_lossy(),
                "main",
            ],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("worktree add");

        let report = apply_worktree_include(&repo, &wt, false).expect("apply include");
        assert!(
            report
                .copied
                .iter()
                .any(|c| c.relative_path == ".env.local"),
            "expected .env.local to be copied despite UTF-8 BOM; report={report:?}"
        );
        assert_eq!(
            fs::read_to_string(wt.join(".env.local")).unwrap(),
            "PORT=9999\n"
        );
    }
}

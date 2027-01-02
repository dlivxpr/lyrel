//! Porcelain status, unmerged conflict file listing, ahead/behind resolution, and numstat parsing.

use std::collections::BTreeSet;
use std::path::Path;

use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git, run_git_checked};
use crate::git_meta::{GitRefBackend, read_git_meta_readonly};

use super::{CheckoutOpError, CheckoutStatusFile, CheckoutStatusSnapshot};

/// Collects a full Git status snapshot via `git` CLI and lightweight read-only metadata.
pub fn collect_checkout_status(cwd: &Path) -> Result<CheckoutStatusSnapshot, CheckoutOpError> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    let meta = read_git_meta_readonly(&clean_cwd).map_err(CheckoutOpError::from_git)?;
    let repo_root = crate::worktrees::strip_verbatim_prefix(&meta.topology.top_level);

    let status_out = run_git_checked(
        ["status", "--porcelain=v1", "-z", "-uall"],
        GitRunOptions {
            cwd: Some(&repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let files = parse_status_porcelain_z(&status_out.stdout);
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut conflict_set = BTreeSet::new();

    for f in &files {
        if f.staged {
            staged.push(f.path.clone());
        }
        if f.unstaged {
            unstaged.push(f.path.clone());
        }
        if f.untracked {
            untracked.push(f.path.clone());
        }
        if f.conflicted {
            conflict_set.insert(f.path.clone());
        }
    }

    let conflict_files: Vec<String> = conflict_set.into_iter().collect();
    let has_conflicts = !conflict_files.is_empty();
    let is_dirty = !files.is_empty();

    let (upstream, ahead_of_origin, behind_of_origin) = resolve_ahead_behind(&repo_root);
    let ref_backend = match meta.topology.ref_backend {
        GitRefBackend::Files => "files",
        GitRefBackend::Reftable => "reftable",
    }
    .to_owned();
    let remotes = meta.remotes.into_iter().map(|r| r.name).collect();

    Ok(CheckoutStatusSnapshot {
        is_git: true,
        repo_root: repo_root.to_string_lossy().into_owned(),
        cwd: clean_cwd.to_string_lossy().into_owned(),
        branch: meta.head.branch,
        head_sha: meta.head.head_sha,
        detached: meta.head.detached,
        unborn: meta.head.unborn,
        is_dirty,
        upstream,
        ahead_of_origin,
        behind_of_origin,
        default_branch: meta.default_branch,
        merge_base: meta.merge_base,
        is_worktree: meta.topology.is_linked_worktree,
        ref_backend,
        has_conflicts,
        conflict_files,
        files,
        staged,
        unstaged,
        untracked,
        remotes,
    })
}

/// Parses NUL-delimited `git status --porcelain=v1 -z -uall` output.
pub fn parse_status_porcelain_z(bytes: &[u8]) -> Vec<CheckoutStatusFile> {
    let mut entries = Vec::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() || raw.len() < 4 {
            continue;
        }
        let x = raw[0] as char;
        let y = raw[1] as char;
        // raw[2] is always ASCII space in porcelain v1.
        let path = String::from_utf8_lossy(&raw[3..]).replace('\\', "/");
        let old_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            parts
                .next()
                .filter(|p| !p.is_empty())
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
        } else {
            None
        };

        let untracked = x == '?' && y == '?';
        let ignored = x == '!' && y == '!';
        if ignored {
            continue;
        }
        let conflicted = matches!(
            (x, y),
            ('D', 'D')
                | ('A', 'U')
                | ('U', 'D')
                | ('U', 'A')
                | ('D', 'U')
                | ('A', 'A')
                | ('U', 'U')
        );
        let staged = !untracked && !conflicted && x != ' ';
        let unstaged = !untracked && !conflicted && y != ' ';
        let status = if conflicted {
            "conflicted"
        } else if untracked {
            "untracked"
        } else if x == 'R' || y == 'R' {
            "renamed"
        } else if x == 'A' || y == 'A' {
            "added"
        } else if x == 'D' || y == 'D' {
            "deleted"
        } else {
            "modified"
        }
        .to_owned();

        entries.push(CheckoutStatusFile {
            path,
            old_path,
            index_status: x.to_string(),
            worktree_status: y.to_string(),
            status,
            staged,
            unstaged,
            untracked,
            conflicted,
        });
    }
    entries
}

/// Lists exact unmerged/conflicted paths reported by `git diff --name-only --diff-filter=U -z`.
pub fn list_conflict_files(repo_root: &Path) -> Vec<String> {
    let Ok(out) = run_git(
        ["diff", "--name-only", "--diff-filter=U", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    for part in out.stdout.split(|b| *b == 0) {
        if !part.is_empty() {
            set.insert(String::from_utf8_lossy(part).replace('\\', "/"));
        }
    }
    set.into_iter().collect()
}

fn resolve_ahead_behind(repo_root: &Path) -> (Option<String>, Option<u64>, Option<u64>) {
    let up_out = run_git(
        [
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    let Ok(up) = up_out else {
        return (None, None, None);
    };
    if !up.success() {
        return (None, None, None);
    }
    let upstream = up.stdout_lossy().trim().to_owned();
    if upstream.is_empty() {
        return (None, None, None);
    }
    let count_out = run_git(
        ["rev-list", "--left-right", "--count", "@{upstream}...HEAD"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    let (ahead, behind) = match count_out {
        Ok(out) if out.success() => {
            let text = out.stdout_lossy();
            let mut fields = text.split_whitespace();
            let b = fields.next().and_then(|s| s.parse::<u64>().ok());
            let a = fields.next().and_then(|s| s.parse::<u64>().ok());
            (a, b)
        }
        _ => (None, None),
    };
    (Some(upstream), ahead, behind)
}

pub(super) struct NumstatRow {
    pub(super) path: String,
    pub(super) additions: Option<u64>,
    pub(super) deletions: Option<u64>,
    pub(super) is_binary: bool,
}

pub(super) fn parse_numstat_z(bytes: &[u8]) -> Vec<NumstatRow> {
    let mut rows = Vec::new();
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
        let additions = if is_binary { None } else { add_s.parse().ok() };
        let deletions = if is_binary { None } else { del_s.parse().ok() };
        // In `-z` rename format, `path_part` is empty and the next two NUL items are old, new.
        let path = if path_part.is_empty() {
            let _old = parts.next();
            parts
                .next()
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
                .unwrap_or_default()
        } else {
            path_part.replace('\\', "/")
        };
        if !path.is_empty() {
            rows.push(NumstatRow {
                path,
                additions,
                deletions,
                is_binary,
            });
        }
    }
    rows
}

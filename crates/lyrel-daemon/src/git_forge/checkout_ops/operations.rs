//! Core staging, commit, stash, merge, branch, commit log/diff, and status refresh operations.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use serde_json::{Value, json};

use crate::context::SharedDaemonState;
use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard};
use crate::git_cli::{
    GitRunOptions, SAFE_INSPECT_CONFIG, current_branch, head_commit, run_git, run_git_checked,
};
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;

use super::commit_message_heuristics::generate_commit_message_for_repo;
use super::repo_locks::{run_git_checked_with_lock_retry, run_git_with_lock_retry};
use super::status_parser::{collect_checkout_status, list_conflict_files, parse_numstat_z};
use super::{
    CheckoutOpError, CheckoutStatusSnapshot, CommitFileDiffEntry, CommitSummary, CommitSyncOutcome,
    HARD_MAX_COMMIT_FILE_DIFF_BYTES, StashEntry,
};

/// Normalizes a repository-relative path to POSIX `/` and validates it against traversal,
/// absolute roots, Windows drive/UNC prefixes, NUL bytes, and `$LYREL_HOME` secret references.
pub(crate) fn validate_repo_relative_path(
    repo_root: &Path,
    raw: &str,
    file_guard: &DaemonStateGuard,
) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_path",
            "path must be non-empty and contain no NUL bytes",
        ));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            "absolute paths are not permitted",
        ));
    }
    let slashed = trimmed.replace('\\', "/");
    let without_dot = slashed.strip_prefix("./").unwrap_or(&slashed);
    if without_dot.is_empty()
        || without_dot.starts_with('/')
        || (without_dot.len() >= 2
            && without_dot.as_bytes()[0].is_ascii_alphabetic()
            && without_dot.as_bytes()[1] == b':')
    {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            "absolute or drive-prefixed paths are not permitted",
        ));
    }
    let candidate = Path::new(without_dot);
    for comp in candidate.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CheckoutOpError::new(
                    CODE_PATH_FORBIDDEN,
                    "path traversal is not permitted",
                ));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    if file_guard.is_refused(repo_root, Some(without_dot), false) {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        ));
    }
    Ok(without_dot.to_owned())
}

/// Refreshes status and stores it in [`WorkspaceGitRuntimeStore`], clearing `staleCwds` **only**
/// when `refreshed == true` and no concurrent invalidation bumped `stale_epoch`.
pub fn refresh_checkout_status_in_store(
    cwd: &Path,
    store: &WorkspaceGitRuntimeStore,
) -> Result<
    (
        CheckoutStatusSnapshot,
        crate::workspace_git_runtime::RuntimeMeta,
    ),
    CheckoutOpError,
> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    let observed_epoch = store.stale_epoch(&clean_cwd);
    let snapshot = collect_checkout_status(&clean_cwd)?;
    let git_val = serde_json::to_value(&snapshot)
        .map_err(|e| CheckoutOpError::new("serialize_error", e.to_string()))?;
    let stored = store.upsert_git_snapshot_for_epoch(&clean_cwd, git_val, true, observed_epoch);
    Ok((snapshot, stored.meta))
}

/// Refreshes checkout status after a Git mutation and immediately broadcasts
/// `checkout_status_update` for every active workspace sharing `cwd`.
pub fn refresh_and_broadcast_checkout_status(
    state: &SharedDaemonState,
    cwd: &Path,
) -> Result<
    (
        CheckoutStatusSnapshot,
        crate::workspace_git_runtime::RuntimeMeta,
    ),
    CheckoutOpError,
> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    state.git_runtime_store.mark_stale(&clean_cwd);
    let (status, meta) = refresh_checkout_status_in_store(&clean_cwd, &state.git_runtime_store)?;

    let target_key = crate::git_cli::normalize_path_key(&clean_cwd);
    let mut targets: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for (ws_id, resolved_cwd, rev) in state.git_runtime_store.workspaces_for_cwd(&clean_cwd) {
        targets.insert(ws_id, (resolved_cwd, rev.max(meta.revision)));
    }
    if let Ok(active_ws) = state.workspaces.list(true, false) {
        for ws in active_ws {
            if targets.contains_key(&ws.workspace_id) {
                continue;
            }
            if crate::git_cli::normalize_path_key(Path::new(&ws.cwd)) == target_key {
                state
                    .git_runtime_store
                    .register_workspace(&ws.workspace_id, &clean_cwd);
                for (ws_id, resolved_cwd, rev) in
                    state.git_runtime_store.workspaces_for_cwd(&clean_cwd)
                {
                    targets
                        .entry(ws_id)
                        .or_insert((resolved_cwd, rev.max(meta.revision)));
                }
            }
        }
    }

    let summary = json!({
        "branch": status.branch,
        "isDirty": status.is_dirty,
        "hasConflicts": status.has_conflicts,
        "stagedCount": status.staged.len(),
        "unstagedCount": status.unstaged.len(),
        "untrackedCount": status.untracked.len(),
        "source": "checkout_mutation",
    });

    if targets.is_empty() {
        state.broadcast_checkout_status_update("", &status.cwd, meta.revision.max(1), summary);
    } else {
        for (ws_id, (resolved_cwd, rev)) in targets {
            state.broadcast_checkout_status_update(
                &ws_id,
                &resolved_cwd,
                rev.max(1),
                summary.clone(),
            );
        }
    }

    Ok((status, meta))
}

/// Validates a commit SHA or ref argument passed to `git` after `--end-of-options`.
pub(crate) fn validate_git_ref_arg(raw: &str, label: &str) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_ref",
            format!("invalid {label}"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Resolves the empty tree SHA matching the repository's hash format (SHA-1 or SHA-256).
pub fn empty_tree_sha(repo_root: &Path) -> Result<String, CheckoutOpError> {
    let out = run_git_checked(
        ["hash-object", "-t", "tree", "--stdin"],
        GitRunOptions {
            cwd: Some(repo_root),
            stdin: Some(b""),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() {
        return Err(CheckoutOpError::new(
            "git_error",
            "failed to resolve empty tree SHA",
        ));
    }
    Ok(sha)
}

/// Lists recent commits on `HEAD` (returns empty list for unborn repositories).
pub fn list_commits(cwd: &Path, limit: usize) -> Result<Vec<CommitSummary>, CheckoutOpError> {
    if head_commit(cwd)
        .map_err(CheckoutOpError::from_git)?
        .is_none()
    {
        return Ok(Vec::new());
    }
    let clamped = limit.clamp(1, 500);
    let max_arg = format!("-n{clamped}");
    let out = run_git_checked(
        [
            "log",
            &max_arg,
            "--format=%H%x00%P%x00%an%x00%ae%x00%cI%x00%s%x1e",
        ],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let text = out.stdout_lossy();
    let mut commits = Vec::new();
    for rec in text.split('\x1e') {
        let trimmed = rec.trim_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        let fields: Vec<&str> = trimmed.split('\0').collect();
        if fields.len() < 6 {
            continue;
        }
        let sha = fields[0].trim().to_owned();
        if sha.is_empty() {
            continue;
        }
        let short_sha = sha.chars().take(7).collect();
        let parents = fields[1]
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        commits.push(CommitSummary {
            sha,
            short_sha,
            parents,
            author_name: fields[2].to_owned(),
            author_email: fields[3].to_owned(),
            committed_at: fields[4].to_owned(),
            subject: fields[5].to_owned(),
        });
    }
    Ok(commits)
}

/// Computes single-commit file diff(s) using `git rev-list --parents --max-count=1 --end-of-options <sha>`.
///
/// Root commits compare cleanly against `empty`, binary files are skipped with `isBinary: true`,
/// and output is bounded by `max_bytes`.
pub fn get_commit_file_diff(
    cwd: &Path,
    raw_sha: &str,
    path_filter: Option<&str>,
    max_bytes: usize,
    file_guard: &DaemonStateGuard,
) -> Result<Value, CheckoutOpError> {
    let sha = validate_git_ref_arg(raw_sha, "commit sha")?;
    let validated_path = match path_filter {
        Some(p) if !p.trim().is_empty() => {
            Some(validate_repo_relative_path(cwd, p.trim(), file_guard)?)
        }
        _ => None,
    };

    // Resolve parent strictly via `git rev-list --parents --max-count=1 --end-of-options <sha>`.
    let rev_out = run_git_checked(
        [
            "rev-list",
            "--parents",
            "--max-count=1",
            "--end-of-options",
            &sha,
        ],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let rev_line = rev_out.stdout_lossy();
    let mut rev_tokens = rev_line.split_whitespace();
    let resolved_sha = rev_tokens
        .next()
        .ok_or_else(|| {
            CheckoutOpError::new("commit_not_found", format!("commit not found: {sha}"))
        })?
        .to_owned();
    let parent_sha = rev_tokens.next().map(ToOwned::to_owned);
    let (compare_base, compared_against) = match &parent_sha {
        Some(p) => (p.clone(), p.clone()),
        None => (empty_tree_sha(cwd)?, "empty".to_owned()),
    };

    // Inspect binary/text classification and line stats first via `--numstat -z`.
    let mut numstat_args = vec![
        "diff".to_owned(),
        "--numstat".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        compare_base.clone(),
        resolved_sha.clone(),
    ];
    if let Some(ref p) = validated_path {
        numstat_args.push("--".to_owned());
        numstat_args.push(p.clone());
    }
    let numstat_out = run_git_checked(
        &numstat_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let stats = parse_numstat_z(&numstat_out.stdout);
    let capped_max = max_bytes.clamp(1, HARD_MAX_COMMIT_FILE_DIFF_BYTES);
    let mut remaining = capped_max;
    let mut truncated_any = false;
    let mut binary_files = Vec::new();
    let mut entries = Vec::with_capacity(stats.len());
    let mut combined_patch = String::new();

    for st in stats {
        if st.is_binary {
            binary_files.push(st.path.clone());
            entries.push(CommitFileDiffEntry {
                path: st.path,
                is_binary: true,
                diff: String::new(),
                additions: None,
                deletions: None,
                truncated: false,
            });
            continue;
        }
        if remaining == 0 {
            truncated_any = true;
            entries.push(CommitFileDiffEntry {
                path: st.path,
                is_binary: false,
                diff: String::new(),
                additions: st.additions,
                deletions: st.deletions,
                truncated: true,
            });
            continue;
        }

        let diff_out = run_git_checked(
            [
                "diff",
                "--no-ext-diff",
                "--no-color",
                "--no-textconv",
                &compare_base,
                &resolved_sha,
                "--",
                &st.path,
            ],
            GitRunOptions {
                cwd: Some(cwd),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;

        let raw_text = String::from_utf8_lossy(&diff_out.stdout);
        let (diff_text, file_truncated) = if raw_text.len() > remaining {
            truncated_any = true;
            (truncate_utf8_str(&raw_text, remaining).to_owned(), true)
        } else {
            (raw_text.into_owned(), false)
        };
        remaining = remaining.saturating_sub(diff_text.len());
        combined_patch.push_str(&diff_text);

        entries.push(CommitFileDiffEntry {
            path: st.path,
            is_binary: false,
            diff: diff_text,
            additions: st.additions,
            deletions: st.deletions,
            truncated: file_truncated,
        });
    }

    let single_is_binary = validated_path
        .as_ref()
        .is_some_and(|p| binary_files.iter().any(|b| b == p));

    Ok(json!({
        "sha": resolved_sha,
        "parent": parent_sha,
        "comparedAgainst": compared_against,
        "isRootCommit": parent_sha.is_none(),
        "path": validated_path,
        "isBinary": single_is_binary,
        "skippedBinary": !binary_files.is_empty(),
        "binaryFiles": binary_files,
        "truncated": truncated_any,
        "diffTooLarge": truncated_any,
        "maxBytes": capped_max,
        "diff": combined_patch,
        "files": entries,
    }))
}

fn truncate_utf8_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

pub(crate) fn list_stashes_sync(cwd: &Path) -> Result<Vec<StashEntry>, CheckoutOpError> {
    let out = run_git_checked(
        ["stash", "list", "--format=%gd%x00%H%x00%P%x00%ct%x00%s%x1e"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let text = out.stdout_lossy();
    let mut entries = Vec::new();
    for (idx, rec) in text.split('\x1e').enumerate() {
        let trimmed = rec.trim_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\0').collect();
        if cols.len() < 5 {
            continue;
        }
        entries.push(StashEntry {
            r#ref: cols[0].trim().to_owned(),
            index: idx,
            sha: cols[1].trim().to_owned(),
            parents: cols[2].trim().to_owned(),
            timestamp: cols[3].trim().parse::<i64>().unwrap_or(0),
            message: cols[4].to_owned(),
        });
    }
    Ok(entries)
}

pub(crate) fn validate_stash_selector(raw: &str) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("stash@{")
        .and_then(|s| s.strip_suffix('}'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Ok(trimmed.to_owned());
    }
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(format!("stash@{{{trimmed}}}"));
    }
    Err(CheckoutOpError::new(
        "invalid_stash_ref",
        format!("invalid stash reference: {trimmed}"),
    ))
}

pub(crate) fn resolve_default_base_branch(
    cwd: &Path,
    explicit: Option<&str>,
) -> Result<String, CheckoutOpError> {
    if let Some(name) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return validate_git_ref_arg(name, "base branch");
    }
    for candidate in ["origin/main", "origin/master", "main", "master"] {
        let out = run_git(
            ["rev-parse", "--verify", "--quiet", candidate],
            GitRunOptions {
                cwd: Some(cwd),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        );
        if out.is_ok_and(|o| o.success()) {
            return Ok(candidate.to_owned());
        }
    }
    Err(CheckoutOpError::new(
        "base_branch_not_found",
        "could not resolve default base branch (origin/main, origin/master, main, or master)",
    ))
}

pub(crate) fn run_merge_sync(
    cwd: &Path,
    target: &str,
    no_ff: bool,
    squash: bool,
    message: Option<&str>,
) -> Result<Value, CheckoutOpError> {
    let mut args = vec!["merge".to_owned(), "--no-edit".to_owned()];
    if no_ff {
        args.push("--no-ff".to_owned());
    }
    if squash {
        args.push("--squash".to_owned());
    }
    if let Some(msg) = message.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-m".to_owned());
        args.push(msg.to_owned());
    }
    args.push("--end-of-options".to_owned());
    args.push(target.to_owned());

    let out = run_git_with_lock_retry(
        &args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let conflicts = list_conflict_files(cwd);
    if !out.success() || !conflicts.is_empty() {
        if !conflicts.is_empty() {
            return Ok(json!({
                "ok": false,
                "merged": false,
                "hasConflicts": true,
                "conflictFiles": conflicts,
                "target": target,
                "code": "merge_conflict",
                "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
            }));
        }
        return Err(CheckoutOpError::new(
            "merge_failed",
            format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
        ));
    }

    let head = head_commit(cwd).ok().flatten();
    Ok(json!({
        "ok": true,
        "merged": true,
        "hasConflicts": false,
        "conflictFiles": Vec::<String>::new(),
        "target": target,
        "headSha": head,
        "output": out.stdout_lossy().trim(),
    }))
}

pub(crate) fn commit_changes_sync(
    cwd: &Path,
    add_all: bool,
    raw_message: Option<&str>,
) -> Result<CommitSyncOutcome, CheckoutOpError> {
    if add_all {
        run_git_checked_with_lock_retry(
            ["add", "-A"],
            GitRunOptions {
                cwd: Some(cwd),
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;
    }

    let explicit_msg = raw_message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (commit_message, generated_message, metadata_instructions) = match explicit_msg {
        Some(m) => (m, false, None),
        None => {
            let (generated, instructions) = generate_commit_message_for_repo(cwd)?;
            (generated, true, instructions)
        }
    };

    run_git_checked_with_lock_retry(
        ["commit", "-m", &commit_message],
        GitRunOptions {
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    Ok(CommitSyncOutcome {
        sha: head_commit(cwd).ok().flatten(),
        branch: current_branch(cwd),
        message: commit_message,
        generated_message,
        metadata_instructions,
    })
}

pub(crate) fn stage_or_unstage_paths_sync(
    cwd: &Path,
    is_stage: bool,
    validated: &[String],
) -> Result<(), CheckoutOpError> {
    if is_stage {
        let mut args = vec!["add".to_owned(), "--".to_owned()];
        args.extend(validated.iter().cloned());
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_git_checked_with_lock_retry(
            arg_refs,
            GitRunOptions {
                cwd: Some(cwd),
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;
    } else {
        let has_head = head_commit(cwd)
            .map_err(CheckoutOpError::from_git)?
            .is_some();
        if has_head {
            let mut args = vec!["reset".to_owned(), "HEAD".to_owned(), "--".to_owned()];
            args.extend(validated.iter().cloned());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_git_checked_with_lock_retry(
                arg_refs,
                GitRunOptions {
                    cwd: Some(cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
        } else {
            let mut args = vec![
                "rm".to_owned(),
                "--cached".to_owned(),
                "--force".to_owned(),
                "--".to_owned(),
            ];
            args.extend(validated.iter().cloned());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_git_checked_with_lock_retry(
                arg_refs,
                GitRunOptions {
                    cwd: Some(cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
        }
    }
    Ok(())
}

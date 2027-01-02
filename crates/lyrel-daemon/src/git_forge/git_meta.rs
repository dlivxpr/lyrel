//! Lightweight read-only Git metadata fast-path (topology, config, refs, merge-base) with
//! fail-closed fallback to the `git` CLI when the repository uses `reftable` or any layout
//! outside the plain `files` backend.
//!
//! All write operations always route through `git_cli`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::file_guard::resolve_best_effort;
use crate::git_cli::{GitError, GitRunOptions, SAFE_INSPECT_CONFIG, is_commit_sha, run_git};

/// Storage backend used by a Git repository for refs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitRefBackend {
    /// Standard loose + packed `files` backend.
    Files,
    /// Git `reftable` backend (or any non-`files` refstorage extension).
    Reftable,
}

/// Source that satisfied a read-only metadata query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMetaSource {
    /// Pure Rust read-only fast-path against plain `files` metadata.
    FastPath,
    /// Fail-closed fallback executed via `git` CLI (`shell: false`, `GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`).
    CliFallback,
}

/// Resolved repository directory topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitTopology {
    /// Working tree top-level directory.
    pub top_level: PathBuf,
    /// Worktree-specific Git directory.
    pub git_dir: PathBuf,
    /// Common Git directory shared across worktrees.
    pub git_common_dir: PathBuf,
    /// `true` when `dir` is a linked Git worktree (`git_dir != git_common_dir`).
    pub is_linked_worktree: bool,
    /// Detected reference storage backend.
    pub ref_backend: GitRefBackend,
}

/// Snapshot of `HEAD` state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHeadInfo {
    /// Short checked-out branch name (`None` when detached or unborn).
    pub branch: Option<String>,
    /// Resolved `HEAD` commit SHA (`None` when unborn).
    pub head_sha: Option<String>,
    /// `true` when `HEAD` points directly to a commit SHA.
    pub detached: bool,
    /// `true` when `HEAD` points to an unborn branch.
    pub unborn: bool,
}

/// Configured Git remote entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRemoteConfig {
    /// Remote name (e.g. `origin`).
    pub name: String,
    /// Remote fetch URL.
    pub url: String,
}

/// Read-only snapshot of repository topology, remotes, refs, and merge-base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMetaSnapshot {
    /// Whether this snapshot came from the fast-path or the CLI fallback.
    pub source: GitMetaSource,
    /// Resolved repository directory topology.
    pub topology: GitTopology,
    /// `HEAD` branch/SHA state.
    pub head: GitHeadInfo,
    /// Sorted list of configured remotes.
    pub remotes: Vec<GitRemoteConfig>,
    /// Map of full ref names (`refs/heads/...`, `refs/remotes/...`) to commit SHAs.
    pub refs: BTreeMap<String, String>,
    /// Detected default branch name (when resolvable).
    pub default_branch: Option<String>,
    /// Merge-base commit SHA between `HEAD` and `default_branch` (when resolvable).
    pub merge_base: Option<String>,
}

/// Detects whether `git_common_dir` uses the `reftable` backend (or any non-`files` refstorage).
///
/// Fails closed to [`GitRefBackend::Reftable`] when `reftable/` exists, when `HEAD` contains the
/// reftable stub `ref: refs/heads/.invalid`, or when `[extensions] refstorage` is set to anything
/// other than `files`.
pub fn detect_ref_backend(git_common_dir: &Path) -> GitRefBackend {
    if git_common_dir.join("reftable").is_dir() {
        return GitRefBackend::Reftable;
    }
    if let Ok(head_raw) = fs::read_to_string(git_common_dir.join("HEAD"))
        && head_raw.trim() == "ref: refs/heads/.invalid"
    {
        return GitRefBackend::Reftable;
    }
    if let Ok(cfg) = fs::read_to_string(git_common_dir.join("config"))
        && let Some(storage) = parse_refstorage_extension(&cfg)
        && !storage.eq_ignore_ascii_case("files")
    {
        return GitRefBackend::Reftable;
    }
    GitRefBackend::Files
}

/// Reads lightweight read-only Git metadata using the `files` fast-path when safe, automatically
/// failing closed to `git` CLI when `reftable` or any unsupported/ambiguous layout is detected.
pub fn read_git_meta_readonly(repo_root: &Path) -> Result<GitMetaSnapshot, GitError> {
    if let Some(snapshot) = try_read_fast_path(repo_root) {
        return Ok(snapshot);
    }
    read_git_meta_via_cli(repo_root)
}

fn try_read_fast_path(repo_root: &Path) -> Option<GitMetaSnapshot> {
    let topology = resolve_topology_fast(repo_root)?;
    if topology.ref_backend != GitRefBackend::Files {
        return None;
    }
    // Check worktree-local HEAD stub too (reftable linked worktrees).
    if let Ok(head_raw) = fs::read_to_string(topology.git_dir.join("HEAD"))
        && head_raw.trim() == "ref: refs/heads/.invalid"
    {
        return None;
    }

    let config_raw = fs::read_to_string(topology.git_common_dir.join("config")).ok()?;
    let remotes = parse_remotes_fast(&config_raw)?;

    let mut refs = BTreeMap::new();
    load_packed_refs(&topology.git_common_dir.join("packed-refs"), &mut refs);
    load_loose_refs(
        &topology.git_common_dir.join("refs").join("heads"),
        "refs/heads",
        &mut refs,
    )?;
    load_loose_refs(
        &topology.git_common_dir.join("refs").join("remotes"),
        "refs/remotes",
        &mut refs,
    )?;

    let head = read_head_fast(&topology.git_dir, &topology.git_common_dir, &refs)?;
    let default_branch = detect_default_branch(&refs);
    let merge_base = compute_merge_base_fast(
        &topology.top_level,
        head.head_sha.as_deref(),
        default_branch.as_deref(),
        &refs,
    )?;

    Some(GitMetaSnapshot {
        source: GitMetaSource::FastPath,
        topology,
        head,
        remotes,
        refs,
        default_branch,
        merge_base,
    })
}

fn resolve_topology_fast(repo_root: &Path) -> Option<GitTopology> {
    let dot_git = repo_root.join(".git");
    let meta = fs::symlink_metadata(&dot_git).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }

    let top_level = resolve_best_effort(repo_root);
    let (git_dir, git_common_dir, is_linked_worktree) = if meta.is_dir() {
        let g = resolve_best_effort(&dot_git);
        (g.clone(), g, false)
    } else if meta.is_file() {
        let raw = fs::read_to_string(&dot_git).ok()?;
        let gitdir_str = raw.trim().strip_prefix("gitdir:")?.trim();
        let candidate = Path::new(gitdir_str);
        let git_dir = if candidate.is_absolute() {
            resolve_best_effort(candidate)
        } else {
            resolve_best_effort(&top_level.join(candidate))
        };
        let common_file = git_dir.join("commondir");
        let git_common_dir = if common_file.is_file() {
            let rel = fs::read_to_string(&common_file).ok()?;
            let rel_path = Path::new(rel.trim());
            if rel_path.is_absolute() {
                resolve_best_effort(rel_path)
            } else {
                resolve_best_effort(&git_dir.join(rel_path))
            }
        } else {
            git_dir.clone()
        };
        let linked = git_dir != git_common_dir;
        (git_dir, git_common_dir, linked)
    } else {
        return None;
    };

    let ref_backend = detect_ref_backend(&git_common_dir);
    Some(GitTopology {
        top_level,
        git_dir,
        git_common_dir,
        is_linked_worktree,
        ref_backend,
    })
}

fn parse_refstorage_extension(config_raw: &str) -> Option<String> {
    let mut in_extensions = false;
    for line in config_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed[1..trimmed.len() - 1].trim();
            in_extensions = header.eq_ignore_ascii_case("extensions");
            continue;
        }
        if in_extensions
            && let Some((key, value)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("refstorage")
        {
            let clean = value
                .split(['#', ';'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            return Some(clean.to_owned());
        }
    }
    None
}

/// Parses `[remote "<name>"] url = ...` from plain Git config.
/// Returns `None` (triggering CLI fallback) if `[include]`/`[includeIf]` or unsupported directives exist.
fn parse_remotes_fast(config_raw: &str) -> Option<Vec<GitRemoteConfig>> {
    let mut remotes: BTreeMap<String, String> = BTreeMap::new();
    let mut current_remote: Option<String> = None;
    for line in config_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed[1..trimmed.len() - 1].trim();
            let lower = header.to_ascii_lowercase();
            if lower == "include" || lower.starts_with("includeif ") {
                return None;
            }
            if let Some(rest) = header
                .strip_prefix("remote ")
                .or_else(|| header.strip_prefix("REMOTE "))
            {
                let name = rest.trim().trim_matches('"').to_owned();
                current_remote = if name.is_empty() { None } else { Some(name) };
            } else {
                current_remote = None;
            }
            continue;
        }
        if let Some(ref remote_name) = current_remote
            && let Some((key, value)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let url = value.trim().trim_matches('"').to_owned();
            if !url.is_empty() {
                remotes.insert(remote_name.clone(), url);
            }
        }
    }
    Some(
        remotes
            .into_iter()
            .map(|(name, url)| GitRemoteConfig { name, url })
            .collect(),
    )
}

fn load_packed_refs(path: &Path, out: &mut BTreeMap<String, String>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('^') {
            continue;
        }
        let Some((sha, ref_name)) = trimmed.split_once(' ') else {
            continue;
        };
        let ref_name = ref_name.trim();
        if is_commit_sha(sha)
            && (ref_name.starts_with("refs/heads/") || ref_name.starts_with("refs/remotes/"))
        {
            out.insert(ref_name.to_owned(), sha.to_ascii_lowercase());
        }
    }
}

fn load_loose_refs(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) -> Option<()> {
    if !dir.exists() {
        return Some(());
    }
    let meta = fs::symlink_metadata(dir).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries {
        let entry = entry.ok()?;
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.is_empty() || file_name.contains("..") {
            return None;
        }
        let full_ref = format!("{prefix}/{file_name}");
        let entry_meta = fs::symlink_metadata(&path).ok()?;
        if entry_meta.file_type().is_symlink() {
            return None;
        }
        if entry_meta.is_dir() {
            load_loose_refs(&path, &full_ref, out)?;
        } else if entry_meta.is_file() {
            if file_name == "HEAD" && prefix.starts_with("refs/remotes") {
                continue;
            }
            let content = fs::read_to_string(&path).ok()?;
            let trimmed = content.trim();
            if is_commit_sha(trimmed) {
                out.insert(full_ref, trimmed.to_ascii_lowercase());
            }
        }
    }
    Some(())
}

fn read_head_fast(
    git_dir: &Path,
    git_common_dir: &Path,
    refs: &BTreeMap<String, String>,
) -> Option<GitHeadInfo> {
    let raw = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let trimmed = raw.trim();
    if let Some(target_ref) = trimmed.strip_prefix("ref:") {
        let target_ref = target_ref.trim();
        if target_ref == "refs/heads/.invalid" || target_ref.contains("..") {
            return None;
        }
        let branch = target_ref.strip_prefix("refs/heads/").map(str::to_owned);
        let head_sha = refs.get(target_ref).cloned().or_else(|| {
            let local = git_dir.join(target_ref);
            let common = git_common_dir.join(target_ref);
            fs::read_to_string(local)
                .or_else(|_| fs::read_to_string(common))
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| is_commit_sha(s))
        });
        let unborn = head_sha.is_none();
        Some(GitHeadInfo {
            branch,
            head_sha,
            detached: false,
            unborn,
        })
    } else if is_commit_sha(trimmed) {
        Some(GitHeadInfo {
            branch: None,
            head_sha: Some(trimmed.to_ascii_lowercase()),
            detached: true,
            unborn: false,
        })
    } else {
        None
    }
}

fn detect_default_branch(refs: &BTreeMap<String, String>) -> Option<String> {
    for candidate in [
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ] {
        if refs.contains_key(candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn compute_merge_base_fast(
    top_level: &Path,
    head_sha: Option<&str>,
    default_branch: Option<&str>,
    refs: &BTreeMap<String, String>,
) -> Option<Option<String>> {
    let (Some(head), Some(base_ref)) = (head_sha, default_branch) else {
        return Some(None);
    };
    let Some(base_sha) = refs.get(base_ref) else {
        return Some(None);
    };
    if head.eq_ignore_ascii_case(base_sha) {
        return Some(Some(head.to_ascii_lowercase()));
    }
    // Diverged commits delegate exact DAG merge-base calculation to `git merge-base`.
    let out = run_git(
        ["merge-base", head, base_sha],
        GitRunOptions {
            cwd: Some(top_level),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if out.success() {
        let sha = out.stdout_lossy().trim().to_ascii_lowercase();
        if is_commit_sha(&sha) {
            return Some(Some(sha));
        }
    }
    Some(None)
}

fn read_git_meta_via_cli(repo_root: &Path) -> Result<GitMetaSnapshot, GitError> {
    let rev_out = run_git(
        [
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    if !rev_out.success() {
        return Err(GitError::CommandFailed {
            code: rev_out.exit_code(),
            stderr: rev_out.stderr_lossy().trim().to_owned(),
            stdout: rev_out.stdout,
        });
    }
    let text = rev_out.stdout_lossy();
    let mut lines = text.lines();
    let top_level = PathBuf::from(lines.next().unwrap_or("").trim());
    let git_dir = PathBuf::from(lines.next().unwrap_or("").trim());
    let git_common_dir = PathBuf::from(lines.next().unwrap_or("").trim());
    let is_linked_worktree = resolve_best_effort(&git_dir) != resolve_best_effort(&git_common_dir);
    let ref_backend = detect_ref_backend(&git_common_dir);

    let branch = run_git(
        ["symbolic-ref", "--quiet", "--short", "HEAD"],
        GitRunOptions {
            cwd: Some(&top_level),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| o.stdout_lossy().trim().to_owned())
    .filter(|s| !s.is_empty());

    let head_sha = crate::git_cli::head_commit(&top_level)?.map(|s| s.to_ascii_lowercase());
    let detached = branch.is_none() && head_sha.is_some();
    let unborn = head_sha.is_none();

    let mut remotes = Vec::new();
    if let Ok(out) = run_git(
        ["config", "--get-regexp", r"^remote\..*\.url$"],
        GitRunOptions {
            cwd: Some(&top_level),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) && out.success()
    {
        for line in out.stdout_lossy().lines() {
            if let Some((key, url)) = line.split_once(' ')
                && let Some(name) = key
                    .strip_prefix("remote.")
                    .and_then(|s| s.strip_suffix(".url"))
            {
                remotes.push(GitRemoteConfig {
                    name: name.to_owned(),
                    url: url.trim().to_owned(),
                });
            }
        }
        remotes.sort_by(|a, b| a.name.cmp(&b.name));
    }

    let mut refs = BTreeMap::new();
    if let Ok(out) = run_git(
        [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/remotes",
        ],
        GitRunOptions {
            cwd: Some(&top_level),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) && out.success()
    {
        for line in out.stdout_lossy().lines() {
            if let Some((name, sha)) = line.split_once(' ')
                && is_commit_sha(sha.trim())
            {
                refs.insert(name.trim().to_owned(), sha.trim().to_ascii_lowercase());
            }
        }
    }

    let default_branch = detect_default_branch(&refs);
    let merge_base = compute_merge_base_fast(
        &top_level,
        head_sha.as_deref(),
        default_branch.as_deref(),
        &refs,
    )
    .flatten();

    Ok(GitMetaSnapshot {
        source: GitMetaSource::CliFallback,
        topology: GitTopology {
            top_level,
            git_dir,
            git_common_dir,
            is_linked_worktree,
            ref_backend,
        },
        head: GitHeadInfo {
            branch,
            head_sha,
            detached,
            unborn,
        },
        remotes,
        refs,
        default_branch,
        merge_base,
    })
}

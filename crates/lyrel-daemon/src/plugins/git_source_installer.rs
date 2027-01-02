//! Managed Git plugin source installer: spec parsing, safe `git` invocation,
//! `status`, and two-phase `preview` -> `apply` upgrades with rollback.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PluginManifest, validate_plugin_id,
};
use lyrel_protocol::session::plugins::{
    PluginSourceKind, PluginSourceStatus, PluginSummary, PluginUpdateOutcome, PluginUpdateProposal,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_json_atomic};
use crate::git_cli::{GitRunOptions, is_commit_sha, run_git, run_git_checked};
use crate::paths::plugins_dir;
use crate::plugins::sources::{
    copy_dir_contained, remove_dir_all_best_effort, validate_plugin_root_entries,
};
use crate::plugins::store::{InstalledPluginRecord, now_rfc3339};
use crate::plugins::{PluginRuntimeError, PluginRuntimeErrorCode, PluginRuntimeService};

/// Safe Git config overrides applied to every managed plugin source command.
const SAFE_GIT_SOURCE_CONFIG: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("safe.bareRepository", "explicit"),
    ("protocol.ext.allow", "never"),
];

/// Parsed and validated Git plugin source specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedGitSource {
    /// Repository URL or local path (validated against flag injection and `ext::`).
    pub repo_url: String,
    /// Optional safe relative subdirectory within the repository.
    pub subdir: Option<String>,
    /// Optional validated branch, tag, or commit ref.
    pub requested_ref: Option<String>,
    /// Canonical display/storage locator (`<repo_url>` or `<repo_url>:<subdir>`).
    pub canonical_source: String,
}

/// Sidecar metadata stored under `$LYREL_HOME/plugins/.git-sources/<id>/meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitSourceMeta {
    plugin_id: String,
    repo_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_ref: Option<String>,
    canonical_source: String,
    installed_commit: String,
}

fn git_sources_root(home: &Path) -> PathBuf {
    plugins_dir(home).join(".git-sources")
}

fn git_source_dir(home: &Path, plugin_id: &str) -> PathBuf {
    git_sources_root(home).join(plugin_id)
}

fn git_source_meta_path(home: &Path, plugin_id: &str) -> PathBuf {
    git_source_dir(home, plugin_id).join("meta.json")
}

fn git_source_repo_dir(home: &Path, plugin_id: &str) -> PathBuf {
    git_source_dir(home, plugin_id).join("repo")
}

fn read_git_meta(home: &Path, plugin_id: &str) -> Option<GitSourceMeta> {
    let bytes = read_file_with_retry(&git_source_meta_path(home, plugin_id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_git_meta(home: &Path, meta: &GitSourceMeta) -> Result<(), PluginRuntimeError> {
    let dir = git_source_dir(home, &meta.plugin_id);
    ensure_private_dir(&dir).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to create git source metadata dir: {e}"),
        )
    })?;
    write_json_atomic(&git_source_meta_path(home, &meta.plugin_id), meta).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to persist git source metadata: {e}"),
        )
    })
}

/// Parses and validates a managed Git source specifier (with optional `:subdir` and `--ref`).
pub fn parse_git_source_spec(
    raw_source: &str,
    explicit_ref: Option<&str>,
    explicit_plugin_path: Option<&str>,
) -> Result<ParsedGitSource, PluginRuntimeError> {
    let trimmed = raw_source.trim();
    if trimmed.is_empty() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git source must not be empty",
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git source must not contain control characters",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git source must not start with '-' (flag injection rejected)",
        ));
    }

    let stripped = trimmed.strip_prefix("git+").unwrap_or(trimmed);

    if stripped.starts_with('-') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git source must not start with '-' (flag injection rejected)",
        ));
    }
    if stripped.to_ascii_lowercase().starts_with("ext::") {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git ext:: transport is forbidden",
        ));
    }

    let (repo_url, inline_subdir) = split_repo_and_subdir(stripped)?;
    if repo_url.is_empty() || repo_url.starts_with('-') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "invalid git repository URL or path",
        ));
    }
    if repo_url.to_ascii_lowercase().starts_with("ext::") {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git ext:: transport is forbidden",
        ));
    }

    // Reject unsupported schemes when a URL scheme is present.
    if let Some(scheme_end) = repo_url.find("://") {
        let scheme = repo_url[..scheme_end].to_ascii_lowercase();
        if !matches!(scheme.as_str(), "https" | "http" | "ssh" | "git" | "file") {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidSource,
                format!("unsupported git source scheme '{scheme}'"),
            ));
        }
    }

    let normalized_inline = match inline_subdir {
        Some(s) => Some(validate_subdir_path(s)?),
        None => None,
    };
    let normalized_explicit = match explicit_plugin_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(validate_subdir_path(s)?),
        None => None,
    };
    let subdir = match (normalized_inline, normalized_explicit) {
        (Some(a), Some(b)) if a != b => {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidSource,
                format!("conflicting plugin subdirectory '{a}' vs pluginPath '{b}'"),
            ));
        }
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    let requested_ref = match explicit_ref.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => Some(validate_git_ref(r)?),
        None => None,
    };

    let canonical_source = match &subdir {
        Some(sub) => format!("{repo_url}:{sub}"),
        None => repo_url.to_owned(),
    };

    Ok(ParsedGitSource {
        repo_url: repo_url.to_owned(),
        subdir,
        requested_ref,
        canonical_source,
    })
}

fn split_repo_and_subdir(input: &str) -> Result<(&str, Option<&str>), PluginRuntimeError> {
    let search_start = if let Some(scheme_pos) = input.find("://") {
        let after_scheme = scheme_pos + 3;
        let rest = &input[after_scheme..];
        if input[..scheme_pos].eq_ignore_ascii_case("file") {
            // Handle `file:///C:/path/to/repo.git:subdir` on Windows.
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0] == b'/'
                && bytes[1].is_ascii_alphabetic()
                && bytes[2] == b':'
            {
                after_scheme + 3
            } else {
                after_scheme
            }
        } else {
            // Skip `host[:port]` so URL port colons are never treated as `:subdir`.
            match rest.find('/') {
                Some(slash_rel) => after_scheme + slash_rel,
                None => return Ok((input, None)),
            }
        }
    } else if input.len() >= 2
        && input.as_bytes()[0].is_ascii_alphabetic()
        && input.as_bytes()[1] == b':'
    {
        // Local Windows drive prefix (e.g. `C:\repo.git:sub/dir`).
        2
    } else {
        0
    };

    if let Some(rel_colon) = input[search_start..].find(':') {
        let split_at = search_start + rel_colon;
        let repo = &input[..split_at];
        let sub = &input[split_at + 1..];
        if sub.is_empty() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidSource,
                "git source ':subdir' must not be empty",
            ));
        }
        Ok((repo, Some(sub)))
    } else {
        Ok((input, None))
    }
}

fn validate_subdir_path(raw: &str) -> Result<String, PluginRuntimeError> {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git plugin subdirectory must be a non-empty relative path",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git plugin subdirectory must not start with '-'",
        ));
    }
    if trimmed.starts_with('/') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git plugin subdirectory must be relative, not absolute",
        ));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git plugin subdirectory must not contain a drive prefix",
        ));
    }
    let normalized = trimmed.trim_matches('/');
    if normalized.is_empty() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git plugin subdirectory must not be empty",
        ));
    }
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidSource,
                "git plugin subdirectory must not contain empty, '.', or '..' segments",
            ));
        }
    }
    Ok(normalized.to_owned())
}

fn validate_git_ref(raw: &str) -> Result<String, PluginRuntimeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git ref must not be empty",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git ref must not start with '-' (flag injection rejected)",
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            "git ref must not contain whitespace or control characters",
        ));
    }
    if trimmed.contains("..")
        || trimmed.contains("@{")
        || trimmed.contains('\\')
        || trimmed.contains('~')
        || trimmed.contains('^')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('*')
        || trimmed.contains('[')
        || trimmed.ends_with('/')
        || trimmed.ends_with(".lock")
    {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidSource,
            format!("invalid git ref '{trimmed}'"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn resolve_git_commit(
    repo_dir: &Path,
    requested_ref: Option<&str>,
) -> Result<String, PluginRuntimeError> {
    let candidates: Vec<String> = match requested_ref {
        Some(r) => {
            validate_git_ref(r)?;
            vec![
                format!("refs/remotes/origin/{r}^{{commit}}"),
                format!("refs/tags/{r}^{{commit}}"),
                format!("refs/heads/{r}^{{commit}}"),
                format!("{r}^{{commit}}"),
            ]
        }
        None => vec![
            "refs/remotes/origin/HEAD^{commit}".to_owned(),
            "HEAD^{commit}".to_owned(),
        ],
    };

    for spec in &candidates {
        let out = run_git(
            ["rev-parse", "--verify", "--quiet", spec.as_str()],
            GitRunOptions {
                cwd: Some(repo_dir),
                config_overrides: SAFE_GIT_SOURCE_CONFIG,
                ..Default::default()
            },
        )
        .map_err(|e| PluginRuntimeError::new(PluginRuntimeErrorCode::GitFailed, e.to_string()))?;
        if out.success() {
            let sha = out.stdout_lossy().trim().to_owned();
            if is_commit_sha(&sha) {
                return Ok(sha);
            }
        }
    }
    Err(PluginRuntimeError::new(
        PluginRuntimeErrorCode::GitFailed,
        format!(
            "failed to resolve git ref '{}'",
            requested_ref.unwrap_or("HEAD")
        ),
    ))
}

fn resolve_remote_latest_commit(
    repo_dir: &Path,
    requested_ref: Option<&str>,
) -> Result<String, PluginRuntimeError> {
    run_git_checked(
        ["fetch", "--tags", "--prune", "--", "origin"],
        GitRunOptions {
            cwd: Some(repo_dir),
            config_overrides: SAFE_GIT_SOURCE_CONFIG,
            ..Default::default()
        },
    )
    .map_err(|e| PluginRuntimeError::new(PluginRuntimeErrorCode::GitFailed, e.to_string()))?;

    if requested_ref.is_some() {
        return resolve_git_commit(repo_dir, requested_ref);
    }

    // Prefer remote HEAD via origin/HEAD; fall back to FETCH_HEAD.
    for spec in [
        "refs/remotes/origin/HEAD^{commit}",
        "FETCH_HEAD^{commit}",
        "refs/remotes/origin/main^{commit}",
        "refs/remotes/origin/master^{commit}",
    ] {
        if let Ok(out) = run_git(
            ["rev-parse", "--verify", "--quiet", spec],
            GitRunOptions {
                cwd: Some(repo_dir),
                config_overrides: SAFE_GIT_SOURCE_CONFIG,
                ..Default::default()
            },
        ) && out.success()
        {
            let sha = out.stdout_lossy().trim().to_owned();
            if is_commit_sha(&sha) {
                return Ok(sha);
            }
        }
    }
    Err(PluginRuntimeError::new(
        PluginRuntimeErrorCode::GitFailed,
        "failed to resolve latest remote commit",
    ))
}

fn manifest_rel_path(subdir: Option<&str>) -> String {
    match subdir {
        Some(sub) => format!("{sub}/{PLUGIN_MANIFEST_FILENAME}"),
        None => PLUGIN_MANIFEST_FILENAME.to_owned(),
    }
}

fn read_manifest_at_commit(
    repo_dir: &Path,
    commit: &str,
    subdir: Option<&str>,
) -> Result<PluginManifest, PluginRuntimeError> {
    if !is_commit_sha(commit) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::GitFailed,
            "refusing to read manifest from non-SHA revision",
        ));
    }
    let spec = format!("{commit}:{}", manifest_rel_path(subdir));
    let out = run_git_checked(
        ["show", spec.as_str()],
        GitRunOptions {
            cwd: Some(repo_dir),
            config_overrides: SAFE_GIT_SOURCE_CONFIG,
            ..Default::default()
        },
    )
    .map_err(|e| PluginRuntimeError::new(PluginRuntimeErrorCode::GitFailed, e.to_string()))?;
    let raw = String::from_utf8(out.stdout).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidManifest,
            format!("manifest at {commit} is not valid UTF-8: {e}"),
        )
    })?;
    lyrel_protocol::plugin_manifest::parse_plugin_manifest(&raw).map_err(|e| {
        let code = match e.code {
            lyrel_protocol::plugin_manifest::PluginManifestErrorCode::ProtectedBuiltinId => {
                PluginRuntimeErrorCode::ProtectedBuiltinId
            }
            _ => PluginRuntimeErrorCode::InvalidManifest,
        };
        PluginRuntimeError::new(code, e.to_string())
    })
}

fn diff_summary(
    repo_dir: &Path,
    from_commit: &str,
    to_commit: &str,
    subdir: Option<&str>,
) -> String {
    if from_commit == to_commit {
        return "Already up to date".to_owned();
    }
    let mut args = vec![
        "diff".to_owned(),
        "--stat".to_owned(),
        from_commit.to_owned(),
        to_commit.to_owned(),
    ];
    if let Some(sub) = subdir {
        args.push("--".to_owned());
        args.push(sub.to_owned());
    }
    let stat = run_git(
        args,
        GitRunOptions {
            cwd: Some(repo_dir),
            config_overrides: SAFE_GIT_SOURCE_CONFIG,
            ..Default::default()
        },
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| o.stdout_lossy().trim().to_owned())
    .unwrap_or_default();
    if stat.is_empty() {
        format!(
            "{} -> {}",
            &from_commit[..from_commit.len().min(12)],
            &to_commit[..to_commit.len().min(12)]
        )
    } else {
        stat
    }
}

fn client_bundle_changed(current: &PluginManifest, target: &PluginManifest) -> bool {
    match (&current.client, &target.client) {
        (None, None) => false,
        (Some(a), Some(b)) => {
            a.entry != b.entry
                || a.sha256 != b.sha256
                || a.api_version != b.api_version
                || a.signed != b.signed
                || a.html_frame != b.html_frame
                || a.contributions_path != b.contributions_path
                || a.contributions != b.contributions
        }
        _ => true,
    }
}

fn checkout_plugin_subdir_to_staging(
    runtime: &PluginRuntimeService,
    managed_repo: &Path,
    commit: &str,
    subdir: Option<&str>,
    plugin_id: &str,
) -> Result<(PathBuf, PluginManifest), PluginRuntimeError> {
    if !is_commit_sha(commit) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::GitFailed,
            "refusing to checkout non-SHA commit",
        ));
    }
    let base = plugins_dir(runtime.lyrel_home());
    let temp_checkout = base.join(format!(".git-stage-{plugin_id}-{}", Uuid::new_v4()));
    let staging_plugin = base.join(format!(".staging-{plugin_id}-{}", Uuid::new_v4()));

    let res = (|| -> Result<(PathBuf, PluginManifest), PluginRuntimeError> {
        run_git_checked(
            [
                "worktree",
                "add",
                "--detach",
                &temp_checkout.to_string_lossy(),
                commit,
            ],
            GitRunOptions {
                cwd: Some(managed_repo),
                config_overrides: SAFE_GIT_SOURCE_CONFIG,
                ..Default::default()
            },
        )
        .map_err(|e| PluginRuntimeError::new(PluginRuntimeErrorCode::GitFailed, e.to_string()))?;

        let canonical_checkout = fs::canonicalize(&temp_checkout).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("failed to canonicalize git staging checkout: {e}"),
            )
        })?;
        let candidate_root = match subdir {
            Some(sub) => canonical_checkout.join(sub),
            None => canonical_checkout.clone(),
        };
        let canonical_candidate = fs::canonicalize(&candidate_root).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!(
                    "plugin subdir '{}' not found in git checkout: {e}",
                    candidate_root.display()
                ),
            )
        })?;
        if !canonical_candidate.starts_with(&canonical_checkout) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                "plugin subdir escapes git checkout root via symlink",
            ));
        }
        let manifest = validate_plugin_root_entries(runtime, &canonical_candidate)?;
        copy_dir_contained(&canonical_candidate, &canonical_candidate, &staging_plugin)?;
        Ok((staging_plugin.clone(), manifest))
    })();

    let _ = run_git(
        [
            "worktree",
            "remove",
            "--force",
            &temp_checkout.to_string_lossy(),
        ],
        GitRunOptions {
            cwd: Some(managed_repo),
            config_overrides: SAFE_GIT_SOURCE_CONFIG,
            ..Default::default()
        },
    );
    remove_dir_all_best_effort(&temp_checkout);
    let _ = run_git(
        ["worktree", "prune"],
        GitRunOptions {
            cwd: Some(managed_repo),
            config_overrides: SAFE_GIT_SOURCE_CONFIG,
            ..Default::default()
        },
    );
    if res.is_err() {
        remove_dir_all_best_effort(&staging_plugin);
    }
    res
}

/// Installs a plugin from a managed Git repository (supporting `:subdir` and `--ref`).
pub fn install_git_source(
    runtime: &PluginRuntimeService,
    raw_source: &str,
    id_override: Option<&str>,
    explicit_ref: Option<&str>,
    explicit_plugin_path: Option<&str>,
) -> Result<PluginSummary, PluginRuntimeError> {
    let parsed = parse_git_source_spec(raw_source, explicit_ref, explicit_plugin_path)?;
    let base_dir = plugins_dir(runtime.lyrel_home());
    ensure_private_dir(&base_dir).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to create plugins dir: {e}"),
        )
    })?;
    let temp_repo = base_dir.join(format!(".git-clone-{}", Uuid::new_v4()));

    let res = (|| -> Result<PluginSummary, PluginRuntimeError> {
        run_git_checked(
            [
                "clone",
                "--no-checkout",
                "--",
                parsed.repo_url.as_str(),
                &temp_repo.to_string_lossy(),
            ],
            GitRunOptions {
                config_overrides: SAFE_GIT_SOURCE_CONFIG,
                ..Default::default()
            },
        )
        .map_err(|e| PluginRuntimeError::new(PluginRuntimeErrorCode::GitFailed, e.to_string()))?;

        let commit = resolve_git_commit(&temp_repo, parsed.requested_ref.as_deref())?;
        let manifest_preview =
            read_manifest_at_commit(&temp_repo, &commit, parsed.subdir.as_deref())?;

        if let Some(ov) = id_override.map(str::trim).filter(|s| !s.is_empty()) {
            validate_plugin_id(ov).map_err(|e| {
                let code = match e.code {
                    lyrel_protocol::plugin_manifest::PluginManifestErrorCode::ProtectedBuiltinId => {
                        PluginRuntimeErrorCode::ProtectedBuiltinId
                    }
                    _ => PluginRuntimeErrorCode::InvalidManifest,
                };
                PluginRuntimeError::new(code, e.to_string())
            })?;
            if ov != manifest_preview.id {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidManifest,
                    format!(
                        "override id '{ov}' does not match manifest id '{}'",
                        manifest_preview.id
                    ),
                ));
            }
        }

        if runtime.get_installed_record(&manifest_preview.id).is_some() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::AlreadyExists,
                format!("plugin '{}' is already installed", manifest_preview.id),
            ));
        }

        let (staging_plugin, manifest) = checkout_plugin_subdir_to_staging(
            runtime,
            &temp_repo,
            &commit,
            parsed.subdir.as_deref(),
            &manifest_preview.id,
        )?;
        if !manifest.is_compatible_with(runtime.host_semver()) {
            remove_dir_all_best_effort(&staging_plugin);
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{}' requires Lyrel '{}', host is '{}'",
                    manifest.id,
                    manifest.lyrel,
                    runtime.host_semver()
                ),
            ));
        }

        let plugin_id = manifest.id.clone();
        let final_repo = git_source_repo_dir(runtime.lyrel_home(), &plugin_id);
        let final_install = base_dir.join(&plugin_id);
        if let Some(parent) = final_repo.parent() {
            ensure_private_dir(parent).map_err(|e| {
                remove_dir_all_best_effort(&staging_plugin);
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::StorageError,
                    format!("failed to create git source dir: {e}"),
                )
            })?;
        }
        remove_dir_all_best_effort(&final_repo);
        if let Err(e) = fs::rename(&temp_repo, &final_repo) {
            remove_dir_all_best_effort(&staging_plugin);
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!("failed to persist managed git repo: {e}"),
            ));
        }
        remove_dir_all_best_effort(&final_install);
        if let Err(e) = fs::rename(&staging_plugin, &final_install) {
            remove_dir_all_best_effort(&staging_plugin);
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!("failed to finalize plugin install dir: {e}"),
            ));
        }

        let meta = GitSourceMeta {
            plugin_id: plugin_id.clone(),
            repo_url: parsed.repo_url,
            subdir: parsed.subdir,
            requested_ref: parsed.requested_ref,
            canonical_source: parsed.canonical_source.clone(),
            installed_commit: commit.clone(),
        };
        write_git_meta(runtime.lyrel_home(), &meta)?;

        let canonical_install = fs::canonicalize(&final_install).unwrap_or(final_install);
        let now = now_rfc3339();
        let record = InstalledPluginRecord {
            id: plugin_id,
            install_dir: canonical_install,
            source_kind: PluginSourceKind::Git,
            source: Some(parsed.canonical_source),
            source_ref: Some(commit),
            enabled: false,
            required: false,
            manifest,
            installed_at: now.clone(),
            updated_at: now,
        };
        runtime.insert_new_record(record)
    })();

    if res.is_err() {
        remove_dir_all_best_effort(&temp_repo);
    }
    res
}

/// Checks update status for managed Git plugin sources.
pub fn git_source_status(
    runtime: &PluginRuntimeService,
    plugin_id_filter: Option<&str>,
) -> Vec<PluginSourceStatus> {
    let records: Vec<InstalledPluginRecord> = runtime
        .list_installed_records()
        .into_iter()
        .filter(|r| {
            r.source_kind == PluginSourceKind::Git
                && plugin_id_filter.is_none_or(|filter| r.id == filter)
        })
        .collect();

    let mut out = Vec::with_capacity(records.len());
    for rec in records {
        let Some(meta) = read_git_meta(runtime.lyrel_home(), &rec.id) else {
            out.push(PluginSourceStatus {
                plugin_id: rec.id,
                source_kind: PluginSourceKind::Git,
                source: rec.source.unwrap_or_default(),
                current_ref: rec.source_ref,
                latest_ref: None,
                current_version: Some(rec.manifest.version),
                latest_version: None,
                update_available: false,
                error: Some("missing managed git source metadata".to_owned()),
            });
            continue;
        };
        let repo_dir = git_source_repo_dir(runtime.lyrel_home(), &rec.id);
        match resolve_remote_latest_commit(&repo_dir, meta.requested_ref.as_deref()) {
            Ok(latest_commit) => {
                let latest_version =
                    read_manifest_at_commit(&repo_dir, &latest_commit, meta.subdir.as_deref())
                        .ok()
                        .map(|m| m.version);
                let update_available = latest_commit != meta.installed_commit;
                out.push(PluginSourceStatus {
                    plugin_id: rec.id,
                    source_kind: PluginSourceKind::Git,
                    source: meta.canonical_source,
                    current_ref: Some(meta.installed_commit),
                    latest_ref: Some(latest_commit),
                    current_version: Some(rec.manifest.version),
                    latest_version,
                    update_available,
                    error: None,
                });
            }
            Err(err) => {
                out.push(PluginSourceStatus {
                    plugin_id: rec.id,
                    source_kind: PluginSourceKind::Git,
                    source: meta.canonical_source,
                    current_ref: Some(meta.installed_commit),
                    latest_ref: None,
                    current_version: Some(rec.manifest.version),
                    latest_version: None,
                    update_available: false,
                    error: Some(err.to_string()),
                });
            }
        }
    }
    out
}

/// Phase 1 of managed Git updates: builds reviewable [`PluginUpdateProposal`]s WITHOUT
/// mutating the active plugin directory or running instance.
pub fn preview_git_updates(
    runtime: &PluginRuntimeService,
    plugin_id_filter: Option<&str>,
    target: Option<&Value>,
) -> Result<Vec<PluginUpdateProposal>, PluginRuntimeError> {
    let target_ref_override = target
        .and_then(|v| v.get("ref").or_else(|| v.get("targetRef")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(r) = target_ref_override {
        validate_git_ref(r)?;
    }

    let records: Vec<InstalledPluginRecord> = runtime
        .list_installed_records()
        .into_iter()
        .filter(|r| {
            r.source_kind == PluginSourceKind::Git
                && plugin_id_filter.is_none_or(|filter| r.id == filter)
        })
        .collect();

    let mut proposals = Vec::new();
    for rec in records {
        let meta = read_git_meta(runtime.lyrel_home(), &rec.id).ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidSource,
                format!("missing managed git source metadata for '{}'", rec.id),
            )
        })?;
        let repo_dir = git_source_repo_dir(runtime.lyrel_home(), &rec.id);
        let desired_ref = target_ref_override.or(meta.requested_ref.as_deref());
        let latest_commit = resolve_remote_latest_commit(&repo_dir, desired_ref)?;
        let candidate_manifest =
            read_manifest_at_commit(&repo_dir, &latest_commit, meta.subdir.as_deref())?;
        if candidate_manifest.id != rec.id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "target manifest id '{}' does not match installed plugin '{}'",
                    candidate_manifest.id, rec.id
                ),
            ));
        }

        let summary = diff_summary(
            &repo_dir,
            &meta.installed_commit,
            &latest_commit,
            meta.subdir.as_deref(),
        );
        let bundle_changed = client_bundle_changed(&rec.manifest, &candidate_manifest);
        proposals.push(PluginUpdateProposal {
            plugin_id: rec.id,
            source: meta.canonical_source,
            current_version: Some(rec.manifest.version),
            target_version: Some(candidate_manifest.version),
            current_ref: Some(meta.installed_commit),
            target_ref: Some(latest_commit),
            summary: Some(summary),
            client_bundle_changed: Some(bundle_changed),
        });
    }
    Ok(proposals)
}

/// Phase 2 of managed Git updates: verifies each approved proposal, stages the candidate,
/// triggers atomic `reload` if active, and rolls back on failure preserving the old instance.
pub async fn apply_git_updates(
    runtime: &Arc<PluginRuntimeService>,
    raw_proposals: &[Value],
) -> Vec<PluginUpdateOutcome> {
    let mut outcomes = Vec::with_capacity(raw_proposals.len());
    for raw in raw_proposals {
        let proposal: PluginUpdateProposal = match serde_json::from_value(raw.clone()) {
            Ok(p) => p,
            Err(e) => {
                outcomes.push(PluginUpdateOutcome {
                    plugin_id: raw
                        .get("pluginId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    updated: false,
                    previous_version: None,
                    new_version: None,
                    error: Some(
                        PluginRuntimeError::new(
                            PluginRuntimeErrorCode::InvalidProposal,
                            format!("malformed update proposal: {e}"),
                        )
                        .to_wire(),
                    ),
                });
                continue;
            }
        };
        let outcome = apply_single_proposal(runtime, proposal).await;
        outcomes.push(outcome);
    }
    outcomes
}

/// Convenience direct update wrapper running `preview` followed by `apply` on changed plugins.
pub async fn update_git_sources(
    runtime: &Arc<PluginRuntimeService>,
    plugin_id_filter: Option<&str>,
) -> Result<Vec<PluginUpdateOutcome>, PluginRuntimeError> {
    let proposals = preview_git_updates(runtime, plugin_id_filter, None)?;
    let changed: Vec<Value> = proposals
        .into_iter()
        .filter(|p| p.current_ref != p.target_ref)
        .filter_map(|p| serde_json::to_value(p).ok())
        .collect();
    Ok(apply_git_updates(runtime, &changed).await)
}

async fn apply_single_proposal(
    runtime: &Arc<PluginRuntimeService>,
    proposal: PluginUpdateProposal,
) -> PluginUpdateOutcome {
    let plugin_id = proposal.plugin_id.clone();
    let Some(existing) = runtime.get_installed_record(&plugin_id) else {
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: None,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::NotFound,
                    "plugin is not installed",
                )
                .to_wire(),
            ),
        };
    };
    let prev_version = Some(existing.manifest.version.clone());

    if existing.source_kind != PluginSourceKind::Git {
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidProposal,
                    "only git-sourced plugins support managed updates",
                )
                .to_wire(),
            ),
        };
    }

    let Some(mut meta) = read_git_meta(runtime.lyrel_home(), &plugin_id) else {
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidSource,
                    "missing managed git source metadata",
                )
                .to_wire(),
            ),
        };
    };

    if proposal.source != meta.canonical_source {
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidProposal,
                    "proposal source does not match installed plugin source",
                )
                .to_wire(),
            ),
        };
    }

    let target_ref = match proposal.target_ref.as_deref() {
        Some(r) => match validate_git_ref(r) {
            Ok(valid) => valid,
            Err(err) => {
                return PluginUpdateOutcome {
                    plugin_id,
                    updated: false,
                    previous_version: prev_version,
                    new_version: None,
                    error: Some(err.to_wire()),
                };
            }
        },
        None => {
            return PluginUpdateOutcome {
                plugin_id,
                updated: false,
                previous_version: prev_version,
                new_version: None,
                error: Some(
                    PluginRuntimeError::new(
                        PluginRuntimeErrorCode::InvalidProposal,
                        "proposal is missing targetRef",
                    )
                    .to_wire(),
                ),
            };
        }
    };

    let repo_dir = git_source_repo_dir(runtime.lyrel_home(), &plugin_id);
    // Ensure target objects exist locally before resolving SHA.
    let target_commit = match resolve_git_commit(&repo_dir, Some(&target_ref)) {
        Ok(c) => c,
        Err(_) => match resolve_remote_latest_commit(&repo_dir, Some(&target_ref)) {
            Ok(c) => c,
            Err(err) => {
                return PluginUpdateOutcome {
                    plugin_id,
                    updated: false,
                    previous_version: prev_version,
                    new_version: None,
                    error: Some(err.to_wire()),
                };
            }
        },
    };

    // Stage candidate checkout in an isolated temp directory before touching active install_dir.
    let (staging_dir, candidate_manifest) = match checkout_plugin_subdir_to_staging(
        runtime,
        &repo_dir,
        &target_commit,
        meta.subdir.as_deref(),
        &plugin_id,
    ) {
        Ok(v) => v,
        Err(err) => {
            return PluginUpdateOutcome {
                plugin_id,
                updated: false,
                previous_version: prev_version,
                new_version: None,
                error: Some(err.to_wire()),
            };
        }
    };

    if candidate_manifest.id != plugin_id {
        remove_dir_all_best_effort(&staging_dir);
        let message = format!(
            "candidate manifest id '{}' does not match '{}'",
            candidate_manifest.id, plugin_id
        );
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(PluginRuntimeErrorCode::InvalidManifest, message).to_wire(),
            ),
        };
    }

    if let Some(expected_ver) = proposal.target_version.as_deref()
        && candidate_manifest.version != expected_ver
    {
        remove_dir_all_best_effort(&staging_dir);
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidProposal,
                    format!(
                        "proposal targetVersion '{expected_ver}' does not match resolved version '{}'",
                        candidate_manifest.version
                    ),
                )
                .to_wire(),
            ),
        };
    }

    if !candidate_manifest.is_compatible_with(runtime.host_semver()) {
        remove_dir_all_best_effort(&staging_dir);
        let message = format!(
            "plugin '{}' requires Lyrel '{}', host is '{}'",
            plugin_id,
            candidate_manifest.lyrel,
            runtime.host_semver()
        );
        return PluginUpdateOutcome {
            plugin_id,
            updated: false,
            previous_version: prev_version,
            new_version: None,
            error: Some(
                PluginRuntimeError::new(PluginRuntimeErrorCode::IncompatibleVersion, message)
                    .to_wire(),
            ),
        };
    }

    let base_dir = plugins_dir(runtime.lyrel_home());
    let prev_install_dir = existing.install_dir.clone();
    let new_version = candidate_manifest.version.clone();
    let should_reload = runtime.get_running_handle(&plugin_id).is_some()
        || (existing.enabled && runtime.plugins_enabled());

    if should_reload {
        // Windows-safe atomic swap: validate, build, handshake, and swap directly from
        // `staging_dir` so the previous running executable directory is never locked or moved
        // until the new instance is active and the old instance has shut down.
        match runtime
            .reload_plugin_from_dir(&plugin_id, &staging_dir, Some(target_commit.clone()))
            .await
        {
            Ok(_) => {
                meta.installed_commit = target_commit;
                let _ = write_git_meta(runtime.lyrel_home(), &meta);
                // Old instance has stopped; best-effort clean up old revision directory.
                if prev_install_dir != staging_dir {
                    remove_dir_all_best_effort(&prev_install_dir);
                }
                PluginUpdateOutcome {
                    plugin_id,
                    updated: true,
                    previous_version: prev_version,
                    new_version: Some(new_version),
                    error: None,
                }
            }
            Err(err) => {
                // Previous healthy instance & install_dir were never touched.
                remove_dir_all_best_effort(&staging_dir);
                PluginUpdateOutcome {
                    plugin_id,
                    updated: false,
                    previous_version: prev_version,
                    new_version: None,
                    error: Some(err.to_wire()),
                }
            }
        }
    } else {
        // Plugin is not running; replace directory via move-aside backup cleanly.
        let backup_dir = base_dir.join(format!(".backup-{plugin_id}-{}", Uuid::new_v4()));
        let canonical_target = base_dir.join(&plugin_id);
        let moved_prev = if prev_install_dir.exists() {
            match fs::rename(&prev_install_dir, &backup_dir) {
                Ok(()) => true,
                Err(e) => {
                    remove_dir_all_best_effort(&staging_dir);
                    return PluginUpdateOutcome {
                        plugin_id,
                        updated: false,
                        previous_version: prev_version,
                        new_version: None,
                        error: Some(
                            PluginRuntimeError::new(
                                PluginRuntimeErrorCode::StorageError,
                                format!("failed to back up existing plugin dir: {e}"),
                            )
                            .to_wire(),
                        ),
                    };
                }
            }
        } else {
            false
        };
        if let Err(e) = fs::rename(&staging_dir, &canonical_target) {
            if moved_prev {
                let _ = fs::rename(&backup_dir, &prev_install_dir);
            }
            remove_dir_all_best_effort(&staging_dir);
            return PluginUpdateOutcome {
                plugin_id,
                updated: false,
                previous_version: prev_version,
                new_version: None,
                error: Some(
                    PluginRuntimeError::new(
                        PluginRuntimeErrorCode::StorageError,
                        format!("failed to place updated plugin dir: {e}"),
                    )
                    .to_wire(),
                ),
            };
        }
        let mut updated_record = existing;
        updated_record.install_dir =
            fs::canonicalize(&canonical_target).unwrap_or(canonical_target);
        updated_record.source_ref = Some(target_commit.clone());
        updated_record.manifest = candidate_manifest;
        if let Err(err) = runtime.update_installed_record(updated_record) {
            let failed_dir = base_dir.join(format!(".failed-{plugin_id}-{}", Uuid::new_v4()));
            let _ = fs::rename(base_dir.join(&plugin_id), &failed_dir);
            if moved_prev {
                let _ = fs::rename(&backup_dir, &prev_install_dir);
            }
            remove_dir_all_best_effort(&failed_dir);
            return PluginUpdateOutcome {
                plugin_id,
                updated: false,
                previous_version: prev_version,
                new_version: None,
                error: Some(err.to_wire()),
            };
        }
        meta.installed_commit = target_commit;
        let _ = write_git_meta(runtime.lyrel_home(), &meta);
        if moved_prev {
            remove_dir_all_best_effort(&backup_dir);
        }
        PluginUpdateOutcome {
            plugin_id,
            updated: true,
            previous_version: prev_version,
            new_version: Some(new_version),
            error: None,
        }
    }
}

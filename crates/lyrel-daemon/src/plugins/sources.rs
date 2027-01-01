//! Managed plugin sources: local `directory` (`inspect` / `install`) and `git`
//! (`install` / `status` / `update` / two-phase `update.preview` -> `update.apply`).
//!
//! Security guarantees:
//! - Path canonicalization with strict traversal and symlink-escape rejection.
//! - Manifest validation (`lyrel-plugin.json`) rejecting the 21 protected built-in IDs,
//!   shell-string `build`, shell-wrapper `build[0]`, and incompatible Lyrel SemVer ranges.
//! - ALL `git` commands execute with `shell: false` via [`crate::git_cli`], never interpolate
//!   URLs/refs into shell strings, disable `protocol.ext`, and reject leading `-` flag injection.
//! - Two-phase update: `preview` produces a reviewable [`PluginUpdateProposal`] without mutating
//!   the active plugin; `apply` verifies the proposal, stages the candidate, triggers atomic
//!   `reload`, and rolls back the directory on build/validation/handshake failure so the previous
//!   healthy instance continues serving.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PluginManifest, validate_plugin_id,
};
use lyrel_protocol::session::plugins::{
    PluginDirectoryInspection, PluginSourceKind, PluginSourceStatus, PluginSummary,
    PluginUpdateOutcome, PluginUpdateProposal,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_json_atomic};
use crate::git_cli::{GitRunOptions, is_commit_sha, run_git, run_git_checked};
use crate::paths::plugins_dir;
use crate::plugins::markdown::{MAX_OVERVIEW_MARKDOWN_BYTES, sanitize_overview_markdown};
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

/// Validates and canonicalizes a local plugin directory path, rejecting traversal and symlinks
/// escaping the plugin root.
fn resolve_safe_local_dir(raw_path: &str) -> Result<PathBuf, PluginRuntimeError> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidPath,
            "plugin directory path must be non-empty and contain no NUL bytes",
        ));
    }
    let path = Path::new(raw_path.trim());
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidPath,
            "plugin directory path must not contain '..' traversal segments",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidPath,
            format!("cannot resolve plugin directory '{}': {e}", path.display()),
        )
    })?;
    if !canonical.is_dir() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidPath,
            format!("plugin path '{}' is not a directory", canonical.display()),
        ));
    }
    Ok(canonical)
}

/// Ensures `candidate` resolves strictly inside `root` (defeating symlink escapes).
///
/// On Windows, when `field == "server"` and `relative` omits `.exe`, also checks
/// `<relative>.exe` inside `root`.
fn ensure_contained_file(
    root: &Path,
    relative: &str,
    field: &str,
) -> Result<PathBuf, PluginRuntimeError> {
    let check_one = |rel: &str| -> Result<PathBuf, PluginRuntimeError> {
        let joined = root.join(rel);
        let canonical = fs::canonicalize(&joined).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("{field} '{}' cannot be resolved: {e}", joined.display()),
            )
        })?;
        if !canonical.starts_with(root) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("{field} '{}' escapes plugin directory via symlink", rel),
            ));
        }
        if !canonical.is_file() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("{field} '{}' is not a regular file", rel),
            ));
        }
        Ok(canonical)
    };

    match check_one(relative) {
        Ok(path) => Ok(path),
        Err(first_err) => {
            #[cfg(windows)]
            if field == "server" && !relative.to_ascii_lowercase().ends_with(".exe") {
                let with_exe = format!("{relative}.exe");
                if let Ok(path) = check_one(&with_exe) {
                    return Ok(path);
                }
            }
            Err(first_err)
        }
    }
}

fn validate_plugin_root_entries(
    runtime: &PluginRuntimeService,
    canonical_root: &Path,
) -> Result<PluginManifest, PluginRuntimeError> {
    let manifest_path =
        ensure_contained_file(canonical_root, PLUGIN_MANIFEST_FILENAME, "manifest")?;
    let _ = manifest_path;
    let manifest = runtime.load_and_validate_manifest_pub(canonical_root)?;
    if let Err(err) = ensure_contained_file(canonical_root, &manifest.server, "server") {
        let server_exists = canonical_root.join(&manifest.server).exists()
            || fs::symlink_metadata(canonical_root.join(&manifest.server)).is_ok();
        if manifest.build.is_none() || server_exists {
            return Err(err);
        }
    }

    if let Some(client) = &manifest.client {
        if canonical_root.join(&client.entry).exists()
            || fs::symlink_metadata(canonical_root.join(&client.entry)).is_ok()
        {
            ensure_contained_file(canonical_root, &client.entry, "client.entry")?;
        }
        if let Some(hf) = &client.html_frame
            && (canonical_root.join(&hf.entry).exists()
                || fs::symlink_metadata(canonical_root.join(&hf.entry)).is_ok())
        {
            ensure_contained_file(canonical_root, &hf.entry, "client.htmlFrame.entry")?;
        }
        if let Some(cp) = &client.contributions_path
            && (canonical_root.join(cp).exists()
                || fs::symlink_metadata(canonical_root.join(cp)).is_ok())
        {
            let resolved = ensure_contained_file(canonical_root, cp, "client.contributionsPath")?;
            let meta = fs::metadata(&resolved).map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidPath,
                    format!("client.contributionsPath '{cp}' metadata error: {e}"),
                )
            })?;
            if meta.len() > crate::plugins::MAX_CLIENT_CONTRIBUTIONS_BYTES as u64 {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidManifest,
                    format!(
                        "client.contributionsPath '{cp}' exceeds {} bytes limit",
                        crate::plugins::MAX_CLIENT_CONTRIBUTIONS_BYTES
                    ),
                ));
            }
            let raw = fs::read(&resolved).map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidManifest,
                    format!("client.contributionsPath '{cp}' read error: {e}"),
                )
            })?;
            serde_json::from_slice::<Value>(&raw).map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidManifest,
                    format!("client.contributionsPath '{cp}' invalid JSON: {e}"),
                )
            })?;
        }
    }
    if let Some(icon) = &manifest.icon
        && (canonical_root.join(icon).exists()
            || fs::symlink_metadata(canonical_root.join(icon)).is_ok())
    {
        ensure_contained_file(canonical_root, icon, "icon")?;
    }
    Ok(manifest)
}

fn read_sanitized_overview(canonical_root: &Path) -> Option<String> {
    for candidate in ["OVERVIEW.md", "overview.md", "README.md", "readme.md"] {
        let joined = canonical_root.join(candidate);
        let Ok(meta) = fs::symlink_metadata(&joined) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            // Only accept symlinks that remain inside the plugin root.
            let Ok(resolved) = fs::canonicalize(&joined) else {
                continue;
            };
            if !resolved.starts_with(canonical_root) || !resolved.is_file() {
                continue;
            }
        } else if !meta.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&joined) else {
            continue;
        };
        let slice = &bytes[..bytes.len().min(MAX_OVERVIEW_MARKDOWN_BYTES)];
        let text = String::from_utf8_lossy(slice);
        let clean = sanitize_overview_markdown(&text);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    None
}

/// Inspects a local plugin directory without installing or executing any code.
pub fn inspect_directory(
    runtime: &PluginRuntimeService,
    raw_path: &str,
) -> Result<PluginDirectoryInspection, PluginRuntimeError> {
    let canonical_root = resolve_safe_local_dir(raw_path)?;
    let manifest = validate_plugin_root_entries(runtime, &canonical_root)?;
    let mut warnings = Vec::new();
    if !manifest.is_compatible_with(runtime.host_semver()) {
        warnings.push(format!(
            "plugin requires Lyrel '{}', host is '{}'",
            manifest.lyrel,
            runtime.host_semver()
        ));
    }
    if manifest.build.is_some()
        && ensure_contained_file(&canonical_root, &manifest.server, "server").is_err()
    {
        warnings.push(format!(
            "server binary '{}' is not yet built; build step will run before starting",
            manifest.server
        ));
    }
    let overview_markdown = read_sanitized_overview(&canonical_root);
    Ok(PluginDirectoryInspection {
        path: canonical_root.to_string_lossy().into_owned(),
        id: manifest.id,
        version: manifest.version,
        name: manifest.name,
        description: manifest.description,
        lyrel: manifest.lyrel,
        server: manifest.server,
        has_client: manifest.client.is_some(),
        has_build: manifest.build.is_some(),
        overview_markdown,
        permissions: manifest.permissions,
        warnings,
    })
}

/// Safely installs a plugin from a local directory into `$LYREL_HOME/plugins/<id>`.
///
/// Always installs with `enabled: false` and `required: false`.
pub fn install_directory(
    runtime: &PluginRuntimeService,
    raw_path: &str,
    id_override: Option<&str>,
) -> Result<PluginSummary, PluginRuntimeError> {
    let canonical_root = resolve_safe_local_dir(raw_path)?;
    let manifest = validate_plugin_root_entries(runtime, &canonical_root)?;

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
        if ov != manifest.id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "override id '{ov}' does not match manifest id '{}'",
                    manifest.id
                ),
            ));
        }
    }

    if !manifest.is_compatible_with(runtime.host_semver()) {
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

    if runtime.get_installed_record(&manifest.id).is_some() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::AlreadyExists,
            format!("plugin '{}' is already installed", manifest.id),
        ));
    }

    let base_dir = plugins_dir(runtime.lyrel_home());
    ensure_private_dir(&base_dir).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to create plugins directory: {e}"),
        )
    })?;
    let staging = base_dir.join(format!(".staging-{}-{}", manifest.id, Uuid::new_v4()));
    let dest = base_dir.join(&manifest.id);

    if let Err(err) = copy_dir_contained(&canonical_root, &canonical_root, &staging) {
        remove_dir_all_best_effort(&staging);
        return Err(err);
    }
    if let Err(err) = rewrite_copied_cargo_manifest_paths(&canonical_root, &staging) {
        remove_dir_all_best_effort(&staging);
        return Err(err);
    }
    if dest.exists() {
        remove_dir_all_best_effort(&dest);
    }
    if let Err(e) = fs::rename(&staging, &dest) {
        remove_dir_all_best_effort(&staging);
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to finalize plugin install dir: {e}"),
        ));
    }

    let canonical_dest = fs::canonicalize(&dest).unwrap_or_else(|_| dest.clone());
    let cleanup_dest = canonical_dest.clone();
    let now = now_rfc3339();
    let record = InstalledPluginRecord {
        id: manifest.id.clone(),
        install_dir: canonical_dest,
        source_kind: PluginSourceKind::Directory,
        source: Some(canonical_root.to_string_lossy().into_owned()),
        source_ref: None,
        enabled: false,
        required: false,
        manifest,
        installed_at: now.clone(),
        updated_at: now,
    };
    match runtime.insert_new_record(record) {
        Ok(summary) => Ok(summary),
        Err(err) => {
            remove_dir_all_best_effort(&cleanup_dest);
            Err(err)
        }
    }
}

fn to_toml_forward_slash_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    stripped.replace('\\', "/")
}

fn strip_toml_comment_outside_quotes(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_double = false;
    let mut in_single = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => return &line[..i],
                _ => {}
            }
        }
        i += 1;
    }
    line
}

fn is_cargo_dependency_section(section: &str) -> bool {
    let s = section.trim();
    if matches!(
        s,
        "dependencies" | "dev-dependencies" | "build-dependencies" | "workspace.dependencies"
    ) {
        return true;
    }
    if s.starts_with("dependencies.")
        || s.starts_with("dev-dependencies.")
        || s.starts_with("build-dependencies.")
        || s.starts_with("workspace.dependencies.")
        || s.starts_with("patch.")
    {
        return true;
    }
    if s.starts_with("target.") {
        return s.ends_with(".dependencies")
            || s.ends_with(".dev-dependencies")
            || s.ends_with(".build-dependencies")
            || s.contains(".dependencies.")
            || s.contains(".dev-dependencies.")
            || s.contains(".build-dependencies.");
    }
    false
}

fn parse_toml_string_literal(
    s: &str,
    open_idx: usize,
) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let quote = *bytes.get(open_idx)?;
    if quote == b'\'' {
        // Basic literal string `'...'` (skip multiline `'''` to be conservative).
        if bytes.get(open_idx + 1) == Some(&b'\'') {
            return None;
        }
        let rest = &s[open_idx + 1..];
        let close_rel = rest.find('\'')?;
        let val = rest[..close_rel].to_string();
        return Some((val, open_idx + 1 + close_rel + 1));
    }
    if quote == b'"' {
        // Basic string `"..."` (skip multiline `"""`).
        if bytes.get(open_idx + 1) == Some(&b'"') {
            return None;
        }
        let mut out = String::new();
        let mut i = open_idx + 1;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' {
                let next = *bytes.get(i + 1)?;
                match next {
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => {
                        out.push('\\');
                        out.push(next as char);
                    }
                }
                i += 2;
                continue;
            }
            if b == b'"' {
                return Some((out, i + 1));
            }
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn rewrite_cargo_toml_line(
    body: &str,
    source_root: &Path,
    dest_dir: &Path,
) -> Result<Option<String>, PluginRuntimeError> {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut changed = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'#' {
            out.push_str(&body[i..]);
            break;
        }
        if b == b'"' || b == b'\'' {
            if let Some((_, end_idx)) = parse_toml_string_literal(body, i) {
                out.push_str(&body[i..end_idx]);
                i = end_idx;
                continue;
            }
            let ch = body[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let at_boundary = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'{' | b',' | b'.');
        if at_boundary && body[i..].starts_with("path") {
            let after_key = i + 4;
            let next_ok = bytes
                .get(after_key)
                .map(|c| matches!(c, b' ' | b'\t' | b'='))
                .unwrap_or(false);
            if next_ok {
                let mut eq_idx = after_key;
                while eq_idx < bytes.len() && matches!(bytes[eq_idx], b' ' | b'\t') {
                    eq_idx += 1;
                }
                if bytes.get(eq_idx) == Some(&b'=') {
                    let mut val_idx = eq_idx + 1;
                    while val_idx < bytes.len() && matches!(bytes[val_idx], b' ' | b'\t') {
                        val_idx += 1;
                    }
                    if let Some((raw_rel, end_idx)) = parse_toml_string_literal(body, val_idx) {
                        let rel_path = Path::new(&raw_rel);
                        if !raw_rel.is_empty()
                            && rel_path.is_relative()
                            && !dest_dir.join(rel_path).exists()
                        {
                            let candidate = source_root.join(rel_path);
                            if candidate.exists() {
                                let canonical_target = fs::canonicalize(&candidate).map_err(|e| {
                                    PluginRuntimeError::new(
                                        PluginRuntimeErrorCode::InvalidPath,
                                        format!(
                                            "failed to canonicalize Cargo path dependency '{}': {e}",
                                            candidate.display()
                                        ),
                                    )
                                })?;
                                let abs_forward = to_toml_forward_slash_path(&canonical_target)
                                    .replace('"', "\\\"");
                                out.push_str(&body[i..val_idx]);
                                out.push('"');
                                out.push_str(&abs_forward);
                                out.push('"');
                                i = end_idx;
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        let ch = body[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    if changed { Ok(Some(out)) } else { Ok(None) }
}

/// Rewrites broken relative `path = "..."` Cargo dependencies inside a copied
/// plugin's `Cargo.toml` to canonical forward-slash absolute paths resolved
/// against the original `source_root` (never modifying `source_root`).
fn rewrite_copied_cargo_manifest_paths(
    source_root: &Path,
    dest_dir: &Path,
) -> Result<(), PluginRuntimeError> {
    let dest_cargo = dest_dir.join("Cargo.toml");
    if !dest_cargo.is_file() {
        return Ok(());
    }
    let content = fs::read_to_string(&dest_cargo).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to read copied Cargo.toml '{}': {e}", dest_cargo.display()),
        )
    })?;

    let mut out = String::with_capacity(content.len());
    let mut modified = false;
    let mut in_deps_section = false;

    for raw_line in content.split_inclusive('\n') {
        let (body, ending) = if let Some(stripped) = raw_line.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = raw_line.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (raw_line, "")
        };

        let no_comment = strip_toml_comment_outside_quotes(body).trim();
        if no_comment.starts_with('[') && !no_comment.starts_with("[[") && no_comment.ends_with(']')
        {
            let inner = &no_comment[1..no_comment.len() - 1];
            in_deps_section = is_cargo_dependency_section(inner);
            out.push_str(raw_line);
            continue;
        }

        if in_deps_section
            && let Some(rewritten) = rewrite_cargo_toml_line(body, source_root, dest_dir)?
        {
            out.push_str(&rewritten);
            out.push_str(ending);
            modified = true;
            continue;
        }
        out.push_str(raw_line);
    }

    if modified {
        fs::write(&dest_cargo, out).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!("failed to write Cargo.toml '{}': {e}", dest_cargo.display()),
            )
        })?;
    }
    Ok(())
}

fn copy_dir_contained(root: &Path, src: &Path, dst: &Path) -> Result<(), PluginRuntimeError> {
    fs::create_dir_all(dst).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to create staging dir '{}': {e}", dst.display()),
        )
    })?;
    let entries = fs::read_dir(src).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::InvalidPath,
            format!("failed to read directory '{}': {e}", src.display()),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("failed to read directory entry: {e}"),
            )
        })?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let child_src = entry.path();
        let child_dst = dst.join(&name);
        let meta = fs::symlink_metadata(&child_src).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!("failed to stat '{}': {e}", child_src.display()),
            )
        })?;
        if meta.file_type().is_symlink() {
            let resolved = fs::canonicalize(&child_src).map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidPath,
                    format!(
                        "broken symlink '{}' in plugin directory: {e}",
                        child_src.display()
                    ),
                )
            })?;
            if !resolved.starts_with(root) {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::InvalidPath,
                    format!(
                        "symlink '{}' escapes plugin root directory",
                        child_src.display()
                    ),
                ));
            }
            if resolved.is_dir() {
                copy_dir_contained(root, &resolved, &child_dst)?;
            } else {
                copy_file_preserving_mode(&resolved, &child_dst)?;
            }
        } else if meta.is_dir() {
            copy_dir_contained(root, &child_src, &child_dst)?;
        } else if meta.is_file() {
            copy_file_preserving_mode(&child_src, &child_dst)?;
        }
    }
    Ok(())
}

fn copy_file_preserving_mode(src: &Path, dst: &Path) -> Result<(), PluginRuntimeError> {
    fs::copy(src, dst).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!("failed to copy '{}': {e}", src.display()),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(src) {
            let perms = fs::Permissions::from_mode(meta.permissions().mode());
            let _ = fs::set_permissions(dst, perms);
        }
    }
    Ok(())
}

fn remove_dir_all_best_effort(path: &Path) {
    if !path.exists() {
        return;
    }
    clear_readonly_recursive(path);
    let _ = fs::remove_dir_all(path);
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(perms.mode() | 0o200);
        }
        #[cfg(not(unix))]
        {
            // Non-Unix (Windows): clears read-only attribute on git packfiles before removal.
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
        }
        let _ = fs::set_permissions(path, perms);
    }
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

//! Managed plugin sources: local `directory` (`inspect` / `install`) and re-exports of
//! the managed `git` source installer (`install` / `status` / `update` / two-phase
//! `update.preview` -> `update.apply`).

use std::fs;
use std::path::{Component, Path, PathBuf};

use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PluginManifest, validate_plugin_id,
};
use lyrel_protocol::session::plugins::{
    PluginDirectoryInspection, PluginSourceKind, PluginSummary,
};
use serde_json::Value;
use uuid::Uuid;

use crate::atomic_fs::ensure_private_dir;
use crate::paths::plugins_dir;
use crate::plugins::cargo_manifest_rewriter::rewrite_copied_cargo_manifest_paths;
use crate::plugins::markdown::{MAX_OVERVIEW_MARKDOWN_BYTES, sanitize_overview_markdown};
use crate::plugins::store::{InstalledPluginRecord, now_rfc3339};
use crate::plugins::{PluginRuntimeError, PluginRuntimeErrorCode, PluginRuntimeService};

pub use crate::plugins::git_source_installer::{
    ParsedGitSource, apply_git_updates, git_source_status, install_git_source,
    parse_git_source_spec, preview_git_updates, update_git_sources,
};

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

pub(super) fn validate_plugin_root_entries(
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

pub(super) fn copy_dir_contained(
    root: &Path,
    src: &Path,
    dst: &Path,
) -> Result<(), PluginRuntimeError> {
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

pub(super) fn remove_dir_all_best_effort(path: &Path) {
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

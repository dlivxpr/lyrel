//! Persisted Project registry under `$LYREL_HOME/projects/projects.json` via `atomic_fs`.
//!
//! Assigns deterministic stable local IDs of the exact form `prj_<16 lowercase hex>`, persists a
//! normalized Git remote `projectKey` equivalence key for cross-Host grouping, and stores custom
//! project icons safely under `$LYREL_HOME/projects/icons/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use crate::atomic_fs::{read_file_with_retry, write_file_atomic, write_json_atomic};
use crate::file_guard::{relative_inside_root, resolve_best_effort};
use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git};

/// Maximum permitted size for a custom project icon file (`5 MiB`).
pub const MAX_PROJECT_ICON_BYTES: usize = 5 * 1024 * 1024;

/// Strictly allowlisted custom project icon extensions (lowercase, without leading dot).
pub const ALLOWED_ICON_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "ico", "svg"];

/// Persisted metadata for one registered Project directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    /// Stable local project ID (`prj_<16 hex>`).
    pub project_id: String,
    /// Canonical normalized root path on disk.
    pub root_path: String,
    /// Default display name derived from the directory basename.
    pub display_name: String,
    /// Optional user-configured custom display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    /// Normalized Git remote equivalence key used to group logical Projects across Hosts.
    /// Consumers must treat this as opaque and must not re-parse or re-derive it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// Safe filename (inside `$LYREL_HOME/projects/icons/`) for a custom project icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_icon: Option<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last update timestamp.
    pub updated_at: String,
}

/// Binary payload and metadata returned when reading a custom project icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectIconData {
    /// Safe stored filename (`prj_<16 hex>.<ext>`).
    pub file_name: String,
    /// Validated lowercase extension without leading dot.
    pub extension: String,
    /// MIME type corresponding to `extension`.
    pub mime_type: &'static str,
    /// Raw icon bytes.
    pub bytes: Vec<u8>,
}

/// Errors produced by [`ProjectRegistry`].
#[derive(Debug, Error)]
pub enum ProjectError {
    /// Target directory does not exist or is not a directory.
    #[error("project directory does not exist or is not a directory: {0}")]
    InvalidDirectory(String),
    /// Referenced project ID does not exist in the registry.
    #[error("project not found: {0}")]
    NotFound(String),
    /// Invalid custom icon ID, extension, path, or payload size.
    #[error("invalid project icon: {0}")]
    InvalidIcon(String),
    /// Atomic filesystem error.
    #[error("project registry storage error: {0}")]
    Storage(#[from] crate::atomic_fs::AtomicFsError),
    /// Corrupt registry JSON file.
    #[error("project registry file is invalid JSON: {0}")]
    Corrupt(String),
}

/// Validates that `id` matches `prj_<16 lowercase hex>`.
pub fn is_valid_project_id(id: &str) -> bool {
    let Some(hex) = id.strip_prefix("prj_") else {
        return false;
    };
    hex.len() == 16
        && hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Deterministically derives a stable `prj_<16 hex>` ID from a normalized directory path.
pub fn derive_project_id(root_path: &Path) -> String {
    let normalized = normalize_path_identity(root_path);
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(20);
    out.push_str("prj_");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Returns the persisted registry file path (`$LYREL_HOME/projects/projects.json`).
pub fn projects_file_path(home: &Path) -> PathBuf {
    home.join("projects").join("projects.json")
}

/// Returns the custom project icons directory (`$LYREL_HOME/projects/icons`).
pub fn project_icons_dir(home: &Path) -> PathBuf {
    home.join("projects").join("icons")
}

/// Normalizes a Git remote URL into a canonical cross-**Host** `projectKey` (`host[:port]/owner/repo`).
///
/// Returns `None` for local filesystem paths (`file://`, absolute paths), malformed URLs, or paths
/// containing traversal segments (`..`) or whitespace/control characters.
pub fn normalize_git_remote_project_key(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || trimmed.contains('\\')
    {
        return None;
    }

    // Reject obvious local Windows drive paths (`C:/...`) or POSIX absolute paths (`/repo`).
    if trimmed.starts_with('/') {
        return None;
    }
    if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return None;
    }

    let (scheme, host, port, raw_path) = if let Some(scheme_pos) = trimmed.find("://") {
        let scheme = trimmed[..scheme_pos].to_ascii_lowercase();
        let supported = matches!(
            scheme.as_str(),
            "https" | "http" | "ssh" | "git" | "git+ssh" | "git+https"
        );
        if !supported {
            return None;
        }
        // Reject raw traversal segments before `Url::parse` normalizes them away.
        let after_scheme = &trimmed[scheme_pos + 3..];
        let raw_before_parse = after_scheme.split_once('/').map(|(_, p)| p).unwrap_or("");
        if raw_before_parse
            .split('/')
            .any(|seg| seg == ".." || seg == ".")
        {
            return None;
        }
        // Normalize `git+ssh://` -> `ssh://` and `git+https://` -> `https://` for `url::Url`.
        let parse_url = match scheme.as_str() {
            "git+ssh" => format!("ssh://{after_scheme}"),
            "git+https" => format!("https://{after_scheme}"),
            _ => trimmed.to_owned(),
        };
        let parsed = Url::parse(&parse_url).ok()?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let port = parsed.port();
        let path = parsed.path().to_owned();
        (scheme, host, port, path)
    } else if let Some((authority, path)) = trimmed.split_once(':') {
        // SCP-like SSH syntax: `[user@]host:owner/repo.git`.
        if path.is_empty() || path.starts_with('/') {
            return None;
        }
        let host = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority)
            .trim()
            .to_ascii_lowercase();
        if host.is_empty() || host.contains('/') {
            return None;
        }
        ("ssh".to_owned(), host, None, path.to_owned())
    } else {
        return None;
    };

    let host_clean = host.trim_end_matches('.');
    if host_clean.is_empty() || host_clean.contains("..") {
        return None;
    }

    let is_default_port = matches!(
        (scheme.as_str(), port),
        ("ssh" | "git+ssh", Some(22))
            | ("https" | "git+https", Some(443))
            | ("http", Some(80))
            | ("git", Some(9418))
    );
    let authority = match port {
        Some(p) if !is_default_port => format!("{host_clean}:{p}"),
        _ => host_clean.to_owned(),
    };

    let mut path_norm = raw_path.trim_matches('/').to_ascii_lowercase();
    if let Some(stripped) = path_norm.strip_suffix(".git") {
        path_norm = stripped.trim_end_matches('/').to_owned();
    }
    if path_norm.is_empty() {
        return None;
    }
    let segments: Vec<&str> = path_norm.split('/').collect();
    if segments
        .iter()
        .any(|seg| seg.is_empty() || *seg == "." || *seg == "..")
    {
        return None;
    }

    Some(format!("{authority}/{}", segments.join("/")))
}

/// Detects the normalized Git remote `projectKey` for `root_path` via safe `git` CLI inspection.
///
/// Prefers the `origin` remote; falls back to the first lexically ordered remote whose URL
/// normalizes to a cross-**Host** equivalence key.
pub fn detect_project_key(root_path: &Path) -> Option<String> {
    if !root_path.is_dir() {
        return None;
    }
    let origin = run_git(
        ["config", "--get", "remote.origin.url"],
        GitRunOptions {
            cwd: Some(root_path),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok();
    if let Some(out) = origin
        && out.success()
        && let Some(key) = normalize_git_remote_project_key(&out.stdout_lossy())
    {
        return Some(key);
    }

    let remotes_out = run_git(
        ["remote"],
        GitRunOptions {
            cwd: Some(root_path),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !remotes_out.success() {
        return None;
    }
    let mut names: Vec<String> = remotes_out
        .stdout_lossy()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "origin")
        .map(str::to_owned)
        .collect();
    names.sort();
    for name in names {
        let cfg_key = format!("remote.{name}.url");
        if let Ok(out) = run_git(
            ["config", "--get", &cfg_key],
            GitRunOptions {
                cwd: Some(root_path),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        ) && out.success()
            && let Some(key) = normalize_git_remote_project_key(&out.stdout_lossy())
        {
            return Some(key);
        }
    }
    None
}

/// Groups projects by their persisted opaque `projectKey` without re-parsing remote URLs.
pub fn group_by_project_key(projects: &[ProjectRecord]) -> BTreeMap<String, Vec<&ProjectRecord>> {
    let mut grouped: BTreeMap<String, Vec<&ProjectRecord>> = BTreeMap::new();
    for project in projects {
        if let Some(key) = project.project_key.as_deref()
            && !key.is_empty()
        {
            grouped.entry(key.to_owned()).or_default().push(project);
        }
    }
    grouped
}

/// Validates and normalizes a custom project icon extension (rejecting dots, separators, and
/// extensions outside [`ALLOWED_ICON_EXTENSIONS`]).
pub fn validate_icon_extension(extension: &str) -> Result<&'static str, ProjectError> {
    if extension.is_empty()
        || extension.contains('.')
        || extension.contains('/')
        || extension.contains('\\')
        || extension.contains('\0')
    {
        return Err(ProjectError::InvalidIcon(format!(
            "disallowed icon extension '{extension}'"
        )));
    }
    let lower = extension.to_ascii_lowercase();
    ALLOWED_ICON_EXTENSIONS
        .iter()
        .copied()
        .find(|allowed| *allowed == lower)
        .ok_or_else(|| {
            ProjectError::InvalidIcon(format!("unsupported icon extension '{extension}'"))
        })
}

/// Returns the MIME type corresponding to a validated lowercase icon extension.
pub fn icon_mime_type(extension: &str) -> &'static str {
    match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Thread-safe Project registry persisted atomically to `$LYREL_HOME/projects/projects.json`.
pub struct ProjectRegistry {
    file_path: PathBuf,
    icons_dir: PathBuf,
    records: Mutex<BTreeMap<String, ProjectRecord>>,
}

impl ProjectRegistry {
    /// Loads (or initializes empty) the Project registry from `$LYREL_HOME/projects/projects.json`.
    pub fn open(home: PathBuf) -> Result<Self, ProjectError> {
        let file_path = projects_file_path(&home);
        let icons_dir = project_icons_dir(&home);
        let records = match read_file_with_retry(&file_path) {
            Ok(bytes) => {
                let list: Vec<ProjectRecord> = serde_json::from_slice(&bytes)
                    .map_err(|e| ProjectError::Corrupt(e.to_string()))?;
                list.into_iter()
                    .map(|r| (r.project_id.clone(), r))
                    .collect()
            }
            Err(crate::atomic_fs::AtomicFsError::Io(err))
                if err.kind() == std::io::ErrorKind::NotFound =>
            {
                BTreeMap::new()
            }
            Err(err) => return Err(ProjectError::Storage(err)),
        };
        Ok(Self {
            file_path,
            icons_dir,
            records: Mutex::new(records),
        })
    }

    /// Returns the custom project icons directory managed by this registry.
    pub fn icons_dir(&self) -> &Path {
        &self.icons_dir
    }

    /// Registers `cwd` (or returns the existing record with the same stable `prj_<16 hex>` ID).
    pub fn add_or_open(&self, cwd: &Path) -> Result<ProjectRecord, ProjectError> {
        if !cwd.is_dir() {
            return Err(ProjectError::InvalidDirectory(cwd.display().to_string()));
        }
        let resolved = resolve_best_effort(cwd);
        let project_id = derive_project_id(&resolved);
        let root_path = resolved.to_string_lossy().into_owned();
        let display_name = resolved
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| root_path.clone());
        let detected_key = detect_project_key(&resolved);

        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get_mut(&project_id) {
            // Keep `project_id` and `display_name` strictly stable; populate missing `projectKey`.
            if existing.project_key.is_none() && detected_key.is_some() {
                existing.project_key = detected_key;
                existing.updated_at = now_iso();
                let updated = existing.clone();
                self.persist_locked(&guard)?;
                return Ok(updated);
            }
            return Ok(existing.clone());
        }
        let now = now_iso();
        let rec = ProjectRecord {
            project_id: project_id.clone(),
            root_path,
            display_name,
            custom_name: None,
            project_key: detected_key,
            custom_icon: None,
            created_at: now.clone(),
            updated_at: now,
        };
        guard.insert(project_id, rec.clone());
        self.persist_locked(&guard)?;
        Ok(rec)
    }

    /// Re-detects and persists a project's normalized Git remote `projectKey`.
    pub fn refresh_project_key(&self, project_id: &str) -> Result<ProjectRecord, ProjectError> {
        let root = {
            let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .get(project_id)
                .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
            PathBuf::from(&rec.root_path)
        };
        let detected_key = detect_project_key(&root);
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let rec = guard
            .get_mut(project_id)
            .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
        if rec.project_key != detected_key {
            rec.project_key = detected_key;
            rec.updated_at = now_iso();
            let updated = rec.clone();
            self.persist_locked(&guard)?;
            return Ok(updated);
        }
        Ok(rec.clone())
    }

    /// Lists all registered projects sorted deterministically by `project_id`.
    pub fn list(&self) -> Vec<ProjectRecord> {
        let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().cloned().collect()
    }

    /// Looks up a project by `project_id`.
    pub fn get(&self, project_id: &str) -> Option<ProjectRecord> {
        let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(project_id).cloned()
    }

    /// Sets or clears a project's custom display name.
    pub fn rename(
        &self,
        project_id: &str,
        custom_name: Option<String>,
    ) -> Result<ProjectRecord, ProjectError> {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let rec = guard
            .get_mut(project_id)
            .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
        rec.custom_name = custom_name.and_then(|s| {
            let t = s.trim().to_owned();
            if t.is_empty() { None } else { Some(t) }
        });
        rec.updated_at = now_iso();
        let updated = rec.clone();
        self.persist_locked(&guard)?;
        Ok(updated)
    }

    /// Validates and atomically stores a custom project icon under `$LYREL_HOME/projects/icons/`.
    pub fn set_custom_icon(
        &self,
        project_id: &str,
        extension: &str,
        bytes: &[u8],
    ) -> Result<ProjectRecord, ProjectError> {
        if !is_valid_project_id(project_id) {
            return Err(ProjectError::InvalidIcon(format!(
                "invalid project id '{project_id}'"
            )));
        }
        let ext = validate_icon_extension(extension)?;
        if bytes.is_empty() {
            return Err(ProjectError::InvalidIcon(
                "icon payload must not be empty".to_owned(),
            ));
        }
        if bytes.len() > MAX_PROJECT_ICON_BYTES {
            return Err(ProjectError::InvalidIcon(format!(
                "icon payload exceeds {} byte limit",
                MAX_PROJECT_ICON_BYTES
            )));
        }
        if ext == "svg" {
            validate_svg_payload(bytes)?;
        }

        let file_name = format!("{project_id}.{ext}");
        let target_path = self.safe_icon_path(&file_name)?;

        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let (prev_icon, prev_updated_at) = {
            let rec = guard
                .get(project_id)
                .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
            (rec.custom_icon.clone(), rec.updated_at.clone())
        };

        write_file_atomic(&target_path, bytes)?;

        let is_new_file = prev_icon.as_deref() != Some(file_name.as_str());
        let updated = {
            let rec = guard
                .get_mut(project_id)
                .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
            rec.custom_icon = Some(file_name.clone());
            rec.updated_at = now_iso();
            rec.clone()
        };

        if let Err(err) = self.persist_locked(&guard) {
            if let Some(rec) = guard.get_mut(project_id) {
                rec.custom_icon = prev_icon;
                rec.updated_at = prev_updated_at;
            }
            if is_new_file {
                let _ = fs::remove_file(&target_path);
            }
            return Err(err);
        }

        if let Some(prev) = prev_icon
            && prev != file_name
        {
            self.remove_icon_file_best_effort(&prev);
        }

        Ok(updated)
    }

    /// Safely reads a project's stored custom icon, rejecting traversal or symlink escapes.
    pub fn read_custom_icon(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectIconData>, ProjectError> {
        if !is_valid_project_id(project_id) {
            return Err(ProjectError::InvalidIcon(format!(
                "invalid project id '{project_id}'"
            )));
        }
        let file_name = {
            let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .get(project_id)
                .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
            let Some(name) = rec.custom_icon.clone() else {
                return Ok(None);
            };
            name
        };

        let target_path = self.safe_icon_path(&file_name)?;
        let ext = file_name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .ok_or_else(|| ProjectError::InvalidIcon("stored icon lacks extension".to_owned()))?;
        let valid_ext = validate_icon_extension(&ext)?;

        let bytes = match read_file_with_retry(&target_path) {
            Ok(b) => b,
            Err(crate::atomic_fs::AtomicFsError::Io(err))
                if err.kind() == std::io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(err) => return Err(ProjectError::Storage(err)),
        };

        Ok(Some(ProjectIconData {
            file_name,
            extension: valid_ext.to_owned(),
            mime_type: icon_mime_type(valid_ext),
            bytes,
        }))
    }

    /// Clears a project's custom icon reference and deletes the stored icon file best-effort.
    pub fn clear_custom_icon(&self, project_id: &str) -> Result<ProjectRecord, ProjectError> {
        if !is_valid_project_id(project_id) {
            return Err(ProjectError::InvalidIcon(format!(
                "invalid project id '{project_id}'"
            )));
        }
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let rec = guard
            .get_mut(project_id)
            .ok_or_else(|| ProjectError::NotFound(project_id.to_owned()))?;
        if let Some(prev) = rec.custom_icon.take() {
            self.remove_icon_file_best_effort(&prev);
            rec.updated_at = now_iso();
            let updated = rec.clone();
            self.persist_locked(&guard)?;
            return Ok(updated);
        }
        Ok(rec.clone())
    }

    /// Removes a project entry from the registry WITHOUT touching the project directory on disk.
    /// Any stored custom icon under `$LYREL_HOME/projects/icons/` is cleaned up best-effort.
    pub fn remove(&self, project_id: &str) -> Result<bool, ProjectError> {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let Some(removed_rec) = guard.remove(project_id) else {
            return Ok(false);
        };
        if let Some(icon_name) = removed_rec.custom_icon {
            self.remove_icon_file_best_effort(&icon_name);
        }
        self.persist_locked(&guard)?;
        Ok(true)
    }

    fn safe_icon_path(&self, file_name: &str) -> Result<PathBuf, ProjectError> {
        if file_name.is_empty()
            || file_name.starts_with('.')
            || file_name.contains('/')
            || file_name.contains('\\')
            || file_name.contains('\0')
            || file_name.contains("..")
        {
            return Err(ProjectError::InvalidIcon(format!(
                "unsafe icon file name '{file_name}'"
            )));
        }
        let Some((stem, ext)) = file_name.rsplit_once('.') else {
            return Err(ProjectError::InvalidIcon(format!(
                "icon file name missing extension '{file_name}'"
            )));
        };
        if !is_valid_project_id(stem) {
            return Err(ProjectError::InvalidIcon(format!(
                "icon file name does not match a valid project id '{file_name}'"
            )));
        }
        let _ = validate_icon_extension(ext)?;

        let target = self.icons_dir.join(file_name);
        let resolved_dir = resolve_best_effort(&self.icons_dir);
        let resolved_target = resolve_best_effort(&target);
        if relative_inside_root(&resolved_dir, &resolved_target).is_none() {
            return Err(ProjectError::InvalidIcon(format!(
                "icon path escapes icons directory '{file_name}'"
            )));
        }
        if is_symlink_or_reparse(&target) {
            return Err(ProjectError::InvalidIcon(format!(
                "refusing symlink icon path '{file_name}'"
            )));
        }
        Ok(target)
    }

    fn remove_icon_file_best_effort(&self, file_name: &str) {
        if let Ok(path) = self.safe_icon_path(file_name) {
            let _ = fs::remove_file(path);
        }
    }

    fn persist_locked(&self, guard: &BTreeMap<String, ProjectRecord>) -> Result<(), ProjectError> {
        let list: Vec<&ProjectRecord> = guard.values().collect();
        write_json_atomic(&self.file_path, &list)?;
        Ok(())
    }
}

fn is_xml_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')
}

fn local_xml_name(name: &str) -> &str {
    name.rsplit_once(':').map(|(_, l)| l).unwrap_or(name)
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let Some(semi) = after_amp.find(';') else {
            out.push('&');
            rest = after_amp;
            continue;
        };
        let entity = &after_amp[..semi];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after_amp[semi + 1..];
        } else {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    out
}

fn validate_svg_attr(attr_name: &str, raw_value: &str) -> Result<(), ProjectError> {
    let name_lower = attr_name.to_ascii_lowercase();
    let local_name = local_xml_name(&name_lower);
    if local_name.len() > 2 && local_name.starts_with("on") {
        return Err(ProjectError::InvalidIcon(format!(
            "SVG event handler attribute '{attr_name}' is forbidden"
        )));
    }

    let decoded = decode_xml_entities(raw_value);
    let compact: String = decoded
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase();

    if compact.contains("javascript:")
        || compact.contains("vbscript:")
        || compact.contains("data:text/html")
    {
        return Err(ProjectError::InvalidIcon(format!(
            "SVG attribute '{attr_name}' contains forbidden URI scheme"
        )));
    }

    if local_name == "href" {
        let trimmed = decoded.trim();
        if !trimmed.starts_with('#') {
            return Err(ProjectError::InvalidIcon(format!(
                "SVG attribute '{attr_name}' may only reference local '#fragment' targets"
            )));
        }
    }

    // Check every `url(...)` reference inside attribute values (e.g. `fill`, `style`, `clip-path`).
    let decoded_lower = decoded.to_ascii_lowercase();
    let mut scan = decoded_lower.as_str();
    while let Some(idx) = scan.find("url(") {
        let after = &scan[idx + 4..];
        let Some(end) = after.find(')') else {
            return Err(ProjectError::InvalidIcon(
                "SVG attribute contains malformed url(...) reference".to_owned(),
            ));
        };
        let target = after[..end]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim();
        if !target.starts_with('#') {
            return Err(ProjectError::InvalidIcon(format!(
                "SVG url(...) reference must be a local '#fragment', found '{target}'"
            )));
        }
        scan = &after[end + 1..];
    }

    Ok(())
}

/// Strictly validates SVG icon payloads before persisting them to disk.
fn validate_svg_payload(bytes: &[u8]) -> Result<(), ProjectError> {
    if bytes.contains(&0) {
        return Err(ProjectError::InvalidIcon(
            "SVG payload must not contain NUL bytes".to_owned(),
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ProjectError::InvalidIcon("SVG payload must be valid UTF-8".to_owned()))?;
    let trimmed_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lower = trimmed_bom.to_ascii_lowercase();
    for forbidden in ["<!doctype", "<!entity", "<![cdata["] {
        if lower.contains(forbidden) {
            return Err(ProjectError::InvalidIcon(format!(
                "SVG contains forbidden declaration '{forbidden}'"
            )));
        }
    }

    let mut rest = trimmed_bom;
    let mut stack: Vec<String> = Vec::new();
    let mut saw_root = false;

    while let Some(lt_pos) = rest.find('<') {
        let before = &rest[..lt_pos];
        if !saw_root && !before.trim().is_empty() {
            return Err(ProjectError::InvalidIcon(
                "SVG contains unexpected content before root element".to_owned(),
            ));
        }
        if saw_root && stack.is_empty() && !before.trim().is_empty() {
            return Err(ProjectError::InvalidIcon(
                "SVG contains unexpected content after root element".to_owned(),
            ));
        }

        let after_lt = &rest[lt_pos + 1..];
        if let Some(comment) = after_lt.strip_prefix("!--") {
            let Some(end) = comment.find("-->") else {
                return Err(ProjectError::InvalidIcon(
                    "SVG contains unclosed XML comment".to_owned(),
                ));
            };
            rest = &comment[end + 3..];
            continue;
        }
        if let Some(pi) = after_lt.strip_prefix('?') {
            if saw_root {
                return Err(ProjectError::InvalidIcon(
                    "SVG processing instruction is only allowed before root element".to_owned(),
                ));
            }
            let Some(end) = pi.find("?>") else {
                return Err(ProjectError::InvalidIcon(
                    "SVG contains unclosed processing instruction".to_owned(),
                ));
            };
            rest = &pi[end + 2..];
            continue;
        }
        if after_lt.starts_with('!') {
            return Err(ProjectError::InvalidIcon(
                "SVG contains forbidden XML declaration".to_owned(),
            ));
        }

        if let Some(close_rest) = after_lt.strip_prefix('/') {
            let name_end = close_rest
                .find(|c: char| !is_xml_name_char(c))
                .ok_or_else(|| {
                    ProjectError::InvalidIcon("SVG contains malformed closing tag".to_owned())
                })?;
            let close_name = &close_rest[..name_end];
            let after_name = close_rest[name_end..].trim_start();
            let Some(after_gt) = after_name.strip_prefix('>') else {
                return Err(ProjectError::InvalidIcon(
                    "SVG contains malformed closing tag".to_owned(),
                ));
            };
            let expected = stack.pop().ok_or_else(|| {
                ProjectError::InvalidIcon(format!(
                    "SVG has unexpected closing tag '</{close_name}>'"
                ))
            })?;
            if expected != close_name {
                return Err(ProjectError::InvalidIcon(format!(
                    "SVG closing tag '</{close_name}>' does not match '<{expected}>'"
                )));
            }
            rest = after_gt;
            continue;
        }

        // Start or self-closing tag.
        let name_end = after_lt
            .find(|c: char| !is_xml_name_char(c))
            .unwrap_or(after_lt.len());
        let tag_name = &after_lt[..name_end];
        if tag_name.is_empty() {
            return Err(ProjectError::InvalidIcon(
                "SVG contains malformed opening tag".to_owned(),
            ));
        }
        let tag_local = local_xml_name(&tag_name.to_ascii_lowercase()).to_owned();
        if matches!(tag_local.as_str(), "script" | "foreignobject" | "style") {
            return Err(ProjectError::InvalidIcon(format!(
                "SVG element '<{tag_name}>' is forbidden"
            )));
        }

        if !saw_root {
            if tag_local != "svg" {
                return Err(ProjectError::InvalidIcon(format!(
                    "SVG root element must be <svg>, found '<{tag_name}>'"
                )));
            }
            saw_root = true;
        } else if stack.is_empty() {
            return Err(ProjectError::InvalidIcon(
                "SVG must contain exactly one root <svg> element".to_owned(),
            ));
        }

        // Parse attributes strictly.
        let mut cursor = &after_lt[name_end..];
        let self_closing = loop {
            cursor = cursor.trim_start();
            if let Some(after) = cursor.strip_prefix("/>") {
                cursor = after;
                break true;
            }
            if let Some(after) = cursor.strip_prefix('>') {
                cursor = after;
                break false;
            }
            if cursor.is_empty() {
                return Err(ProjectError::InvalidIcon(
                    "SVG contains unclosed tag".to_owned(),
                ));
            }
            let attr_end = cursor.find(|c: char| !is_xml_name_char(c)).ok_or_else(|| {
                ProjectError::InvalidIcon("SVG contains malformed attribute".to_owned())
            })?;
            let attr_name = &cursor[..attr_end];
            if attr_name.is_empty() {
                return Err(ProjectError::InvalidIcon(
                    "SVG contains malformed attribute name".to_owned(),
                ));
            }
            cursor = cursor[attr_end..].trim_start();
            let Some(after_eq) = cursor.strip_prefix('=') else {
                return Err(ProjectError::InvalidIcon(format!(
                    "SVG attribute '{attr_name}' is missing value"
                )));
            };
            cursor = after_eq.trim_start();
            let quote = cursor
                .chars()
                .next()
                .filter(|c| *c == '"' || *c == '\'')
                .ok_or_else(|| {
                    ProjectError::InvalidIcon(format!(
                        "SVG attribute '{attr_name}' value must be quoted"
                    ))
                })?;
            let val_start = &cursor[quote.len_utf8()..];
            let Some(val_end) = val_start.find(quote) else {
                return Err(ProjectError::InvalidIcon(format!(
                    "SVG attribute '{attr_name}' has unclosed quote"
                )));
            };
            let attr_val = &val_start[..val_end];
            validate_svg_attr(attr_name, attr_val)?;
            cursor = &val_start[val_end + quote.len_utf8()..];
        };

        if !self_closing {
            stack.push(tag_name.to_owned());
        }
        rest = cursor;
    }

    if !saw_root {
        return Err(ProjectError::InvalidIcon(
            "SVG payload does not contain an <svg> root element".to_owned(),
        ));
    }
    if !stack.is_empty() {
        return Err(ProjectError::InvalidIcon(format!(
            "SVG has unclosed element '<{}>'",
            stack[stack.len() - 1]
        )));
    }
    if !rest.trim().is_empty() {
        return Err(ProjectError::InvalidIcon(
            "SVG contains unexpected trailing content".to_owned(),
        ));
    }
    Ok(())
}

fn is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn normalize_path_identity(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

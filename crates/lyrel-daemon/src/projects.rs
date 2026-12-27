//! Minimal persisted Project registry under `$LYREL_HOME/projects/projects.json` via `atomic_fs`.
//!
//! Assigns deterministic stable local IDs of the exact form `prj_<16 lowercase hex>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::file_guard::resolve_best_effort;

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
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last update timestamp.
    pub updated_at: String,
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

/// Thread-safe Project registry persisted atomically to `$LYREL_HOME/projects/projects.json`.
pub struct ProjectRegistry {
    file_path: PathBuf,
    records: Mutex<BTreeMap<String, ProjectRecord>>,
}

impl ProjectRegistry {
    /// Loads (or initializes empty) the Project registry from `$LYREL_HOME/projects/projects.json`.
    pub fn open(home: PathBuf) -> Result<Self, ProjectError> {
        let file_path = projects_file_path(&home);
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
            records: Mutex::new(records),
        })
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

        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&project_id) {
            return Ok(existing.clone());
        }
        let now = now_iso();
        let rec = ProjectRecord {
            project_id: project_id.clone(),
            root_path,
            display_name,
            custom_name: None,
            created_at: now.clone(),
            updated_at: now,
        };
        guard.insert(project_id, rec.clone());
        self.persist_locked(&guard)?;
        Ok(rec)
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

    /// Removes a project entry from the registry WITHOUT touching any files on disk.
    pub fn remove(&self, project_id: &str) -> Result<bool, ProjectError> {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let removed = guard.remove(project_id).is_some();
        if removed {
            self.persist_locked(&guard)?;
        }
        Ok(removed)
    }

    fn persist_locked(&self, guard: &BTreeMap<String, ProjectRecord>) -> Result<(), ProjectError> {
        let list: Vec<&ProjectRecord> = guard.values().collect();
        write_json_atomic(&self.file_path, &list)?;
        Ok(())
    }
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

//! Atomic single-file JSON persistence (`/schedules/<8hex>.json`)
//! with dual ID validation and canonical directory containment.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::schedules::{ScheduleRecord, ScheduleRunLogEntry};
use serde::{Deserialize, Serialize};

use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_file_atomic};

use super::service::{ScheduleError, ScheduleService, redact_log_message};

/// Current persisted JSON file schema version.
pub const SCHEDULE_FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedScheduleFile {
    /// Schema version (`1`).
    #[serde(default = "default_file_version")]
    pub version: u32,
    /// Core schedule record fields flattened to top-level JSON.
    #[serde(flatten)]
    pub record: ScheduleRecord,
    /// Bounded run history ordered oldest-to-newest on disk (returned newest-first by API).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logs: Vec<ScheduleRunLogEntry>,
    /// Optional structured error code (e.g. `"ScheduleTargetGoneError"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// ISO-8601 creation timestamp.
    #[serde(default)]
    pub created_at: String,
    /// ISO-8601 last-modified timestamp.
    #[serde(default)]
    pub updated_at: String,
}

const fn default_file_version() -> u32 {
    SCHEDULE_FILE_VERSION
}

pub fn validate_schedule_id(id: &str) -> Result<(), ScheduleError> {
    if id.is_empty() || id.len() > 128 {
        return Err(ScheduleError::InvalidId(
            "schedule id must be 1..=128 ASCII characters matching ^[a-zA-Z0-9_-]+$".to_owned(),
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ScheduleError::InvalidId(format!(
            "schedule id '{id}' contains disallowed characters"
        )));
    }
    Ok(())
}

fn reject_symlink_or_reparse(path: &Path) -> Result<(), ScheduleError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(ScheduleError::Storage(err.to_string())),
    };
    if meta.file_type().is_symlink() {
        return Err(ScheduleError::InvalidId(format!(
            "refusing symlink path '{}'",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(ScheduleError::InvalidId(format!(
                "refusing reparse point path '{}'",
                path.display()
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------

impl ScheduleService {
    /// Dual ID validation: ASCII allowlist `^[a-zA-Z0-9_-]+$` AND canonical directory containment.
    pub(super) fn resolve_contained_path(&self, id: &str) -> Result<PathBuf, ScheduleError> {
        validate_schedule_id(id)?;
        reject_symlink_or_reparse(&self.schedules_dir)?;
        ensure_private_dir(&self.schedules_dir)
            .map_err(|e| ScheduleError::Storage(format!("cannot create schedules dir: {e}")))?;
        let canonical_dir = fs::canonicalize(&self.schedules_dir).map_err(|e| {
            ScheduleError::Storage(format!("cannot canonicalize schedules dir: {e}"))
        })?;

        let file_name = format!("{id}.json");
        let candidate = self.schedules_dir.join(&file_name);
        reject_symlink_or_reparse(&candidate)?;

        if candidate.exists() {
            let canonical_file = fs::canonicalize(&candidate).map_err(|e| {
                ScheduleError::Storage(format!("cannot canonicalize schedule file: {e}"))
            })?;
            if canonical_file.parent() != Some(canonical_dir.as_path())
                || !canonical_file.starts_with(&canonical_dir)
                || canonical_file.file_name() != Some(OsStr::new(&file_name))
            {
                return Err(ScheduleError::InvalidId(format!(
                    "schedule path '{id}' escapes schedules directory"
                )));
            }
            Ok(canonical_file)
        } else {
            let joined = canonical_dir.join(&file_name);
            if joined.parent() != Some(canonical_dir.as_path())
                || !joined.starts_with(&canonical_dir)
                || joined.file_name() != Some(OsStr::new(&file_name))
            {
                return Err(ScheduleError::InvalidId(format!(
                    "schedule path '{id}' escapes schedules directory"
                )));
            }
            Ok(joined)
        }
    }

    pub(super) fn load_file_unlocked(
        &self,
        id: &str,
    ) -> Result<PersistedScheduleFile, ScheduleError> {
        let path = self.resolve_contained_path(id)?;
        if !path.is_file() {
            return Err(ScheduleError::NotFound(id.to_owned()));
        }
        let bytes = read_file_with_retry(&path)
            .map_err(|e| ScheduleError::Storage(format!("failed to read '{id}': {e}")))?;
        let parsed: PersistedScheduleFile = serde_json::from_slice(&bytes)
            .map_err(|e| ScheduleError::Storage(format!("corrupt schedule '{id}': {e}")))?;
        Ok(parsed)
    }

    pub(super) fn save_file_unlocked(
        &self,
        file: &PersistedScheduleFile,
    ) -> Result<(), ScheduleError> {
        let path = self.resolve_contained_path(&file.record.id)?;
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|e| ScheduleError::Storage(format!("serialize error: {e}")))?;
        write_file_atomic(&path, &bytes)
            .map_err(|e| ScheduleError::Storage(format!("atomic write failed: {e}")))
    }

    pub(super) fn list_files_unlocked(&self) -> Result<Vec<PersistedScheduleFile>, ScheduleError> {
        reject_symlink_or_reparse(&self.schedules_dir)?;
        if !self.schedules_dir.exists() {
            return Ok(Vec::new());
        }
        let entries = fs::read_dir(&self.schedules_dir)
            .map_err(|e| ScheduleError::Storage(format!("cannot read schedules dir: {e}")))?;
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension() != Some(OsStr::new("json")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
                continue;
            };
            if validate_schedule_id(stem).is_err() {
                continue;
            }
            match self.load_file_unlocked(stem) {
                Ok(file) => files.push(file),
                Err(ScheduleError::InvalidId(_)) => continue,
                Err(ScheduleError::NotFound(_)) => continue,
                Err(err) => {
                    eprintln!(
                        "[schedules] skipping unreadable schedule '{stem}': {}",
                        redact_log_message(&err.to_string())
                    );
                }
            }
        }
        files.sort_by(|a, b| a.record.id.cmp(&b.record.id));
        Ok(files)
    }
}

//! Pure-directory Workspace registry persisted in SQLite `workspaces` table.
//!
//! Creation isolation in Slice 1 lands **Project directory** (`kind = "directory"`,
//! `ExternalDirectoryBacking`: archiving a workspace NEVER deletes its physical directory).
//! **Last prompt** (`last_user_message_at`) advances ONLY on human-submitted prompts
//! (including in archived workspaces/sessions).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{SecondsFormat, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::database::{DaemonDatabase, DatabaseError};
use crate::file_guard::resolve_best_effort;

/// Persistent Git-derived workspace kind reflecting actual filesystem state.
///
/// Strictly decoupled from create-time **Isolation** (`project_directory` / `new_worktree` /
/// `existing_worktree`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    /// Plain non-Git directory.
    Directory,
    /// Main Git repository checkout on disk.
    LocalCheckout,
    /// Linked Git worktree (managed by Lyrel or externally created).
    Worktree,
}

/// Recovery metadata persisted on archived/left-behind worktree workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecoveryMeta {
    /// Main repository root owning the Git object database.
    pub repo_root: String,
    /// Original worktree path on disk.
    pub worktree_path: String,
    /// Checked-out branch name when archived, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Base branch/ref recorded at worktree creation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Commit SHA pinned prior to removing the managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_commit_sha: Option<String>,
    /// Ref written to protect `kept_commit_sha` (`refs/lyrel/kept-commits/<sha>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_ref: Option<String>,
    /// Ownership marker source (`"lyrel"` or `"paseo"`), when managed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    /// Reason the directory was preserved on disk when `directory_left_behind == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_behind_reason: Option<String>,
}

/// Origin of a prompt/activity event for **Last prompt** tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOrigin {
    /// Submitted directly by a human user — ADVANCES `last_user_message_at` (even if archived).
    Human,
    /// Scheduled/loop/automation message — MUST NOT advance `last_user_message_at`.
    Automation,
    /// Inter-agent / subagent message — MUST NOT advance `last_user_message_at`.
    InterAgent,
    /// Passive viewing / focus / opening — MUST NOT advance `last_user_message_at`.
    View,
}

/// Lightweight workspace label state snapshot used by `workspace-labels` 2PC transactions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelState {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Assigned label names, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Workspace `updatedAt` timestamp to restore on rollback.
    pub updated_at: String,
}

/// Persisted workspace record stored in SQLite `workspaces.record_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecord {
    /// Stable workspace identifier (`ws_<uuid hex>`).
    pub workspace_id: String,
    /// Owning project ID (`prj_<16 hex>`), when associated with a project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Workspace kind (`"directory"` for pure-directory external backing).
    pub kind: WorkspaceKind,
    /// Backing marker (`"external_directory"` — archive never deletes disk directory).
    pub backing: String,
    /// Canonical directory path on disk.
    pub cwd: String,
    /// Default display name derived from the directory basename.
    pub display_name: String,
    /// Optional custom title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Assigned workspace labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Whether this workspace is pinned in the sidebar.
    #[serde(default)]
    pub pinned: bool,
    /// Whether this workspace is explicitly marked unread.
    #[serde(default)]
    pub unread: bool,
    /// Whether this is a background workspace.
    #[serde(default)]
    pub background: bool,
    /// Whether this is an internal workspace.
    #[serde(default)]
    pub internal: bool,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last update timestamp.
    pub updated_at: String,
    /// ISO-8601 archive timestamp when archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// **Last prompt** timestamp — advances ONLY on human-submitted prompts (including archived).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<String>,
    /// Owning main Git repository root, when this workspace is a checkout or worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    /// Checked-out Git branch name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Selected base ref for worktree workspaces, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Set to `true` when archiving preserved a managed directory/worktree on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_left_behind: Option<bool>,
    /// Owning plugin identifier when this workspace's worktree was created by a plugin `WorktreeManager`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_manager_plugin_id: Option<String>,
    /// Optional recovery snapshot allowing `workspace.recovery.*` and `workspace.archive.undo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<WorkspaceRecoveryMeta>,
}

/// Errors produced by [`WorkspaceRegistry`].
#[derive(Debug, Error)]
pub enum WorkspaceError {
    /// Directory does not exist or is not a directory.
    #[error("workspace directory does not exist or is not a directory: {0}")]
    InvalidDirectory(String),
    /// Workspace ID not found.
    #[error("workspace not found: {0}")]
    NotFound(String),
    /// Workspace label 2PC storage entered uncertain state; mutations blocked until restart.
    #[error("Workspace label storage outcome is uncertain; restart the daemon before retrying")]
    LabelStorageUncertain,
    /// SQLite database error.
    #[error("workspace database error: {0}")]
    Database(#[from] DatabaseError),
    /// Corrupt `record_json`.
    #[error("corrupt workspace record JSON: {0}")]
    Corrupt(String),
}

impl WorkspaceError {
    /// Stable wire error code for RPC responses.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidDirectory(_) => "invalid_directory",
            Self::NotFound(_) => "workspace_not_found",
            Self::LabelStorageUncertain => "workspace_label_storage_uncertain",
            Self::Database(_) => "database_error",
            Self::Corrupt(_) => "corrupt_workspace_record",
        }
    }
}

/// SQLite-backed registry for pure-directory workspaces.
pub struct WorkspaceRegistry {
    database: Arc<DaemonDatabase>,
    mutations_blocked: AtomicBool,
}

impl WorkspaceRegistry {
    /// Creates a new [`WorkspaceRegistry`] backed by `database`.
    pub fn new(database: Arc<DaemonDatabase>) -> Self {
        Self {
            database,
            mutations_blocked: AtomicBool::new(false),
        }
    }

    /// Blocks all workspace mutations until daemon restart (invoked by fail-closed label 2PC recovery).
    pub fn block_all_mutations_until_restart(&self) {
        self.mutations_blocked.store(true, Ordering::Release);
    }

    /// Returns whether mutations are currently blocked due to uncertain label 2PC state.
    pub fn is_mutations_blocked(&self) -> bool {
        self.mutations_blocked.load(Ordering::Acquire)
    }

    /// Creates and persists a pure-directory workspace (`kind = "directory"`, `ExternalDirectoryBacking`).
    pub fn create_directory_workspace(
        &self,
        project_id: Option<String>,
        directory: &Path,
        title: Option<String>,
        background: bool,
        internal: bool,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        self.create_directory_workspace_with_id(
            None, project_id, directory, title, background, internal,
        )
    }

    /// Creates a pure-directory workspace using an explicit ID when provided.
    pub fn create_directory_workspace_with_id(
        &self,
        explicit_id: Option<String>,
        project_id: Option<String>,
        directory: &Path,
        title: Option<String>,
        background: bool,
        internal: bool,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        self.ensure_not_blocked()?;
        if !directory.is_dir() {
            return Err(WorkspaceError::InvalidDirectory(
                directory.display().to_string(),
            ));
        }
        let resolved = resolve_best_effort(directory);
        let cwd = resolved.to_string_lossy().into_owned();
        let display_name = resolved
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cwd.clone());
        let workspace_id = explicit_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("ws_{}", Uuid::new_v4().simple()));
        let now = now_iso();
        let rec = WorkspaceRecord {
            workspace_id: workspace_id.clone(),
            project_id: project_id.clone(),
            kind: WorkspaceKind::Directory,
            backing: "external_directory".to_owned(),
            cwd,
            display_name,
            title: normalize_optional_text(title),
            labels: None,
            pinned: false,
            unread: false,
            background,
            internal,
            created_at: now.clone(),
            updated_at: now,
            archived_at: None,
            last_user_message_at: None,
            repo_root: None,
            branch: None,
            base_ref: None,
            directory_left_behind: None,
            worktree_manager_plugin_id: None,
            recovery: None,
        };
        self.insert_record(rec)
    }

    /// Inserts a fully constructed [`WorkspaceRecord`] into SQLite.
    pub fn insert_record(&self, rec: WorkspaceRecord) -> Result<WorkspaceRecord, WorkspaceError> {
        self.ensure_not_blocked()?;
        let record_json =
            serde_json::to_string(&rec).map_err(|e| WorkspaceError::Corrupt(e.to_string()))?;
        let bg_int = i64::from(rec.background);
        self.database
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO workspaces (workspace_id, project_id, background, created_at, updated_at, archived_at, record_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        rec.workspace_id,
                        rec.project_id,
                        bg_int,
                        rec.created_at,
                        rec.updated_at,
                        rec.archived_at,
                        record_json,
                    ],
                )?;
                Ok(rec)
            })
            .map_err(WorkspaceError::Database)
    }

    /// Applies an arbitrary mutation closure atomically to one persisted workspace record.
    pub fn update_record<F>(
        &self,
        workspace_id: &str,
        mutate: F,
    ) -> Result<WorkspaceRecord, WorkspaceError>
    where
        F: FnOnce(&mut WorkspaceRecord) + Send + 'static,
    {
        self.mutate_record(workspace_id, mutate)
    }

    /// Returns all active (non-archived) workspaces referencing the same normalized `cwd`,
    /// excluding `exclude_workspace_id`.
    pub fn active_workspaces_sharing_cwd(
        &self,
        cwd: &Path,
        exclude_workspace_id: &str,
    ) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        let target_key = crate::git_cli::normalize_path_key(cwd);
        let active = self.list(true, false)?;
        Ok(active
            .into_iter()
            .filter(|w| {
                w.workspace_id != exclude_workspace_id
                    && crate::git_cli::normalize_path_key(Path::new(&w.cwd)) == target_key
            })
            .collect())
    }

    /// Reads one workspace by ID.
    pub fn get(&self, workspace_id: &str) -> Result<Option<WorkspaceRecord>, WorkspaceError> {
        let raw: Option<String> = self.database.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT record_json FROM workspaces WHERE workspace_id = ?1",
                    [workspace_id],
                    |r| r.get(0),
                )
                .optional()?)
        })?;
        match raw {
            Some(json) => Ok(Some(
                serde_json::from_str(&json).map_err(|e| WorkspaceError::Corrupt(e.to_string()))?,
            )),
            None => Ok(None),
        }
    }

    /// Lists workspaces filtered by `include_background` and `include_archived`.
    pub fn list(
        &self,
        include_background: bool,
        include_archived: bool,
    ) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        let rows: Vec<String> = self.database.read(|conn| {
            let sql = match (include_archived, include_background) {
                (true, true) => "SELECT record_json FROM workspaces ORDER BY created_at ASC, workspace_id ASC",
                (true, false) => "SELECT record_json FROM workspaces WHERE background = 0 ORDER BY created_at ASC, workspace_id ASC",
                (false, true) => "SELECT record_json FROM workspaces WHERE archived_at IS NULL ORDER BY created_at ASC, workspace_id ASC",
                (false, false) => "SELECT record_json FROM workspaces WHERE archived_at IS NULL AND background = 0 ORDER BY created_at ASC, workspace_id ASC",
            };
            let mut stmt = conn.prepare(sql)?;
            let iter = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for item in iter {
                out.push(item?);
            }
            Ok(out)
        })?;
        let mut out = Vec::with_capacity(rows.len());
        for raw in rows {
            out.push(
                serde_json::from_str(&raw).map_err(|e| WorkspaceError::Corrupt(e.to_string()))?,
            );
        }
        Ok(out)
    }

    /// Lists archived workspaces newest-first up to `limit`.
    pub fn list_archived(
        &self,
        limit: usize,
        include_background: bool,
    ) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        let lim = limit.clamp(1, 500) as i64;
        let rows: Vec<String> = self.database.read(|conn| {
            let sql = if include_background {
                "SELECT record_json FROM workspaces WHERE archived_at IS NOT NULL ORDER BY archived_at DESC, workspace_id ASC LIMIT ?1"
            } else {
                "SELECT record_json FROM workspaces WHERE archived_at IS NOT NULL AND background = 0 ORDER BY archived_at DESC, workspace_id ASC LIMIT ?1"
            };
            let mut stmt = conn.prepare(sql)?;
            let iter = stmt.query_map([lim], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for item in iter {
                out.push(item?);
            }
            Ok(out)
        })?;
        let mut out = Vec::with_capacity(rows.len());
        for raw in rows {
            out.push(
                serde_json::from_str(&raw).map_err(|e| WorkspaceError::Corrupt(e.to_string()))?,
            );
        }
        Ok(out)
    }

    /// Archives a workspace. Because pure-directory workspaces use `ExternalDirectoryBacking`,
    /// this NEVER deletes the physical directory on disk.
    pub fn archive(&self, workspace_id: &str) -> Result<WorkspaceRecord, WorkspaceError> {
        self.mutate_record(workspace_id, |rec| {
            let now = now_iso();
            if rec.archived_at.is_none() {
                rec.archived_at = Some(now.clone());
                rec.updated_at = now;
            }
        })
    }

    /// Restores an archived workspace.
    pub fn unarchive(&self, workspace_id: &str) -> Result<WorkspaceRecord, WorkspaceError> {
        self.mutate_record(workspace_id, |rec| {
            if rec.archived_at.is_some() {
                rec.archived_at = None;
                rec.updated_at = now_iso();
            }
        })
    }

    /// Updates a workspace's custom title.
    pub fn set_title(
        &self,
        workspace_id: &str,
        title: Option<String>,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        self.mutate_record(workspace_id, move |rec| {
            rec.title = normalize_optional_text(title);
            rec.updated_at = now_iso();
        })
    }

    /// Updates a workspace's pinned state.
    pub fn set_pin(
        &self,
        workspace_id: &str,
        pinned: bool,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        self.mutate_record(workspace_id, move |rec| {
            rec.pinned = pinned;
            rec.updated_at = now_iso();
        })
    }

    /// Updates a workspace's unread flag and persists it in SQLite.
    pub fn set_unread(
        &self,
        workspace_id: &str,
        unread: bool,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        self.mutate_record(workspace_id, move |rec| {
            rec.unread = unread;
            rec.updated_at = now_iso();
        })
    }

    /// Updates **Last prompt** timestamp strictly when `origin == PromptOrigin::Human`
    /// (including in archived workspaces). Non-human origins never advance it.
    ///
    /// Returns `Ok(true)` if `last_user_message_at` was actually advanced.
    pub fn record_prompt_activity(
        &self,
        workspace_id: &str,
        origin: PromptOrigin,
        timestamp_iso: &str,
    ) -> Result<bool, WorkspaceError> {
        if origin != PromptOrigin::Human {
            return Ok(false);
        }
        self.ensure_not_blocked()?;
        let id = workspace_id.to_owned();
        let ts = timestamp_iso.to_owned();
        self.database
            .write(move |tx| {
                let raw: Option<String> = tx
                    .query_row(
                        "SELECT record_json FROM workspaces WHERE workspace_id = ?1",
                        [&id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(raw) = raw else {
                    return Err(DatabaseError::Open(format!("workspace_not_found:{id}")));
                };
                let mut rec: WorkspaceRecord = serde_json::from_str(&raw)
                    .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                let should_advance = match &rec.last_user_message_at {
                    None => true,
                    Some(prev) => ts.as_str() > prev.as_str(),
                };
                if !should_advance {
                    return Ok(false);
                }
                rec.last_user_message_at = Some(ts.clone());
                rec.updated_at = ts;
                let updated_json = serde_json::to_string(&rec)
                    .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                tx.execute(
                    "UPDATE workspaces SET updated_at = ?1, record_json = ?2 WHERE workspace_id = ?3",
                    params![rec.updated_at, updated_json, id],
                )?;
                Ok(true)
            })
            .map_err(|err| map_tx_error(err, workspace_id))
    }

    /// Reads label states for all workspaces (used to stage `workspace-labels` 2PC transactions).
    pub fn list_label_states(&self) -> Result<Vec<WorkspaceLabelState>, WorkspaceError> {
        let all = self.list(true, true)?;
        Ok(all
            .into_iter()
            .map(|w| WorkspaceLabelState {
                workspace_id: w.workspace_id,
                labels: w.labels,
                updated_at: w.updated_at,
            })
            .collect())
    }

    /// Applies a batch of workspace label state updates atomically inside a single SQLite transaction.
    /// Used by `workspace-labels` 2PC commit & startup rollback recovery.
    pub fn apply_label_states_tx(
        &self,
        updates: &[WorkspaceLabelState],
    ) -> Result<(), WorkspaceError> {
        if updates.is_empty() {
            return Ok(());
        }
        let owned = updates.to_vec();
        self.database
            .write(move |tx| {
                for state in &owned {
                    let raw: Option<String> = tx
                        .query_row(
                            "SELECT record_json FROM workspaces WHERE workspace_id = ?1",
                            [&state.workspace_id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let Some(raw) = raw else {
                        continue;
                    };
                    let mut rec: WorkspaceRecord = serde_json::from_str(&raw)
                        .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                    rec.labels = state.labels.clone().filter(|v| !v.is_empty());
                    rec.updated_at = state.updated_at.clone();
                    let json = serde_json::to_string(&rec)
                        .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                    tx.execute(
                        "UPDATE workspaces SET updated_at = ?1, record_json = ?2 WHERE workspace_id = ?3",
                        params![rec.updated_at, json, state.workspace_id],
                    )?;
                }
                Ok(())
            })
            .map_err(WorkspaceError::Database)
    }

    fn mutate_record<F>(
        &self,
        workspace_id: &str,
        mutate: F,
    ) -> Result<WorkspaceRecord, WorkspaceError>
    where
        F: FnOnce(&mut WorkspaceRecord) + Send + 'static,
    {
        self.ensure_not_blocked()?;
        let id = workspace_id.to_owned();
        self.database
            .write(move |tx| {
                let raw: Option<String> = tx
                    .query_row(
                        "SELECT record_json FROM workspaces WHERE workspace_id = ?1",
                        [&id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(raw) = raw else {
                    return Err(DatabaseError::Open(format!("workspace_not_found:{id}")));
                };
                let mut rec: WorkspaceRecord = serde_json::from_str(&raw)
                    .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                mutate(&mut rec);
                let json = serde_json::to_string(&rec)
                    .map_err(|e| DatabaseError::Open(format!("corrupt_workspace_record:{e}")))?;
                tx.execute(
                    "UPDATE workspaces SET updated_at = ?1, archived_at = ?2, record_json = ?3 WHERE workspace_id = ?4",
                    params![rec.updated_at, rec.archived_at, json, id],
                )?;
                Ok(rec)
            })
            .map_err(|err| map_tx_error(err, workspace_id))
    }

    fn ensure_not_blocked(&self) -> Result<(), WorkspaceError> {
        if self.mutations_blocked.load(Ordering::Acquire) {
            return Err(WorkspaceError::LabelStorageUncertain);
        }
        Ok(())
    }
}

fn map_tx_error(err: DatabaseError, workspace_id: &str) -> WorkspaceError {
    if let DatabaseError::Open(ref msg) = err {
        if msg.starts_with("workspace_not_found:") {
            return WorkspaceError::NotFound(workspace_id.to_owned());
        }
        if let Some(rest) = msg.strip_prefix("corrupt_workspace_record:") {
            return WorkspaceError::Corrupt(rest.to_owned());
        }
    }
    WorkspaceError::Database(err)
}

fn normalize_optional_text(input: Option<String>) -> Option<String> {
    input.and_then(|s| {
        let t = s.trim().to_owned();
        if t.is_empty() { None } else { Some(t) }
    })
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn set_unread_persists_and_legacy_records_default_to_false() {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
        let reg = WorkspaceRegistry::new(Arc::clone(&db));

        let ws_dir = dir.path().join("project");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let created = reg
            .create_directory_workspace(None, &ws_dir, Some("Demo".to_owned()), false, false)
            .unwrap();
        assert!(!created.unread);

        let marked = reg.set_unread(&created.workspace_id, true).unwrap();
        assert!(marked.unread);
        assert!(
            reg.get(&created.workspace_id)
                .unwrap()
                .expect("persisted")
                .unread
        );

        let cleared = reg.set_unread(&created.workspace_id, false).unwrap();
        assert!(!cleared.unread);
        assert!(
            !reg.get(&created.workspace_id)
                .unwrap()
                .expect("persisted")
                .unread
        );

        // Legacy JSON missing `unread` deserializes cleanly with `unread == false`.
        let mut legacy_val = serde_json::to_value(&created).unwrap();
        legacy_val.as_object_mut().unwrap().remove("unread");
        let parsed: WorkspaceRecord = serde_json::from_value(legacy_val).unwrap();
        assert!(!parsed.unread);
    }
}

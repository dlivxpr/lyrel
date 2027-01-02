//! `workspace-labels` storage with independent `generation`, `256`-entry change log, and
//! two-phase commit (`prepared` / `committed`) crash recovery.
//!
//! Startup recovery MUST run before publishing directories or workspaces. Any corrupt or uncertain
//! 2PC state fails closed with stable error code `workspace_label_storage_uncertain` and blocks
//! all further workspace/label mutations until daemon restart.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::workspaces::{WorkspaceError, WorkspaceLabelState, WorkspaceRegistry};

/// Stable error code returned whenever label 2PC state is uncertain or corrupt.
pub const CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN: &str = "workspace_label_storage_uncertain";

/// Maximum journal entries kept by [`WorkspaceLabelSequence`].
pub const LABEL_JOURNAL_LIMIT: usize = 256;

/// Default label palette assigned when auto-creating a label via assignment.
pub const DEFAULT_LABEL_COLOR: &str = "blue";

/// Persisted workspace label definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLabelDefinition {
    /// Human-readable label name (unique case-insensitively).
    pub name: String,
    /// Color token string.
    pub color: String,
}

/// Phase recorded in `workspace-labels.transaction.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceLabelTxPhase {
    /// Intent logged; catalog or workspace DB write may be partial. Must roll back to `before*`.
    Prepared,
    /// Both catalog and workspace DB are durable. Cleanup only; never replay stale `after*`.
    Committed,
}

/// Two-phase commit transaction file written atomically before & after workspace updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelTransaction {
    /// Transaction phase (`"prepared"` or `"committed"`).
    pub phase: WorkspaceLabelTxPhase,
    /// Label catalog snapshot prior to mutation.
    pub before_labels: Vec<WorkspaceLabelDefinition>,
    /// Label catalog snapshot after mutation.
    pub after_labels: Vec<WorkspaceLabelDefinition>,
    /// Affected workspace label states prior to mutation.
    pub before_workspaces: Vec<WorkspaceLabelState>,
    /// Affected workspace label states after mutation.
    pub after_workspaces: Vec<WorkspaceLabelState>,
}

/// One label change stored in the `256`-entry sequence journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceLabelChange {
    /// Label created, recolored, or renamed.
    Upsert {
        /// New label definition.
        label: WorkspaceLabelDefinition,
        /// Previous label name when renamed.
        previous_name: Option<String>,
    },
    /// Label removed.
    Remove {
        /// Removed label name.
        name: String,
    },
}

/// Removal tombstone emitted by [`WorkspaceLabelSequence::synchronize`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRemoval {
    /// Removed label name.
    pub name: String,
    /// Sequence number of the removal.
    pub seq: u64,
}

/// Synchronized response produced by [`WorkspaceLabelSequence::synchronize`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelSyncResult {
    /// Full snapshot labels (when `mode == "snapshot"`) or coalesced upserts (`mode == "changes"`).
    pub labels: Vec<WorkspaceLabelDefinition>,
    /// `"snapshot"` or `"changes"`.
    pub mode: &'static str,
    /// Independent label sequence `generation` UUID.
    pub generation: String,
    /// Current head sequence number.
    pub head_seq: u64,
    /// Coalesced removals since caller cursor.
    pub removals: Vec<LabelRemoval>,
}

struct SequencedLabelEntry {
    seq: u64,
    change: WorkspaceLabelChange,
}

struct LabelSeqInner {
    head_seq: u64,
    journal: VecDeque<SequencedLabelEntry>,
}

/// Independent sequence & `256`-entry coalescing change journal for workspace labels.
pub struct WorkspaceLabelSequence {
    generation: String,
    journal_limit: usize,
    inner: Mutex<LabelSeqInner>,
}

impl WorkspaceLabelSequence {
    /// Creates a new label sequence with explicit `generation` and `journal_limit`.
    pub fn new(generation: String, journal_limit: usize) -> Self {
        Self {
            generation,
            journal_limit: journal_limit.max(1),
            inner: Mutex::new(LabelSeqInner {
                head_seq: 0,
                journal: VecDeque::new(),
            }),
        }
    }

    /// Creates a new sequence with a random UUID `generation` and `256`-entry journal.
    pub fn new_random() -> Self {
        Self::new(Uuid::new_v4().to_string(), LABEL_JOURNAL_LIMIT)
    }

    /// Returns this sequence's independent `generation` UUID.
    pub fn generation(&self) -> &str {
        &self.generation
    }

    /// Appends an upsert/rename change to the bounded journal and returns its sequence number.
    pub fn publish_upsert(
        &self,
        label: WorkspaceLabelDefinition,
        previous_name: Option<String>,
    ) -> u64 {
        self.publish(WorkspaceLabelChange::Upsert {
            label,
            previous_name,
        })
    }

    /// Appends a remove change to the bounded journal and returns its sequence number.
    pub fn publish_remove(&self, name: impl Into<String>) -> u64 {
        self.publish(WorkspaceLabelChange::Remove { name: name.into() })
    }

    fn publish(&self, change: WorkspaceLabelChange) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.head_seq = inner.head_seq.saturating_add(1);
        let seq = inner.head_seq;
        inner.journal.push_back(SequencedLabelEntry { seq, change });
        while inner.journal.len() > self.journal_limit {
            inner.journal.pop_front();
        }
        seq
    }

    /// Synchronizes a client cursor against the `256`-entry coalescing journal.
    pub fn synchronize(
        &self,
        snapshot: &[WorkspaceLabelDefinition],
        cursor_generation: Option<&str>,
        after_seq: Option<u64>,
    ) -> WorkspaceLabelSyncResult {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let oldest_seq = inner.journal.front().map_or(inner.head_seq + 1, |e| e.seq);
        let can_catch_up = match (cursor_generation, after_seq) {
            (Some(cursor_gen), Some(seq)) => {
                cursor_gen == self.generation
                    && seq <= inner.head_seq
                    && seq >= oldest_seq.saturating_sub(1)
            }
            _ => false,
        };
        if !can_catch_up {
            return WorkspaceLabelSyncResult {
                labels: snapshot.to_vec(),
                mode: "snapshot",
                generation: self.generation.clone(),
                head_seq: inner.head_seq,
                removals: Vec::new(),
            };
        }

        let after = after_seq.unwrap_or(0);
        let mut upserts: HashMap<String, WorkspaceLabelDefinition> = HashMap::new();
        let mut removals: HashMap<String, LabelRemoval> = HashMap::new();
        let mut existed_at_cursor: HashSet<String> = HashSet::new();
        let mut upsert_order: Vec<String> = Vec::new();
        let mut removal_order: Vec<String> = Vec::new();

        for entry in inner.journal.iter().filter(|e| e.seq > after) {
            match &entry.change {
                WorkspaceLabelChange::Remove { name } => {
                    let key = name.to_ascii_lowercase();
                    let was_created_in_window =
                        upserts.remove(&key).is_some() && !existed_at_cursor.contains(&key);
                    if !was_created_in_window {
                        if !removals.contains_key(&key) {
                            removal_order.push(key.clone());
                        }
                        removals.insert(
                            key.clone(),
                            LabelRemoval {
                                name: name.clone(),
                                seq: entry.seq,
                            },
                        );
                        existed_at_cursor.insert(key);
                    }
                }
                WorkspaceLabelChange::Upsert {
                    label,
                    previous_name,
                } => {
                    if let Some(prev) = previous_name {
                        let prev_key = prev.to_ascii_lowercase();
                        let was_created_in_window = upserts.remove(&prev_key).is_some()
                            && !existed_at_cursor.contains(&prev_key);
                        if !was_created_in_window {
                            if !removals.contains_key(&prev_key) {
                                removal_order.push(prev_key.clone());
                            }
                            removals.insert(
                                prev_key.clone(),
                                LabelRemoval {
                                    name: prev.clone(),
                                    seq: entry.seq,
                                },
                            );
                            existed_at_cursor.insert(prev_key);
                        }
                    }
                    let key = label.name.to_ascii_lowercase();
                    removals.remove(&key);
                    if !upserts.contains_key(&key) {
                        upsert_order.push(key.clone());
                    }
                    upserts.insert(key, label.clone());
                }
            }
        }

        let labels = upsert_order
            .into_iter()
            .filter_map(|k| upserts.remove(&k))
            .collect();
        let out_removals = removal_order
            .into_iter()
            .filter_map(|k| removals.remove(&k))
            .collect();

        WorkspaceLabelSyncResult {
            labels,
            mode: "changes",
            generation: self.generation.clone(),
            head_seq: inner.head_seq,
            removals: out_removals,
        }
    }
}

/// Errors produced by [`WorkspaceLabelStore`].
#[derive(Debug, Error)]
pub enum WorkspaceLabelError {
    /// Two-phase commit storage state is uncertain or corrupt; fail-closed until restart.
    #[error("Workspace label storage outcome is uncertain; restart the daemon before retrying")]
    Uncertain(String),
    /// Referenced label was not found.
    #[error("workspace label not found: {0}")]
    NotFound(String),
    /// Invalid label input (empty name, duplicate rename target, etc.).
    #[error("invalid workspace label: {0}")]
    Invalid(String),
    /// Underlying workspace registry error.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

impl WorkspaceLabelError {
    /// Stable wire error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Uncertain(_) => CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN,
            Self::NotFound(_) => "workspace_label_not_found",
            Self::Invalid(_) => "invalid_workspace_label",
            Self::Workspace(err) => err.code(),
        }
    }
}

/// Returns `$LYREL_HOME/projects/workspace-labels.json`.
pub fn labels_file_path(home: &Path) -> PathBuf {
    home.join("projects").join("workspace-labels.json")
}

/// Returns `$LYREL_HOME/projects/workspace-labels.transaction.json`.
pub fn labels_transaction_path(home: &Path) -> PathBuf {
    home.join("projects")
        .join("workspace-labels.transaction.json")
}

struct LabelStoreInner {
    initialized: bool,
    blocked: bool,
    labels: Vec<WorkspaceLabelDefinition>,
}

/// Two-phase commit workspace label catalog coordinated with [`WorkspaceRegistry`].
pub struct WorkspaceLabelStore {
    catalog_path: PathBuf,
    tx_path: PathBuf,
    workspaces: Arc<WorkspaceRegistry>,
    sequence: WorkspaceLabelSequence,
    inner: Mutex<LabelStoreInner>,
}

impl WorkspaceLabelStore {
    /// Creates a new [`WorkspaceLabelStore`] anchored to `$LYREL_HOME/projects/`.
    pub fn new(home: PathBuf, workspaces: Arc<WorkspaceRegistry>) -> Self {
        Self {
            catalog_path: labels_file_path(&home),
            tx_path: labels_transaction_path(&home),
            workspaces,
            sequence: WorkspaceLabelSequence::new_random(),
            inner: Mutex::new(LabelStoreInner {
                initialized: false,
                blocked: false,
                labels: Vec::new(),
            }),
        }
    }

    /// Returns the independent sequence journal powering `workspace.label.list.request` sync.
    pub fn sequence(&self) -> &WorkspaceLabelSequence {
        &self.sequence
    }

    /// Loads catalog and recovers any interrupted 2PC transaction file.
    ///
    /// MUST be called at daemon startup BEFORE publishing directories/workspaces!
    /// Fails closed with `workspace_label_storage_uncertain` if tx/catalog is corrupt or recovery fails.
    pub fn initialize_and_recover(&self) -> Result<(), WorkspaceLabelError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.blocked {
            return Err(WorkspaceLabelError::Uncertain("already blocked".to_owned()));
        }
        if inner.initialized {
            return Ok(());
        }

        let tx = match self.read_transaction() {
            Ok(t) => t,
            Err(err) => {
                self.block_locked(&mut inner);
                return Err(err);
            }
        };

        if let Some(transaction) = tx {
            if let Err(err) = self.recover_transaction(&transaction, &mut inner) {
                self.block_locked(&mut inner);
                return Err(err);
            }
            inner.initialized = true;
            return Ok(());
        }

        let labels = match self.read_catalog() {
            Ok(l) => l,
            Err(err) => {
                self.block_locked(&mut inner);
                return Err(err);
            }
        };
        inner.labels = labels;
        inner.initialized = true;
        Ok(())
    }

    /// Lists all label definitions.
    pub fn list(&self) -> Result<Vec<WorkspaceLabelDefinition>, WorkspaceLabelError> {
        self.initialize_and_recover()?;
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.blocked {
            return Err(WorkspaceLabelError::Uncertain("blocked".to_owned()));
        }
        Ok(inner.labels.clone())
    }

    /// Assigns or unassigns `label` on `workspace_id` via 2PC (auto-creating label definition if missing).
    pub fn set_assignment(
        &self,
        workspace_id: &str,
        label_name: &str,
        assigned: bool,
    ) -> Result<Vec<String>, WorkspaceLabelError> {
        self.initialize_and_recover()?;
        let trimmed = label_name.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceLabelError::Invalid(
                "label name must be non-empty".to_owned(),
            ));
        }

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.blocked {
            return Err(WorkspaceLabelError::Uncertain("blocked".to_owned()));
        }

        let Some(ws) = self.workspaces.get(workspace_id)? else {
            return Err(WorkspaceLabelError::Workspace(WorkspaceError::NotFound(
                workspace_id.to_owned(),
            )));
        };

        let mut after_labels = inner.labels.clone();
        let mut created_label: Option<WorkspaceLabelDefinition> = None;
        let canonical_name = if let Some(existing) = after_labels
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(trimmed))
        {
            existing.name.clone()
        } else if assigned {
            let def = WorkspaceLabelDefinition {
                name: trimmed.to_owned(),
                color: DEFAULT_LABEL_COLOR.to_owned(),
            };
            after_labels.push(def.clone());
            created_label = Some(def);
            trimmed.to_owned()
        } else {
            return Ok(ws.labels.unwrap_or_default());
        };

        let before_ws = WorkspaceLabelState {
            workspace_id: ws.workspace_id.clone(),
            labels: ws.labels.clone(),
            updated_at: ws.updated_at.clone(),
        };
        let mut next_assigned = ws.labels.unwrap_or_default();
        if assigned {
            if !next_assigned
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&canonical_name))
            {
                next_assigned.push(canonical_name);
            }
        } else {
            next_assigned.retain(|n| !n.eq_ignore_ascii_case(&canonical_name));
        }
        let after_ws = WorkspaceLabelState {
            workspace_id: ws.workspace_id.clone(),
            labels: if next_assigned.is_empty() {
                None
            } else {
                Some(next_assigned.clone())
            },
            updated_at: now_iso(),
        };

        self.commit_2pc(&mut inner, after_labels, vec![before_ws], vec![after_ws])?;
        if let Some(def) = created_label {
            self.sequence.publish_upsert(def, None);
        }
        Ok(next_assigned)
    }

    /// Renames and/or recolors an existing label atomically across catalog and workspaces.
    pub fn update_label(
        &self,
        name: &str,
        new_name: Option<String>,
        color: Option<String>,
    ) -> Result<WorkspaceLabelDefinition, WorkspaceLabelError> {
        self.initialize_and_recover()?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.blocked {
            return Err(WorkspaceLabelError::Uncertain("blocked".to_owned()));
        }

        let idx = inner
            .labels
            .iter()
            .position(|l| l.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| WorkspaceLabelError::NotFound(name.to_owned()))?;
        let old_name = inner.labels[idx].name.clone();
        let next_name = match new_name.map(|s| s.trim().to_owned()) {
            Some(n) if !n.is_empty() => n,
            _ => old_name.clone(),
        };
        if !next_name.eq_ignore_ascii_case(&old_name)
            && inner
                .labels
                .iter()
                .any(|l| l.name.eq_ignore_ascii_case(&next_name))
        {
            return Err(WorkspaceLabelError::Invalid(format!(
                "label '{next_name}' already exists"
            )));
        }

        let mut after_labels = inner.labels.clone();
        after_labels[idx].name = next_name.clone();
        if let Some(c) = color.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
            after_labels[idx].color = c;
        }
        let updated_def = after_labels[idx].clone();

        let all_ws = self.workspaces.list_label_states()?;
        let mut before_ws = Vec::new();
        let mut after_ws = Vec::new();
        if next_name != old_name {
            let now = now_iso();
            for ws in all_ws {
                let Some(ref labels) = ws.labels else {
                    continue;
                };
                if labels.iter().any(|l| l.eq_ignore_ascii_case(&old_name)) {
                    before_ws.push(ws.clone());
                    let next_labels: Vec<String> = labels
                        .iter()
                        .map(|l| {
                            if l.eq_ignore_ascii_case(&old_name) {
                                next_name.clone()
                            } else {
                                l.clone()
                            }
                        })
                        .collect();
                    after_ws.push(WorkspaceLabelState {
                        workspace_id: ws.workspace_id,
                        labels: Some(next_labels),
                        updated_at: now.clone(),
                    });
                }
            }
        }

        self.commit_2pc(&mut inner, after_labels, before_ws, after_ws)?;
        let prev = if next_name != old_name {
            Some(old_name)
        } else {
            None
        };
        self.sequence.publish_upsert(updated_def.clone(), prev);
        Ok(updated_def)
    }

    /// Returns how many workspaces currently carry `name`.
    pub fn inspect_delete(&self, name: &str) -> Result<usize, WorkspaceLabelError> {
        self.initialize_and_recover()?;
        let target = name.trim();
        let all_ws = self.workspaces.list_label_states()?;
        let count = all_ws
            .iter()
            .filter(|ws| {
                ws.labels
                    .as_ref()
                    .is_some_and(|list| list.iter().any(|l| l.eq_ignore_ascii_case(target)))
            })
            .count();
        Ok(count)
    }

    /// Deletes a label definition and strips it from every assigned workspace via 2PC.
    pub fn delete_label(&self, name: &str) -> Result<(), WorkspaceLabelError> {
        self.initialize_and_recover()?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.blocked {
            return Err(WorkspaceLabelError::Uncertain("blocked".to_owned()));
        }

        let target = name.trim();
        let idx = inner
            .labels
            .iter()
            .position(|l| l.name.eq_ignore_ascii_case(target))
            .ok_or_else(|| WorkspaceLabelError::NotFound(name.to_owned()))?;
        let removed_name = inner.labels[idx].name.clone();
        let mut after_labels = inner.labels.clone();
        after_labels.remove(idx);

        let all_ws = self.workspaces.list_label_states()?;
        let now = now_iso();
        let mut before_ws = Vec::new();
        let mut after_ws = Vec::new();
        for ws in all_ws {
            let Some(ref labels) = ws.labels else {
                continue;
            };
            if labels.iter().any(|l| l.eq_ignore_ascii_case(&removed_name)) {
                before_ws.push(ws.clone());
                let remaining: Vec<String> = labels
                    .iter()
                    .filter(|l| !l.eq_ignore_ascii_case(&removed_name))
                    .cloned()
                    .collect();
                after_ws.push(WorkspaceLabelState {
                    workspace_id: ws.workspace_id,
                    labels: if remaining.is_empty() {
                        None
                    } else {
                        Some(remaining)
                    },
                    updated_at: now.clone(),
                });
            }
        }

        self.commit_2pc(&mut inner, after_labels, before_ws, after_ws)?;
        self.sequence.publish_remove(removed_name);
        Ok(())
    }

    fn commit_2pc(
        &self,
        inner: &mut LabelStoreInner,
        after_labels: Vec<WorkspaceLabelDefinition>,
        before_workspaces: Vec<WorkspaceLabelState>,
        after_workspaces: Vec<WorkspaceLabelState>,
    ) -> Result<(), WorkspaceLabelError> {
        let mut tx = WorkspaceLabelTransaction {
            phase: WorkspaceLabelTxPhase::Prepared,
            before_labels: inner.labels.clone(),
            after_labels: after_labels.clone(),
            before_workspaces,
            after_workspaces: after_workspaces.clone(),
        };

        // Step 1: Write `prepared` transaction file via atomic_fs.
        write_json_atomic(&self.tx_path, &tx)
            .map_err(|e| WorkspaceLabelError::Uncertain(e.to_string()))?;

        // Step 2: Write updated catalog.
        if let Err(err) = write_json_atomic(&self.catalog_path, &tx.after_labels) {
            return self.resolve_failed_commit(inner, err.to_string());
        }

        // Step 3: Commit workspace updates in SQLite.
        if let Err(err) = self.workspaces.apply_label_states_tx(&after_workspaces) {
            return self.resolve_failed_commit(inner, err.to_string());
        }

        // Step 4: Mark transaction `committed`.
        tx.phase = WorkspaceLabelTxPhase::Committed;
        if let Err(err) = write_json_atomic(&self.tx_path, &tx) {
            return self.resolve_failed_commit(inner, err.to_string());
        }

        // Step 5: Publish in-memory state and best-effort remove committed cleanup marker.
        inner.labels = after_labels;
        let _ = fs::remove_file(&self.tx_path);
        Ok(())
    }

    fn resolve_failed_commit(
        &self,
        inner: &mut LabelStoreInner,
        cause: String,
    ) -> Result<(), WorkspaceLabelError> {
        let durable = match self.read_transaction() {
            Ok(Some(tx)) => tx,
            _ => {
                self.block_locked(inner);
                return Err(WorkspaceLabelError::Uncertain(cause));
            }
        };
        if durable.phase == WorkspaceLabelTxPhase::Committed {
            self.block_locked(inner);
            return Err(WorkspaceLabelError::Uncertain(cause));
        }
        if self.recover_transaction(&durable, inner).is_err() {
            self.block_locked(inner);
            return Err(WorkspaceLabelError::Uncertain(cause));
        }
        Err(WorkspaceLabelError::Uncertain(cause))
    }

    fn recover_transaction(
        &self,
        tx: &WorkspaceLabelTransaction,
        inner: &mut LabelStoreInner,
    ) -> Result<(), WorkspaceLabelError> {
        match tx.phase {
            WorkspaceLabelTxPhase::Committed => {
                // Both stores are durable; never replay stale after-images over newer mutations.
                inner.labels = self.read_catalog()?;
                let _ = fs::remove_file(&self.tx_path);
                Ok(())
            }
            WorkspaceLabelTxPhase::Prepared => {
                // Roll back catalog and workspace DB to `before*`, then delete transaction file.
                write_json_atomic(&self.catalog_path, &tx.before_labels)
                    .map_err(|e| WorkspaceLabelError::Uncertain(e.to_string()))?;
                self.workspaces
                    .apply_label_states_tx(&tx.before_workspaces)
                    .map_err(|e| WorkspaceLabelError::Uncertain(e.to_string()))?;
                if let Err(err) = fs::remove_file(&self.tx_path)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(WorkspaceLabelError::Uncertain(err.to_string()));
                }
                inner.labels = tx.before_labels.clone();
                Ok(())
            }
        }
    }

    fn read_catalog(&self) -> Result<Vec<WorkspaceLabelDefinition>, WorkspaceLabelError> {
        match read_file_with_retry(&self.catalog_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| WorkspaceLabelError::Uncertain(format!("corrupt label catalog: {e}"))),
            Err(crate::atomic_fs::AtomicFsError::Io(err))
                if err.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(Vec::new())
            }
            Err(err) => Err(WorkspaceLabelError::Uncertain(err.to_string())),
        }
    }

    fn read_transaction(&self) -> Result<Option<WorkspaceLabelTransaction>, WorkspaceLabelError> {
        match read_file_with_retry(&self.tx_path) {
            Ok(bytes) => {
                let tx: WorkspaceLabelTransaction =
                    serde_json::from_slice(&bytes).map_err(|e| {
                        WorkspaceLabelError::Uncertain(format!("corrupt label transaction: {e}"))
                    })?;
                Ok(Some(tx))
            }
            Err(crate::atomic_fs::AtomicFsError::Io(err))
                if err.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(None)
            }
            Err(err) => Err(WorkspaceLabelError::Uncertain(err.to_string())),
        }
    }

    fn block_locked(&self, inner: &mut LabelStoreInner) {
        inner.blocked = true;
        self.workspaces.block_all_mutations_until_restart();
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

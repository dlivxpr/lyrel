//! Plugin-registered `WorktreeManager` registry (`create`, optional `remove`/`restore`).
//!
//! Guarantees:
//! - Runs strictly between `worktree.create.before` and `worktree.create.after`.
//! - Single-operation timeout defaults to **`120s`** ([`DEFAULT_WORKTREE_MANAGER_TIMEOUT`]) with
//!   a deterministic override helper for tests.
//! - Persists `worktreeManagerPluginId` on [`WorkspaceRecord`] so later `remove`/`restore`
//!   operations target the owning plugin.
//! - Safely falls back to the built-in Git lifecycle whenever `remove` or `restore` is declined,
//!   absent, times out, fails, or the owning plugin is unavailable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use lyrel_plugin_sdk::extensions::{
    DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS, WorktreeManagerDescriptor,
};
use lyrel_plugin_sdk::protocol::{IpcControlMessage, RpcCaller};
use lyrel_protocol::plugin_manifest::is_protected_builtin_plugin_id;
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::oneshot;

use crate::access::plugin_service_account;
use crate::plugins::PluginRuntimeService;
use crate::plugins::process::{PluginExitStatus, PluginProcessHandle};
use crate::workspaces::{WorkspaceKind, WorkspaceRecord, WorkspaceRegistry};
use crate::worktrees::{
    ArchiveWorkspaceOutcome, BACKING_MANAGED_WORKTREE, BranchAction, CreateWorkspaceOutcome,
    archive_workspace_safe, restore_workspace_recovery,
};

/// Default single-operation timeout for plugin `WorktreeManager` calls (`120s`).
pub const DEFAULT_WORKTREE_MANAGER_TIMEOUT: Duration =
    Duration::from_secs(DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS);

/// Stable error code when a plugin `WorktreeManager` operation exceeds its timeout.
pub const ERR_WORKTREE_MANAGER_TIMEOUT: &str = "worktree_manager_timeout";

/// Stable error code when a plugin `WorktreeManager` IPC call fails or returns an error.
pub const ERR_WORKTREE_MANAGER_ERROR: &str = "worktree_manager_error";

/// Structured error returned by [`PluginWorktreeManagerRegistry::create_worktree`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct WorktreeManagerError {
    /// Stable error code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl WorktreeManagerError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Parameters for creating a new worktree via a plugin `WorktreeManager`.
#[derive(Debug, Clone)]
pub struct PluginWorktreeCreateRequest {
    /// Target workspace identifier (`ws_...`).
    pub workspace_id: String,
    /// Optional owning project identifier.
    pub project_id: Option<String>,
    /// Main Git repository root path.
    pub repo_root: PathBuf,
    /// Base ref or branch to create from.
    pub base_ref: String,
    /// Branch creation action (`BranchOff` or `CheckOut`).
    pub branch_action: BranchAction,
    /// Optional explicit branch name.
    pub branch_name: Option<String>,
    /// Optional workspace title.
    pub title: Option<String>,
    /// Background visibility flag.
    pub background: bool,
    /// Internal visibility flag.
    pub internal: bool,
}

/// Outcome of an archive/remove call routed through a plugin `WorktreeManager` with Git fallback.
#[derive(Debug, Clone)]
pub struct PluginWorktreeArchiveResult {
    /// Final archive outcome (either plugin-handled or built-in Git fallback).
    pub outcome: ArchiveWorkspaceOutcome,
    /// True when the owning plugin handled removal directly.
    pub handled_by_plugin: bool,
    /// Reason when built-in Git fallback ran instead of the owning plugin.
    pub fallback_reason: Option<String>,
}

/// Outcome of a restore call routed through a plugin `WorktreeManager` with Git fallback.
#[derive(Debug, Clone)]
pub struct PluginWorktreeRestoreResult {
    /// Restored workspace record.
    pub workspace: WorkspaceRecord,
    /// True when the owning plugin handled restore directly.
    pub handled_by_plugin: bool,
    /// Reason when built-in Git fallback ran instead of the owning plugin.
    pub fallback_reason: Option<String>,
}

/// Public snapshot metadata for a registered plugin `WorktreeManager`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredWorktreeManagerInfo {
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Active plugin subprocess instance identifier.
    pub instance_id: u64,
    /// Validated descriptor.
    pub descriptor: WorktreeManagerDescriptor,
}

type PendingManagerWaiter = (
    String,
    u64,
    oneshot::Sender<Result<Value, WorktreeManagerError>>,
);

struct ManagerEntry {
    plugin_id: String,
    instance_id: u64,
    descriptor: WorktreeManagerDescriptor,
    handle: Arc<PluginProcessHandle>,
}

/// Registry managing plugin-provided `WorktreeManager`s with `120s` timeouts and safe Git fallback.
pub struct PluginWorktreeManagerRegistry {
    runtime: RwLock<Weak<PluginRuntimeService>>,
    managers: Mutex<HashMap<String, ManagerEntry>>,
    pending: Mutex<HashMap<String, PendingManagerWaiter>>,
    next_request_id: AtomicU64,
    timeout_override: RwLock<Option<Duration>>,
}

impl Default for PluginWorktreeManagerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginWorktreeManagerRegistry {
    /// Creates an empty registry using [`DEFAULT_WORKTREE_MANAGER_TIMEOUT`] (`120s`).
    pub fn new() -> Self {
        Self {
            runtime: RwLock::new(Weak::new()),
            managers: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(1),
            timeout_override: RwLock::new(None),
        }
    }

    /// Binds this registry to its owning [`PluginRuntimeService`].
    pub(crate) fn bind_runtime(&self, runtime: &Arc<PluginRuntimeService>) {
        *self.runtime.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(runtime);
    }

    /// Overrides the single-operation timeout (used by tests to verify timeout enforcement
    /// deterministically without sleeping `120s`). Passing `None` restores the `120s` default.
    pub fn set_timeout_override(&self, timeout: Option<Duration>) {
        *self
            .timeout_override
            .write()
            .unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    /// Computes the effective single-operation timeout for `descriptor`.
    pub fn effective_timeout(&self, descriptor: &WorktreeManagerDescriptor) -> Duration {
        if let Some(ov) = *self
            .timeout_override
            .read()
            .unwrap_or_else(|e| e.into_inner())
        {
            return ov;
        }
        let secs = if descriptor.timeout_secs == 0 {
            DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS
        } else {
            descriptor
                .timeout_secs
                .min(DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS)
        };
        Duration::from_secs(secs)
    }

    /// Returns all currently registered plugin `WorktreeManager`s sorted by plugin ID then manager ID.
    pub fn list(&self) -> Vec<RegisteredWorktreeManagerInfo> {
        let mut items: Vec<RegisteredWorktreeManagerInfo> = self
            .managers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| RegisteredWorktreeManagerInfo {
                plugin_id: e.plugin_id.clone(),
                instance_id: e.instance_id,
                descriptor: e.descriptor.clone(),
            })
            .collect();
        items.sort_by(|a, b| {
            (&a.plugin_id, &a.descriptor.id).cmp(&(&b.plugin_id, &b.descriptor.id))
        });
        items
    }

    /// Returns `true` when at least one active plugin `WorktreeManager` is registered.
    pub fn has_active_manager(&self) -> bool {
        !self
            .managers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Returns the preferred active manager (optionally filtering by owning `plugin_id`).
    fn find_entry(&self, plugin_id: Option<&str>) -> Option<ManagerEntry> {
        let guard = self.managers.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidates: Vec<&ManagerEntry> = guard
            .values()
            .filter(|e| plugin_id.is_none_or(|pid| e.plugin_id == pid))
            .collect();
        candidates.sort_by(|a, b| {
            (&a.plugin_id, &a.descriptor.id).cmp(&(&b.plugin_id, &b.descriptor.id))
        });
        candidates.into_iter().next().map(|e| ManagerEntry {
            plugin_id: e.plugin_id.clone(),
            instance_id: e.instance_id,
            descriptor: e.descriptor.clone(),
            handle: Arc::clone(&e.handle),
        })
    }

    /// Registers `WorktreeManager` descriptors advertised by a started plugin instance.
    pub fn handle_plugin_started(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        let mut guard = self.managers.lock().unwrap_or_else(|e| e.into_inner());
        for descriptor in &handle.registration.worktree_managers {
            let id = descriptor.id.trim();
            if id.is_empty() || is_protected_builtin_plugin_id(id) {
                self.log_warn(
                    plugin_id,
                    &format!("rejected invalid or protected worktreeManager id '{id}'"),
                    json!({ "code": "protected_builtin_id", "managerId": descriptor.id }),
                );
                continue;
            }
            if let Some(existing) = guard.get(id)
                && existing.plugin_id != plugin_id
            {
                self.log_warn(
                    plugin_id,
                    &format!(
                        "worktreeManager id '{id}' is already owned by plugin '{}'",
                        existing.plugin_id
                    ),
                    json!({ "code": "worktree_manager_already_registered", "managerId": id }),
                );
                continue;
            }
            guard.insert(
                id.to_owned(),
                ManagerEntry {
                    plugin_id: plugin_id.to_owned(),
                    instance_id: handle.instance_id,
                    descriptor: descriptor.clone(),
                    handle: Arc::clone(&handle),
                },
            );
        }
    }

    /// Removes managers and fails pending operations owned by a stopped plugin instance.
    pub fn handle_plugin_stopped(
        &self,
        plugin_id: &str,
        instance_id: u64,
        status: &PluginExitStatus,
    ) {
        self.managers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, e| !(e.plugin_id == plugin_id && e.instance_id == instance_id));

        let drained: Vec<oneshot::Sender<Result<Value, WorktreeManagerError>>> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (pid, iid, _))| pid == plugin_id && *iid == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|(_, _, tx)| tx))
                .collect()
        };
        for tx in drained {
            let _ = tx.send(Err(WorktreeManagerError::new(
                ERR_WORKTREE_MANAGER_ERROR,
                format!("plugin '{plugin_id}' stopped: {}", status.detail),
            )));
        }
    }

    /// Handles incoming `RpcInvokeResponse` frames belonging to `pwt_*` requests.
    pub fn handle_control_message(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        let IpcControlMessage::RpcInvokeResponse {
            request_id,
            result,
            error,
            ..
        } = msg
        else {
            return false;
        };
        if !request_id.starts_with("pwt_") {
            return false;
        }
        let waiter = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .get(request_id)
                .is_some_and(|(pid, iid, _)| pid == plugin_id && *iid == instance_id)
            {
                guard.remove(request_id)
            } else {
                None
            }
        };
        if let Some((_, _, tx)) = waiter {
            let outcome = if let Some(sdk_err) = error {
                Err(WorktreeManagerError::new(
                    sdk_err.code.clone(),
                    sdk_err.message.clone(),
                ))
            } else {
                Ok(result.clone().unwrap_or(Value::Null))
            };
            let _ = tx.send(outcome);
        }
        true
    }

    /// Invokes a plugin `WorktreeManager::create` operation with timeout enforcement and persists
    /// `worktreeManagerPluginId` on the resulting [`WorkspaceRecord`].
    pub async fn create_worktree(
        &self,
        registry: &WorkspaceRegistry,
        req: PluginWorktreeCreateRequest,
        preferred_plugin_id: Option<&str>,
    ) -> Result<CreateWorkspaceOutcome, WorktreeManagerError> {
        let entry = self.find_entry(preferred_plugin_id).ok_or_else(|| {
            WorktreeManagerError::new(
                "worktree_manager_unavailable",
                "no active plugin WorktreeManager is registered",
            )
        })?;
        let timeout = self.effective_timeout(&entry.descriptor);
        let val = self
            .invoke_rpc(
                &entry.handle,
                "__lyrel.worktree.create",
                json!({
                    "managerId": entry.descriptor.id,
                    "workspaceId": req.workspace_id,
                    "projectId": req.project_id,
                    "repoRoot": req.repo_root.to_string_lossy(),
                    "baseRef": req.base_ref,
                    "branchAction": req.branch_action,
                    "branchName": req.branch_name,
                    "title": req.title,
                }),
                timeout,
            )
            .await?;

        let cwd = val
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                WorktreeManagerError::new(
                    ERR_WORKTREE_MANAGER_ERROR,
                    "plugin worktree.create response missing non-empty cwd",
                )
            })?
            .to_owned();
        let branch = val
            .get("branch")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or(req.branch_name);
        let display_name = branch
            .clone()
            .or_else(|| {
                Path::new(&cwd)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| cwd.clone());
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let rec = WorkspaceRecord {
            workspace_id: req.workspace_id,
            project_id: req.project_id,
            kind: WorkspaceKind::Worktree,
            backing: BACKING_MANAGED_WORKTREE.to_owned(),
            cwd,
            display_name,
            title: req.title.and_then(|s| {
                let t = s.trim().to_owned();
                (!t.is_empty()).then_some(t)
            }),
            labels: None,
            pinned: false,
            unread: false,
            background: req.background,
            internal: req.internal,
            created_at: now.clone(),
            updated_at: now,
            archived_at: None,
            last_user_message_at: None,
            repo_root: Some(req.repo_root.to_string_lossy().into_owned()),
            branch,
            base_ref: Some(req.base_ref),
            directory_left_behind: None,
            worktree_manager_plugin_id: Some(entry.plugin_id.clone()),
            recovery: None,
        };
        let saved = registry
            .insert_record(rec)
            .map_err(|e| WorktreeManagerError::new(e.code(), e.to_string()))?;
        Ok(CreateWorkspaceOutcome {
            workspace: saved,
            worktree_include: None,
            setup_results: Vec::new(),
        })
    }

    /// Archives/removes a workspace, delegating to the owning plugin `WorktreeManager::remove`
    /// when available and declared, and safely falling back to built-in Git flow whenever the
    /// plugin declines, lacks `supportsRemove`, times out, errors, or is unavailable.
    pub async fn archive_with_fallback(
        &self,
        lyrel_home: &Path,
        registry: &Arc<WorkspaceRegistry>,
        workspace_id: &str,
        force: bool,
    ) -> Result<PluginWorktreeArchiveResult, crate::worktrees::WorktreeError> {
        let rec_opt = registry.get(workspace_id)?;
        let owner_plugin_id = rec_opt
            .as_ref()
            .and_then(|r| r.worktree_manager_plugin_id.clone());

        let mut fallback_reason = None;
        if let (Some(rec), Some(owner)) = (rec_opt, owner_plugin_id) {
            if let Some(entry) = self.find_entry(Some(&owner)) {
                if entry.descriptor.supports_remove {
                    let timeout = self.effective_timeout(&entry.descriptor);
                    match self
                        .invoke_rpc(
                            &entry.handle,
                            "__lyrel.worktree.remove",
                            json!({
                                "managerId": entry.descriptor.id,
                                "workspaceId": rec.workspace_id,
                                "cwd": rec.cwd,
                                "repoRoot": rec.repo_root,
                                "branch": rec.branch,
                                "force": force,
                            }),
                            timeout,
                        )
                        .await
                    {
                        Ok(val) if val.get("handled").and_then(Value::as_bool) == Some(true) => {
                            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                            let directory_removed = val
                                .get("directoryRemoved")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            let archived = registry.update_record(workspace_id, move |r| {
                                r.archived_at = Some(now.clone());
                                r.updated_at = now;
                                r.directory_left_behind = Some(!directory_removed);
                            })?;
                            return Ok(PluginWorktreeArchiveResult {
                                outcome: ArchiveWorkspaceOutcome {
                                    workspace: archived,
                                    directory_removed,
                                    directory_left_behind: !directory_removed,
                                    left_behind_reason: None,
                                    kept_ref: None,
                                    teardown_results: Vec::new(),
                                },
                                handled_by_plugin: true,
                                fallback_reason: None,
                            });
                        }
                        Ok(val) => {
                            let reason = val
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("declined")
                                .to_owned();
                            self.log_warn(
                                &owner,
                                &format!(
                                    "worktreeManager declined remove for '{workspace_id}' ({reason}); falling back to built-in Git"
                                ),
                                json!({ "workspaceId": workspace_id, "reason": reason }),
                            );
                            fallback_reason = Some(reason);
                        }
                        Err(err) => {
                            self.log_warn(
                                &owner,
                                &format!(
                                    "worktreeManager remove failed for '{workspace_id}' ({}); falling back to built-in Git",
                                    err.code
                                ),
                                json!({ "workspaceId": workspace_id, "code": err.code }),
                            );
                            fallback_reason = Some(err.code);
                        }
                    }
                } else {
                    fallback_reason = Some("remove_not_supported".to_owned());
                }
            } else {
                fallback_reason = Some("plugin_unavailable".to_owned());
            }
        }

        let home = lyrel_home.to_path_buf();
        let reg = Arc::clone(registry);
        let ws_id = workspace_id.to_owned();
        let outcome =
            tokio::task::spawn_blocking(move || archive_workspace_safe(&home, &reg, &ws_id, force))
                .await
                .map_err(|e| crate::worktrees::WorktreeError::Storage(e.to_string()))??;
        Ok(PluginWorktreeArchiveResult {
            outcome,
            handled_by_plugin: false,
            fallback_reason,
        })
    }

    /// Restores an archived workspace, delegating to the owning plugin `WorktreeManager::restore`
    /// when available and declared, and safely falling back to built-in Git flow whenever the
    /// plugin declines, lacks `supportsRestore`, times out, errors, or is unavailable.
    pub async fn restore_with_fallback(
        &self,
        lyrel_home: &Path,
        registry: &Arc<WorkspaceRegistry>,
        workspace_id: &str,
    ) -> Result<PluginWorktreeRestoreResult, crate::worktrees::WorktreeError> {
        let rec_opt = registry.get(workspace_id)?;
        let owner_plugin_id = rec_opt
            .as_ref()
            .and_then(|r| r.worktree_manager_plugin_id.clone());

        let mut fallback_reason = None;
        if let (Some(rec), Some(owner)) = (rec_opt, owner_plugin_id) {
            if let Some(entry) = self.find_entry(Some(&owner)) {
                if entry.descriptor.supports_restore {
                    let timeout = self.effective_timeout(&entry.descriptor);
                    match self
                        .invoke_rpc(
                            &entry.handle,
                            "__lyrel.worktree.restore",
                            json!({
                                "managerId": entry.descriptor.id,
                                "workspaceId": rec.workspace_id,
                                "cwd": rec.cwd,
                                "repoRoot": rec.repo_root,
                                "branch": rec.branch,
                                "baseRef": rec.base_ref,
                                "keptCommitSha": rec.recovery.as_ref().and_then(|m| m.kept_commit_sha.clone()),
                                "keptRef": rec.recovery.as_ref().and_then(|m| m.kept_ref.clone()),
                            }),
                            timeout,
                        )
                        .await
                    {
                        Ok(val) if val.get("handled").and_then(Value::as_bool) == Some(true) => {
                            let new_cwd = val
                                .get("cwd")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let new_branch = val
                                .get("branch")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                            let restored = registry.update_record(workspace_id, move |r| {
                                if let Some(c) = new_cwd {
                                    r.cwd = c;
                                }
                                if let Some(b) = new_branch {
                                    r.branch = Some(b);
                                }
                                r.archived_at = None;
                                r.directory_left_behind = Some(false);
                                r.updated_at = now;
                            })?;
                            return Ok(PluginWorktreeRestoreResult {
                                workspace: restored,
                                handled_by_plugin: true,
                                fallback_reason: None,
                            });
                        }
                        Ok(val) => {
                            let reason = val
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("declined")
                                .to_owned();
                            self.log_warn(
                                &owner,
                                &format!(
                                    "worktreeManager declined restore for '{workspace_id}' ({reason}); falling back to built-in Git"
                                ),
                                json!({ "workspaceId": workspace_id, "reason": reason }),
                            );
                            fallback_reason = Some(reason);
                        }
                        Err(err) => {
                            self.log_warn(
                                &owner,
                                &format!(
                                    "worktreeManager restore failed for '{workspace_id}' ({}); falling back to built-in Git",
                                    err.code
                                ),
                                json!({ "workspaceId": workspace_id, "code": err.code }),
                            );
                            fallback_reason = Some(err.code);
                        }
                    }
                } else {
                    fallback_reason = Some("restore_not_supported".to_owned());
                }
            } else {
                fallback_reason = Some("plugin_unavailable".to_owned());
            }
        }

        let home = lyrel_home.to_path_buf();
        let reg = Arc::clone(registry);
        let ws_id = workspace_id.to_owned();
        let workspace =
            tokio::task::spawn_blocking(move || restore_workspace_recovery(&home, &reg, &ws_id))
                .await
                .map_err(|e| crate::worktrees::WorktreeError::Storage(e.to_string()))??;
        Ok(PluginWorktreeRestoreResult {
            workspace,
            handled_by_plugin: false,
            fallback_reason,
        })
    }

    async fn invoke_rpc(
        &self,
        handle: &Arc<PluginProcessHandle>,
        method: &str,
        input: Value,
        timeout: Duration,
    ) -> Result<Value, WorktreeManagerError> {
        let request_id = format!(
            "pwt_{}",
            self.next_request_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                request_id.clone(),
                (handle.plugin_id.clone(), handle.instance_id, tx),
            );

        let msg = IpcControlMessage::RpcInvokeRequest {
            request_id: request_id.clone(),
            method: method.to_owned(),
            input: Some(input),
            caller: RpcCaller {
                account_id: plugin_service_account(&handle.plugin_id),
                client_id: Some("daemon:worktree_manager".to_owned()),
                is_local: true,
            },
        };
        if let Err(err) = handle.send_control(msg).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            return Err(WorktreeManagerError::new(ERR_WORKTREE_MANAGER_ERROR, err));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(WorktreeManagerError::new(
                ERR_WORKTREE_MANAGER_ERROR,
                format!("plugin '{}' dropped worktree RPC channel", handle.plugin_id),
            )),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                Err(WorktreeManagerError::new(
                    ERR_WORKTREE_MANAGER_TIMEOUT,
                    format!(
                        "plugin '{}' worktree operation '{method}' timed out after {}ms",
                        handle.plugin_id,
                        timeout.as_millis()
                    ),
                ))
            }
        }
    }

    fn log_warn(&self, plugin_id: &str, message: &str, fields: Value) {
        if let Some(rt) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        {
            rt.logs().append_entry(
                rt.lyrel_home(),
                plugin_id,
                PluginLogLevel::Warn,
                message,
                Some(fields),
            );
        }
    }
}

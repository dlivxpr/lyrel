//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};

use super::{HostApi, host_id_from};
use crate::dto::fs_transfer::*;
use crate::dto::projects_workspaces::*;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::replica_cache::CachedWorkspaceLabel;
use crate::runtime::engine_dispatch::{
    merge_payload_preserving_reserved, register_owned_subscription,
};
use crate::runtime::host_registry::core;
use crate::runtime::{current_wall_ms, record_host_latency, send_host_rpc};

impl HostApi {
    /// Subscribes to directory updates (`owned_subscriptions`); auto-restores on reconnect.
    pub(super) fn subscribe_directory_impl(
        &self,
        scope: String,
        listener: Callback<Value>,
    ) -> Result<Stop, String> {
        register_owned_subscription(&self.host_id, "directory", &scope, listener)
    }

    /// Lists registered projects (offline-first cache fallback when disconnected).
    pub(super) async fn list_projects_impl(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({ "type": "project.list.request" }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(payload) = resp.get("payload") {
                    let sync = payload.get("sync");
                    let generation = sync
                        .and_then(|s| s.get("generation"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let seq = sync
                        .and_then(|s| s.get("headSeq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if let Some(arr) = payload.get("projects").and_then(Value::as_array) {
                        let upserts: Vec<(String, Value)> = arr
                            .iter()
                            .filter_map(|item| {
                                let id = item.get("projectId").and_then(Value::as_str)?;
                                Some((id.to_owned(), item.clone()))
                            })
                            .collect();
                        let _ = cache.commit_network_snapshot(
                            &host_id,
                            "projects",
                            generation,
                            seq,
                            &upserts,
                            &[],
                        );
                    }
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(Some(cached)) = cache.load_scope_on_demand(&host_id, "projects") {
                    let items: Vec<Value> = cached.entities.into_values().collect();
                    return Ok(json!({
                        "type": "project.list.response",
                        "fromCache": true,
                        "payload": { "projects": items },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Registers a local directory as a Project.
    pub(super) async fn add_project_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "project.add.request", "cwd": cwd }),
            true,
            10_000,
        )
        .await
    }

    /// Renames a Project.
    pub(super) async fn rename_project_impl(
        this: Instance<Self>,
        project_id: String,
        custom_name: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "project.rename.request",
                "projectId": project_id,
                "customName": custom_name,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Removes a Project from the daemon registry.
    pub(super) async fn remove_project_impl(
        this: Instance<Self>,
        project_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "project.remove.request", "projectId": project_id }),
            true,
            10_000,
        )
        .await
    }

    /// Lists workspaces (offline-first cache fallback when disconnected).
    pub(super) async fn list_workspaces_impl(
        this: Instance<Self>,
        include_background: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({
                "type": "fetch_workspaces_request",
                "includeBackground": include_background.unwrap_or(false),
                "filter": {},
                "sort": {},
                "page": {},
                "subscribe": false,
            }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(payload) = resp.get("payload") {
                    let sync = payload.get("sync");
                    let generation = sync
                        .and_then(|s| s.get("generation"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let seq = sync
                        .and_then(|s| s.get("headSeq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if let Some(arr) = payload.get("entries").and_then(Value::as_array) {
                        let upserts: Vec<(String, Value)> = arr
                            .iter()
                            .filter_map(|item| {
                                let id = item
                                    .get("workspaceId")
                                    .or_else(|| item.get("id"))
                                    .and_then(Value::as_str)?;
                                Some((id.to_owned(), item.clone()))
                            })
                            .collect();
                        let _ = cache.commit_network_snapshot(
                            &host_id,
                            "workspaces",
                            generation,
                            seq,
                            &upserts,
                            &[],
                        );
                    }
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(Some(cached)) = cache.load_scope_on_demand(&host_id, "workspaces") {
                    let items: Vec<Value> = cached.entities.into_values().collect();
                    return Ok(json!({
                        "type": "fetch_workspaces_response",
                        "fromCache": true,
                        "payload": { "entries": items },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Creates a pure-directory workspace (non-idempotent without `idempotencyKey` -> never auto-replayed!).
    pub(super) async fn create_directory_workspace_impl(
        this: Instance<Self>,
        cwd: String,
        project_id: Option<String>,
        title: Option<String>,
        idempotency_key: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": {
                "kind": "directory",
                "cwd": cwd,
                "projectId": project_id,
            },
            "title": title,
        });
        if let Some(key) = idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Lists Git branch suggestions for a repository (`branch_suggestions_request`).
    pub(super) async fn list_branch_suggestions_impl(
        this: Instance<Self>,
        cwd: String,
        query: Option<String>,
    ) -> Result<BranchSuggestionsDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "branch_suggestions_request",
                "cwd": cwd,
                "query": query.unwrap_or_default(),
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_branch_suggestions(&resp))
    }

    /// Validates a Git branch name against the target repository (`validate_branch_request`).
    pub(super) async fn validate_branch_impl(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<ValidateBranchDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "validate_branch_request",
                "cwd": cwd,
                "branch": branch,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_validate_branch(&resp))
    }

    /// Discovers existing Git worktrees for a repository (`checkout.worktrees.list.request`).
    pub(super) async fn list_worktrees_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Vec<DiscoveredWorktreeDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.worktrees.list.request",
                "cwd": cwd,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_discovered_worktrees(&resp))
    }

    /// Creates a new managed **Worktree** workspace (`BranchOff` or `CheckOut`).
    pub(super) async fn create_worktree_workspace_impl(
        this: Instance<Self>,
        input: CreateWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut source = json!({
            "isolation": "new_worktree",
            "repoRoot": input.repo_root,
            "baseRef": input.base_ref,
            "branchAction": input.branch_action.wire_str(),
        });
        if let Some(project_id) = input.project_id {
            source["projectId"] = Value::String(project_id);
        }
        if let Some(branch_name) = input.branch_name.filter(|s| !s.trim().is_empty()) {
            source["branchName"] = Value::String(branch_name);
        }
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": source,
            "title": input.title,
        });
        if let Some(key) = input.idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }

    /// Attaches an **Existing worktree** as a workspace (external worktrees are never removed).
    pub(super) async fn attach_existing_worktree_impl(
        this: Instance<Self>,
        input: AttachWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut source = json!({
            "isolation": "existing_worktree",
            "path": input.worktree_path,
        });
        if let Some(repo_root) = input.repo_root {
            source["repoRoot"] = Value::String(repo_root);
        }
        if let Some(project_id) = input.project_id {
            source["projectId"] = Value::String(project_id);
        }
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": source,
            "title": input.title,
        });
        if let Some(key) = input.idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Inspects safe-archive consequences for one or more workspaces.
    pub(super) async fn inspect_archive_impl(
        this: Instance<Self>,
        workspace_ids: Vec<String>,
    ) -> Result<Vec<ArchiveInspectEntryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.archive.inspect.request",
                "workspaceIds": workspace_ids,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_archive_inspect(&resp))
    }

    /// Archives a workspace safely (pass `force: true` only after explicit user confirmation).
    pub(super) async fn archive_workspace_impl(
        this: Instance<Self>,
        workspace_id: String,
        force: Option<bool>,
    ) -> Result<ArchiveWorkspaceResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "archive_workspace_request",
                "workspaceId": workspace_id,
                "force": force.unwrap_or(false),
            }),
            false,
            30_000,
        )
        .await?;
        Ok(parse_archive_workspace_result(&resp))
    }

    /// Lists archived workspaces for Undo and Recovery flows (`workspace.archive.list.request`).
    pub(super) async fn list_archived_workspaces_impl(
        this: Instance<Self>,
        limit: Option<u32>,
        include_background: Option<bool>,
    ) -> Result<Vec<ArchivedWorkspaceSummaryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.archive.list.request",
                "limit": limit.unwrap_or(50),
                "includeBackground": include_background.unwrap_or(false),
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_archived_workspaces(&resp))
    }

    /// Unarchives a previously archived workspace (`workspace.archive.undo.request`).
    pub(super) async fn unarchive_workspace_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.archive.undo.request", "workspaceId": workspace_id }),
            false,
            30_000,
        )
        .await
    }

    /// Inspects whether an archived workspace can be recovered (`refs/lyrel/kept-commits/`).
    pub(super) async fn inspect_workspace_recovery_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<RecoveryInspectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.recovery.inspect.request",
                "workspaceId": workspace_id,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_recovery_inspect(&resp))
    }

    /// Restores an archived workspace using its preserved directory or kept-commit ref.
    pub(super) async fn restore_workspace_recovery_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.recovery.restore.request",
                "workspaceId": workspace_id,
            }),
            false,
            30_000,
        )
        .await
    }

    /// Marks a workspace as unread (`workspace.mark_unread.request`).
    pub(super) async fn mark_workspace_unread_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.mark_unread.request",
                "workspaceId": workspace_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(resp
            .get("payload")
            .and_then(|p| p.get("workspace"))
            .and_then(|w| w.get("unread"))
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }

    /// Clears a workspace's unread / attention state (`workspace.clear_attention.request`).
    pub(super) async fn clear_workspace_attention_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.clear_attention.request",
                "workspaceId": workspace_id,
            }),
            false,
            15_000,
        )
        .await?;
        let unread = resp
            .get("payload")
            .and_then(|p| p.get("workspace"))
            .and_then(|w| w.get("unread"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(!unread)
    }

    /// Reads `lyrel.json` (fallback `paseo.json`) and its optimistic-concurrency revision.
    pub(super) async fn read_project_config_impl(
        this: Instance<Self>,
        repo_root: String,
    ) -> Result<ProjectConfigReadResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "read_project_config_request",
                "repoRoot": repo_root,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_project_config_read(&resp))
    }

    /// Writes `lyrel.json` (or active `paseo.json`) using `expected_revision` optimistic locking.
    /// Surfaces `stale_project_config` conflicts via `staleConflict` and `currentRevision`.
    pub(super) async fn write_project_config_impl(
        this: Instance<Self>,
        repo_root: String,
        config_json: String,
        expected_revision: Option<ProjectConfigRevisionDto>,
    ) -> Result<ProjectConfigWriteResultDto, String> {
        let host_id = host_id_from(&this)?;
        let parsed_config: Value = serde_json::from_str(&config_json).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("invalid project config JSON: {err}"),
                false,
            )
        })?;
        let expected_val = expected_revision.map(|r| {
            json!({
                "mtimeMs": r.mtime_ms,
                "size": r.size,
            })
        });
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "write_project_config_request",
                "repoRoot": repo_root,
                "config": parsed_config,
                "expectedRevision": expected_val,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(parse_project_config_write(&resp))
    }

    /// Sets or clears a workspace's custom title.
    pub(super) async fn set_workspace_title_impl(
        this: Instance<Self>,
        workspace_id: String,
        title: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.title.set.request", "workspaceId": workspace_id, "title": title }),
            true,
            10_000,
        )
        .await
    }

    /// Pins or unpins a workspace.
    pub(super) async fn set_workspace_pin_impl(
        this: Instance<Self>,
        workspace_id: String,
        pinned: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.pin.set.request", "workspaceId": workspace_id, "pinned": pinned }),
            true,
            10_000,
        )
        .await
    }

    /// Lists workspace labels for this host (updates independent per-Host `ReplicaCache` replica).
    pub(super) async fn list_workspace_labels_impl(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({ "type": "workspace.label.list.request" }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(arr) = resp
                    .get("payload")
                    .and_then(|p| p.get("labels"))
                    .and_then(Value::as_array)
                {
                    let labels: Vec<CachedWorkspaceLabel> = arr
                        .iter()
                        .filter_map(|item| {
                            Some(CachedWorkspaceLabel {
                                name: item.get("name")?.as_str()?.to_owned(),
                                color: item.get("color")?.as_str()?.to_owned(),
                            })
                        })
                        .collect();
                    let _ = cache.set_host_labels(&host_id, &labels);
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(labels) = cache.get_host_labels(&host_id)
                    && !labels.is_empty()
                {
                    return Ok(json!({
                        "type": "workspace.label.list.response",
                        "fromCache": true,
                        "payload": { "labels": labels },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Assigns or removes a label on a workspace.
    pub(super) async fn set_workspace_label_assignment_impl(
        this: Instance<Self>,
        workspace_id: String,
        label: String,
        assigned: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.label.assignment.set.request",
                "workspaceId": workspace_id,
                "label": label,
                "assigned": assigned,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Renames or recolors a workspace label.
    pub(super) async fn update_workspace_label_impl(
        this: Instance<Self>,
        name: String,
        new_name: Option<String>,
        color: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.label.update.request",
                "name": name,
                "newName": new_name,
                "color": color,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Deletes a workspace label.
    pub(super) async fn delete_workspace_label_impl(
        this: Instance<Self>,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.label.delete.request", "name": name }),
            false,
            10_000,
        )
        .await
    }

    /// Creates a new project directory under `parent_path` and registers it as a project (`project.create_directory.request`).
    pub(super) async fn create_project_directory_impl(
        this: Instance<Self>,
        parent_path: String,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "project.create_directory.request",
                "parentPath": parent_path,
                "name": name,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Clones a GitHub/Git repository into `target_directory` and registers it as a project (`project.github.clone.request`).
    pub(super) async fn clone_github_project_impl(
        this: Instance<Self>,
        repo: String,
        target_directory: String,
        clone_protocol: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "project.github.clone.request",
            "repo": repo,
            "targetDirectory": target_directory,
        });
        if let Some(proto) = clone_protocol {
            msg["cloneProtocol"] = Value::String(proto);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }

    /// Requests filesystem directory suggestions (`@` mentions & remote Add Project).
    pub(super) async fn directory_suggestions_impl(
        this: Instance<Self>,
        cwd: String,
        query: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "directory_suggestions_request",
            "cwd": cwd,
            "query": query,
        });
        if let Some(opts) = options {
            merge_payload_preserving_reserved(&mut msg, opts, &["type", "cwd", "query"]);
        }
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Opens a file/directory with the host OS default application (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub(super) async fn open_path_impl(
        _this: Instance<Self>,
        path: String,
    ) -> Result<bool, String> {
        open_native_path(&path)
    }

    /// Reveals a file/directory in the host OS file manager (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub(super) async fn reveal_path_impl(
        _this: Instance<Self>,
        path: String,
    ) -> Result<bool, String> {
        reveal_native_path(&path)
    }

    /// Sends a session-layer RTT `ping` (isolated from the top-level keepalive `ping`),
    /// updating `HostSummaryDto.latencyMs` when connected.
    pub(super) async fn ping_rtt_impl(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let started = std::time::Instant::now();
        let sent_at = current_wall_ms();
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "ping", "clientSentAt": sent_at }),
            true,
            5_000,
        )
        .await?;
        let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        record_host_latency(&host_id, rtt_ms);
        Ok(resp)
    }
}

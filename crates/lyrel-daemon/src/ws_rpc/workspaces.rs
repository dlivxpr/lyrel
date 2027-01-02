//! WebSocket RPC handlers for workspace lifecycle, directory suggestions, script output
//! extensions, and live workspace/script event forwarders.

use std::sync::Arc;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::checkout_forge::CheckoutForgeOutbound;
use lyrel_protocol::session::workspaces::{
    ScriptOutputOutbound, WorkspaceScriptOutputRequest, WorkspaceScriptOutputResponsePayload,
    WorkspacesInbound, WorkspacesOutbound,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::dispatcher::workspace_sync_value;
use super::outbound_sender::{OutboundSender, send_rpc_error, send_session_json};
use super::workspace_archive_guard::{
    ArchivingScopeGuard, cleanup_workspace_handles_before_archive,
};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::directory_suggestions::{SearchDirectoryEntriesOptions, search_directory_entries};
use crate::directory_sync::BackgroundVisibility;
use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE};
use crate::receipts::{
    CreationKind, CreationPhase, CreationSnapshot, now_epoch_ms as receipt_now_ms,
};
use crate::workspaces::WorkspaceRecord;
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace, inspect_archive,
    inspect_workspace_recovery,
};
use lyrel_plugin_sdk::hooks::PluginHookName;

pub(crate) fn handle_workspaces_message(
    msg: WorkspacesInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        WorkspacesInbound::WorkspaceCreateRequest(req) => {
            let isolation = match parse_workspace_isolation(&req.source) {
                Ok(iso) => iso,
                Err((code, msg)) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("workspace.create.request"),
                        code,
                        &msg,
                    );
                    return;
                }
            };
            let project_id = req
                .source
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let background = req.background.unwrap_or(false);
            let internal = req.internal.unwrap_or(false);
            let desired_id = req
                .workspace_id
                .clone()
                .unwrap_or_else(|| format!("ws_{}", uuid::Uuid::new_v4().simple()));

            // Apply 14-day creation receipt idempotency when client supplies `idempotencyKey`.
            let now_ms = receipt_now_ms();
            let admission = if let Some(ref key) = req.idempotency_key {
                let fp_payload = json!({
                    "source": req.source,
                    "title": req.title,
                    "background": background,
                    "internal": internal,
                });
                match state.creation_receipts.begin_or_lookup(
                    CreationKind::Workspace,
                    key,
                    &fp_payload,
                    &desired_id,
                    &[&desired_id],
                    now_ms,
                ) {
                    Ok(adm) => Some(adm),
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("workspace.create.request"),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                }
            } else {
                None
            };

            if let Some(ref adm) = admission
                && !adm.is_new()
            {
                let existing_ws = adm
                    .snapshot
                    .resource_id
                    .as_deref()
                    .and_then(|id| state.workspaces.get(id).ok().flatten());
                send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceCreateResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": existing_ws,
                            "replayed": true,
                        }),
                    },
                );
                return;
            }

            let target_id = admission
                .as_ref()
                .and_then(|a| a.snapshot.resource_id.clone())
                .unwrap_or(desired_id);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let title = req.title;
            tokio::spawn(async move {
                let is_new_worktree = matches!(isolation, WorkspaceIsolation::NewWorktree { .. });
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceCreateBefore,
                        json!({
                            "workspaceId": target_id,
                            "projectId": project_id,
                            "title": title,
                            "isWorktree": is_new_worktree,
                            "background": background,
                            "internal": internal,
                        }),
                        None,
                    )
                    .await
                {
                    if let Some(adm) = admission {
                        let _ = state.creation_receipts.complete(
                            &adm.identity,
                            CreationSnapshot {
                                kind: CreationKind::Workspace,
                                phase: CreationPhase::Failed,
                                resource_id: None,
                                error_code: Some(err.code.clone()),
                                error_message: Some(err.message.clone()),
                            },
                            receipt_now_ms(),
                        );
                    }
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace_create_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                if is_new_worktree
                    && let Err(err) = state
                        .plugins
                        .hooks()
                        .run_blocking(
                            PluginHookName::WorktreeCreateBefore,
                            json!({
                                "workspaceId": target_id,
                                "projectId": project_id,
                                "title": title,
                            }),
                            None,
                        )
                        .await
                {
                    if let Some(adm) = admission {
                        let _ = state.creation_receipts.complete(
                            &adm.identity,
                            CreationSnapshot {
                                kind: CreationKind::Workspace,
                                phase: CreationPhase::Failed,
                                resource_id: None,
                                error_code: Some(err.code.clone()),
                                error_message: Some(err.message.clone()),
                            },
                            receipt_now_ms(),
                        );
                    }
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace_create_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                let res: Result<
                    Result<crate::worktrees::CreateWorkspaceOutcome, (String, String)>,
                    tokio::task::JoinError,
                > = if is_new_worktree && state.plugins.worktree_managers().has_active_manager() {
                    match isolation {
                        WorkspaceIsolation::NewWorktree {
                            repo_root,
                            base_ref,
                            branch_action,
                            branch_name,
                        } => Ok(state
                            .plugins
                            .worktree_managers()
                            .create_worktree(
                                &state.workspaces,
                                crate::plugins::PluginWorktreeCreateRequest {
                                    workspace_id: target_id,
                                    project_id,
                                    repo_root,
                                    base_ref,
                                    branch_action,
                                    branch_name,
                                    title,
                                    background,
                                    internal,
                                },
                                None,
                            )
                            .await
                            .map_err(|e| (e.code, e.message))),
                        other => {
                            let state_blocking = Arc::clone(&state);
                            tokio::task::spawn_blocking(move || {
                                create_workspace(
                                    state_blocking.file_guard.lyrel_home(),
                                    &state_blocking.workspaces,
                                    CreateWorkspaceOptions {
                                        explicit_id: Some(target_id),
                                        project_id,
                                        isolation: other,
                                        title,
                                        background,
                                        internal,
                                    },
                                )
                                .map_err(|e| (e.code().to_owned(), e.to_string()))
                            })
                            .await
                        }
                    }
                } else {
                    let state_blocking = Arc::clone(&state);
                    tokio::task::spawn_blocking(move || {
                        create_workspace(
                            state_blocking.file_guard.lyrel_home(),
                            &state_blocking.workspaces,
                            CreateWorkspaceOptions {
                                explicit_id: Some(target_id),
                                project_id,
                                isolation,
                                title,
                                background,
                                internal,
                            },
                        )
                        .map_err(|e| (e.code().to_owned(), e.to_string()))
                    })
                    .await
                };
                match res {
                    Ok(Ok(outcome)) => {
                        let ws_cwd_path = std::path::Path::new(&outcome.workspace.cwd);
                        state
                            .git_runtime_store
                            .register_workspace(&outcome.workspace.workspace_id, ws_cwd_path);
                        state
                            .checkout_worktree_watcher
                            .register_workspace_async(&outcome.workspace.workspace_id, ws_cwd_path)
                            .await;
                        if let (Some(pid), Some(rr)) = (
                            outcome.workspace.project_id.as_deref(),
                            outcome.workspace.repo_root.as_deref(),
                        ) {
                            state
                                .git_root_watcher
                                .watch_project_root(pid, std::path::Path::new(rr));
                        }
                        if is_new_worktree
                            && let Err(err) = state
                                .plugins
                                .hooks()
                                .run_blocking(
                                    PluginHookName::WorktreeCreateAfter,
                                    json!({
                                        "workspaceId": outcome.workspace.workspace_id,
                                        "projectId": outcome.workspace.project_id,
                                        "cwd": outcome.workspace.cwd,
                                        "branch": outcome.workspace.branch,
                                    }),
                                    None,
                                )
                                .await
                        {
                            if let Some(adm) = admission {
                                let _ = state.creation_receipts.complete(
                                    &adm.identity,
                                    CreationSnapshot {
                                        kind: CreationKind::Workspace,
                                        phase: CreationPhase::Failed,
                                        resource_id: Some(outcome.workspace.workspace_id.clone()),
                                        error_code: Some(err.code.clone()),
                                        error_message: Some(err.message.clone()),
                                    },
                                    receipt_now_ms(),
                                );
                            }
                            send_rpc_error(
                                &sender,
                                &request_id,
                                Some("workspace_create_request"),
                                &err.code,
                                &err.message,
                            );
                            return;
                        }
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceCreateAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "projectId": outcome.workspace.project_id,
                                "cwd": outcome.workspace.cwd,
                                "kind": outcome.workspace.kind,
                            }),
                        );
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Completed,
                                    resource_id: Some(outcome.workspace.workspace_id.clone()),
                                    error_code: None,
                                    error_message: None,
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceCreateResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "worktreeInclude": outcome.worktree_include,
                                    "setupResults": outcome.setup_results,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, message))) => {
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Failed,
                                    resource_id: None,
                                    error_code: Some(code.clone()),
                                    error_message: Some(message.clone()),
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.create.request"),
                            &code,
                            &message,
                        );
                    }
                    Err(join_err) => {
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Failed,
                                    resource_id: None,
                                    error_code: Some("internal_error".to_owned()),
                                    error_message: Some(join_err.to_string()),
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.create.request"),
                            "internal_error",
                            &join_err.to_string(),
                        );
                    }
                }
            });
        }
        WorkspacesInbound::FetchWorkspacesRequest(req) => {
            let include_bg = req.include_background.unwrap_or(false);
            let visibility = if include_bg {
                BackgroundVisibility::Include
            } else {
                BackgroundVisibility::Exclude
            };
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            match state.workspaces.list(include_bg, false) {
                Ok(list) => {
                    for ws in &list {
                        let ws_path = std::path::Path::new(&ws.cwd);
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, ws_path);
                        state
                            .checkout_worktree_watcher
                            .register_workspace(&ws.workspace_id, ws_path);
                    }
                    let snapshot: Vec<Value> =
                        list.into_iter().filter_map(workspace_sync_value).collect();
                    let synced = state
                        .directory_sync
                        .synchronize_workspaces(&snapshot, cursor_gen, after_seq, visibility);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::FetchWorkspacesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "entries": synced.entries,
                                "emptyProjects": [],
                                "pageInfo": { "nextCursor": null, "prevCursor": null, "hasMore": false },
                                "sync": synced.sync,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspaces_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::FetchWorkspaceRequest(req) => {
            match state.workspaces.get(&req.workspace_id) {
                Ok(Some(ws)) => send_session_json(
                    sender,
                    &WorkspacesOutbound::FetchWorkspaceResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": ws,
                        }),
                    },
                ),
                Ok(None) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspace_request"),
                    "workspace_not_found",
                    "Workspace not found",
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspace_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::ArchiveWorkspaceRequest(req) => {
            let force = req.force.unwrap_or(false);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let warnings = match state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceArchiveBefore,
                        json!({
                            "workspaceId": workspace_id,
                            "force": force,
                        }),
                        None,
                    )
                    .await
                {
                    Ok(hook_outcome) => hook_outcome.warnings,
                    Err(err) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("archive_workspace_request"),
                            &err.code,
                            &err.message,
                        );
                        return;
                    }
                };
                let _archiving_guard = ArchivingScopeGuard::enter(&state, &workspace_id);
                cleanup_workspace_handles_before_archive(&state, &workspace_id).await;
                let res = state
                    .plugins
                    .worktree_managers()
                    .archive_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                        force,
                    )
                    .await
                    .map(|r| r.outcome);
                match res {
                    Ok(outcome) => {
                        state
                            .git_runtime_store
                            .unregister_workspace_by_id(&outcome.workspace.workspace_id);
                        if let Some(val) = workspace_sync_value(outcome.workspace.clone())
                            && let Ok(mut archive) = state.workspace_archive_sync.lock()
                        {
                            archive.replace(val);
                        }
                        publish_workspace_update(&state, &outcome.workspace);
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceArchiveAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "directoryRemoved": outcome.directory_removed,
                                "directoryLeftBehind": outcome.directory_left_behind,
                            }),
                        );
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::ArchiveWorkspaceResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "directoryRemoved": outcome.directory_removed,
                                    "directoryLeftBehind": outcome.directory_left_behind,
                                    "leftBehindReason": outcome.left_behind_reason,
                                    "keptRef": outcome.kept_ref,
                                    "teardownResults": outcome.teardown_results,
                                    "warnings": warnings,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("archive_workspace_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceArchiveInspectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_ids = req.workspace_ids;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    inspect_archive(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_ids,
                    )
                })
                .await;
                match res {
                    Ok(Ok(entries)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceArchiveInspectResponse {
                            payload: json!({
                                "requestId": request_id,
                                "entries": entries,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.inspect.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceArchiveUndoRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = state
                    .plugins
                    .worktree_managers()
                    .restore_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                    )
                    .await
                    .map(|r| r.workspace);
                match res {
                    Ok(ws) => {
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, std::path::Path::new(&ws.cwd));
                        if let Ok(mut archive) = state.workspace_archive_sync.lock() {
                            archive.remove_with_update(&ws.workspace_id, None);
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceArchiveUndoResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": ws,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.undo.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceRecoveryInspectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    inspect_workspace_recovery(&state.workspaces, &workspace_id)
                })
                .await;
                match res {
                    Ok(Ok(info)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceRecoveryInspectResponse {
                            payload: json!({
                                "requestId": request_id,
                                "recovery": info,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.inspect.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceRecoveryRestoreRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = state
                    .plugins
                    .worktree_managers()
                    .restore_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                    )
                    .await
                    .map(|r| r.workspace);
                match res {
                    Ok(ws) => {
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, std::path::Path::new(&ws.cwd));
                        if let Ok(mut archive) = state.workspace_archive_sync.lock() {
                            archive.remove_with_update(&ws.workspace_id, None);
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceRecoveryRestoreResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": ws,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.restore.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceBaseBranchSetRequest(req) => {
            let base = req.base_ref;
            match state.workspaces.update_record(&req.workspace_id, move |r| {
                r.base_ref = Some(base);
                r.updated_at =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            }) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceBaseBranchSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": ws,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.base_branch.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceArchiveListRequest(req) => {
            let include_bg = req.include_background.unwrap_or(false);
            match state
                .workspaces
                .list_archived(req.limit as usize, include_bg)
            {
                Ok(items) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceArchiveListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "entries": items,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.archive.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceTitleSetRequest(req) => {
            match state.workspaces.set_title(&req.workspace_id, req.title) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceTitleSetResponse {
                        payload: json!({ "requestId": req.request_id, "workspace": ws }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.title.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspacePinSetRequest(req) => {
            match state.workspaces.set_pin(&req.workspace_id, req.pinned) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspacePinSetResponse {
                        payload: json!({ "requestId": req.request_id, "workspace": ws }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.pin.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceMarkUnreadRequest(req) => {
            match state.workspaces.set_unread(&req.workspace_id, true) {
                Ok(ws) => {
                    publish_workspace_update(state, &ws);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::WorkspaceMarkUnreadResponse {
                            payload: json!({ "requestId": req.request_id, "workspace": ws }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.mark_unread.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceClearAttentionRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                match state.workspaces.set_unread(&workspace_id, false) {
                    Ok(ws) => {
                        if let Ok(terms) = state
                            .terminals
                            .list_terminals(None, Some(&workspace_id))
                            .await
                        {
                            for term in terms {
                                // `mark_terminal_read` clears `finished` ONLY and preserves `needs_input`.
                                let _ = state.terminals.mark_terminal_read(&term.terminal_id);
                            }
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceClearAttentionResponse {
                                payload: json!({ "requestId": request_id, "workspace": ws }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.clear_attention.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceLabelListRequest(req) => {
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            match state.labels.list() {
                Ok(snapshot) => {
                    let synced = state
                        .labels
                        .sequence()
                        .synchronize(&snapshot, cursor_gen, after_seq);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::WorkspaceLabelListResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "labels": synced.labels,
                                "sync": {
                                    "mode": synced.mode,
                                    "generation": synced.generation,
                                    "headSeq": synced.head_seq,
                                    "removals": synced.removals,
                                },
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelAssignmentSetRequest(req) => {
            match state
                .labels
                .set_assignment(&req.workspace_id, &req.label, req.assigned)
            {
                Ok(labels) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelAssignmentSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspaceId": req.workspace_id,
                            "labels": labels,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.assignment.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelUpdateRequest(req) => {
            match state
                .labels
                .update_label(&req.name, req.new_name, req.color)
            {
                Ok(label) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelUpdateResponse {
                        payload: json!({ "requestId": req.request_id, "label": label }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.update.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelDeleteInspectRequest(req) => {
            match state.labels.inspect_delete(&req.name) {
                Ok(count) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelDeleteInspectResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "name": req.name,
                            "workspaceCount": count,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.delete.inspect.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelDeleteRequest(req) => {
            match state.labels.delete_label(&req.name) {
                Ok(()) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelDeleteResponse {
                        payload: json!({ "requestId": req.request_id, "deleted": true }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.delete.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceSetupRunRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let workspace = match state.workspaces.get(&workspace_id) {
                    Ok(Some(ws)) => ws,
                    Ok(None) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.setup.run.request"),
                            "workspace_not_found",
                            &format!("Workspace '{workspace_id}' not found"),
                        );
                        return;
                    }
                    Err(err) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.setup.run.request"),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let cwd = std::path::PathBuf::from(&workspace.cwd);
                let repo_root = workspace
                    .repo_root
                    .as_deref()
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| cwd.clone());
                let ws_id = workspace.workspace_id.clone();
                let res = tokio::task::spawn_blocking(move || {
                    if crate::git_cli::is_worktree_untrusted(&repo_root) {
                        (true, Vec::new())
                    } else {
                        (
                            false,
                            crate::project_config::run_worktree_setup_commands(
                                &repo_root, &cwd, &ws_id,
                            ),
                        )
                    }
                })
                .await;
                match res {
                    Ok((skipped_untrusted, results)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceSetupRunResponse {
                            payload: json!({
                                "requestId": request_id,
                                "workspaceId": workspace_id,
                                "skippedUntrusted": skipped_untrusted,
                                "results": results,
                            }),
                        },
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.setup.run.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptListRequest(req) => {
            match state.workspace_scripts.list_scripts(&req.workspace_id) {
                Ok(scripts) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceScriptListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspaceId": req.workspace_id,
                            "scripts": scripts,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.script.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::StartWorkspaceScriptRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .start_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::StartWorkspaceScriptResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::StartWorkspaceScriptResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptStartRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .start_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStartResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStartResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptStopRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .stop_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStopResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStopResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptTunnelOpenRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .open_service_tunnel(&req.workspace_id, &req.script_name, &req.provider_id)
                    .await
                {
                    Ok(tunnel) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "tunnel": tunnel,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptTunnelCloseRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .close_service_tunnel(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(tunnel) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "tunnel": tunnel,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        other => {
            send_rpc_error(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Operation not implemented",
            );
        }
    }
}

pub(crate) fn try_handle_lyrel_script_output_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if tag != "lyrel.script.output.request" && tag != "workspace.script.output.request" {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if tag.starts_with("lyrel.")
        && let Err(err) = validate_lyrel_extension_tag(tag)
    {
        send_rpc_error(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let req: WorkspaceScriptOutputRequest = match serde_json::from_value(raw_json.clone()) {
        Ok(req) => req,
        Err(err) => {
            send_rpc_error(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };
    let project_id = state
        .workspaces
        .get(&req.workspace_id)
        .ok()
        .flatten()
        .and_then(|w| w.project_id);
    if !authz.allows_permission_for(
        DaemonPermission::WorkspaceRead,
        &ResourceTarget::Workspace {
            workspace_id: &req.workspace_id,
            project_id: project_id.as_deref(),
        },
    ) {
        send_rpc_error(
            sender,
            &req.request_id,
            Some(tag),
            "permission_denied",
            "Missing workspace:read permission",
        );
        return true;
    }

    let snap = state
        .workspace_scripts
        .output_snapshot(&req.workspace_id, &req.script_name);
    if tag == "workspace.script.output.request" {
        send_session_json(
            sender,
            &json!({
                "type": "workspace.script.output.response",
                "payload": WorkspaceScriptOutputResponsePayload {
                    request_id: req.request_id,
                    workspace_id: req.workspace_id,
                    script_name: req.script_name,
                    ok: true,
                    text: snap.text,
                    truncated: snap.truncated,
                    max_bytes: snap.max_bytes,
                    error: None,
                },
            }),
        );
    } else {
        send_session_json(
            sender,
            &ScriptOutputOutbound::WorkspaceScriptOutputResponse {
                payload: WorkspaceScriptOutputResponsePayload {
                    request_id: req.request_id,
                    workspace_id: req.workspace_id,
                    script_name: req.script_name,
                    ok: true,
                    text: snap.text,
                    truncated: snap.truncated,
                    max_bytes: snap.max_bytes,
                    error: None,
                },
            },
        );
    }
    true
}

pub(crate) fn spawn_script_status_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.workspace_scripts.subscribe_events();
    let mut output_rx = state.workspace_scripts.subscribe_output_events();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        if let Ok(val) = serde_json::to_value(payload) {
                            send_session_json(
                                &sender,
                                &WorkspacesOutbound::ScriptStatusUpdate { payload: val },
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                out_evt = output_rx.recv() => match out_evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &ScriptOutputOutbound::ScriptOutputUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

pub(crate) fn spawn_workspace_update_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.subscribe_workspace_updates();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

pub(crate) fn publish_workspace_update(state: &SharedDaemonState, ws: &WorkspaceRecord) {
    let visibility = if ws.background {
        BackgroundVisibility::Include
    } else {
        BackgroundVisibility::Exclude
    };
    if let Some(val) = workspace_sync_value(ws.clone()) {
        state
            .directory_sync
            .sequence_workspace_change(Some(val), &ws.workspace_id, visibility);
    }
    state.broadcast_workspace_update(ws);
}

pub(crate) fn parse_workspace_isolation(
    source: &Value,
) -> Result<WorkspaceIsolation, (&'static str, String)> {
    let isolation = source
        .get("isolation")
        .or_else(|| source.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("project_directory");

    match isolation {
        "project_directory" | "directory" | "local" => {
            let cwd = source
                .get("cwd")
                .or_else(|| source.get("path"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "workspace source.cwd is required".to_owned(),
                ))?;
            Ok(WorkspaceIsolation::ProjectDirectory {
                cwd: std::path::PathBuf::from(cwd),
            })
        }
        "new_worktree" => {
            let repo_root = source
                .get("repoRoot")
                .or_else(|| source.get("cwd"))
                .or_else(|| source.get("path"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "source.repoRoot is required for new_worktree".to_owned(),
                ))?;
            let base_ref = source
                .get("baseRef")
                .or_else(|| source.get("baseBranch"))
                .and_then(Value::as_str)
                .unwrap_or("HEAD")
                .to_owned();
            let branch_action = match source
                .get("branchAction")
                .and_then(Value::as_str)
                .unwrap_or("branch_off")
            {
                "check_out" | "checkout" => BranchAction::CheckOut,
                _ => BranchAction::BranchOff,
            };
            let branch_name = source
                .get("branchName")
                .or_else(|| source.get("branch"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(WorkspaceIsolation::NewWorktree {
                repo_root: std::path::PathBuf::from(repo_root),
                base_ref,
                branch_action,
                branch_name,
            })
        }
        "existing_worktree" | "worktree" => {
            let path = source
                .get("worktreePath")
                .or_else(|| source.get("path"))
                .or_else(|| source.get("cwd"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "source.path is required for existing_worktree".to_owned(),
                ))?;
            let repo_root = source
                .get("repoRoot")
                .and_then(Value::as_str)
                .map(std::path::PathBuf::from);
            Ok(WorkspaceIsolation::ExistingWorktree {
                worktree_path: std::path::PathBuf::from(path),
                repo_root,
            })
        }
        other => Err((
            "invalid_isolation",
            format!("unsupported workspace isolation: {other}"),
        )),
    }
}

pub(crate) fn handle_directory_suggestions(
    request_id: String,
    fields: &std::collections::BTreeMap<String, Value>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let Some(cwd) = fields.get("cwd").and_then(Value::as_str) else {
        send_rpc_error(
            sender,
            &request_id,
            Some("directory_suggestions_request"),
            "invalid_directory",
            "cwd is required",
        );
        return;
    };
    let cwd_path = std::path::Path::new(cwd);
    if state.file_guard.is_path_refused(cwd_path, false) {
        send_rpc_error(
            sender,
            &request_id,
            Some("directory_suggestions_request"),
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        );
        return;
    }
    let query = fields
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let limit = fields
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let include_files = fields
        .get("includeFiles")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let include_directories = fields
        .get("includeDirectories")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let respect_git_ignore = fields
        .get("respectGitIgnore")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let entries = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: cwd_path.to_path_buf(),
            query,
            include_files,
            include_directories,
            respect_git_ignore,
            limit,
            ..SearchDirectoryEntriesOptions::default()
        },
        &state.file_guard,
    );
    send_session_json(
        sender,
        &CheckoutForgeOutbound::DirectorySuggestionsResponse {
            payload: json!({
                "requestId": request_id,
                "entries": entries,
            }),
        },
    );
}

//! WebSocket RPC handlers for Git checkout operations, stashes, commits, worktree management,
//! and live checkout status broadcasting.

use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::checkout_forge::{
    CheckoutBranchRequest, CheckoutCommitRequest, CheckoutCwdRequest,
    CheckoutDiscardChangesRequest, CheckoutForgeInbound, CheckoutForgeOutbound,
    GenericCheckoutRequest,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::diff_fs::{
    handle_checkout_diff_get, handle_diff_subscribe, handle_diff_unsubscribe,
    handle_subscribe_checkout_diff,
};
use super::dispatcher::workspace_sync_value;
use super::forge::{
    handle_checkout_pr_create, handle_checkout_pr_merge, handle_checkout_pr_status,
    handle_create_worktree_from_forge_checkout, handle_forge_search, handle_get_check_details,
    handle_pull_request_timeline, handle_set_auto_merge,
};
use super::outbound_sender::{
    OutboundSender, send_rpc_error, send_rpc_error_pub, send_session_json, send_session_json_pub,
};
use super::workspace_archive_guard::ArchivingScopeGuard;
use super::workspace_archive_guard::cleanup_workspace_handles_before_archive;
use super::workspaces::{
    handle_directory_suggestions, parse_workspace_isolation, publish_workspace_update,
};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::checkout_ops::{
    CheckoutOpError, DEFAULT_COMMIT_FILE_DIFF_MAX_BYTES, DEFAULT_COMMITS_LIST_LIMIT,
    commit_changes_sync, get_commit_file_diff, list_commits, list_conflict_files,
    list_stashes_sync, lock_repo_mutation, refresh_and_broadcast_checkout_status,
    refresh_checkout_status_in_store, resolve_default_base_branch, run_git_checked_with_lock_retry,
    run_git_with_lock_retry, run_merge_sync, stage_or_unstage_paths_sync, validate_checkout_cwd,
    validate_git_ref_arg, validate_repo_relative_path, validate_stash_selector,
};
use crate::context::SharedDaemonState;
use crate::git_cli::{
    GitRunOptions, SAFE_INSPECT_CONFIG, current_branch, head_commit, local_branch_exists, run_git,
    validate_branch_name,
};
use crate::owned_subscriptions::SourceId;
use crate::worktrees::{
    CreateWorkspaceOptions, WorkspaceIsolation, create_workspace, discover_worktrees,
};
use lyrel_plugin_sdk::hooks::PluginHookName;

pub(crate) fn spawn_checkout_status_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.subscribe_checkout_status();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::CheckoutStatusUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn spawn_checkout_error(
    sender: &OutboundSender,
    request_id: &str,
    wire_type: &str,
    err: CheckoutOpError,
) {
    send_rpc_error_pub(sender, request_id, Some(wire_type), err.code, &err.message);
}

/// Handles `checkout_status_request`.
pub fn handle_checkout_status(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let (snapshot, meta) =
                refresh_checkout_status_in_store(&cwd, &state.git_runtime_store)?;
            let is_stale = state.git_runtime_store.is_stale(&cwd);
            Ok::<_, CheckoutOpError>((snapshot, meta, is_stale))
        })
        .await;
        match res {
            Ok(Ok((snapshot, meta, is_stale))) => {
                let mut payload = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                    obj.insert(
                        "meta".to_owned(),
                        json!({
                            "refreshed": meta.refreshed,
                            "updatedAt": meta.updated_at,
                            "revision": meta.revision,
                            "isStale": is_stale,
                        }),
                    );
                    obj.insert(
                        "status".to_owned(),
                        serde_json::to_value(&snapshot).unwrap_or_default(),
                    );
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutStatusResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_status_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_status_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.refresh.request` (clears stale only when `meta.refreshed == true`).
pub fn handle_checkout_refresh(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let (snapshot, meta) =
                refresh_checkout_status_in_store(&cwd, &state.git_runtime_store)?;
            let is_stale = state.git_runtime_store.is_stale(&cwd);
            Ok::<_, CheckoutOpError>((snapshot, meta, is_stale))
        })
        .await;
        match res {
            Ok(Ok((snapshot, meta, is_stale))) => {
                let mut payload = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                    obj.insert("refreshed".to_owned(), json!(meta.refreshed));
                    obj.insert(
                        "meta".to_owned(),
                        json!({
                            "refreshed": meta.refreshed,
                            "updatedAt": meta.updated_at,
                            "revision": meta.revision,
                            "isStale": is_stale,
                        }),
                    );
                    obj.insert(
                        "status".to_owned(),
                        serde_json::to_value(&snapshot).unwrap_or_default(),
                    );
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutRefreshResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout.refresh.request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.refresh.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

pub fn handle_checkout_commit(
    req: CheckoutCommitRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let add_all = req.add_all.unwrap_or(false);
        let raw_message = req.message;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let outcome = commit_changes_sync(&cwd, add_all, raw_message.as_deref())?;
            let (status, meta) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "commitSha": outcome.sha,
                "branch": outcome.branch,
                "message": outcome.message,
                "generatedMessage": outcome.generated_message,
                "metadataInstructions": outcome.metadata_instructions,
                "status": status,
                "meta": {
                    "refreshed": meta.refreshed,
                    "updatedAt": meta.updated_at,
                    "revision": meta.revision,
                },
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_commit_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_commit_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_merge_request`.
pub fn handle_checkout_merge(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let target_raw = req
                .extra
                .get("branch")
                .or_else(|| req.extra.get("source"))
                .or_else(|| req.extra.get("target"))
                .or_else(|| req.extra.get("ref"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CheckoutOpError::new("invalid_ref", "branch or source ref is required")
                })?;
            let target = validate_git_ref_arg(target_raw, "merge target")?;
            let no_ff = req
                .extra
                .get("noFf")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let squash = req
                .extra
                .get("squash")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let message = req.extra.get("message").and_then(Value::as_str);

            let mut payload = run_merge_sync(&cwd, &target, no_ff, squash, message)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "status".to_owned(),
                    serde_json::to_value(&status).unwrap_or_default(),
                );
            }
            Ok::<_, CheckoutOpError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutMergeResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_merge_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_merge_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_merge_from_base_request`.
pub fn handle_checkout_merge_from_base(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let explicit_base = req
                .extra
                .get("baseBranch")
                .or_else(|| req.extra.get("baseRef"))
                .or_else(|| req.extra.get("base"))
                .and_then(Value::as_str);
            let base = resolve_default_base_branch(&cwd, explicit_base)?;
            let mut payload = run_merge_sync(&cwd, &base, false, false, None)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("baseBranch".to_owned(), json!(base));
                obj.insert(
                    "status".to_owned(),
                    serde_json::to_value(&status).unwrap_or_default(),
                );
            }
            Ok::<_, CheckoutOpError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutMergeFromBaseResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout_merge_from_base_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_merge_from_base_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pull_request`.
pub fn handle_checkout_pull(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let out = run_git_with_lock_retry(
                ["pull", "--no-edit"],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let conflicts = list_conflict_files(&cwd);
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if !conflicts.is_empty() {
                return Ok::<_, CheckoutOpError>(json!({
                    "ok": false,
                    "hasConflicts": true,
                    "conflictFiles": conflicts,
                    "code": "merge_conflict",
                    "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                    "status": status,
                }));
            }
            if !out.success() {
                return Err(CheckoutOpError::new(
                    "pull_failed",
                    format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                ));
            }
            Ok(json!({
                "ok": true,
                "hasConflicts": false,
                "conflictFiles": Vec::<String>::new(),
                "output": out.stdout_lossy().trim(),
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPullResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_pull_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pull_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_push_request`.
pub fn handle_checkout_push(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let out = run_git_with_lock_retry(
                ["push"],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            if !out.success() {
                let stderr = out.stderr_lossy();
                let code = if stderr.contains("no upstream branch") {
                    "no_upstream"
                } else {
                    "push_failed"
                };
                return Err(CheckoutOpError::new(
                    code,
                    format!("{}{}", out.stdout_lossy(), stderr).trim(),
                ));
            }
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPushResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_push_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_push_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.discard_changes.request`.
pub fn handle_checkout_discard_changes(
    req: CheckoutDiscardChangesRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let raw_paths = req.paths;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            if raw_paths.is_empty() {
                return Err(CheckoutOpError::new(
                    "invalid_paths",
                    "at least one path is required to discard changes",
                ));
            }
            let mut validated = Vec::with_capacity(raw_paths.len());
            for raw in &raw_paths {
                validated.push(validate_repo_relative_path(&cwd, raw, &state.file_guard)?);
            }
            let has_head = head_commit(&cwd)
                .map_err(CheckoutOpError::from_git)?
                .is_some();

            let mut discarded = Vec::with_capacity(validated.len());
            for rel in validated {
                let tracked = run_git(
                    ["ls-files", "--error-unmatch", "--", &rel],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        config_overrides: SAFE_INSPECT_CONFIG,
                        ..Default::default()
                    },
                )
                .is_ok_and(|o| o.success());

                if tracked {
                    if has_head {
                        let exists_in_head = run_git(
                            ["cat-file", "-e", &format!("HEAD:{rel}")],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                config_overrides: SAFE_INSPECT_CONFIG,
                                ..Default::default()
                            },
                        )
                        .is_ok_and(|o| o.success());
                        if exists_in_head {
                            run_git_checked_with_lock_retry(
                                [
                                    "restore",
                                    "--staged",
                                    "--worktree",
                                    "--source=HEAD",
                                    "--",
                                    &rel,
                                ],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            )
                            .map_err(CheckoutOpError::from_git)?;
                        } else {
                            // Newly staged file not present in HEAD: unstage and clean working copy.
                            run_git_checked_with_lock_retry(
                                ["rm", "--cached", "--force", "--", &rel],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            )
                            .map_err(CheckoutOpError::from_git)?;
                            let _ = run_git_with_lock_retry(
                                ["clean", "-fd", "--", &rel],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            );
                        }
                    } else {
                        run_git_checked_with_lock_retry(
                            ["rm", "--cached", "--force", "--", &rel],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                ..Default::default()
                            },
                        )
                        .map_err(CheckoutOpError::from_git)?;
                        let _ = run_git_with_lock_retry(
                            ["clean", "-fd", "--", &rel],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                ..Default::default()
                            },
                        );
                    }
                } else {
                    run_git_checked_with_lock_retry(
                        ["clean", "-fd", "--", &rel],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                }
                discarded.push(rel);
            }

            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "discarded": discarded,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutDiscardChangesResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.discard_changes.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.discard_changes.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_switch_branch_request`.
pub fn handle_checkout_switch_branch(
    req: CheckoutBranchRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let branch_raw = req.branch;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let branch = branch_raw.trim();
            if !validate_branch_name(&cwd, branch).map_err(CheckoutOpError::from_git)? {
                return Err(CheckoutOpError::new(
                    "invalid_branch",
                    format!("invalid branch name: {branch}"),
                ));
            }
            let created;
            if local_branch_exists(&cwd, branch) {
                run_git_checked_with_lock_retry(
                    ["switch", "--end-of-options", branch],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        ..Default::default()
                    },
                )
                .map_err(CheckoutOpError::from_git)?;
                created = false;
            } else {
                let remote_ref = format!("refs/remotes/origin/{branch}");
                let has_remote = run_git(
                    ["show-ref", "--verify", "--quiet", &remote_ref],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        config_overrides: SAFE_INSPECT_CONFIG,
                        ..Default::default()
                    },
                )
                .is_ok_and(|o| o.success());
                if has_remote {
                    run_git_checked_with_lock_retry(
                        [
                            "switch",
                            "-c",
                            branch,
                            "--track",
                            &format!("origin/{branch}"),
                        ],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                    created = false;
                } else {
                    run_git_checked_with_lock_retry(
                        ["switch", "-c", branch],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                    created = true;
                }
            }
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "branch": branch,
                "created": created,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutSwitchBranchResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout_switch_branch_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_switch_branch_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.rename_branch.request`.
pub fn handle_checkout_rename_branch(
    req: CheckoutBranchRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let new_branch_raw = req.branch;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let new_branch = new_branch_raw.trim();
            if !validate_branch_name(&cwd, new_branch).map_err(CheckoutOpError::from_git)? {
                return Err(CheckoutOpError::new(
                    "invalid_branch",
                    format!("invalid branch name: {new_branch}"),
                ));
            }
            let previous_branch = current_branch(&cwd);
            run_git_checked_with_lock_retry(
                ["branch", "-m", new_branch],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "previousBranch": previous_branch,
                "branch": new_branch,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutRenameBranchResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.rename_branch.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.rename_branch.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_save_request`.
pub fn handle_stash_save(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let message = req
                .extra
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let include_untracked = req
                .extra
                .get("includeUntracked")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let mut args = vec!["stash".to_owned(), "push".to_owned()];
            if include_untracked {
                args.push("-u".to_owned());
            }
            if let Some(ref msg) = message {
                args.push("-m".to_owned());
                args.push(msg.clone());
            }
            let out = run_git_checked_with_lock_retry(
                &args,
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let output = out.stdout_lossy();
            let saved = !output.contains("No local changes to save");
            let stashes = list_stashes_sync(&cwd)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "saved": saved,
                "message": message,
                "output": output.trim(),
                "stashes": stashes,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashSaveResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_save_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_save_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_pop_request`.
pub fn handle_stash_pop(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let selector = if let Some(r) = req.extra.get("ref").and_then(Value::as_str) {
                Some(validate_stash_selector(r)?)
            } else {
                req.extra
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|idx| format!("stash@{{{idx}}}"))
            };

            let mut args = vec!["stash".to_owned(), "pop".to_owned()];
            if let Some(ref sel) = selector {
                args.push(sel.clone());
            }
            let out = run_git_with_lock_retry(
                &args,
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let conflicts = list_conflict_files(&cwd);
            let stashes = list_stashes_sync(&cwd)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if !conflicts.is_empty() {
                return Ok::<_, CheckoutOpError>(json!({
                    "ok": false,
                    "hasConflicts": true,
                    "conflictFiles": conflicts,
                    "code": "merge_conflict",
                    "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                    "stashes": stashes,
                    "status": status,
                }));
            }
            if !out.success() {
                return Err(CheckoutOpError::new(
                    "stash_pop_failed",
                    format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                ));
            }
            Ok(json!({
                "ok": true,
                "hasConflicts": false,
                "conflictFiles": Vec::<String>::new(),
                "output": out.stdout_lossy().trim(),
                "stashes": stashes,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashPopResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_pop_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_pop_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_list_request`.
pub fn handle_stash_list(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let stashes = list_stashes_sync(&cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "stashes": stashes,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashListResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_list_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_list_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.commits.list.request`.
pub fn handle_checkout_commits_list(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let commits = list_commits(&cwd, DEFAULT_COMMITS_LIST_LIMIT)?;
            Ok::<_, CheckoutOpError>(json!({
                "commits": commits,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitsListResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.commits.list.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.commits.list.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.commits.file_diff.request`.
pub fn handle_checkout_commit_file_diff(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let sha = req
                .extra
                .get("sha")
                .or_else(|| req.extra.get("commit"))
                .or_else(|| req.extra.get("commitSha"))
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_ref", "sha is required"))?;
            let path = req
                .extra
                .get("path")
                .or_else(|| req.extra.get("filePath"))
                .and_then(Value::as_str);
            let max_bytes = req
                .extra
                .get("maxBytes")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(DEFAULT_COMMIT_FILE_DIFF_MAX_BYTES);
            get_commit_file_diff(&cwd, sha, path, max_bytes, &state.file_guard)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitFileDiffResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.commits.file_diff.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.commits.file_diff.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles Lyrel extension Checkout RPCs (`lyrel.checkout.stage.request` and
/// `lyrel.checkout.unstage.request`) without modifying the Paseo baseline
/// `CheckoutForgeInbound` enum.
pub fn try_handle_lyrel_checkout_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    let (is_stage, response_tag) = match tag {
        "lyrel.checkout.stage.request" => (true, "lyrel.checkout.stage.response"),
        "lyrel.checkout.unstage.request" => (false, "lyrel.checkout.unstage.response"),
        _ => return false,
    };

    let req_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    if !authz.allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global) {
        send_rpc_error_pub(
            sender,
            &req_id,
            Some(tag),
            "permission_denied",
            "Missing workspace write permission",
        );
        return true;
    }

    let cwd_raw = raw_json
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let raw_paths: Vec<String> = raw_json
        .get("paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let state = Arc::clone(state);
    let sender = sender.clone();
    let req_tag = tag.to_owned();
    let req_id_err = req_id.clone();
    tokio::spawn(async move {
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            if raw_paths.is_empty() {
                return Err(CheckoutOpError::new(
                    "invalid_paths",
                    if is_stage {
                        "at least one path is required to stage"
                    } else {
                        "at least one path is required to unstage"
                    },
                ));
            }
            let mut validated = Vec::with_capacity(raw_paths.len());
            for raw in &raw_paths {
                validated.push(validate_repo_relative_path(&cwd, raw, &state.file_guard)?);
            }

            stage_or_unstage_paths_sync(&cwd, is_stage, &validated)?;

            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            let key = if is_stage { "staged" } else { "unstaged" };
            Ok::<_, CheckoutOpError>(json!({
                "requestId": req_id,
                "ok": true,
                key: validated,
                "status": status,
            }))
        })
        .await;

        match res {
            Ok(Ok(payload)) => send_session_json_pub(
                &sender,
                &json!({
                    "type": response_tag,
                    "payload": payload,
                }),
            ),
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id_err, &req_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id_err,
                Some(&req_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
    true
}

pub(crate) fn handle_checkout_forge_message(
    msg: CheckoutForgeInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        CheckoutForgeInbound::DiffSubscribeRequest(req) => {
            handle_diff_subscribe(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        CheckoutForgeInbound::DiffUnsubscribeRequest(req) => {
            handle_diff_unsubscribe(req, source_id, state);
        }
        CheckoutForgeInbound::SubscribeCheckoutDiffRequest(req) => {
            handle_subscribe_checkout_diff(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        CheckoutForgeInbound::UnsubscribeCheckoutDiffRequest(req) => {
            handle_diff_unsubscribe(req, source_id, state);
        }
        CheckoutForgeInbound::CheckoutDiffGetRequest(req) => {
            handle_checkout_diff_get(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutStatusRequest(req) => {
            handle_checkout_status(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutRefreshRequest(req) => {
            handle_checkout_refresh(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitRequest(req) => {
            handle_checkout_commit(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutMergeRequest(req) => {
            handle_checkout_merge(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutMergeFromBaseRequest(req) => {
            handle_checkout_merge_from_base(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPullRequest(req) => {
            handle_checkout_pull(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPushRequest(req) => {
            handle_checkout_push(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutDiscardChangesRequest(req) => {
            handle_checkout_discard_changes(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutSwitchBranchRequest(req) => {
            handle_checkout_switch_branch(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutRenameBranchRequest(req) => {
            handle_checkout_rename_branch(req, state, sender);
        }
        CheckoutForgeInbound::StashSaveRequest(req) => {
            handle_stash_save(req, state, sender);
        }
        CheckoutForgeInbound::StashPopRequest(req) => {
            handle_stash_pop(req, state, sender);
        }
        CheckoutForgeInbound::StashListRequest(req) => {
            handle_stash_list(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitsListRequest(req) => {
            handle_checkout_commits_list(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitFileDiffRequest(req) => {
            handle_checkout_commit_file_diff(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrStatusRequest(req) => {
            handle_checkout_pr_status(req, state, sender);
        }
        CheckoutForgeInbound::PullRequestTimelineRequest(req) => {
            handle_pull_request_timeline(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrCreateRequest(req) => {
            handle_checkout_pr_create(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrMergeRequest(req) => {
            handle_checkout_pr_merge(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutForgeSetAutoMergeRequest(req) => {
            handle_set_auto_merge(req, false, state, sender);
        }
        // COMPAT(checkoutGithubSetAutoMerge): remove after 2027-01-17.
        CheckoutForgeInbound::CheckoutGithubSetAutoMergeRequest(req) => {
            handle_set_auto_merge(req, true, state, sender);
        }
        CheckoutForgeInbound::CheckoutForgeGetCheckDetailsRequest(req) => {
            handle_get_check_details(req, false, state, sender);
        }
        // COMPAT(githubCheckDetails): remove after 2027-01-17.
        CheckoutForgeInbound::CheckoutGithubGetCheckDetailsRequest(req) => {
            handle_get_check_details(req, true, state, sender);
        }
        CheckoutForgeInbound::ForgeSearchRequest(req) => {
            handle_forge_search(req, false, state, sender);
        }
        // COMPAT(githubSearchRpc): remove after 2027-01-17.
        CheckoutForgeInbound::GithubSearchRequest(req) => {
            handle_forge_search(req, true, state, sender);
        }
        CheckoutForgeInbound::DirectorySuggestionsRequest(req) => {
            handle_directory_suggestions(req.request_id, &req.extra, state, sender);
        }
        CheckoutForgeInbound::CheckoutWorktreesListRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    discover_worktrees(state.file_guard.lyrel_home(), std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(worktrees)) => send_session_json(
                        &sender,
                        &CheckoutForgeOutbound::CheckoutWorktreesListResponse {
                            payload: json!({
                                "requestId": request_id,
                                "worktrees": worktrees,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("checkout.worktrees.list.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("checkout.worktrees.list.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::PaseoWorktreeListRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("repoRoot")
                .or_else(|| req.extra.get("cwd"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("paseo_worktree_list_request"),
                    "invalid_directory",
                    "cwd or repoRoot is required",
                );
                return;
            };
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    discover_worktrees(state.file_guard.lyrel_home(), std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(all)) => {
                        let managed: Vec<_> = all.into_iter().filter(|w| w.managed).collect();
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::PaseoWorktreeListResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "worktrees": managed,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("paseo_worktree_list_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("paseo_worktree_list_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::CreatePaseoWorktreeRequest(req) => {
            if let Some(fc) = req
                .extra
                .get("forgeCheckout")
                .or_else(|| req.extra.get("forge_checkout"))
                .filter(|v| !v.is_null())
                .cloned()
            {
                handle_create_worktree_from_forge_checkout(req, fc, state, sender);
                return;
            }
            let mut source_obj = serde_json::Map::new();
            for (k, v) in &req.extra {
                source_obj.insert(k.clone(), v.clone());
            }
            source_obj
                .entry("isolation".to_owned())
                .or_insert_with(|| json!("new_worktree"));
            let isolation = match parse_workspace_isolation(&Value::Object(source_obj)) {
                Ok(i) => i,
                Err((code, message)) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("create_paseo_worktree_request"),
                        code,
                        &message,
                    );
                    return;
                }
            };
            let project_id = req
                .extra
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceCreateBefore,
                        json!({
                            "projectId": project_id,
                            "title": title,
                            "isWorktree": true,
                        }),
                        None,
                    )
                    .await
                {
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorktreeCreateBefore,
                        json!({
                            "projectId": project_id,
                            "title": title,
                        }),
                        None,
                    )
                    .await
                {
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                let res: Result<
                    Result<crate::worktrees::CreateWorkspaceOutcome, (String, String)>,
                    tokio::task::JoinError,
                > = if state.plugins.worktree_managers().has_active_manager() {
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
                                    workspace_id: format!("ws_{}", uuid::Uuid::new_v4().simple()),
                                    project_id,
                                    repo_root,
                                    base_ref,
                                    branch_action,
                                    branch_name,
                                    title,
                                    background: false,
                                    internal: false,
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
                                        explicit_id: None,
                                        project_id,
                                        isolation: other,
                                        title,
                                        background: false,
                                        internal: false,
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
                                explicit_id: None,
                                project_id,
                                isolation,
                                title,
                                background: false,
                                internal: false,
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
                        if let Err(err) = state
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
                            send_rpc_error(
                                &sender,
                                &request_id,
                                Some("create_paseo_worktree_request"),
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
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::CreatePaseoWorktreeResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "worktreeInclude": outcome.worktree_include,
                                    "setupResults": outcome.setup_results,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, message))) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &code,
                        &message,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::PaseoWorktreeArchiveRequest(req) => {
            let Some(workspace_id) = req.extra.get("workspaceId").and_then(Value::as_str) else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("paseo_worktree_archive_request"),
                    "workspace_not_found",
                    "workspaceId is required",
                );
                return;
            };
            let force = req
                .extra
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = workspace_id.to_owned();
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
                            Some("paseo_worktree_archive_request"),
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
                            &CheckoutForgeOutbound::PaseoWorktreeArchiveResponse {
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
                        Some("paseo_worktree_archive_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::BranchSuggestionsRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("cwd")
                .or_else(|| req.extra.get("repoRoot"))
                .and_then(Value::as_str)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("branch_suggestions_request"),
                    "invalid_directory",
                    "cwd is required",
                );
                return;
            };
            let query = req
                .extra
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match crate::git_cli::list_branches(std::path::Path::new(cwd)) {
                Ok(branches) => {
                    let filtered: Vec<String> = if query.is_empty() {
                        branches
                    } else {
                        branches
                            .into_iter()
                            .filter(|b| b.to_ascii_lowercase().contains(&query))
                            .collect()
                    };
                    send_session_json(
                        sender,
                        &CheckoutForgeOutbound::BranchSuggestionsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "branches": filtered,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("branch_suggestions_request"),
                    "git_error",
                    &err.to_string(),
                ),
            }
        }
        CheckoutForgeInbound::ValidateBranchRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("cwd")
                .or_else(|| req.extra.get("repoRoot"))
                .and_then(Value::as_str)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("validate_branch_request"),
                    "invalid_directory",
                    "cwd is required",
                );
                return;
            };
            let name = req
                .extra
                .get("branch")
                .or_else(|| req.extra.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match crate::git_cli::validate_branch_name(std::path::Path::new(cwd), name) {
                Ok(valid) => send_session_json(
                    sender,
                    &CheckoutForgeOutbound::ValidateBranchResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "branch": name,
                            "valid": valid,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("validate_branch_request"),
                    "git_error",
                    &err.to_string(),
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{
        AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
    };
    use crate::checkout_ops::parse_status_porcelain_z;
    use crate::database::DaemonDatabase;
    use crate::file_guard::{CODE_PATH_FORBIDDEN, DaemonStateGuard};
    use crate::git_cli::run_git_checked;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use crate::workspaces::{WorkspaceKind, WorkspaceRecord};
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn init_repo(dir: &Path) {
        run_git_checked(
            ["init", "-b", "main"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("git init");
        run_git_checked(
            ["config", "user.name", "Test"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("user.name");
        run_git_checked(
            ["config", "user.email", "t@local"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("user.email");
        fs::write(dir.join("README.md"), "# repo\n").expect("write readme");
        run_git_checked(
            ["add", "."],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("add");
        run_git_checked(
            ["commit", "-m", "init"],
            GitRunOptions {
                cwd: Some(dir),
                ..Default::default()
            },
        )
        .expect("commit");
    }

    #[test]
    fn repo_relative_path_normalizes_windows_separators_and_blocks_traversal() {
        let tmp = TempDir::new().expect("tempdir");
        let guard = DaemonStateGuard::new(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("mkdir repo");

        assert_eq!(
            validate_repo_relative_path(&repo, r"src\git\policy.ts", &guard)
                .expect("valid win rel"),
            "src/git/policy.ts"
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r".\src\app.tsx", &guard)
                .expect("valid dot win rel"),
            "src/app.tsx"
        );
        assert_eq!(
            validate_repo_relative_path(&repo, "../secret", &guard)
                .expect_err("traversal rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r"C:\Windows\System32", &guard)
                .expect_err("drive path rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r"\\?\C:\repo\a.txt", &guard)
                .expect_err("unc verbatim path rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
    }

    #[test]
    fn parse_status_porcelain_z_normalizes_backslashes() {
        let raw = b" M src\\editor\\BranchSwitcher.tsx\0?? docs\\notes.md\0";
        let parsed = parse_status_porcelain_z(raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, "src/editor/BranchSwitcher.tsx");
        assert!(parsed[0].unstaged);
        assert_eq!(parsed[1].path, "docs/notes.md");
        assert!(parsed[1].untracked);
    }

    #[tokio::test]
    async fn refresh_and_broadcast_checkout_status_emits_update_for_workspace() {
        let home = TempDir::new().expect("home");
        let repo = TempDir::new().expect("repo");
        init_repo(repo.path());

        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("db"));
        let keypair = DaemonKeyPair::load_or_generate(home.path()).expect("keypair");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_checkout_test".to_owned(),
            keypair,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize_with_providers(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
                Vec::new(),
            )
            .expect("init state"),
        );

        let now = "2026-12-31T00:00:00.000Z".to_owned();
        state
            .workspaces
            .insert_record(WorkspaceRecord {
                workspace_id: "ws_checkout_broadcast".to_owned(),
                project_id: None,
                kind: WorkspaceKind::LocalCheckout,
                backing: "external_directory".to_owned(),
                cwd: repo.path().to_string_lossy().into_owned(),
                display_name: "repo".to_owned(),
                title: None,
                labels: None,
                pinned: false,
                unread: false,
                background: false,
                internal: false,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                last_user_message_at: None,
                repo_root: Some(repo.path().to_string_lossy().into_owned()),
                branch: Some("main".to_owned()),
                base_ref: None,
                directory_left_behind: None,
                worktree_manager_plugin_id: None,
                recovery: None,
            })
            .expect("insert ws");

        let mut rx = state.subscribe_checkout_status();
        fs::write(repo.path().join("README.md"), "changed\n").expect("dirty readme");

        let (snap, _meta) =
            refresh_and_broadcast_checkout_status(&state, repo.path()).expect("broadcast");
        assert!(snap.is_dirty);

        let evt = rx.try_recv().expect("checkout_status_update received");
        assert_eq!(evt["workspaceId"], "ws_checkout_broadcast");
        assert_eq!(evt["isDirty"], true);
        assert_eq!(evt["unstagedCount"], 1);
        assert!(evt["revision"].as_u64().unwrap_or(0) >= 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transient_index_lock_retry_recovers_once_lock_clears() {
        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        fs::write(repo.path().join("README.md"), "retry-content\n").expect("modify file");

        let lock_path = repo.path().join(".git").join("index.lock");
        fs::write(&lock_path, "locked").expect("create synthetic index.lock");

        let lock_path_bg = lock_path.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(160));
            let _ = fs::remove_file(lock_path_bg);
        });

        let repo_path = repo.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            stage_or_unstage_paths_sync(&repo_path, true, &["README.md".to_owned()])
        })
        .await
        .expect("join")
        .expect("stage should retry past transient index.lock and succeed");

        let outcome = commit_changes_sync(repo.path(), false, Some("commit after lock clears"))
            .expect("commit after stage");
        assert!(outcome.sha.is_some());
        assert_eq!(outcome.message, "commit after lock clears");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_stage_and_commit_are_serialized_without_index_lock_error() {
        let home = tempfile::tempdir().expect("home");
        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        fs::write(repo.path().join("a.txt"), "alpha\n").expect("write a");
        fs::write(repo.path().join("b.txt"), "beta\n").expect("write b");

        let guard = Arc::new(DaemonStateGuard::new(home.path().to_path_buf()));
        let cwd_raw = repo.path().to_string_lossy().into_owned();

        let mut tasks = Vec::new();
        for (idx, file) in ["a.txt", "b.txt"].into_iter().enumerate() {
            let guard_ref = Arc::clone(&guard);
            let cwd_task = cwd_raw.clone();
            let repo_path = repo.path().to_path_buf();
            let file_name = file.to_owned();
            tasks.push(tokio::spawn(async move {
                let _lock = lock_repo_mutation(&cwd_task, &guard_ref)
                    .await
                    .expect("repo lock");
                tokio::task::spawn_blocking(move || {
                    stage_or_unstage_paths_sync(
                        &repo_path,
                        true,
                        std::slice::from_ref(&file_name),
                    )?;
                    commit_changes_sync(
                        &repo_path,
                        false,
                        Some(&format!("concurrent commit {idx}: {file_name}")),
                    )
                })
                .await
                .expect("join")
            }));
        }

        for task in tasks {
            let outcome = task
                .await
                .expect("join task")
                .expect("serialized stage+commit must not fail with index.lock");
            assert!(outcome.sha.is_some());
        }

        let log_out = run_git_checked(
            ["rev-list", "--count", "HEAD"],
            GitRunOptions {
                cwd: Some(repo.path()),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .expect("rev-list");
        assert_eq!(log_out.stdout_lossy().trim(), "3");
    }
}

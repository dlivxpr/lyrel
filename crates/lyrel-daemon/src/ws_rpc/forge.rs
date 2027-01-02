//! WebSocket RPC handlers for multi-forge PR/MR status, timelines, creation, merging,
//! auto-merge, CI check details, search, and forge-to-worktree checkout.

use std::path::Path;
use std::sync::Arc;

use lyrel_protocol::session::checkout_forge::{
    CheckoutCwdRequest, CheckoutForgeOutbound, GenericCheckoutRequest,
};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::checkout_ops::validate_checkout_cwd;
use crate::context::SharedDaemonState;
use crate::forge::{
    ForgeCheckDetailsRequest, ForgeCreateRequest, ForgeError, ForgeMergeRequest,
    ForgeSearchRequest, ForgeSetAutoMergeRequest, extract_str, extract_u64,
    maybe_auto_archive_for_cwd, resolve_cwd_and_remote,
};
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};

fn send_forge_error(sender: &OutboundSender, req_id: &str, wire_type: &str, err: ForgeError) {
    send_rpc_error_pub(
        sender,
        req_id,
        Some(wire_type),
        err.code(),
        &err.to_string(),
    );
}

/// Handles `checkout_pr_status_request`.
pub fn handle_checkout_pr_status(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    let req_id_err = req.request_id.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard).map_err(|e| {
                ForgeError::Access {
                    code: e.code,
                    message: e.message,
                }
            })?;
            let (status, prev_state) = state.forge_registry.fetch_pr_status(&cwd, None)?;

            // Update `WorkspaceGitRuntimeStore` with Forge-only snapshot (NEVER clears staleCwds).
            if let Ok(forge_val) = serde_json::to_value(&status) {
                state
                    .git_runtime_store
                    .upsert_forge_snapshot(&cwd, forge_val);
            }

            let auto_archive_decisions =
                maybe_auto_archive_for_cwd(&state, &cwd, &status, prev_state.as_deref());
            let mut payload =
                serde_json::to_value(&status).map_err(|e| ForgeError::InvalidResponse {
                    cli: "forge".to_owned(),
                    message: e.to_string(),
                })?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("requestId".to_owned(), json!(req_id));
                if !auto_archive_decisions.is_empty() {
                    let archived_ids: Vec<&str> = auto_archive_decisions
                        .iter()
                        .filter(|d| d.archived)
                        .map(|d| d.workspace_id.as_str())
                        .collect();
                    if !archived_ids.is_empty() {
                        obj.insert("autoArchivedWorkspaces".to_owned(), json!(archived_ids));
                    }
                }
            }
            Ok::<_, ForgeError>(payload)
        })
        .await;
        let req_id = req_id_err;
        match res {
            Ok(Ok(payload)) => send_session_json_pub(
                &sender,
                &CheckoutForgeOutbound::CheckoutPrStatusResponse { payload },
            ),
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_status_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_status_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `pull_request_timeline_request`.
pub fn handle_pull_request_timeline(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload = adapter.timeline(&cwd, &remote, number, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::PullRequestTimelineResponse { payload },
                );
            }
            Ok(Err(err)) => {
                send_forge_error(&sender, &req_id, "pull_request_timeline_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("pull_request_timeline_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pr_create_request`.
pub fn handle_checkout_pr_create(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let title = extract_str(&req.extra, &["title"])
                .ok_or_else(|| ForgeError::InvalidRequest("title is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let create_req = ForgeCreateRequest {
                title,
                body: extract_str(&req.extra, &["body", "description"]),
                base: extract_str(&req.extra, &["base", "baseBranch", "targetBranch"]),
                head: extract_str(&req.extra, &["head", "headBranch", "sourceBranch"]),
                draft: req
                    .extra
                    .get("draft")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.create_pr(&cwd, &remote, &create_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPrCreateResponse { payload },
                );
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_create_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_create_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pr_merge_request`.
pub fn handle_checkout_pr_merge(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let merge_req = ForgeMergeRequest {
                number,
                method: extract_str(&req.extra, &["method", "mergeMethod", "strategy"]),
                delete_branch: req
                    .extra
                    .get("deleteBranch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.merge_pr(&cwd, &remote, &merge_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPrMergeResponse { payload },
                );
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_merge_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_merge_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.forge.set_auto_merge.request` and `COMPAT` `checkout.github.set_auto_merge.request`.
// COMPAT(checkoutGithubSetAutoMerge): remove after 2027-01-17.
pub fn handle_set_auto_merge(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "checkout.github.set_auto_merge.request"
    } else {
        "checkout.forge.set_auto_merge.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let enabled = req
                .extra
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let auto_req = ForgeSetAutoMergeRequest {
                number,
                enabled,
                method: extract_str(&req.extra, &["method", "mergeMethod", "strategy"]),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.set_auto_merge(&cwd, &remote, &auto_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::CheckoutGithubSetAutoMergeResponse { payload }
                } else {
                    CheckoutForgeOutbound::CheckoutForgeSetAutoMergeResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.forge.get_check_details.request` and `COMPAT` `checkout.github.get_check_details.request`.
// COMPAT(githubCheckDetails): remove after 2027-01-17.
pub fn handle_get_check_details(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "checkout.github.get_check_details.request"
    } else {
        "checkout.forge.get_check_details.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let check_req = ForgeCheckDetailsRequest {
                number: extract_u64(&req.extra, &["number", "prNumber", "mrNumber"]),
                head_sha: extract_str(&req.extra, &["headSha", "sha"]),
                check_id: extract_str(&req.extra, &["checkId", "id", "jobId", "runId"]),
                check_name: extract_str(&req.extra, &["checkName", "name"]),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload = adapter.get_check_details(
                &cwd,
                &remote,
                &check_req,
                state.forge_registry.runner(),
            )?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::CheckoutGithubGetCheckDetailsResponse { payload }
                } else {
                    CheckoutForgeOutbound::CheckoutForgeGetCheckDetailsResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `forge.search.request` and `COMPAT` `github_search_request`.
// COMPAT(githubSearchRpc): remove after 2027-01-17.
pub fn handle_forge_search(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "github_search_request"
    } else {
        "forge.search.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let query = extract_str(&req.extra, &["query", "q"]).unwrap_or_default();
            let limit = req
                .extra
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 100) as usize)
                .unwrap_or(20);
            let search_req = ForgeSearchRequest {
                query,
                state: extract_str(&req.extra, &["state"]),
                limit,
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.search(&cwd, &remote, &search_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::GithubSearchResponse { payload }
                } else {
                    CheckoutForgeOutbound::ForgeSearchResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `create_paseo_worktree_request` when `forgeCheckout` / `forge_checkout` is supplied
/// (**Branch off / Check out** from a **Change request**).
pub fn handle_create_worktree_from_forge_checkout(
    req: GenericCheckoutRequest,
    forge_checkout: Value,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let repo_raw =
                extract_str(&req.extra, &["repoRoot", "cwd", "path"]).ok_or_else(|| {
                    ForgeError::InvalidRequest("repoRoot or cwd is required".to_owned())
                })?;
            let repo_root = validate_checkout_cwd(&repo_raw, &state.file_guard).map_err(|e| {
                ForgeError::Access {
                    code: e.code,
                    message: e.message,
                }
            })?;
            let fc_obj = forge_checkout.as_object().ok_or_else(|| {
                ForgeError::InvalidRequest("forgeCheckout must be an object".to_owned())
            })?;
            let number = fc_obj
                .get("number")
                .or_else(|| fc_obj.get("prNumber"))
                .or_else(|| fc_obj.get("mrNumber"))
                .and_then(|v| {
                    v.as_u64().or_else(|| {
                        v.as_str().and_then(|s| {
                            s.trim().trim_start_matches(['#', '!']).parse::<u64>().ok()
                        })
                    })
                })
                .ok_or_else(|| {
                    ForgeError::InvalidRequest("forgeCheckout.number is required".to_owned())
                })?;
            let preferred_remote = fc_obj
                .get("remote")
                .and_then(Value::as_str)
                .or_else(|| req.extra.get("remote").and_then(Value::as_str));
            let branch_action = match req
                .extra
                .get("branchAction")
                .or_else(|| fc_obj.get("branchAction"))
                .and_then(Value::as_str)
                .unwrap_or("branch_off")
            {
                "check_out" | "checkout" => BranchAction::CheckOut,
                _ => BranchAction::BranchOff,
            };
            let explicit_branch_name = req
                .extra
                .get("branchName")
                .or_else(|| req.extra.get("branch"))
                .or_else(|| fc_obj.get("branchName"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            let remote = state
                .forge_registry
                .detect_remote(&repo_root, preferred_remote)?;
            let fetch_remote = fc_obj
                .get("fetchRemote")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(remote.remote_name.as_str())
                .to_owned();
            let (checkout_ref, target_base) = state.forge_registry.fetch_change_request_into_repo(
                &repo_root,
                &remote,
                &fetch_remote,
                number,
                branch_action,
                explicit_branch_name.as_deref(),
            )?;

            let project_id = req
                .extra
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    Some(format!(
                        "{} {}",
                        checkout_ref.reference, checkout_ref.head_branch
                    ))
                });

            let outcome = create_workspace(
                state.file_guard.lyrel_home(),
                &state.workspaces,
                CreateWorkspaceOptions {
                    explicit_id: None,
                    project_id,
                    isolation: WorkspaceIsolation::NewWorktree {
                        repo_root,
                        base_ref: target_base,
                        branch_action,
                        branch_name: explicit_branch_name,
                    },
                    title,
                    background: false,
                    internal: false,
                },
            )
            .map_err(|e| ForgeError::GitError(e.to_string()))?;

            state.git_runtime_store.register_workspace(
                &outcome.workspace.workspace_id,
                Path::new(&outcome.workspace.cwd),
            );
            Ok::<_, ForgeError>(json!({
                "workspace": outcome.workspace,
                "worktreeInclude": outcome.worktree_include,
                "setupResults": outcome.setup_results,
                "forgeCheckout": {
                    "number": checkout_ref.number,
                    "reference": checkout_ref.reference,
                    "headBranch": checkout_ref.head_branch,
                    "headSha": checkout_ref.head_sha,
                    "fetchRef": checkout_ref.fetch_ref,
                }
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
                    &CheckoutForgeOutbound::CreatePaseoWorktreeResponse { payload },
                );
            }
            Ok(Err(err)) => {
                send_forge_error(&sender, &req_id, "create_paseo_worktree_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("create_paseo_worktree_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
use crate::diff_assembler::{
    DiffSnapshotDto, DiffStreamEventDto, DirSubKey, MuxAcquireOutcome, MuxReleaseOutcome,
    normalize_dir_key_cwd,
};
use crate::dto::git_forge::*;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::runtime::engine_dispatch::{
    ENGINE_DIFF_LISTENERS, current_thread_mailbox_id, maybe_prune_thread_mailbox,
};
use crate::runtime::host_registry::core;
use crate::runtime::send_host_rpc;
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Returns the static 5-brand **Forge** manifest from `lyrel-protocol::forge_manifest`.
    pub(super) fn forge_definitions_impl(&self) -> Vec<ForgeDefinitionDto> {
        all_forge_definitions()
    }

    /// Registers a listener for reassembled binary diff snapshots (`0x40`–`0x42`) scoped to
    /// `cwd` (or `"*"` for all directories on this host).
    pub(super) fn on_diff_event_impl(
        &self,
        cwd: String,
        listener: Callback<DiffStreamEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        let cwd_filter = if cwd == "*" {
            "*".to_owned()
        } else {
            normalize_dir_key_cwd(&cwd)
        };
        ENGINE_DIFF_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, cwd_filter, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_DIFF_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to binary `diff` frames (`0x40`–`0x42`) multiplexed by `(serverId, cwd, compare)`.
    pub(super) async fn diff_subscribe_impl(
        this: Instance<Self>,
        input: DiffSubscribeInputDto,
    ) -> Result<DiffSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let scope = format!(
            "diff:{}|{}|{}|{}|{}",
            input.base.trim(),
            input.head.trim(),
            input.merge_base.as_deref().unwrap_or(""),
            u8::from(input.ignore_whitespace.unwrap_or(false)),
            u8::from(input.highlight.unwrap_or(true)),
        );
        let consumer = input
            .consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_owned();
        let key = DirSubKey::new(&host_id, &server_id, &input.cwd, &scope);

        let acquire = core()
            .diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(key.clone(), &consumer);
        if let MuxAcquireOutcome::Reuse {
            subscription_id: Some(sub_id),
            slot: Some(slot),
            ..
        } = acquire
        {
            return Ok(DiffSubscribeResultDto {
                subscription_id: sub_id,
                slot: slot as u32,
                revision: 0,
                compare_key: scope,
                base_sha: String::new(),
                head_sha: String::new(),
                merge_base_sha: String::new(),
                diff_too_large: false,
                omitted: Vec::new(),
                entry_count: 0,
                reused: true,
            });
        }

        #[cfg(target_arch = "wasm32")]
        {
            core()
                .diff_mux
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .release(&key, &consumer);
            Err(feature_unavailable_error(
                "HostApi.diffSubscribe",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = match core().get_conn(&host_id) {
                Ok(c) => c,
                Err(err) => {
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .release(&key, &consumer);
                    return Err(err);
                }
            };
            let req_id = conn.next_request_id("diff_sub");
            conn.register_pending_diff_cwd(req_id.clone(), input.cwd.clone());
            let mut msg = json!({
                "type": "diff.subscribe.request",
                "requestId": req_id,
                "cwd": input.cwd,
                "base": input.base,
                "head": input.head,
            });
            if let Some(mb) = input.merge_base {
                msg["mergeBase"] = Value::String(mb);
            }
            if let Some(iw) = input.ignore_whitespace {
                msg["ignoreWhitespace"] = Value::Bool(iw);
            }
            if let Some(hl) = input.highlight {
                msg["highlight"] = Value::Bool(hl);
            }

            let conn_for_call = conn.clone();
            let res = client_runtime()
                .spawn(async move {
                    conn_for_call
                        .send_rpc(msg, true, Duration::from_secs(20))
                        .await
                })
                .await
                .map_err(|err| format!("diff subscribe task join error: {err}"))?;
            match res {
                Ok(resp) => {
                    let dto = parse_diff_subscribe_result(&resp, false);
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .bind_server_subscription(
                            &key,
                            dto.subscription_id.clone(),
                            Some(dto.slot.min(u8::MAX as u32) as u8),
                        );
                    Ok(dto)
                }
                Err(err) => {
                    conn.remove_pending_diff_cwd(&req_id);
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .release(&key, &consumer);
                    Err(err)
                }
            }
        }
    }

    /// Releases one consumer reference on a multiplexed `(serverId, cwd, compare)` diff
    /// subscription; sends `diff.unsubscribe.request` only when the last consumer detaches.
    pub(super) async fn diff_unsubscribe_impl(
        this: Instance<Self>,
        subscription_id: String,
        consumer_id: Option<String>,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let release = core()
            .diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release_by_subscription_id(&host_id, &subscription_id, consumer_id.as_deref());
        match release {
            MuxReleaseOutcome::StillActive { .. } => Ok(false),
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: sub_id,
                slot,
            } => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Ok(conn) = core().get_conn(&host_id) {
                    if let Some(s) = slot {
                        conn.unregister_diff_slot(s);
                    }
                    let id = sub_id.unwrap_or(subscription_id);
                    let _ = conn.send_session_notification(json!({
                        "type": "diff.unsubscribe.request",
                        "subscriptionId": id,
                    }));
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (sub_id, slot, subscription_id);
                }
                Ok(true)
            }
            MuxReleaseOutcome::NotFound => Ok(false),
        }
    }

    /// Fetches a one-shot diff snapshot via `checkout.diff.get.request`.
    pub(super) async fn checkout_diff_get_impl(
        this: Instance<Self>,
        cwd: String,
        compare: Value,
    ) -> Result<DiffSnapshotDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.diff.get.request",
                "cwd": cwd,
                "compare": compare,
            }),
            true,
            20_000,
        )
        .await?;
        Ok(parse_checkout_diff_snapshot(&resp))
    }

    /// Fetches directory-backed Git status (`checkout_status_request`).
    pub(super) async fn checkout_status_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_status_request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Forces a fresh Git status refresh (`checkout.refresh.request`).
    pub(super) async fn checkout_refresh_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout.refresh.request", "cwd": cwd }),
            true,
            20_000,
        )
        .await
    }

    /// Commits staged (or all) changes via `checkout_commit_request` (synthesizes commit message
    /// when `message` is omitted).
    pub(super) async fn checkout_commit_impl(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        add_all: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_commit_request",
            "cwd": cwd,
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        if let Some(aa) = add_all {
            msg["addAll"] = Value::Bool(aa);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges `branch` into the current checkout (`checkout_merge_request`).
    pub(super) async fn checkout_merge_impl(
        this: Instance<Self>,
        cwd: String,
        branch: String,
        no_ff: Option<bool>,
        squash: Option<bool>,
        message: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_merge_request",
            "cwd": cwd,
            "branch": branch,
        });
        if let Some(nf) = no_ff {
            msg["noFf"] = Value::Bool(nf);
        }
        if let Some(sq) = squash {
            msg["squash"] = Value::Bool(sq);
        }
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges the repository base branch into the current checkout (`checkout_merge_from_base_request`).
    pub(super) async fn checkout_merge_from_base_impl(
        this: Instance<Self>,
        cwd: String,
        base_branch: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_merge_from_base_request",
            "cwd": cwd,
        });
        if let Some(bb) = base_branch {
            msg["baseBranch"] = Value::String(bb);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Pulls upstream changes (`checkout_pull_request`).
    pub(super) async fn checkout_pull_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_pull_request", "cwd": cwd }),
            false,
            60_000,
        )
        .await
    }

    /// Pushes current branch upstream (`checkout_push_request`).
    pub(super) async fn checkout_push_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_push_request", "cwd": cwd }),
            false,
            60_000,
        )
        .await
    }

    /// Discards working tree / staged changes for `paths` (`checkout.discard_changes.request`).
    pub(super) async fn checkout_discard_changes_impl(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.discard_changes.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Stages working tree / untracked paths via `lyrel.checkout.stage.request`.
    pub(super) async fn checkout_stage_impl(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.checkout.stage.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Unstages indexed paths via `lyrel.checkout.unstage.request`.
    pub(super) async fn checkout_unstage_impl(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.checkout.unstage.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Switches or creates a branch (`checkout_switch_branch_request`).
    pub(super) async fn checkout_switch_branch_impl(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "checkout_switch_branch_request",
                "cwd": cwd,
                "branch": branch,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Saves working tree changes to Git stash (`stash_save_request`).
    pub(super) async fn stash_save_impl(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        include_untracked: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "stash_save_request",
            "cwd": cwd,
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        if let Some(iu) = include_untracked {
            msg["includeUntracked"] = Value::Bool(iu);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Pops a Git stash entry (`stash_pop_request`).
    pub(super) async fn stash_pop_impl(
        this: Instance<Self>,
        cwd: String,
        stash_ref: Option<String>,
        index: Option<u32>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "stash_pop_request",
            "cwd": cwd,
        });
        if let Some(r) = stash_ref {
            msg["ref"] = Value::String(r);
        }
        if let Some(i) = index {
            msg["index"] = json!(i);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Lists Git stash entries (`stash_list_request`).
    pub(super) async fn stash_list_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "stash_list_request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Lists recent commits on the current branch (`checkout.commits.list.request`).
    pub(super) async fn checkout_commits_list_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout.commits.list.request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Fetches single-commit file diff(s) (`checkout.commits.file_diff.request`).
    pub(super) async fn checkout_commit_file_diff_impl(
        this: Instance<Self>,
        cwd: String,
        sha: String,
        path: Option<String>,
        max_bytes: Option<u64>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.commits.file_diff.request",
            "cwd": cwd,
            "sha": sha,
        });
        if let Some(p) = path {
            msg["path"] = Value::String(p);
        }
        if let Some(mb) = max_bytes {
            msg["maxBytes"] = json!(mb);
        }
        send_host_rpc(&host_id, msg, true, 20_000).await
    }

    /// Fetches directory-backed **Change request** status (`checkout_pr_status_request`).
    pub(super) async fn checkout_pr_status_impl(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_pr_status_request", "cwd": cwd }),
            true,
            30_000,
        )
        .await
    }

    /// Fetches **Change request** review/comment timeline (`pull_request_timeline_request`).
    pub(super) async fn pull_request_timeline_impl(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "pull_request_timeline_request",
            "cwd": cwd,
            "number": number,
        });
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Creates a new **Change request** on the detected **Forge** (`checkout_pr_create_request`).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn checkout_pr_create_impl(
        this: Instance<Self>,
        cwd: String,
        title: String,
        body: Option<String>,
        base: Option<String>,
        head: Option<String>,
        draft: Option<bool>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_pr_create_request",
            "cwd": cwd,
            "title": title,
        });
        if let Some(b) = body {
            msg["body"] = Value::String(b);
        }
        if let Some(base_ref) = base {
            msg["base"] = Value::String(base_ref);
        }
        if let Some(head_ref) = head {
            msg["head"] = Value::String(head_ref);
        }
        if let Some(d) = draft {
            msg["draft"] = Value::Bool(d);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges a **Change request** (`checkout_pr_merge_request`).
    pub(super) async fn checkout_pr_merge_impl(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        method: Option<String>,
        delete_branch: Option<bool>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_pr_merge_request",
            "cwd": cwd,
            "number": number,
        });
        if let Some(m) = method {
            msg["method"] = Value::String(m);
        }
        if let Some(db) = delete_branch {
            msg["deleteBranch"] = Value::Bool(db);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Enables or disables auto-merge on a **Change request** (`checkout.forge.set_auto_merge.request`).
    pub(super) async fn forge_set_auto_merge_impl(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        enabled: bool,
        method: Option<String>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.forge.set_auto_merge.request",
            "cwd": cwd,
            "number": number,
            "enabled": enabled,
        });
        if let Some(m) = method {
            msg["method"] = Value::String(m);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Fetches detailed CI check output (`checkout.forge.get_check_details.request`).
    pub(super) async fn forge_get_check_details_impl(
        this: Instance<Self>,
        cwd: String,
        number: Option<u64>,
        head_sha: Option<String>,
        check_id: Option<String>,
        check_name: Option<String>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.forge.get_check_details.request",
            "cwd": cwd,
        });
        if let Some(n) = number {
            msg["number"] = json!(n);
        }
        if let Some(s) = head_sha {
            msg["headSha"] = Value::String(s);
        }
        if let Some(cid) = check_id {
            msg["checkId"] = Value::String(cid);
        }
        if let Some(cn) = check_name {
            msg["checkName"] = Value::String(cn);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Searches **Change requests** / issues on the detected **Forge** (`forge.search.request`).
    pub(super) async fn forge_search_impl(
        this: Instance<Self>,
        cwd: String,
        query: String,
        state: Option<String>,
        limit: Option<u32>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "forge.search.request",
            "cwd": cwd,
            "query": query,
        });
        if let Some(s) = state {
            msg["state"] = Value::String(s);
        }
        if let Some(l) = limit {
            msg["limit"] = json!(l);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Creates a managed **Worktree** from a **Forge** **Change request**
    /// (`create_paseo_worktree_request` with `forgeCheckout`).
    pub(super) async fn create_worktree_from_forge_checkout_impl(
        this: Instance<Self>,
        input: CreateWorktreeFromForgeInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut fc = json!({
            "number": input.number,
        });
        if let Some(r) = input.remote {
            fc["remote"] = Value::String(r);
        }
        if let Some(fr) = input.fetch_remote {
            fc["fetchRemote"] = Value::String(fr);
        }
        if let Some(ba) = input.branch_action {
            fc["branchAction"] = Value::String(ba);
        }
        if let Some(bn) = input.branch_name {
            fc["branchName"] = Value::String(bn);
        }
        let mut msg = json!({
            "type": "create_paseo_worktree_request",
            "repoRoot": input.repo_root,
            "forgeCheckout": fc,
        });
        if let Some(pid) = input.project_id {
            msg["projectId"] = Value::String(pid);
        }
        if let Some(t) = input.title {
            msg["title"] = Value::String(t);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }
}

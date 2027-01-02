//! WebSocket RPC handlers for binary diff subscriptions, file explorer/write/transfer RPCs,
//! and real-time directory watch subscriptions.

use std::path::Path;
use std::sync::{Arc, Mutex};

use lyrel_protocol::binary::diff::{DiffChange, DiffContentKind, DiffLineKind};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::checkout_forge::{
    CheckoutDiffRequest, CheckoutForgeOutbound, DiffSubscribeRequest, SubscriptionIdOnly,
};
use lyrel_protocol::session::directory_watch::{
    DirectorySubscribeRequest, DirectorySubscribeResponsePayload, DirectoryUnsubscribeRequest,
    DirectoryUnsubscribeResponsePayload, DirectoryWatchInbound, DirectoryWatchOutbound,
    decode_inbound,
};
use lyrel_protocol::session::fs::{
    FileEntryCreateRequest, FileEntryRenameRequest, FileExplorerRequest, FilePathRequest,
    FileSubscribeRequest, FileUnsubscribeRequest, FileUploadRequest, FileWriteRequest, FsInbound,
    FsOutbound,
};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::authorization::{AuthorizationService, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::diff_service::CompareSpec;
use crate::directory_watch::resolve_watch_root_and_rel;
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, is_symlink_or_reparse, resolve_best_effort,
    validate_safe_file_name,
};
use crate::file_transfer::FileTransferError;
use crate::fs_service::{
    FsOpError, execute_entry_create, execute_entry_delete, execute_entry_duplicate,
    execute_entry_rename, execute_file_explorer, execute_file_write, read_file_version_checked,
    resolve_cwd, resolve_relative_inside_cwd,
};
use crate::owned_subscriptions::SourceId;

#[allow(clippy::too_many_arguments)]
pub fn handle_diff_subscribe(
    req: DiffSubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let spec = match CompareSpec::from_diff_subscribe(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("diff.subscribe.request"),
                err.code,
                &err.message,
            );
            return;
        }
    };
    begin_and_spawn_diff_subscription(
        req_id,
        "diff.subscribe.request",
        "diff",
        spec,
        source_id,
        ownership,
        client_subscription_id,
        state,
        sender,
        true,
    );
}

/// Handles `subscribe_checkout_diff_request` with `owned_subscriptions` binding and binary `0x40`–`0x42` push.
#[allow(clippy::too_many_arguments)]
pub fn handle_subscribe_checkout_diff(
    req: CheckoutDiffRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let requested_id = req.subscription_id.clone().or(client_subscription_id);
    let spec = match CompareSpec::from_checkout_diff(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("subscribe_checkout_diff_request"),
                err.code,
                &err.message,
            );
            return;
        }
    };
    begin_and_spawn_diff_subscription(
        req_id,
        "subscribe_checkout_diff_request",
        "checkout-diff",
        spec,
        source_id,
        ownership,
        requested_id,
        state,
        sender,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn begin_and_spawn_diff_subscription(
    request_id: String,
    wire_type: &'static str,
    family: &'static str,
    spec: CompareSpec,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    requested_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    is_modern_diff_rpc: bool,
) {
    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(request_id.clone()), None)
    else {
        return;
    };
    let _ = ownership;
    let Some(slot) = state.diff_service.allocate_slot(source_id) else {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(wire_type),
            "too_many_subscriptions",
            "maximum 256 concurrent diff subscriptions reached for this connection",
        );
        return;
    };

    let legacy_slot = format!("{family}:{slot}");
    let sub_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let diff_for_stop = Arc::clone(&state.diff_service);
    let sub_id_for_stop = Arc::clone(&sub_id_cell);
    let sub_handle = match state.delivery.begin_subscription(
        &ctx,
        family,
        requested_id.as_deref(),
        Some(&legacy_slot),
        Arc::new(|| true),
        Arc::new(move || {
            if let Some(id) = sub_id_for_stop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                diff_for_stop.unsubscribe(&id);
            }
        }),
    ) {
        Ok(h) => h,
        Err(err) => {
            state.diff_service.release_slot(source_id, slot);
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(wire_type),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    let assigned_id = sub_handle.id().to_owned();
    let response_id = sub_handle.response_id().to_owned();
    *sub_id_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(assigned_id.clone());

    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        match state
            .diff_service
            .subscribe(assigned_id.clone(), source_id, slot, spec, sender.as_sink())
            .await
        {
            Ok((compare_key, computed)) => {
                let payload = json!({
                    "requestId": request_id,
                    "subscriptionId": response_id,
                    "slot": slot,
                    "revision": computed.revision,
                    "compareKey": compare_key,
                    "baseSha": computed.base_sha,
                    "headSha": computed.head_sha,
                    "mergeBaseSha": computed.merge_base_sha,
                    "diffTooLarge": computed.diff_too_large,
                    "omitted": computed.omitted,
                    "entryCount": computed.entries.len(),
                    "cacheHits": computed.cache_hits,
                    "cacheMisses": computed.cache_misses,
                });
                if is_modern_diff_rpc {
                    send_session_json_pub(
                        &sender,
                        &CheckoutForgeOutbound::DiffSubscribeResponse { payload },
                    );
                } else {
                    send_session_json_pub(
                        &sender,
                        &CheckoutForgeOutbound::SubscribeCheckoutDiffResponse { payload },
                    );
                }
                state.diff_service.push_initial_snapshot(
                    &compare_key,
                    &assigned_id,
                    slot,
                    &computed,
                    &sender,
                );
            }
            Err(err) => {
                state.delivery.release_subscription(source_id, &assigned_id);
                send_rpc_error_pub(
                    &sender,
                    &request_id,
                    Some(wire_type),
                    err.code,
                    &err.message,
                );
            }
        }
    });
}

/// Handles `diff.unsubscribe.request` / `unsubscribe_checkout_diff_request` (no response frame).
pub fn handle_diff_unsubscribe(
    req: SubscriptionIdOnly,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
) {
    let released = state
        .delivery
        .release_subscription(source_id, &req.subscription_id);
    if !released {
        state.diff_service.unsubscribe(&req.subscription_id);
    }
}

/// Handles `checkout.diff.get.request` (one-shot JSON snapshot).
pub fn handle_checkout_diff_get(
    req: CheckoutDiffRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let spec = match CompareSpec::from_checkout_diff(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            let code = if err.code == CODE_PATH_FORBIDDEN {
                CODE_PATH_FORBIDDEN
            } else {
                err.code
            };
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("checkout.diff.get.request"),
                code,
                &err.message,
            );
            return;
        }
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || state.diff_service.compute_once(&spec)).await;
        match res {
            Ok(Ok(computed)) => {
                let entries: Vec<Value> = computed
                    .entries
                    .iter()
                    .map(|e| {
                        json!({
                            "path": e.path,
                            "oldPath": e.old_path,
                            "change": match e.change {
                                DiffChange::Added => "added",
                                DiffChange::Modified => "modified",
                                DiffChange::Deleted => "deleted",
                                DiffChange::Renamed => "renamed",
                            },
                            "content": match e.content {
                                DiffContentKind::Text => "text",
                                DiffContentKind::Binary => "binary",
                            },
                            "additions": e.additions,
                            "deletions": e.deletions,
                            "body": e.body,
                        })
                    })
                    .collect();
                let files: Vec<Value> = computed
                    .bodies
                    .values()
                    .map(|b| {
                        let hunks: Vec<Value> = b
                            .hunks
                            .iter()
                            .map(|h| {
                                let lines: Vec<Value> = h
                                    .lines
                                    .iter()
                                    .map(|l| {
                                        json!({
                                            "kind": match l.kind {
                                                DiffLineKind::Context => "context",
                                                DiffLineKind::Add => "add",
                                                DiffLineKind::Remove => "remove",
                                                DiffLineKind::Header => "header",
                                            },
                                            "content": l.content,
                                            "runs": l.runs.as_ref().map(|rs| {
                                                rs.iter().map(|r| json!({ "style": r.style as u8, "length": r.length })).collect::<Vec<_>>()
                                            }),
                                        })
                                    })
                                    .collect();
                                json!({
                                    "oldStart": h.old_start,
                                    "oldCount": h.old_count,
                                    "newStart": h.new_start,
                                    "newCount": h.new_count,
                                    "lines": lines,
                                })
                            })
                            .collect();
                        json!({
                            "path": b.path,
                            "hunks": hunks,
                        })
                    })
                    .collect();
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutDiffGetResponse {
                        payload: json!({
                            "requestId": req_id,
                            "revision": computed.revision,
                            "baseSha": computed.base_sha,
                            "headSha": computed.head_sha,
                            "mergeBaseSha": computed.merge_base_sha,
                            "diffTooLarge": computed.diff_too_large,
                            "omitted": computed.omitted,
                            "entries": entries,
                            "files": files,
                            "error": computed.error.as_ref().map(|e| json!({
                                "code": format!("{:?}", e.code),
                                "message": e.message,
                            })),
                        }),
                    },
                );
            }
            Ok(Err(err)) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.diff.get.request"),
                err.code,
                &err.message,
            ),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.diff.get.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_fs_message(
    msg: FsInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        FsInbound::FileExplorerRequest(req) => handle_file_explorer(req, state, sender).await,
        FsInbound::FileSubscribeRequest(req) => {
            handle_file_subscribe(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            )
            .await
        }
        FsInbound::FileUnsubscribeRequest(req) => {
            handle_file_unsubscribe(req, source_id, state, sender).await
        }
        FsInbound::FileWriteRequest(req) => handle_file_write(req, state, sender).await,
        FsInbound::FileEntryCreateRequest(req) => handle_entry_create(req, state, sender).await,
        FsInbound::FileEntryRenameRequest(req) => handle_entry_rename(req, state, sender).await,
        FsInbound::FileEntryDuplicateRequest(req) => {
            handle_entry_duplicate(req, state, sender).await
        }
        FsInbound::FileEntryDeleteRequest(req) => handle_entry_delete(req, state, sender).await,
        FsInbound::FileDownloadTokenRequest(req) => handle_download_token(req, state, sender).await,
        FsInbound::FileUploadRequest(req) => handle_file_upload_request(req, state, sender),
    }
}

async fn handle_file_explorer(
    req: FileExplorerRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_file_explorer(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileExplorerResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_explorer_request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_explorer_request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_file_subscribe(
    req: FileSubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    if ownership == SubscriptionOwnership::Modern
        && (req.subscription_id.is_some() || client_subscription_id.is_some())
    {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some("fs.file.subscribe.request"),
            "invalid_subscription_id",
            "Subscription IDs are assigned by the host in Modern mode",
        );
        return;
    }

    let guard = Arc::clone(&state.file_guard);
    let cwd_cl = req.cwd.clone();
    let path_cl = req.path.clone();
    let validated = tokio::task::spawn_blocking(move || {
        let root = resolve_cwd(&cwd_cl, &guard)?;
        let (_, norm_rel) = resolve_relative_inside_cwd(&root, &path_cl, &guard, false, true)?;
        let version = read_file_version_checked(&root, &norm_rel, &guard)?;
        Ok::<_, FsOpError>((root, norm_rel, version))
    })
    .await;

    let (root, norm_rel, initial_version) = match validated {
        Ok(Ok(val)) => val,
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                err.code,
                &err.message,
            );
            return;
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                "internal_error",
                &join_err.to_string(),
            );
            return;
        }
    };

    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(request_id.clone()), None)
    else {
        return;
    };
    let requested = if ownership == SubscriptionOwnership::Legacy {
        req.subscription_id
            .as_deref()
            .or(client_subscription_id.as_deref())
    } else {
        None
    };

    let fs_subs_for_stop = Arc::clone(&state.fs_subscriptions);
    let observer_for_stop = Arc::clone(&state.file_observer);
    let sub_id_slot = Arc::new(Mutex::new(None::<String>));
    let sub_id_slot_cb = Arc::clone(&sub_id_slot);

    let stop_fn = Arc::new(move || {
        let maybe_id = sub_id_slot_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(sid) = maybe_id
            && let Some(obs_id) = fs_subs_for_stop.detach_sync(&sid)
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let obs = Arc::clone(&observer_for_stop);
            rt.spawn(async move {
                let _ = obs.unsubscribe(&obs_id).await;
            });
        }
    });

    let sub_handle = match state.delivery.begin_subscription(
        &ctx,
        "fs-file",
        requested,
        Some(&format!("fs-file:{}:{}", root.display(), norm_rel)),
        Arc::new(|| true),
        stop_fn,
    ) {
        Ok(h) => h,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    let sub_id = sub_handle.id().to_owned();
    let response_id = sub_handle.response_id().to_owned();
    *sub_id_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(sub_id.clone());

    if let Err(err) = state
        .fs_subscriptions
        .register(
            root,
            norm_rel.clone(),
            initial_version.clone(),
            sub_handle,
            sender.as_sink(),
        )
        .await
    {
        state.delivery.release_subscription(source_id, &sub_id);
        send_rpc_error_pub(
            sender,
            &request_id,
            Some("fs.file.subscribe.request"),
            err.code(),
            &err.to_string(),
        );
        return;
    }

    let version_json = match initial_version {
        Some(ver) => json!({
            "revision": ver.revision,
            "modifiedAt": ver.modified_at,
        }),
        None => Value::Null,
    };
    send_session_json_pub(
        sender,
        &FsOutbound::FileSubscribeResponse {
            payload: json!({
                "requestId": request_id,
                "subscriptionId": response_id,
                "path": norm_rel,
                "version": version_json,
            }),
        },
    );
}

async fn handle_file_unsubscribe(
    req: FileUnsubscribeRequest,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    // Capture orphaned observer ID synchronously BEFORE calling release_subscription so this
    // explicit unsubscribe request awaits the FileObserverService barrier before responding.
    let orphaned_obs = state
        .fs_subscriptions
        .find_sub_for_source(source_id, &req.subscription_id)
        .and_then(|sid| state.fs_subscriptions.detach_sync(&sid));
    let released = state
        .delivery
        .release_subscription(source_id, &req.subscription_id);
    if let Some(obs_id) = orphaned_obs {
        state.fs_subscriptions.release_barrier(Some(obs_id)).await;
    }
    send_session_json_pub(
        sender,
        &FsOutbound::FileUnsubscribeResponse {
            payload: json!({
                "requestId": req.request_id,
                "subscriptionId": req.subscription_id,
                "unsubscribed": released,
            }),
        },
    );
}

async fn handle_file_write(
    req: FileWriteRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_file_write(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileWriteResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.write.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.write.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_entry_create(
    req: FileEntryCreateRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_create(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryCreateResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.create.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.create.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_entry_rename(
    req: FileEntryRenameRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_rename(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryRenameResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.rename.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.rename.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_entry_duplicate(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_duplicate(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryDuplicateResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.duplicate.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.duplicate.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_entry_delete(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_delete(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryDeleteResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.delete.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.delete.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

async fn handle_download_token(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let store = Arc::clone(&state.file_transfer);
    let result = tokio::task::spawn_blocking(move || {
        let p = Path::new(&req.path);
        let target = if p.is_absolute() {
            if guard.is_path_refused(p, false) || is_symlink_or_reparse(p) {
                return Err(FileTransferError::Forbidden {
                    code: CODE_PATH_FORBIDDEN,
                    message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
                });
            }
            resolve_best_effort(p)
        } else {
            let root = resolve_cwd(&req.cwd, &guard).map_err(|e| FileTransferError::Forbidden {
                code: e.code,
                message: e.message,
            })?;
            let (resolved, _) = resolve_relative_inside_cwd(&root, &req.path, &guard, false, true)
                .map_err(|e| FileTransferError::Forbidden {
                    code: e.code,
                    message: e.message,
                })?;
            resolved
        };
        store.issue_download_token(&target)
    })
    .await;

    match result {
        Ok(Ok(token)) => send_session_json_pub(
            sender,
            &FsOutbound::FileDownloadTokenResponse {
                payload: json!({
                    "requestId": request_id,
                    "token": token,
                    "url": format!("/api/files/download?token={token}"),
                }),
            },
        ),
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_download_token_request"),
                code,
                &message,
            );
        }
        Ok(Err(err)) => send_rpc_error_pub(
            sender,
            &request_id,
            Some("file_download_token_request"),
            "download_token_failed",
            &err.to_string(),
        ),
        Err(join_err) => send_rpc_error_pub(
            sender,
            &request_id,
            Some("file_download_token_request"),
            "internal_error",
            &join_err.to_string(),
        ),
    }
}

fn handle_file_upload_request(
    req: FileUploadRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    if let Err(msg) = validate_safe_file_name(&req.file_name) {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            CODE_PATH_FORBIDDEN,
            msg,
        );
        return;
    }
    if req.mime_type.trim().is_empty() {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            "invalid_file_transfer",
            "mimeType must be non-empty",
        );
        return;
    }
    let max_bytes = state.file_transfer.max_bytes_for_mime(&req.mime_type);
    if req.size > max_bytes as u64 {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            "file_too_large",
            &format!("Uploaded file exceeds maximum allowed size of {max_bytes} bytes"),
        );
        return;
    }
    send_session_json_pub(
        sender,
        &FsOutbound::FileUploadResponse {
            payload: json!({
                "requestId": req.request_id,
                "ready": true,
                "transport": "binary",
                "chunkBytes": crate::file_transfer::TRANSFER_CHUNK_BYTES,
            }),
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub fn try_handle_lyrel_directory_watch_extension(
    raw_json: &Value,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<&str>,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.fs.directory.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    if let Err(err) = AuthorizationService::new().check_lyrel_directory_watch_extension(authz, tag)
    {
        send_rpc_error_pub(sender, &request_id, Some(tag), err.code, &err.to_string());
        return true;
    }

    let raw_str = raw_json.to_string();
    let msg = match decode_inbound(tag, &raw_str) {
        Ok(Some(m)) => m,
        Ok(None) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "not_implemented",
                "Unknown directory watch extension tag",
            );
            return true;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };

    let state = Arc::clone(state);
    let sender = sender.clone();
    let client_sub_owned = client_subscription_id.map(ToOwned::to_owned);
    tokio::spawn(async move {
        match msg {
            DirectoryWatchInbound::SubscribeRequest(req) => {
                handle_subscribe(req, source_id, ownership, client_sub_owned, &state, &sender)
                    .await;
            }
            DirectoryWatchInbound::UnsubscribeRequest(req) => {
                handle_unsubscribe(req, source_id, &state, &sender).await;
            }
        }
    });
    true
}

async fn handle_subscribe(
    req: DirectorySubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let effective_client_sub_id = client_subscription_id.or(req.subscription_id.clone());
    if ownership == SubscriptionOwnership::Modern && effective_client_sub_id.is_some() {
        send_rpc_error_pub(
            sender,
            &req_id,
            Some("lyrel.fs.directory.subscribe.request"),
            "invalid_subscription_id",
            "Subscription IDs are assigned by the host in Modern mode",
        );
        return;
    }

    let cwd_for_task = req.cwd.clone();
    let path_for_task = req.path.clone();
    let guard = Arc::clone(&state.directory_watch.guard);
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_watch_root_and_rel(&cwd_for_task, &path_for_task, &guard)
    })
    .await;

    let (root, norm_rel) = match resolved {
        Ok(Ok(pair)) => pair,
        Ok(Err((code, msg))) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                code,
                &msg,
            );
            return;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                "internal_error",
                &err.to_string(),
            );
            return;
        }
    };

    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(req_id.clone()), None)
    else {
        return;
    };
    let requested = if ownership == SubscriptionOwnership::Legacy {
        effective_client_sub_id.as_deref()
    } else {
        None
    };

    let mgr_for_stop = Arc::clone(&state.directory_watch);
    let sub_id_cell = Arc::new(Mutex::new(None::<String>));
    let sub_id_for_stop = Arc::clone(&sub_id_cell);
    let legacy_slot = format!("dir:{}:{}", root.display(), norm_rel);
    let handle = match state.delivery.begin_subscription(
        &ctx,
        "directory-watch",
        requested,
        Some(&legacy_slot),
        Arc::new(|| true),
        Arc::new(move || {
            let sid = sub_id_for_stop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(id) = sid {
                let orphaned = mgr_for_stop.detach_sync(&id);
                if let Some(obs_id) = orphaned
                    && let Ok(rt) = tokio::runtime::Handle::try_current()
                {
                    let mgr_cl = Arc::clone(&mgr_for_stop);
                    rt.spawn(async move {
                        mgr_cl.release_barrier(Some(obs_id)).await;
                    });
                }
            }
        }),
    ) {
        Ok(h) => h,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    *sub_id_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle.id().to_owned());

    if let Err(err) = state
        .directory_watch
        .register(
            root,
            req.cwd.clone(),
            norm_rel.clone(),
            handle.clone(),
            sender.as_sink(),
        )
        .await
    {
        state.delivery.release_subscription(source_id, handle.id());
        send_rpc_error_pub(
            sender,
            &req_id,
            Some("lyrel.fs.directory.subscribe.request"),
            err.code(),
            &err.to_string(),
        );
        return;
    }

    send_session_json_pub(
        sender,
        &DirectoryWatchOutbound::SubscribeResponse {
            payload: DirectorySubscribeResponsePayload {
                request_id: req_id,
                subscription_id: handle.response_id().to_owned(),
                cwd: req.cwd,
                path: norm_rel,
            },
        },
    );
}

async fn handle_unsubscribe(
    req: DirectoryUnsubscribeRequest,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let target_id = state
        .directory_watch
        .find_sub_for_source(source_id, &req.subscription_id)
        .unwrap_or_else(|| req.subscription_id.clone());
    let orphaned = state.directory_watch.detach_sync(&target_id);
    let released = state.delivery.release_subscription(source_id, &target_id);
    state.directory_watch.release_barrier(orphaned).await;

    if let Some(req_id) = req.request_id {
        send_session_json_pub(
            sender,
            &DirectoryWatchOutbound::UnsubscribeResponse {
                payload: DirectoryUnsubscribeResponsePayload {
                    request_id: req_id,
                    subscription_id: req.subscription_id,
                    unsubscribed: released || orphaned.is_some(),
                },
            },
        );
    }
}

//! Top-level session RPC dispatcher, binary file-transfer handler, and sync message router.

use std::sync::Arc;

use bytes::Bytes;
use lyrel_protocol::binary::file_transfer::{FileTransferFrame, decode_file_transfer_frame};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::fs::FsOutbound;
use lyrel_protocol::session::sync::{SyncInbound, SyncOutbound};
use lyrel_protocol::session::tunnels::{TunnelsInbound, TunnelsOutbound};
use lyrel_protocol::session::{SessionInboundMessage, decode_session_inbound_raw};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::access::{AccessCallerContext, handle_access_message, try_handle_lyrel_relay_extension};
use super::agent_queue_heartbeat::{
    try_handle_lyrel_heartbeat_extension, try_handle_lyrel_queue_extension,
};
use super::agents_lifecycle::handle_agents_timeline_message;
use super::browser_daemon::{
    handle_browser_automation_message, handle_daemon_message, handle_voice_speech_message,
};
use super::diff_fs::{handle_fs_message, try_handle_lyrel_directory_watch_extension};
use super::git_checkout::{handle_checkout_forge_message, try_handle_lyrel_checkout_extension};
use super::hosts_hub::{
    HostsRpcContext, handle_hosts_hub_message, try_handle_lyrel_triggers_extension,
};
use super::mcp::try_handle_lyrel_mcp_tool_call_extension;
use super::outbound_sender::{OutboundSender, now_epoch_ms, send_rpc_error, send_session_json};
use super::projects::handle_projects_message;
use super::providers_usage::{
    handle_providers_usage_message, try_handle_lyrel_provider_extension,
    try_handle_lyrel_provider_instance_extension,
};
use super::terminals::{
    TerminalWsState, handle_terminals_message, try_handle_lyrel_terminal_extension,
};
use super::workflows::try_handle_lyrel_workflow_extension;
use super::workspace_archive_guard::is_archiving_blocked;
use super::workspaces::{handle_workspaces_message, try_handle_lyrel_script_output_extension};
use crate::access::{AccessTransport, ActiveSessionToken};
use crate::authorization::{AuthorizationService, InboundOperation, SessionAuthorization};
use crate::connected_hosts::HostLinkEndpoint;
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::file_transfer::{FileTransferError, FileTransferSession};
use crate::network_tunnel::{NetworkTunnelService, TunnelTicketBinding};
use crate::owned_subscriptions::SourceId;
use crate::workspaces::WorkspaceRecord;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_session_message(
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    authz: &SessionAuthorization,
    caller: &AccessCallerContext,
    routed_source_id: Option<&str>,
    is_routed: bool,
    transport_kind: AccessTransport,
    session_token: Option<&ActiveSessionToken>,
    session_cancel: &CancellationToken,
    authz_service: &AuthorizationService,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    terminal_ws_state: Option<&Arc<TerminalWsState>>,
    link_endpoint: &mut Option<Arc<HostLinkEndpoint>>,
    timing: ServerTimingConfig,
    shutdown: &CancellationToken,
    raw_msg: &serde_json::value::RawValue,
) {
    let server_received_at = now_epoch_ms();
    let parsed_json: serde_json::Value = match serde_json::from_str(raw_msg.get()) {
        Ok(v) => v,
        Err(err) => {
            send_rpc_error(sender, "", None, "invalid_message", &err.to_string());
            return;
        }
    };
    if let Some(tag) = parsed_json.get("type").and_then(Value::as_str)
        && matches!(
            tag,
            "lyrel.fs.directory.subscribe.request"
                | "fs.file.subscribe.request"
                | "diff.subscribe.request"
                | "subscribe_checkout_diff_request"
                | "create_terminal_request"
        )
    {
        let req_ws_id = parsed_json.get("workspaceId").and_then(Value::as_str);
        let req_cwd = parsed_json.get("cwd").and_then(Value::as_str);
        if is_archiving_blocked(req_ws_id, req_cwd) {
            let req_id = parsed_json
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            send_rpc_error(
                sender,
                req_id,
                Some(tag),
                "workspace_archiving",
                "Workspace is being archived",
            );
            return;
        }
    }
    if try_handle_lyrel_heartbeat_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_queue_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_provider_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_provider_instance_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_terminal_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_checkout_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_relay_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_triggers_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_workflow_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_script_output_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_mcp_tool_call_extension(&parsed_json, authz, caller, state, sender) {
        return;
    }
    let request_id = parsed_json
        .get("requestId")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    let client_subscription_id = parsed_json
        .get("subscriptionId")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    if try_handle_lyrel_directory_watch_extension(
        &parsed_json,
        source_id,
        ownership,
        client_subscription_id.as_deref(),
        authz,
        state,
        sender,
    ) {
        return;
    }

    let decoded = match decode_session_inbound_raw(raw_msg) {
        Ok(msg) => msg,
        Err(err) => {
            send_rpc_error(
                sender,
                request_id.as_deref().unwrap_or(""),
                None,
                "invalid_message",
                &err.to_string(),
            );
            return;
        }
    };

    // Enforce centralized AuthorizationService strictly on the parsed domain enum.
    let op = InboundOperation::from(&decoded);
    if let Err(err) = authz_service.check_inbound(authz, op) {
        send_rpc_error(
            sender,
            request_id.as_deref().unwrap_or(""),
            Some(decoded.wire_type()),
            err.code,
            &err.to_string(),
        );
        return;
    }

    match decoded {
        SessionInboundMessage::Daemon(inner) => {
            handle_daemon_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id.as_deref(),
                authz,
                caller,
                routed_source_id,
                is_routed,
                transport_kind,
                session_token,
                session_cancel,
                request_id.as_deref(),
                server_received_at,
                &parsed_json,
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::Access(inner) => {
            handle_access_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                caller,
                authz,
                session_cancel,
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::HostsHub(inner) => {
            let mut hosts_ctx = HostsRpcContext {
                source_id,
                is_routed,
                routed_source_id,
                is_password_only: session_token.is_some_and(ActiveSessionToken::is_password_only),
                is_unprotected_relay: session_token
                    .is_some_and(ActiveSessionToken::is_unprotected_relay),
                transport_kind: session_token.map_or(AccessTransport::Direct, |t| t.transport),
                link_endpoint,
                timing,
                shutdown,
            };
            handle_hosts_hub_message(*inner, caller, authz, &mut hosts_ctx, state, sender).await;
        }
        SessionInboundMessage::Projects(inner) => {
            handle_projects_message(*inner, state, sender);
        }
        SessionInboundMessage::Workspaces(inner) => {
            handle_workspaces_message(*inner, state, sender);
        }
        SessionInboundMessage::CheckoutForge(inner) => {
            handle_checkout_forge_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        SessionInboundMessage::Fs(inner) => {
            handle_fs_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::Sync(inner) => {
            handle_sync_message(*inner, state, sender);
        }
        SessionInboundMessage::AgentsTimeline(inner) => {
            handle_agents_timeline_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        SessionInboundMessage::ProvidersUsage(inner) => {
            handle_providers_usage_message(*inner, state, sender);
        }
        SessionInboundMessage::Terminals(inner) => {
            if let Some(tws) = terminal_ws_state {
                handle_terminals_message(*inner, &parsed_json, tws, state, sender);
            } else {
                send_rpc_error(
                    sender,
                    request_id.as_deref().unwrap_or(""),
                    Some(inner.wire_type()),
                    "internal_error",
                    "Terminal session state not initialized",
                );
            }
        }
        SessionInboundMessage::McpServer(inner) => {
            super::mcp::handle_mcp_server_rpc(
                *inner,
                super::mcp::McpRpcContext {
                    source_id,
                    ownership,
                    client_subscription_id,
                    caller_permissions: authz.list_permissions(),
                    session_cancel,
                    state: Arc::clone(state),
                    sender: sender.clone(),
                },
            );
        }
        SessionInboundMessage::Tunnels(inner) => match *inner {
            TunnelsInbound::NetworkTunnelCreateTicketRequest(req) => {
                let (admission, is_password_only, is_unprotected_relay) = match session_token {
                    Some(tok) => (
                        tok.kind.clone(),
                        tok.is_password_only(),
                        tok.is_unprotected_relay(),
                    ),
                    None => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("network.tunnel.create_ticket.request"),
                            "unauthenticated",
                            "Session admission metadata missing",
                        );
                        return;
                    }
                };
                let binding = TunnelTicketBinding {
                    principal_id: caller.account_id.clone(),
                    permissions: authz.list_permissions(),
                    session_id: caller.session_id.clone(),
                    credential_id: caller.credential_id.clone(),
                    admission,
                    is_password_only,
                    is_unprotected_relay,
                };
                match state.network_tunnel.issue_ticket(binding) {
                    Ok(issued) => {
                        let resp = TunnelsOutbound::NetworkTunnelCreateTicketResponse {
                            payload: NetworkTunnelService::format_create_ticket_response(
                                &req.request_id,
                                &issued,
                            ),
                        };
                        send_session_json(sender, &resp);
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("network.tunnel.create_ticket.request"),
                            err.code(),
                            err.message(),
                        );
                    }
                }
            }
            other => {
                super::tunnels::handle_tunnels_rpc(
                    other,
                    source_id,
                    ownership,
                    client_subscription_id,
                    session_cancel,
                    Arc::clone(state),
                    sender.clone(),
                );
            }
        },
        SessionInboundMessage::BrowserAutomation(inner) => {
            handle_browser_automation_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id.as_deref(),
                &parsed_json,
                state,
                sender,
            );
        }
        SessionInboundMessage::VoiceSpeech(inner) => {
            handle_voice_speech_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id.as_deref(),
                request_id.as_deref(),
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::Authentication(inner) => {
            let ctx = super::authentication::AuthenticationRpcContext {
                source_id,
                ownership,
                client_subscription_id,
                server_is_local: !is_routed && transport_kind == AccessTransport::Direct,
                session_cancel,
            };
            super::authentication::handle_authentication_message(
                *inner,
                ctx,
                Arc::clone(state),
                sender.clone(),
            );
        }
        SessionInboundMessage::Plugins(inner) => {
            super::plugins::handle_plugins_message(
                *inner,
                source_id,
                caller,
                transport_kind,
                is_routed,
                Arc::clone(state),
                sender.clone(),
            );
        }
        SessionInboundMessage::Schedules(inner) => {
            super::schedules::handle_schedule_session_message(
                *inner,
                Arc::clone(state),
                sender.clone(),
            );
        }
        SessionInboundMessage::DeprecatedSlashCompat(inner) => {
            let wire_tag = inner.wire_type();
            send_rpc_error(
                sender,
                request_id.as_deref().unwrap_or(""),
                Some(wire_tag),
                "not_implemented",
                "Legacy slash operation not implemented",
            );
        }
    }
}

pub(crate) async fn handle_binary_file_transfer(
    bin: Bytes,
    authz: &SessionAuthorization,
    authz_service: &AuthorizationService,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    session_slot: &mut Option<FileTransferSession>,
) {
    if let Err(err) = authz_service.check_inbound(authz, InboundOperation::FileUploadRequest) {
        send_rpc_error(
            sender,
            "",
            Some("file.upload.request"),
            err.code,
            &err.to_string(),
        );
        return;
    }
    let frame = match decode_file_transfer_frame(bin) {
        Ok(f) => f,
        Err(err) => {
            send_rpc_error(
                sender,
                "",
                Some("file.upload.request"),
                "invalid_file_transfer",
                &err.to_string(),
            );
            return;
        }
    };
    let req_id = match &frame {
        FileTransferFrame::Begin { request_id, .. }
        | FileTransferFrame::Chunk { request_id, .. }
        | FileTransferFrame::End { request_id } => request_id.clone(),
    };
    let Some(mut session) = session_slot.take() else {
        send_rpc_error(
            sender,
            &req_id,
            Some("file.upload.request"),
            "internal_error",
            "File transfer session unavailable",
        );
        return;
    };
    let store = Arc::clone(&state.file_transfer);
    let task_res = tokio::task::spawn_blocking(move || {
        let res = session.handle_frame(frame, &store);
        (session, res)
    })
    .await;
    let res = match task_res {
        Ok((session_back, out)) => {
            *session_slot = Some(session_back);
            out
        }
        Err(join_err) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "internal_error",
                &join_err.to_string(),
            );
            return;
        }
    };
    match res {
        Ok(Some(record)) => {
            let resp = FsOutbound::FileUploadResponse {
                payload: json!({
                    "requestId": req_id,
                    "uploadId": record.upload_id,
                    "fileName": record.file_name,
                    "mimeType": record.mime_type,
                    "size": record.size,
                    "storedPath": record.stored_path.to_string_lossy(),
                }),
            };
            send_session_json(sender, &resp);
        }
        Ok(None) => {}
        Err(FileTransferError::Forbidden { code, message }) => {
            send_rpc_error(sender, &req_id, Some("file.upload.request"), code, &message);
        }
        Err(FileTransferError::TooLarge { .. }) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "file_too_large",
                "Uploaded file exceeds maximum allowed size",
            );
        }
        Err(err) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "invalid_file_transfer",
                &err.to_string(),
            );
        }
    }
}

fn handle_sync_message(msg: SyncInbound, state: &Arc<SharedDaemonState>, sender: &OutboundSender) {
    match msg {
        SyncInbound::WorkspaceArchiveSyncRequest(req) => {
            let payload = state
                .workspace_archive_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(
                sender,
                &SyncOutbound::WorkspaceArchiveSyncResponse { payload },
            );
        }
        SyncInbound::AgentArchiveSyncRequest(req) => {
            let payload = state
                .agent_archive_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(sender, &SyncOutbound::AgentArchiveSyncResponse { payload });
        }
        SyncInbound::AgentQueueSyncRequest(req) => {
            let payload = state
                .agent_queue_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(sender, &SyncOutbound::AgentQueueSyncResponse { payload });
        }
    }
}

pub(crate) fn workspace_sync_value(ws: WorkspaceRecord) -> Option<Value> {
    let mut val = serde_json::to_value(ws).ok()?;
    if let Some(obj) = val.as_object_mut()
        && let Some(id) = obj.get("workspaceId").cloned()
    {
        obj.insert("id".to_owned(), id);
    }
    Some(val)
}

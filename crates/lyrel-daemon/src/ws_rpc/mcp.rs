//! Session RPC handlers for the `McpServer` domain (`mcp_server.*`), backed by
//! [`McpServerService`], [`crate::mcp_oauth::McpServerOAuthService`], and `owned_subscriptions`.

use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::mcp_server::{McpServerInbound, McpServerOutbound};
use serde_json::json;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::access::AccessCallerContext;
use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use super::outbound_sender::{send_rpc_error, send_session_json};
use crate::authorization::SessionAuthorization;
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use serde_json::Value;

/// Session context shared across `mcp_server.*` RPC handlers.
pub(crate) struct McpRpcContext<'a> {
    pub(crate) source_id: SourceId,
    pub(crate) ownership: SubscriptionOwnership,
    pub(crate) client_subscription_id: Option<String>,
    pub(crate) caller_permissions: Vec<DaemonPermission>,
    pub(crate) session_cancel: &'a CancellationToken,
    pub(crate) state: Arc<SharedDaemonState>,
    pub(crate) sender: OutboundSender,
}

/// Dispatches all 7 inbound `mcp_server.*` Session RPCs.
///
/// Async `configure` spawns onto the runtime so waiting for tunnel/ephemeral listener teardown
/// never blocks WS keepalive or concurrent requests.
pub(crate) fn handle_mcp_server_rpc(msg: McpServerInbound, rpc: McpRpcContext<'_>) {
    let McpRpcContext {
        source_id,
        ownership,
        client_subscription_id,
        caller_permissions,
        session_cancel,
        state,
        sender,
    } = rpc;
    match msg {
        McpServerInbound::GetStatusRequest(req) => {
            let status = state.mcp_server.status();
            let mut subscription_id = None;
            if req.observe == Some(true) {
                let ctx = match state.delivery.request_context(
                    source_id,
                    Some(req.request_id.clone()),
                    None,
                ) {
                    Ok(ctx) => ctx,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("mcp_server.get_status.request"),
                            "invalid_request_context",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let requested = if ownership == SubscriptionOwnership::Legacy {
                    client_subscription_id.as_deref()
                } else {
                    None
                };
                let sub_cancel = CancellationToken::new();
                let sub_cancel_release = sub_cancel.clone();
                let sub = match state.delivery.begin_subscription(
                    &ctx,
                    "mcp_server.status",
                    requested,
                    Some("mcp_server.status"),
                    Arc::new(|| true),
                    Arc::new(move || sub_cancel_release.cancel()),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("mcp_server.get_status.request"),
                            "invalid_subscription_id",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let sub_id = sub.response_id().to_owned();
                subscription_id = Some(sub_id.clone());

                let mut rx = state.mcp_server.subscribe_status();
                let fwd_sender = sender.clone();
                let fwd_session_cancel = session_cancel.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = fwd_session_cancel.cancelled() => break,
                            _ = sub_cancel.cancelled() => break,
                            evt = rx.recv() => match evt {
                                Ok(status) => {
                                    send_session_json_pub(
                                        &fwd_sender,
                                        &McpServerOutbound::StatusChanged {
                                            payload: json!({
                                                "subscriptionId": sub_id,
                                                "status": status,
                                            }),
                                        },
                                    );
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                });
            }

            let mut payload = json!({
                "requestId": req.request_id,
                "status": status,
            });
            if let Some(sub_id) = subscription_id
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert("subscriptionId".to_owned(), json!(sub_id));
            }
            send_session_json_pub(&sender, &McpServerOutbound::GetStatusResponse { payload });
        }
        McpServerInbound::ConfigureRequest(req) => {
            tokio::spawn(async move {
                match state.mcp_server.configure(&req, &caller_permissions).await {
                    Ok(status) => {
                        send_session_json_pub(
                            &sender,
                            &McpServerOutbound::ConfigureResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "status": status,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("mcp_server.configure.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            });
        }
        McpServerInbound::AccessListRequest(req) => {
            let snapshot = match state.mcp_server.access_snapshot() {
                Ok(s) => s,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("mcp_server.access.list.request"),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            let mut subscription_id = None;
            if req.observe == Some(true) {
                let ctx = match state.delivery.request_context(
                    source_id,
                    Some(req.request_id.clone()),
                    None,
                ) {
                    Ok(ctx) => ctx,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("mcp_server.access.list.request"),
                            "invalid_request_context",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let requested = if ownership == SubscriptionOwnership::Legacy {
                    client_subscription_id.as_deref()
                } else {
                    None
                };
                let sub_cancel = CancellationToken::new();
                let sub_cancel_release = sub_cancel.clone();
                let sub = match state.delivery.begin_subscription(
                    &ctx,
                    "mcp_server.access",
                    requested,
                    Some("mcp_server.access"),
                    Arc::new(|| true),
                    Arc::new(move || sub_cancel_release.cancel()),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("mcp_server.access.list.request"),
                            "invalid_subscription_id",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let sub_id = sub.response_id().to_owned();
                subscription_id = Some(sub_id.clone());

                let mut rx = state.mcp_server.subscribe_access();
                let fwd_sender = sender.clone();
                let fwd_session_cancel = session_cancel.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = fwd_session_cancel.cancelled() => break,
                            _ = sub_cancel.cancelled() => break,
                            evt = rx.recv() => match evt {
                                Ok(snap) => {
                                    send_session_json_pub(
                                        &fwd_sender,
                                        &McpServerOutbound::AccessChanged {
                                            payload: json!({
                                                "subscriptionId": sub_id,
                                                "credentials": snap.credentials,
                                                "approvals": snap.approvals,
                                            }),
                                        },
                                    );
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                });
            }

            let mut payload = json!({
                "requestId": req.request_id,
                "credentials": snapshot.credentials,
                "approvals": snapshot.approvals,
            });
            if let Some(sub_id) = subscription_id
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert("subscriptionId".to_owned(), json!(sub_id));
            }
            send_session_json_pub(&sender, &McpServerOutbound::AccessListResponse { payload });
        }
        McpServerInbound::TokensCreateRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("mcp_server.tokens.create.request"),
                    "invalid_config",
                    &err.to_string(),
                );
                return;
            }
            match state.mcp_server.create_token(
                &req.label,
                req.permissions,
                req.expires_at,
                &caller_permissions,
            ) {
                Ok((credential, token)) => {
                    send_session_json_pub(
                        &sender,
                        &McpServerOutbound::TokensCreateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "credential": credential,
                                "token": token,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("mcp_server.tokens.create.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        McpServerInbound::CredentialsRevokeRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("mcp_server.credentials.revoke.request"),
                    "invalid_config",
                    &err.to_string(),
                );
                return;
            }
            match state
                .mcp_server
                .revoke_credential(&req.credential_id, &caller_permissions)
            {
                Ok(revoked) => {
                    send_session_json_pub(
                        &sender,
                        &McpServerOutbound::CredentialsRevokeResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "credentialId": req.credential_id,
                                "revoked": revoked,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("mcp_server.credentials.revoke.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        McpServerInbound::ApprovalsDecideRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("mcp_server.approvals.decide.request"),
                    "invalid_config",
                    &err.to_string(),
                );
                return;
            }
            match state.mcp_server.decide_approval(
                &req.approval_id,
                req.decision,
                req.permissions,
                &caller_permissions,
            ) {
                Ok(()) => {
                    send_session_json_pub(
                        &sender,
                        &McpServerOutbound::ApprovalsDecideResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "approvalId": req.approval_id,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("mcp_server.approvals.decide.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        McpServerInbound::ApprovalCodesCreateRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("mcp_server.approval_codes.create.request"),
                    "invalid_config",
                    &err.to_string(),
                );
                return;
            }
            match state
                .mcp_server
                .create_approval_code(req.permissions, &caller_permissions)
            {
                Ok((code, expires_at)) => {
                    send_session_json_pub(
                        &sender,
                        &McpServerOutbound::ApprovalCodesCreateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "code": code,
                                "expiresAt": expires_at,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("mcp_server.approval_codes.create.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
    }
}

pub(crate) fn try_handle_lyrel_mcp_tool_call_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    caller: &AccessCallerContext,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if tag != "lyrel.mcp.tool_call.request" {
        return false;
    }
    let payload = raw_json.get("payload").unwrap_or(raw_json);
    let request_id = payload
        .get("requestId")
        .or_else(|| raw_json.get("requestId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let Some(tool_name) = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        send_session_json(
            sender,
            &json!({
                "type": "lyrel.mcp.tool_call.response",
                "payload": {
                    "requestId": request_id,
                    "ok": false,
                    "error": {
                        "code": "invalid_message",
                        "message": "Tool 'name' is required",
                    }
                }
            }),
        );
        return true;
    };
    let arguments = payload
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let ext_caller = crate::mcp_tools::ExternalMcpCaller {
        credential_id: caller.credential_id.clone(),
        auth_kind: None,
        permissions: authz.list_permissions(),
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        match state
            .tool_catalog
            .invoke_external_async(&ext_caller, None, &tool_name, arguments)
            .await
        {
            Ok(result) => send_session_json(
                &sender,
                &json!({
                    "type": "lyrel.mcp.tool_call.response",
                    "payload": {
                        "requestId": request_id,
                        "ok": true,
                        "result": result,
                    }
                }),
            ),
            Err(err) => send_session_json(
                &sender,
                &json!({
                    "type": "lyrel.mcp.tool_call.response",
                    "payload": {
                        "requestId": request_id,
                        "ok": false,
                        "error": {
                            "code": err.code(),
                            "message": err.message(),
                        }
                    }
                }),
            ),
        }
    });
    true
}

//! WebSocket extension RPC handlers for `lyrel.heartbeat.*` and `lyrel.queue.*`.

use std::sync::Arc;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::heartbeat::{CreateHeartbeatInput, UpdateHeartbeatInput};

/// Checks and dispatches `lyrel.heartbeat.*` extension tags before standard protocol decoding.
/// Returns `true` if the tag belonged to `lyrel.heartbeat.*` and was handled.
pub fn try_handle_lyrel_heartbeat_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.heartbeat.") {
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

    let is_read = tag == "lyrel.heartbeat.list.request";
    let allowed = if is_read {
        authz.allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::HubExecute, &ResourceTarget::Global)
    } else {
        authz.allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global)
            || authz
                .allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::HubExecute, &ResourceTarget::Global)
    };
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "Missing required permission for heartbeat operation",
        );
        return true;
    }

    let Some(agent_id) = raw_json
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "invalid_message",
            "agentId is required",
        );
        return true;
    };
    match tag {
        "lyrel.heartbeat.list.request" => match state.agents.heartbeats().list(&agent_id) {
            Ok(items) => send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.heartbeat.list.response",
                    "payload": { "requestId": request_id, "agentId": agent_id, "heartbeats": items }
                }),
            ),
            Err(err) => {
                send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
            }
        },
        "lyrel.heartbeat.create.request" => {
            let input = CreateHeartbeatInput {
                agent_id,
                label: raw_json
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("Heartbeat")
                    .to_owned(),
                cron: raw_json
                    .get("cron")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                prompt: raw_json
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                enabled: raw_json
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            };
            match state
                .agents
                .heartbeats()
                .create_at(input, state.agents.heartbeat_now())
            {
                Ok(hb) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.heartbeat.create.response",
                        "payload": { "requestId": request_id, "heartbeat": hb }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.heartbeat.update.request" => {
            let hb_id = raw_json
                .get("heartbeatId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let patch = UpdateHeartbeatInput {
                label: raw_json
                    .get("label")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                cron: raw_json
                    .get("cron")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                prompt: raw_json
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                enabled: raw_json.get("enabled").and_then(Value::as_bool),
            };
            match state.agents.heartbeats().update_at(
                &agent_id,
                hb_id,
                patch,
                state.agents.heartbeat_now(),
            ) {
                Ok(hb) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.heartbeat.update.response",
                        "payload": { "requestId": request_id, "heartbeat": hb }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.heartbeat.delete.request" => {
            let hb_id = raw_json
                .get("heartbeatId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.agents.heartbeats().delete(&agent_id, hb_id) {
                Ok(deleted) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.heartbeat.delete.response",
                        "payload": { "requestId": request_id, "deleted": deleted }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.heartbeat.trigger.request" => {
            let hb_id = raw_json
                .get("heartbeatId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.trigger_heartbeat(&agent_id, &hb_id).await {
                    Ok(outcome) => send_session_json_pub(
                        &sender,
                        &json!({
                            "type": "lyrel.heartbeat.trigger.response",
                            "payload": { "requestId": request_id, "outcome": outcome }
                        }),
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &request_id,
                        Some("lyrel.heartbeat.trigger.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        _ => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "not_implemented",
                "Unknown heartbeat extension tag",
            );
        }
    }
    true
}

/// Checks and dispatches `lyrel.queue.*` extension tags (`list`, `edit`, `reorder`, `resume`)
/// complementing standard `agent.queue.withdraw.request` / `agent.queue.promote.request`.
pub fn try_handle_lyrel_queue_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.queue.") {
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

    let is_read = tag == "lyrel.queue.list.request";
    let allowed = if is_read {
        authz.allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::HubExecute, &ResourceTarget::Global)
    } else {
        authz.allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::HubExecute, &ResourceTarget::Global)
    };
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "Missing required permission for queue operation",
        );
        return true;
    }

    let Some(agent_id) = raw_json
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "invalid_message",
            "agentId is required",
        );
        return true;
    };
    match tag {
        "lyrel.queue.list.request" => match state.agents.list_queue(&agent_id) {
            Ok(items) => {
                let held = items.iter().any(|m| m.held);
                send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.queue.list.response",
                        "payload": {
                            "requestId": request_id,
                            "agentId": agent_id,
                            "items": items,
                            "held": held,
                        }
                    }),
                );
            }
            Err(err) => {
                send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
            }
        },
        "lyrel.queue.edit.request" => {
            let item_id = raw_json
                .get("itemId")
                .or_else(|| raw_json.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = raw_json
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            match state.agents.edit_queue_item(&agent_id, item_id, text) {
                Ok(item) => {
                    let items = state.agents.list_queue(&agent_id).unwrap_or_default();
                    let held = items.iter().any(|m| m.held);
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.queue.edit.response",
                            "payload": {
                                "requestId": request_id,
                                "agentId": agent_id,
                                "item": item,
                                "items": items,
                                "held": held,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.queue.reorder.request" => {
            let item_id = raw_json
                .get("itemId")
                .or_else(|| raw_json.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let direction = raw_json
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state
                .agents
                .reorder_queue_item(&agent_id, item_id, direction)
            {
                Ok(items) => {
                    let held = items.iter().any(|m| m.held);
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.queue.reorder.response",
                            "payload": {
                                "requestId": request_id,
                                "agentId": agent_id,
                                "items": items,
                                "held": held,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.queue.resume.request" => match state.agents.resume_queue(&agent_id) {
            Ok(items) => {
                send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.queue.resume.response",
                        "payload": {
                            "requestId": request_id,
                            "agentId": agent_id,
                            "items": items,
                            "held": false,
                        }
                    }),
                );
                let agents = Arc::clone(&state.agents);
                let aid = agent_id;
                tokio::spawn(async move {
                    let _ = agents.drain_next_if_idle(&aid).await;
                });
            }
            Err(err) => {
                send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
            }
        },
        _ => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "not_implemented",
                "Unknown queue extension tag",
            );
        }
    }
    true
}

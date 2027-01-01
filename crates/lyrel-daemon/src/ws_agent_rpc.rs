//! Session RPC handlers bridging `AgentsTimelineInbound`, `ProvidersUsageInbound`,
//! and `lyrel.heartbeat.*` extensions to [`AgentManager`], plus live event forwarding.

use std::collections::BTreeMap;
use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::agents_timeline::{AgentsTimelineInbound, AgentsTimelineOutbound};
use lyrel_protocol::session::providers_usage::{ProvidersUsageInbound, ProvidersUsageOutbound};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::agent_manager::{
    AgentConfigPatch, AgentManagerEvent, CreateAgentInput, ForkAgentInput, ImportAgentInput,
    SendMessageOutcome, SwitchAgentProviderInput, SwitchProviderAndSendOutcome,
};
use crate::agent_timeline::{
    TimelineAppendInput, TimelineCursor, TimelineFetchDirection, TimelineFetchOptions,
    TimelineScope,
};
use crate::agent_types::{
    AgentPromptInput, PermissionResponse, QuestionAnswer, RewindScope, ToolPolicy,
    UnmatchedToolPolicy, normalize_provider_id,
};
use crate::authorization::{AuthorizationService, ResourceTarget, SessionAuthorization};
use crate::daemon_config::{ProviderPreferenceEntry, ProviderPreferences};
use crate::directory_sync::BackgroundVisibility;
use crate::heartbeat::{CreateHeartbeatInput, UpdateHeartbeatInput};
use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::provider_installation::ProviderUpdateEvent;
use crate::provider_instances::{
    CreateProviderInstanceInput, ProviderInstanceAdapter, UpdateProviderInstanceInput,
    custom_acp_config_from_record,
};
use crate::provider_snapshots::builtin_provider_manifest;
use crate::providers::build_custom_acp_provider;
use crate::receipts::{CreationKind, CreationPhase, CreationSnapshot, ReceiptError, SendAdmission};
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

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

/// Dispatches `AgentsTimelineInbound` messages onto [`AgentManager`].
pub fn handle_agents_timeline_message(
    msg: AgentsTimelineInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        AgentsTimelineInbound::AgentCreateRequest(req)
        | AgentsTimelineInbound::CreateAgentRequest(req) => {
            let src_map: BTreeMap<String, Value> =
                match req.extra.get("config").and_then(Value::as_object) {
                    Some(cfg) => cfg.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                    None => req.extra.clone(),
                };
            let provider = src_map
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("mock")
                .to_owned();
            let cwd = src_map
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned();
            let workspace_id = src_map
                .get("workspaceId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = src_map
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let model = src_map
                .get("model")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mode = src_map
                .get("mode")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let thinking = src_map
                .get("thinking")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let background = src_map
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let internal = src_map
                .get("internal")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let parent_agent_id = src_map
                .get("parentAgentId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let provider_options: BTreeMap<String, Value> = src_map
                .get("providerOptions")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            let tool_policy = parse_tool_policy(src_map.get("toolPolicy"));

            let input = CreateAgentInput {
                id: src_map
                    .get("agentId")
                    .or_else(|| src_map.get("id"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                provider,
                cwd,
                workspace_id,
                title,
                model,
                mode,
                thinking,
                provider_options,
                tool_policy,
                background,
                internal,
                parent_agent_id,
            };

            let idempotency_key = src_map
                .get("idempotencyKey")
                .or_else(|| req.extra.get("idempotencyKey"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let fp_payload = json!({
                "provider": input.provider,
                "cwd": input.cwd,
                "workspaceId": input.workspace_id,
                "title": input.title,
                "model": input.model,
                "mode": input.mode,
                "thinking": input.thinking,
                "providerOptions": input.provider_options,
                "background": input.background,
                "internal": input.internal,
                "parentAgentId": input.parent_agent_id,
            });

            let agents = Arc::clone(&state.agents);
            let creation_receipts = Arc::clone(&state.creation_receipts);
            let sender = sender.clone();
            let req_id = req.request_id;
            tokio::spawn(async move {
                if let Some(ref key) = idempotency_key {
                    let candidate_id = input
                        .id
                        .clone()
                        .unwrap_or_else(|| format!("agt_{}", uuid::Uuid::new_v4().simple()));
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let admitted_identity = match creation_receipts.begin_or_lookup(
                        CreationKind::Agent,
                        key,
                        &fp_payload,
                        &candidate_id,
                        &[],
                        now_ms,
                    ) {
                        Ok(admission) => {
                            if !admission.is_new() {
                                if admission.snapshot.phase == CreationPhase::Completed
                                    && let Some(ref existing_id) = admission.snapshot.resource_id
                                    && let Ok(Some(existing)) = agents.get_agent(existing_id)
                                {
                                    send_session_json_pub(
                                        &sender,
                                        &AgentsTimelineOutbound::AgentCreateResponse {
                                            payload: json!({
                                                "requestId": req_id,
                                                "agent": existing,
                                                "replayed": true,
                                            }),
                                        },
                                    );
                                    return;
                                }
                                let code = admission
                                    .snapshot
                                    .error_code
                                    .as_deref()
                                    .unwrap_or("agent_request_in_progress");
                                let msg = admission
                                    .snapshot
                                    .error_message
                                    .as_deref()
                                    .unwrap_or("Duplicate agent creation request");
                                send_rpc_error_pub(
                                    &sender,
                                    &req_id,
                                    Some("agent.create.request"),
                                    code,
                                    msg,
                                );
                                return;
                            }
                            admission.identity
                        }
                        Err(ReceiptError::OutcomeUnknown) => {
                            send_rpc_error_pub(
                                &sender,
                                &req_id,
                                Some("agent.create.request"),
                                "agent_request_outcome_unknown",
                                "Previous agent creation outcome is unknown; verify state before retrying",
                            );
                            return;
                        }
                        Err(err) => {
                            send_rpc_error_pub(
                                &sender,
                                &req_id,
                                Some("agent.create.request"),
                                err.code(),
                                &err.to_string(),
                            );
                            return;
                        }
                    };
                    // Bind the candidate ID so retries/receipt lookup point to the exact agent.
                    let mut input_with_id = input;
                    input_with_id.id = Some(candidate_id);
                    match agents.create_agent(input_with_id).await {
                        Ok(agent) => {
                            let _ = creation_receipts.complete(
                                &admitted_identity,
                                CreationSnapshot {
                                    kind: CreationKind::Agent,
                                    phase: CreationPhase::Completed,
                                    resource_id: Some(agent.id.clone()),
                                    error_code: None,
                                    error_message: None,
                                },
                                chrono::Utc::now().timestamp_millis(),
                            );
                            send_session_json_pub(
                                &sender,
                                &AgentsTimelineOutbound::AgentCreateResponse {
                                    payload: json!({
                                        "requestId": req_id,
                                        "agent": agent,
                                    }),
                                },
                            );
                        }
                        Err(err) => {
                            let _ = creation_receipts.complete(
                                &admitted_identity,
                                CreationSnapshot {
                                    kind: CreationKind::Agent,
                                    phase: CreationPhase::Failed,
                                    resource_id: None,
                                    error_code: Some(err.code().to_owned()),
                                    error_message: Some(err.to_string()),
                                },
                                chrono::Utc::now().timestamp_millis(),
                            );
                            send_rpc_error_pub(
                                &sender,
                                &req_id,
                                Some("agent.create.request"),
                                err.code(),
                                &err.to_string(),
                            );
                        }
                    }
                    return;
                }
                match agents.create_agent(input).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentCreateResponse {
                            payload: json!({
                                "requestId": req_id,
                                "agent": agent,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req_id,
                        Some("agent.create.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::FetchAgentsRequest(req) => {
            let include_bg = req
                .extra
                .get("includeBackground")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let include_internal = req
                .extra
                .get("includeInternal")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let visibility = if include_bg {
                BackgroundVisibility::Include
            } else {
                BackgroundVisibility::Exclude
            };
            let cursor_gen = req
                .extra
                .get("sync")
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .extra
                .get("sync")
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            match state.agents.list_agents(include_bg, include_internal) {
                Ok(list) => {
                    let snap: Vec<Value> = list
                        .into_iter()
                        .filter_map(|a| {
                            let mut v = serde_json::to_value(a).ok()?;
                            if let Some(obj) = v.as_object_mut()
                                && let Some(id) = obj.get("id").cloned()
                            {
                                obj.insert("agent".to_owned(), json!({ "id": id }));
                            }
                            Some(v)
                        })
                        .collect();
                    let synced = state
                        .directory_sync
                        .synchronize_agents(&snap, cursor_gen, after_seq, visibility);
                    send_session_json_pub(
                        sender,
                        &AgentsTimelineOutbound::FetchAgentsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "entries": synced.entries,
                                "sync": synced.sync,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("fetch_agents_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::FetchAgentRequest(req) => {
            match state.agents.get_agent(&req.agent_id) {
                Ok(Some(agent)) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::FetchAgentResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "agent": agent,
                            "pendingPermissions": state.agents.pending_permissions(&req.agent_id),
                        }),
                    },
                ),
                Ok(None) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("fetch_agent_request"),
                    "agent_not_found",
                    "Agent not found",
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("fetch_agent_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::ArchiveAgentRequest(req) => {
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.archive_agent(&req.agent_id).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentArchived {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("archive_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentUnarchiveRequest(req) => {
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.unarchive_agent(&req.agent_id).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentUnarchiveResponse {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent.unarchive.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::SendAgentMessageRequest(req) => {
            let client_message_id = req
                .extra
                .get("messageId")
                .or_else(|| req.extra.get("clientMessageId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let source_agent_id = req
                .extra
                .get("sourceAgentId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let urgency = req
                .extra
                .get("activeTurnBehavior")
                .or_else(|| req.extra.get("urgency"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let author = req.extra.get("author").cloned();
            let prompt = AgentPromptInput {
                text: req.text,
                client_message_id,
                attachments: req.attachments,
                source_agent_id,
                author,
            };
            let agents = Arc::clone(&state.agents);
            let message_receipts = Arc::clone(&state.message_receipts);
            let sender = sender.clone();
            tokio::spawn(async move {
                let mut admitted_msg: Option<(String, String, String)> = None;
                if let Some(ref cid) = prompt.client_message_id
                    && !cid.trim().is_empty()
                {
                    let msg_fp = json!({
                        "agentId": req.agent_id,
                        "messageId": cid,
                        "text": prompt.text,
                        "urgency": urgency,
                    });
                    match message_receipts.begin_send(
                        &req.agent_id,
                        cid,
                        &msg_fp,
                        chrono::Utc::now().timestamp_millis(),
                    ) {
                        Ok(SendAdmission::Proceed { fingerprint }) => {
                            admitted_msg = Some((req.agent_id.clone(), cid.clone(), fingerprint));
                        }
                        Ok(SendAdmission::AlreadyDelivered) => {
                            send_session_json_pub(
                                &sender,
                                &AgentsTimelineOutbound::SendAgentMessageResponse {
                                    payload: json!({
                                        "requestId": req.request_id,
                                        "agentId": req.agent_id,
                                        "status": "replayed",
                                        "result": { "replayed": true },
                                    }),
                                },
                            );
                            return;
                        }
                        Err(err) => {
                            send_rpc_error_pub(
                                &sender,
                                &req.request_id,
                                Some("send_agent_message_request"),
                                err.code(),
                                &err.to_string(),
                            );
                            return;
                        }
                    }
                }
                match agents
                    .send_message(&req.agent_id, prompt, urgency.as_deref())
                    .await
                {
                    Ok(outcome) => {
                        if let Some((aid, cid, fp)) = admitted_msg {
                            let _ = message_receipts.complete(
                                &aid,
                                &cid,
                                &fp,
                                chrono::Utc::now().timestamp_millis(),
                            );
                        }
                        let (status, extra) = match outcome {
                            SendMessageOutcome::OutOfBand(oob) => {
                                ("out_of_band", json!({ "outOfBand": oob }))
                            }
                            SendMessageOutcome::Started { turn_id } => {
                                ("started", json!({ "turnId": turn_id }))
                            }
                            SendMessageOutcome::Steered(res) => {
                                ("steered", json!({ "steer": res }))
                            }
                            SendMessageOutcome::Queued { item } => {
                                ("queued", json!({ "queueItem": item }))
                            }
                        };
                        send_session_json_pub(
                            &sender,
                            &AgentsTimelineOutbound::SendAgentMessageResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "agentId": req.agent_id,
                                    "status": status,
                                    "result": extra,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        if let Some((aid, cid, _)) = admitted_msg {
                            let _ = message_receipts.abort_before_dispatch(&aid, &cid);
                        }
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("send_agent_message_request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            });
        }
        AgentsTimelineInbound::CancelAgentRequest(req) => {
            let req_id = req.request_id.unwrap_or_default();
            let agent_id = req.agent_id.trim().to_owned();
            if agent_id.is_empty() {
                send_rpc_error_pub(
                    sender,
                    &req_id,
                    Some("cancel_agent_request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            }
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.interrupt_agent(&agent_id).await {
                    Ok(outcome) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::CancelAgentResponse {
                            payload: json!({
                                "requestId": req_id,
                                "agentId": outcome.agent_id,
                                "queueHeld": outcome.queue_held,
                                "retractedSteerTexts": outcome.retracted_steer_texts,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req_id,
                        Some("cancel_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentPermissionResponse(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent_permission_response"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let resp = parse_permission_response_payload(&req.extra);
            if resp.permission_id.trim().is_empty() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent_permission_response"),
                    "invalid_message",
                    "permissionId is required",
                );
                return;
            }
            let permission_id = resp.permission_id.clone();
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.respond_permission(&agent_id, resp).await {
                    Ok(()) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentPermissionResolved {
                            payload: json!({
                                "requestId": req.request_id,
                                "agentId": agent_id,
                                "permissionId": permission_id,
                                "resolved": true,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent_permission_response"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::FetchAgentTimelineRequest(req) => {
            let direction = match req.direction.as_deref() {
                Some("before") => TimelineFetchDirection::Before,
                Some("after") => TimelineFetchDirection::After,
                _ => TimelineFetchDirection::Tail,
            };
            let cursor = req.cursor.as_ref().and_then(|c| {
                let epoch = c.get("epoch")?.as_str()?.to_owned();
                let seq = c.get("seq")?.as_u64()?;
                let retirement_count = c.get("retirementCount").and_then(Value::as_u64);
                Some(TimelineCursor {
                    epoch,
                    seq,
                    retirement_count,
                })
            });
            let whole_turns = req
                .extra
                .get("wholeTurns")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let supports_rewind_operations = req
                .extra
                .get("supportsRewindOperations")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let opts = TimelineFetchOptions {
                direction,
                cursor,
                limit: req.limit.map(|n| n as usize),
                whole_turns,
                supports_rewind_operations,
            };
            match state.agents.fetch_timeline(&req.agent_id, &opts) {
                Ok(page) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "fetch_agent_timeline_response",
                        "payload": {
                            "requestId": req.request_id,
                            "agentId": req.agent_id,
                            "agent": state.agents.get_agent(&req.agent_id).ok().flatten(),
                            "direction": req.direction.unwrap_or_else(|| "tail".to_owned()),
                            "projection": "projected",
                            "epoch": page.epoch,
                            "reset": page.reset,
                            "staleCursor": page.stale_cursor,
                            "gap": page.gap,
                            "window": page.window,
                            "startCursor": page.start_seq.map(|seq| json!({ "epoch": page.epoch, "seq": seq, "retirementCount": page.retirement_count })),
                            "endCursor": page.end_seq.map(|seq| json!({ "epoch": page.epoch, "seq": seq, "retirementCount": page.retirement_count })),
                            "hasOlder": page.has_older,
                            "hasNewer": page.has_newer,
                            "entries": page.rows,
                            "retirements": page.retirements,
                            "activeSegmentStartSeq": page.active_segment_start_seq,
                            "error": Value::Null,
                        }
                    }),
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("fetch_agent_timeline_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentTimelineAppendRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.timeline.append.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let item = req.extra.get("item").cloned().unwrap_or(Value::Null);
            let turn_id = req
                .extra
                .get("turnId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let client_message_id = req
                .extra
                .get("clientMessageId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let res = state.agents.timeline().append(
                &TimelineScope::root(&agent_id),
                TimelineAppendInput {
                    provider: "client".to_owned(),
                    item,
                    turn_id,
                    turn_trigger: false,
                    identity: None,
                    client_message_id,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                },
            );
            match res {
                Ok(row) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::AgentTimelineAppendResponse {
                        payload: json!({ "requestId": req.request_id, "row": row }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.timeline.append.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::SetAgentTimelineSubscriptionRequest(req) => {
            if ownership == SubscriptionOwnership::Modern && client_subscription_id.is_some() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.timeline.set_subscription.request"),
                    "invalid_subscription_id",
                    "Subscription IDs are assigned by the host in Modern mode",
                );
                return;
            }
            let Ok(ctx) =
                state
                    .delivery
                    .request_context(source_id, Some(req.request_id.clone()), None)
            else {
                return;
            };
            let requested = if ownership == SubscriptionOwnership::Legacy {
                client_subscription_id.as_deref()
            } else {
                None
            };
            match state.delivery.begin_subscription(
                &ctx,
                "agent-timeline",
                requested,
                Some("agent-timeline"),
                Arc::new(|| true),
                Arc::new(|| {}),
            ) {
                Ok(sub) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::SetAgentTimelineSubscriptionResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "subscriptionId": sub.response_id(),
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.timeline.set_subscription.request"),
                    "invalid_subscription_id",
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentRewindRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.rewind.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let retire_from_seq = req
                .extra
                .get("retireFromSeq")
                .or_else(|| req.extra.get("targetSeq"))
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let scope = match req.extra.get("scope").and_then(Value::as_str) {
                Some("files") => RewindScope::Files,
                Some("both") => RewindScope::Both,
                _ => RewindScope::Conversation,
            };
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.rewind_agent(&agent_id, retire_from_seq, scope).await {
                    Ok((provider_res, retirement)) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentRewindResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "agentId": agent_id,
                                "result": provider_res,
                                "retirement": retirement,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent.rewind.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentForkContextRequest(req) => {
            let Some(source_agent_id) = req
                .extra
                .get("sourceAgentId")
                .or_else(|| req.extra.get("agentId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.fork_context.request"),
                    "invalid_message",
                    "sourceAgentId is required",
                );
                return;
            };
            let boundary_seq = req
                .extra
                .get("boundarySeq")
                .or_else(|| req.extra.get("cursor").and_then(|c| c.get("seq")))
                .and_then(Value::as_u64);
            let boundary_epoch = req
                .extra
                .get("boundaryEpoch")
                .or_else(|| req.extra.get("cursor").and_then(|c| c.get("epoch")))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let boundary_message_id = req
                .extra
                .get("boundaryMessageId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let background = req
                .extra
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents
                    .fork_agent(ForkAgentInput {
                        source_agent_id,
                        boundary_seq,
                        boundary_epoch,
                        boundary_message_id,
                        title,
                        background,
                    })
                    .await
                {
                    Ok(forked) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentForkContextResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "agent": forked,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent.fork_context.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::ProviderSubagentListRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider_subagents.list.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            match state.agents.list_subagents(agent_id) {
                Ok(subagents) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::ProviderSubagentListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "agentId": agent_id,
                            "subagents": subagents,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider_subagents.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::ProviderSubagentTimelineRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider_subagents.timeline.get.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let subagent_id = req
                .extra
                .get("subagentId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let opts = TimelineFetchOptions::default();
            match state
                .agents
                .fetch_subagent_timeline(agent_id, subagent_id, &opts)
            {
                Ok(page) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::ProviderSubagentTimelineResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "agentId": agent_id,
                            "subagentId": subagent_id,
                            "page": page,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider_subagents.timeline.get.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentQueueWithdrawRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.queue.withdraw.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let item_id = req
                .extra
                .get("itemId")
                .or_else(|| req.extra.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.agents.withdraw_queue_item(agent_id, item_id) {
                Ok(removed) => send_session_json_pub(
                    sender,
                    &AgentsTimelineOutbound::AgentQueueWithdrawResponse {
                        payload: json!({ "requestId": req.request_id, "removed": removed }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.queue.withdraw.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentQueuePromoteRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.queue.promote.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let item_id = req
                .extra
                .get("itemId")
                .or_else(|| req.extra.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.agents.promote_queue_item(agent_id, item_id) {
                Ok(item) => {
                    send_session_json_pub(
                        sender,
                        &AgentsTimelineOutbound::AgentQueuePromoteResponse {
                            payload: json!({ "requestId": req.request_id, "item": item }),
                        },
                    );
                    let agents = Arc::clone(&state.agents);
                    let aid = agent_id.to_owned();
                    tokio::spawn(async move {
                        let _ = agents.drain_next_if_idle(&aid).await;
                    });
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.queue.promote.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::SetAgentModelRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("set_agent_model_request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let model = req
                .extra
                .get("modelId")
                .or_else(|| req.extra.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let expected_provider = req
                .extra
                .get("expectedProvider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents
                    .set_model_checked(&agent_id, model, expected_provider.as_deref())
                    .await
                {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::SetAgentModelResponse {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("set_agent_model_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::SetAgentModeRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("set_agent_mode_request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let Some(mode) = req
                .extra
                .get("modeId")
                .or_else(|| req.extra.get("mode"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("set_agent_mode_request"),
                    "invalid_message",
                    "modeId is required",
                );
                return;
            };
            let expected_provider = req
                .extra
                .get("expectedProvider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents
                    .set_mode_checked(&agent_id, mode, expected_provider.as_deref())
                    .await
                {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::SetAgentModeResponse {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("set_agent_mode_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::SetAgentThinkingRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("set_agent_thinking_request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let thinking = req
                .extra
                .get("thinkingOptionId")
                .or_else(|| req.extra.get("thinking"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let expected_provider = req
                .extra
                .get("expectedProvider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents
                    .set_thinking_checked(&agent_id, thinking, expected_provider.as_deref())
                    .await
                {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::SetAgentThinkingResponse {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("set_agent_thinking_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentConfigApplyRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.config.apply.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let expected_provider = req
                .extra
                .get("expectedProvider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let cfg_obj = req.extra.get("config").and_then(Value::as_object);
            let model_val = cfg_obj
                .and_then(|c| c.get("modelId").or_else(|| c.get("model")))
                .or_else(|| req.extra.get("modelId").or_else(|| req.extra.get("model")));
            let model = match model_val {
                Some(Value::Null) => Some(None),
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    Some((!trimmed.is_empty()).then(|| trimmed.to_owned()))
                }
                _ => None,
            };
            let mode_val = cfg_obj
                .and_then(|c| c.get("modeId").or_else(|| c.get("mode")))
                .or_else(|| req.extra.get("modeId").or_else(|| req.extra.get("mode")));
            let mode = match mode_val {
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some("agent.config.apply.request"),
                            "invalid_message",
                            "modeId cannot be empty",
                        );
                        return;
                    }
                    Some(trimmed.to_owned())
                }
                Some(Value::Null) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some("agent.config.apply.request"),
                        "invalid_message",
                        "modeId cannot be null",
                    );
                    return;
                }
                _ => None,
            };
            let thinking_val = cfg_obj
                .and_then(|c| c.get("thinkingOptionId").or_else(|| c.get("thinking")))
                .or_else(|| {
                    req.extra
                        .get("thinkingOptionId")
                        .or_else(|| req.extra.get("thinking"))
                });
            let thinking = match thinking_val {
                Some(Value::Null) => Some(None),
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    Some((!trimmed.is_empty()).then(|| trimmed.to_owned()))
                }
                _ => None,
            };
            let options: Option<BTreeMap<String, Value>> = cfg_obj
                .and_then(|c| c.get("options").or_else(|| c.get("providerOptions")))
                .or_else(|| req.extra.get("providerOptions"))
                .or_else(|| req.extra.get("options"))
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            let patch = AgentConfigPatch {
                model,
                mode,
                thinking,
                options,
                expected_provider,
            };
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.apply_agent_config(&agent_id, patch).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentConfigApplyResponse {
                            payload: json!({ "requestId": req.request_id, "agent": agent }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent.config.apply.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::DeleteAgentRequest(req) => {
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.delete_agent(&req.agent_id).await {
                    Ok(deleted) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentDeleted {
                            payload: json!({
                                "requestId": req.request_id,
                                "agentId": req.agent_id,
                                "deleted": deleted,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("delete_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::ImportAgentRequest(req) => {
            let provider = req
                .extra
                .get("providerId")
                .or_else(|| req.extra.get("provider"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let session_id = req
                .extra
                .get("providerHandleId")
                .or_else(|| req.extra.get("sessionId"))
                .or_else(|| req.extra.get("providerSessionId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let cwd = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned();
            let workspace_id = req
                .extra
                .get("workspaceId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let model = req
                .extra
                .get("model")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mode = req
                .extra
                .get("mode")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let thinking = req
                .extra
                .get("thinkingOptionId")
                .or_else(|| req.extra.get("thinking"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let labels = parse_string_map(req.extra.get("labels")).unwrap_or_default();
            let id = req
                .extra
                .get("agentId")
                .or_else(|| req.extra.get("id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            let req_id = req.request_id;
            tokio::spawn(async move {
                match agents
                    .import_agent(ImportAgentInput {
                        id,
                        provider,
                        session_id,
                        cwd,
                        workspace_id,
                        title,
                        model,
                        mode,
                        thinking,
                        labels,
                    })
                    .await
                {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentCreateResponse {
                            payload: json!({
                                "requestId": req_id,
                                "agent": agent,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req_id,
                        Some("import_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::RefreshAgentRequest(req) => {
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.refresh_agent(&req.agent_id).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::UpdateAgentResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "agent": agent,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("refresh_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::UpdateAgentRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .or_else(|| req.extra.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("update_agent_request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let title = req
                .extra
                .get("title")
                .or_else(|| req.extra.get("name"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let labels = parse_string_map(req.extra.get("labels"));
            let thinking = req
                .extra
                .get("thinkingOptionId")
                .or_else(|| req.extra.get("thinking"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                let res = if title.is_some() || labels.is_some() {
                    agents.update_agent_metadata(&agent_id, title, labels).await
                } else {
                    match agents.get_agent(&agent_id) {
                        Ok(Some(a)) => Ok(a),
                        Ok(None) => Err(crate::agent_manager::AgentManagerError::NotFound(
                            agent_id.clone(),
                        )),
                        Err(e) => Err(e),
                    }
                };
                match res {
                    Ok(mut agent) => {
                        if let Some(t) = thinking {
                            match agents.set_thinking(&agent_id, Some(t)).await {
                                Ok(updated) => agent = updated,
                                Err(err) => {
                                    send_rpc_error_pub(
                                        &sender,
                                        &req.request_id,
                                        Some("update_agent_request"),
                                        err.code(),
                                        &err.to_string(),
                                    );
                                    return;
                                }
                            }
                        }
                        send_session_json_pub(
                            &sender,
                            &AgentsTimelineOutbound::UpdateAgentResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "agent": agent,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("update_agent_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentMetadataUpdateRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .or_else(|| req.extra.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.metadata.update.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let title = req
                .extra
                .get("title")
                .or_else(|| req.extra.get("name"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let labels = parse_string_map(req.extra.get("labels"));
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                match agents.update_agent_metadata(&agent_id, title, labels).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentMetadataUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "agent": agent,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("agent.metadata.update.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        AgentsTimelineInbound::AgentDetachRequest(req) => {
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            tokio::spawn(async move {
                let _ = agents.close_agent(&req.agent_id).await;
                send_session_json_pub(
                    &sender,
                    &AgentsTimelineOutbound::AgentDetachResponse {
                        payload: json!({ "requestId": req.request_id, "agentId": req.agent_id }),
                    },
                );
            });
        }
        AgentsTimelineInbound::FetchRecentProviderSessionsRequest(req) => {
            let mut requested_providers: Vec<String> = req
                .extra
                .get("providers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| normalize_provider_id(s).to_owned())
                        .collect()
                })
                .unwrap_or_default();
            if requested_providers.is_empty()
                && let Some(single) = req
                    .extra
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                requested_providers.push(normalize_provider_id(single).to_owned());
            }
            let cwd_filter = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != ".")
                .map(ToOwned::to_owned);
            let query = req
                .extra
                .get("query")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            let limit = req
                .extra
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 200) as usize;
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            let req_id = req.request_id;
            tokio::spawn(async move {
                let imported_handles = agents.imported_provider_handles().unwrap_or_default();
                let snapshots = agents.snapshots();

                let mut target_clients = Vec::new();
                let mut provider_errors: Vec<Value> = Vec::new();
                if requested_providers.is_empty() {
                    for p in snapshots.all_providers() {
                        if snapshots.effective_enabled(p.as_ref()) {
                            target_clients.push(p);
                        }
                    }
                } else {
                    for pid in &requested_providers {
                        if let Some(p) = snapshots.get_provider(pid) {
                            target_clients.push(p);
                        } else {
                            provider_errors.push(json!({
                                "provider": pid,
                                "message": format!("Unknown or unavailable provider: {pid}"),
                            }));
                        }
                    }
                }

                let scan_limit = if query.is_some() {
                    500usize
                } else {
                    limit
                        .saturating_add(imported_handles.len())
                        .clamp(limit, 500)
                };

                let mut futs = Vec::with_capacity(target_clients.len());
                for client in target_clients {
                    let cwd_arg = cwd_filter.clone();
                    let query_arg = query.clone();
                    futs.push(async move {
                        let pid = client.provider_id().to_owned();
                        let label = client.label().to_owned();
                        let res = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            client.list_importable_sessions(
                                cwd_arg.as_deref(),
                                query_arg.as_deref(),
                                scan_limit,
                            ),
                        )
                        .await;
                        (pid, label, res)
                    });
                }

                let results = futures_util::future::join_all(futs).await;
                let mut filtered_already_imported_count = 0usize;
                let mut seen = std::collections::HashSet::new();
                let mut collected: Vec<(String, Value)> = Vec::new();

                for (pid, label, res) in results {
                    match res {
                        Ok(Ok(items)) => {
                            let canon_pid = normalize_provider_id(&pid).to_owned();
                            for item in items {
                                if let Some(ref target_cwd) = cwd_filter
                                    && !item.cwd.is_empty()
                                    && item.cwd.trim_end_matches('/')
                                        != target_cwd.trim_end_matches('/')
                                {
                                    continue;
                                }
                                if imported_handles
                                    .contains(&(canon_pid.clone(), item.provider_handle_id.clone()))
                                {
                                    filtered_already_imported_count += 1;
                                    continue;
                                }
                                let dedupe_key = (pid.clone(), item.provider_handle_id.clone());
                                if !seen.insert(dedupe_key) {
                                    continue;
                                }
                                let title = item
                                    .title
                                    .clone()
                                    .or_else(|| item.first_prompt_preview.clone())
                                    .unwrap_or_else(|| item.provider_handle_id.clone());
                                let activity = item.last_activity_at.clone();
                                collected.push((
                                    activity.clone(),
                                    json!({
                                        "providerId": pid,
                                        "provider": pid,
                                        "providerHandleId": item.provider_handle_id,
                                        "sessionId": item.provider_handle_id,
                                        "providerLabel": label,
                                        "title": title,
                                        "firstPromptPreview": item.first_prompt_preview,
                                        "lastPromptPreview": item.last_prompt_preview,
                                        "cwd": item.cwd,
                                        "workspaceId": Value::Null,
                                        "lastActivityAt": activity,
                                        "updatedAt": activity,
                                    }),
                                ));
                            }
                        }
                        Ok(Err(err)) => {
                            provider_errors.push(json!({
                                "provider": pid,
                                "message": err.to_string(),
                            }));
                        }
                        Err(_) => {
                            provider_errors.push(json!({
                                "provider": pid,
                                "message": format!("Timed out listing sessions for {pid}"),
                            }));
                        }
                    }
                }

                collected.sort_by(|a, b| b.0.cmp(&a.0));
                let entries: Vec<Value> = collected
                    .into_iter()
                    .take(limit)
                    .map(|(_, val)| val)
                    .collect();

                send_session_json_pub(
                    &sender,
                    &AgentsTimelineOutbound::FetchRecentProviderSessionsResponse {
                        payload: json!({
                            "requestId": req_id,
                            "entries": entries,
                            "sessions": entries,
                            "filteredAlreadyImportedCount": filtered_already_imported_count,
                            "providerErrors": provider_errors,
                        }),
                    },
                );
            });
        }
        AgentsTimelineInbound::AgentSkillsGetStatusRequest(req) => {
            let snap = crate::agent_skills::get_status(&state.daemon_config, &state.lyrel_home);
            let mut payload = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("requestId".to_owned(), json!(req.request_id));
            }
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentSkillsGetStatusResponse { payload },
            );
        }
        AgentsTimelineInbound::AgentSkillsReconcileRequest(req) => {
            let snap = crate::agent_skills::reconcile(&state.daemon_config, &state.lyrel_home);
            let mut payload = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("requestId".to_owned(), json!(req.request_id));
            }
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentSkillsReconcileResponse { payload },
            );
        }
        AgentsTimelineInbound::AgentSkillsUninstallRequest(req) => {
            match crate::agent_skills::uninstall(&state.daemon_config, &state.lyrel_home) {
                Ok(snap) => {
                    let mut payload = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("requestId".to_owned(), json!(req.request_id));
                    }
                    send_session_json_pub(
                        sender,
                        &AgentsTimelineOutbound::AgentSkillsUninstallResponse { payload },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.skills.uninstall.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentSkillsSaveSelectionRequest(req) => {
            let selection = crate::agent_skills::coerce_skill_selection(req.extra.get("selection"));
            let confirmed_removals =
                crate::agent_skills::coerce_skill_names(req.extra.get("confirmedRemovals"));
            match crate::agent_skills::save_selection(
                &state.daemon_config,
                &state.lyrel_home,
                selection,
                &confirmed_removals,
            ) {
                Ok(result) => {
                    let mut payload = serde_json::to_value(result).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("requestId".to_owned(), json!(req.request_id));
                    }
                    send_session_json_pub(
                        sender,
                        &AgentsTimelineOutbound::AgentSkillsSaveSelectionResponse { payload },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.skills.save_selection.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentSkillsImportLegacySelectionRequest(req) => {
            let selection = crate::agent_skills::coerce_skill_selection(req.extra.get("selection"));
            match crate::agent_skills::import_legacy_selection_if_unset(
                &state.daemon_config,
                selection,
            ) {
                Ok((imported, selection)) => {
                    send_session_json_pub(
                        sender,
                        &AgentsTimelineOutbound::AgentSkillsImportLegacySelectionResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "imported": imported,
                                "selection": selection,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.skills.import_legacy_selection.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        AgentsTimelineInbound::AgentProviderSwitchRequest(req) => {
            let Some(agent_id) = req
                .extra
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider.switch.request"),
                    "invalid_message",
                    "agentId is required",
                );
                return;
            };
            let Some(raw_provider) = req
                .extra
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider.switch.request"),
                    "invalid_message",
                    "provider is required",
                );
                return;
            };
            let active_turn_behavior = req
                .extra
                .get("activeTurnBehavior")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(ref behavior) = active_turn_behavior
                && !matches!(behavior.as_str(), "reject" | "interrupt" | "queue")
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider.switch.request"),
                    "invalid_message",
                    "activeTurnBehavior must be 'reject', 'interrupt', or 'queue'",
                );
                return;
            }
            let prompt_text = req
                .extra
                .get("text")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if active_turn_behavior.as_deref() == Some("queue") && prompt_text.is_none() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("agent.provider.switch.request"),
                    "invalid_message",
                    "A provider switch without a prompt cannot be queued.",
                );
                return;
            }
            let to_provider = if state
                .agents
                .snapshots()
                .get_provider(raw_provider)
                .is_some()
            {
                state
                    .agents
                    .snapshots()
                    .get_provider(raw_provider)
                    .map(|p| p.provider_id().to_owned())
                    .unwrap_or_else(|| normalize_provider_id(raw_provider).to_owned())
            } else {
                normalize_provider_id(raw_provider).to_owned()
            };
            let input = SwitchAgentProviderInput {
                to_provider,
                model: req
                    .extra
                    .get("model")
                    .or_else(|| req.extra.get("modelId"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                mode_id: req
                    .extra
                    .get("modeId")
                    .or_else(|| req.extra.get("mode"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                thinking_option_id: req
                    .extra
                    .get("thinkingOptionId")
                    .or_else(|| req.extra.get("thinking"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                provider_options: req
                    .extra
                    .get("providerOptions")
                    .or_else(|| req.extra.get("options"))
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                interrupt_running: active_turn_behavior.as_deref() == Some("interrupt"),
                clear_pending_permissions: req
                    .extra
                    .get("clearPendingPermissions")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let prompt_input = prompt_text.map(|text| AgentPromptInput {
                text,
                client_message_id: req
                    .extra
                    .get("messageId")
                    .or_else(|| req.extra.get("clientMessageId"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                attachments: req
                    .extra
                    .get("attachments")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                source_agent_id: req
                    .extra
                    .get("sourceAgentId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                author: req.extra.get("author").cloned(),
            });
            let agents = Arc::clone(&state.agents);
            let sender = sender.clone();
            let req_id = req.request_id;
            tokio::spawn(async move {
                if let Some(prompt) = prompt_input {
                    match agents
                        .switch_provider_and_send(
                            &agent_id,
                            input,
                            prompt,
                            active_turn_behavior.as_deref(),
                        )
                        .await
                    {
                        Ok(SwitchProviderAndSendOutcome::Started { agent, turn_id }) => {
                            send_session_json_pub(
                                &sender,
                                &AgentsTimelineOutbound::AgentProviderSwitchResponse {
                                    payload: json!({
                                        "requestId": req_id,
                                        "agentId": agent_id,
                                        "accepted": true,
                                        "turnId": turn_id,
                                        "agent": agent,
                                        "error": Value::Null,
                                    }),
                                },
                            )
                        }
                        Ok(SwitchProviderAndSendOutcome::Queued { agent, item }) => {
                            send_session_json_pub(
                                &sender,
                                &AgentsTimelineOutbound::AgentProviderSwitchResponse {
                                    payload: json!({
                                        "requestId": req_id,
                                        "agentId": agent_id,
                                        "accepted": true,
                                        "deliveryStatus": "queued",
                                        "messageId": item.id,
                                        "agent": agent,
                                        "error": Value::Null,
                                    }),
                                },
                            )
                        }
                        Err(err) => send_rpc_error_pub(
                            &sender,
                            &req_id,
                            Some("agent.provider.switch.request"),
                            err.code(),
                            &err.to_string(),
                        ),
                    }
                    return;
                }

                match agents.switch_agent_provider(&agent_id, input).await {
                    Ok(agent) => send_session_json_pub(
                        &sender,
                        &AgentsTimelineOutbound::AgentProviderSwitchResponse {
                            payload: json!({
                                "requestId": req_id,
                                "agentId": agent_id,
                                "accepted": true,
                                "agent": agent,
                                "error": Value::Null,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req_id,
                        Some("agent.provider.switch.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        other => {
            send_rpc_error_pub(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Agent/timeline operation not implemented in Slice 1",
            );
        }
    }
}

/// Checks and dispatches `lyrel.provider.*` provider management & preference extension tags:
/// - `lyrel.provider.set_enabled.request` / `response`
/// - `lyrel.provider.preferences_get.request` / `response`
/// - `lyrel.provider.preferences_set.request` / `response`
/// - `lyrel.provider.order_set.request` / `response`
pub fn try_handle_lyrel_provider_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.provider.") {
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
    let authz_svc = AuthorizationService::new();
    if authz_svc.required_lyrel_provider_extension(tag).is_none() {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_method",
            &format!("Unknown provider extension tag '{tag}'"),
        );
        return true;
    }
    if let Err(err) = authz_svc.check_lyrel_provider_extension(authz, tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), err.code, &err.to_string());
        return true;
    }

    match tag {
        "lyrel.provider.preferences_get.request" => {
            let prefs = state.daemon_config.provider_preferences();
            send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.provider.preferences_get.response",
                    "payload": {
                        "requestId": request_id,
                        "preferences": prefs,
                    }
                }),
            );
        }
        "lyrel.provider.preferences_set.request" => {
            let snapshots = Arc::clone(state.agents.snapshots());
            if let Some(raw_provider) = raw_json
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let pref_val = raw_json
                    .get("preferences")
                    .or_else(|| raw_json.get("entry"))
                    .unwrap_or(raw_json);
                let Ok(entry) = serde_json::from_value::<ProviderPreferenceEntry>(pref_val.clone())
                else {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        "Invalid provider preference entry payload",
                    );
                    return true;
                };
                let canonical = snapshots
                    .get_provider(raw_provider)
                    .map(|p| p.provider_id().to_owned())
                    .unwrap_or_else(|| normalize_provider_id(raw_provider).to_owned());
                match state
                    .daemon_config
                    .set_provider_preference(&canonical, entry.clone())
                {
                    Ok(prefs) => {
                        if let Some(enabled) = entry.enabled
                            && let Some(p) = snapshots.get_provider(&canonical)
                        {
                            let _ = p.set_enabled(enabled);
                        }
                        snapshots.set_preferences(prefs.clone());
                        snapshots.invalidate_provider(&canonical);
                        send_session_json_pub(
                            sender,
                            &json!({
                                "type": "lyrel.provider.preferences_set.response",
                                "payload": {
                                    "requestId": request_id,
                                    "provider": canonical,
                                    "preferences": prefs,
                                }
                            }),
                        );
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &request_id,
                            Some(tag),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
                return true;
            }

            let prefs_val = raw_json.get("preferences").unwrap_or(raw_json);
            let Ok(prefs_input) = serde_json::from_value::<ProviderPreferences>(prefs_val.clone())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "Invalid provider preferences payload",
                );
                return true;
            };
            let affected: Vec<String> = prefs_input.overrides.keys().cloned().collect();
            match state.daemon_config.set_provider_preferences(prefs_input) {
                Ok(prefs) => {
                    for (pid, entry) in &prefs.overrides {
                        if let Some(enabled) = entry.enabled
                            && let Some(p) = snapshots.get_provider(pid)
                        {
                            let _ = p.set_enabled(enabled);
                        }
                    }
                    snapshots.set_preferences(prefs.clone());
                    for pid in affected {
                        snapshots.invalidate_provider(&pid);
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider.preferences_set.response",
                            "payload": {
                                "requestId": request_id,
                                "preferences": prefs,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        "lyrel.provider.order_set.request" => {
            let Some(arr) = raw_json.get("order").and_then(Value::as_array) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "order string array is required",
                );
                return true;
            };
            let mut order = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        "order entries must be non-empty provider IDs",
                    );
                    return true;
                };
                order.push(id.to_owned());
            }
            match state.daemon_config.set_provider_order(order) {
                Ok(prefs) => {
                    state.agents.snapshots().set_preferences(prefs.clone());
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider.order_set.response",
                            "payload": {
                                "requestId": request_id,
                                "order": prefs.order,
                                "preferences": prefs,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        "lyrel.provider.set_enabled.request" => {
            let Some(provider_id) = raw_json
                .get("provider")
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
                    "provider is required",
                );
                return true;
            };
            let Some(enabled) = raw_json.get("enabled").and_then(Value::as_bool) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "enabled boolean is required",
                );
                return true;
            };
            let snapshots = Arc::clone(state.agents.snapshots());
            let Some(provider) = snapshots.get_provider(&provider_id) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "provider_not_found",
                    &format!("Provider '{provider_id}' not found"),
                );
                return true;
            };
            let canonical_id = provider.provider_id().to_owned();
            if let Err(err) = state
                .daemon_config
                .set_provider_enabled(&canonical_id, enabled)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "config_write_failed",
                    &err.to_string(),
                );
                return true;
            }
            let _ = provider.set_enabled(enabled);
            let requires_opt_in = provider.requires_opt_in();
            snapshots.set_preferences(state.daemon_config.provider_preferences());
            snapshots.invalidate_provider(&canonical_id);
            let sender = sender.clone();
            tokio::spawn(async move {
                let installed = provider.is_binary_installed().await;
                let available = enabled && provider.is_available().await;
                send_session_json_pub(
                    &sender,
                    &json!({
                        "type": "lyrel.provider.set_enabled.response",
                        "payload": {
                            "requestId": request_id,
                            "provider": canonical_id,
                            "enabled": enabled,
                            "installed": installed,
                            "available": available,
                            "requiresOptIn": requires_opt_in,
                        }
                    }),
                );
            });
        }
        _ => {}
    }
    true
}

/// Checks and dispatches `lyrel.provider_instance.*` CRUD extension tags.
/// Returns `true` if the tag belonged to `lyrel.provider_instance.*` and was handled.
pub fn try_handle_lyrel_provider_instance_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.provider_instance.") {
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

    let is_read = matches!(
        tag,
        "lyrel.provider_instance.list.request" | "lyrel.provider_instance.get.request"
    );
    let allowed = if is_read {
        authz.allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
    } else {
        authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
    };
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "Missing required permission for provider instance operation",
        );
        return true;
    }

    match tag {
        "lyrel.provider_instance.list.request" => match state.provider_instances.list() {
            Ok(instances) => send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.provider_instance.list.response",
                    "payload": { "requestId": request_id, "instances": instances }
                }),
            ),
            Err(err) => {
                send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
            }
        },
        "lyrel.provider_instance.get.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.provider_instances.get(instance_id) {
                Ok(Some(instance)) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.provider_instance.get.response",
                        "payload": { "requestId": request_id, "instance": instance }
                    }),
                ),
                Ok(None) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "provider_instance_not_found",
                    &format!("Provider instance '{instance_id}' not found"),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.create.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let extends = raw_json
                .get("extends")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let display_name = raw_json
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(&instance_id)
                .to_owned();
            let config: BTreeMap<String, Value> = raw_json
                .get("config")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            let credentials_dir = raw_json
                .get("credentialsDir")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let isolate_credentials = raw_json
                .get("isolateCredentials")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let parent = if extends.trim() == "acp" {
                None
            } else {
                state.agents.snapshots().get_provider(&extends)
            };
            match state.provider_instances.create(
                CreateProviderInstanceInput {
                    instance_id,
                    extends,
                    display_name,
                    config,
                    credentials_dir,
                    isolate_credentials,
                },
                parent.as_ref(),
            ) {
                Ok(instance) => {
                    if instance.extends == "acp" {
                        match custom_acp_config_from_record(&instance).map_err(|e| e.to_string()) {
                            Ok(cfg) => match build_custom_acp_provider(
                                cfg,
                                Some(Arc::clone(&state.managed_processes)),
                            ) {
                                Ok(custom) => {
                                    state.agents.snapshots().upsert_provider(custom);
                                }
                                Err(err) => {
                                    let _ = state.provider_instances.delete(&instance.instance_id);
                                    send_rpc_error_pub(
                                        sender,
                                        &request_id,
                                        Some(tag),
                                        err.code(),
                                        &err.to_string(),
                                    );
                                    return true;
                                }
                            },
                            Err(err_msg) => {
                                let _ = state.provider_instances.delete(&instance.instance_id);
                                send_rpc_error_pub(
                                    sender,
                                    &request_id,
                                    Some(tag),
                                    "invalid_custom_provider_config",
                                    &err_msg,
                                );
                                return true;
                            }
                        }
                    } else if let Some(p) = parent {
                        state.agents.snapshots().upsert_provider(Arc::new(
                            ProviderInstanceAdapter::new(instance.clone(), p),
                        ));
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.create.response",
                            "payload": { "requestId": request_id, "instance": instance }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.update.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let display_name = raw_json
                .get("displayName")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let config: Option<BTreeMap<String, Value>> = raw_json
                .get("config")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            let credentials_dir = raw_json
                .get("credentialsDir")
                .map(|v| v.as_str().map(ToOwned::to_owned));
            let isolate_credentials = raw_json.get("isolateCredentials").and_then(Value::as_bool);
            match state.provider_instances.update(
                instance_id,
                UpdateProviderInstanceInput {
                    display_name,
                    config,
                    credentials_dir,
                    isolate_credentials,
                },
            ) {
                Ok(instance) => {
                    if instance.extends == "acp" {
                        if let Ok(cfg) = custom_acp_config_from_record(&instance)
                            && let Ok(custom) = build_custom_acp_provider(
                                cfg,
                                Some(Arc::clone(&state.managed_processes)),
                            )
                        {
                            state.agents.snapshots().upsert_provider(custom);
                        }
                    } else if let Some(p) = state.agents.snapshots().get_provider(&instance.extends)
                    {
                        state.agents.snapshots().upsert_provider(Arc::new(
                            ProviderInstanceAdapter::new(instance.clone(), p),
                        ));
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.update.response",
                            "payload": { "requestId": request_id, "instance": instance }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.delete.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.provider_instances.delete(instance_id) {
                Ok(deleted) => {
                    if deleted {
                        state.agents.snapshots().remove_provider(instance_id);
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.delete.response",
                            "payload": { "requestId": request_id, "deleted": deleted }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "not_implemented",
            "Unknown provider instance extension tag",
        ),
    }
    true
}

/// Dispatches `ProvidersUsageInbound` messages onto [`ProviderSnapshotManager`],
/// [`ProviderInstallationService`], and [`ProviderInstanceStore`].
pub fn handle_providers_usage_message(
    msg: ProvidersUsageInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        ProvidersUsageInbound::ListAvailableProvidersRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let providers = snapshots.all_providers();
            let instances_by_id: BTreeMap<String, _> = state
                .provider_instances
                .list()
                .unwrap_or_default()
                .into_iter()
                .map(|i| (i.instance_id.clone(), i))
                .collect();
            let daemon_config = Arc::clone(&state.daemon_config);
            let prefs = daemon_config.provider_preferences();
            snapshots.set_preferences(prefs.clone());
            let sender = sender.clone();
            tokio::spawn(async move {
                let mut list = Vec::with_capacity(providers.len());
                for p in providers {
                    let id = p.provider_id().to_owned();
                    let canonical = normalize_provider_id(&id);
                    let pref_entry = prefs
                        .overrides
                        .get(canonical)
                        .or_else(|| prefs.overrides.get(&id));
                    let installed = p.is_binary_installed().await;
                    let enabled = pref_entry
                        .and_then(|e| e.enabled)
                        .or_else(|| daemon_config.provider_enabled(&id))
                        .unwrap_or_else(|| p.is_enabled());
                    let available = enabled && p.is_available().await;
                    let requires_opt_in = p.requires_opt_in();
                    let inst = instances_by_id.get(&id);
                    let parent_id = p.parent_provider_id();
                    let parent_pref_entry = parent_id.and_then(|pid| {
                        let parent_canon = normalize_provider_id(pid);
                        prefs
                            .overrides
                            .get(parent_canon)
                            .or_else(|| prefs.overrides.get(pid))
                    });
                    let manifest = builtin_provider_manifest(&id)
                        .or_else(|| parent_id.and_then(builtin_provider_manifest));
                    let label = inst
                        .map(|i| i.display_name.clone())
                        .or_else(|| (p.label() != id).then(|| p.label().to_owned()))
                        .or_else(|| {
                            manifest
                                .as_ref()
                                .filter(|_| parent_id.is_none())
                                .map(|mf| mf.label.to_owned())
                        })
                        .unwrap_or_else(|| id.clone());
                    let description = if !p.description().is_empty() {
                        Some(p.description().to_owned())
                    } else {
                        manifest.as_ref().map(|mf| mf.description.to_owned())
                    };
                    let docs_url = p.docs_url().map(ToOwned::to_owned).or_else(|| {
                        manifest
                            .as_ref()
                            .and_then(|mf| mf.docs_url.map(ToOwned::to_owned))
                    });
                    let pref_default_mode = pref_entry
                        .and_then(|e| e.default_mode.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            parent_pref_entry
                                .and_then(|e| e.default_mode.as_deref())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        });
                    let default_mode_id = pref_default_mode
                        .or_else(|| {
                            manifest
                                .as_ref()
                                .and_then(|mf| mf.default_mode_id.map(ToOwned::to_owned))
                        })
                        .or_else(|| {
                            p.default_mode_id()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        });
                    let extends = inst
                        .map(|i| i.extends.clone())
                        .or_else(|| parent_id.map(ToOwned::to_owned));
                    let diagnostic = if !available {
                        Some(p.diagnostic().await)
                    } else {
                        None
                    };
                    let status = if !enabled || !available {
                        "unavailable"
                    } else {
                        "ready"
                    };
                    list.push(json!({
                        "provider": id,
                        "label": label,
                        "description": description,
                        "docsUrl": docs_url,
                        "defaultModeId": default_mode_id,
                        "available": available,
                        "installed": installed,
                        "enabled": enabled,
                        "requiresOptIn": requires_opt_in,
                        "capabilities": p.capabilities(),
                        "declaredCapabilities": p.declared_capabilities(),
                        "catalogRefresh": p.catalog_refresh(),
                        "requiresConfiguration": p.requires_configuration(),
                        "multiInstance": p.supports_multi_instance(),
                        "cacheKey": p.custom_cache_key(),
                        "pluginId": p.plugin_owner_id(),
                        "supportsNativePaseoTools": p.supports_native_paseo_tools(),
                        "extends": extends,
                        "displayName": inst.map(|i| i.display_name.as_str()).unwrap_or(&label),
                        "hasInstallationHooks": p.installation().is_some(),
                        "status": status,
                        "diagnostic": diagnostic,
                        "preferences": pref_entry,
                    }));
                }
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ListAvailableProvidersResponse {
                        payload: json!({ "requestId": req.request_id, "providers": list }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ListProviderModelsRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_cached_or_refresh_provider(
                        &req.provider,
                        req.cwd.as_deref(),
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(entry) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ListProviderModelsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "provider": req.provider,
                                "models": entry.catalog.map(|c| c.models).unwrap_or_default(),
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("list_provider_models_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ListProviderModesRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_cached_or_refresh_provider(
                        &req.provider,
                        req.cwd.as_deref(),
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(entry) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ListProviderModesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "provider": req.provider,
                                "modes": entry.catalog.map(|c| c.modes).unwrap_or_default(),
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("list_provider_modes_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::GetProvidersSnapshotRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            let known = req.known_hashes.unwrap_or_default();
            tokio::spawn(async move {
                match snapshots
                    .get_snapshot(
                        req.cwd.as_deref(),
                        req.if_none_match.as_deref(),
                        &known,
                        None,
                        false,
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(snap) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::GetProvidersSnapshotResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "snapshot": snap,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("get_providers_snapshot_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::RefreshProvidersSnapshotRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_snapshot(
                        req.cwd.as_deref(),
                        None,
                        &[],
                        req.providers.as_deref(),
                        true,
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(snap) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::RefreshProvidersSnapshotResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "snapshot": snap,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("refresh_providers_snapshot_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderDiagnosticRequest(req) => {
            let provider = state.agents.snapshots().get_provider(&req.provider);
            let sender = sender.clone();
            tokio::spawn(async move {
                let diag = match provider {
                    Some(p) => p.diagnostic().await,
                    None => format!("Provider '{}' not found", req.provider),
                };
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ProviderDiagnosticResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "provider": req.provider,
                            "diagnostic": diag,
                        }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ProviderInstallationInspectRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            let refresh = req.refresh.unwrap_or(false);
            tokio::spawn(async move {
                match svc.inspect(&req.provider, refresh).await {
                    Ok(info) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationInspectResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "installation": info,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationCheckUpdatesRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            let refresh = req.refresh.unwrap_or(false);
            tokio::spawn(async move {
                match svc.check_for_updates(&req.provider, refresh).await {
                    Ok(result) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationCheckUpdatesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "result": result,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.check_updates.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationUpdateRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            // Spawned detached from WS connection lifetime: cancelled only on daemon shutdown.
            tokio::spawn(async move {
                match svc.update(&req.provider).await {
                    Ok(outcome) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "outcome": outcome,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.update.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationUpdateSubscribeRequest(req) => {
            let mut rx = state.provider_installation.subscribe();
            let target_provider = req.provider.clone();
            let sender_sub = sender.clone();
            send_session_json_pub(
                sender,
                &ProvidersUsageOutbound::ProviderInstallationUpdateSubscribeResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "provider": req.provider,
                        "subscribed": true,
                    }),
                },
            );
            let stop = state.daemon_shutdown.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        res = rx.recv() => {
                            match res {
                                Ok(ProviderUpdateEvent::Progress { provider, stream, text, bytes_total, truncated }) if provider == target_provider => {
                                    send_session_json_pub(
                                        &sender_sub,
                                        &ProvidersUsageOutbound::ProviderInstallationUpdateProgress {
                                            payload: json!({
                                                "provider": provider,
                                                "stream": stream,
                                                "text": text,
                                                "bytesTotal": bytes_total,
                                                "truncated": truncated,
                                            }),
                                        },
                                    );
                                }
                                Ok(ProviderUpdateEvent::Cleared { provider, outcome }) if provider == target_provider => {
                                    send_session_json_pub(
                                        &sender_sub,
                                        &ProvidersUsageOutbound::ProviderInstallationUpdateCleared {
                                            payload: json!({
                                                "provider": provider,
                                                "outcome": outcome,
                                            }),
                                        },
                                    );
                                }
                                Ok(_) => continue,
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });
        }
        ProvidersUsageInbound::ProviderInstanceSecretsSetRequest(req) => {
            let Some(map) = req.secrets.as_object() else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("provider.instance.secrets.set.request"),
                    "invalid_message",
                    "secrets must be a JSON object",
                );
                return;
            };
            match state.provider_instances.set_secrets(&req.provider, map) {
                Ok(keys) => send_session_json_pub(
                    sender,
                    &ProvidersUsageOutbound::ProviderInstanceSecretsSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "provider": req.provider,
                            "keys": keys,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("provider.instance.secrets.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        ProvidersUsageInbound::UsageListReportsRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let options = crate::usage::service::ListReportsOptions {
                agent_id: req.agent_id,
                report_ids: req.report_ids,
                force_refresh: req.force_refresh.unwrap_or(false),
            };
            tokio::spawn(async move {
                let res = state
                    .usage
                    .list_reports(options, |report| {
                        let payload = json!({
                            "requestId": request_id,
                            "report": report,
                        });
                        send_session_json_pub(
                            &sender,
                            &ProvidersUsageOutbound::UsageListReportsUpdate { payload },
                        );
                    })
                    .await;
                let error = res.err();
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::UsageListReportsResponse {
                        payload: json!({
                            "requestId": request_id,
                            "error": error,
                        }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ProviderUsageListRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                let (fetched_at, providers) = state.usage.list_legacy_provider_usage().await;
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ProviderUsageListResponse {
                        payload: json!({
                            "requestId": request_id,
                            "fetchedAt": fetched_at,
                            "providers": providers,
                        }),
                    },
                );
            });
        }
        other => {
            send_rpc_error_pub(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Provider/usage operation not implemented in Slice 2 Ticket 01",
            );
        }
    }
}

/// Forwards live [`AgentManagerEvent`] notifications to an admitted WebSocket connection.
pub fn spawn_agent_event_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.agents.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                res = rx.recv() => {
                    match res {
                        Ok(ev) => forward_event(&sender, ev),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

fn forward_event(sender: &OutboundSender, event: AgentManagerEvent) {
    match event {
        AgentManagerEvent::AgentUpdated { agent } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentUpdate {
                    payload: json!({ "agent": agent }),
                },
            );
        }
        AgentManagerEvent::AgentStatus { agent_id, status } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentStatus {
                    payload: json!({ "agentId": agent_id, "status": status }),
                },
            );
        }
        AgentManagerEvent::AgentStream { agent_id, payload } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentStream {
                    payload: json!({ "agentId": agent_id, "event": payload }),
                },
            );
        }
        AgentManagerEvent::PermissionRequested { agent_id, request } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentPermissionRequest {
                    payload: json!({ "agentId": agent_id, "request": request }),
                },
            );
        }
        AgentManagerEvent::PermissionResolved {
            agent_id,
            permission_id,
            option_id,
            cancelled,
            auto_denied_for_steer,
            message,
        } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentPermissionResolved {
                    payload: json!({
                        "agentId": agent_id,
                        "permissionId": permission_id,
                        "optionId": option_id,
                        "cancelled": cancelled,
                        "autoDeniedForSteer": auto_denied_for_steer,
                        "message": message,
                    }),
                },
            );
        }
        AgentManagerEvent::TimelineRewind {
            agent_id,
            retirement,
            scope,
        } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::AgentTimelineRewind {
                    payload: json!({
                        "agentId": agent_id,
                        "retirement": retirement,
                        "scope": scope,
                    }),
                },
            );
        }
        AgentManagerEvent::SubagentUpdated {
            agent_id,
            subagent_id,
            title,
            retired,
        } => {
            send_session_json_pub(
                sender,
                &AgentsTimelineOutbound::ProviderSubagentUpdate {
                    payload: json!({
                        "agentId": agent_id,
                        "subagentId": subagent_id,
                        "title": title,
                        "retired": retired,
                    }),
                },
            );
        }
        AgentManagerEvent::QueueUpdated { agent_id, held } => {
            send_session_json_pub(
                sender,
                &json!({
                    "type": "agent.queue.sync.update",
                    "payload": {
                        "agentId": agent_id,
                        "meta": { "held": held },
                    }
                }),
            );
        }
    }
}

fn parse_tool_policy(raw: Option<&Value>) -> ToolPolicy {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return ToolPolicy::default();
    };
    let preapproved = obj
        .get("preapproved")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let unmatched = match obj.get("unmatched").and_then(Value::as_str) {
        Some("deny") => UnmatchedToolPolicy::Deny,
        Some("allow") => UnmatchedToolPolicy::Allow,
        _ => UnmatchedToolPolicy::Ask,
    };
    let deny_message = obj
        .get("denyMessage")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    ToolPolicy {
        preapproved,
        unmatched,
        deny_message,
    }
}

fn parse_string_map(raw: Option<&Value>) -> Option<BTreeMap<String, String>> {
    match raw {
        Some(Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let s = match v {
                    Value::String(val) => val.clone(),
                    other => other.to_string(),
                };
                out.insert(k.clone(), s);
            }
            Some(out)
        }
        Some(Value::Array(items)) => {
            let mut out = BTreeMap::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    if let Some((k, v)) = s.split_once('=') {
                        out.insert(k.to_owned(), v.to_owned());
                    } else if !s.is_empty() {
                        out.insert(s.to_owned(), "true".to_owned());
                    }
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// Parses both Lyrel flat `{ permissionId, optionId, cancelled, message, answers }` and Paseo
/// nested `{ response: { behavior: "allow" | "deny", updatedInput?: { answers }, message } }`
/// payloads into a normalized [`PermissionResponse`].
fn parse_permission_response_payload(extra: &BTreeMap<String, Value>) -> PermissionResponse {
    let permission_id = extra
        .get("permissionId")
        .or_else(|| extra.get("requestId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let nested_resp = extra.get("response").and_then(Value::as_object);
    let behavior = nested_resp
        .and_then(|o| o.get("behavior"))
        .or_else(|| extra.get("behavior"))
        .and_then(Value::as_str);
    let option_id = extra
        .get("optionId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let cancelled = extra
        .get("cancelled")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| behavior.is_some_and(|b| b.eq_ignore_ascii_case("deny")));
    let message = extra
        .get("message")
        .or_else(|| nested_resp.and_then(|o| o.get("message")))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let mut answers: Vec<QuestionAnswer> = extra
        .get("answers")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    if answers.is_empty() {
        let updated_answers = nested_resp
            .and_then(|o| o.get("updatedInput"))
            .or_else(|| extra.get("updatedInput"))
            .and_then(Value::as_object)
            .and_then(|u| u.get("answers"))
            .and_then(Value::as_object);
        if let Some(map) = updated_answers {
            for (question, val) in map {
                let answer = val
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| val.to_string());
                answers.push(QuestionAnswer {
                    id: question.clone(),
                    value: if answer.is_empty() {
                        None
                    } else {
                        Some(answer)
                    },
                    values: Vec::new(),
                    skipped: false,
                });
            }
        }
    }
    PermissionResponse {
        permission_id,
        option_id,
        cancelled,
        message,
        answers,
    }
}

#[cfg(test)]
mod parity_wire_tests {
    use super::*;

    #[test]
    fn parses_paseo_nested_question_allow_and_deny_payloads() {
        let mut allow_map = BTreeMap::new();
        allow_map.insert("permissionId".to_owned(), json!("perm_1"));
        allow_map.insert(
            "response".to_owned(),
            json!({
                "behavior": "allow",
                "updatedInput": {
                    "answers": {
                        "Pick mode": "Fast"
                    }
                }
            }),
        );
        let parsed = parse_permission_response_payload(&allow_map);
        assert_eq!(parsed.permission_id, "perm_1");
        assert!(!parsed.cancelled);
        assert_eq!(parsed.answers.len(), 1);
        assert_eq!(parsed.answers[0].id, "Pick mode");
        assert_eq!(parsed.answers[0].value.as_deref(), Some("Fast"));

        let mut deny_map = BTreeMap::new();
        deny_map.insert("permissionId".to_owned(), json!("perm_2"));
        deny_map.insert(
            "response".to_owned(),
            json!({
                "behavior": "deny",
                "message": "Dismissed by user"
            }),
        );
        let denied = parse_permission_response_payload(&deny_map);
        assert!(denied.cancelled);
        assert_eq!(denied.message.as_deref(), Some("Dismissed by user"));
    }
}

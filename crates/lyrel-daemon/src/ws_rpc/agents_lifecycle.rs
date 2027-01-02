//! WebSocket RPC handlers for agent session lifecycle, discovery, fork/rewind, import, and skills.

use std::collections::BTreeMap;
use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::agents_timeline::{AgentsTimelineInbound, AgentsTimelineOutbound};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::agent_timeline::TimelineFetchOptions;
use crate::agents::{CreateAgentInput, ForkAgentInput, ImportAgentInput};
use crate::agents::{RewindScope, normalize_provider_id};
use crate::context::SharedDaemonState;
use crate::directory_sync::BackgroundVisibility;
use crate::owned_subscriptions::SourceId;
use crate::receipts::{CreationKind, CreationPhase, CreationSnapshot, ReceiptError};

use super::agents_turn_permissions::{
    handle_agent_turn_or_permission_message, parse_string_map, parse_tool_policy,
};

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
        AgentsTimelineInbound::SendAgentMessageRequest(_)
        | AgentsTimelineInbound::CancelAgentRequest(_)
        | AgentsTimelineInbound::AgentPermissionResponse(_)
        | AgentsTimelineInbound::FetchAgentTimelineRequest(_)
        | AgentsTimelineInbound::AgentTimelineAppendRequest(_)
        | AgentsTimelineInbound::SetAgentTimelineSubscriptionRequest(_)
        | AgentsTimelineInbound::AgentQueueWithdrawRequest(_)
        | AgentsTimelineInbound::AgentQueuePromoteRequest(_)
        | AgentsTimelineInbound::SetAgentModelRequest(_)
        | AgentsTimelineInbound::SetAgentModeRequest(_)
        | AgentsTimelineInbound::SetAgentThinkingRequest(_)
        | AgentsTimelineInbound::AgentConfigApplyRequest(_)
        | AgentsTimelineInbound::AgentProviderSwitchRequest(_) => {
            handle_agent_turn_or_permission_message(
                msg,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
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
                        Ok(None) => {
                            Err(crate::agents::AgentManagerError::NotFound(agent_id.clone()))
                        }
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
        other => {
            send_rpc_error_pub(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Agent/timeline operation not implemented",
            );
        }
    }
}

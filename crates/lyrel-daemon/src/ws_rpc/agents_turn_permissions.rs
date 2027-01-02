//! WebSocket RPC handlers for agent turns, permissions, timeline streaming, queue control, and provider switching.

use std::collections::BTreeMap;
use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::agents_timeline::{AgentsTimelineInbound, AgentsTimelineOutbound};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::agent_timeline::{
    TimelineAppendInput, TimelineCursor, TimelineFetchDirection, TimelineFetchOptions,
    TimelineScope,
};
use crate::agents::{
    AgentConfigPatch, SendMessageOutcome, SwitchAgentProviderInput, SwitchProviderAndSendOutcome,
};
use crate::agents::{
    AgentPromptInput, PermissionResponse, QuestionAnswer, ToolPolicy, UnmatchedToolPolicy,
    normalize_provider_id,
};
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::receipts::SendAdmission;

pub(crate) fn handle_agent_turn_or_permission_message(
    msg: AgentsTimelineInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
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
        _ => {
            let _ = (source_id, ownership, client_subscription_id, state, sender);
        }
    }
}

pub(crate) fn parse_tool_policy(raw: Option<&Value>) -> ToolPolicy {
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

pub(crate) fn parse_string_map(raw: Option<&Value>) -> Option<BTreeMap<String, String>> {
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
mod nested_question_permission_wire_tests {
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

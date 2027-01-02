//! Live runtime event pump installation, unexpected exit handling, and stream event reduction.

use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::manager::{AgentManager, now_iso};
use super::model::{
    AgentManagerEvent, AgentStatus, AgentStreamEvent, PermissionResponse, ToolPolicyDecision,
};
use super::session_lanes::LiveRuntime;
use super::traits::AgentSession;
use crate::agent_timeline::{TimelineAppendInput, TimelineScope};

impl AgentManager {
    pub(super) fn install_runtime(
        self: &Arc<Self>,
        agent_id: &str,
        session: Arc<dyn AgentSession>,
    ) {
        let mut rx = session.events();
        let this = Arc::clone(self);
        let aid = agent_id.to_owned();
        let provider = self
            .get_agent(agent_id)
            .ok()
            .flatten()
            .map(|r| r.provider)
            .unwrap_or_else(|| "mock".to_owned());
        let session_for_pump = Arc::clone(&session);

        let pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => this.handle_stream_event(&aid, &provider, ev),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        this.handle_unexpected_runtime_exit(
                            &aid,
                            &provider,
                            Some(&session_for_pump),
                        );
                        break;
                    }
                }
            }
        });

        let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = rts.insert(
            agent_id.to_owned(),
            LiveRuntime {
                session,
                last_activity: Instant::now(),
                active_run_id: 0,
                active_run_cancel: None,
                _pump_task: pump,
            },
        ) {
            old._pump_task.abort();
        }
    }

    pub(super) fn detach_dead_runtime(&self, agent_id: &str, expected: &Arc<dyn AgentSession>) {
        let removed = {
            let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if rts
                .get(agent_id)
                .is_some_and(|rt| Arc::ptr_eq(&rt.session, expected))
            {
                rts.remove(agent_id)
            } else {
                None
            }
        };
        if let Some(rt) = removed {
            rt._pump_task.abort();
            self.mcp_tokens.revoke_agent(agent_id);
            self.plugin_agent_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(agent_id);
        }
    }

    pub(super) fn handle_unexpected_runtime_exit(
        &self,
        agent_id: &str,
        provider: &str,
        expected_session: Option<&Arc<dyn AgentSession>>,
    ) {
        let removed = {
            let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            let matches = rts
                .get(agent_id)
                .is_some_and(|rt| expected_session.is_none_or(|exp| Arc::ptr_eq(&rt.session, exp)));
            if matches { rts.remove(agent_id) } else { None }
        };
        let Some(rt) = removed else {
            return;
        };
        let had_active_run = rt.active_run_cancel.is_some();
        if let Some(cancel) = rt.active_run_cancel {
            cancel.cancel();
        }
        rt._pump_task.abort();
        if let Some(persisted) = rt.session.describe_persistence() {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
        self.mcp_tokens.revoke_agent(agent_id);
        self.plugin_agent_tools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        self.clear_pending_permissions_for_agent(agent_id, "Provider process exited unexpectedly");

        if let Ok(Some(record)) = self.get_agent(agent_id)
            && record.archived_at.is_none()
            && record.status != AgentStatus::Closed
        {
            let err_msg = format!(
                "Provider '{provider}' process exited unexpectedly. Send a message to retry."
            );
            let _ = self.append_timeline_item(
                agent_id,
                provider,
                json!({
                    "type": "error",
                    "code": "process_exited",
                    "message": err_msg,
                }),
                None,
                false,
                None,
            );
            if had_active_run {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "turn_completed",
                        "turnId": Value::Null,
                        "interrupted": false,
                        "retractedSteerTexts": [],
                        "error": err_msg,
                    }),
                });
            }
            let _ = self.update_status(agent_id, AgentStatus::Error);
        }
    }

    pub(super) fn handle_stream_event(
        self: &Arc<Self>,
        agent_id: &str,
        provider: &str,
        event: AgentStreamEvent,
    ) {
        if let Some(rt) = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(agent_id)
        {
            rt.last_activity = Instant::now();
        }

        match event {
            AgentStreamEvent::StatusChanged { status } => {
                if status == AgentStatus::Closed {
                    self.handle_unexpected_runtime_exit(agent_id, provider, None);
                } else {
                    let _ = self.update_status(agent_id, status);
                }
            }
            AgentStreamEvent::TimelineItem {
                item,
                turn_id,
                turn_trigger,
                client_message_id,
                identity,
            } => {
                if let Ok(row) = self.timeline.append(
                    &TimelineScope::root(agent_id),
                    TimelineAppendInput {
                        provider: provider.to_owned(),
                        item,
                        turn_id,
                        turn_trigger,
                        identity,
                        client_message_id,
                        timestamp: now_iso(),
                    },
                ) {
                    self.emit(AgentManagerEvent::AgentStream {
                        agent_id: agent_id.to_owned(),
                        payload: json!({
                            "kind": "timeline_item",
                            "row": row,
                        }),
                    });
                }
            }
            AgentStreamEvent::SubagentTimelineItem {
                subagent_id,
                title,
                item,
                turn_id,
                retired,
            } => {
                let scope = TimelineScope::child(agent_id, &subagent_id);
                let _ = self.timeline.set_child_descriptor(
                    &scope,
                    json!({ "subagentId": subagent_id, "title": title, "readOnly": true }),
                    retired,
                );
                let _ = self.timeline.append(
                    &scope,
                    TimelineAppendInput {
                        provider: provider.to_owned(),
                        item,
                        turn_id,
                        turn_trigger: false,
                        identity: None,
                        client_message_id: None,
                        timestamp: now_iso(),
                    },
                );
                self.emit(AgentManagerEvent::SubagentUpdated {
                    agent_id: agent_id.to_owned(),
                    subagent_id,
                    title,
                    retired,
                });
            }
            AgentStreamEvent::PermissionRequested { request } => {
                if !request.is_question
                    && let Ok(Some(record)) = self.get_agent(agent_id)
                {
                    match record.tool_policy.evaluate(&request.tool_name) {
                        Ok(ToolPolicyDecision::Allow) => {
                            let mut allow_options =
                                request.options.iter().filter(|o| o.kind.is_allow());
                            let first_allow = allow_options.next();
                            let has_multiple_allow = allow_options.next().is_some();
                            if !has_multiple_allow && let Some(opt) = first_allow {
                                let option_id = Some(opt.option_id.clone());
                                if let Some(session) = self.live_session(agent_id) {
                                    let pid = request.permission_id.clone();
                                    tokio::spawn(async move {
                                        let _ = session
                                            .respond_permission(PermissionResponse {
                                                permission_id: pid,
                                                option_id,
                                                cancelled: false,
                                                message: None,
                                                answers: Vec::new(),
                                            })
                                            .await;
                                    });
                                }
                                return;
                            }
                        }
                        Ok(ToolPolicyDecision::Deny { message }) => {
                            if let Some(session) = self.live_session(agent_id) {
                                let pid = request.permission_id.clone();
                                tokio::spawn(async move {
                                    let _ = session
                                        .respond_permission(PermissionResponse {
                                            permission_id: pid,
                                            option_id: None,
                                            cancelled: true,
                                            message: Some(message),
                                            answers: Vec::new(),
                                        })
                                        .await;
                                });
                            }
                            return;
                        }
                        Ok(ToolPolicyDecision::Ask) => {}
                        Err(err) => {
                            if let Some(session) = self.live_session(agent_id) {
                                let pid = request.permission_id.clone();
                                let msg = err.to_string();
                                tokio::spawn(async move {
                                    let _ = session
                                        .respond_permission(PermissionResponse {
                                            permission_id: pid,
                                            option_id: None,
                                            cancelled: true,
                                            message: Some(msg),
                                            answers: Vec::new(),
                                        })
                                        .await;
                                });
                            }
                            return;
                        }
                    }
                }
                self.pending_permissions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(agent_id.to_owned())
                    .or_default()
                    .insert(request.permission_id.clone(), request.clone());
                self.emit(AgentManagerEvent::PermissionRequested {
                    agent_id: agent_id.to_owned(),
                    request: Box::new(request),
                });
            }
            AgentStreamEvent::PermissionResolved {
                permission_id,
                option_id,
                cancelled,
                auto_denied_for_steer,
                message,
            } => {
                if let Some(map) = self
                    .pending_permissions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(agent_id)
                {
                    map.remove(&permission_id);
                }
                self.emit(AgentManagerEvent::PermissionResolved {
                    agent_id: agent_id.to_owned(),
                    permission_id,
                    option_id,
                    cancelled,
                    auto_denied_for_steer,
                    message,
                });
            }
            AgentStreamEvent::TasksUpdated { items } => {
                if let Ok(Some(mut rec)) = self.get_agent(agent_id) {
                    rec.tasks = items.clone();
                    rec.updated_at = now_iso();
                    if let Err(err) = self.save_agent_record(&rec) {
                        self.emit(AgentManagerEvent::AgentStream {
                            agent_id: agent_id.to_owned(),
                            payload: json!({
                                "kind": "error",
                                "code": err.code(),
                                "message": err.to_string(),
                            }),
                        });
                    } else {
                        self.emit(AgentManagerEvent::AgentUpdated {
                            agent: Box::new(rec),
                        });
                    }
                }
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "tasks_updated",
                        "items": items,
                    }),
                });
            }
            AgentStreamEvent::OutOfBandHandled { command, message } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "out_of_band_handled",
                        "command": command,
                        "message": message,
                    }),
                });
            }
            AgentStreamEvent::HeartbeatTriggered {
                heartbeat_id,
                prompt,
            } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "heartbeat_triggered",
                        "heartbeatId": heartbeat_id,
                        "prompt": prompt,
                    }),
                });
            }
            AgentStreamEvent::TurnStarted { turn_id } => {
                self.persist_live_session_handle(agent_id);
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({ "kind": "turn_started", "turnId": turn_id }),
                });
            }
            AgentStreamEvent::TurnCompleted {
                turn_id,
                interrupted,
                retracted_steer_texts,
                error,
            } => {
                self.persist_live_session_handle(agent_id);
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "turn_completed",
                        "turnId": turn_id,
                        "interrupted": interrupted,
                        "retractedSteerTexts": retracted_steer_texts,
                        "error": error,
                    }),
                });
            }
            AgentStreamEvent::UsageUpdated {
                input_tokens,
                output_tokens,
            } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "usage_updated",
                        "inputTokens": input_tokens,
                        "outputTokens": output_tokens,
                    }),
                });
            }
            AgentStreamEvent::ModelChanged {
                model,
                thinking,
                mode,
            } => {
                if let Ok(Some(mut rec)) = self.get_agent(agent_id) {
                    let mut changed = false;
                    if let Some(ref m) = model
                        && rec.model.as_deref() != Some(m.as_str())
                    {
                        rec.model = Some(m.clone());
                        changed = true;
                    }
                    if let Some(ref th) = thinking
                        && rec.thinking.as_deref() != Some(th.as_str())
                    {
                        rec.thinking = Some(th.clone());
                        changed = true;
                    }
                    if let Some(ref md) = mode
                        && rec.mode.as_deref() != Some(md.as_str())
                    {
                        rec.mode = Some(md.clone());
                        changed = true;
                    }
                    if changed {
                        rec.updated_at = now_iso();
                        if self.save_agent_record(&rec).is_ok() {
                            self.emit(AgentManagerEvent::AgentUpdated {
                                agent: Box::new(rec),
                            });
                        }
                    }
                }
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "model_changed",
                        "model": model,
                        "thinking": thinking,
                        "mode": mode,
                    }),
                });
            }
        }
    }
}

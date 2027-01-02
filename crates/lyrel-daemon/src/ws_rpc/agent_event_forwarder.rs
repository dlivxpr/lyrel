//! Live `AgentManagerEvent` broadcast forwarder for admitted WebSocket sessions.

use std::sync::Arc;

use lyrel_protocol::session::agents_timeline::AgentsTimelineOutbound;
use serde_json::json;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::outbound_sender::{OutboundSender, send_session_json_pub};
use crate::agents::AgentManagerEvent;
use crate::context::SharedDaemonState;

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

//! In-session **Heartbeat** cron scheduling, clock injection, and trigger execution.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::manager::AgentManager;
use super::model::{
    AgentManagerError, AgentManagerEvent, AgentPromptInput, AgentProviderError, AgentStatus,
    SendMessageOutcome,
};
use crate::heartbeat::HeartbeatRecord;
use crate::schedules::ScheduleClock;

impl AgentManager {
    /// Overrides the clock source used by the background heartbeat scheduler (tests only).
    pub fn set_heartbeat_clock_for_test(&self, clock: Arc<dyn ScheduleClock>) {
        *self
            .heartbeat_clock
            .write()
            .unwrap_or_else(|e| e.into_inner()) = clock;
    }

    /// Overrides the tick interval used by the background heartbeat scheduler (tests only).
    pub fn set_heartbeat_tick_interval_for_test(&self, interval: Duration) {
        *self
            .heartbeat_tick_interval
            .write()
            .unwrap_or_else(|e| e.into_inner()) = interval;
    }

    pub fn heartbeat_now(&self) -> DateTime<Utc> {
        self.heartbeat_clock
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .now()
    }

    pub(super) fn current_heartbeat_tick_interval(&self) -> Duration {
        *self
            .heartbeat_tick_interval
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Triggers an in-session Heartbeat reminder and injects its prompt into the owning session.
    pub async fn trigger_heartbeat(
        self: &Arc<Self>,
        agent_id: &str,
        heartbeat_id: &str,
    ) -> Result<SendMessageOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() || record.status == AgentStatus::Closed {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "session_closed",
                message: "Agent session is closed or archived".to_owned(),
            }));
        }
        let hb = self
            .heartbeats
            .mark_triggered_at(agent_id, heartbeat_id, self.heartbeat_now())
            .map_err(|e| {
                AgentManagerError::Provider(AgentProviderError::Other {
                    code: e.code(),
                    message: e.to_string(),
                })
            })?;
        let outcome = self
            .send_message(
                agent_id,
                AgentPromptInput {
                    text: format!("[heartbeat] {}", hb.prompt),
                    client_message_id: Some(format!("hb_{}_{}", hb.id, hb.trigger_count)),
                    attachments: Vec::new(),
                    source_agent_id: None,
                    author: Some(json!({ "kind": "heartbeat", "heartbeatId": hb.id })),
                },
                None,
            )
            .await?;
        self.emit(AgentManagerEvent::AgentStream {
            agent_id: agent_id.to_owned(),
            payload: json!({
                "kind": "heartbeat_triggered",
                "heartbeatId": hb.id,
                "prompt": hb.prompt,
                "triggerCount": hb.trigger_count,
                "lastTriggeredAt": hb.last_triggered_at,
                "nextTriggerAt": hb.next_trigger_at,
            }),
        });
        Ok(outcome)
    }

    /// Evaluates all enabled heartbeats at `now`, disables heartbeats whose target agent
    /// is missing/archived/closed, and dispatches any due cron slots atomically.
    pub async fn tick_heartbeats_once(
        self: &Arc<Self>,
        now: DateTime<Utc>,
    ) -> Result<Vec<HeartbeatRecord>, AgentManagerError> {
        let all = self.heartbeats.list_all().map_err(|e| {
            AgentManagerError::Provider(AgentProviderError::Other {
                code: e.code(),
                message: e.to_string(),
            })
        })?;
        let mut fired = Vec::new();
        let mut disabled_agents = HashSet::new();

        for mut hb in all {
            if !hb.enabled || disabled_agents.contains(&hb.agent_id) {
                continue;
            }
            let agent_alive = match self.get_agent(&hb.agent_id) {
                Ok(Some(rec)) => rec.archived_at.is_none() && rec.status != AgentStatus::Closed,
                Ok(None) => false,
                Err(_) => continue,
            };
            if !agent_alive {
                let _ = self.heartbeats.disable_for_agent(&hb.agent_id);
                disabled_agents.insert(hb.agent_id);
                continue;
            }
            if hb.next_trigger_at.is_none()
                && let Ok(updated) =
                    self.heartbeats
                        .ensure_next_trigger_at(&hb.agent_id, &hb.id, now)
            {
                hb = updated;
            }
            let is_due = hb
                .next_trigger_at
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .is_some_and(|dt| dt.with_timezone(&Utc) <= now);
            if !is_due {
                continue;
            }
            let Ok(Some(claimed)) = self.heartbeats.claim_due(&hb.agent_id, &hb.id, now) else {
                continue;
            };
            let send_res = self
                .send_message(
                    &claimed.agent_id,
                    AgentPromptInput {
                        text: format!("[heartbeat] {}", claimed.prompt),
                        client_message_id: Some(format!(
                            "hb_{}_{}",
                            claimed.id, claimed.trigger_count
                        )),
                        attachments: Vec::new(),
                        source_agent_id: None,
                        author: Some(json!({ "kind": "heartbeat", "heartbeatId": claimed.id })),
                    },
                    None,
                )
                .await;
            match send_res {
                Ok(_) => {
                    self.emit(AgentManagerEvent::AgentStream {
                        agent_id: claimed.agent_id.clone(),
                        payload: json!({
                            "kind": "heartbeat_triggered",
                            "heartbeatId": claimed.id,
                            "prompt": claimed.prompt,
                            "triggerCount": claimed.trigger_count,
                            "lastTriggeredAt": claimed.last_triggered_at,
                            "nextTriggerAt": claimed.next_trigger_at,
                        }),
                    });
                    fired.push(claimed);
                }
                Err(err) => {
                    let _ = self.heartbeats.record_error(
                        &claimed.agent_id,
                        &claimed.id,
                        err.to_string(),
                    );
                }
            }
        }
        Ok(fired)
    }

    /// Starts the idempotent background heartbeat scheduler loop bound to `shutdown`.
    pub fn start_heartbeat_scheduler(self: &Arc<Self>, shutdown: CancellationToken) {
        if self
            .heartbeat_scheduler_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.heartbeat_scheduler_started
                .store(false, Ordering::Release);
            return;
        };
        let manager = Arc::clone(self);
        handle.spawn(async move {
            let interval = manager.current_heartbeat_tick_interval();
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = manager.heartbeat_now();
                        let _ = manager.tick_heartbeats_once(now).await;
                    }
                }
            }
        });
    }
}

//! Per-session dual serial lanes, live runtime tracking, and idle runtime reaping.

use std::sync::Arc;
use std::time::Instant;

use lyrel_plugin_sdk::hooks::PluginHookName;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::manager::AgentManager;
use super::model::{
    AgentManagerError, AgentPromptInput, AgentProviderError, AgentRecord, AgentRunResult,
    AgentStatus,
};
use super::traits::AgentSession;
use serde_json::{Value, json};

/// Per-session dual serial lanes ensuring lifecycle mutations and foreground run swaps never race.
pub(super) struct SessionLanes {
    /// Serializes `open`, `reopen`, `set_model`, `set_mode`, `set_thinking`, `apply_options`,
    /// `close`, `archive`.
    pub(super) lifecycle: Arc<AsyncMutex<()>>,
    /// Serializes foreground run slot replacements. Released while waiting for turn start or
    /// completion so `Stop`/Interrupt can always preempt immediately.
    pub(super) foreground: Arc<AsyncMutex<()>>,
}

impl SessionLanes {
    pub(super) fn new() -> Self {
        Self {
            lifecycle: Arc::new(AsyncMutex::new(())),
            foreground: Arc::new(AsyncMutex::new(())),
        }
    }
}

pub(super) struct LiveRuntime {
    pub(super) session: Arc<dyn AgentSession>,
    pub(super) last_activity: Instant,
    pub(super) active_run_id: u64,
    pub(super) active_run_cancel: Option<CancellationToken>,
    pub(super) _pump_task: tokio::task::JoinHandle<()>,
}

impl AgentManager {
    pub(super) fn session_lanes(&self, agent_id: &str) -> Arc<SessionLanes> {
        let mut guard = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(agent_id.to_owned())
            .or_insert_with(|| Arc::new(SessionLanes::new()))
            .clone()
    }

    /// Serializes lifecycle & config mutations (`open`/`reopen`/`setModel`/`setMode`/
    /// `setThinking`/`applyOptions`/`close`/`archive`) on this session's lifecycle lane.
    pub async fn enqueue_lifecycle_mutation<T, F, Fut>(&self, agent_id: &str, op: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let lanes = self.session_lanes(agent_id);
        let _guard = lanes.lifecycle.lock().await;
        op().await
    }

    /// Serializes foreground run slot swaps and **RELEASES** the foreground lane immediately
    /// after installing the run handle so `Stop`/Interrupt can always preempt while the turn
    /// is starting or running.
    pub async fn replace_run_in_foreground_lane(
        self: &Arc<Self>,
        agent_id: &str,
        mut prompt: AgentPromptInput,
    ) -> Result<String, AgentManagerError> {
        let mut consumed_handoff_record: Option<AgentRecord> = None;
        if let Some(mut rec) = self.get_agent(agent_id)?
            && let Some(handoff) = rec.pending_handoff.take()
        {
            let already_has_history = prompt
                .attachments
                .iter()
                .any(|att| att.get("contextKind").and_then(Value::as_str) == Some("chat_history"));
            if !already_has_history {
                prompt.attachments.insert(
                    0,
                    json!({
                        "type": "text",
                        "mimeType": "text/plain",
                        "contextKind": "chat_history",
                        "title": "Chat history",
                        "text": handoff,
                    }),
                );
            }
            consumed_handoff_record = Some(rec);
        }

        let lanes = self.session_lanes(agent_id);
        let (session, run_id, run_cancel, turn_id_hint) = {
            // Hold foreground lane ONLY for swapping the active run slot.
            let _fg_guard = lanes.foreground.lock().await;
            let session = self.ensure_runtime_session(agent_id).await?;
            let run_id = {
                let mut next = self.next_run_id.lock().unwrap_or_else(|e| e.into_inner());
                let cur = *next;
                *next += 1;
                cur
            };
            let run_cancel = CancellationToken::new();
            {
                let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rt) = rts.get_mut(agent_id) {
                    rt.active_run_id = run_id;
                    rt.active_run_cancel = Some(run_cancel.clone());
                    rt.last_activity = Instant::now();
                }
            }
            if let Some(rec) = consumed_handoff_record {
                let _ = self.save_agent_record(&rec);
            }
            let hint = format!("turn_pending_{run_id}");
            (session, run_id, run_cancel, hint)
            // `_fg_guard` DROPPED here before awaiting provider turn start/completion!
        };

        // Mark agent running optimistically and spawn turn driver outside the foreground lane.
        self.update_status(agent_id, AgentStatus::Running)?;
        let hooks_for_turn = self.plugin_hooks();
        if let Some(ref hooks) = hooks_for_turn {
            hooks.emit_fire_and_forget(
                PluginHookName::AgentTurnBefore,
                json!({
                    "agentId": agent_id,
                    "turnId": turn_id_hint,
                    "runId": run_id,
                    "text": prompt.text,
                }),
            );
        }
        let provider_for_task = self
            .get_agent(agent_id)?
            .map(|r| r.provider)
            .unwrap_or_else(|| "daemon".to_owned());
        let this = Arc::clone(self);
        let aid = agent_id.to_owned();
        let prompt_for_task = prompt.clone();
        tokio::spawn(async move {
            if run_cancel.is_cancelled() {
                let _ = this.update_status(&aid, AgentStatus::Idle);
                return;
            }
            let session_for_run = Arc::clone(&session);
            let res: Result<AgentRunResult, AgentProviderError> = tokio::select! {
                biased;
                _ = run_cancel.cancelled() => {
                    // `interrupt_agent` already invoked `session.interrupt().await` once; do not
                    // call it a second time here.
                    Ok(AgentRunResult {
                        turn_id: format!("turn_cancelled_{run_id}"),
                        status: AgentStatus::Idle,
                        interrupted: true,
                        retracted_steer_texts: Vec::new(),
                        error: None,
                    })
                }
                out = session.send_prompt(prompt_for_task) => out,
            };
            let is_current = this
                .runtimes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&aid)
                .map(|rt| {
                    if rt.active_run_id == run_id {
                        rt.active_run_cancel = None;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !is_current {
                return;
            }
            match res {
                Ok(run) => {
                    if let Some(ref hooks) = hooks_for_turn {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AgentTurnAfter,
                            json!({
                                "agentId": aid,
                                "turnId": run.turn_id,
                                "status": run.status.as_str(),
                                "interrupted": run.interrupted,
                            }),
                        );
                    }
                    if run.status == AgentStatus::Closed {
                        this.handle_unexpected_runtime_exit(
                            &aid,
                            &provider_for_task,
                            Some(&session_for_run),
                        );
                        return;
                    }
                    let _ = this.update_status(&aid, run.status);
                    if !run.interrupted && run.status == AgentStatus::Idle {
                        let _ = this.drain_next_if_idle(&aid).await;
                    }
                }
                Err(err) => {
                    if let Some(ref hooks) = hooks_for_turn {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AgentTurnAfter,
                            json!({
                                "agentId": aid,
                                "status": "error",
                                "error": err.to_string(),
                            }),
                        );
                    }
                    let _ = this.append_timeline_item(
                        &aid,
                        &provider_for_task,
                        json!({
                            "type": "error",
                            "code": err.code(),
                            "message": err.to_string(),
                        }),
                        None,
                        false,
                        None,
                    );
                    if session_for_run.status() == AgentStatus::Closed {
                        this.detach_dead_runtime(&aid, &session_for_run);
                    }
                    let _ = this.update_status(&aid, AgentStatus::Error);
                }
            }
        });

        Ok(turn_id_hint)
    }

    /// Reaps live runtimes idle longer than `self.config.idle_reaper_timeout` (default `1h`),
    /// strictly respecting `session.can_stop_runtime()` veto!
    /// Returns IDs of agents whose runtimes were stopped.
    pub async fn reap_idle_runtimes(&self, now: Instant) -> Vec<String> {
        let candidates: Vec<String> = {
            let rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            rts.iter()
                .filter(|(_, rt)| {
                    rt.session.status() != AgentStatus::Running
                        && now.duration_since(rt.last_activity) >= self.config.idle_reaper_timeout
                        && rt.session.can_stop_runtime()
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut stopped = Vec::new();
        for id in candidates {
            self.stop_runtime(&id).await;
            stopped.push(id);
        }
        stopped
    }

    /// Helper for tests to age an idle runtime's last_activity timestamp.
    pub fn set_runtime_last_activity_for_test(&self, agent_id: &str, when: Instant) {
        if let Some(rt) = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(agent_id)
        {
            rt.last_activity = when;
        }
    }

    // ── Internals ────────────────────────────────────────────────────────────

    pub(super) fn live_session(&self, agent_id: &str) -> Option<Arc<dyn AgentSession>> {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session))
    }

    pub(super) async fn ensure_runtime_session(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        if let Some(session) = self.live_session(agent_id) {
            return Ok(session);
        }
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        let handle = self.load_current_persistence_handle(agent_id)?;
        let session = self.start_provider_session(&record, handle).await?;
        self.install_runtime(agent_id, Arc::clone(&session));
        Ok(session)
    }

    pub(super) fn has_active_run(&self, agent_id: &str) -> bool {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .is_some_and(|rt| rt.active_run_cancel.is_some())
    }
}

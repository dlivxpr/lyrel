//! Foreground turn submission, steer, interrupt, permission/question coordination,
//! rewind, and model/mode/thinking/option mutations.

use std::collections::BTreeMap;
use std::sync::Arc;

use lyrel_plugin_sdk::hooks::PluginHookName;
use serde_json::{Value, json};

use super::manager::{AgentManager, now_iso};
use super::model::{
    AgentConfigPatch, AgentManagerError, AgentManagerEvent, AgentPromptInput, AgentProviderError,
    AgentRecord, AgentStatus, InterruptOutcome, PermissionRequest, PermissionResponse,
    RewindResult, RewindScope, SendMessageOutcome, SteerOptions, SteerResult,
    convert_legacy_options,
};
use crate::agent_queue::EnqueueMessageInput;
use crate::agent_timeline::{TimelineRetirement, TimelineScope};

impl AgentManager {
    /// Sends a prompt or slash command to an agent session.
    /// - Out-of-band commands (e.g. `/mock handled-command`) return immediately without starting a turn.
    /// - If idle, starts a foreground turn releasing the lane before waiting for turn start.
    /// - If busy and `urgency == Some("steer")`, steers the active turn (never clearing queue!).
    /// - Otherwise persists the message into the SQLite queue (cap `100`).
    pub async fn send_message(
        self: &Arc<Self>,
        agent_id: &str,
        mut prompt: AgentPromptInput,
        urgency: Option<&str>,
    ) -> Result<SendMessageOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.status == AgentStatus::Closed {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "session_closed",
                message: "Agent session is closed".to_owned(),
            }));
        }

        if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentMessageBefore,
                    json!({
                        "agentId": agent_id,
                        "provider": record.provider,
                        "text": prompt.text,
                        "urgency": urgency,
                        "clientMessageId": prompt.client_message_id,
                    }),
                    None,
                )
                .await?;
            if let Some(patched_text) = outcome
                .patch
                .as_ref()
                .and_then(|p| p.get("text"))
                .and_then(Value::as_str)
            {
                prompt.text = patched_text.to_owned();
            }
        }

        // Handle out-of-band slash commands without starting a turn.
        let session = self.ensure_runtime_session(agent_id).await?;
        if let Some(oob) = session.try_handle_out_of_band(&prompt.text).await {
            return Ok(SendMessageOutcome::OutOfBand(oob));
        }

        // Advance `last_user_message_at` ONLY for human-submitted prompts (never automation,
        // heartbeat, or inter-agent messages); always refresh `last_activity_at` / `updated_at`.
        let mut updated = record.clone();
        let now = now_iso();
        if is_human_prompt(&prompt) {
            updated.last_user_message_at = Some(now.clone());
        }
        updated.last_activity_at = Some(now.clone());
        updated.updated_at = now;
        self.save_agent_record(&updated)?;

        let has_active_foreground_run = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .is_some_and(|rt| rt.active_run_cancel.is_some());
        let is_running = session.status() == AgentStatus::Running && has_active_foreground_run;
        if is_running && urgency == Some("steer") {
            let expected_turn = session.active_turn_id();
            let res = session
                .steer_active_turn(
                    prompt.clone(),
                    SteerOptions {
                        expected_turn_id: expected_turn,
                        client_message_id: prompt.client_message_id,
                    },
                )
                .await;
            return Ok(SendMessageOutcome::Steered(res));
        }

        if is_running && urgency != Some("interrupt") {
            let queued = self.queues.enqueue(EnqueueMessageInput {
                recipient_id: agent_id.to_owned(),
                id: prompt.client_message_id.clone(),
                text: prompt.text,
                attachments: prompt.attachments,
                source: prompt
                    .source_agent_id
                    .as_ref()
                    .map(|sid| json!({ "agentId": sid })),
                urgency: None,
                author: prompt.author,
            })?;
            if self.is_agent_held(agent_id) {
                self.queues.set_held(agent_id, true)?;
            }
            self.push_queue_sync(agent_id, Some(&queued), None);
            return Ok(SendMessageOutcome::Queued {
                item: Box::new(queued),
            });
        }

        if is_running && urgency == Some("interrupt") {
            let _ = self.interrupt_agent(agent_id).await?;
        }

        let turn_id = self
            .replace_run_in_foreground_lane(agent_id, prompt)
            .await?;
        Ok(SendMessageOutcome::Started { turn_id })
    }

    /// Steers the currently active turn without clearing the message queue.
    pub async fn steer_active_turn(
        self: &Arc<Self>,
        agent_id: &str,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> Result<SteerResult, AgentManagerError> {
        let session = self.ensure_runtime_session(agent_id).await?;
        Ok(session.steer_active_turn(prompt, options).await)
    }

    /// Stops/interrupts the active turn immediately (never blocked by the foreground lane!),
    /// sets the session's message queue to `held = true` without clearing it, and returns
    /// any retracted unread steer texts for composer refill.
    pub async fn interrupt_agent(
        &self,
        agent_id: &str,
    ) -> Result<InterruptOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;

        // Set queue held = true for this agent only (never clear items or clobber other agents!).
        self.queues.set_held(agent_id, true)?;
        self.set_agent_held_state(agent_id, true);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held: true,
        });

        let (session_opt, run_cancel_opt) = {
            let mut guard = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = guard.get_mut(agent_id) {
                let cancel = rt.active_run_cancel.take();
                if cancel.is_some() {
                    // Advance active_run_id so the cancelled foreground task exits cleanly
                    // without racing an immediate follow-up send_message.
                    rt.active_run_id = rt.active_run_id.wrapping_add(1);
                }
                (Some(Arc::clone(&rt.session)), cancel)
            } else {
                (None, None)
            }
        };

        if let Some(cancel) = run_cancel_opt {
            cancel.cancel();
        }

        // Clear any unanswered permission prompts so the aborted turn does not leave
        // stale approval cards or block subsequent switches.
        self.clear_pending_permissions_for_agent(agent_id, "Interrupted by user");

        let retracted = if let Some(session) = session_opt {
            session.interrupt().await
        } else {
            Vec::new()
        };

        if matches!(
            record.status,
            AgentStatus::Running | AgentStatus::Initializing
        ) {
            let _ = self.update_status(agent_id, AgentStatus::Idle);
        }

        Ok(InterruptOutcome {
            agent_id: agent_id.to_owned(),
            queue_held: true,
            retracted_steer_texts: retracted,
        })
    }

    /// Replies to a pending permission or multi-step question prompt.
    pub async fn respond_permission(
        &self,
        agent_id: &str,
        mut response: PermissionResponse,
    ) -> Result<(), AgentManagerError> {
        let session_opt = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session));
        let Some(session) = session_opt else {
            return Err(AgentManagerError::NotFound(agent_id.to_owned()));
        };
        if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentPermissionBefore,
                    json!({
                        "agentId": agent_id,
                        "permissionId": response.permission_id,
                        "optionId": response.option_id,
                        "cancelled": response.cancelled,
                    }),
                    None,
                )
                .await?;
            if let Some(patch) = outcome.patch.as_ref() {
                if let Some(opt) = patch.get("optionId").and_then(Value::as_str) {
                    response.option_id = Some(opt.to_owned());
                }
                if let Some(cancelled) = patch.get("cancelled").and_then(Value::as_bool) {
                    response.cancelled = cancelled;
                }
            }
        }
        let permission_id = response.permission_id.clone();
        let option_id = response.option_id.clone();
        let cancelled = response.cancelled;
        let message = response.message.clone();
        session.respond_permission(response).await?;
        let removed_locally = {
            let mut guard = self
                .pending_permissions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .get_mut(agent_id)
                .and_then(|map| map.remove(&permission_id))
                .is_some()
        };
        if removed_locally {
            self.emit(AgentManagerEvent::PermissionResolved {
                agent_id: agent_id.to_owned(),
                permission_id: permission_id.clone(),
                option_id: option_id.clone(),
                cancelled,
                auto_denied_for_steer: false,
                message,
            });
        }
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AgentPermissionAfter,
                json!({
                    "agentId": agent_id,
                    "permissionId": permission_id,
                    "optionId": option_id,
                    "cancelled": cancelled,
                }),
            );
        }
        Ok(())
    }

    /// Lists pending permission requests for an agent.
    pub fn pending_permissions(&self, agent_id: &str) -> Vec<PermissionRequest> {
        self.pending_permissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Serializes model updates through the session's lifecycle lane.
    pub async fn set_model(
        self: &Arc<Self>,
        agent_id: &str,
        model: String,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_model_checked(agent_id, Some(model), None).await
    }

    /// Serializes model updates with optional `expected_provider` stale-session guard.
    pub async fn set_model_checked(
        self: &Arc<Self>,
        agent_id: &str,
        model: Option<String>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        let normalized = model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                model: Some(normalized),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Serializes mode updates through the session's lifecycle lane.
    pub async fn set_mode(
        self: &Arc<Self>,
        agent_id: &str,
        mode: String,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_mode_checked(agent_id, mode, None).await
    }

    /// Serializes mode updates with optional `expected_provider` stale-session guard.
    pub async fn set_mode_checked(
        self: &Arc<Self>,
        agent_id: &str,
        mode: String,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                mode: Some(mode),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Serializes thinking-option updates through the session's lifecycle lane.
    pub async fn set_thinking(
        self: &Arc<Self>,
        agent_id: &str,
        thinking: Option<String>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_thinking_checked(agent_id, thinking, None).await
    }

    /// Serializes thinking-option updates with optional `expected_provider` stale-session guard.
    pub async fn set_thinking_checked(
        self: &Arc<Self>,
        agent_id: &str,
        thinking: Option<String>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        let normalized = thinking
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                thinking: Some(normalized),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Normalizes legacy options (`fast_mode` -> `service_tier`) and applies them on the
    /// session's lifecycle lane.
    pub async fn apply_options(
        self: &Arc<Self>,
        agent_id: &str,
        options: BTreeMap<String, Value>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_options_checked(agent_id, options, None).await
    }

    /// Normalizes and applies provider options with optional `expected_provider` stale-session guard.
    pub async fn apply_options_checked(
        self: &Arc<Self>,
        agent_id: &str,
        options: BTreeMap<String, Value>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                options: Some(options),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Applies bundled configuration (`model -> mode -> thinking -> options`) atomically/ordered
    /// on the session's lifecycle lane, guarding `expected_provider` and supporting dormant sessions.
    pub async fn apply_agent_config(
        self: &Arc<Self>,
        agent_id: &str,
        patch: AgentConfigPatch,
    ) -> Result<AgentRecord, AgentManagerError> {
        if let Some(ref mode) = patch.mode
            && mode.trim().is_empty()
        {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "invalid_message",
                message: "Mode ID cannot be empty".to_owned(),
            }));
        }
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if record.archived_at.is_some() {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_archived",
                    message: format!("Agent is archived: {agent_id}"),
                }));
            }
            if let Some(ref expected) = patch.expected_provider {
                let expected_canonical = self
                    .snapshots
                    .get_provider(expected)
                    .map(|p| p.provider_id().to_owned())
                    .unwrap_or_else(|| crate::agents::normalize_provider_id(expected).to_owned());
                if expected_canonical != record.provider && expected.trim() != record.provider {
                    return Err(AgentManagerError::Provider(AgentProviderError::Other {
                        code: "stale_provider_session",
                        message: format!(
                            "Cannot update settings for provider '{}' because agent '{agent_id}' is now using '{}'",
                            expected.trim(),
                            record.provider
                        ),
                    }));
                }
            }

            let legacy_provider = self.effective_legacy_options_provider(&record.provider);
            let normalized_options = match patch.options {
                Some(ref raw_opts) => Some(convert_legacy_options(&legacy_provider, raw_opts)?),
                None => None,
            };

            let live = self.live_session(agent_id);
            let mut mutated = false;
            let mut primary_error: Option<AgentManagerError> = None;

            if let Some(model_patch) = patch.model {
                if let Some(ref session) = live
                    && let Some(ref m) = model_patch
                    && let Err(err) = session.set_model(m.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.model = model_patch;
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(mode_id) = patch.mode
            {
                let trimmed_mode = mode_id.trim().to_owned();
                if let Some(ref session) = live
                    && let Err(err) = session.set_mode(trimmed_mode.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.mode = Some(trimmed_mode);
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(thinking_patch) = patch.thinking
            {
                if let Some(ref session) = live
                    && let Err(err) = session.set_thinking(thinking_patch.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.thinking = thinking_patch;
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(opts) = normalized_options
                && !opts.is_empty()
            {
                if let Some(ref session) = live
                    && let Err(err) = session.apply_options(opts.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    for (k, v) in opts {
                        if v.is_null() {
                            record.provider_options.remove(&k);
                        } else {
                            record.provider_options.insert(k, v);
                        }
                    }
                    mutated = true;
                }
            }

            if mutated {
                record.updated_at = now_iso();
                self.save_agent_record(&record)?;
                self.emit(AgentManagerEvent::AgentUpdated {
                    agent: Box::new(record.clone()),
                });
            }

            if let Some(err) = primary_error {
                return Err(err);
            }
            Ok(record)
        })
        .await
    }

    /// Executes an append-only Rewind (`{ seq, retire_from_seq }`) without deleting rows.
    pub async fn rewind_agent(
        self: &Arc<Self>,
        agent_id: &str,
        retire_from_seq: u64,
        scope: RewindScope,
    ) -> Result<(RewindResult, TimelineRetirement), AgentManagerError> {
        let session = self.ensure_runtime_session(agent_id).await?;
        let provider_res = session.rewind(retire_from_seq, scope).await?;
        if let Some(persisted) = session.describe_persistence() {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
        let retirement = self
            .timeline
            .rewind(&TimelineScope::root(agent_id), retire_from_seq)?;
        self.emit(AgentManagerEvent::TimelineRewind {
            agent_id: agent_id.to_owned(),
            retirement,
            scope,
        });
        Ok((provider_res, retirement))
    }

    pub(super) fn clear_pending_permissions_for_agent(&self, agent_id: &str, reason: &str) {
        let cleared: Vec<String> = {
            let mut guard = self
                .pending_permissions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .remove(agent_id)
                .map(|m| m.into_keys().collect())
                .unwrap_or_default()
        };
        for pid in cleared {
            self.emit(AgentManagerEvent::PermissionResolved {
                agent_id: agent_id.to_owned(),
                permission_id: pid,
                option_id: None,
                cancelled: true,
                auto_denied_for_steer: false,
                message: Some(reason.to_owned()),
            });
        }
    }
}

pub(super) fn is_human_prompt(prompt: &AgentPromptInput) -> bool {
    if prompt.source_agent_id.is_some() {
        return false;
    }
    if let Some(kind) = prompt
        .author
        .as_ref()
        .and_then(|a| a.get("kind"))
        .and_then(Value::as_str)
    {
        return !matches!(
            kind,
            "heartbeat" | "automation" | "schedule" | "system" | "agent"
        );
    }
    true
}

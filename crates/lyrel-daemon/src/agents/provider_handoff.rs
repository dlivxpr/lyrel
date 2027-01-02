//! In-session **Provider** hot switching and curated context handoff generation.

use std::sync::Arc;

use rusqlite::params;
use serde_json::{Value, json};

use super::manager::{AgentManager, now_iso};
use super::model::{
    AgentConfigPatch, AgentManagerError, AgentManagerEvent, AgentPromptInput, AgentProviderError,
    AgentRecord, AgentStatus, SwitchAgentProviderInput, SwitchProviderAndSendOutcome,
    convert_legacy_options,
};
use super::turn_coordinator::is_human_prompt;
use crate::agent_queue::{EnqueueMessageInput, QueueError, QueuedMessage};
use crate::agent_timeline::{TimelineFetchDirection, TimelineFetchOptions, TimelineScope};

impl AgentManager {
    /// Switches an existing agent session to another provider on the lifecycle lane:
    /// - Validates target provider availability/enablement, idle/interrupt & pending permissions.
    /// - Builds a bounded `<chat-history-summary>` handoff from recent timeline items.
    /// - Starts the new provider session before closing the old runtime (atomic rollback on failure).
    /// - Appends a durable `provider_switch` timeline marker and schedules handoff attachment
    ///   injection on the first prompt sent to the new provider session.
    pub async fn switch_agent_provider(
        self: &Arc<Self>,
        agent_id: &str,
        input: SwitchAgentProviderInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if record.archived_at.is_some() {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_archived",
                    message: format!("Agent is archived: {agent_id}"),
                }));
            }

            let target_client = self
                .snapshots
                .get_provider(&input.to_provider)
                .ok_or_else(|| AgentProviderError::Unavailable(input.to_provider.clone()))?;
            let to_provider = target_client.provider_id().to_owned();
            if to_provider == record.provider {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "already_on_provider",
                    message: format!("Agent '{agent_id}' is already using provider '{to_provider}'"),
                }));
            }
            if !self.snapshots.effective_enabled(target_client.as_ref())
                || !target_client.is_available().await
            {
                return Err(AgentManagerError::Provider(AgentProviderError::Unavailable(
                    to_provider,
                )));
            }

            let is_running = self.has_active_run(agent_id)
                || self.runtime_status(agent_id) == Some(AgentStatus::Running);
            if is_running && !input.interrupt_running {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_busy",
                    message: format!("Cannot switch provider while agent '{agent_id}' is running"),
                }));
            }

            let pending_perms = self.pending_permissions(agent_id);
            if !pending_perms.is_empty() && !input.clear_pending_permissions {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "pending_permissions",
                    message: format!(
                        "Cannot switch provider while agent '{agent_id}' has pending permission requests"
                    ),
                }));
            }

            if is_running && input.interrupt_running {
                let _ = self.interrupt_agent(agent_id).await?;
            }

            let legacy_provider = self.effective_legacy_options_provider(&to_provider);
            let prefs = self.resolved_provider_preferences(&to_provider);
            let mut raw_opts = prefs.provider_options;
            if let Some(ref opts) = input.provider_options {
                raw_opts.extend(opts.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            let mut normalized_opts = convert_legacy_options(&legacy_provider, &raw_opts)?;
            normalized_opts.retain(|_, v| !v.is_null());

            let next_model = input
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(prefs.default_model);
            let next_mode = input
                .mode_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| {
                    self.default_mode_for_provider_with_prefs(
                        &to_provider,
                        prefs.default_mode.as_deref(),
                    )
                });
            let next_thinking = input
                .thinking_option_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(prefs.default_thinking);

            let mut target_record = record.clone();
            target_record.provider = to_provider.clone();
            target_record.model = next_model.clone();
            target_record.mode = next_mode;
            target_record.thinking = next_thinking;
            target_record.provider_options = normalized_opts;

            let (handoff_text, handoff_summary) =
                self.build_provider_switch_handoff(&record, &to_provider)?;
            let from_provider = record.provider.clone();
            let from_model = record.model.clone();
            let from_session_id = self
                .load_current_persistence_handle(agent_id)?
                .map(|h| h.session_id);

            // Create the new session BEFORE tearing down the old live runtime so a failure
            // keeps the existing session, persistence handle, and MCP token intact.
            let target_session = self
                .start_provider_session_inner(&target_record, None, false, false)
                .await?;

            if input.clear_pending_permissions && !pending_perms.is_empty() {
                let cleared = {
                    let mut guard = self
                        .pending_permissions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard
                        .remove(agent_id)
                        .map(|m| m.into_keys().collect::<Vec<_>>())
                        .unwrap_or_default()
                };
                for pid in cleared {
                    self.emit(AgentManagerEvent::PermissionResolved {
                        agent_id: agent_id.to_owned(),
                        permission_id: pid,
                        option_id: None,
                        cancelled: true,
                        auto_denied_for_steer: false,
                        message: Some("Cleared due to provider switch".to_owned()),
                    });
                }
            }

            self.stop_runtime(agent_id).await;
            let target_paseo_tools = target_record
                .provider_options
                .get("paseoTools")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if target_client.supports_native_paseo_tools() || !target_paseo_tools {
                self.mcp_tokens.revoke_agent(agent_id);
            } else {
                self.mcp_tokens.commit_staged_agent(agent_id);
            }
            let target_persistence = target_session.describe_persistence();
            if let Some(ref persisted) = target_persistence {
                let _ = self.save_persistence_handle(agent_id, persisted);
            }
            let to_session_id = target_persistence
                .as_ref()
                .map(|p| p.session_id.clone())
                .or_else(|| Some(target_session.session_id().to_owned()));

            let marker_item = json!({
                "type": "provider_switch",
                "fromProvider": from_provider,
                "toProvider": to_provider,
                "fromModel": from_model,
                "toModel": next_model,
                "fromSessionId": from_session_id,
                "toSessionId": to_session_id,
                "context": handoff_summary,
            });
            self.append_timeline_item(agent_id, &to_provider, marker_item, None, false, None)?;

            let now = now_iso();
            target_record.status = AgentStatus::Idle;
            target_record.pending_handoff = handoff_text;
            target_record.updated_at = now.clone();
            target_record.last_activity_at = Some(now);
            self.save_agent_record(&target_record)?;

            self.install_runtime(agent_id, target_session);
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(target_record.clone()),
            });
            self.emit(AgentManagerEvent::AgentStatus {
                agent_id: agent_id.to_owned(),
                status: AgentStatus::Idle,
            });
            self.sync_agent_directory_entry(&target_record);

            Ok(target_record)
        })
        .await
    }

    /// Enqueues a compound provider switch + prompt onto `agent_id`'s persistent message queue.
    pub fn enqueue_provider_switch_prompt(
        &self,
        agent_id: &str,
        switch_input: SwitchAgentProviderInput,
        prompt: AgentPromptInput,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "agent_archived",
                message: format!("Agent is archived: {agent_id}"),
            }));
        }
        let switch_json = serde_json::to_string(&switch_input)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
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
        let id_json = serde_json::to_string(&queued.id)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let rid = agent_id.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_message_queue_items
                 SET provider_switch_json = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![switch_json, rid, id_json],
            )?;
            Ok(())
        })?;
        if self.is_agent_held(agent_id) {
            self.queues.set_held(agent_id, true)?;
        }
        self.push_queue_sync(agent_id, Some(&queued), None);
        Ok(queued)
    }

    /// Executes or queues a compound `switch_agent_provider` + `send_message` request.
    pub async fn switch_provider_and_send(
        self: &Arc<Self>,
        agent_id: &str,
        switch_input: SwitchAgentProviderInput,
        prompt: AgentPromptInput,
        active_turn_behavior: Option<&str>,
    ) -> Result<SwitchProviderAndSendOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "agent_archived",
                message: format!("Agent is archived: {agent_id}"),
            }));
        }

        let is_running = self.has_active_run(agent_id)
            || self.runtime_status(agent_id) == Some(AgentStatus::Running);
        let has_waiting_queue = !self.queues.list(agent_id)?.is_empty();
        let should_queue = match active_turn_behavior {
            Some("queue") => is_running || has_waiting_queue || self.is_agent_held(agent_id),
            Some("interrupt") => false,
            _ => has_waiting_queue,
        };

        if should_queue {
            let queued = self.enqueue_provider_switch_prompt(agent_id, switch_input, prompt)?;
            return Ok(SwitchProviderAndSendOutcome::Queued {
                agent: Box::new(record),
                item: Box::new(queued),
            });
        }

        let updated_agent = match self
            .switch_agent_provider(agent_id, switch_input.clone())
            .await
        {
            Ok(agent) => agent,
            Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "already_on_provider",
                ..
            })) => {
                let patch = AgentConfigPatch {
                    model: switch_input
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| Some(s.to_owned())),
                    mode: switch_input
                        .mode_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    thinking: switch_input
                        .thinking_option_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| Some(s.to_owned())),
                    options: switch_input.provider_options.clone(),
                    expected_provider: Some(switch_input.to_provider.clone()),
                };
                if patch.model.is_some()
                    || patch.mode.is_some()
                    || patch.thinking.is_some()
                    || patch.options.is_some()
                {
                    self.apply_agent_config(agent_id, patch).await?
                } else {
                    record
                }
            }
            Err(err) => return Err(err),
        };

        let mut updated = updated_agent.clone();
        let now = now_iso();
        if is_human_prompt(&prompt) {
            updated.last_user_message_at = Some(now.clone());
        }
        updated.last_activity_at = Some(now.clone());
        updated.updated_at = now;
        self.save_agent_record(&updated)?;

        let turn_id = self
            .replace_run_in_foreground_lane(agent_id, prompt)
            .await?;
        Ok(SwitchProviderAndSendOutcome::Started {
            agent: Box::new(updated),
            turn_id,
        })
    }

    pub(super) fn peek_next_provider_switch(
        &self,
        agent_id: &str,
    ) -> Result<Option<(String, SwitchAgentProviderInput)>, AgentManagerError> {
        let rid = agent_id.to_owned();
        let row_opt: Option<(String, Option<String>)> = self.db.read(move |conn| {
            match conn.query_row(
                "SELECT id_json, provider_switch_json
                 FROM agent_message_queue_items
                 WHERE recipient_id = ?1
                 ORDER BY seq ASC
                 LIMIT 1",
                params![rid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ) {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(err) => Err(err.into()),
            }
        })?;
        let Some((id_json, Some(sw_json))) = row_opt else {
            return Ok(None);
        };
        let item_id = serde_json::from_str::<String>(&id_json).unwrap_or(id_json);
        let parsed = serde_json::from_str::<SwitchAgentProviderInput>(&sw_json).ok();
        Ok(parsed.map(|sw| (item_id, sw)))
    }

    pub(super) fn build_provider_switch_handoff(
        &self,
        record: &AgentRecord,
        to_provider: &str,
    ) -> Result<(Option<String>, Value), AgentManagerError> {
        const HANDOFF_TAIL_LIMIT: usize = 80;
        const MAX_HANDOFF_CONTEXT_CHARS: usize = 16_000;
        const OMITTED_MARKER: &str = "[Earlier chat history omitted]\n";

        let page = self.timeline.fetch_page(
            &TimelineScope::root(&record.id),
            &TimelineFetchOptions {
                direction: TimelineFetchDirection::Tail,
                cursor: None,
                limit: Some(HANDOFF_TAIL_LIMIT),
                whole_turns: false,
                supports_rewind_operations: true,
            },
        )?;

        let mut curated: Vec<String> = Vec::new();
        let mut has_non_switch_row = false;
        for row in &page.rows {
            let item_type = row.item.get("type").and_then(Value::as_str).unwrap_or("");
            match item_type {
                "user_message" => {
                    let text = row
                        .item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if !text.is_empty() {
                        has_non_switch_row = true;
                        curated.push(format!("[User] {text}"));
                    }
                }
                "assistant_message" => {
                    let text = row
                        .item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if !text.is_empty() {
                        has_non_switch_row = true;
                        curated.push(format!("[Assistant] {text}"));
                    }
                }
                "tool_call" => {
                    let title = row
                        .item
                        .get("title")
                        .or_else(|| row.item.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("tool");
                    let status = row
                        .item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    has_non_switch_row = true;
                    curated.push(format!("[Tool] {title} ({status})"));
                }
                "provider_switch" => {
                    let fp = row
                        .item
                        .get("fromProvider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let tp = row
                        .item
                        .get("toProvider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !fp.is_empty() && !tp.is_empty() {
                        curated.push(format!("[Switched provider: {fp} -> {tp}]"));
                    }
                }
                _ => {}
            }
        }

        if (!has_non_switch_row || curated.is_empty()) && !page.has_older {
            return Ok((
                None,
                json!({
                    "includedItems": 0,
                    "truncated": false,
                    "charCount": 0,
                    "budgetChars": MAX_HANDOFF_CONTEXT_CHARS,
                }),
            ));
        }

        let mut header_lines = vec![format!(
            "Chat history from this Lyrel conversation before switching from {} to {}.",
            record.provider, to_provider
        )];
        if let Some(ref title) = record.title {
            let trimmed = title.trim();
            if !trimmed.is_empty() {
                let capped: String = trimmed.chars().take(1_000).collect();
                header_lines.push(format!("Conversation: {capped}"));
            }
        }
        let cwd_trimmed = record.cwd.trim();
        if !cwd_trimmed.is_empty() {
            let capped: String = cwd_trimmed.chars().take(1_000).collect();
            header_lines.push(format!("Directory: {capped}"));
        }
        let prefix_header = format!("<chat-history-summary>\n{}\n\n", header_lines.join("\n"));
        let suffix_footer = "\n</chat-history-summary>";
        let body_budget = MAX_HANDOFF_CONTEXT_CHARS
            .saturating_sub(prefix_header.chars().count() + suffix_footer.chars().count());

        let has_older = page.has_older;
        let full_joined = curated.join("\n");
        let full_prefix = if has_older { OMITTED_MARKER } else { "" };
        let (body, included_items, char_budget_truncated) =
            if full_prefix.chars().count() + full_joined.chars().count() <= body_budget {
                (format!("{full_prefix}{full_joined}"), curated.len(), false)
            } else {
                let mut selected: Vec<String> = Vec::new();
                let mut remaining = body_budget.saturating_sub(OMITTED_MARKER.chars().count());
                for entry in curated.iter().rev() {
                    let entry_chars = entry.chars().count();
                    let sep_cost = usize::from(!selected.is_empty());
                    if entry_chars + sep_cost > remaining {
                        if selected.is_empty() && remaining > 0 {
                            let truncated: String = entry.chars().take(remaining).collect();
                            selected.push(truncated);
                        }
                        break;
                    }
                    selected.push(entry.clone());
                    remaining = remaining.saturating_sub(entry_chars + sep_cost);
                }
                selected.reverse();
                let count = selected.len();
                (
                    format!("{OMITTED_MARKER}{}", selected.join("\n")),
                    count,
                    true,
                )
            };

        let wrapped = format!("{prefix_header}{body}{suffix_footer}");
        let char_count = wrapped.chars().count();
        let mut omitted_reasons: Vec<&str> = Vec::new();
        if has_older {
            omitted_reasons.push("tail_window_limit");
        }
        if char_budget_truncated {
            omitted_reasons.push("char_budget");
        }
        let mut summary = json!({
            "includedItems": included_items,
            "truncated": !omitted_reasons.is_empty(),
            "charCount": char_count,
            "budgetChars": MAX_HANDOFF_CONTEXT_CHARS,
        });
        if !omitted_reasons.is_empty() {
            summary["omittedReasons"] = json!(omitted_reasons);
        }
        Ok((Some(wrapped), summary))
    }
}

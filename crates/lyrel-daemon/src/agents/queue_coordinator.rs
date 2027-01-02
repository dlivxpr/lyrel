//! Persistent message queue operations, hold state, queue draining, and sync projections.

use std::sync::Arc;

use lyrel_protocol::session::sync::AgentQueueMeta;
use serde_json::Value;

use super::manager::AgentManager;
use super::model::{
    AgentConfigPatch, AgentManagerError, AgentManagerEvent, AgentPromptInput, AgentProviderError,
    AgentStatus,
};
use crate::agent_queue::{AgentMessageQueueStore, QueuedMessage};

impl AgentManager {
    /// Lists queued messages for `agent_id`.
    pub fn list_queue(&self, agent_id: &str) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        Ok(self.queues.list(agent_id)?)
    }

    /// Withdraws a queued message and updates `agent_queue_sync`.
    pub fn withdraw_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
    ) -> Result<bool, AgentManagerError> {
        let removed = self.queues.withdraw(agent_id, item_id)?;
        if removed {
            self.push_queue_sync(agent_id, None, Some(item_id));
        }
        Ok(removed)
    }

    /// Promotes a queued message to next position and updates `agent_queue_sync`.
    pub fn promote_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let promoted = self.queues.promote(agent_id, item_id)?;
        let agent_held = self.is_agent_held(agent_id);
        if agent_held {
            // Keep the agent's held barrier intact until the user explicitly resumes.
            self.queues.set_held(agent_id, true)?;
        }
        self.push_queue_sync(agent_id, Some(&promoted), None);
        Ok(promoted)
    }

    /// Updates a queued message's text in place while preserving `id`, `seq`, and `held`.
    pub fn edit_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
        text: String,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let edited = self.queues.edit_text(agent_id, item_id, text)?;
        self.push_queue_sync(agent_id, Some(&edited), None);
        Ok(edited)
    }

    /// Moves a queued message `"up"` or `"down"` by swapping `seq` while preserving `held`.
    pub fn reorder_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
        direction: &str,
    ) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        let items = self.queues.reorder(agent_id, item_id, direction)?;
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            for item in &items {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
        }
        let held = self.is_agent_held(agent_id) || items.iter().any(|m| m.held);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held,
        });
        Ok(items)
    }

    /// Resumes a `held` queue by clearing `held = false` on all queued items for `agent_id`.
    pub fn resume_queue(&self, agent_id: &str) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        self.queues.set_held(agent_id, false)?;
        let items = self.queues.list(agent_id)?;
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            for item in &items {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
        }
        self.set_agent_held_state(agent_id, false);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held: false,
        });
        Ok(items)
    }

    /// If `agent_id` is NOT `held` and NOT currently running, atomically pops the next
    /// queued item and starts it in the foreground lane (executing any attached `provider_switch`).
    pub fn drain_next_if_idle<'a>(
        self: &'a Arc<Self>,
        agent_id: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<String>, AgentManagerError>> + Send + 'a,
        >,
    > {
        Box::pin(async move {
            if self.is_agent_held(agent_id) {
                return Ok(None);
            }
            if self.runtime_status(agent_id) == Some(AgentStatus::Running) {
                return Ok(None);
            }
            let pending_switch = self.peek_next_provider_switch(agent_id)?;
            let Some(next) = self.queues.pop_next_if_unheld(agent_id)? else {
                return Ok(None);
            };
            self.push_queue_sync(agent_id, None, Some(&next.id));
            if let Some((expected_id, sw)) = pending_switch
                && expected_id == next.id
            {
                match self.switch_agent_provider(agent_id, sw.clone()).await {
                    Ok(_) => {}
                    Err(AgentManagerError::Provider(AgentProviderError::Other {
                        code: "already_on_provider",
                        ..
                    })) => {
                        let patch = AgentConfigPatch {
                            model: sw
                                .model
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| Some(s.to_owned())),
                            mode: sw
                                .mode_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned),
                            thinking: sw
                                .thinking_option_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| Some(s.to_owned())),
                            options: sw.provider_options.clone(),
                            expected_provider: Some(sw.to_provider.clone()),
                        };
                        if patch.model.is_some()
                            || patch.mode.is_some()
                            || patch.thinking.is_some()
                            || patch.options.is_some()
                        {
                            self.apply_agent_config(agent_id, patch).await?;
                        }
                    }
                    Err(err) => {
                        self.queues.set_held(agent_id, true)?;
                        self.set_agent_held_state(agent_id, true);
                        return Err(err);
                    }
                }
            }
            let source_agent_id = next
                .source
                .as_ref()
                .and_then(|v| v.get("agentId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let prompt = AgentPromptInput {
                text: next.text,
                client_message_id: Some(next.id),
                attachments: next.attachments,
                source_agent_id,
                author: next.author,
            };
            let turn_id = self
                .replace_run_in_foreground_lane(agent_id, prompt)
                .await?;
            Ok(Some(turn_id))
        })
    }

    /// Returns whether `agent_id`'s queue is currently held.
    pub fn is_agent_held(&self, agent_id: &str) -> bool {
        if self
            .held_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        self.queues
            .list(agent_id)
            .map(|items| items.iter().any(|m| m.held))
            .unwrap_or(false)
    }

    pub(super) fn set_agent_held_state(&self, agent_id: &str, held: bool) {
        let any_held = {
            let mut map = self.held_by_agent.lock().unwrap_or_else(|e| e.into_inner());
            if held {
                map.insert(agent_id.to_owned(), true);
            } else {
                map.remove(agent_id);
            }
            map.values().any(|&v| v)
        };
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            qsync.set_meta(AgentQueueMeta { held: any_held });
        }
    }

    pub(super) fn push_queue_sync(
        &self,
        agent_id: &str,
        upsert: Option<&QueuedMessage>,
        remove_id: Option<&str>,
    ) {
        let held = self.is_agent_held(agent_id);
        let any_held = {
            let mut map = self.held_by_agent.lock().unwrap_or_else(|e| e.into_inner());
            if held {
                map.insert(agent_id.to_owned(), true);
            }
            map.values().any(|&v| v)
        };
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            if let Some(item) = upsert {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
            if let Some(id) = remove_id {
                qsync.remove_with_update(id, None);
            }
            qsync.set_meta(AgentQueueMeta { held: any_held });
        }
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held,
        });
    }
}

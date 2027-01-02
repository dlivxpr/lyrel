//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::engine_dispatch::{
    ENGINE_TIMELINE_LISTENERS, engine_now_ms, ensure_engine_pump, maybe_prune_thread_mailbox,
    merge_payload_preserving_reserved,
};
use crate::runtime::host_registry::{OwnedSubscriptionRecord, core};
use crate::runtime::send_host_rpc;
use crate::timeline_reducer::{
    COALESCE_DEFAULT_MS, PANE_FIND_LIMITATION_NOTE, PageMergeMode, PaneFindResultDto,
    TimelineBatchDto, TimelineReducerCore,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Subscribes to Rust-coalesced (`16–32ms`) timeline updates for `agent_id`.
    /// Registers an `owned_subscription` so reconnect automatically restores it.
    pub(super) fn subscribe_timeline_reduced_impl(
        &self,
        agent_id: String,
        coalesce_window_ms: Option<u64>,
        listener: Callback<TimelineBatchDto>,
    ) -> Result<Stop, String> {
        ensure_engine_pump();
        let rt = core();
        let sub_key = rt.next_id.fetch_add(1, Ordering::Relaxed);
        let window_ms = coalesce_window_ms.unwrap_or(COALESCE_DEFAULT_MS);
        {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&self.host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{}'", self.host_id),
                    false,
                )
            })?;
            entry.subscriptions.insert(
                sub_key,
                OwnedSubscriptionRecord {
                    sub_key,
                    kind: "timeline".to_owned(),
                    target: agent_id.clone(),
                },
            );
        }
        let reducer_key = (self.host_id.clone(), agent_id.clone());
        {
            let mut refs = rt
                .timeline_reducer_refs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *refs.entry(reducer_key.clone()).or_insert(0) += 1;
        }
        {
            let mut reducers = rt
                .timeline_reducers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            reducers
                .entry(reducer_key)
                .or_insert_with(|| TimelineReducerCore::new(agent_id.clone(), window_ms));
        }
        let host_id_owned = self.host_id.clone();
        let agent_id_owned = agent_id.clone();
        ENGINE_TIMELINE_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(sub_key, (host_id_owned, agent_id_owned, listener));
        });

        let cleanup_host_id = self.host_id.clone();
        let cleanup_agent_id = agent_id;
        Ok(Stop::new(move || {
            let removed_local =
                ENGINE_TIMELINE_LISTENERS.with(|map| map.borrow_mut().remove(&sub_key).is_some());
            {
                let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&cleanup_host_id) {
                    entry.subscriptions.remove(&sub_key);
                }
            }
            if removed_local {
                let key = (cleanup_host_id, cleanup_agent_id);
                let should_drop_reducer = {
                    let mut refs = core()
                        .timeline_reducer_refs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match refs.get_mut(&key) {
                        Some(count) if *count > 1 => {
                            *count -= 1;
                            false
                        }
                        Some(_) => {
                            refs.remove(&key);
                            true
                        }
                        None => false,
                    }
                };
                if should_drop_reducer {
                    let mut reducers = core()
                        .timeline_reducers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    reducers.remove(&key);
                }
            }
            maybe_prune_thread_mailbox();
        }))
    }

    /// Merges a fetched timeline page (`"replace"`, `"prepend"`, or `"resync"`) through
    /// the single Rust-owned `TimelineReducer` for `agent_id`.
    pub(super) fn apply_timeline_page_impl(
        &self,
        agent_id: String,
        page: Value,
        mode: String,
    ) -> Result<TimelineBatchDto, String> {
        let merge_mode = match mode.as_str() {
            "replace" => PageMergeMode::Replace,
            "prepend" => PageMergeMode::Prepend,
            "resync" => PageMergeMode::Resync,
            other => {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid page merge mode '{other}'"),
                    false,
                ));
            }
        };
        let now_ms = engine_now_ms();
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let reducer = reducers
            .entry((self.host_id.clone(), agent_id.clone()))
            .or_insert_with(|| TimelineReducerCore::new(agent_id, COALESCE_DEFAULT_MS));
        Ok(reducer.apply_page(&page, merge_mode, now_ms))
    }

    /// Creates a new agent session on this host.
    pub(super) async fn create_agent_impl(
        this: Instance<Self>,
        config: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.create.request", "config": config }),
            false,
            15_000,
        )
        .await
    }

    /// Lists agent sessions on this host.
    pub(super) async fn list_agents_impl(
        this: Instance<Self>,
        include_background: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fetch_agents_request",
                "includeBackground": include_background.unwrap_or(false),
                "includeInternal": include_internal.unwrap_or(false),
            }),
            true,
            10_000,
        )
        .await
    }

    /// Fetches a paginated timeline page for `agent_id` (`tail`, `before`, or `after`).
    pub(super) async fn fetch_timeline_impl(
        this: Instance<Self>,
        agent_id: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "fetch_agent_timeline_request",
            "agentId": agent_id,
        });
        if let Some(opts) = options {
            merge_payload_preserving_reserved(&mut msg, opts, &["type", "agentId"]);
        }
        send_host_rpc(&host_id, msg, true, 15_000).await
    }

    /// Sends a prompt to an agent session (canonical Paseo `messageId` + `activeTurnBehavior` + compat fields).
    pub(super) async fn send_prompt_impl(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": agent_id,
            "text": "",
            "attachments": [],
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        if let Some(obj) = msg.as_object_mut() {
            if !obj.contains_key("attachments")
                || obj.get("attachments").is_some_and(Value::is_null)
            {
                obj.insert("attachments".to_owned(), Value::Array(Vec::new()));
            }
            if !obj.contains_key("messageId")
                && let Some(cid) = obj.get("clientMessageId").cloned()
            {
                obj.insert("messageId".to_owned(), cid);
            }
            if !obj.contains_key("activeTurnBehavior")
                && let Some(urg) = obj.get("urgency").cloned()
            {
                obj.insert("activeTurnBehavior".to_owned(), urg);
            }
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Steers an active agent turn (`send_agent_message_request` with `activeTurnBehavior: "steer"` and compat `urgency`).
    pub(super) async fn steer_agent_impl(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": agent_id,
            "text": "",
            "attachments": [],
            "urgency": "steer",
            "activeTurnBehavior": "steer",
        });
        merge_payload_preserving_reserved(
            &mut msg,
            payload,
            &["type", "agentId", "urgency", "activeTurnBehavior"],
        );
        if let Some(obj) = msg.as_object_mut() {
            if !obj.contains_key("attachments")
                || obj.get("attachments").is_some_and(Value::is_null)
            {
                obj.insert("attachments".to_owned(), Value::Array(Vec::new()));
            }
            if !obj.contains_key("messageId")
                && let Some(cid) = obj.get("clientMessageId").cloned()
            {
                obj.insert("messageId".to_owned(), cid);
            }
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Interrupts the active agent turn.
    pub(super) async fn interrupt_agent_impl(
        this: Instance<Self>,
        agent_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "cancel_agent_request", "agentId": agent_id }),
            false,
            10_000,
        )
        .await
    }

    /// Executes an agent message queue operation (`list`, `sync`, `edit`, `reorder`, `resume`, `withdraw`/`remove`, `promote`).
    pub(super) async fn queue_operation_impl(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let (msg_type, idempotent, mut msg) = match action.as_str() {
            "list" => (
                "lyrel.queue.list.request".to_owned(),
                true,
                json!({ "type": "lyrel.queue.list.request", "agentId": agent_id }),
            ),
            "sync" => (
                "agent.queue.sync.request".to_owned(),
                true,
                json!({ "type": "agent.queue.sync.request", "args": { "agentId": agent_id } }),
            ),
            "edit" => (
                "lyrel.queue.edit.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.edit.request", "agentId": agent_id }),
            ),
            "reorder" => (
                "lyrel.queue.reorder.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.reorder.request", "agentId": agent_id }),
            ),
            "resume" => (
                "lyrel.queue.resume.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.resume.request", "agentId": agent_id }),
            ),
            "withdraw" | "remove" => (
                "agent.queue.withdraw.request".to_owned(),
                false,
                json!({ "type": "agent.queue.withdraw.request", "agentId": agent_id }),
            ),
            "promote" => (
                "agent.queue.promote.request".to_owned(),
                false,
                json!({ "type": "agent.queue.promote.request", "agentId": agent_id }),
            ),
            other => {
                let tag = format!("agent.queue.{other}.request");
                (
                    tag.clone(),
                    false,
                    json!({ "type": tag, "agentId": agent_id }),
                )
            }
        };
        if msg_type != "agent.queue.sync.request" {
            merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        }
        send_host_rpc(&host_id, msg, idempotent, 10_000).await
    }

    /// Lists read-only provider `child_session` subagent scopes belonging to `agent_id`.
    pub(super) async fn list_subagents_impl(
        this: Instance<Self>,
        agent_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.provider_subagents.list.request", "agentId": agent_id }),
            true,
            10_000,
        )
        .await
    }

    /// Fetches the read-only timeline page of a provider `child_session` subagent scope.
    pub(super) async fn fetch_subagent_timeline_impl(
        this: Instance<Self>,
        agent_id: String,
        subagent_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "agent.provider_subagents.timeline.get.request",
                "agentId": agent_id,
                "subagentId": subagent_id,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Replies to a pending permission approval request (`agent_permission_response` wire contract,
    /// carrying both Lyrel flat fields and Paseo-compatible `response.behavior`).
    pub(super) async fn reply_permission_impl(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent_permission_response",
            "agentId": agent_id,
            "permissionId": request_id,
            "cancelled": false,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId", "permissionId"]);
        if msg.get("response").is_none() {
            let explicit_behavior = msg.get("behavior").and_then(Value::as_str);
            let selected_option = msg
                .get("selectedActionId")
                .or_else(|| msg.get("optionId"))
                .and_then(Value::as_str);
            let cancelled = msg
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_reject = cancelled
                || explicit_behavior == Some("deny")
                || selected_option.is_some_and(|opt| {
                    let lower = opt.to_ascii_lowercase();
                    lower.starts_with("reject") || lower.starts_with("deny") || lower == "cancel"
                });
            let mut compat = serde_json::Map::new();
            compat.insert(
                "behavior".to_owned(),
                Value::String(if is_reject { "deny" } else { "allow" }.to_owned()),
            );
            if let Some(sel) = selected_option {
                compat.insert("selectedActionId".to_owned(), Value::String(sel.to_owned()));
            }
            if let Some(m) = msg.get("message").and_then(Value::as_str) {
                compat.insert("message".to_owned(), Value::String(m.to_owned()));
            }
            if let Some(obj) = msg.as_object_mut() {
                if !obj.contains_key("requestId") {
                    obj.insert("requestId".to_owned(), Value::String(request_id.clone()));
                }
                obj.insert("response".to_owned(), Value::Object(compat));
            }
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Replies to a pending structured question prompt (`agent_permission_response` wire contract,
    /// carrying both Lyrel `answers` and Paseo-compatible `response: { behavior, updatedInput }`).
    pub(super) async fn reply_question_impl(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent_permission_response",
            "agentId": agent_id,
            "permissionId": request_id,
            "cancelled": false,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId", "permissionId"]);
        if msg.get("response").is_none() {
            let cancelled = msg
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut compat = serde_json::Map::new();
            compat.insert(
                "behavior".to_owned(),
                Value::String(if cancelled { "deny" } else { "allow" }.to_owned()),
            );
            if cancelled {
                let reason = msg
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Dismissed by user");
                compat.insert("message".to_owned(), Value::String(reason.to_owned()));
            } else if let Some(arr) = msg.get("answers").and_then(Value::as_array) {
                let mut answer_map = serde_json::Map::new();
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        let skipped = obj.get("skipped").and_then(Value::as_bool).unwrap_or(false);
                        if skipped {
                            continue;
                        }
                        let key = obj
                            .get("id")
                            .or_else(|| obj.get("question"))
                            .and_then(Value::as_str);
                        let val_str = obj
                            .get("value")
                            .or_else(|| obj.get("answer"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                obj.get("values").and_then(Value::as_array).map(|vs| {
                                    vs.iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                            });
                        if let (Some(q), Some(a)) = (key, val_str) {
                            answer_map.insert(q.to_owned(), Value::String(a));
                        }
                    }
                }
                compat.insert(
                    "updatedInput".to_owned(),
                    json!({ "answers": Value::Object(answer_map) }),
                );
            }
            if let Some(obj) = msg.as_object_mut() {
                obj.insert("response".to_owned(), Value::Object(compat));
            }
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Lists recent provider sessions available for import (`fetch_recent_provider_sessions_request`).
    pub(super) async fn fetch_recent_provider_sessions_impl(
        this: Instance<Self>,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "fetch_recent_provider_sessions_request" });
        if let Some(p) = payload {
            merge_payload_preserving_reserved(&mut msg, p, &["type"]);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Imports an existing provider session into a workspace (`import_agent_request`).
    pub(super) async fn import_agent_impl(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "import_agent_request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Rewinds an agent timeline (append-only retirement via `agent.rewind.request` flat wire contract).
    pub(super) async fn rewind_agent_impl(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.rewind.request",
            "agentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Forks an agent session into a new tab or workspace (`agent.fork_context.request` flat wire contract).
    /// Completed-turn forks include `boundarySeq`; live mid-run forks omit boundary fields.
    pub(super) async fn fork_agent_impl(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.fork_context.request",
            "sourceAgentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "sourceAgentId", "agentId"]);
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Manages a same-session Heartbeat reminder (`lyrel.heartbeat.{list,create,update,delete,trigger}.request` flat contract).
    pub(super) async fn manage_heartbeat_impl(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let idempotent = action == "list";
        let mut msg = json!({
            "type": format!("lyrel.heartbeat.{action}.request"),
            "agentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        send_host_rpc(&host_id, msg, idempotent, 10_000).await
    }

    /// Uploads a binary attachment over the daemon's `file-transfer` (`0x10..=0x12`) frames.
    pub(super) async fn upload_attachment_impl(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, file_name, mime_type, bytes);
            Err(feature_unavailable_error(
                "HostApi.uploadAttachment",
                "binary WS upload is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            client_runtime()
                .spawn(async move {
                    conn.upload_file_binary(&file_name, &mime_type, bytes, Duration::from_secs(30))
                        .await
                })
                .await
                .map_err(|err| format!("upload task join error: {err}"))?
        }
    }

    /// Stores an exact `TextView.plainText` string for `item_id` inside the Rust-owned
    /// `TimelineReducer` so `findInPane` emits exact UTF-16 offsets for rendered Markdown.
    pub(super) fn set_pane_find_plain_text_impl(
        &self,
        agent_id: String,
        item_id: String,
        plain_text: String,
    ) {
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let reducer = reducers
            .entry((self.host_id.clone(), agent_id.clone()))
            .or_insert_with(|| TimelineReducerCore::new(agent_id, COALESCE_DEFAULT_MS));
        reducer.set_plain_text_override(&item_id, &plain_text);
    }

    /// Searches across loaded and historical reduced timeline items maintained in `lyrel-native`,
    /// returning UTF-16 `TextViewRange` offsets and wrapped `activeIndex`.
    /// Note: NSH 0.12.0 `TextView.searchMatches` skips code blocks, formulas, and images.
    pub(super) async fn find_in_pane_impl(
        this: Instance<Self>,
        agent_id: String,
        query: String,
        active_index: Option<i64>,
    ) -> Result<PaneFindResultDto, String> {
        let host_id = host_id_from(&this)?;
        let reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(reducer) = reducers.get(&(host_id, agent_id.clone())) {
            Ok(reducer.find_in_pane(&query, active_index))
        } else {
            Ok(PaneFindResultDto {
                agent_id,
                query: query.trim().to_owned(),
                total_matches: 0,
                active_index: None,
                active_item_id: None,
                matches: Vec::new(),
                note: PANE_FIND_LIMITATION_NOTE.to_owned(),
            })
        }
    }

    /// Fetches the host's orchestration skills status snapshot (`agent.skills.get_status.request`).
    pub(super) async fn get_agent_skills_status_impl(
        this: Instance<Self>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.skills.get_status.request" }),
            false,
            10_000,
        )
        .await
    }

    /// Saves the host's orchestration skills selection (`agent.skills.save_selection.request`).
    ///
    /// Returns `{ confirmationRequired: { removals } }` without mutating config when deselections
    /// have not been explicitly confirmed.
    pub(super) async fn save_agent_skills_selection_impl(
        this: Instance<Self>,
        selection: Value,
        confirmed_removals: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.skills.save_selection.request",
            "selection": selection,
        });
        if let Some(removals) = confirmed_removals {
            msg["confirmedRemovals"] = json!(removals);
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Imports a legacy client-side skill selection only if unset on the host
    /// (`agent.skills.import_legacy_selection.request`).
    pub(super) async fn import_legacy_agent_skills_selection_impl(
        this: Instance<Self>,
        selection: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "agent.skills.import_legacy_selection.request",
                "selection": selection,
            }),
            false,
            10_000,
        )
        .await
    }
}

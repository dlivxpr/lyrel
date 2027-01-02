//! QuickJS engine 8ms polling pump, per-thread listener registries, and owned subscription tracking.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

use nsh_core::prelude::*;
use serde_json::Value;

use crate::diff_assembler::DiffStreamEventDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::diff_assembler::normalize_dir_key_cwd;
use crate::dto::automation::{ScriptOutputUpdateDto, ScriptStatusUpdateDto, WorkflowRunSummaryDto};
use crate::dto::browser::BrowserAutomationEventDto;
use crate::dto::fs_transfer::{
    AgentAttentionEventDto, DirectoryWatchUpdateEventDto, TerminalAttentionEventDto,
};
use crate::dto::git_forge::CheckoutStatusUpdateEventDto;
use crate::dto::plugins_auth::{
    AuthenticationAttemptUpdateDto, AuthenticationSourcesUpdateDto, PluginRpcClosedDto,
    PluginRpcEventDto,
};
use crate::dto::speech_voice::VoiceSpeechEventDto;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::host_registry::{OwnedSubscriptionRecord, core};
use crate::runtime::{HostListSnapshot, RuntimeEventDto};
use crate::terminal_bridge::TerminalStreamEventDto;
use crate::timeline_reducer::TimelineBatchDto;

type TimelineListenerEntry = (String, String, Callback<TimelineBatchDto>);
type TerminalListenerEntry = (String, String, Callback<TerminalStreamEventDto>);
type DiffListenerEntry = (String, String, Callback<DiffStreamEventDto>);
type BrowserAutomationListenerEntry = (String, Callback<BrowserAutomationEventDto>);
type ScriptStatusListenerEntry = (String, String, Callback<ScriptStatusUpdateDto>);
type ScriptOutputListenerEntry = (String, String, Callback<ScriptOutputUpdateDto>);
type WorkflowRunListenerEntry = (String, Callback<WorkflowRunSummaryDto>);
type VoiceSpeechListenerEntry = (String, Callback<VoiceSpeechEventDto>);
type PluginRpcEventListenerEntry = (String, Callback<PluginRpcEventDto>);
type PluginRpcClosedListenerEntry = (String, Callback<PluginRpcClosedDto>);
type AuthSourcesUpdateListenerEntry = (String, Callback<AuthenticationSourcesUpdateDto>);
type AuthAttemptUpdateListenerEntry = (String, Callback<AuthenticationAttemptUpdateDto>);
type CheckoutStatusUpdateListenerEntry = Callback<CheckoutStatusUpdateEventDto>;
type DirectoryUpdateListenerEntry = Callback<DirectoryWatchUpdateEventDto>;
type AgentAttentionListenerEntry = Callback<AgentAttentionEventDto>;
type TerminalAttentionListenerEntry = Callback<TerminalAttentionEventDto>;

thread_local! {
    pub(crate) static ENGINE_EVENT_LISTENERS: RefCell<HashMap<u64, Callback<RuntimeEventDto>>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_SUB_LISTENERS: RefCell<HashMap<u64, (String, Callback<Value>)>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_TIMELINE_LISTENERS: RefCell<HashMap<u64, TimelineListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_TERMINAL_LISTENERS: RefCell<HashMap<u64, TerminalListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_DIFF_LISTENERS: RefCell<HashMap<u64, DiffListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_BROWSER_AUTOMATION_LISTENERS: RefCell<HashMap<u64, BrowserAutomationListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_SCRIPT_STATUS_LISTENERS: RefCell<HashMap<u64, ScriptStatusListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_SCRIPT_OUTPUT_LISTENERS: RefCell<HashMap<u64, ScriptOutputListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_WORKFLOW_RUN_LISTENERS: RefCell<HashMap<u64, WorkflowRunListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_VOICE_SPEECH_LISTENERS: RefCell<HashMap<u64, VoiceSpeechListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_PLUGIN_RPC_EVENT_LISTENERS: RefCell<HashMap<u64, PluginRpcEventListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_PLUGIN_RPC_CLOSED_LISTENERS: RefCell<HashMap<u64, PluginRpcClosedListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_AUTH_SOURCES_LISTENERS: RefCell<HashMap<u64, AuthSourcesUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_AUTH_ATTEMPT_LISTENERS: RefCell<HashMap<u64, AuthAttemptUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_CHECKOUT_STATUS_LISTENERS: RefCell<HashMap<u64, CheckoutStatusUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_DIRECTORY_UPDATE_LISTENERS: RefCell<HashMap<u64, DirectoryUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_AGENT_ATTENTION_LISTENERS: RefCell<HashMap<u64, AgentAttentionListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_TERMINAL_ATTENTION_LISTENERS: RefCell<HashMap<u64, TerminalAttentionListenerEntry>> =
        RefCell::new(HashMap::new());
    pub(crate) static ENGINE_PUMP_STARTED: RefCell<bool> = const { RefCell::new(false) };
    pub(crate) static ENGINE_MAILBOX_ID: RefCell<Option<u64>> = const { RefCell::new(None) };
    #[cfg(target_arch = "wasm32")]
    pub(crate) static ENGINE_START_MS: RefCell<u64> = const { RefCell::new(0) };
}

pub(crate) fn current_thread_mailbox_id() -> u64 {
    ENGINE_MAILBOX_ID.with(|cell| {
        if let Some(id) = *cell.borrow() {
            return id;
        }
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        core()
            .mailboxes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id)
            .or_default();
        *cell.borrow_mut() = Some(id);
        id
    })
}

pub(crate) fn enqueue_dispatch_all(item: PendingEngineDispatch) {
    let mut mailboxes = core().mailboxes.lock().unwrap_or_else(|e| e.into_inner());
    for q in mailboxes.values_mut() {
        q.push_back(item.clone());
    }
}

#[derive(Clone)]
pub(crate) enum PendingEngineDispatch {
    RuntimeEvent(RuntimeEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    SubscriptionNotification {
        host_id: String,
        payload: Value,
    },
    #[cfg(not(target_arch = "wasm32"))]
    TerminalStream(TerminalStreamEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    DiffStream(DiffStreamEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    BrowserAutomationRequest(BrowserAutomationEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    ScriptStatusUpdate(ScriptStatusUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    ScriptOutputUpdate(ScriptOutputUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    WorkflowRunUpdate {
        host_id: String,
        run: WorkflowRunSummaryDto,
    },
    #[cfg(not(target_arch = "wasm32"))]
    VoiceSpeechEvent(VoiceSpeechEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    PluginRpcEvent(PluginRpcEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    PluginRpcClosed(PluginRpcClosedDto),
    #[cfg(not(target_arch = "wasm32"))]
    AuthSourcesUpdate(AuthenticationSourcesUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    AuthAttemptUpdate(AuthenticationAttemptUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    CheckoutStatusUpdate(CheckoutStatusUpdateEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    DirectoryUpdate(DirectoryWatchUpdateEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    AgentAttention(AgentAttentionEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    TerminalAttention(TerminalAttentionEventDto),
    SnapshotDirty,
}

pub(crate) fn engine_now_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        ENGINE_START_MS.with(|m| {
            let mut v = m.borrow_mut();
            *v = v.saturating_add(16);
            *v
        })
    }
}

pub(crate) fn try_start_engine_pump_if_needed() {
    let should_start = ENGINE_PUMP_STARTED.with(|flag| !*flag.borrow());
    if should_start {
        ensure_engine_pump();
    }
}

/// Ensures the background pump is running when called from a `#[module]` method with `cx: &mut ModuleCx`.
pub(crate) fn ensure_engine_pump() {
    let _ = current_thread_mailbox_id();
    let already_running = ENGINE_PUMP_STARTED.with(|flag| {
        let mut started = flag.borrow_mut();
        if *started {
            true
        } else {
            *started = true;
            false
        }
    });
    if already_running {
        return;
    }
    spawn(async {
        loop {
            drain_pending_engine_dispatches();
            timer(std::time::Duration::from_millis(8)).await;
        }
    });
}

pub(crate) fn maybe_prune_thread_mailbox() {
    let all_empty = ENGINE_EVENT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SUB_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TIMELINE_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TERMINAL_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_DIFF_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SCRIPT_STATUS_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_WORKFLOW_RUN_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_VOICE_SPEECH_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AUTH_SOURCES_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AUTH_ATTEMPT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_CHECKOUT_STATUS_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AGENT_ATTENTION_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|m| m.borrow().is_empty());
    if !all_empty {
        return;
    }
    ENGINE_MAILBOX_ID.with(|cell| {
        if let Some(id) = cell.borrow_mut().take() {
            core()
                .mailboxes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    });
}

pub(crate) fn merge_payload_preserving_reserved(
    msg: &mut Value,
    payload: Value,
    reserved: &[&str],
) {
    if let Value::Object(map) = payload
        && let Some(obj) = msg.as_object_mut()
    {
        for (k, v) in map {
            if !reserved.contains(&k.as_str()) {
                obj.insert(k, v);
            }
        }
    }
}

pub(crate) fn drain_pending_engine_dispatches() {
    let now_ms = engine_now_ms();
    let maybe_mailbox_id = ENGINE_MAILBOX_ID.with(|cell| *cell.borrow());
    let items: Vec<PendingEngineDispatch> = if let Some(mailbox_id) = maybe_mailbox_id {
        let mut mailboxes = core().mailboxes.lock().unwrap_or_else(|e| e.into_inner());
        mailboxes
            .get_mut(&mailbox_id)
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut snapshot_dirty = false;
    for item in items {
        match item {
            PendingEngineDispatch::RuntimeEvent(evt) => {
                ENGINE_EVENT_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(evt.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::SubscriptionNotification { host_id, payload } => {
                ENGINE_SUB_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &host_id {
                            cb.post(payload.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::TerminalStream(ev) => {
                ENGINE_TERMINAL_LISTENERS.with(|map| {
                    for (sub_host, sub_term, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id
                            && (sub_term == "*" || sub_term == &ev.terminal_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::DiffStream(ev) => {
                let ev_cwd_norm = normalize_dir_key_cwd(&ev.cwd);
                ENGINE_DIFF_LISTENERS.with(|map| {
                    for (sub_host, sub_cwd, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_cwd == "*" || sub_cwd == &ev_cwd_norm) {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::BrowserAutomationRequest(ev) => {
                ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::ScriptStatusUpdate(ev) => {
                ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
                    for (sub_host, sub_ws, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_ws == "*" || sub_ws == &ev.workspace_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::ScriptOutputUpdate(ev) => {
                ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
                    for (sub_host, sub_ws, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_ws == "*" || sub_ws == &ev.workspace_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::WorkflowRunUpdate { host_id, run } => {
                ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &host_id {
                            cb.post(run.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::VoiceSpeechEvent(ev) => {
                ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::PluginRpcEvent(ev) => {
                ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::PluginRpcClosed(ev) => {
                ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AuthSourcesUpdate(ev) => {
                ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AuthAttemptUpdate(ev) => {
                ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::CheckoutStatusUpdate(ev) => {
                ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::DirectoryUpdate(ev) => {
                ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AgentAttention(ev) => {
                ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::TerminalAttention(ev) => {
                ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            PendingEngineDispatch::SnapshotDirty => {
                snapshot_dirty = true;
            }
        }
    }

    // Emit at most one coalesced TimelineBatchDto per (host_id, agent_id) whose 16-32ms window elapsed.
    let due_batches: Vec<(String, String, TimelineBatchDto)> = {
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for ((host_id, agent_id), reducer) in reducers.iter_mut() {
            if let Some(batch) = reducer.flush_if_due(now_ms) {
                out.push((host_id.clone(), agent_id.clone(), batch));
            }
        }
        out
    };
    if !due_batches.is_empty() {
        ENGINE_TIMELINE_LISTENERS.with(|map| {
            let borrowed = map.borrow();
            for (host_id, agent_id, batch) in due_batches {
                for (sub_host, sub_agent, cb) in borrowed.values() {
                    if sub_host == &host_id && sub_agent == &agent_id {
                        cb.post(batch.clone());
                    }
                }
            }
        });
    }

    if snapshot_dirty {
        global::<HostListSnapshot>().set(core().snapshot());
    }
}

pub(crate) fn register_owned_subscription(
    host_id: &str,
    kind: &str,
    target: &str,
    listener: Callback<Value>,
) -> Result<Stop, String> {
    ensure_engine_pump();
    let rt = core();
    let sub_key = rt.next_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        entry.subscriptions.insert(
            sub_key,
            OwnedSubscriptionRecord {
                sub_key,
                kind: kind.to_owned(),
                target: target.to_owned(),
            },
        );
    }
    ENGINE_SUB_LISTENERS.with(|map| {
        map.borrow_mut()
            .insert(sub_key, (host_id.to_owned(), listener));
    });

    let cleanup_host_id = host_id.to_owned();
    Ok(Stop::new(move || {
        ENGINE_SUB_LISTENERS.with(|map| {
            map.borrow_mut().remove(&sub_key);
        });
        let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&cleanup_host_id) {
            entry.subscriptions.remove(&sub_key);
        }
        drop(guard);
        maybe_prune_thread_mailbox();
    }))
}

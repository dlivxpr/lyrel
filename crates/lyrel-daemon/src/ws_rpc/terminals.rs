//! WebSocket handler wiring all `10` inbound / `9` outbound Terminal Session RPCs,
//! `lyrel.terminal_profile.*` / `lyrel.terminal.*` extension RPCs, `0x01`–`0x08` binary frame
//! multiplexing, per-client `5ms` leading+trailing coalescing, and chunked/legacy replay delivery.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lyrel_protocol::binary::terminal::{
    TerminalFrameError, TerminalResizeIntent, TerminalStreamFrame, TerminalStreamOpcode,
    decode_terminal_resize_payload, decode_terminal_stream_frame, encode_terminal_stream_frame,
};
use lyrel_protocol::capabilities::TerminalReplayMode;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::terminals::{
    TerminalClientMessage, TerminalCommandOutputResponsePayload, TerminalExtensionsInbound,
    TerminalExtensionsOutbound, TerminalsInbound, TerminalsOutbound, decode_extension_inbound,
};
use lyrel_terminal_worker::coalescer::TerminalOutputCoalescer;
use lyrel_terminal_worker::framing::{FrameKind, PtyBinaryFrame};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::authorization::{
    AuthorizationService, InboundOperation, ResourceTarget, SessionAuthorization,
};
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::terminal_profiles::TerminalProfile;
use crate::terminal_service::{CreateDaemonTerminalParams, ReplayStreamItem, TerminalDaemonEvent};

#[derive(Clone, Default)]
struct ListFilter {
    cwd: Option<String>,
    workspace_id: Option<String>,
}

impl ListFilter {
    fn normalize_cwd(raw: &str) -> String {
        let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            raw.to_owned()
        };
        if cfg!(windows) {
            let mut s = stripped.replace('/', r"\");
            while s.len() > 3 && s.ends_with('\\') {
                s.pop();
            }
            s
        } else {
            let mut s = stripped;
            while s.len() > 1 && s.ends_with('/') {
                s.pop();
            }
            s
        }
    }

    fn matches(&self, cwd: Option<&str>, workspace_id: Option<&str>) -> bool {
        self.cwd.as_deref().is_none_or(|c| {
            cwd.is_some_and(|actual| {
                if cfg!(windows) {
                    Self::normalize_cwd(actual).eq_ignore_ascii_case(&Self::normalize_cwd(c))
                } else {
                    Self::normalize_cwd(actual) == Self::normalize_cwd(c)
                }
            })
        }) && self
            .workspace_id
            .as_deref()
            .is_none_or(|ws| workspace_id == Some(ws))
    }
}

/// Per-WebSocket terminal multiplexing state (`slot: u8`, list filters, per-client `5ms` coalescer).
pub struct TerminalWsState {
    source_id: SourceId,
    chunked_replay: bool,
    inner: Mutex<TerminalWsInner>,
}

struct TerminalWsInner {
    next_slot: u8,
    terminal_to_slot: HashMap<String, u8>,
    slot_to_terminal: HashMap<u8, String>,
    list_filters: Vec<ListFilter>,
    coalescer: TerminalOutputCoalescer,
}

impl TerminalWsState {
    /// Creates per-connection multiplexing state tied to `source_id` and negotiated replay mode.
    pub fn new(source_id: SourceId, replay_mode: TerminalReplayMode) -> Self {
        Self {
            source_id,
            chunked_replay: replay_mode == TerminalReplayMode::Chunked,
            inner: Mutex::new(TerminalWsInner {
                next_slot: 1,
                terminal_to_slot: HashMap::new(),
                slot_to_terminal: HashMap::new(),
                list_filters: Vec::new(),
                coalescer: TerminalOutputCoalescer::default_window(),
            }),
        }
    }

    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    pub fn chunked_replay(&self) -> bool {
        self.chunked_replay
    }

    fn allocate_slot(&self, terminal_id: &str) -> Result<u8, &'static str> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&existing) = inner.terminal_to_slot.get(terminal_id) {
            return Ok(existing);
        }
        for offset in 0u8..=254 {
            let candidate = inner.next_slot.wrapping_add(offset);
            let slot = if candidate == 0 { 1 } else { candidate };
            if !inner.slot_to_terminal.contains_key(&slot) {
                inner.next_slot = if slot == u8::MAX { 1 } else { slot + 1 };
                inner.terminal_to_slot.insert(terminal_id.to_owned(), slot);
                inner.slot_to_terminal.insert(slot, terminal_id.to_owned());
                return Ok(slot);
            }
        }
        Err("terminal_slot_exhausted")
    }

    fn release_slot(&self, terminal_id: &str) -> Option<u8> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let slot = inner.terminal_to_slot.remove(terminal_id)?;
        inner.slot_to_terminal.remove(&slot);
        let _ = inner
            .coalescer
            .remove_terminal(u32::from(slot), Instant::now());
        Some(slot)
    }

    fn slot_for_terminal(&self, terminal_id: &str) -> Option<u8> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal_to_slot
            .get(terminal_id)
            .copied()
    }

    fn terminal_for_slot(&self, slot: u8) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slot_to_terminal
            .get(&slot)
            .cloned()
    }

    fn add_list_filter(&self, cwd: Option<String>, workspace_id: Option<String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner
            .list_filters
            .iter()
            .any(|f| f.cwd == cwd && f.workspace_id == workspace_id)
        {
            inner.list_filters.push(ListFilter { cwd, workspace_id });
        }
    }

    fn remove_list_filter(&self, cwd: Option<&str>, workspace_id: Option<&str>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if cwd.is_none() && workspace_id.is_none() {
            inner.list_filters.clear();
        } else {
            inner
                .list_filters
                .retain(|f| f.cwd.as_deref() != cwd || f.workspace_id.as_deref() != workspace_id);
        }
    }

    fn matches_any_list_filter(&self, cwd: Option<&str>, workspace_id: Option<&str>) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .list_filters
            .iter()
            .any(|f| f.matches(cwd, workspace_id))
    }

    fn push_coalesced_output(&self, slot: u8, frame: PtyBinaryFrame) -> Option<PtyBinaryFrame> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.coalescer.push(
            PtyBinaryFrame {
                terminal_slot: u32::from(slot),
                revision: frame.revision,
                data: frame.data,
            },
            Instant::now(),
        )
    }

    fn flush_due_outputs(&self) -> Vec<PtyBinaryFrame> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.coalescer.flush_due(Instant::now())
    }

    fn flush_slot_output(&self, slot: u8) -> Option<PtyBinaryFrame> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .coalescer
            .flush_terminal(u32::from(slot), Instant::now())
    }
}

/// Spawns the per-connection event forwarder delivering `terminals_changed`, `terminal_stream_exit`,
/// `terminal_attention_required`, and coalesced `0x01` binary output frames over the WS sender.
pub fn spawn_terminal_event_forwarder(
    state: Arc<SharedDaemonState>,
    ws_state: Arc<TerminalWsState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.terminals.subscribe_events();
    tokio::spawn(async move {
        let mut flush_tick = tokio::time::interval(Duration::from_millis(5));
        flush_tick.tick().await;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = flush_tick.tick() => {
                    for frame in ws_state.flush_due_outputs() {
                        let out = encode_terminal_stream_frame(&TerminalStreamFrame {
                            opcode: TerminalStreamOpcode::Output,
                            slot: frame.terminal_slot as u8,
                            payload: Bytes::from(frame.data),
                        });
                        if sender.send_binary(out).is_err() {
                            return;
                        }
                    }
                }
                maybe = rx.recv() => {
                    match maybe {
                        Ok(TerminalDaemonEvent::BinaryOutput { terminal_id, frame }) => {
                            let Some(slot) = ws_state.slot_for_terminal(&terminal_id) else {
                                continue;
                            };
                            if let Some(emitted) = ws_state.push_coalesced_output(slot, frame) {
                                let out = encode_terminal_stream_frame(&TerminalStreamFrame {
                                    opcode: TerminalStreamOpcode::Output,
                                    slot,
                                    payload: Bytes::from(emitted.data),
                                });
                                if sender.send_binary(out).is_err() {
                                    return;
                                }
                            }
                        }
                        Ok(TerminalDaemonEvent::StreamExit {
                            terminal_id,
                            exit_code,
                            signal,
                            revision,
                        }) => {
                            let Some(slot) = ws_state.slot_for_terminal(&terminal_id) else {
                                continue;
                            };
                            // Mandatory flush before `terminal_stream_exit`.
                            if let Some(emitted) = ws_state.flush_slot_output(slot) {
                                let out = encode_terminal_stream_frame(&TerminalStreamFrame {
                                    opcode: TerminalStreamOpcode::Output,
                                    slot,
                                    payload: Bytes::from(emitted.data),
                                });
                                let _ = sender.send_binary(out);
                            }
                            send_session_json_pub(
                                &sender,
                                &TerminalsOutbound::TerminalStreamExit {
                                    payload: json!({
                                        "terminalId": terminal_id,
                                        "slot": slot,
                                        "exitCode": exit_code,
                                        "signal": signal,
                                        "revision": revision,
                                    }),
                                },
                            );
                        }
                        Ok(TerminalDaemonEvent::TerminalsChanged {
                            terminal_id,
                            cwd,
                            previous_cwd,
                            initial_cwd,
                            workspace_id,
                            terminal,
                            removed,
                        }) => {
                            let matched = ws_state.matches_any_list_filter(
                                cwd.as_deref(),
                                workspace_id.as_deref(),
                            ) || previous_cwd.as_deref().is_some_and(|prev| {
                                ws_state.matches_any_list_filter(Some(prev), workspace_id.as_deref())
                            }) || initial_cwd.as_deref().is_some_and(|init| {
                                ws_state.matches_any_list_filter(Some(init), workspace_id.as_deref())
                            }) || ws_state.slot_for_terminal(&terminal_id).is_some();
                            if matched {
                                send_session_json_pub(
                                    &sender,
                                    &TerminalsOutbound::TerminalsChanged {
                                        payload: json!({
                                            "terminalId": terminal_id,
                                            "terminal": terminal,
                                            "removed": removed,
                                        }),
                                    },
                                );
                            }
                        }
                        Ok(TerminalDaemonEvent::AttentionRequired {
                            terminal_id,
                            reason,
                            activity,
                        }) => {
                            let info = state.terminals.get_terminal(&terminal_id);
                            let matched = ws_state.slot_for_terminal(&terminal_id).is_some()
                                || info.as_ref().is_some_and(|t| {
                                    ws_state.matches_any_list_filter(
                                        t.cwd.as_deref(),
                                        t.workspace_id.as_deref(),
                                    )
                                });
                            if matched && !state.notifications.has_any_presence_tracked() {
                                send_session_json_pub(
                                    &sender,
                                    &TerminalsOutbound::TerminalAttentionRequired {
                                        payload: json!({
                                            "terminalId": terminal_id,
                                            "reason": reason,
                                            "activity": activity,
                                        }),
                                    },
                                );
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

/// Checks and dispatches `lyrel.terminal_profile.*` and `lyrel.terminal.*` extension RPCs.
pub fn try_handle_lyrel_terminal_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.terminal_profile.") && !tag.starts_with("lyrel.terminal.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }

    match tag {
        "lyrel.terminal_profile.list.request" => {
            if !authz
                .allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
                && !authz
                    .allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing read permission",
                );
                return true;
            }
            let profiles = state.terminals.list_profiles();
            send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.terminal_profile.list.response",
                    "payload": { "requestId": request_id, "profiles": profiles }
                }),
            );
        }
        "lyrel.terminal_profile.get.request" => {
            if !authz
                .allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
                && !authz
                    .allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing read permission",
                );
                return true;
            }
            let id = raw_json
                .get("profileId")
                .or_else(|| raw_json.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.terminals.get_profile(id) {
                Some(profile) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal_profile.get.response",
                        "payload": { "requestId": request_id, "profile": profile }
                    }),
                ),
                None => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "terminal_profile_not_found",
                    &format!("Terminal profile '{id}' not found"),
                ),
            }
        }
        "lyrel.terminal_profile.upsert.request" => {
            if !authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
                && !authz.allows_permission_for(
                    DaemonPermission::WorkspaceManage,
                    &ResourceTarget::Global,
                )
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing manage permission",
                );
                return true;
            }
            let profile_val = raw_json.get("profile").cloned().unwrap_or(Value::Null);
            let parsed: TerminalProfile = match serde_json::from_value(profile_val) {
                Ok(p) => p,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_terminal_profile",
                        &err.to_string(),
                    );
                    return true;
                }
            };
            match state.terminals.upsert_profile(parsed) {
                Ok(saved) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal_profile.upsert.response",
                        "payload": { "requestId": request_id, "profile": saved }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.terminal_profile.delete.request" => {
            if !authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
                && !authz.allows_permission_for(
                    DaemonPermission::WorkspaceManage,
                    &ResourceTarget::Global,
                )
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing manage permission",
                );
                return true;
            }
            let id = raw_json
                .get("profileId")
                .or_else(|| raw_json.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.terminals.delete_profile(id) {
                Ok(deleted) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal_profile.delete.response",
                        "payload": { "requestId": request_id, "deleted": deleted }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.terminal_profile.config.get.request" => {
            if !authz.allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing read permission",
                );
                return true;
            }
            let cfg = state.terminals.daemon_config();
            send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.terminal_profile.config.get.response",
                    "payload": {
                        "requestId": request_id,
                        "enableTerminalAgentHooks": cfg.enable_terminal_agent_hooks
                    }
                }),
            );
        }
        "lyrel.terminal_profile.config.set.request" => {
            if !authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing daemon manage permission",
                );
                return true;
            }
            let enabled = raw_json
                .get("enableTerminalAgentHooks")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match state.terminals.set_enable_terminal_agent_hooks(enabled) {
                Ok(cfg) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal_profile.config.set.response",
                        "payload": {
                            "requestId": request_id,
                            "enableTerminalAgentHooks": cfg.enable_terminal_agent_hooks
                        }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.terminal.focus.request" => {
            if !authz
                .allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing workspace write permission",
                );
                return true;
            }
            let terminal_id = raw_json
                .get("terminalId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.terminals.focus_terminal(terminal_id) {
                Ok(activity) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal.focus.response",
                        "payload": { "requestId": request_id, "terminalId": terminal_id, "activity": activity }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.terminal.mark_read.request" => {
            if !authz
                .allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing workspace write permission",
                );
                return true;
            }
            let terminal_id = raw_json
                .get("terminalId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.terminals.mark_terminal_read(terminal_id) {
                Ok(activity) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.terminal.mark_read.response",
                        "payload": { "requestId": request_id, "terminalId": terminal_id, "activity": activity }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.terminal.command_output.request" => {
            if !authz
                .allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "Missing workspace read permission",
                );
                return true;
            }
            let raw_str = raw_json.to_string();
            let req = match decode_extension_inbound(tag, &raw_str) {
                Ok(Some(TerminalExtensionsInbound::CommandOutputRequest(req)))
                    if !req.terminal_id.is_empty() =>
                {
                    req
                }
                Ok(_) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        "Missing required 'terminalId'",
                    );
                    return true;
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        &err.to_string(),
                    );
                    return true;
                }
            };
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state.terminals.get_command_output(&req.terminal_id).await {
                    Ok(res) => send_session_json_pub(
                        &sender,
                        &TerminalExtensionsOutbound::CommandOutputResponse {
                            payload: TerminalCommandOutputResponsePayload {
                                request_id: req.request_id,
                                terminal_id: req.terminal_id,
                                output: res.output,
                                exit_code: res.exit_code,
                                running: res.running,
                                truncated: res.truncated,
                            },
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("lyrel.terminal.command_output.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        _ => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "not_implemented",
                "Unknown terminal extension tag",
            );
        }
    }
    true
}

/// Dispatches all `10` inbound [`TerminalsInbound`] Session RPCs onto [`TerminalService`].
pub fn handle_terminals_message(
    msg: TerminalsInbound,
    raw_json: &Value,
    ws_state: &Arc<TerminalWsState>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        TerminalsInbound::ListTerminalsRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .terminals
                    .list_terminals(req.cwd.as_deref(), req.workspace_id.as_deref())
                    .await
                {
                    Ok(terminals) => send_session_json_pub(
                        &sender,
                        &TerminalsOutbound::ListTerminalsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "terminals": terminals,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("list_terminals_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        TerminalsInbound::SubscribeTerminalsRequest(req) => {
            ws_state.add_list_filter(req.cwd.clone(), req.workspace_id.clone());
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                let terminals = state
                    .terminals
                    .list_terminals(req.cwd.as_deref(), req.workspace_id.as_deref())
                    .await
                    .unwrap_or_default();
                send_session_json_pub(
                    &sender,
                    &TerminalsOutbound::TerminalsChanged {
                        payload: json!({
                            "requestId": req.request_id,
                            "cwd": req.cwd,
                            "workspaceId": req.workspace_id,
                            "terminals": terminals,
                            "snapshot": true,
                        }),
                    },
                );
            });
        }
        TerminalsInbound::UnsubscribeTerminalsRequest(req) => {
            ws_state.remove_list_filter(req.cwd.as_deref(), req.workspace_id.as_deref());
        }
        TerminalsInbound::CreateTerminalRequest(req) => {
            let profile_id = raw_json
                .get("profileId")
                .or_else(|| raw_json.get("profile"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let (rows, cols) = parse_size(req.size.as_ref());
            let params = CreateDaemonTerminalParams {
                cwd: req.cwd,
                workspace_id: req.workspace_id,
                name: req.name,
                agent_id: req.agent_id,
                command: req.command,
                args: req.args,
                profile_id,
                rows,
                cols,
            };
            let default_colors = req.default_colors;
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state.terminals.create_terminal(params).await {
                    Ok(terminal) => {
                        if let Some(ref palette) = default_colors {
                            let _ = state.terminals.set_palette(&terminal.terminal_id, palette);
                        }
                        send_session_json_pub(
                            &sender,
                            &TerminalsOutbound::CreateTerminalResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "terminal": terminal,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("create_terminal_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        TerminalsInbound::RenameTerminalRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .terminals
                    .rename_terminal(&req.terminal_id, req.title)
                    .await
                {
                    Ok(terminal) => send_session_json_pub(
                        &sender,
                        &TerminalsOutbound::RenameTerminalResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "terminal": terminal,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("terminal.rename.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        TerminalsInbound::SubscribeTerminalRequest(req) => {
            let slot = match ws_state.allocate_slot(&req.terminal_id) {
                Ok(s) => s,
                Err(code) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some("subscribe_terminal_request"),
                        code,
                        "No available terminal stream slots on this connection",
                    );
                    return;
                }
            };
            let chunked = ws_state.chunked_replay();
            let max_history_lines = req
                .restore
                .as_ref()
                .and_then(|v| v.get("maxHistoryLines"))
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            let state = Arc::clone(state);
            let ws_state = Arc::clone(ws_state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .terminals
                    .subscribe_terminal(
                        &req.terminal_id,
                        ws_state.source_id().get(),
                        chunked,
                        max_history_lines,
                    )
                    .await
                {
                    Ok((terminal, latest_revision, mut replay_rx)) => {
                        send_session_json_pub(
                            &sender,
                            &TerminalsOutbound::SubscribeTerminalResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "terminalId": req.terminal_id,
                                    "slot": slot,
                                    "terminal": terminal,
                                    "latestRevision": latest_revision,
                                    "chunkedReplay": chunked,
                                }),
                            },
                        );
                        stream_replay_to_ws(slot, &mut replay_rx, &sender).await;
                    }
                    Err(err) => {
                        ws_state.release_slot(&req.terminal_id);
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("subscribe_terminal_request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            });
        }
        TerminalsInbound::UnsubscribeTerminalRequest(req) => {
            ws_state.release_slot(&req.terminal_id);
            state
                .terminals
                .unsubscribe_terminal(&req.terminal_id, ws_state.source_id().get());
        }
        TerminalsInbound::TerminalInput(req) => match req.message {
            TerminalClientMessage::Input { data } => {
                if let Err(err) = state
                    .terminals
                    .write_input(&req.terminal_id, data.as_bytes())
                {
                    send_rpc_error_pub(
                        sender,
                        "",
                        Some("terminal_input"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
            TerminalClientMessage::Resize { rows, cols, intent } => {
                let parsed_intent = match intent.as_deref() {
                    Some("claim") => Some(TerminalResizeIntent::Claim),
                    Some("update") => Some(TerminalResizeIntent::Update),
                    _ => None,
                };
                if let Err(err) = state.terminals.resize_terminal(
                    &req.terminal_id,
                    ws_state.source_id().get(),
                    rows.max(1.0) as u16,
                    cols.max(1.0) as u16,
                    parsed_intent,
                ) {
                    send_rpc_error_pub(
                        sender,
                        "",
                        Some("terminal_input"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
            TerminalClientMessage::Palette { default_colors, .. } => {
                if let Err(err) = state
                    .terminals
                    .set_palette(&req.terminal_id, &default_colors)
                {
                    send_rpc_error_pub(
                        sender,
                        "",
                        Some("terminal_input"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
            TerminalClientMessage::Mouse { .. } => {
                // Mouse metadata accepted without disconnecting clients.
            }
        },
        TerminalsInbound::KillTerminalRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state.terminals.kill_terminal(&req.terminal_id).await {
                    Ok(terminal) => send_session_json_pub(
                        &sender,
                        &TerminalsOutbound::KillTerminalResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "terminalId": req.terminal_id,
                                "terminal": terminal,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("kill_terminal_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        TerminalsInbound::CaptureTerminalRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .terminals
                    .capture_terminal(&req.terminal_id, req.start, req.end, req.strip_ansi)
                    .await
                {
                    Ok(output) => send_session_json_pub(
                        &sender,
                        &TerminalsOutbound::CaptureTerminalResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "terminalId": req.terminal_id,
                                "output": output,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("capture_terminal_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
    }
}

/// Handles inbound binary terminal stream frames (`0x01`–`0x08`) on `/ws`.
pub fn handle_binary_terminal_frame(
    bin: Bytes,
    authz: &SessionAuthorization,
    authz_service: &AuthorizationService,
    ws_state: &TerminalWsState,
    state: &SharedDaemonState,
    sender: &OutboundSender,
) {
    if let Err(err) = authz_service.check_inbound(authz, InboundOperation::TerminalInput) {
        send_rpc_error_pub(
            sender,
            "",
            Some("terminal_binary"),
            err.code,
            &err.to_string(),
        );
        return;
    }
    let frame = match decode_terminal_stream_frame(bin) {
        Ok(f) => f,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                "",
                Some("terminal_binary"),
                "invalid_terminal_frame",
                &err.to_string(),
            );
            return;
        }
    };
    let Some(terminal_id) = ws_state.terminal_for_slot(frame.slot) else {
        send_rpc_error_pub(
            sender,
            "",
            Some("terminal_binary"),
            "terminal_not_subscribed",
            &format!("Slot {} is not subscribed on this connection", frame.slot),
        );
        return;
    };

    match frame.opcode {
        TerminalStreamOpcode::Input => {
            if let Err(err) = state.terminals.write_input(&terminal_id, &frame.payload) {
                send_rpc_error_pub(
                    sender,
                    "",
                    Some("terminal_binary"),
                    err.code(),
                    &err.to_string(),
                );
            }
        }
        TerminalStreamOpcode::Resize => {
            let resize = match decode_terminal_resize_payload(&frame.payload) {
                Ok(r) => r,
                Err(TerminalFrameError::InvalidDimensions) => {
                    send_rpc_error_pub(
                        sender,
                        "",
                        Some("terminal_binary"),
                        "invalid_dimensions",
                        "Terminal rows and cols must be >= 1",
                    );
                    return;
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        "",
                        Some("terminal_binary"),
                        "invalid_terminal_frame",
                        &err.to_string(),
                    );
                    return;
                }
            };
            if let Err(err) = state.terminals.resize_terminal(
                &terminal_id,
                ws_state.source_id().get(),
                resize.rows.min(u16::MAX as u32) as u16,
                resize.cols.min(u16::MAX as u32) as u16,
                resize.intent,
            ) {
                send_rpc_error_pub(
                    sender,
                    "",
                    Some("terminal_binary"),
                    err.code(),
                    &err.to_string(),
                );
            }
        }
        _ => {
            // Client-to-server Output/Snapshot/Restore/Replay* frames are ignored.
        }
    }
}

async fn stream_replay_to_ws(
    slot: u8,
    replay_rx: &mut mpsc::UnboundedReceiver<ReplayStreamItem>,
    sender: &OutboundSender,
) {
    while let Some(item) = replay_rx.recv().await {
        match item {
            ReplayStreamItem::SnapshotReady { .. } => {
                // Boundary already honored on worker side before sending 0x05 / 0x06–0x08.
            }
            ReplayStreamItem::Frame(frame) => {
                let opcode = match frame.kind {
                    FrameKind::Restore => TerminalStreamOpcode::Restore,
                    FrameKind::ReplayBegin => TerminalStreamOpcode::ReplayBegin,
                    FrameKind::ReplayData => TerminalStreamOpcode::ReplayData,
                    FrameKind::ReplayEnd => TerminalStreamOpcode::ReplayEnd,
                    _ => continue,
                };
                let is_end = matches!(
                    opcode,
                    TerminalStreamOpcode::Restore | TerminalStreamOpcode::ReplayEnd
                );
                let out = encode_terminal_stream_frame(&TerminalStreamFrame {
                    opcode,
                    slot,
                    payload: Bytes::from(frame.data),
                });
                if sender.send_binary(out).is_err() || is_end {
                    break;
                }
            }
            ReplayStreamItem::Error { code, message } => {
                send_rpc_error_pub(
                    sender,
                    "",
                    Some("subscribe_terminal_request"),
                    &code,
                    &message,
                );
                break;
            }
        }
    }
}

fn parse_size(size: Option<&Value>) -> (u16, u16) {
    let rows = size
        .and_then(|v| v.get("rows"))
        .and_then(Value::as_u64)
        .unwrap_or(24)
        .clamp(1, u16::MAX as u64) as u16;
    let cols = size
        .and_then(|v| v.get("cols"))
        .and_then(Value::as_u64)
        .unwrap_or(80)
        .clamp(1, u16::MAX as u64) as u16;
    (rows, cols)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_filter_matches_workspace_and_normalized_cwd() {
        let filter = ListFilter {
            cwd: Some(r"\\?\C:/Users/Dev/Repo/".to_owned()),
            workspace_id: Some("ws_1".to_owned()),
        };
        if cfg!(windows) {
            assert!(filter.matches(Some(r"c:\users\dev\repo"), Some("ws_1")));
        } else {
            assert!(filter.matches(Some(r"\\?\C:/Users/Dev/Repo"), Some("ws_1")));
        }
        assert!(!filter.matches(Some(r"C:\Users\Dev\Repo"), Some("ws_2")));
    }

    #[test]
    fn terminal_ws_state_rebinds_slots_across_unsubscribe_and_reattach() {
        let ws = TerminalWsState::new(SourceId::new(1), TerminalReplayMode::Chunked);
        let slot1 = ws.allocate_slot("term_a").expect("slot1");
        assert_eq!(ws.allocate_slot("term_a").expect("idempotent slot1"), slot1);
        assert_eq!(ws.terminal_for_slot(slot1).as_deref(), Some("term_a"));
        assert_eq!(ws.release_slot("term_a"), Some(slot1));
        assert_eq!(ws.terminal_for_slot(slot1), None);
        let slot2 = ws.allocate_slot("term_a").expect("reattach slot");
        assert_eq!(ws.terminal_for_slot(slot2).as_deref(), Some("term_a"));
    }
}

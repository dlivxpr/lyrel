//! Daemon browser host registry, `(hostWindow, workspace)` routing, strict command validation,
//! and `browser.automation.execute.request` ↔ `.response` reverse-RPC orchestration.
//!
//! Ownership lifecycle:
//! - Every `browser.host.register.request` registers a server-owned subscription in
//!   [`SessionDelivery`] (`owned_subscriptions`, family `"browser.host"`).
//! - Disconnecting the host socket or releasing the subscription automatically removes the
//!   host entry and immediately fails all in-flight reverse-RPC calls targeting it.
//!
//! Unambiguous host matching rules (zero cross-workspace cross-talk):
//! 1. Explicit `hostId` / `subscriptionId` (matching `subscription_id` or `instance_id`):
//!    must not conflict with the caller's `workspace_id` or `host_window`.
//! 2. `(Some(host_window), Some(workspace_id))`: exact match first; then `(Some(host_window), None)`.
//!    Never matches a different window or a different workspace.
//! 3. `(None, Some(workspace_id))`: unique host with matching `workspace_id`; else unique global
//!    host (`workspace_id == None`). Never matches a host bound to a different workspace.
//! 4. `(Some(host_window), None)`: unique host with matching `host_window`; else unique unscoped
//!    (`workspace_id == None`) host on that window.
//! 5. `(None, None)`: only when exactly one host is registered globally; otherwise returns
//!    [`BrowserToolError::AmbiguousHost`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::browser_automation::{
    BROWSER_TOOL_NAMES, BrowserAutomationCommand, BrowserAutomationExecuteRequest,
    BrowserAutomationListTabsArgs, BrowserAutomationNewTabArgs, BrowserAutomationOutbound,
    BrowserAutomationTabTarget, BrowserHostRegisterRequest, BrowserHostRegisterResponseEnvelope,
    validate_browser_url, validate_element_ref,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::owned_subscriptions::{SessionDelivery, SourceId};
use crate::tool_catalog::{ToolDefinition, ToolGroup};
use crate::ws_transport::{OutboundSender, send_session_json_pub};

/// Default timeout for a single `browser.automation.execute.request` reverse RPC.
pub const DEFAULT_BROWSER_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Subscription family recorded in [`SessionDelivery`] for registered browser hosts.
pub const BROWSER_HOST_SUBSCRIPTION_FAMILY: &str = "browser.host";

/// Routing context resolved from the invoking agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentBrowserContext {
    /// Owning workspace identifier, if bound.
    pub workspace_id: Option<String>,
    /// Working directory path, if bound.
    pub cwd: Option<String>,
}

/// Callback returning the calling agent's [`AgentBrowserContext`].
pub type AgentContextLookup = Arc<dyn Fn(&str) -> Option<AgentBrowserContext> + Send + Sync>;

/// Callback returning whether daemon browser tools are currently enabled.
pub type BrowserToolsEnabledCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Errors returned by [`BrowserHostRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserToolError {
    /// Daemon browser-tools toggle is disabled.
    #[error("Browser automation tools are disabled in daemon configuration")]
    Disabled,
    /// Invalid or strict-schema-violating arguments.
    #[error("{0}")]
    InvalidArguments(String),
    /// Navigation URL failed `http://` / `https://` validation.
    #[error("{0}")]
    InvalidUrl(String),
    /// Element ref failed `/^@e\d+$/` validation.
    #[error("{0}")]
    InvalidElementRef(String),
    /// Caller attempted to target a different workspace than its owning scope.
    #[error("{0}")]
    WorkspaceMismatch(String),
    /// No registered host matched the routing scope.
    #[error("{0}")]
    NoMatchingHost(String),
    /// Multiple hosts matched and caller did not disambiguate.
    #[error("{0}")]
    AmbiguousHost(String),
    /// Matched host did not advertise support for the requested command.
    #[error("Browser host '{host}' does not support command '{command}'")]
    CommandNotSupported { command: String, host: String },
    /// Failed to register the host in `owned_subscriptions`.
    #[error("{0}")]
    RegistrationFailed(String),
    /// Host socket disconnected before or during execution.
    #[error("{0}")]
    HostDisconnected(String),
    /// Reverse RPC timed out waiting for `browser.automation.execute.response`.
    #[error("Browser automation command timed out after {timeout_ms}ms (requestId={request_id})")]
    Timeout { request_id: String, timeout_ms: u64 },
    /// Remote host replied with `ok: false`.
    #[error("{0}")]
    RemoteError(String),
}

impl BrowserToolError {
    /// Stable error code for RPC and tool responses.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "browser_tools_disabled",
            Self::InvalidArguments(_) => "invalid_browser_arguments",
            Self::InvalidUrl(_) => "invalid_browser_url",
            Self::InvalidElementRef(_) => "invalid_element_ref",
            Self::WorkspaceMismatch(_) => "browser_workspace_mismatch",
            Self::NoMatchingHost(_) => "browser_host_not_found",
            Self::AmbiguousHost(_) => "browser_host_ambiguous",
            Self::CommandNotSupported { .. } => "browser_command_not_supported",
            Self::RegistrationFailed(_) => "browser_host_register_failed",
            Self::HostDisconnected(_) => "browser_host_disconnected",
            Self::Timeout { .. } => "browser_automation_timeout",
            Self::RemoteError(_) => "browser_automation_failed",
        }
    }
}

/// Public metadata snapshot returned by `browser_list_hosts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHostEntry {
    /// Server-assigned `owned_subscriptions` identifier.
    pub subscription_id: String,
    /// Host kind descriptor (e.g. `"desktop"`).
    pub host_kind: String,
    /// Optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional client-supplied instance identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Optional logical window scope identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_window: Option<String>,
    /// Optional workspace scope identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Advertised command names supported by this host.
    pub supported_commands: Vec<String>,
}

struct RegisteredBrowserHost {
    source_id: SourceId,
    entry: BrowserHostEntry,
    sender: OutboundSender,
}

struct PendingExecuteCall {
    source_id: SourceId,
    subscription_id: String,
    tx: oneshot::Sender<Result<Value, BrowserToolError>>,
}

#[derive(Debug, Default)]
struct BrowserRoutingHints {
    explicit_host: Option<String>,
    host_window: Option<String>,
    workspace_id: Option<String>,
    cwd: Option<String>,
}

/// Registry of connected browser automation hosts and pending reverse-RPC calls.
pub struct BrowserHostRegistry {
    hosts: Arc<Mutex<HashMap<String, RegisteredBrowserHost>>>,
    pending: Arc<Mutex<HashMap<String, PendingExecuteCall>>>,
    timeout_ms: AtomicU64,
    agent_context_lookup: Mutex<Option<AgentContextLookup>>,
    enabled_check: Mutex<Option<BrowserToolsEnabledCheck>>,
}

impl Default for BrowserHostRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for BrowserHostRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHostRegistry")
            .field("host_count", &self.host_count())
            .field("pending_count", &self.pending_count())
            .field("timeout_ms", &self.timeout_ms.load(Ordering::Acquire))
            .finish()
    }
}

impl BrowserHostRegistry {
    /// Creates an empty [`BrowserHostRegistry`] with [`DEFAULT_BROWSER_RPC_TIMEOUT`].
    pub fn new() -> Self {
        Self {
            hosts: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashMap::new())),
            timeout_ms: AtomicU64::new(DEFAULT_BROWSER_RPC_TIMEOUT.as_millis() as u64),
            agent_context_lookup: Mutex::new(None),
            enabled_check: Mutex::new(None),
        }
    }

    /// Configures the reverse-RPC timeout duration.
    pub fn set_timeout(&self, timeout: Duration) {
        let ms = timeout.as_millis().max(1).min(u64::MAX as u128) as u64;
        self.timeout_ms.store(ms, Ordering::Release);
    }

    /// Returns the configured reverse-RPC timeout duration.
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.load(Ordering::Acquire))
    }

    /// Installs the lookup used to resolve an invoking agent's workspace/cwd context.
    pub fn set_agent_context_lookup(&self, lookup: AgentContextLookup) {
        *self
            .agent_context_lookup
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(lookup);
    }

    /// Installs the daemon-config browser-tools toggle check.
    pub fn set_enabled_check(&self, check: BrowserToolsEnabledCheck) {
        *self.enabled_check.lock().unwrap_or_else(|e| e.into_inner()) = Some(check);
    }

    /// Returns `true` when daemon browser tools are enabled (defaults to `true`).
    pub fn is_enabled(&self) -> bool {
        let guard = self.enabled_check.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_none_or(|f| f())
    }

    /// Number of currently registered browser hosts.
    pub fn host_count(&self) -> usize {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Number of currently in-flight reverse-RPC calls.
    pub fn pending_count(&self) -> usize {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Handles `browser.host.register.request` and binds ownership in `delivery`.
    #[allow(clippy::too_many_arguments)]
    pub fn register_host(
        &self,
        source_id: SourceId,
        ownership: SubscriptionOwnership,
        client_subscription_id: Option<&str>,
        req: BrowserHostRegisterRequest,
        host_window: Option<String>,
        workspace_id: Option<String>,
        delivery: &SessionDelivery,
        sender: OutboundSender,
    ) -> Result<BrowserHostRegisterResponseEnvelope, BrowserToolError> {
        if req.request_id.trim().is_empty() {
            return Err(BrowserToolError::InvalidArguments(
                "browser.host.register.request requires a non-empty requestId".to_owned(),
            ));
        }
        if req.host_kind.trim().is_empty() {
            return Err(BrowserToolError::InvalidArguments(
                "browser.host.register.request requires a non-empty hostKind".to_owned(),
            ));
        }

        let norm_window = normalize_opt(host_window);
        let norm_workspace = normalize_opt(workspace_id);
        let norm_instance = normalize_opt(req.instance_id);
        let norm_label = normalize_opt(req.label);
        let legacy_slot = format!(
            "{BROWSER_HOST_SUBSCRIPTION_FAMILY}:{}:{}",
            norm_window
                .as_deref()
                .or(norm_instance.as_deref())
                .unwrap_or("default"),
            norm_workspace.as_deref().unwrap_or("*")
        );

        let ctx = delivery
            .request_context(source_id, Some(req.request_id.clone()), None)
            .map_err(|err| BrowserToolError::RegistrationFailed(err.to_string()))?;

        let requested_id = if ownership == SubscriptionOwnership::Legacy {
            client_subscription_id
        } else {
            None
        };

        let sub_id_slot = Arc::new(OnceLock::<String>::new());
        let sub_id_for_stop = Arc::clone(&sub_id_slot);
        let hosts_for_stop = Arc::clone(&self.hosts);
        let pending_for_stop = Arc::clone(&self.pending);

        let handle = delivery
            .begin_subscription(
                &ctx,
                BROWSER_HOST_SUBSCRIPTION_FAMILY,
                requested_id,
                Some(&legacy_slot),
                Arc::new(|| true),
                Arc::new(move || {
                    if let Some(id) = sub_id_for_stop.get() {
                        unregister_host_and_fail_pending(
                            &hosts_for_stop,
                            &pending_for_stop,
                            id,
                            "browser host disconnected",
                        );
                    }
                }),
            )
            .map_err(|err| BrowserToolError::RegistrationFailed(err.to_string()))?;

        let sub_id = handle.response_id().to_owned();
        let _ = sub_id_slot.set(sub_id.clone());

        let entry = BrowserHostEntry {
            subscription_id: sub_id.clone(),
            host_kind: req.host_kind,
            label: norm_label,
            instance_id: norm_instance,
            host_window: norm_window.clone(),
            workspace_id: norm_workspace.clone(),
            supported_commands: req.supported_commands,
        };

        // Re-registering the exact same (source_id, host_window, workspace_id) replaces the older
        // entry on that same connection so reconnects never produce ambiguous duplicates.
        let replaced_ids: Vec<String> = {
            let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let dup_keys: Vec<String> = hosts
                .iter()
                .filter(|(id, existing)| {
                    *id != &sub_id
                        && existing.source_id == source_id
                        && existing.entry.host_window == norm_window
                        && existing.entry.workspace_id == norm_workspace
                })
                .map(|(id, _)| id.clone())
                .collect();
            for key in &dup_keys {
                hosts.remove(key);
            }
            hosts.insert(
                sub_id.clone(),
                RegisteredBrowserHost {
                    source_id,
                    entry: entry.clone(),
                    sender,
                },
            );
            dup_keys
        };

        for old_id in replaced_ids {
            fail_pending_for_subscription(&self.pending, &old_id, "browser host replaced");
            let _ = delivery.release_subscription(source_id, &old_id);
        }

        // Guard against a concurrent detach that completed while inserting.
        if handle.token().is_cancelled() {
            unregister_host_and_fail_pending(
                &self.hosts,
                &self.pending,
                &sub_id,
                "browser host disconnected",
            );
            return Err(BrowserToolError::HostDisconnected(
                "browser host disconnected during registration".to_owned(),
            ));
        }

        Ok(BrowserHostRegisterResponseEnvelope {
            kind: "browser.host.register.response",
            payload: json!({
                "requestId": req.request_id,
                "subscriptionId": entry.subscription_id,
                "hostKind": entry.host_kind,
                "label": entry.label,
                "instanceId": entry.instance_id,
                "hostWindow": entry.host_window,
                "workspaceId": entry.workspace_id,
                "supportedCommands": entry.supported_commands,
                "registered": true,
            }),
        })
    }

    /// Correlates an inbound `browser.automation.execute.response` payload with a pending call.
    ///
    /// Responses arriving from a different `source_id` than the target host are ignored so one
    /// socket can never spoof another host's execution result.
    pub fn complete_execute(&self, source_id: SourceId, payload: Value) -> bool {
        let Some(request_id) = payload
            .get("requestId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return false;
        };
        let call = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = pending.get(&request_id) else {
                return false;
            };
            if existing.source_id != source_id {
                return false;
            }
            pending.remove(&request_id)
        };
        if let Some(call) = call {
            let _ = call.tx.send(Ok(payload));
            true
        } else {
            false
        }
    }

    /// Lists browser hosts visible to the given `(host_window, workspace_id)` scope.
    ///
    /// A workspace-scoped caller sees only hosts belonging to that workspace or unscoped global
    /// hosts, never hosts bound to a different workspace.
    pub fn list_hosts_for_scope(
        &self,
        host_window: Option<&str>,
        workspace_id: Option<&str>,
    ) -> Vec<BrowserHostEntry> {
        let hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<BrowserHostEntry> = hosts
            .values()
            .filter(|h| {
                if let Some(ws) = workspace_id
                    && let Some(host_ws) = h.entry.workspace_id.as_deref()
                    && host_ws != ws
                {
                    return false;
                }
                if let Some(win) = host_window
                    && h.entry.host_window.as_deref() != Some(win)
                {
                    return false;
                }
                true
            })
            .map(|h| h.entry.clone())
            .collect();
        entries.sort_by(|a, b| a.subscription_id.cmp(&b.subscription_id));
        entries
    }

    /// Executes one of the 23 `browser_*` tools on behalf of `agent_id`.
    pub async fn execute_tool(
        &self,
        agent_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, BrowserToolError> {
        if !self.is_enabled() {
            return Err(BrowserToolError::Disabled);
        }
        if !BROWSER_TOOL_NAMES.contains(&tool_name) {
            return Err(BrowserToolError::InvalidArguments(format!(
                "Unknown browser tool '{tool_name}'"
            )));
        }

        let agent_ctx = self.lookup_agent_context(agent_id).unwrap_or_default();
        let (routing, cmd_args) = extract_routing_and_args(arguments)?;

        // Enforce workspace scope isolation: a workspace-bound agent cannot target another workspace.
        let effective_workspace = match (
            agent_ctx.workspace_id.as_deref(),
            routing.workspace_id.as_deref(),
        ) {
            (Some(agent_ws), Some(req_ws)) if agent_ws != req_ws => {
                return Err(BrowserToolError::WorkspaceMismatch(format!(
                    "Agent is bound to workspace '{agent_ws}' and cannot target workspace '{req_ws}'"
                )));
            }
            (Some(agent_ws), _) => Some(agent_ws.to_owned()),
            (None, Some(req_ws)) => Some(req_ws.to_owned()),
            (None, None) => None,
        };
        let effective_cwd = routing.cwd.or(agent_ctx.cwd);

        if tool_name == "browser_list_hosts" {
            let entries = self.list_hosts_for_scope(
                routing.host_window.as_deref(),
                effective_workspace.as_deref(),
            );
            return Ok(json!({ "hosts": entries }));
        }

        let command = parse_browser_command(tool_name, cmd_args)?;
        let command_name = command.name();

        let (target_source, target_sub_id, target_sender) = self.resolve_host(
            routing.explicit_host.as_deref(),
            routing.host_window.as_deref(),
            effective_workspace.as_deref(),
            command_name,
        )?;

        let request_id = Uuid::new_v4().to_string();
        let request = BrowserAutomationExecuteRequest {
            kind: "browser.automation.execute.request".to_owned(),
            subscription_id: Some(target_sub_id.clone()),
            request_id: request_id.clone(),
            agent_id: Some(agent_id.to_owned()),
            cwd: effective_cwd,
            workspace_id: effective_workspace,
            command,
        };

        // Round-trip sanity check against strict serde schema before emitting.
        let encoded = serde_json::to_value(&request)
            .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
        let validated: BrowserAutomationExecuteRequest = serde_json::from_value(encoded)
            .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;

        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.insert(
                request_id.clone(),
                PendingExecuteCall {
                    source_id: target_source,
                    subscription_id: target_sub_id.clone(),
                    tx,
                },
            );
        }

        let send_res =
            target_sender.send_json(&lyrel_protocol::envelope::WsOutboundEnvelope::Session {
                message: match serde_json::to_string(&BrowserAutomationOutbound::ExecuteRequest(
                    validated,
                ))
                .and_then(serde_json::value::RawValue::from_string)
                {
                    Ok(raw) => raw,
                    Err(err) => {
                        self.pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&request_id);
                        return Err(BrowserToolError::InvalidArguments(err.to_string()));
                    }
                },
            });
        if send_res.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            unregister_host_and_fail_pending(
                &self.hosts,
                &self.pending,
                &target_sub_id,
                "browser host disconnected",
            );
            return Err(BrowserToolError::HostDisconnected(
                "browser host disconnected before request could be delivered".to_owned(),
            ));
        }

        let timeout = self.timeout();
        let response_payload = match tokio::time::timeout(timeout, rx).await {
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                return Err(BrowserToolError::Timeout {
                    request_id,
                    timeout_ms: timeout.as_millis() as u64,
                });
            }
            Ok(Err(_)) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                return Err(BrowserToolError::HostDisconnected(
                    "browser host disconnected while awaiting response".to_owned(),
                ));
            }
            Ok(Ok(Err(err))) => return Err(err),
            Ok(Ok(Ok(payload))) => payload,
        };

        decode_execute_response_payload(command_name, response_payload)
    }

    /// Sends a serialized envelope through `send_session_json_pub` (used by unit helpers).
    #[allow(dead_code)]
    fn _keep_send_helper(sender: &OutboundSender, msg: &BrowserAutomationOutbound) {
        send_session_json_pub(sender, msg);
    }

    fn lookup_agent_context(&self, agent_id: &str) -> Option<AgentBrowserContext> {
        let guard = self
            .agent_context_lookup
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.as_ref().and_then(|f| f(agent_id))
    }

    fn resolve_host(
        &self,
        explicit_host: Option<&str>,
        host_window: Option<&str>,
        workspace_id: Option<&str>,
        command_name: &str,
    ) -> Result<(SourceId, String, OutboundSender), BrowserToolError> {
        let hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());

        let selected: &RegisteredBrowserHost = if let Some(target_id) = explicit_host {
            let Some(host) = hosts.values().find(|h| {
                h.entry.subscription_id == target_id
                    || h.entry.instance_id.as_deref() == Some(target_id)
            }) else {
                return Err(BrowserToolError::NoMatchingHost(format!(
                    "No connected browser host matches '{target_id}'"
                )));
            };
            if let Some(ws) = workspace_id
                && let Some(host_ws) = host.entry.workspace_id.as_deref()
                && host_ws != ws
            {
                return Err(BrowserToolError::WorkspaceMismatch(format!(
                    "Browser host '{target_id}' belongs to workspace '{host_ws}', not '{ws}'"
                )));
            }
            if let Some(win) = host_window
                && host.entry.host_window.as_deref() != Some(win)
            {
                return Err(BrowserToolError::NoMatchingHost(format!(
                    "Browser host '{target_id}' does not belong to window '{win}'"
                )));
            }
            host
        } else {
            match (host_window, workspace_id) {
                (Some(win), Some(ws)) => {
                    let exact: Vec<&RegisteredBrowserHost> = hosts
                        .values()
                        .filter(|h| {
                            h.entry.host_window.as_deref() == Some(win)
                                && h.entry.workspace_id.as_deref() == Some(ws)
                        })
                        .collect();
                    match exact.as_slice() {
                        [only] => only,
                        [] => {
                            let same_win_global: Vec<&RegisteredBrowserHost> = hosts
                                .values()
                                .filter(|h| {
                                    h.entry.host_window.as_deref() == Some(win)
                                        && h.entry.workspace_id.is_none()
                                })
                                .collect();
                            pick_unique(
                                same_win_global,
                                || {
                                    format!(
                                        "No connected browser host matches window '{win}' in workspace '{ws}'"
                                    )
                                },
                                || {
                                    format!(
                                        "Multiple browser hosts match window '{win}' in workspace '{ws}'; specify hostId"
                                    )
                                },
                            )?
                        }
                        _ => {
                            return Err(BrowserToolError::AmbiguousHost(format!(
                                "Multiple browser hosts match window '{win}' in workspace '{ws}'; specify hostId"
                            )));
                        }
                    }
                }
                (None, Some(ws)) => {
                    let ws_matches: Vec<&RegisteredBrowserHost> = hosts
                        .values()
                        .filter(|h| h.entry.workspace_id.as_deref() == Some(ws))
                        .collect();
                    match ws_matches.as_slice() {
                        [only] => only,
                        [] => {
                            let unscoped: Vec<&RegisteredBrowserHost> = hosts
                                .values()
                                .filter(|h| h.entry.workspace_id.is_none())
                                .collect();
                            pick_unique(
                                unscoped,
                                || {
                                    format!(
                                        "No connected browser host is available for workspace '{ws}'"
                                    )
                                },
                                || {
                                    format!(
                                        "Multiple unscoped browser hosts are connected for workspace '{ws}'; specify hostWindow or hostId"
                                    )
                                },
                            )?
                        }
                        _ => {
                            return Err(BrowserToolError::AmbiguousHost(format!(
                                "Multiple browser hosts match workspace '{ws}'; specify hostWindow or hostId"
                            )));
                        }
                    }
                }
                (Some(win), None) => {
                    let win_matches: Vec<&RegisteredBrowserHost> = hosts
                        .values()
                        .filter(|h| h.entry.host_window.as_deref() == Some(win))
                        .collect();
                    match win_matches.as_slice() {
                        [only] => only,
                        [] => {
                            return Err(BrowserToolError::NoMatchingHost(format!(
                                "No connected browser host matches window '{win}'"
                            )));
                        }
                        many => {
                            let unscoped: Vec<&RegisteredBrowserHost> = many
                                .iter()
                                .copied()
                                .filter(|h| h.entry.workspace_id.is_none())
                                .collect();
                            pick_unique(
                                unscoped,
                                || {
                                    format!(
                                        "Multiple workspace-scoped browser hosts match window '{win}'; specify workspaceId or hostId"
                                    )
                                },
                                || {
                                    format!(
                                        "Multiple browser hosts match window '{win}'; specify hostId"
                                    )
                                },
                            )?
                        }
                    }
                }
                (None, None) => {
                    let all: Vec<&RegisteredBrowserHost> = hosts.values().collect();
                    pick_unique(
                        all,
                        || "No connected browser host is registered".to_owned(),
                        || {
                            "Multiple browser hosts are connected; specify hostWindow, workspaceId, or hostId".to_owned()
                        },
                    )?
                }
            }
        };

        if !selected
            .entry
            .supported_commands
            .iter()
            .any(|c| c == command_name)
        {
            return Err(BrowserToolError::CommandNotSupported {
                command: command_name.to_owned(),
                host: selected.entry.subscription_id.clone(),
            });
        }

        Ok((
            selected.source_id,
            selected.entry.subscription_id.clone(),
            selected.sender.clone(),
        ))
    }
}

fn pick_unique<FEmpty, FMany>(
    candidates: Vec<&RegisteredBrowserHost>,
    empty_msg: FEmpty,
    many_msg: FMany,
) -> Result<&RegisteredBrowserHost, BrowserToolError>
where
    FEmpty: FnOnce() -> String,
    FMany: FnOnce() -> String,
{
    match candidates.as_slice() {
        [] => Err(BrowserToolError::NoMatchingHost(empty_msg())),
        [only] => Ok(*only),
        _ => Err(BrowserToolError::AmbiguousHost(many_msg())),
    }
}

fn unregister_host_and_fail_pending(
    hosts: &Arc<Mutex<HashMap<String, RegisteredBrowserHost>>>,
    pending: &Arc<Mutex<HashMap<String, PendingExecuteCall>>>,
    subscription_id: &str,
    reason: &str,
) {
    hosts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(subscription_id);
    fail_pending_for_subscription(pending, subscription_id, reason);
}

fn fail_pending_for_subscription(
    pending: &Arc<Mutex<HashMap<String, PendingExecuteCall>>>,
    subscription_id: &str,
    reason: &str,
) {
    let drained: Vec<PendingExecuteCall> = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<String> = guard
            .iter()
            .filter(|(_, call)| call.subscription_id == subscription_id)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
    };
    for call in drained {
        let _ = call
            .tx
            .send(Err(BrowserToolError::HostDisconnected(reason.to_owned())));
    }
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn extract_optional_routing_string(
    map: &mut Map<String, Value>,
    key: &str,
) -> Result<Option<String>, BrowserToolError> {
    let Some(val) = map.remove(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(normalize_opt(Some(s))),
        _ => Err(BrowserToolError::InvalidArguments(format!(
            "Routing parameter '{key}' must be a string"
        ))),
    }
}

fn extract_routing_and_args(
    arguments: Value,
) -> Result<(BrowserRoutingHints, Value), BrowserToolError> {
    let mut map = match arguments {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => {
            return Err(BrowserToolError::InvalidArguments(
                "Browser tool arguments must be a JSON object".to_owned(),
            ));
        }
    };
    let host_id = extract_optional_routing_string(&mut map, "hostId")?;
    let subscription_id = extract_optional_routing_string(&mut map, "subscriptionId")?;
    let host_window = extract_optional_routing_string(&mut map, "hostWindow")?;
    let workspace_id = extract_optional_routing_string(&mut map, "workspaceId")?;
    let cwd = extract_optional_routing_string(&mut map, "cwd")?;
    Ok((
        BrowserRoutingHints {
            explicit_host: subscription_id.or(host_id),
            host_window,
            workspace_id,
            cwd,
        },
        Value::Object(map),
    ))
}

fn validate_ref_fields_if_present(args: &Value) -> Result<(), BrowserToolError> {
    let Some(obj) = args.as_object() else {
        return Ok(());
    };
    for key in ["ref", "fromRef", "toRef", "sourceRef", "targetRef"] {
        if let Some(val) = obj.get(key) {
            let Some(ref_str) = val.as_str() else {
                return Err(BrowserToolError::InvalidElementRef(format!(
                    "'{key}' must be a string matching ^@e[0-9]+$"
                )));
            };
            validate_element_ref(ref_str)
                .map_err(|msg| BrowserToolError::InvalidElementRef(format!("'{key}': {msg}")))?;
        }
    }
    Ok(())
}

fn require_ref_field(args: &Value, key: &str) -> Result<(), BrowserToolError> {
    let Some(val) = args.get(key).and_then(Value::as_str) else {
        return Err(BrowserToolError::InvalidElementRef(format!(
            "Missing required element reference '{key}' matching ^@e[0-9]+$"
        )));
    };
    validate_element_ref(val)
        .map_err(|msg| BrowserToolError::InvalidElementRef(format!("'{key}': {msg}")))
}

fn require_browser_id_field(args: &Value) -> Result<(), BrowserToolError> {
    match args.get("browserId").and_then(Value::as_str) {
        Some(id) if !id.trim().is_empty() => Ok(()),
        _ => Err(BrowserToolError::InvalidArguments(
            "Missing required non-empty 'browserId'".to_owned(),
        )),
    }
}

/// Parses and validates a browser tool call into a strictly typed [`BrowserAutomationCommand`].
pub fn parse_browser_command(
    tool_name: &str,
    args: Value,
) -> Result<BrowserAutomationCommand, BrowserToolError> {
    match tool_name {
        "browser_list_tabs" => {
            let parsed: BrowserAutomationListTabsArgs = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::ListTabs { args: parsed })
        }
        "browser_new_tab" => {
            let parsed: BrowserAutomationNewTabArgs = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            if let Some(ref url) = parsed.url {
                validate_browser_url(url)
                    .map_err(|msg| BrowserToolError::InvalidUrl(msg.to_owned()))?;
            }
            Ok(BrowserAutomationCommand::NewTab { args: parsed })
        }
        "browser_snapshot" => {
            let parsed: BrowserAutomationTabTarget = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::Snapshot { args: parsed })
        }
        "browser_back" => {
            let parsed: BrowserAutomationTabTarget = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::Back { args: parsed })
        }
        "browser_forward" => {
            let parsed: BrowserAutomationTabTarget = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::Forward { args: parsed })
        }
        "browser_reload" => {
            let parsed: BrowserAutomationTabTarget = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::Reload { args: parsed })
        }
        "browser_close_tab" => {
            let parsed: BrowserAutomationTabTarget = serde_json::from_value(args)
                .map_err(|err| BrowserToolError::InvalidArguments(err.to_string()))?;
            Ok(BrowserAutomationCommand::CloseTab { args: parsed })
        }
        "browser_navigate" => {
            require_browser_id_field(&args)?;
            let Some(url) = args.get("url").and_then(Value::as_str) else {
                return Err(BrowserToolError::InvalidUrl(
                    "browser_navigate requires a string 'url'".to_owned(),
                ));
            };
            validate_browser_url(url)
                .map_err(|msg| BrowserToolError::InvalidUrl(msg.to_owned()))?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Navigate { args })
        }
        "browser_click" => {
            require_browser_id_field(&args)?;
            require_ref_field(&args, "ref")?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Click { args })
        }
        "browser_fill" => {
            require_browser_id_field(&args)?;
            require_ref_field(&args, "ref")?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Fill { args })
        }
        "browser_hover" => {
            require_browser_id_field(&args)?;
            require_ref_field(&args, "ref")?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Hover { args })
        }
        "browser_select" => {
            require_browser_id_field(&args)?;
            require_ref_field(&args, "ref")?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Select { args })
        }
        "browser_upload" => {
            require_browser_id_field(&args)?;
            require_ref_field(&args, "ref")?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Upload { args })
        }
        "browser_drag" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            let has_from_to = args.get("fromRef").is_some() && args.get("toRef").is_some();
            let has_src_dst = args.get("sourceRef").is_some() && args.get("targetRef").is_some();
            if !has_from_to && !has_src_dst {
                return Err(BrowserToolError::InvalidElementRef(
                    "browser_drag requires ('fromRef' and 'toRef') or ('sourceRef' and 'targetRef') matching ^@e[0-9]+$".to_owned(),
                ));
            }
            Ok(BrowserAutomationCommand::Drag { args })
        }
        "browser_wait" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Wait { args })
        }
        "browser_type" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Type { args })
        }
        "browser_keypress" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Keypress { args })
        }
        "browser_screenshot" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Screenshot { args })
        }
        "browser_logs" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Logs { args })
        }
        "browser_evaluate" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Evaluate { args })
        }
        "browser_scroll" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Scroll { args })
        }
        "browser_resize" => {
            require_browser_id_field(&args)?;
            validate_ref_fields_if_present(&args)?;
            Ok(BrowserAutomationCommand::Resize { args })
        }
        other => Err(BrowserToolError::InvalidArguments(format!(
            "Unsupported browser automation command tool '{other}'"
        ))),
    }
}

fn decode_execute_response_payload(
    command_name: &str,
    payload: Value,
) -> Result<Value, BrowserToolError> {
    let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok {
        let mut result = payload.get("result").cloned().unwrap_or(Value::Null);
        if let Value::String(raw) = &result {
            let trimmed = raw.trim();
            if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
            {
                result = parsed;
            }
        }
        if command_name == "screenshot"
            && let Some(obj) = result.as_object_mut()
        {
            if !obj.contains_key("dataBase64")
                && let Some(raw_data) = obj
                    .remove("data")
                    .and_then(|v| match v {
                        Value::String(s) if !s.trim().is_empty() => Some(s),
                        _ => None,
                    })
            {
                obj.insert("dataBase64".to_owned(), Value::String(raw_data));
            }
            if !obj.contains_key("mimeType") {
                obj.insert("mimeType".to_owned(), Value::String("image/png".to_owned()));
            }
            if !obj.contains_key("command") {
                obj.insert("command".to_owned(), Value::String("screenshot".to_owned()));
            }
        }
        if let Some(dialogs) = payload.get("dialogs")
            && let Some(obj) = result.as_object_mut()
            && !obj.contains_key("dialogs")
        {
            obj.insert("dialogs".to_owned(), dialogs.clone());
        }
        return Ok(result);
    }
    let msg = match payload.get("error") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(obj)) => obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Browser automation command failed")
            .to_owned(),
        Some(other) => other.to_string(),
        None => "Browser automation command failed".to_owned(),
    };
    Err(BrowserToolError::RemoteError(msg))
}

fn browser_def(name: &str, description: &str, input_schema: Value) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        group: ToolGroup::Browser,
        description: description.to_owned(),
        input_schema,
        internal_only: false,
        required_permission: None,
        load_mode: "essential".to_owned(),
    }
}

/// Returns the canonical definitions for all 23 internal Agent browser tools.
pub fn browser_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        browser_def(
            "browser_list_hosts",
            "List connected browser automation hosts visible to the current workspace.",
            json!({
                "type": "object",
                "properties": {
                    "hostWindow": { "type": "string" },
                    "workspaceId": { "type": "string" }
                }
            }),
        ),
        browser_def(
            "browser_list_tabs",
            "List open tabs in the targeted browser host.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        browser_def(
            "browser_new_tab",
            "Open a new browser tab, optionally navigating to an http:// or https:// URL.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
        browser_def(
            "browser_snapshot",
            "Capture a structured accessibility snapshot of a browser tab.",
            json!({
                "type": "object",
                "properties": { "browserId": { "type": "string" } },
                "required": ["browserId"],
                "additionalProperties": false
            }),
        ),
        browser_def(
            "browser_click",
            "Click an element reference (matching ^@e[0-9]+$) in a browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" }
                },
                "required": ["browserId", "ref"]
            }),
        ),
        browser_def(
            "browser_fill",
            "Fill a text input reference (matching ^@e[0-9]+$) in a browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["browserId", "ref", "value"]
            }),
        ),
        browser_def(
            "browser_wait",
            "Wait for text, URL, or timeout condition in a browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "text": { "type": "string" },
                    "url": { "type": "string" },
                    "timeoutMs": { "type": "integer" }
                },
                "required": ["browserId"]
            }),
        ),
        browser_def(
            "browser_type",
            "Type raw text into the focused element or an optional element reference.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "text": { "type": "string" },
                    "ref": { "type": "string" }
                },
                "required": ["browserId", "text"]
            }),
        ),
        browser_def(
            "browser_keypress",
            "Send a keypress event strictly inside the targeted browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "key": { "type": "string" },
                    "modifiers": { "type": "array", "items": { "type": "string" } },
                    "ref": { "type": "string" }
                },
                "required": ["browserId", "key"]
            }),
        ),
        browser_def(
            "browser_navigate",
            "Navigate a browser tab to an http:// or https:// URL.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "url": { "type": "string" }
                },
                "required": ["browserId", "url"]
            }),
        ),
        browser_def(
            "browser_back",
            "Navigate backward in a browser tab history.",
            json!({
                "type": "object",
                "properties": { "browserId": { "type": "string" } },
                "required": ["browserId"],
                "additionalProperties": false
            }),
        ),
        browser_def(
            "browser_forward",
            "Navigate forward in a browser tab history.",
            json!({
                "type": "object",
                "properties": { "browserId": { "type": "string" } },
                "required": ["browserId"],
                "additionalProperties": false
            }),
        ),
        browser_def(
            "browser_reload",
            "Reload the current page in a browser tab.",
            json!({
                "type": "object",
                "properties": { "browserId": { "type": "string" } },
                "required": ["browserId"],
                "additionalProperties": false
            }),
        ),
        browser_def(
            "browser_screenshot",
            "Capture a PNG screenshot of a browser tab as an inline image/png MCP content block.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "fullPage": { "type": "boolean" }
                },
                "required": ["browserId"]
            }),
        ),
        browser_def(
            "browser_upload",
            "Upload local files to a file input element reference.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" },
                    "paths": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["browserId", "ref", "paths"]
            }),
        ),
        browser_def(
            "browser_hover",
            "Hover over an element reference (matching ^@e[0-9]+$) in a browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" }
                },
                "required": ["browserId", "ref"]
            }),
        ),
        browser_def(
            "browser_select",
            "Select an option on a <select> element reference.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["browserId", "ref", "value"]
            }),
        ),
        browser_def(
            "browser_drag",
            "Drag one element reference onto another (fromRef/toRef or sourceRef/targetRef).",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "fromRef": { "type": "string" },
                    "toRef": { "type": "string" },
                    "sourceRef": { "type": "string" },
                    "targetRef": { "type": "string" }
                },
                "required": ["browserId"]
            }),
        ),
        browser_def(
            "browser_logs",
            "Fetch console and network logs captured for a browser tab.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "level": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "required": ["browserId"]
            }),
        ),
        browser_def(
            "browser_evaluate",
            "Evaluate JavaScript inside a browser tab context.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "script": { "type": "string" }
                },
                "required": ["browserId", "script"]
            }),
        ),
        browser_def(
            "browser_scroll",
            "Scroll the browser tab viewport or a referenced element.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "ref": { "type": "string" },
                    "deltaX": { "type": "number" },
                    "deltaY": { "type": "number" },
                    "direction": { "type": "string" }
                },
                "required": ["browserId"]
            }),
        ),
        browser_def(
            "browser_resize",
            "Resize a browser tab viewport.",
            json!({
                "type": "object",
                "properties": {
                    "browserId": { "type": "string" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["browserId", "width", "height"]
            }),
        ),
        browser_def(
            "browser_close_tab",
            "Close an open browser tab.",
            json!({
                "type": "object",
                "properties": { "browserId": { "type": "string" } },
                "required": ["browserId"],
                "additionalProperties": false
            }),
        ),
    ]
}

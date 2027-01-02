//! Typed DTOs, request builders, and reverse-RPC validation for in-app browser profiles, proxies, and automation.

use lyrel_protocol::session::browser_automation::BrowserAutomationExecuteRequest;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::dto::{opt_bool, opt_str, payload_of, req_str, str_vec};
use crate::error::{CODE_INVALID_ARGUMENT, CODE_RPC_ERROR, coded_error};

// -----------------------------------------------------------------------------
// Browser DTOs & reverse-RPC validation
// -----------------------------------------------------------------------------

/// Metadata for one isolated `(route, profile)` browser partition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfileDto {
    /// Route key this profile belongs to.
    pub route: String,
    /// Stable profile identifier (`"default"` for the built-in partition).
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Whether this entry is the protected built-in `Default` profile.
    pub is_default: bool,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: u64,
    /// Absolute dedicated data directory path (WebView2 `userDataFolder`).
    pub data_dir: String,
}

/// Runtime status of a remote host's shared loopback SOCKS5 browser proxy.
///
/// One-time tunnel tickets and credentials are intentionally absent from this DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProxyStatusDto {
    /// Owning client-side host identifier.
    pub host_id: String,
    /// Whether the loopback SOCKS5 proxy listener and tunnel are currently active.
    pub active: bool,
    /// Bound `127.0.0.1` ephemeral TCP port when active.
    pub local_port: Option<u16>,
    /// Formatted `socks5://127.0.0.1:<port>` URI when active.
    pub proxy_url: Option<String>,
    /// Sanitized last error message when startup failed or tunnel dropped.
    pub error: Option<String>,
}

/// Confirmation returned by `HostApi.registerBrowserHost`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHostRegistrationDto {
    /// Server-assigned subscription identifier owning this host registration.
    pub subscription_id: String,
    /// Host kind descriptor (e.g. `"desktop"`).
    pub host_kind: String,
    /// Optional display label for the host.
    pub label: Option<String>,
    /// Optional instance identifier.
    pub instance_id: Option<String>,
    /// Optional owning host window key used for routing.
    pub host_window: Option<String>,
    /// Optional owning workspace identifier used for routing.
    pub workspace_id: Option<String>,
    /// Supported browser automation command names.
    pub supported_commands: Vec<String>,
    /// Whether the registration is active on the daemon.
    pub registered: bool,
}

/// Inbound `browser.automation.execute.request` event forwarded from daemon to TSX/WebView.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAutomationEventDto {
    /// Client-side host identifier that received the reverse RPC.
    pub host_id: String,
    /// Optional subscription identifier targeted by the daemon.
    pub subscription_id: Option<String>,
    /// Correlating request identifier echoed in `browser.automation.execute.response`.
    pub request_id: String,
    /// Optional originating agent identifier.
    pub agent_id: Option<String>,
    /// Optional working directory context.
    pub cwd: Option<String>,
    /// Optional owning workspace identifier.
    pub workspace_id: Option<String>,
    /// Validated browser automation command name (e.g. `"new_tab"`, `"click"`).
    pub command_name: String,
    /// Strictly validated raw JSON request string passed to `BrowserAutomationDispatcher`.
    pub raw_request_json: String,
}

/// Builds a wire JSON request for `browser.host.register.request`.
pub fn build_browser_host_register_request(
    host_kind: &str,
    label: Option<String>,
    instance_id: Option<String>,
    host_window: Option<String>,
    workspace_id: Option<String>,
    supported_commands: Vec<String>,
) -> Value {
    let mut msg = json!({
        "type": "browser.host.register.request",
        "hostKind": host_kind,
        "supportedCommands": supported_commands,
    });
    if let Some(l) = label {
        msg["label"] = Value::String(l);
    }
    if let Some(inst) = instance_id {
        msg["instanceId"] = Value::String(inst);
    }
    if let Some(win) = host_window {
        msg["hostWindow"] = Value::String(win);
    }
    if let Some(ws) = workspace_id {
        msg["workspaceId"] = Value::String(ws);
    }
    msg
}

/// Parses a `browser.host.register.response` message into [`BrowserHostRegistrationDto`].
pub fn parse_browser_host_register_response(
    v: &Value,
) -> Result<BrowserHostRegistrationDto, String> {
    let p = payload_of(v);
    Ok(BrowserHostRegistrationDto {
        subscription_id: req_str(p, "subscriptionId")?,
        host_kind: req_str(p, "hostKind")?,
        label: opt_str(p, "label"),
        instance_id: opt_str(p, "instanceId"),
        host_window: opt_str(p, "hostWindow"),
        workspace_id: opt_str(p, "workspaceId"),
        supported_commands: str_vec(p, "supportedCommands"),
        registered: opt_bool(p, "registered").unwrap_or(false),
    })
}

/// Strictly validates and converts an inbound `browser.automation.execute.request` JSON frame.
pub fn parse_browser_automation_execute_event(
    host_id: &str,
    raw: &Value,
) -> Result<BrowserAutomationEventDto, String> {
    let raw_request_json = serde_json::to_string(raw)
        .map_err(|err| coded_error(CODE_RPC_ERROR, err.to_string(), false))?;
    let req: BrowserAutomationExecuteRequest =
        serde_json::from_value(raw.clone()).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("strict browser.automation.execute.request validation failed: {err}"),
                false,
            )
        })?;
    if req.kind != "browser.automation.execute.request" {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "unexpected message type for browser automation event",
            false,
        ));
    }
    Ok(BrowserAutomationEventDto {
        host_id: host_id.to_owned(),
        subscription_id: req.subscription_id,
        request_id: req.request_id,
        agent_id: req.agent_id,
        cwd: req.cwd,
        workspace_id: req.workspace_id,
        command_name: req.command.name().to_owned(),
        raw_request_json,
    })
}

/// Validates an outbound `browser.automation.execute.response` JSON string before sending.
pub fn validate_browser_automation_response(raw_json: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(raw_json).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid browser automation response JSON: {err}"),
            false,
        )
    })?;
    if value.get("type").and_then(Value::as_str) != Some("browser.automation.execute.response") {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "response type must be 'browser.automation.execute.response'",
            false,
        ));
    }
    let req_id = value
        .get("payload")
        .and_then(|p| p.get("requestId"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    if req_id.is_none() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "response payload.requestId must be non-empty",
            false,
        ));
    }
    Ok(value)
}

// -----------------------------------------------------------------------------

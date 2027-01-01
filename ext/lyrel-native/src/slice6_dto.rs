//! Typed DTOs, pure JSON builders/parsers, and `wasm32`-clean workflow YAML validator
//! for Slice 6: In-app Browser, Workspace Scripts/Services, Schedules, and Durable Workflows.
//!
//! All types and validators compile cleanly on `wasm32-unknown-unknown` with zero OS, network,
//! or async runtime dependencies. Cookies, OAuth tokens, and proxy tickets are never logged
//! or exposed through these DTOs.

use lyrel_protocol::session::browser_automation::BrowserAutomationExecuteRequest;
use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::validator::{Diagnostic, DiagnosticSeverity};
use lyrel_workflows::yaml::compile_workflow_yaml;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{CODE_INVALID_ARGUMENT, CODE_RPC_ERROR, coded_error};

/// Maximum workflow YAML payload accepted by client-side validation (`256 KiB`).
pub const MAX_WORKFLOW_YAML_BYTES: usize = 256 * 1024;

// -----------------------------------------------------------------------------
// Workflow YAML/IR client validator (`wasm32`-clean, zero daemon round-trip)
// -----------------------------------------------------------------------------

/// Structured diagnostic returned by workflow YAML compilation or static validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDiagnosticDto {
    /// Severity level (`"error"` or `"warning"`).
    pub severity: String,
    /// Stable programmatic diagnostic code.
    pub code: String,
    /// Dot/index path inside the workflow document (e.g. `"$.states.loop_step"`).
    pub path: String,
    /// Optional 1-indexed source line number.
    pub line: Option<u32>,
    /// Optional 1-indexed source column number.
    pub column: Option<u32>,
    /// Human-readable message explaining the issue.
    pub message: String,
    /// Optional display source path supplied during validation.
    pub source_path: Option<String>,
}

/// Result of client-side `lyrel-workflows` YAML compilation and cycle-safety validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowYamlValidationDto {
    /// Whether the YAML compiled and passed static validation with zero errors.
    pub valid: bool,
    /// Parsed workflow definition identifier when compilation succeeded.
    pub workflow_id: Option<String>,
    /// Declared subject conflict policy (`"signal"`, `"queue"`, `"ignore"`, `"cancel_previous"`).
    pub conflict_policy: Option<String>,
    /// Initial state identifier when compilation succeeded.
    pub initial_state: Option<String>,
    /// Sorted list of declared state identifiers when compilation succeeded.
    pub states: Vec<String>,
    /// Blocking syntax, reference, or bounded-cycle errors.
    pub errors: Vec<WorkflowDiagnosticDto>,
    /// Non-blocking warnings emitted during compilation or validation.
    pub warnings: Vec<WorkflowDiagnosticDto>,
}

/// Stateless client-side workflow YAML/IR validator backed by `lyrel-workflows`.
#[module]
pub struct WorkflowValidator;

#[module]
impl WorkflowValidator {
    /// Validates a workflow YAML document locally (including on Web/`wasm32`) without a daemon round-trip.
    pub fn validate_yaml(yaml: String, source_path: Option<String>) -> WorkflowYamlValidationDto {
        validate_workflow_yaml_local(&yaml, source_path.as_deref())
    }
}

/// Compiles and statically validates workflow YAML using the pure-Rust `lyrel-workflows` crate.
///
/// Catches YAML syntax errors, missing state references, unbounded cycles, and self-referencing
/// `onMaxLoopsExceeded` escapes without contacting any daemon.
pub fn validate_workflow_yaml_local(
    yaml: &str,
    source_path: Option<&str>,
) -> WorkflowYamlValidationDto {
    let source_owned = source_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if yaml.trim().is_empty() {
        return WorkflowYamlValidationDto {
            valid: false,
            workflow_id: None,
            conflict_policy: None,
            initial_state: None,
            states: Vec::new(),
            errors: vec![WorkflowDiagnosticDto {
                severity: "error".to_owned(),
                code: "EMPTY_WORKFLOW".to_owned(),
                path: "$".to_owned(),
                line: None,
                column: None,
                message: "workflow YAML must not be empty".to_owned(),
                source_path: source_owned,
            }],
            warnings: Vec::new(),
        };
    }

    if yaml.len() > MAX_WORKFLOW_YAML_BYTES {
        return WorkflowYamlValidationDto {
            valid: false,
            workflow_id: None,
            conflict_policy: None,
            initial_state: None,
            states: Vec::new(),
            errors: vec![WorkflowDiagnosticDto {
                severity: "error".to_owned(),
                code: "WORKFLOW_TOO_LARGE".to_owned(),
                path: "$".to_owned(),
                line: None,
                column: None,
                message: format!("workflow YAML exceeds {MAX_WORKFLOW_YAML_BYTES} bytes"),
                source_path: source_owned,
            }],
            warnings: Vec::new(),
        };
    }

    match compile_workflow_yaml(yaml) {
        Ok(compiled) => {
            let conflict_policy = compiled
                .ir
                .subject
                .as_ref()
                .map(|s| conflict_policy_str(s.on_conflict).to_owned());
            let mut states: Vec<String> = compiled.ir.states.keys().cloned().collect();
            states.sort();
            let warnings = compiled
                .warnings
                .into_iter()
                .map(|d| map_workflow_diagnostic(d, source_owned.as_deref()))
                .collect();
            WorkflowYamlValidationDto {
                valid: true,
                workflow_id: Some(compiled.ir.id),
                conflict_policy,
                initial_state: Some(compiled.ir.initial),
                states,
                errors: Vec::new(),
                warnings,
            }
        }
        Err(diagnostics) => {
            let mut errors = Vec::new();
            let mut warnings = Vec::new();
            for diag in diagnostics {
                let mapped = map_workflow_diagnostic(diag, source_owned.as_deref());
                if mapped.severity == "warning" {
                    warnings.push(mapped);
                } else {
                    errors.push(mapped);
                }
            }
            WorkflowYamlValidationDto {
                valid: false,
                workflow_id: None,
                conflict_policy: None,
                initial_state: None,
                states: Vec::new(),
                errors,
                warnings,
            }
        }
    }
}

fn conflict_policy_str(policy: SubjectConflictPolicy) -> &'static str {
    match policy {
        SubjectConflictPolicy::Signal => "signal",
        SubjectConflictPolicy::Queue => "queue",
        SubjectConflictPolicy::Ignore => "ignore",
        SubjectConflictPolicy::CancelPrevious => "cancel_previous",
    }
}

fn map_workflow_diagnostic(diag: Diagnostic, source_path: Option<&str>) -> WorkflowDiagnosticDto {
    let severity = match diag.severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
    };
    WorkflowDiagnosticDto {
        severity: severity.to_owned(),
        code: diag.code,
        path: diag.path,
        line: diag.line.and_then(|n| u32::try_from(n).ok()),
        column: diag.column.and_then(|n| u32::try_from(n).ok()),
        message: diag.message,
        source_path: source_path.map(ToOwned::to_owned),
    }
}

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
// Workspace scripts & Services DTOs
// -----------------------------------------------------------------------------

/// Public tunnel summary attached to a running workspace **Service**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptTunnelSummaryDto {
    /// Associated tunnel exposure identifier.
    pub exposure_id: String,
    /// Tunnel provider identifier (e.g. `"cloudflared"`, `"tailscale-funnel"`).
    pub provider_id: String,
    /// Lifecycle state (`"connecting"`, `"ready"`, `"reconnecting"`, `"error"`, `"closed"`).
    pub state: String,
    /// Public URL once ready, or `null`.
    pub url: Option<String>,
    /// URL stability classification (`"ephemeral"` or `"stable"`), if known.
    pub stability: Option<String>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state == "error"`.
    pub error: Option<String>,
}

/// Runtime status snapshot for one declared workspace script or long-running service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatusEntryDto {
    /// Script or service name declared in `lyrel.json` / `paseo.json`.
    pub name: String,
    /// Classification (`"script"` or `"service"`), if specified.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Lifecycle state (`"idle"`, `"starting"`, `"running"`, `"stopping"`, `"stopped"`, `"failed"`).
    pub status: String,
    /// Optional command string displayed in UI.
    pub command: Option<String>,
    /// Optional allocated TCP port (`1..=65535`).
    pub port: Option<u16>,
    /// Optional OS process identifier while running.
    pub pid: Option<u32>,
    /// Optional `ScriptHealthMonitor` state (`"pending"`, `"healthy"`, `"unhealthy"`).
    pub health: Option<String>,
    /// Optional human-readable health probe detail.
    pub health_detail: Option<String>,
    /// Optional exit code after termination.
    pub exit_code: Option<i32>,
    /// Optional error message when startup or execution fails.
    pub error: Option<String>,
    /// Optional ISO-8601 start timestamp.
    pub started_at: Option<String>,
    /// Optional ISO-8601 last-update timestamp.
    pub updated_at: Option<String>,
    /// Optional active or recent public tunnel summary for this service.
    pub tunnel: Option<ScriptTunnelSummaryDto>,
}

/// Streaming `script_status_update` event emitted when scripts or service health change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatusUpdateDto {
    /// Client-side host identifier.
    pub host_id: String,
    /// Affected workspace identifier.
    pub workspace_id: String,
    /// Updated script and service entries for the workspace.
    pub scripts: Vec<ScriptStatusEntryDto>,
}

/// Result of `startWorkspaceScript` / `stopWorkspaceScript`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptActionResultDto {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target script or service name.
    pub script_name: String,
    /// Whether the action succeeded.
    pub ok: bool,
    /// Optional updated script status snapshot.
    pub script: Option<ScriptStatusEntryDto>,
    /// Optional terminal session identifier streaming script output.
    pub terminal_id: Option<String>,
    /// Optional error message when `ok` is `false`.
    pub error: Option<String>,
}

/// Result of `openWorkspaceScriptTunnel` / `closeWorkspaceScriptTunnel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptTunnelResultDto {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target service name.
    pub script_name: String,
    /// Whether the tunnel operation succeeded.
    pub ok: bool,
    /// Resulting tunnel summary when available.
    pub tunnel: Option<ScriptTunnelSummaryDto>,
    /// Optional error message when `ok` is `false`.
    pub error: Option<String>,
}

/// Bounded ring-buffer output snapshot for a workspace script or service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputDto {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target script or service name.
    pub script_name: String,
    /// Latest retained UTF-8 output text.
    pub text: String,
    /// Whether older output bytes were evicted due to the ring buffer limit.
    pub truncated: bool,
    /// Configured ring buffer ceiling in bytes.
    pub max_bytes: u64,
}

/// Streaming script/service output chunk update event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputUpdateDto {
    /// Client-side host identifier.
    pub host_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target script or service name.
    pub script_name: String,
    /// Incremental UTF-8 output chunk appended in this update.
    pub chunk: String,
    /// Latest full retained UTF-8 output text.
    pub text: String,
    /// Whether older output bytes were evicted due to the ring buffer limit.
    pub truncated: bool,
}

fn parse_script_tunnel_summary(v: &Value) -> Result<ScriptTunnelSummaryDto, String> {
    Ok(ScriptTunnelSummaryDto {
        exposure_id: req_str(v, "exposureId")?,
        provider_id: req_str(v, "providerId")?,
        state: req_str(v, "state")?,
        url: opt_str(v, "url"),
        stability: opt_str(v, "stability"),
        detail: opt_str(v, "detail"),
        error: opt_str(v, "error"),
    })
}

/// Parses a single `ScriptStatusEntry` JSON object.
pub fn parse_script_status_entry(v: &Value) -> Result<ScriptStatusEntryDto, String> {
    let tunnel = match v.get("tunnel") {
        Some(t) if !t.is_null() => Some(parse_script_tunnel_summary(t)?),
        _ => None,
    };
    Ok(ScriptStatusEntryDto {
        name: req_str(v, "name")?,
        kind: opt_str(v, "type"),
        status: req_str(v, "status")?,
        command: opt_str(v, "command"),
        port: opt_u16(v, "port"),
        pid: opt_u32(v, "pid"),
        health: opt_str(v, "health"),
        health_detail: opt_str(v, "healthDetail"),
        exit_code: opt_i32(v, "exitCode"),
        error: opt_str(v, "error"),
        started_at: opt_str(v, "startedAt"),
        updated_at: opt_str(v, "updatedAt"),
        tunnel,
    })
}

/// Parses a `script_status_update` notification payload into [`ScriptStatusUpdateDto`].
pub fn parse_script_status_update(
    host_id: &str,
    payload: &Value,
) -> Result<ScriptStatusUpdateDto, String> {
    let p = payload_of(payload);
    let workspace_id = req_str(p, "workspaceId")?;
    let scripts = p
        .get("scripts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_script_status_entry)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(ScriptStatusUpdateDto {
        host_id: host_id.to_owned(),
        workspace_id,
        scripts,
    })
}

/// Parses a `workspace.script.list.response` message.
pub fn parse_script_list_response(v: &Value) -> Result<Vec<ScriptStatusEntryDto>, String> {
    let p = payload_of(v);
    p.get("scripts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_script_status_entry)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

/// Parses `start_workspace_script_response`, `workspace.script.start.response`, or `stop.response`.
pub fn parse_script_action_response(v: &Value) -> Result<ScriptActionResultDto, String> {
    let p = payload_of(v);
    let script = match p.get("script") {
        Some(s) if !s.is_null() => Some(parse_script_status_entry(s)?),
        _ => None,
    };
    Ok(ScriptActionResultDto {
        workspace_id: req_str(p, "workspaceId")?,
        script_name: req_str(p, "scriptName")?,
        ok: opt_bool(p, "ok").unwrap_or(false),
        script,
        terminal_id: opt_str(p, "terminalId"),
        error: opt_str(p, "error"),
    })
}

/// Parses `workspace.script.tunnel.open.response` or `close.response`.
pub fn parse_script_tunnel_response(v: &Value) -> Result<ScriptTunnelResultDto, String> {
    let p = payload_of(v);
    let tunnel = match p.get("tunnel") {
        Some(t) if !t.is_null() => Some(parse_script_tunnel_summary(t)?),
        _ => None,
    };
    Ok(ScriptTunnelResultDto {
        workspace_id: req_str(p, "workspaceId")?,
        script_name: req_str(p, "scriptName")?,
        ok: opt_bool(p, "ok").unwrap_or(false),
        tunnel,
        error: opt_str(p, "error"),
    })
}

/// Parses `lyrel.script.output.response` or `workspace.script.output.response` into [`ScriptOutputDto`].
pub fn parse_script_output_response(v: &Value) -> Result<ScriptOutputDto, String> {
    let p = payload_of(v);
    if opt_bool(p, "ok") == Some(false) {
        return Err(coded_error(
            CODE_RPC_ERROR,
            opt_str(p, "error").unwrap_or_else(|| "script output lookup failed".to_owned()),
            false,
        ));
    }
    Ok(ScriptOutputDto {
        workspace_id: req_str(p, "workspaceId")?,
        script_name: req_str(p, "scriptName")?,
        text: opt_str(p, "text").unwrap_or_default(),
        truncated: opt_bool(p, "truncated").unwrap_or(false),
        max_bytes: opt_u64(p, "maxBytes").unwrap_or(128 * 1024),
    })
}

/// Parses a `lyrel.script.output.update` / `script_output_update` payload into [`ScriptOutputUpdateDto`].
pub fn parse_script_output_update(
    host_id: &str,
    payload: &Value,
) -> Result<ScriptOutputUpdateDto, String> {
    let p = payload_of(payload);
    Ok(ScriptOutputUpdateDto {
        host_id: host_id.to_owned(),
        workspace_id: req_str(p, "workspaceId")?,
        script_name: req_str(p, "scriptName")?,
        chunk: opt_str(p, "chunk").unwrap_or_default(),
        text: opt_str(p, "text").unwrap_or_default(),
        truncated: opt_bool(p, "truncated").unwrap_or(false),
    })
}

// -----------------------------------------------------------------------------
// Schedules DTOs (`schedule/*`)
// -----------------------------------------------------------------------------

/// Single execution log entry for a persisted schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunLogEntryDto {
    /// Unique run identifier.
    pub run_id: String,
    /// Run status (e.g. `"running"`, `"succeeded"`, `"failed"`, `"interrupted"`).
    pub status: String,
    /// ISO-8601 start timestamp.
    pub started_at: String,
    /// Optional ISO-8601 finish timestamp.
    pub finished_at: Option<String>,
    /// Optional agent identifier associated with this run.
    pub agent_id: Option<String>,
    /// Optional sanitized failure message.
    pub error: Option<String>,
}

/// Flattened summary of a persisted **Schedule** record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRecordDto {
    /// Stable 8-hex schedule identifier.
    pub id: String,
    /// Optional human-readable display name.
    pub name: Option<String>,
    /// Prompt executed when the schedule triggers.
    pub prompt: String,
    /// Cadence kind (`"cron"`, `"once"`, or legacy `"every_ms"`).
    pub cadence_kind: String,
    /// 5-field cron expression when `cadenceKind == "cron"`.
    pub cron_expression: Option<String>,
    /// Optional IANA timezone identifier when `cadenceKind == "cron"`.
    pub timezone: Option<String>,
    /// ISO-8601 execution timestamp when `cadenceKind == "once"`.
    pub run_at: Option<String>,
    /// Legacy interval in milliseconds (`COMPAT(scheduleEveryMs)`).
    pub every_ms: Option<u64>,
    /// Target kind (`"existing_agent"` or `"new_agent"`).
    pub target_kind: String,
    /// Target agent identifier when `targetKind == "existing_agent"`.
    pub target_agent_id: Option<String>,
    /// Working directory when `targetKind == "new_agent"`.
    pub target_cwd: Option<String>,
    /// Optional provider identifier when `targetKind == "new_agent"`.
    pub target_provider: Option<String>,
    /// Optional model identifier when `targetKind == "new_agent"`.
    pub target_model: Option<String>,
    /// Optional mode identifier when `targetKind == "new_agent"`.
    pub target_mode_id: Option<String>,
    /// Lifecycle status (`"active"`, `"paused"`, or `"completed"`).
    pub status: String,
    /// Total number of recorded runs so far.
    pub run_count: u64,
    /// Optional maximum run count (loop convergence).
    pub max_runs: Option<u64>,
    /// Optional ISO-8601 expiry timestamp (loop convergence).
    pub expires_at: Option<String>,
    /// Whether spawned agents are archived on completion.
    pub archive_on_finish: Option<bool>,
    /// Next scheduled ISO-8601 execution timestamp, if active.
    pub next_run_at: Option<String>,
    /// ISO-8601 timestamp of the most recent run attempt.
    pub last_run_at: Option<String>,
    /// Optional error summary from the most recent failure.
    pub last_error: Option<String>,
}

/// Input payload for `HostApi.createSchedule`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCreateInputDto {
    /// Optional schedule display name.
    pub name: Option<String>,
    /// Prompt executed when the schedule triggers.
    pub prompt: String,
    /// Cadence kind (`"cron"`, `"once"`, or legacy `"every_ms"`).
    pub cadence_kind: String,
    /// Standard 5-field cron expression when `cadenceKind == "cron"`.
    pub cron_expression: Option<String>,
    /// Optional IANA timezone identifier (defaults to UTC).
    pub timezone: Option<String>,
    /// ISO-8601 execution timestamp when `cadenceKind == "once"`.
    pub run_at: Option<String>,
    /// Positive interval in milliseconds (`COMPAT(scheduleEveryMs)`).
    pub every_ms: Option<u64>,
    /// Target kind (`"existing_agent"` or `"new_agent"`).
    pub target_kind: String,
    /// Target agent identifier when `targetKind == "existing_agent"`.
    pub target_agent_id: Option<String>,
    /// Working directory when `targetKind == "new_agent"`.
    pub target_cwd: Option<String>,
    /// Optional provider identifier when `targetKind == "new_agent"`.
    pub target_provider: Option<String>,
    /// Optional model identifier when `targetKind == "new_agent"`.
    pub target_model: Option<String>,
    /// Optional mode identifier when `targetKind == "new_agent"`.
    pub target_mode_id: Option<String>,
    /// Optional maximum run cap (loop convergence).
    pub max_runs: Option<u64>,
    /// Optional ISO-8601 expiry timestamp (loop convergence).
    pub expires_at: Option<String>,
    /// Optional flag to trigger immediately after creation.
    pub run_on_create: Option<bool>,
    /// Optional flag to archive spawned agents upon finish.
    pub archive_on_finish: Option<bool>,
}

/// Input payload for `HostApi.updateSchedule`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleUpdateInputDto {
    /// Target schedule identifier.
    pub schedule_id: String,
    /// Optional updated display name.
    pub name: Option<String>,
    /// Optional updated prompt text.
    pub prompt: Option<String>,
    /// Optional updated cadence kind (`"cron"`, `"once"`, or `"every_ms"`).
    pub cadence_kind: Option<String>,
    /// Optional updated 5-field cron expression.
    pub cron_expression: Option<String>,
    /// Optional updated IANA timezone identifier.
    pub timezone: Option<String>,
    /// Optional updated ISO-8601 timestamp for `"once"` cadence.
    pub run_at: Option<String>,
    /// Optional updated interval in milliseconds (`COMPAT(scheduleEveryMs)`).
    pub every_ms: Option<u64>,
    /// Optional updated maximum run count.
    pub max_runs: Option<u64>,
    /// Optional updated ISO-8601 expiry timestamp.
    pub expires_at: Option<String>,
    /// Optional updated `archiveOnFinish` setting.
    pub archive_on_finish: Option<bool>,
}

/// Result of `HostApi.listSchedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListResultDto {
    /// All persisted schedule records.
    pub schedules: Vec<ScheduleRecordDto>,
}

/// Result of `HostApi.inspectSchedule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInspectResultDto {
    /// Detailed schedule record.
    pub schedule: ScheduleRecordDto,
}

/// Result of `HostApi.listScheduleLogs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLogsResultDto {
    /// Owning schedule identifier.
    pub schedule_id: String,
    /// Execution log entries ordered by recency.
    pub logs: Vec<ScheduleRunLogEntryDto>,
}

/// Result of schedule mutations (`create`, `update`, `pause`, `resume`, `delete`, `runOnce`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleActionResultDto {
    /// Target schedule identifier when known.
    pub schedule_id: Option<String>,
    /// Updated schedule record when present.
    pub schedule: Option<ScheduleRecordDto>,
    /// Execution log entry created by `runOnce` or `runOnCreate`.
    pub run: Option<ScheduleRunLogEntryDto>,
    /// Whether `create` matched an existing schedule via `(name, targetIdentity)` dedup.
    pub deduplicated: Option<bool>,
    /// Whether `delete` removed a matching schedule.
    pub deleted: Option<bool>,
}

fn build_cadence_value(
    kind: &str,
    cron_expression: Option<&str>,
    timezone: Option<&str>,
    run_at: Option<&str>,
    every_ms: Option<u64>,
) -> Result<Value, String> {
    match kind {
        "cron" => {
            let expr = cron_expression
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        "cronExpression is required for cron schedules",
                        false,
                    )
                })?;
            let mut cadence = json!({
                "kind": "cron",
                "expression": expr,
            });
            if let Some(tz) = timezone.map(str::trim).filter(|s| !s.is_empty()) {
                cadence["timezone"] = Value::String(tz.to_owned());
            }
            Ok(cadence)
        }
        "once" => {
            let ts = run_at
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        "runAt is required for once schedules",
                        false,
                    )
                })?;
            Ok(json!({
                "kind": "once",
                "runAt": ts,
            }))
        }
        "every_ms" => {
            let ms = every_ms.filter(|&v| v > 0).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    "everyMs must be greater than zero",
                    false,
                )
            })?;
            Ok(json!({
                "kind": "every_ms",
                "everyMs": ms,
            }))
        }
        other => Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid schedule cadenceKind '{other}'"),
            false,
        )),
    }
}

/// Validates and builds the wire JSON request for `schedule/create`.
pub fn build_schedule_create_request(input: &ScheduleCreateInputDto) -> Result<Value, String> {
    let cadence = build_cadence_value(
        &input.cadence_kind,
        input.cron_expression.as_deref(),
        input.timezone.as_deref(),
        input.run_at.as_deref(),
        input.every_ms,
    )?;
    let target = match input.target_kind.as_str() {
        "existing_agent" => {
            let agent_id = input
                .target_agent_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        "targetAgentId is required for existing_agent schedules",
                        false,
                    )
                })?;
            json!({
                "kind": "existing_agent",
                "agentId": agent_id,
            })
        }
        "new_agent" => {
            let cwd = input
                .target_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        "targetCwd is required for new_agent schedules",
                        false,
                    )
                })?;
            let mut obj = json!({
                "kind": "new_agent",
                "cwd": cwd,
            });
            if let Some(ref p) = input.target_provider {
                obj["provider"] = Value::String(p.clone());
            }
            if let Some(ref m) = input.target_model {
                obj["model"] = Value::String(m.clone());
            }
            if let Some(ref mode) = input.target_mode_id {
                obj["modeId"] = Value::String(mode.clone());
            }
            obj
        }
        other => {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                format!("invalid schedule targetKind '{other}'"),
                false,
            ));
        }
    };

    let mut msg = json!({
        "type": "schedule/create",
        "prompt": input.prompt,
        "cadence": cadence,
        "target": target,
    });
    if let Some(ref name) = input.name {
        msg["name"] = Value::String(name.clone());
    }
    if let Some(max_runs) = input.max_runs {
        msg["maxRuns"] = Value::from(max_runs);
    }
    if let Some(ref expires_at) = input.expires_at {
        msg["expiresAt"] = Value::String(expires_at.clone());
    }
    if let Some(run_on_create) = input.run_on_create {
        msg["runOnCreate"] = Value::Bool(run_on_create);
    }
    if let Some(archive_on_finish) = input.archive_on_finish {
        msg["archiveOnFinish"] = Value::Bool(archive_on_finish);
    }
    Ok(msg)
}

/// Validates and builds the wire JSON request for `schedule/update`.
pub fn build_schedule_update_request(input: &ScheduleUpdateInputDto) -> Result<Value, String> {
    let mut msg = json!({
        "type": "schedule/update",
        "scheduleId": input.schedule_id,
    });
    if let Some(ref name) = input.name {
        msg["name"] = Value::String(name.clone());
    }
    if let Some(ref prompt) = input.prompt {
        msg["prompt"] = Value::String(prompt.clone());
    }
    if let Some(ref kind) = input.cadence_kind {
        let cadence = build_cadence_value(
            kind,
            input.cron_expression.as_deref(),
            input.timezone.as_deref(),
            input.run_at.as_deref(),
            input.every_ms,
        )?;
        msg["cadence"] = cadence;
    }
    if let Some(max_runs) = input.max_runs {
        msg["maxRuns"] = Value::from(max_runs);
    }
    if let Some(ref expires_at) = input.expires_at {
        msg["expiresAt"] = Value::String(expires_at.clone());
    }
    if let Some(archive_on_finish) = input.archive_on_finish {
        msg["archiveOnFinish"] = Value::Bool(archive_on_finish);
    }
    Ok(msg)
}

/// Parses a single `ScheduleRecord` JSON object.
pub fn parse_schedule_record(v: &Value) -> Result<ScheduleRecordDto, String> {
    let cadence = v.get("cadence").unwrap_or(&Value::Null);
    let target = v.get("target").unwrap_or(&Value::Null);
    Ok(ScheduleRecordDto {
        id: req_str(v, "id")?,
        name: opt_str(v, "name"),
        prompt: req_str(v, "prompt")?,
        cadence_kind: req_str(cadence, "kind")?,
        cron_expression: opt_str(cadence, "expression"),
        timezone: opt_str(cadence, "timezone"),
        run_at: opt_str(cadence, "runAt"),
        every_ms: opt_u64(cadence, "everyMs"),
        target_kind: req_str(target, "kind")?,
        target_agent_id: opt_str(target, "agentId"),
        target_cwd: opt_str(target, "cwd"),
        target_provider: opt_str(target, "provider"),
        target_model: opt_str(target, "model"),
        target_mode_id: opt_str(target, "modeId"),
        status: req_str(v, "status")?,
        run_count: opt_u64(v, "runCount").unwrap_or(0),
        max_runs: opt_u64(v, "maxRuns"),
        expires_at: opt_str(v, "expiresAt"),
        archive_on_finish: opt_bool(v, "archiveOnFinish"),
        next_run_at: opt_str(v, "nextRunAt"),
        last_run_at: opt_str(v, "lastRunAt"),
        last_error: opt_str(v, "lastError"),
    })
}

/// Parses a single `ScheduleRunLogEntry` JSON object.
pub fn parse_schedule_log_entry(v: &Value) -> Result<ScheduleRunLogEntryDto, String> {
    Ok(ScheduleRunLogEntryDto {
        run_id: req_str(v, "runId")?,
        status: req_str(v, "status")?,
        started_at: req_str(v, "startedAt")?,
        finished_at: opt_str(v, "finishedAt"),
        agent_id: opt_str(v, "agentId"),
        error: opt_str(v, "error"),
    })
}

/// Parses a `schedule/list/response` message.
pub fn parse_schedule_list_response(v: &Value) -> Result<ScheduleListResultDto, String> {
    let p = payload_of(v);
    let schedules = p
        .get("schedules")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_schedule_record)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(ScheduleListResultDto { schedules })
}

/// Parses a `schedule/inspect/response` message.
pub fn parse_schedule_inspect_response(v: &Value) -> Result<ScheduleInspectResultDto, String> {
    let p = payload_of(v);
    let s = p.get("schedule").unwrap_or(p);
    Ok(ScheduleInspectResultDto {
        schedule: parse_schedule_record(s)?,
    })
}

/// Parses a `schedule/logs/response` message.
pub fn parse_schedule_logs_response(v: &Value) -> Result<ScheduleLogsResultDto, String> {
    let p = payload_of(v);
    let schedule_id = req_str(p, "scheduleId")?;
    let logs = p
        .get("logs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_schedule_log_entry)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(ScheduleLogsResultDto { schedule_id, logs })
}

/// Parses `schedule/create|update|pause|resume|run-once` responses.
pub fn parse_schedule_action_response(v: &Value) -> Result<ScheduleActionResultDto, String> {
    let p = payload_of(v);
    let schedule = match p.get("schedule") {
        Some(s) if !s.is_null() => Some(parse_schedule_record(s)?),
        _ => None,
    };
    let run = match p.get("run") {
        Some(r) if !r.is_null() => Some(parse_schedule_log_entry(r)?),
        _ => None,
    };
    let schedule_id = schedule
        .as_ref()
        .map(|s| s.id.clone())
        .or_else(|| opt_str(p, "scheduleId"));
    Ok(ScheduleActionResultDto {
        schedule_id,
        schedule,
        run,
        deduplicated: opt_bool(p, "deduplicated"),
        deleted: opt_bool(p, "deleted"),
    })
}

/// Parses a `schedule/delete/response` message.
pub fn parse_schedule_delete_response(v: &Value) -> Result<ScheduleActionResultDto, String> {
    let p = payload_of(v);
    Ok(ScheduleActionResultDto {
        schedule_id: opt_str(p, "scheduleId"),
        schedule: None,
        run: None,
        deduplicated: None,
        deleted: Some(opt_bool(p, "deleted").unwrap_or(false)),
    })
}

// -----------------------------------------------------------------------------
// Durable Workflows DTOs (`lyrel.workflow.*`)
// -----------------------------------------------------------------------------

/// Selectable option presented on an open workflow **Gate** card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateChoiceDto {
    /// Stable option identifier submitted when resolving the gate.
    pub id: String,
    /// Human-readable option label.
    pub label: String,
}

/// Summary of a human-in-the-loop workflow **Gate** awaiting or past decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateSummaryDto {
    /// Unique gate identifier.
    pub id: String,
    /// Owning workflow run identifier.
    pub run_id: String,
    /// Owning workflow definition identifier.
    pub workflow_id: String,
    /// Step identifier that opened the gate.
    pub step_id: String,
    /// Display title shown in the gate approval card.
    pub title: String,
    /// Optional supporting summary text.
    pub summary: Option<String>,
    /// Optional recommended option identifier.
    pub recommended: Option<String>,
    /// Available decision choices.
    pub choices: Vec<WorkflowGateChoiceDto>,
    /// Lifecycle status (`"open"`, `"resolved"`, `"expired"`, `"cancelled"`).
    pub status: String,
    /// Selected option identifier once resolved.
    pub choice: Option<String>,
    /// Optional reviewer note.
    pub note: Option<String>,
    /// Optional reviewer identity.
    pub actor: Option<String>,
    /// Unix epoch timestamp in milliseconds when opened.
    pub opened_at_ms: u64,
    /// Optional Unix epoch expiry timestamp in milliseconds.
    pub expires_at_ms: Option<u64>,
    /// Optional Unix epoch resolution timestamp in milliseconds.
    pub resolved_at_ms: Option<u64>,
}

/// Summary of a discovered or registered workflow definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionDto {
    /// Workflow definition identifier.
    pub id: String,
    /// Optional human-readable display name.
    pub name: Option<String>,
    /// Origin (`"lyrel_triggers"`, `"paseo_triggers"`, or `"daemon"`).
    pub source: String,
    /// Optional source file path.
    pub source_path: Option<String>,
    /// Optional subject conflict policy (`"signal"`, `"queue"`, `"ignore"`, `"cancel_previous"`).
    pub on_conflict: Option<String>,
    /// Whether static compilation and cycle-safety validation succeeded.
    pub valid: bool,
    /// Validation errors and warnings associated with this definition.
    pub diagnostics: Vec<WorkflowDiagnosticDto>,
}

/// Summary of a single step execution attempt inside a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepAttemptDto {
    /// Unique attempt identifier.
    pub id: String,
    /// Step identifier within the workflow definition.
    pub step_id: String,
    /// 1-indexed attempt number for this step.
    pub attempt: u32,
    /// Attempt lifecycle status string.
    pub status: String,
    /// Business outcome emitted by the step, if any.
    pub outcome: Option<String>,
    /// Engine result (`"timed_out"`, `"skipped"`, `"max_loops_exceeded"`), if any.
    pub engine_result: Option<String>,
    /// Optional failure error message.
    pub error: Option<String>,
    /// Unix epoch start timestamp in milliseconds.
    pub started_at_ms: u64,
    /// Optional Unix epoch completion timestamp in milliseconds.
    pub ended_at_ms: Option<u64>,
}

/// Summary of a durable workflow run and its open gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunSummaryDto {
    /// Unique run identifier.
    pub id: String,
    /// Owning workflow definition identifier.
    pub workflow_id: String,
    /// Lifecycle status (`"queued"`, `"running"`, `"waiting"`, `"paused"`, `"done"`, `"failed"`, `"cancelled"`).
    pub status: String,
    /// Current state identifier in the workflow state machine.
    pub current_state: String,
    /// Optional subject conflict/deduplication key.
    pub subject_key: Option<String>,
    /// Optional terminal reason when finished, failed, or cancelled.
    pub terminal_reason: Option<String>,
    /// Recorded step attempts.
    pub attempts: Vec<WorkflowStepAttemptDto>,
    /// Open or relevant gates attached to this run.
    pub open_gates: Vec<WorkflowGateSummaryDto>,
    /// Unix epoch creation timestamp in milliseconds.
    pub created_at_ms: u64,
    /// Unix epoch last-update timestamp in milliseconds.
    pub updated_at_ms: u64,
}

/// Input payload for `HostApi.triggerWorkflowRun`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerInputDto {
    /// Target workflow definition identifier.
    pub workflow_id: String,
    /// Optional subject conflict key.
    pub subject_key: Option<String>,
    /// Optional JSON-encoded object for `subjectData`.
    pub subject_data_json: Option<String>,
    /// Optional JSON-encoded object for workflow `inputs`.
    pub inputs_json: Option<String>,
    /// Optional JSON-encoded raw `eventPayload`.
    pub event_payload_json: Option<String>,
    /// Optional event prompt string.
    pub event_prompt: Option<String>,
}

/// Result of `HostApi.triggerWorkflowRun`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerResultDto {
    /// Whether the trigger was accepted (started, queued, signalled, or replaced).
    pub accepted: bool,
    /// Conflict-policy decision (`"started"`, `"queued"`, `"signal"`, `"ignored"`, `"replaced"`).
    pub decision: String,
    /// Resulting or existing run summary when available.
    pub run: Option<WorkflowRunSummaryDto>,
}

/// Input payload for `HostApi.resolveWorkflowGate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateResolveInputDto {
    /// Target gate identifier.
    pub gate_id: String,
    /// Chosen option identifier.
    pub choice: String,
    /// Optional reviewer note.
    pub note: Option<String>,
    /// Optional reviewer identity.
    pub actor: Option<String>,
}

/// Result of `HostApi.resolveWorkflowGate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGateResolveResultDto {
    /// Updated gate record after resolution.
    pub gate: WorkflowGateSummaryDto,
    /// Updated owning run snapshot after advancing past the gate.
    pub run: WorkflowRunSummaryDto,
}

fn parse_workflow_diagnostic_json(v: &Value) -> Result<WorkflowDiagnosticDto, String> {
    Ok(WorkflowDiagnosticDto {
        severity: req_str(v, "severity")?,
        code: req_str(v, "code")?,
        path: req_str(v, "path")?,
        line: opt_u32(v, "line"),
        column: opt_u32(v, "column"),
        message: req_str(v, "message")?,
        source_path: opt_str(v, "sourcePath"),
    })
}

/// Parses a single `WorkflowDefinitionSummary` JSON object.
pub fn parse_workflow_definition(v: &Value) -> Result<WorkflowDefinitionDto, String> {
    let diagnostics = v
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_diagnostic_json)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(WorkflowDefinitionDto {
        id: req_str(v, "id")?,
        name: opt_str(v, "name"),
        source: req_str(v, "source")?,
        source_path: opt_str(v, "sourcePath"),
        on_conflict: opt_str(v, "onConflict"),
        valid: opt_bool(v, "valid").unwrap_or(false),
        diagnostics,
    })
}

/// Parses a `lyrel.workflow.definitions.list.response` message.
pub fn parse_workflow_definitions_list_response(
    v: &Value,
) -> Result<Vec<WorkflowDefinitionDto>, String> {
    let p = payload_of(v);
    p.get("definitions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_definition)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

fn parse_workflow_gate_choice(v: &Value) -> Result<WorkflowGateChoiceDto, String> {
    Ok(WorkflowGateChoiceDto {
        id: req_str(v, "id")?,
        label: req_str(v, "label")?,
    })
}

fn parse_workflow_gate_summary(v: &Value) -> Result<WorkflowGateSummaryDto, String> {
    let choices = v
        .get("choices")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_gate_choice)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(WorkflowGateSummaryDto {
        id: req_str(v, "id")?,
        run_id: req_str(v, "runId")?,
        workflow_id: req_str(v, "workflowId")?,
        step_id: req_str(v, "stepId")?,
        title: req_str(v, "title")?,
        summary: opt_str(v, "summary"),
        recommended: opt_str(v, "recommended"),
        choices,
        status: req_str(v, "status")?,
        choice: opt_str(v, "choice"),
        note: opt_str(v, "note"),
        actor: opt_str(v, "actor"),
        opened_at_ms: opt_u64(v, "openedAtMs").unwrap_or(0),
        expires_at_ms: opt_u64(v, "expiresAtMs"),
        resolved_at_ms: opt_u64(v, "resolvedAtMs"),
    })
}

fn parse_workflow_step_attempt(v: &Value) -> Result<WorkflowStepAttemptDto, String> {
    Ok(WorkflowStepAttemptDto {
        id: req_str(v, "id")?,
        step_id: req_str(v, "stepId")?,
        attempt: opt_u32(v, "attempt").unwrap_or(1),
        status: req_str(v, "status")?,
        outcome: opt_str(v, "outcome"),
        engine_result: opt_str(v, "engineResult"),
        error: opt_str(v, "error"),
        started_at_ms: opt_u64(v, "startedAtMs").unwrap_or(0),
        ended_at_ms: opt_u64(v, "endedAtMs"),
    })
}

/// Parses a single `WorkflowRunSummary` JSON object.
pub fn parse_workflow_run_summary(v: &Value) -> Result<WorkflowRunSummaryDto, String> {
    let attempts = v
        .get("attempts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_step_attempt)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let open_gates = v
        .get("openGates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_gate_summary)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(WorkflowRunSummaryDto {
        id: req_str(v, "id")?,
        workflow_id: req_str(v, "workflowId")?,
        status: req_str(v, "status")?,
        current_state: req_str(v, "currentState")?,
        subject_key: opt_str(v, "subjectKey"),
        terminal_reason: opt_str(v, "terminalReason"),
        attempts,
        open_gates,
        created_at_ms: opt_u64(v, "createdAtMs").unwrap_or(0),
        updated_at_ms: opt_u64(v, "updatedAtMs").unwrap_or(0),
    })
}

/// Parses a `lyrel.workflow.runs.list.response` message.
pub fn parse_workflow_runs_list_response(v: &Value) -> Result<Vec<WorkflowRunSummaryDto>, String> {
    let p = payload_of(v);
    p.get("runs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_workflow_run_summary)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

/// Parses a `lyrel.workflow.runs.inspect.response` message.
pub fn parse_workflow_run_inspect_response(v: &Value) -> Result<WorkflowRunSummaryDto, String> {
    let p = payload_of(v);
    parse_workflow_run_summary(p.get("run").unwrap_or(p))
}

/// Parses a `lyrel.workflow.runs.cancel.response` message.
pub fn parse_workflow_run_cancel_response(v: &Value) -> Result<WorkflowRunSummaryDto, String> {
    let p = payload_of(v);
    parse_workflow_run_summary(p.get("run").unwrap_or(p))
}

/// Parses a `lyrel.workflow.run.update` notification payload.
pub fn parse_workflow_run_update(payload: &Value) -> Result<WorkflowRunSummaryDto, String> {
    let p = payload_of(payload);
    parse_workflow_run_summary(p.get("run").unwrap_or(p))
}

fn parse_optional_json_object(raw: Option<&str>, field: &str) -> Result<Option<Value>, String> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(text).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("{field} must be valid JSON: {err}"),
            false,
        )
    })?;
    if !parsed.is_object() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("{field} must be a JSON object"),
            false,
        ));
    }
    Ok(Some(parsed))
}

/// Validates and builds the wire JSON request for `lyrel.workflow.runs.trigger.request`.
pub fn build_workflow_trigger_request(input: &WorkflowTriggerInputDto) -> Result<Value, String> {
    if input.workflow_id.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "workflowId must be non-empty",
            false,
        ));
    }
    let mut msg = json!({
        "type": "lyrel.workflow.runs.trigger.request",
        "workflowId": input.workflow_id,
    });
    if let Some(ref key) = input.subject_key {
        msg["subjectKey"] = Value::String(key.clone());
    }
    if let Some(obj) =
        parse_optional_json_object(input.subject_data_json.as_deref(), "subjectDataJson")?
    {
        msg["subjectData"] = obj;
    }
    if let Some(obj) = parse_optional_json_object(input.inputs_json.as_deref(), "inputsJson")? {
        msg["inputs"] = obj;
    }
    if let Some(ref raw_evt) = input.event_payload_json
        && !raw_evt.trim().is_empty()
    {
        let parsed: Value = serde_json::from_str(raw_evt).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("eventPayloadJson must be valid JSON: {err}"),
                false,
            )
        })?;
        msg["eventPayload"] = parsed;
    }
    if let Some(ref prompt) = input.event_prompt {
        msg["eventPrompt"] = Value::String(prompt.clone());
    }
    Ok(msg)
}

/// Parses a `lyrel.workflow.runs.trigger.response` message.
pub fn parse_workflow_trigger_response(v: &Value) -> Result<WorkflowTriggerResultDto, String> {
    let p = payload_of(v);
    let run = match p.get("run") {
        Some(r) if !r.is_null() => Some(parse_workflow_run_summary(r)?),
        _ => None,
    };
    Ok(WorkflowTriggerResultDto {
        accepted: opt_bool(p, "accepted").unwrap_or(false),
        decision: req_str(p, "decision")?,
        run,
    })
}

/// Validates and builds the wire JSON request for `lyrel.workflow.gate.resolve.request`.
pub fn build_workflow_gate_resolve_request(
    input: &WorkflowGateResolveInputDto,
) -> Result<Value, String> {
    if input.gate_id.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "gateId must be non-empty",
            false,
        ));
    }
    if input.choice.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "choice must be non-empty",
            false,
        ));
    }
    let mut msg = json!({
        "type": "lyrel.workflow.gate.resolve.request",
        "gateId": input.gate_id,
        "choice": input.choice,
    });
    if let Some(ref note) = input.note {
        msg["note"] = Value::String(note.clone());
    }
    if let Some(ref actor) = input.actor {
        msg["actor"] = Value::String(actor.clone());
    }
    Ok(msg)
}

/// Parses a `lyrel.workflow.gate.resolve.response` message.
pub fn parse_workflow_gate_resolve_response(
    v: &Value,
) -> Result<WorkflowGateResolveResultDto, String> {
    let p = payload_of(v);
    let gate_val = p
        .get("gate")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing 'gate' in resolve response", false))?;
    let run_val = p
        .get("run")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing 'run' in resolve response", false))?;
    Ok(WorkflowGateResolveResultDto {
        gate: parse_workflow_gate_summary(gate_val)?,
        run: parse_workflow_run_summary(run_val)?,
    })
}

// -----------------------------------------------------------------------------
// Internal JSON extraction helpers
// -----------------------------------------------------------------------------

fn payload_of(v: &Value) -> &Value {
    v.get("payload").unwrap_or(v)
}

fn req_str(v: &Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            coded_error(
                CODE_RPC_ERROR,
                format!("response missing string field '{key}'"),
                false,
            )
        })
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn opt_u16(v: &Value, key: &str) -> Option<u16> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
}

fn opt_i32(v: &Value, key: &str) -> Option<i32> {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

fn str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

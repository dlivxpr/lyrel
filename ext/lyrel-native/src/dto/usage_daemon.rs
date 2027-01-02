//! Typed DTOs and pure JSON parsers for negotiated server feature flags, **Usage reports**, Tailscale, and **Daemon** status.

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{opt_bool, opt_f64, opt_str, opt_u16, opt_u64, payload_of, req_str};
use crate::error::{CODE_RPC_ERROR, coded_error};

/// Subset of `server_info.features` flags negotiated on daemon admission.
///
/// Missing keys default to `false`. For `usage_setting`, callers should follow
/// `COMPAT(usageSetting)`: when `usage_setting` is `false`, treat **Check usage**
/// as enabled (`enabled: true, supported: false`) rather than hiding usage entirely.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct HostServerFeaturesDto {
    /// Whether the host implements external `/mcp` and `mcp_server.*` RPCs (`mcpServer`).
    pub mcp_server: bool,
    /// Whether the host supports OAuth 2.1 + PKCE for external MCP (`mcpServerOAuth`).
    pub mcp_server_oauth: bool,
    /// Whether the host exposes built-in `tunnel.*` provider and exposure RPCs (`tunnelProviders`).
    pub tunnel_providers: bool,
    /// Whether the host supports the `usage.enabled` config toggle (`usageSetting`).
    pub usage_setting: bool,
    /// Whether the host exposes built-in **Usage sources** (`usageSources`).
    pub usage_sources: bool,
    /// Whether the host pushes live `status.usage_report_changed` events (`usageReportUpdates`).
    pub usage_report_updates: bool,
    /// Whether the host supports legacy `provider.usage.list.request` (`providerUsageList`).
    pub provider_usage_list: bool,
    /// Whether the host manages workspace scripts and services (`workspaceScriptManagement`).
    pub workspace_script_management: bool,
    /// Whether the host supports public tunnels for workspace services (`workspaceScriptTunnels`).
    pub workspace_script_tunnels: bool,
    /// Whether the host supports speech/voice settings (`speechSettings`, `COMPAT(speechSettings)`).
    pub speech_settings: bool,
    /// Whether the host supports `lyrel.workflow.*` durable workflow RPCs (`workflows`, ADR-0001).
    pub workflows: bool,
    /// Whether the host supports `daemon.tailscale.set.request` (`tailscale`).
    pub tailscale: bool,
    /// Whether the host supports `daemon.clients.list.request` (`connectedClients`).
    pub connected_clients: bool,
    /// Whether the host supports `daemon.auth.password.set.request` (`daemonPasswordManagement`).
    pub daemon_password_management: bool,
    /// Whether the host supports `daemon.get_status.request` (`daemonStatusRpc`).
    pub daemon_status_rpc: bool,
    /// Whether terminals survive daemon restarts (`terminalsSurviveRestart`).
    pub terminals_survive_restart: bool,
}

/// Parses `server_info.features` JSON into [`HostServerFeaturesDto`].
pub fn parse_server_features(server_info: &Value) -> HostServerFeaturesDto {
    let features = server_info.get("features").unwrap_or(&Value::Null);
    let flag = |key: &str| features.get(key).and_then(Value::as_bool).unwrap_or(false);
    HostServerFeaturesDto {
        mcp_server: flag("mcpServer"),
        mcp_server_oauth: flag("mcpServerOAuth"),
        tunnel_providers: flag("tunnelProviders"),
        usage_setting: flag("usageSetting"),
        usage_sources: flag("usageSources"),
        usage_report_updates: flag("usageReportUpdates"),
        provider_usage_list: flag("providerUsageList"),
        workspace_script_management: flag("workspaceScriptManagement"),
        workspace_script_tunnels: flag("workspaceScriptTunnels"),
        speech_settings: flag("speechSettings"),
        workflows: flag("workflows"),
        tailscale: flag("tailscale"),
        connected_clients: flag("connectedClients"),
        daemon_password_management: flag("daemonPasswordManagement"),
        daemon_status_rpc: flag("daemonStatusRpc"),
        terminals_survive_restart: flag("terminalsSurviveRestart"),
    }
}

// -----------------------------------------------------------------------------
// Usage DTOs
// -----------------------------------------------------------------------------

/// Quota window metric inside a **Usage report**.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindowDto {
    /// Stable window identifier within the report.
    pub id: String,
    /// Full display label.
    pub label: String,
    /// Compact label for narrow sidebars.
    pub short_label: Option<String>,
    /// Whether this window is featured in compact summary views.
    pub summary: Option<bool>,
    /// Used percentage (`0..=100`), if reported.
    pub used_pct: Option<f64>,
    /// Remaining percentage (`0..=100`), if reported.
    pub remaining_pct: Option<f64>,
    /// ISO-8601 window reset timestamp, if known.
    pub resets_at: Option<String>,
    /// Window length in seconds, if known.
    pub duration_seconds: Option<u64>,
    /// Projected ISO-8601 exhaustion timestamp at current pace, if known.
    pub runs_out_at: Option<String>,
    /// Projected shortfall percentage before reset, if known.
    pub shortfall_pct: Option<f64>,
    /// Optional semantic visual tone (`"default"`, `"ok"`, `"warning"`, `"danger"`).
    pub tone: Option<String>,
}

/// Metered balance entry inside a **Usage report**.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageBalanceDto {
    /// Stable balance identifier within the report.
    pub id: String,
    /// Full display label.
    pub label: String,
    /// Compact label for narrow sidebars.
    pub short_label: Option<String>,
    /// Amount consumed in `unit`, if reported.
    pub used: Option<f64>,
    /// Amount remaining in `unit`, if reported.
    pub remaining: Option<f64>,
    /// Total limit in `unit`, if reported.
    pub limit: Option<f64>,
    /// Unit of measurement (`"usd"`, `"credits"`, `"requests"`, or `"tokens"`).
    pub unit: String,
    /// ISO-8601 balance reset timestamp, if known.
    pub resets_at: Option<String>,
    /// Optional semantic visual tone (`"default"`, `"ok"`, `"warning"`, `"danger"`).
    pub tone: Option<String>,
}

/// Key-value descriptive row inside a **Usage report**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageDetailDto {
    /// Stable detail identifier within the report.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Display value.
    pub value: String,
    /// Optional semantic visual tone (`"default"`, `"ok"`, `"warning"`, `"danger"`).
    pub tone: Option<String>,
}

/// Structured unavailability reason when a **Usage source** reports `status == "unavailable"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageProblemDto {
    /// Problem kind (`"expired"`, `"rejected"`, or `"no_quota"`).
    pub kind: String,
    /// ISO-8601 expiry timestamp when `kind == "expired"`.
    pub expires_at: Option<String>,
    /// HTTP status code returned by the vendor when `kind == "rejected"`.
    pub status: Option<u16>,
    /// Optional tool or command that refreshes the credential.
    pub refreshed_by: Option<String>,
    /// Concise explanation when `kind == "no_quota"`.
    pub detail: Option<String>,
}

/// Reference to a **Provider instance** linked to a **Usage report** account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageProviderInstanceRefDto {
    /// Provider instance identifier.
    pub id: String,
    /// Display label.
    pub label: String,
}

/// Deferred refresh notice emitted during rate-limit backoff while serving `lastSuccessful`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageRefreshDeferredDto {
    /// Reason the automatic refresh was deferred (e.g. `"rate_limited"`).
    pub reason: String,
    /// ISO-8601 timestamp when retrying is eligible.
    pub retry_at: String,
}

/// Preserved last successful quota snapshot across transient errors or backoff windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageLastSuccessfulDto {
    /// ISO-8601 timestamp when this snapshot was fetched.
    pub fetched_at: String,
    /// Optional subscription/plan label (e.g. `"Pro"`, `"Max"`).
    pub plan_label: Option<String>,
    /// Optional upstream observation timestamp (ISO-8601).
    pub observed_at: Option<String>,
    /// Quota windows from the last successful fetch.
    pub windows: Vec<UsageWindowDto>,
    /// Metered balances from the last successful fetch.
    pub balances: Vec<UsageBalanceDto>,
    /// Descriptive details from the last successful fetch.
    pub details: Vec<UsageDetailDto>,
}

/// Per-harness login store discovery failure attached to a **Usage report**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageLoginErrorDto {
    /// Harness or credential store identifier.
    pub harness: String,
    /// Failure status (`"unavailable"` or `"error"`).
    pub status: String,
    /// Structured unavailability reason when `status == "unavailable"`.
    pub problem: Option<UsageProblemDto>,
    /// Sanitized error message when `status == "error"`.
    pub error: Option<String>,
    /// Optional ISO-8601 retry timestamp when `status == "error"`.
    pub retry_at: Option<String>,
}

/// Normalized **Usage report** entry keyed by a daemon-composed stable **Report ID**.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportEntryDto {
    /// Stable daemon-composed opaque **Report ID**.
    pub id: String,
    /// Optional human-readable account label.
    pub account_label: Option<String>,
    /// ISO-8601 timestamp of the latest fetch attempt.
    pub fetched_at: String,
    /// Owning **Usage source** identifier (e.g. `"claude"`, `"openrouter-host"`).
    pub source_id: String,
    /// Display name of the **Usage source**.
    pub source_label: String,
    /// Optional icon key.
    pub icon: Option<String>,
    /// Whether this source is enabled by default in UI summaries.
    pub default_enabled: Option<bool>,
    /// **Provider instances** sharing this login account.
    pub provider_instances: Vec<UsageProviderInstanceRefDto>,
    /// Source refresh policy (`"automatic"` or `"manual"`).
    pub refresh: String,
    /// Report status (`"available"`, `"unavailable"`, `"error"`, or `"not_fetched"`).
    pub status: String,
    /// Optional subscription/plan label when `status == "available"`.
    pub plan_label: Option<String>,
    /// Optional upstream observation timestamp when `status == "available"`.
    pub observed_at: Option<String>,
    /// Quota windows when `status == "available"`.
    pub windows: Vec<UsageWindowDto>,
    /// Metered balances when `status == "available"`.
    pub balances: Vec<UsageBalanceDto>,
    /// Descriptive details when `status == "available"`.
    pub details: Vec<UsageDetailDto>,
    /// Structured unavailability reason when `status == "unavailable"`.
    pub problem: Option<UsageProblemDto>,
    /// Sanitized error message when `status == "error"`.
    pub error: Option<String>,
    /// Optional ISO-8601 retry timestamp when `status == "error"`.
    pub retry_at: Option<String>,
    /// ISO-8601 timestamp of the most recent successful fetch, if any.
    pub successful_at: Option<String>,
    /// Active transient backoff notice when serving a cached snapshot.
    pub refresh_deferred: Option<UsageRefreshDeferredDto>,
    /// Preserved last successful snapshot across transient errors or rate limits.
    pub last_successful: Option<UsageLastSuccessfulDto>,
    /// Individual login store failures observed during discovery.
    pub login_errors: Vec<UsageLoginErrorDto>,
}

/// Input payload for `HostApi.usageListReports`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageListReportsInputDto {
    /// Optional correlation request ID echoed in streaming `usageListReportsUpdate` events.
    pub request_id: Option<String>,
    /// Optional agent ID whose provider/instance narrows the returned reports.
    pub agent_id: Option<String>,
    /// Optional subset of **Report IDs** to fetch.
    pub report_ids: Option<Vec<String>>,
    /// When `true`, bypasses manual-source `not_fetched` deferral and caches.
    pub force_refresh: Option<bool>,
    /// Optional per-request timeout in milliseconds (defaults to `30_000`).
    pub timeout_ms: Option<u64>,
}

/// Final completion result for `HostApi.usageListReports`.
///
/// Each report is also streamed live via `RuntimeEventDto` (`kind: "usageListReportsUpdate"`)
/// as soon as `usage.list_reports.update` arrives from the daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageListReportsResultDto {
    /// Correlation request identifier matching the streamed update events.
    pub request_id: String,
    /// Optional top-level error reported by `usage.list_reports.response`.
    pub error: Option<String>,
    /// All **Usage report** entries received before completion.
    pub reports: Vec<UsageReportEntryDto>,
}

/// Event payload serialized inside `RuntimeEventDto.detail` for streaming usage updates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct UsageStreamEventDto {
    /// Correlation request ID (empty string for push `usageReportChanged` events).
    pub request_id: String,
    /// Affected client-side host ID.
    pub host_id: String,
    /// Updated **Usage report** entry.
    pub report: UsageReportEntryDto,
}

/// Effective host-wide **Check usage** toggle snapshot (`COMPAT(usageSetting)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUsageSettingDto {
    /// Whether account discovery and vendor quota requests are enabled (`true` on legacy hosts).
    pub enabled: bool,
    /// Whether the connected host advertises `server_info.features.usageSetting`.
    pub supported: bool,
}

// -----------------------------------------------------------------------------
// Usage parsers
// -----------------------------------------------------------------------------

fn parse_usage_window(v: &Value) -> Result<UsageWindowDto, String> {
    Ok(UsageWindowDto {
        id: req_str(v, "id")?,
        label: req_str(v, "label")?,
        short_label: opt_str(v, "shortLabel"),
        summary: opt_bool(v, "summary"),
        used_pct: opt_f64(v, "usedPct"),
        remaining_pct: opt_f64(v, "remainingPct"),
        resets_at: opt_str(v, "resetsAt"),
        duration_seconds: opt_u64(v, "durationSeconds"),
        runs_out_at: opt_str(v, "runsOutAt"),
        shortfall_pct: opt_f64(v, "shortfallPct"),
        tone: opt_str(v, "tone"),
    })
}

fn parse_usage_balance(v: &Value) -> Result<UsageBalanceDto, String> {
    Ok(UsageBalanceDto {
        id: req_str(v, "id")?,
        label: req_str(v, "label")?,
        short_label: opt_str(v, "shortLabel"),
        used: opt_f64(v, "used"),
        remaining: opt_f64(v, "remaining"),
        limit: opt_f64(v, "limit"),
        unit: req_str(v, "unit")?,
        resets_at: opt_str(v, "resetsAt"),
        tone: opt_str(v, "tone"),
    })
}

fn parse_usage_detail(v: &Value) -> Result<UsageDetailDto, String> {
    Ok(UsageDetailDto {
        id: req_str(v, "id")?,
        label: req_str(v, "label")?,
        value: req_str(v, "value")?,
        tone: opt_str(v, "tone"),
    })
}

fn parse_usage_problem(v: &Value) -> Result<UsageProblemDto, String> {
    Ok(UsageProblemDto {
        kind: req_str(v, "kind")?,
        expires_at: opt_str(v, "expiresAt"),
        status: opt_u16(v, "status"),
        refreshed_by: opt_str(v, "refreshedBy"),
        detail: opt_str(v, "detail"),
    })
}

struct AvailableReportParts {
    plan_label: Option<String>,
    observed_at: Option<String>,
    windows: Vec<UsageWindowDto>,
    balances: Vec<UsageBalanceDto>,
    details: Vec<UsageDetailDto>,
}

fn parse_available_parts(v: &Value) -> Result<AvailableReportParts, String> {
    let windows = v
        .get("windows")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_usage_window)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let balances = v
        .get("balances")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_usage_balance)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let details = v
        .get("details")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_usage_detail)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(AvailableReportParts {
        plan_label: opt_str(v, "planLabel"),
        observed_at: opt_str(v, "observedAt"),
        windows,
        balances,
        details,
    })
}

fn parse_usage_login_error(v: &Value) -> Result<UsageLoginErrorDto, String> {
    let harness = req_str(v, "harness")?;
    let report = v
        .get("report")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing report in usage login error", false))?;
    let status = req_str(report, "status")?;
    let problem = match report.get("problem") {
        Some(p) if !p.is_null() => Some(parse_usage_problem(p)?),
        _ => None,
    };
    Ok(UsageLoginErrorDto {
        harness,
        status,
        problem,
        error: opt_str(report, "error"),
        retry_at: opt_str(report, "retryAt"),
    })
}

/// Parses a single `UsageReportEntry` JSON object.
pub fn parse_usage_report_entry(v: &Value) -> Result<UsageReportEntryDto, String> {
    let report_val = v
        .get("report")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing report in UsageReportEntry", false))?;
    let status = req_str(report_val, "status")?;

    let (plan_label, observed_at, windows, balances, details, problem, error, retry_at) =
        match status.as_str() {
            "available" => {
                let parts = parse_available_parts(report_val)?;
                (
                    parts.plan_label,
                    parts.observed_at,
                    parts.windows,
                    parts.balances,
                    parts.details,
                    None,
                    None,
                    None,
                )
            }
            "unavailable" => {
                let prob = match report_val.get("problem") {
                    Some(p) if !p.is_null() => Some(parse_usage_problem(p)?),
                    _ => None,
                };
                (
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    prob,
                    None,
                    None,
                )
            }
            "error" => (
                None,
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                None,
                opt_str(report_val, "error"),
                opt_str(report_val, "retryAt"),
            ),
            _ => (
                None,
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                None,
                None,
                None,
            ),
        };

    let account_label = v.get("account").and_then(|a| opt_str(a, "label"));

    let provider_instances = v
        .get("providerInstances")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| {
                    Ok(UsageProviderInstanceRefDto {
                        id: req_str(item, "id")?,
                        label: req_str(item, "label")?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()
        })
        .transpose()?
        .unwrap_or_default();

    let refresh_deferred = match v.get("refreshDeferred") {
        Some(rd) if !rd.is_null() => Some(UsageRefreshDeferredDto {
            reason: req_str(rd, "reason")?,
            retry_at: req_str(rd, "retryAt")?,
        }),
        _ => None,
    };

    let last_successful = match v.get("lastSuccessful") {
        Some(ls) if !ls.is_null() => {
            let ls_report = ls.get("report").unwrap_or(&Value::Null);
            let parts = parse_available_parts(ls_report)?;
            Some(UsageLastSuccessfulDto {
                fetched_at: req_str(ls, "fetchedAt")?,
                plan_label: parts.plan_label,
                observed_at: parts.observed_at,
                windows: parts.windows,
                balances: parts.balances,
                details: parts.details,
            })
        }
        _ => None,
    };

    let login_errors = v
        .get("loginErrors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_usage_login_error)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();

    Ok(UsageReportEntryDto {
        id: req_str(v, "id")?,
        account_label,
        fetched_at: opt_str(v, "fetchedAt").unwrap_or_default(),
        source_id: req_str(v, "sourceId")?,
        source_label: req_str(v, "sourceLabel")?,
        icon: opt_str(v, "icon"),
        default_enabled: opt_bool(v, "defaultEnabled"),
        provider_instances,
        refresh: opt_str(v, "refresh").unwrap_or_else(|| "automatic".to_owned()),
        status,
        plan_label,
        observed_at,
        windows,
        balances,
        details,
        problem,
        error,
        retry_at,
        successful_at: opt_str(v, "successfulAt"),
        refresh_deferred,
        last_successful,
        login_errors,
    })
}

/// Parses `usage.enabled` from a `get_daemon_config_response` or `set_daemon_config_response` payload.
///
/// Missing `config.usage.enabled` defaults to `true` per `COMPAT(usageSetting)`.
pub fn parse_daemon_usage_enabled(resp: &Value) -> bool {
    payload_of(resp)
        .get("config")
        .and_then(|c| c.get("usage"))
        .and_then(|u| u.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

// -----------------------------------------------------------------------------
// Daemon status, Tailscale, Connected clients, Password & Restart DTOs
// -----------------------------------------------------------------------------

/// Tailscale listener status reported by `daemon.get_status` / `daemon.tailscale.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatusDto {
    /// Detected Tailscale IPv4 address (`100.64.0.0/10`), if running.
    pub ip: Option<String>,
    /// Active or configured `<ip>:<port>` address, if any.
    pub address: Option<String>,
    /// One of `"on"`, `"off"`, `"waiting"`, or `"unavailable"`.
    pub state: String,
    /// Optional lock reason (`"main"` or `"launch"`).
    pub locked_by: Option<String>,
    /// Optional lock source when `lockedBy == "launch"`.
    pub locked_by_source: Option<String>,
    /// True when the main listener is a Unix socket or named pipe.
    pub main_is_socket: Option<bool>,
    /// True when turning Tailscale off would disconnect the caller.
    pub disconnects_current_connection: bool,
}

/// Result returned by `HostApi.setTailscaleEnabled`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleSetResultDto {
    /// Updated Tailscale status snapshot.
    pub tailscale: TailscaleStatusDto,
    /// True when disabling Tailscale requires explicit confirmation.
    pub confirmation_required: bool,
}

/// Daemon status snapshot returned by `HostApi.getDaemonStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatusDto {
    /// Daemon server ID.
    pub server_id: String,
    /// Daemon version string, if reported.
    pub version: Option<String>,
    /// Worker PID, if reported.
    pub pid: Option<u32>,
    /// ISO-8601 start timestamp, if reported.
    pub started_at: Option<String>,
    /// Main bound listen address, if reported.
    pub listen: Option<String>,
    /// Whether this daemon is managed by the desktop app.
    pub desktop_managed: bool,
    /// Whether a host password is configured.
    pub password_configured: bool,
    /// Whether the host password is managed by environment variable.
    pub password_managed_by_env: bool,
    /// Optional Tailscale status snapshot.
    pub tailscale: Option<TailscaleStatusDto>,
}

/// Summary of an active connected client session returned by `HostApi.listDaemonClients`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSessionSummaryDto {
    /// Public session identifier (e.g. `"sess_1"`).
    pub session_id: String,
    /// Client identifier.
    pub client_id: String,
    /// Client type (`"mobile"`, `"browser"`, `"cli"`, `"mcp"`, `"hub"`).
    pub client_type: String,
    /// Owning account ID.
    pub account_id: String,
    /// Optional enrolled device credential ID.
    pub credential_id: Option<String>,
    /// Optional client display name.
    pub name: Option<String>,
    /// Optional platform name.
    pub platform: Option<String>,
    /// Optional application kind.
    pub app_kind: Option<String>,
    /// Optional app version.
    pub app_version: Option<String>,
    /// Optional OS name.
    pub os_name: Option<String>,
    /// Optional hardware device model.
    pub device_model: Option<String>,
    /// Optional browser name.
    pub browser_name: Option<String>,
    /// Transport (`"local"`, `"direct"`, `"tailscale"`, `"relay"`).
    pub transport: String,
    /// Optional remote IP address.
    pub remote_ip: Option<String>,
    /// Optional auth method label.
    pub auth_method: Option<String>,
    /// ISO-8601 connected timestamp.
    pub connected_at: String,
    /// Effective permission identifiers.
    pub permissions: Vec<String>,
    /// Optional parent session ID for routed sessions.
    pub via_session_id: Option<String>,
    /// Session state (`"online"`).
    pub state: String,
}

/// Result returned by `HostApi.listDaemonClients`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DaemonClientsListResultDto {
    /// Active connected client sessions.
    pub sessions: Vec<DaemonSessionSummaryDto>,
    /// Optional subscription ID when `observe: true` was passed.
    pub subscription_id: Option<String>,
}

/// Result returned by `HostApi.setDaemonPassword`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DaemonPasswordSetResultDto {
    /// Whether a host password is now configured.
    pub password_configured: bool,
    /// Count of password-only sessions evicted by this change.
    pub disconnected_session_count: u32,
    /// Optional enrolled credential ID of the caller.
    pub enrolled_credential_id: Option<String>,
}

/// Result returned by `HostApi.restartServer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct RestartServerResultDto {
    /// Restart status (`"restarting"`).
    pub status: String,
    /// Whether detached terminal workers are preserved across this restart.
    pub keep_terminals: bool,
}

/// Parses a `TailscaleStatus` JSON object.
pub fn parse_tailscale_status(v: &Value) -> Result<TailscaleStatusDto, String> {
    Ok(TailscaleStatusDto {
        ip: opt_str(v, "ip"),
        address: opt_str(v, "address"),
        state: opt_str(v, "state").unwrap_or_else(|| "unavailable".to_owned()),
        locked_by: opt_str(v, "lockedBy"),
        locked_by_source: opt_str(v, "lockedBySource"),
        main_is_socket: opt_bool(v, "mainIsSocket"),
        disconnects_current_connection: opt_bool(v, "disconnectsCurrentConnection")
            .unwrap_or(false),
    })
}

/// Parses `daemon.get_status.response`.
pub fn parse_daemon_status(resp: &Value) -> Result<DaemonStatusDto, String> {
    let p = payload_of(resp);
    let tailscale = match p.get("tailscale") {
        Some(ts) if ts.is_object() => Some(parse_tailscale_status(ts)?),
        _ => None,
    };
    Ok(DaemonStatusDto {
        server_id: opt_str(p, "serverId").unwrap_or_default(),
        version: opt_str(p, "version"),
        pid: p
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        started_at: opt_str(p, "startedAt"),
        listen: opt_str(p, "listen"),
        desktop_managed: opt_bool(p, "desktopManaged").unwrap_or(false),
        password_configured: opt_bool(p, "passwordConfigured").unwrap_or(false),
        password_managed_by_env: opt_bool(p, "passwordManagedByEnv").unwrap_or(false),
        tailscale,
    })
}

/// Parses `daemon.tailscale.set.response`.
pub fn parse_tailscale_set_response(resp: &Value) -> Result<TailscaleSetResultDto, String> {
    let p = payload_of(resp);
    let ts_val = p
        .get("tailscale")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing tailscale in response", false))?;
    Ok(TailscaleSetResultDto {
        tailscale: parse_tailscale_status(ts_val)?,
        confirmation_required: opt_bool(p, "confirmationRequired").unwrap_or(false),
    })
}

/// Parses a single `DaemonSessionSummary` JSON object.
pub fn parse_daemon_session_summary(v: &Value) -> Result<DaemonSessionSummaryDto, String> {
    let permissions = v
        .get("permissions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(DaemonSessionSummaryDto {
        session_id: req_str(v, "sessionId")?,
        client_id: opt_str(v, "clientId").unwrap_or_default(),
        client_type: opt_str(v, "clientType").unwrap_or_else(|| "browser".to_owned()),
        account_id: opt_str(v, "accountId").unwrap_or_default(),
        credential_id: opt_str(v, "credentialId"),
        name: opt_str(v, "name"),
        platform: opt_str(v, "platform"),
        app_kind: opt_str(v, "appKind"),
        app_version: opt_str(v, "appVersion"),
        os_name: opt_str(v, "osName"),
        device_model: opt_str(v, "deviceModel"),
        browser_name: opt_str(v, "browserName"),
        transport: opt_str(v, "transport").unwrap_or_else(|| "direct".to_owned()),
        remote_ip: opt_str(v, "remoteIp"),
        auth_method: opt_str(v, "authMethod"),
        connected_at: opt_str(v, "connectedAt").unwrap_or_default(),
        permissions,
        via_session_id: opt_str(v, "viaSessionId"),
        state: opt_str(v, "state").unwrap_or_else(|| "online".to_owned()),
    })
}

/// Parses `daemon.clients.list.response`.
pub fn parse_daemon_clients_list(resp: &Value) -> Result<DaemonClientsListResultDto, String> {
    let p = payload_of(resp);
    let sessions = p
        .get("sessions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(parse_daemon_session_summary)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(DaemonClientsListResultDto {
        sessions,
        subscription_id: opt_str(p, "subscriptionId"),
    })
}

/// Parses `daemon.auth.password.set.response`.
pub fn parse_daemon_password_set(resp: &Value) -> Result<DaemonPasswordSetResultDto, String> {
    let p = payload_of(resp);
    Ok(DaemonPasswordSetResultDto {
        password_configured: opt_bool(p, "passwordConfigured").unwrap_or(false),
        disconnected_session_count: p
            .get("disconnectedSessionCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        enrolled_credential_id: opt_str(p, "enrolledCredentialId"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::mcp_tunnels::*;
    use serde_json::json;

    #[test]
    fn server_features_parser_defaults_missing_flags_to_false() {
        let info = json!({
            "status": "server_info",
            "features": {
                "mcpServer": true,
                "mcpServerOAuth": true,
                "tunnelProviders": true,
                "usageSources": true,
                "usageReportUpdates": true,
                "providerUsageList": true
            }
        });
        let f = parse_server_features(&info);
        assert!(f.mcp_server);
        assert!(f.mcp_server_oauth);
        assert!(f.tunnel_providers);
        assert!(!f.usage_setting);
        assert!(f.usage_sources);
        assert!(f.usage_report_updates);
        assert!(f.provider_usage_list);
        assert!(!f.workflows);
    }

    #[test]
    fn mcp_configure_request_preserves_tristate_clear() {
        let omitted = build_mcp_server_configure_request(&McpServerConfigureInputDto {
            enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(omitted["enabled"], true);
        assert!(omitted.get("tunnelProviderId").is_none());
        assert!(omitted.get("publicUrl").is_none());

        let cleared = build_mcp_server_configure_request(&McpServerConfigureInputDto {
            tunnel_provider_id: Some("cloudflared".to_owned()),
            clear_tunnel_provider_id: Some(true),
            public_url: Some("https://mcp.example.com".to_owned()),
            clear_public_url: Some(true),
            auth: Some(McpServerAuthPatchDto {
                bearer_tokens: Some(false),
                oauth: Some(true),
                default_permissions: Some(vec![]),
            }),
            enabled: None,
        })
        .unwrap();
        assert_eq!(cleared["tunnelProviderId"], Value::Null);
        assert_eq!(cleared["publicUrl"], Value::Null);
        assert_eq!(cleared["auth"]["bearerTokens"], false);
        assert_eq!(cleared["auth"]["oauth"], true);
        assert_eq!(cleared["auth"]["defaultPermissions"], json!([]));

        let set = build_mcp_server_configure_request(&McpServerConfigureInputDto {
            tunnel_provider_id: Some("cloudflared".to_owned()),
            public_url: Some("https://mcp.example.com".to_owned()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(set["tunnelProviderId"], "cloudflared");
        assert_eq!(set["publicUrl"], "https://mcp.example.com");
    }

    #[test]
    fn token_and_approval_code_debug_redact_secrets() {
        let tok_res = McpServerTokenCreateResultDto {
            credential: McpServerCredentialDto {
                id: "cred_1".to_owned(),
                label: "CI".to_owned(),
                auth_kind: Some("token".to_owned()),
                redirect_host: None,
                permissions: vec!["daemon.read".to_owned()],
                created_at: "2026-12-27T00:00:00Z".to_owned(),
                last_used_at: None,
                expires_at: None,
            },
            token: "pmcp_0123456789abcdef_secretsecretsecretsecretsecretsecretsecret".to_owned(),
        };
        let dbg = format!("{tok_res:?}");
        assert!(!dbg.contains("pmcp_"));
        assert!(dbg.contains("[REDACTED]"));

        let code_res = McpServerApprovalCodeCreateResultDto {
            code: "ABCDE-FGHJK".to_owned(),
            expires_at: "2026-12-27T00:10:00Z".to_owned(),
        };
        let cdbg = format!("{code_res:?}");
        assert!(!cdbg.contains("ABCDE-FGHJK"));
        assert!(cdbg.contains("[REDACTED]"));
    }

    #[test]
    fn parse_usage_report_entry_preserves_decimal_balances_and_backoff_grace() {
        let raw = json!({
            "id": "claude:acc-1",
            "account": { "label": "work@example.com" },
            "fetchedAt": "2026-12-27T12:00:00Z",
            "sourceId": "claude",
            "sourceLabel": "Claude",
            "icon": "claude",
            "defaultEnabled": true,
            "providerInstances": [{ "id": "claude-main", "label": "Claude Main" }],
            "refresh": "automatic",
            "report": {
                "status": "available",
                "planLabel": "Max",
                "windows": [{
                    "id": "five_hour",
                    "label": "5 hours",
                    "shortLabel": "5h",
                    "summary": true,
                    "usedPct": 42.5,
                    "remainingPct": 57.5,
                    "resetsAt": "2026-12-27T17:00:00Z",
                    "tone": "ok"
                }],
                "balances": [{
                    "id": "extra",
                    "label": "Extra usage",
                    "used": 0.0123,
                    "remaining": 49.9877,
                    "limit": 50.0,
                    "unit": "usd"
                }],
                "details": [{
                    "id": "tier",
                    "label": "Tier",
                    "value": "max"
                }]
            },
            "successfulAt": "2026-12-27T11:55:00Z",
            "refreshDeferred": {
                "reason": "rate_limited",
                "retryAt": "2026-12-27T12:05:00Z"
            },
            "lastSuccessful": {
                "fetchedAt": "2026-12-27T11:55:00Z",
                "report": {
                    "planLabel": "Max",
                    "windows": []
                }
            },
            "loginErrors": [{
                "harness": "pi",
                "report": {
                    "status": "unavailable",
                    "problem": {
                        "kind": "expired",
                        "expiresAt": "2026-12-26T00:00:00Z",
                        "refreshedBy": "claude"
                    }
                }
            }]
        });
        let entry = parse_usage_report_entry(&raw).unwrap();
        assert_eq!(entry.id, "claude:acc-1");
        assert_eq!(entry.status, "available");
        assert_eq!(entry.balances.len(), 1);
        assert!((entry.balances[0].used.unwrap() - 0.0123).abs() < 1e-9);
        assert_eq!(
            entry.refresh_deferred.as_ref().map(|d| d.reason.as_str()),
            Some("rate_limited")
        );
        assert!(entry.last_successful.is_some());
        assert_eq!(entry.login_errors.len(), 1);
        assert_eq!(
            entry.login_errors[0]
                .problem
                .as_ref()
                .map(|p| p.kind.as_str()),
            Some("expired")
        );
    }

    #[test]
    fn approval_decide_builder_validates_decision_and_permissions() {
        assert!(
            build_mcp_server_approval_decide_request(&McpServerApprovalDecideInputDto {
                approval_id: "appr_1".to_owned(),
                decision: "maybe".to_owned(),
                permissions: None,
            })
            .is_err()
        );
        assert!(
            build_mcp_server_approval_decide_request(&McpServerApprovalDecideInputDto {
                approval_id: "appr_1".to_owned(),
                decision: "approve".to_owned(),
                permissions: Some(vec![]),
            })
            .is_err()
        );
        let ok = build_mcp_server_approval_decide_request(&McpServerApprovalDecideInputDto {
            approval_id: "appr_1".to_owned(),
            decision: "approve".to_owned(),
            permissions: Some(vec!["daemon.read".to_owned()]),
        })
        .unwrap();
        assert_eq!(ok["decision"], "approve");
    }

    #[test]
    fn daemon_usage_enabled_defaults_true_when_absent() {
        assert!(parse_daemon_usage_enabled(
            &json!({ "payload": { "config": {} } })
        ));
        assert!(parse_daemon_usage_enabled(
            &json!({ "payload": { "config": { "usage": {} } } })
        ));
        assert!(!parse_daemon_usage_enabled(
            &json!({ "payload": { "config": { "usage": { "enabled": false } } } })
        ));
    }
}

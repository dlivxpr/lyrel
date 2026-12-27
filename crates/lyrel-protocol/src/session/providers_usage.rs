//! Providers & usage Session RPC domain (`15` inbound / `19` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

// COMPAT(usageSetting): added in v0.14, remove after 2027-05-01.

/// Semantic visual tone for a usage window, balance, or detail row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderUsageTone {
    /// Neutral default tone.
    Default,
    /// Healthy quota remaining.
    Ok,
    /// Approaching limit.
    Warning,
    /// Exhausted or critical quota state.
    Danger,
}

/// Core status discriminator for a [`UsageReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderUsageStatus {
    /// Snapshot fetched successfully with quota metrics.
    Available,
    /// Source cannot report quota (expired, rejected, or no quota).
    Unavailable,
    /// Transient or fatal error fetching usage.
    Error,
}

/// Measurement unit for a [`ProviderUsageBalance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderUsageUnit {
    /// US dollars (preserve up to 4 decimals when `< $1`).
    Usd,
    /// Vendor credit units.
    Credits,
    /// Request count.
    Requests,
    /// Token count.
    Tokens,
}

/// Refresh policy advertised by a **Usage source**.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageRefresh {
    /// Daemon may poll automatically (default when omitted).
    #[default]
    Automatic,
    /// Daemon only fetches on explicit user refresh (starts as `not_fetched`).
    Manual,
}

/// One quota window inside an [`AvailableUsageReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageWindow {
    /// Stable window identifier within the report.
    pub id: String,
    /// Full display label.
    pub label: String,
    /// Compact label for narrow sidebars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    /// Whether this window is featured in compact summary views.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<bool>,
    /// Used percentage (`0..=100`), if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_pct: Option<f64>,
    /// Remaining percentage (`0..=100`), if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<f64>,
    /// ISO-8601 window reset timestamp, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// Window length in seconds, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u64>,
    /// Projected ISO-8601 exhaustion timestamp at current pace, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_out_at: Option<String>,
    /// Projected shortfall percentage before reset, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortfall_pct: Option<f64>,
    /// Optional semantic visual tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ProviderUsageTone>,
}

/// One metered balance inside an [`AvailableUsageReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageBalance {
    /// Stable balance identifier within the report.
    pub id: String,
    /// Full display label.
    pub label: String,
    /// Compact label for narrow sidebars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    /// Amount consumed in `unit`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    /// Amount remaining in `unit`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    /// Total limit in `unit`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// Unit of measurement.
    pub unit: ProviderUsageUnit,
    /// ISO-8601 balance reset timestamp, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// Optional semantic visual tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ProviderUsageTone>,
}

/// One key-value descriptive row inside an [`AvailableUsageReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageDetail {
    /// Stable detail identifier within the report.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Display value.
    pub value: String,
    /// Optional semantic visual tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ProviderUsageTone>,
}

/// Structured reason a **Usage source** returned `unavailable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageProblem {
    /// Local login token has expired.
    #[serde(rename_all = "camelCase")]
    Expired {
        /// ISO-8601 expiry timestamp.
        expires_at: String,
        /// Optional tool or command that refreshes this credential.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refreshed_by: Option<String>,
    },
    /// Upstream endpoint rejected credentials.
    #[serde(rename_all = "camelCase")]
    Rejected {
        /// HTTP status code returned by the vendor endpoint.
        status: u16,
        /// Optional tool or command that refreshes this credential.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refreshed_by: Option<String>,
    },
    /// Credential is valid or detected, but exposes no quota information.
    #[serde(rename_all = "camelCase")]
    NoQuota {
        /// Concise explanation of why quota is unavailable.
        detail: String,
    },
}

/// Successful quota payload carried by `available` reports and `lastSuccessful`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableUsageReport {
    /// Optional subscription/plan label (e.g. `"Pro"`, `"Max"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    /// Optional upstream observation timestamp (ISO-8601).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    /// Quota windows reported by the source.
    pub windows: Vec<ProviderUsageWindow>,
    /// Optional metered balances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balances: Option<Vec<ProviderUsageBalance>>,
    /// Optional descriptive detail rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Vec<ProviderUsageDetail>>,
}

/// Report returned directly by a **Usage source** (`available` | `unavailable` | `error`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UsageReport {
    /// Source returned quota metrics.
    Available(AvailableUsageReport),
    /// Source cannot provide quota for this account.
    Unavailable {
        /// Structured unavailability reason.
        problem: UsageProblem,
    },
    /// Fetch failed with an error.
    #[serde(rename_all = "camelCase")]
    Error {
        /// Sanitized human-readable error message.
        error: String,
        /// Optional ISO-8601 timestamp when retrying is permitted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<String>,
    },
}

/// Report carried inside a [`UsageReportEntry`] (adds daemon-synthesized `not_fetched`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UsageEntryReport {
    /// Source returned quota metrics.
    Available(AvailableUsageReport),
    /// Source cannot provide quota for this account.
    Unavailable {
        /// Structured unavailability reason.
        problem: UsageProblem,
    },
    /// Fetch failed with an error.
    #[serde(rename_all = "camelCase")]
    Error {
        /// Sanitized human-readable error message.
        error: String,
        /// Optional ISO-8601 timestamp when retrying is permitted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<String>,
    },
    /// Manual-refresh source has not been fetched since daemon startup.
    NotFetched,
}

/// Account metadata inside a [`UsageReportEntry`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAccount {
    /// Optional human-readable account label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Reference to a **Provider instance** sharing a **Usage report** account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageProviderInstanceRef {
    /// Provider instance identifier.
    pub id: String,
    /// Display label.
    pub label: String,
}

/// Deferred refresh notice emitted during rate-limit backoff while serving `lastSuccessful`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRefreshDeferred {
    /// Reason the refresh was deferred (e.g. `"rate_limited"`).
    pub reason: String,
    /// ISO-8601 timestamp when the next automatic attempt is eligible.
    pub retry_at: String,
}

/// Cached last successful snapshot preserved across transient errors or backoff windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLastSuccessful {
    /// ISO-8601 timestamp when this snapshot was fetched.
    pub fetched_at: String,
    /// Last successful quota payload.
    pub report: AvailableUsageReport,
}

/// Non-available report recorded for a failed login store probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UsageLoginErrorReport {
    /// Login credential was expired, rejected, or lacked quota.
    Unavailable {
        /// Structured unavailability reason.
        problem: UsageProblem,
    },
    /// Login probe failed with an error.
    #[serde(rename_all = "camelCase")]
    Error {
        /// Sanitized human-readable error message.
        error: String,
        /// Optional ISO-8601 retry timestamp.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<String>,
    },
}

/// Per-harness login discovery error aggregated on a [`UsageReportEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLoginError {
    /// Harness/credential store identifier.
    pub harness: String,
    /// Failure report for that harness.
    pub report: UsageLoginErrorReport,
}

/// Normalized **Usage report** entry keyed by a daemon-composed stable **Report ID**.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportEntry {
    /// Stable daemon-composed **Report ID**.
    pub id: String,
    /// Discovered account display metadata.
    pub account: UsageAccount,
    /// ISO-8601 timestamp of the latest fetch attempt.
    pub fetched_at: String,
    /// Owning **Usage source** identifier (e.g. `"claude"`, `"openrouter-host"`).
    pub source_id: String,
    /// Display name of the **Usage source**.
    pub source_label: String,
    /// Optional icon key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether this source is enabled by default in UI summaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_enabled: Option<bool>,
    /// **Provider instances** linked to this login account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instances: Option<Vec<UsageProviderInstanceRef>>,
    /// Source refresh policy (absent means [`UsageRefresh::Automatic`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<UsageRefresh>,
    /// Current report payload (may be `not_fetched` for manual sources).
    pub report: UsageEntryReport,
    /// ISO-8601 timestamp of the most recent successful fetch, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successful_at: Option<String>,
    /// Active transient backoff notice when serving a cached snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_deferred: Option<UsageRefreshDeferred>,
    /// Preserved last successful snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful: Option<UsageLastSuccessful>,
    /// Individual login store failures observed during discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_errors: Option<Vec<UsageLoginError>>,
}

/// Legacy `provider.usage.list.response` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    /// Provider or usage source identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Usage report payload.
    pub report: UsageReport,
}

/// Streaming item payload for `usage.list_reports.update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageListReportsUpdatePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Single completed **Usage report** entry.
    pub report: UsageReportEntry,
}

/// Final response payload for `usage.list_reports.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageListReportsResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional top-level error message, or `null` on completion.
    pub error: Option<String>,
}

/// Legacy response payload for `provider.usage.list.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// ISO-8601 timestamp when the list was produced.
    pub fetched_at: String,
    /// Per-provider usage reports.
    pub providers: Vec<ProviderUsage>,
}

/// Status envelope payload for the `status.usage_report_changed` subscription channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusUsageReportChangedPayload {
    /// Exact status tag (`"usage_report_changed"`).
    pub status: String,
    /// Updated **Usage report** entry.
    pub report: UsageReportEntry,
}

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`ProvidersUsageInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "list_provider_models_request",
    "list_provider_modes_request",
    "list_provider_features_request",
    "provider.controls.list.request",
    "list_available_providers_request",
    "get_providers_snapshot_request",
    "refresh_providers_snapshot_request",
    "provider_diagnostic_request",
    "provider.installation.inspect.request",
    "provider.installation.check_updates.request",
    "provider.installation.update.request",
    "provider.installation.update.subscribe.request",
    "provider.instance.secrets.set.request",
    "provider.usage.list.request",
    "usage.list_reports.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`ProvidersUsageOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "list_provider_models_response",
    "list_provider_modes_response",
    "list_provider_features_response",
    "provider.controls.list.response",
    "list_available_providers_response",
    "get_providers_snapshot_response",
    "providers_snapshot_update",
    "refresh_providers_snapshot_response",
    "provider_diagnostic_response",
    "provider.installation.inspect.response",
    "provider.installation.check_updates.response",
    "provider.installation.update.response",
    "provider.installation.update.subscribe.response",
    "provider.instance.secrets.set.response",
    "provider.installation.update.progress",
    "provider.installation.update.cleared",
    "provider.usage.list.response",
    "usage.list_reports.update",
    "usage.list_reports.response",
];

/// Simple request carrying only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSimpleRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `list_provider_models_request` / `list_provider_modes_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderScopedRequest {
    /// Provider identifier.
    pub provider: String,
    /// Optional working directory context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `list_provider_features_request` / `provider.controls.list.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDraftConfigRequest {
    /// Draft agent configuration object.
    pub draft_config: Value,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `get_providers_snapshot_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetProvidersSnapshotRequest {
    /// Optional working directory context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional ETag hash for compact snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_none_match: Option<String>,
    /// Optional list of cached snapshot body hashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hashes: Option<Vec<String>>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `refresh_providers_snapshot_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshProvidersSnapshotRequest {
    /// Optional working directory context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional provider filter list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<String>>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload carrying `provider` and `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTargetRequest {
    /// Provider identifier.
    pub provider: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `provider.installation.inspect.request` / `check_updates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRefreshTargetRequest {
    /// Provider identifier.
    pub provider: String,
    /// Optional flag bypassing the daemon cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<bool>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `provider.instance.secrets.set.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceSecretsSetRequest {
    /// Provider instance identifier.
    pub provider: String,
    /// Map of secret key to new value (or `null` to clear).
    pub secrets: Value,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `usage.list_reports.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageListReportsRequest {
    /// Optional agent identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional subset of report identifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_ids: Option<Vec<String>>,
    /// Optional cache-bypass flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_refresh: Option<bool>,
}

/// Inbound Session RPC variants for the `ProvidersUsage` domain (`15` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProvidersUsageInbound {
    /// `list_provider_models_request`
    #[serde(rename = "list_provider_models_request")]
    ListProviderModelsRequest(ProviderScopedRequest),
    /// `list_provider_modes_request`
    #[serde(rename = "list_provider_modes_request")]
    ListProviderModesRequest(ProviderScopedRequest),
    /// `list_provider_features_request`
    #[serde(rename = "list_provider_features_request")]
    ListProviderFeaturesRequest(ProviderDraftConfigRequest),
    /// `provider.controls.list.request`
    #[serde(rename = "provider.controls.list.request")]
    ProviderControlsListRequest(ProviderDraftConfigRequest),
    /// `list_available_providers_request`
    #[serde(rename = "list_available_providers_request")]
    ListAvailableProvidersRequest(ProviderSimpleRequest),
    /// `get_providers_snapshot_request`
    #[serde(rename = "get_providers_snapshot_request")]
    GetProvidersSnapshotRequest(GetProvidersSnapshotRequest),
    /// `refresh_providers_snapshot_request`
    #[serde(rename = "refresh_providers_snapshot_request")]
    RefreshProvidersSnapshotRequest(RefreshProvidersSnapshotRequest),
    /// `provider_diagnostic_request`
    #[serde(rename = "provider_diagnostic_request")]
    ProviderDiagnosticRequest(ProviderTargetRequest),
    /// `provider.installation.inspect.request`
    #[serde(rename = "provider.installation.inspect.request")]
    ProviderInstallationInspectRequest(ProviderRefreshTargetRequest),
    /// `provider.installation.check_updates.request`
    #[serde(rename = "provider.installation.check_updates.request")]
    ProviderInstallationCheckUpdatesRequest(ProviderRefreshTargetRequest),
    /// `provider.installation.update.request`
    #[serde(rename = "provider.installation.update.request")]
    ProviderInstallationUpdateRequest(ProviderTargetRequest),
    /// `provider.installation.update.subscribe.request`
    #[serde(rename = "provider.installation.update.subscribe.request")]
    ProviderInstallationUpdateSubscribeRequest(ProviderTargetRequest),
    /// `provider.instance.secrets.set.request`
    #[serde(rename = "provider.instance.secrets.set.request")]
    ProviderInstanceSecretsSetRequest(ProviderInstanceSecretsSetRequest),
    /// `provider.usage.list.request`
    #[serde(rename = "provider.usage.list.request")]
    ProviderUsageListRequest(ProviderSimpleRequest),
    /// `usage.list_reports.request`
    #[serde(rename = "usage.list_reports.request")]
    UsageListReportsRequest(UsageListReportsRequest),
}

impl ProvidersUsageInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListProviderModelsRequest(_) => "list_provider_models_request",
            Self::ListProviderModesRequest(_) => "list_provider_modes_request",
            Self::ListProviderFeaturesRequest(_) => "list_provider_features_request",
            Self::ProviderControlsListRequest(_) => "provider.controls.list.request",
            Self::ListAvailableProvidersRequest(_) => "list_available_providers_request",
            Self::GetProvidersSnapshotRequest(_) => "get_providers_snapshot_request",
            Self::RefreshProvidersSnapshotRequest(_) => "refresh_providers_snapshot_request",
            Self::ProviderDiagnosticRequest(_) => "provider_diagnostic_request",
            Self::ProviderInstallationInspectRequest(_) => "provider.installation.inspect.request",
            Self::ProviderInstallationCheckUpdatesRequest(_) => {
                "provider.installation.check_updates.request"
            }
            Self::ProviderInstallationUpdateRequest(_) => "provider.installation.update.request",
            Self::ProviderInstallationUpdateSubscribeRequest(_) => {
                "provider.installation.update.subscribe.request"
            }
            Self::ProviderInstanceSecretsSetRequest(_) => "provider.instance.secrets.set.request",
            Self::ProviderUsageListRequest(_) => "provider.usage.list.request",
            Self::UsageListReportsRequest(_) => "usage.list_reports.request",
        }
    }
}

/// Outbound Session RPC variants for the `ProvidersUsage` domain (`19` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProvidersUsageOutbound {
    /// `list_provider_models_response`
    #[serde(rename = "list_provider_models_response")]
    ListProviderModelsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `list_provider_modes_response`
    #[serde(rename = "list_provider_modes_response")]
    ListProviderModesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `list_provider_features_response`
    #[serde(rename = "list_provider_features_response")]
    ListProviderFeaturesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.controls.list.response`
    #[serde(rename = "provider.controls.list.response")]
    ProviderControlsListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `list_available_providers_response`
    #[serde(rename = "list_available_providers_response")]
    ListAvailableProvidersResponse {
        /// Response payload.
        payload: Value,
    },
    /// `get_providers_snapshot_response`
    #[serde(rename = "get_providers_snapshot_response")]
    GetProvidersSnapshotResponse {
        /// Response payload.
        payload: Value,
    },
    /// `providers_snapshot_update`
    #[serde(rename = "providers_snapshot_update")]
    ProvidersSnapshotUpdate {
        /// Update payload.
        payload: Value,
    },
    /// `refresh_providers_snapshot_response`
    #[serde(rename = "refresh_providers_snapshot_response")]
    RefreshProvidersSnapshotResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider_diagnostic_response`
    #[serde(rename = "provider_diagnostic_response")]
    ProviderDiagnosticResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.installation.inspect.response`
    #[serde(rename = "provider.installation.inspect.response")]
    ProviderInstallationInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.installation.check_updates.response`
    #[serde(rename = "provider.installation.check_updates.response")]
    ProviderInstallationCheckUpdatesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.installation.update.response`
    #[serde(rename = "provider.installation.update.response")]
    ProviderInstallationUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.installation.update.subscribe.response`
    #[serde(rename = "provider.installation.update.subscribe.response")]
    ProviderInstallationUpdateSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.instance.secrets.set.response`
    #[serde(rename = "provider.instance.secrets.set.response")]
    ProviderInstanceSecretsSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `provider.installation.update.progress`
    #[serde(rename = "provider.installation.update.progress")]
    ProviderInstallationUpdateProgress {
        /// Progress payload.
        payload: Value,
    },
    /// `provider.installation.update.cleared`
    #[serde(rename = "provider.installation.update.cleared")]
    ProviderInstallationUpdateCleared {
        /// Event payload.
        payload: Value,
    },
    /// `provider.usage.list.response`
    #[serde(rename = "provider.usage.list.response")]
    ProviderUsageListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `usage.list_reports.update`
    #[serde(rename = "usage.list_reports.update")]
    UsageListReportsUpdate {
        /// Streaming update payload.
        payload: Value,
    },
    /// `usage.list_reports.response`
    #[serde(rename = "usage.list_reports.response")]
    UsageListReportsResponse {
        /// Final response payload.
        payload: Value,
    },
}

impl ProvidersUsageOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ListProviderModelsResponse { .. } => "list_provider_models_response",
            Self::ListProviderModesResponse { .. } => "list_provider_modes_response",
            Self::ListProviderFeaturesResponse { .. } => "list_provider_features_response",
            Self::ProviderControlsListResponse { .. } => "provider.controls.list.response",
            Self::ListAvailableProvidersResponse { .. } => "list_available_providers_response",
            Self::GetProvidersSnapshotResponse { .. } => "get_providers_snapshot_response",
            Self::ProvidersSnapshotUpdate { .. } => "providers_snapshot_update",
            Self::RefreshProvidersSnapshotResponse { .. } => "refresh_providers_snapshot_response",
            Self::ProviderDiagnosticResponse { .. } => "provider_diagnostic_response",
            Self::ProviderInstallationInspectResponse { .. } => {
                "provider.installation.inspect.response"
            }
            Self::ProviderInstallationCheckUpdatesResponse { .. } => {
                "provider.installation.check_updates.response"
            }
            Self::ProviderInstallationUpdateResponse { .. } => {
                "provider.installation.update.response"
            }
            Self::ProviderInstallationUpdateSubscribeResponse { .. } => {
                "provider.installation.update.subscribe.response"
            }
            Self::ProviderInstanceSecretsSetResponse { .. } => {
                "provider.instance.secrets.set.response"
            }
            Self::ProviderInstallationUpdateProgress { .. } => {
                "provider.installation.update.progress"
            }
            Self::ProviderInstallationUpdateCleared { .. } => {
                "provider.installation.update.cleared"
            }
            Self::ProviderUsageListResponse { .. } => "provider.usage.list.response",
            Self::UsageListReportsUpdate { .. } => "usage.list_reports.update",
            Self::UsageListReportsResponse { .. } => "usage.list_reports.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<ProvidersUsageInbound>, WireDecodeError> {
    let msg = match tag {
        "list_provider_models_request" => {
            ProvidersUsageInbound::ListProviderModelsRequest(parse(raw_json)?)
        }
        "list_provider_modes_request" => {
            ProvidersUsageInbound::ListProviderModesRequest(parse(raw_json)?)
        }
        "list_provider_features_request" => {
            ProvidersUsageInbound::ListProviderFeaturesRequest(parse(raw_json)?)
        }
        "provider.controls.list.request" => {
            ProvidersUsageInbound::ProviderControlsListRequest(parse(raw_json)?)
        }
        "list_available_providers_request" => {
            ProvidersUsageInbound::ListAvailableProvidersRequest(parse(raw_json)?)
        }
        "get_providers_snapshot_request" => {
            ProvidersUsageInbound::GetProvidersSnapshotRequest(parse(raw_json)?)
        }
        "refresh_providers_snapshot_request" => {
            ProvidersUsageInbound::RefreshProvidersSnapshotRequest(parse(raw_json)?)
        }
        "provider_diagnostic_request" => {
            ProvidersUsageInbound::ProviderDiagnosticRequest(parse(raw_json)?)
        }
        "provider.installation.inspect.request" => {
            ProvidersUsageInbound::ProviderInstallationInspectRequest(parse(raw_json)?)
        }
        "provider.installation.check_updates.request" => {
            ProvidersUsageInbound::ProviderInstallationCheckUpdatesRequest(parse(raw_json)?)
        }
        "provider.installation.update.request" => {
            ProvidersUsageInbound::ProviderInstallationUpdateRequest(parse(raw_json)?)
        }
        "provider.installation.update.subscribe.request" => {
            ProvidersUsageInbound::ProviderInstallationUpdateSubscribeRequest(parse(raw_json)?)
        }
        "provider.instance.secrets.set.request" => {
            ProvidersUsageInbound::ProviderInstanceSecretsSetRequest(parse(raw_json)?)
        }
        "provider.usage.list.request" => {
            ProvidersUsageInbound::ProviderUsageListRequest(parse(raw_json)?)
        }
        "usage.list_reports.request" => {
            ProvidersUsageInbound::UsageListReportsRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<ProvidersUsageOutbound>, WireDecodeError> {
    let msg = match tag {
        "list_provider_models_response" => ProvidersUsageOutbound::ListProviderModelsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "list_provider_modes_response" => ProvidersUsageOutbound::ListProviderModesResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "list_provider_features_response" => ProvidersUsageOutbound::ListProviderFeaturesResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "provider.controls.list.response" => ProvidersUsageOutbound::ProviderControlsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "list_available_providers_response" => {
            ProvidersUsageOutbound::ListAvailableProvidersResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "get_providers_snapshot_response" => ProvidersUsageOutbound::GetProvidersSnapshotResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "providers_snapshot_update" => ProvidersUsageOutbound::ProvidersSnapshotUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "refresh_providers_snapshot_response" => {
            ProvidersUsageOutbound::RefreshProvidersSnapshotResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider_diagnostic_response" => ProvidersUsageOutbound::ProviderDiagnosticResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "provider.installation.inspect.response" => {
            ProvidersUsageOutbound::ProviderInstallationInspectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.installation.check_updates.response" => {
            ProvidersUsageOutbound::ProviderInstallationCheckUpdatesResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.installation.update.response" => {
            ProvidersUsageOutbound::ProviderInstallationUpdateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.installation.update.subscribe.response" => {
            ProvidersUsageOutbound::ProviderInstallationUpdateSubscribeResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.instance.secrets.set.response" => {
            ProvidersUsageOutbound::ProviderInstanceSecretsSetResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.installation.update.progress" => {
            ProvidersUsageOutbound::ProviderInstallationUpdateProgress {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.installation.update.cleared" => {
            ProvidersUsageOutbound::ProviderInstallationUpdateCleared {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "provider.usage.list.response" => ProvidersUsageOutbound::ProviderUsageListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "usage.list_reports.update" => ProvidersUsageOutbound::UsageListReportsUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "usage.list_reports.response" => ProvidersUsageOutbound::UsageListReportsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

//! Plugins Session RPC domain (`19` inbound / `22` outbound).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Maximum UTF-8 character length of a plugin notification title.
pub const MAX_NOTIFICATION_TITLE_CHARS: usize = 160;
/// Maximum UTF-8 character length of a plugin notification body.
pub const MAX_NOTIFICATION_BODY_CHARS: usize = 500;
/// Maximum UTF-8 character length of a plugin notification dedupe key.
pub const MAX_NOTIFICATION_KEY_CHARS: usize = 128;
/// Maximum serialized UTF-8 byte length of plugin notification `open` or `data` JSON.
pub const MAX_NOTIFICATION_JSON_BYTES: usize = 1024;

/// Validation error for `Plugins` domain DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginValidationError {
    /// Field or rule that failed validation.
    pub field: &'static str,
    /// Concise error detail.
    pub message: String,
}

impl PluginValidationError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for PluginValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for PluginValidationError {}

/// Runtime lifecycle state of an installed plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLifecycleState {
    /// Plugin is installed but disabled.
    Disabled,
    /// Plugin subprocess is starting and performing handshake.
    Starting,
    /// Plugin subprocess is active and serving RPC/hooks.
    Running,
    /// Plugin subprocess is shutting down.
    Stopping,
    /// Plugin failed to build, validate, start, or exited unexpectedly.
    Failed,
    /// Plugin manifest or client bundle is incompatible with this host version.
    Incompatible,
}

/// Origin kind of an installed plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSourceKind {
    /// Built-in pure Rust module (protected from third-party preemption).
    Builtin,
    /// Installed from a local directory.
    Directory,
    /// Installed from a managed Git repository.
    Git,
    /// Installed from an Open Registry entry.
    Registry,
}

/// Log severity level for plugin log tail entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLogLevel {
    /// Verbose trace output.
    Trace,
    /// Debug diagnostic output.
    Debug,
    /// Informational output.
    Info,
    /// Non-fatal warning.
    Warn,
    /// Error diagnostic.
    Error,
}

/// Severity level for a plugin-emitted notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginNotificationLevel {
    /// Informational notice.
    Info,
    /// Success confirmation.
    Success,
    /// Warning notice.
    Warning,
    /// Error notice.
    Error,
}

/// Recoverable structured error returned inside `Plugins` wire responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginWireError {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Optional hint indicating whether retrying may succeed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

/// Reference to a plugin's client extension bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginClientBundleRef {
    /// Relative bundle entry path.
    pub entry: String,
    /// Optional SHA-256 hex digest for `(pluginId, sha256)` client caching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional client extension API version requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// Whether the bundle carries a valid signature for `nsh/extensions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<bool>,
    /// Whether the client already holds a matching cached copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<bool>,
}

/// Summary descriptor for an installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSummary {
    /// Unique plugin identifier.
    pub id: String,
    /// Installed plugin semantic version.
    pub version: String,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the plugin is enabled.
    pub enabled: bool,
    /// Whether failure or unexpected exit triggers daemon fail-closed shutdown.
    pub required: bool,
    /// Current lifecycle state.
    pub state: PluginLifecycleState,
    /// Optional installation source kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<PluginSourceKind>,
    /// Optional source locator (directory path, git URL, or registry id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Optional persistent data directory (`<LYREL_HOME>/plugin-data/<pluginId>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// Optional last error summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional client extension bundle metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_bundle: Option<PluginClientBundleRef>,
}

/// Catalog entry exposed to clients for UI discovery and bundle synchronization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogEntry {
    /// Unique plugin identifier.
    pub id: String,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional plugin version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the plugin is currently enabled.
    pub enabled: bool,
    /// Whether the plugin is marked required.
    pub required: bool,
    /// Current lifecycle state.
    pub state: PluginLifecycleState,
    /// Optional icon reference (SVG validated before rendering).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional client extension bundle descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_bundle: Option<PluginClientBundleRef>,
    /// Optional declarative settings schema for unsigned/remote UIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_schema: Option<Value>,
    /// Optional declarative actions schema for unsigned/remote UIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions_schema: Option<Value>,
    /// Optional structured zero-`eval` declarative client contributions resolved by the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_contributions: Option<Value>,
}

/// One redacted structured log entry in a plugin's bounded ring buffer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogEntry {
    /// RFC-3339 timestamp string.
    pub timestamp: String,
    /// Log severity level.
    pub level: PluginLogLevel,
    /// Redacted log message (must never contain credentials or raw binary payloads).
    pub message: String,
    /// Optional structured redacted metadata fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Value>,
}

/// Inspection result returned by `plugin.directory.inspect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInspection {
    /// Inspected local directory path.
    pub path: String,
    /// Declared plugin identifier.
    pub id: String,
    /// Declared semantic version.
    pub version: String,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Declared Lyrel compatibility range.
    pub lyrel: String,
    /// Declared server entry path.
    pub server: String,
    /// Whether the manifest declares a client UI contribution.
    pub has_client: bool,
    /// Whether the manifest declares a pure argv build step.
    pub has_build: bool,
    /// Optional sanitized overview Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview_markdown: Option<String>,
    /// Optional minimum permission hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
    /// Static validation warnings (non-fatal).
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Managed source status entry returned by `plugin.source.status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceStatus {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Managed source kind.
    pub source_kind: PluginSourceKind,
    /// Source locator string.
    pub source: String,
    /// Currently installed git ref or tag, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_ref: Option<String>,
    /// Latest available git ref or tag, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_ref: Option<String>,
    /// Currently installed version, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    /// Latest available version, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    /// Whether an update is available.
    pub update_available: bool,
    /// Optional source check error detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Summary of one configured Open Registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistrySummary {
    /// Registry identifier.
    pub id: String,
    /// Registry base URL.
    pub url: String,
    /// Optional display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether origin-scoped authentication headers are configured.
    pub authenticated: bool,
    /// Optional reachability probe outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reachable: Option<bool>,
    /// Optional reachability error detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One plugin entry exposed by an Open Registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryItem {
    /// Plugin identifier.
    pub id: String,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Latest published version.
    pub version: String,
    /// Optional short description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional sanitized overview Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview_markdown: Option<String>,
    /// Optional install source specifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Optional icon reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional registry scorecard value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

/// Detailed view of a single Open Registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryDetail {
    /// Registry identifier.
    pub id: String,
    /// Registry base URL.
    pub url: String,
    /// Optional display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Plugins published by this registry.
    pub plugins: Vec<PluginRegistryItem>,
}

/// Preview proposal generated before applying a managed source update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateProposal {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Managed source specifier.
    pub source: String,
    /// Current installed version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    /// Target version after applying the update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    /// Current git ref or commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_ref: Option<String>,
    /// Target git ref or commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    /// Optional human-readable change summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Whether the client extension bundle changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_bundle_changed: Option<bool>,
}

/// Outcome of applying a managed source update to one plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateOutcome {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether the plugin was updated.
    pub updated: bool,
    /// Previous version prior to update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    /// New active version after update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_version: Option<String>,
    /// Optional error when the update failed (previous instance retained).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.catalog.get.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogGetResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Available plugin catalog entries.
    pub plugins: Vec<PluginCatalogEntry>,
    /// Optional client-cached bundle acknowledgements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_bundles: Option<Vec<PluginClientBundleRef>>,
    /// Optional error string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response payload for `plugin.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Installed plugins.
    pub plugins: Vec<PluginSummary>,
    /// Optional snapshot of host `pluginsEnabled` trust gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins_enabled: Option<bool>,
    /// Optional error string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response payload for `plugin.logs.get.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogsGetResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Bounded redacted tail log entries.
    pub entries: Vec<PluginLogEntry>,
    /// Whether older entries were dropped by the ring buffer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// Optional error string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response payload for `plugin.directory.install.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInstallResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Installed plugin summary when successful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.directory.inspect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInspectResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Inspection summary when successful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<PluginDirectoryInspection>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.source.install.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceInstallResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Installed plugin summary when successful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.source.status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceStatusResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Status entries for matching managed sources.
    pub sources: Vec<PluginSourceStatus>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.registry.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Configured registries.
    pub registries: Vec<PluginRegistrySummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.registry.get.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryGetResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Detailed registry listing when found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<PluginRegistryDetail>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.source.update.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Per-plugin update outcomes.
    pub updated: Vec<PluginUpdateOutcome>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.source.update.preview.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdatePreviewResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Reviewable update proposals awaiting explicit confirmation.
    pub proposals: Vec<PluginUpdateProposal>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.source.update.apply.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateApplyResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Per-plugin apply outcomes.
    pub applied: Vec<PluginUpdateOutcome>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.reload.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginReloadResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether the reload succeeded and atomically swapped in the new instance.
    pub ok: bool,
    /// Updated (or preserved previous) plugin summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error when reload failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.enable.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEnableResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether enabling succeeded.
    pub ok: bool,
    /// Updated plugin summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.disable.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDisableResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether disabling succeeded.
    pub ok: bool,
    /// Updated plugin summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.set_required.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetRequiredResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Resulting `required` setting.
    pub required: bool,
    /// Whether the change succeeded.
    pub ok: bool,
    /// Updated plugin summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSummary>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.remove.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRemoveResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether removal succeeded.
    pub removed: bool,
    /// Whether `<LYREL_HOME>/plugin-data/<pluginId>` was retained (always `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_retained: Option<bool>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.rpc.invoke.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcInvokeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Responding plugin identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// Optional JSON result (omitted when a raw `0x21 Output` binary frame is sent instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Whether the result was delivered as a `0x21 Output` binary frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<bool>,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Response payload for `plugin.rpc.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcSubscribeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Assigned subscription identifier when accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Whether the subscription was accepted.
    pub ok: bool,
    /// Optional structured error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PluginWireError>,
}

/// Event payload for `plugin.rpc.event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcEventPayload {
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// JSON event payload (binary events use `0x20 Event` frames instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Optional monotonic per-subscription sequence number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

/// Event payload for `plugin.rpc.closed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcClosedPayload {
    /// Closed subscription identifier.
    pub subscription_id: String,
    /// Optional machine-readable close reason (e.g. `"permission_revoked"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Optional close error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Optional human-readable close detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Event payload for `plugin.notification`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotificationPayload {
    /// Originating plugin identifier.
    pub plugin_id: String,
    /// Notification title (`<= 160` characters).
    pub title: String,
    /// Optional notification body (`<= 500` characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Optional deduplication key (`<= 128` characters, `60s` window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Optional severity level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<PluginNotificationLevel>,
    /// Optional navigation target JSON (`<= 1024` UTF-8 bytes serialized).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Value>,
    /// Optional auxiliary JSON metadata (`<= 1024` UTF-8 bytes serialized).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Optional RFC-3339 emission timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

impl PluginNotificationPayload {
    /// Validates title, body, key character limits and `open`/`data` UTF-8 byte caps.
    pub fn validate(&self) -> Result<(), PluginValidationError> {
        if self.plugin_id.is_empty() {
            return Err(PluginValidationError::new("pluginId", "must not be empty"));
        }
        if self.title.chars().count() > MAX_NOTIFICATION_TITLE_CHARS {
            return Err(PluginValidationError::new(
                "title",
                format!("must not exceed {MAX_NOTIFICATION_TITLE_CHARS} characters"),
            ));
        }
        if let Some(body) = &self.body
            && body.chars().count() > MAX_NOTIFICATION_BODY_CHARS
        {
            return Err(PluginValidationError::new(
                "body",
                format!("must not exceed {MAX_NOTIFICATION_BODY_CHARS} characters"),
            ));
        }
        if let Some(key) = &self.key
            && key.chars().count() > MAX_NOTIFICATION_KEY_CHARS
        {
            return Err(PluginValidationError::new(
                "key",
                format!("must not exceed {MAX_NOTIFICATION_KEY_CHARS} characters"),
            ));
        }
        if let Some(open) = &self.open {
            let encoded = serde_json::to_vec(open)
                .map_err(|err| PluginValidationError::new("open", err.to_string()))?;
            if encoded.len() > MAX_NOTIFICATION_JSON_BYTES {
                return Err(PluginValidationError::new(
                    "open",
                    format!("must not exceed {MAX_NOTIFICATION_JSON_BYTES} UTF-8 bytes"),
                ));
            }
        }
        if let Some(data) = &self.data {
            let encoded = serde_json::to_vec(data)
                .map_err(|err| PluginValidationError::new("data", err.to_string()))?;
            if encoded.len() > MAX_NOTIFICATION_JSON_BYTES {
                return Err(PluginValidationError::new(
                    "data",
                    format!("must not exceed {MAX_NOTIFICATION_JSON_BYTES} UTF-8 bytes"),
                ));
            }
        }
        Ok(())
    }
}

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`PluginsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "plugin.catalog.get.request",
    "plugin.list.request",
    "plugin.logs.get.request",
    "plugin.directory.install.request",
    "plugin.directory.inspect.request",
    "plugin.source.install.request",
    "plugin.source.status.request",
    "plugin.registry.list.request",
    "plugin.registry.get.request",
    "plugin.source.update.request",
    "plugin.source.update.preview.request",
    "plugin.source.update.apply.request",
    "plugin.reload.request",
    "plugin.enable.request",
    "plugin.disable.request",
    "plugin.set_required.request",
    "plugin.remove.request",
    "plugin.rpc.invoke.request",
    "plugin.rpc.subscribe.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`PluginsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "plugin.catalog.get.response",
    "plugin.list.response",
    "plugin.logs.get.response",
    "plugin.directory.install.response",
    "plugin.directory.inspect.response",
    "plugin.source.install.response",
    "plugin.source.status.response",
    "plugin.registry.list.response",
    "plugin.registry.get.response",
    "plugin.source.update.response",
    "plugin.source.update.preview.response",
    "plugin.source.update.apply.response",
    "plugin.reload.response",
    "plugin.enable.response",
    "plugin.disable.response",
    "plugin.set_required.response",
    "plugin.remove.response",
    "plugin.rpc.invoke.response",
    "plugin.rpc.subscribe.response",
    "plugin.rpc.event",
    "plugin.rpc.closed",
    "plugin.notification",
];

/// Simple request carrying only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSimpleRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request carrying `requestId` and `pluginId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginIdRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
}

/// Request payload for `plugin.catalog.get.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogGetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional client-cached bundle hash entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_client_bundles: Option<Value>,
}

/// Request payload for `plugin.directory.install.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInstallRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Local directory path to install from.
    pub path: String,
    /// Optional explicit plugin identifier override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// Request payload for `plugin.directory.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInspectRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Local directory path to inspect.
    pub path: String,
}

/// Request payload for `plugin.source.install.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceInstallRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Plugin source specifier (git URL, npm package, etc.).
    pub source: String,
    /// Optional explicit plugin identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional source git ref or tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    /// Optional legacy plugin subdirectory path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_path: Option<String>,
}

/// Request payload for `plugin.source.status.request` / `plugin.source.update.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginOptionalIdRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional plugin identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
}

/// Request payload for `plugin.registry.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryGetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target registry identifier.
    pub id: String,
}

/// Request payload for `plugin.source.update.preview.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdatePreviewRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional plugin identifier filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// Optional update selection target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
}

/// Request payload for `plugin.source.update.apply.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateApplyRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Approved update proposals to apply.
    pub proposals: Vec<Value>,
}

/// Request payload for `plugin.set_required.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetRequiredRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether the plugin is required.
    pub required: bool,
}

/// Request payload for `plugin.rpc.invoke.request` and `plugin.rpc.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// RPC method name exposed by the plugin.
    pub method: String,
    /// Optional JSON input payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

/// Inbound Session RPC variants for the `Plugins` domain (`19` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum PluginsInbound {
    /// `plugin.catalog.get.request`
    #[serde(rename = "plugin.catalog.get.request")]
    CatalogGetRequest(PluginCatalogGetRequest),
    /// `plugin.list.request`
    #[serde(rename = "plugin.list.request")]
    ListRequest(PluginSimpleRequest),
    /// `plugin.logs.get.request`
    #[serde(rename = "plugin.logs.get.request")]
    LogsGetRequest(PluginIdRequest),
    /// `plugin.directory.install.request`
    #[serde(rename = "plugin.directory.install.request")]
    DirectoryInstallRequest(PluginDirectoryInstallRequest),
    /// `plugin.directory.inspect.request`
    #[serde(rename = "plugin.directory.inspect.request")]
    DirectoryInspectRequest(PluginDirectoryInspectRequest),
    /// `plugin.source.install.request`
    #[serde(rename = "plugin.source.install.request")]
    SourceInstallRequest(PluginSourceInstallRequest),
    /// `plugin.source.status.request`
    #[serde(rename = "plugin.source.status.request")]
    SourceStatusRequest(PluginOptionalIdRequest),
    /// `plugin.registry.list.request`
    #[serde(rename = "plugin.registry.list.request")]
    RegistryListRequest(PluginSimpleRequest),
    /// `plugin.registry.get.request`
    #[serde(rename = "plugin.registry.get.request")]
    RegistryGetRequest(PluginRegistryGetRequest),
    /// `plugin.source.update.request`
    #[serde(rename = "plugin.source.update.request")]
    SourceUpdateRequest(PluginOptionalIdRequest),
    /// `plugin.source.update.preview.request`
    #[serde(rename = "plugin.source.update.preview.request")]
    SourceUpdatePreviewRequest(PluginSourceUpdatePreviewRequest),
    /// `plugin.source.update.apply.request`
    #[serde(rename = "plugin.source.update.apply.request")]
    SourceUpdateApplyRequest(PluginSourceUpdateApplyRequest),
    /// `plugin.reload.request`
    #[serde(rename = "plugin.reload.request")]
    ReloadRequest(PluginIdRequest),
    /// `plugin.enable.request`
    #[serde(rename = "plugin.enable.request")]
    EnableRequest(PluginIdRequest),
    /// `plugin.disable.request`
    #[serde(rename = "plugin.disable.request")]
    DisableRequest(PluginIdRequest),
    /// `plugin.set_required.request`
    #[serde(rename = "plugin.set_required.request")]
    SetRequiredRequest(PluginSetRequiredRequest),
    /// `plugin.remove.request`
    #[serde(rename = "plugin.remove.request")]
    RemoveRequest(PluginIdRequest),
    /// `plugin.rpc.invoke.request`
    #[serde(rename = "plugin.rpc.invoke.request")]
    RpcInvokeRequest(PluginRpcRequest),
    /// `plugin.rpc.subscribe.request`
    #[serde(rename = "plugin.rpc.subscribe.request")]
    RpcSubscribeRequest(PluginRpcRequest),
}

impl PluginsInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::CatalogGetRequest(_) => "plugin.catalog.get.request",
            Self::ListRequest(_) => "plugin.list.request",
            Self::LogsGetRequest(_) => "plugin.logs.get.request",
            Self::DirectoryInstallRequest(_) => "plugin.directory.install.request",
            Self::DirectoryInspectRequest(_) => "plugin.directory.inspect.request",
            Self::SourceInstallRequest(_) => "plugin.source.install.request",
            Self::SourceStatusRequest(_) => "plugin.source.status.request",
            Self::RegistryListRequest(_) => "plugin.registry.list.request",
            Self::RegistryGetRequest(_) => "plugin.registry.get.request",
            Self::SourceUpdateRequest(_) => "plugin.source.update.request",
            Self::SourceUpdatePreviewRequest(_) => "plugin.source.update.preview.request",
            Self::SourceUpdateApplyRequest(_) => "plugin.source.update.apply.request",
            Self::ReloadRequest(_) => "plugin.reload.request",
            Self::EnableRequest(_) => "plugin.enable.request",
            Self::DisableRequest(_) => "plugin.disable.request",
            Self::SetRequiredRequest(_) => "plugin.set_required.request",
            Self::RemoveRequest(_) => "plugin.remove.request",
            Self::RpcInvokeRequest(_) => "plugin.rpc.invoke.request",
            Self::RpcSubscribeRequest(_) => "plugin.rpc.subscribe.request",
        }
    }
}

/// Outbound Session RPC variants for the `Plugins` domain (`22` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum PluginsOutbound {
    /// `plugin.catalog.get.response`
    #[serde(rename = "plugin.catalog.get.response")]
    CatalogGetResponse {
        /// Response payload.
        payload: PluginCatalogGetResponsePayload,
    },
    /// `plugin.list.response`
    #[serde(rename = "plugin.list.response")]
    ListResponse {
        /// Response payload.
        payload: PluginListResponsePayload,
    },
    /// `plugin.logs.get.response`
    #[serde(rename = "plugin.logs.get.response")]
    LogsGetResponse {
        /// Response payload.
        payload: PluginLogsGetResponsePayload,
    },
    /// `plugin.directory.install.response`
    #[serde(rename = "plugin.directory.install.response")]
    DirectoryInstallResponse {
        /// Response payload.
        payload: PluginDirectoryInstallResponsePayload,
    },
    /// `plugin.directory.inspect.response`
    #[serde(rename = "plugin.directory.inspect.response")]
    DirectoryInspectResponse {
        /// Response payload.
        payload: PluginDirectoryInspectResponsePayload,
    },
    /// `plugin.source.install.response`
    #[serde(rename = "plugin.source.install.response")]
    SourceInstallResponse {
        /// Response payload.
        payload: PluginSourceInstallResponsePayload,
    },
    /// `plugin.source.status.response`
    #[serde(rename = "plugin.source.status.response")]
    SourceStatusResponse {
        /// Response payload.
        payload: PluginSourceStatusResponsePayload,
    },
    /// `plugin.registry.list.response`
    #[serde(rename = "plugin.registry.list.response")]
    RegistryListResponse {
        /// Response payload.
        payload: PluginRegistryListResponsePayload,
    },
    /// `plugin.registry.get.response`
    #[serde(rename = "plugin.registry.get.response")]
    RegistryGetResponse {
        /// Response payload.
        payload: PluginRegistryGetResponsePayload,
    },
    /// `plugin.source.update.response`
    #[serde(rename = "plugin.source.update.response")]
    SourceUpdateResponse {
        /// Response payload.
        payload: PluginSourceUpdateResponsePayload,
    },
    /// `plugin.source.update.preview.response`
    #[serde(rename = "plugin.source.update.preview.response")]
    SourceUpdatePreviewResponse {
        /// Response payload.
        payload: PluginSourceUpdatePreviewResponsePayload,
    },
    /// `plugin.source.update.apply.response`
    #[serde(rename = "plugin.source.update.apply.response")]
    SourceUpdateApplyResponse {
        /// Response payload.
        payload: PluginSourceUpdateApplyResponsePayload,
    },
    /// `plugin.reload.response`
    #[serde(rename = "plugin.reload.response")]
    ReloadResponse {
        /// Response payload.
        payload: PluginReloadResponsePayload,
    },
    /// `plugin.enable.response`
    #[serde(rename = "plugin.enable.response")]
    EnableResponse {
        /// Response payload.
        payload: PluginEnableResponsePayload,
    },
    /// `plugin.disable.response`
    #[serde(rename = "plugin.disable.response")]
    DisableResponse {
        /// Response payload.
        payload: PluginDisableResponsePayload,
    },
    /// `plugin.set_required.response`
    #[serde(rename = "plugin.set_required.response")]
    SetRequiredResponse {
        /// Response payload.
        payload: PluginSetRequiredResponsePayload,
    },
    /// `plugin.remove.response`
    #[serde(rename = "plugin.remove.response")]
    RemoveResponse {
        /// Response payload.
        payload: PluginRemoveResponsePayload,
    },
    /// `plugin.rpc.invoke.response`
    #[serde(rename = "plugin.rpc.invoke.response")]
    RpcInvokeResponse {
        /// Response payload.
        payload: PluginRpcInvokeResponsePayload,
    },
    /// `plugin.rpc.subscribe.response`
    #[serde(rename = "plugin.rpc.subscribe.response")]
    RpcSubscribeResponse {
        /// Response payload.
        payload: PluginRpcSubscribeResponsePayload,
    },
    /// `plugin.rpc.event`
    #[serde(rename = "plugin.rpc.event")]
    RpcEvent {
        /// Event payload.
        payload: PluginRpcEventPayload,
    },
    /// `plugin.rpc.closed`
    #[serde(rename = "plugin.rpc.closed")]
    RpcClosed {
        /// Close payload.
        payload: PluginRpcClosedPayload,
    },
    /// `plugin.notification`
    #[serde(rename = "plugin.notification")]
    Notification {
        /// Notification payload.
        payload: PluginNotificationPayload,
    },
}

impl PluginsOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::CatalogGetResponse { .. } => "plugin.catalog.get.response",
            Self::ListResponse { .. } => "plugin.list.response",
            Self::LogsGetResponse { .. } => "plugin.logs.get.response",
            Self::DirectoryInstallResponse { .. } => "plugin.directory.install.response",
            Self::DirectoryInspectResponse { .. } => "plugin.directory.inspect.response",
            Self::SourceInstallResponse { .. } => "plugin.source.install.response",
            Self::SourceStatusResponse { .. } => "plugin.source.status.response",
            Self::RegistryListResponse { .. } => "plugin.registry.list.response",
            Self::RegistryGetResponse { .. } => "plugin.registry.get.response",
            Self::SourceUpdateResponse { .. } => "plugin.source.update.response",
            Self::SourceUpdatePreviewResponse { .. } => "plugin.source.update.preview.response",
            Self::SourceUpdateApplyResponse { .. } => "plugin.source.update.apply.response",
            Self::ReloadResponse { .. } => "plugin.reload.response",
            Self::EnableResponse { .. } => "plugin.enable.response",
            Self::DisableResponse { .. } => "plugin.disable.response",
            Self::SetRequiredResponse { .. } => "plugin.set_required.response",
            Self::RemoveResponse { .. } => "plugin.remove.response",
            Self::RpcInvokeResponse { .. } => "plugin.rpc.invoke.response",
            Self::RpcSubscribeResponse { .. } => "plugin.rpc.subscribe.response",
            Self::RpcEvent { .. } => "plugin.rpc.event",
            Self::RpcClosed { .. } => "plugin.rpc.closed",
            Self::Notification { .. } => "plugin.notification",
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
) -> Result<Option<PluginsInbound>, WireDecodeError> {
    let msg = match tag {
        "plugin.catalog.get.request" => PluginsInbound::CatalogGetRequest(parse(raw_json)?),
        "plugin.list.request" => PluginsInbound::ListRequest(parse(raw_json)?),
        "plugin.logs.get.request" => PluginsInbound::LogsGetRequest(parse(raw_json)?),
        "plugin.directory.install.request" => {
            PluginsInbound::DirectoryInstallRequest(parse(raw_json)?)
        }
        "plugin.directory.inspect.request" => {
            PluginsInbound::DirectoryInspectRequest(parse(raw_json)?)
        }
        "plugin.source.install.request" => PluginsInbound::SourceInstallRequest(parse(raw_json)?),
        "plugin.source.status.request" => PluginsInbound::SourceStatusRequest(parse(raw_json)?),
        "plugin.registry.list.request" => PluginsInbound::RegistryListRequest(parse(raw_json)?),
        "plugin.registry.get.request" => PluginsInbound::RegistryGetRequest(parse(raw_json)?),
        "plugin.source.update.request" => PluginsInbound::SourceUpdateRequest(parse(raw_json)?),
        "plugin.source.update.preview.request" => {
            PluginsInbound::SourceUpdatePreviewRequest(parse(raw_json)?)
        }
        "plugin.source.update.apply.request" => {
            PluginsInbound::SourceUpdateApplyRequest(parse(raw_json)?)
        }
        "plugin.reload.request" => PluginsInbound::ReloadRequest(parse(raw_json)?),
        "plugin.enable.request" => PluginsInbound::EnableRequest(parse(raw_json)?),
        "plugin.disable.request" => PluginsInbound::DisableRequest(parse(raw_json)?),
        "plugin.set_required.request" => PluginsInbound::SetRequiredRequest(parse(raw_json)?),
        "plugin.remove.request" => PluginsInbound::RemoveRequest(parse(raw_json)?),
        "plugin.rpc.invoke.request" => PluginsInbound::RpcInvokeRequest(parse(raw_json)?),
        "plugin.rpc.subscribe.request" => PluginsInbound::RpcSubscribeRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<PluginsOutbound>, WireDecodeError> {
    let msg = match tag {
        "plugin.catalog.get.response" => PluginsOutbound::CatalogGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.list.response" => PluginsOutbound::ListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.logs.get.response" => PluginsOutbound::LogsGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.directory.install.response" => PluginsOutbound::DirectoryInstallResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.directory.inspect.response" => PluginsOutbound::DirectoryInspectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.source.install.response" => PluginsOutbound::SourceInstallResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.source.status.response" => PluginsOutbound::SourceStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.registry.list.response" => PluginsOutbound::RegistryListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.registry.get.response" => PluginsOutbound::RegistryGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.source.update.response" => PluginsOutbound::SourceUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.source.update.preview.response" => PluginsOutbound::SourceUpdatePreviewResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.source.update.apply.response" => PluginsOutbound::SourceUpdateApplyResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.reload.response" => PluginsOutbound::ReloadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.enable.response" => PluginsOutbound::EnableResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.disable.response" => PluginsOutbound::DisableResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.set_required.response" => PluginsOutbound::SetRequiredResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.remove.response" => PluginsOutbound::RemoveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.rpc.invoke.response" => PluginsOutbound::RpcInvokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.rpc.subscribe.response" => PluginsOutbound::RpcSubscribeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.rpc.event" => PluginsOutbound::RpcEvent {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.rpc.closed" => PluginsOutbound::RpcClosed {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "plugin.notification" => PluginsOutbound::Notification {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

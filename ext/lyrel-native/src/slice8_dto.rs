//! Typed DTOs, request builders, and pure JSON parsers for Slice 8:
//! `Plugins` (`19` inbound / `22` outbound), `Authentication` (`7` inbound / `9` outbound),
//! `(pluginId, sha256)` client bundle cache entries, cached SVG icon validation results,
//! and top-level-only plugin binary wire helpers (`0x20`–`0x22`).
//!
//! All DTOs and parsers are `wasm32`-clean, reuse `lyrel_protocol` wire types directly,
//! and never log credentials or raw binary payloads.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use lyrel_protocol::binary::plugin::{PluginValue, assert_plugin_wire_value};
use lyrel_protocol::session::authentication::{
    AuthenticationAttempt, AuthenticationAttemptState, AuthenticationAttemptUpdatePayload,
    AuthenticationCancelResponsePayload, AuthenticationDisconnectResponsePayload,
    AuthenticationInputResponsePayload, AuthenticationListSourcesResponsePayload,
    AuthenticationMethod, AuthenticationMethodKind, AuthenticationObserveAttemptResponsePayload,
    AuthenticationPrompt, AuthenticationPromptKind, AuthenticationRevokeResponsePayload,
    AuthenticationSource, AuthenticationSourceStatus, AuthenticationSourcesUpdatePayload,
    AuthenticationStartResponsePayload, AuthenticationWireError,
};
use lyrel_protocol::session::plugins::{
    PluginCatalogEntry, PluginCatalogGetResponsePayload, PluginClientBundleRef,
    PluginDirectoryInspectResponsePayload, PluginDirectoryInspection,
    PluginDirectoryInstallResponsePayload, PluginDisableResponsePayload,
    PluginEnableResponsePayload, PluginLifecycleState, PluginListResponsePayload, PluginLogEntry,
    PluginLogLevel, PluginLogsGetResponsePayload, PluginNotificationLevel,
    PluginNotificationPayload, PluginRegistryDetail, PluginRegistryGetResponsePayload,
    PluginRegistryItem, PluginRegistryListResponsePayload, PluginRegistrySummary,
    PluginReloadResponsePayload, PluginRemoveResponsePayload, PluginRpcClosedPayload,
    PluginRpcEventPayload, PluginRpcInvokeResponsePayload, PluginRpcSubscribeResponsePayload,
    PluginSetRequiredResponsePayload, PluginSourceInstallResponsePayload, PluginSourceKind,
    PluginSourceStatus, PluginSourceStatusResponsePayload, PluginSourceUpdateApplyResponsePayload,
    PluginSourceUpdatePreviewResponsePayload, PluginSourceUpdateResponsePayload, PluginSummary,
    PluginUpdateOutcome, PluginUpdateProposal, PluginWireError,
};
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Stable security error code returned when a cached or fetched client bundle fails SHA-256 check.
pub const CODE_BUNDLE_SHA256_MISMATCH: &str = "bundle_sha256_mismatch";

/// Stable validation error code returned when nested binary bytes violate the `0x20`–`0x22` wire rule.
pub const CODE_PLUGIN_NESTED_BYTES: &str = "plugin_nested_bytes_forbidden";

/// Exact `Plugins` event tags forwarded from daemon session notifications.
pub const PLUGIN_EVENT_TAGS: &[&str] = &[
    "plugin.rpc.event",
    "plugin.rpc.closed",
    "plugin.notification",
];

/// Exact `Authentication` event tags forwarded from daemon session notifications.
pub const AUTH_EVENT_TAGS: &[&str] = &[
    "authentication.sources.update",
    "authentication.attempt.update",
];

// -----------------------------------------------------------------------------
// Shared Plugin & Cache / SVG DTOs
// -----------------------------------------------------------------------------

/// Recoverable structured error returned inside `Plugins` wire responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginWireErrorDto {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Optional hint indicating whether retrying may succeed.
    pub retryable: Option<bool>,
}

/// Reference to a plugin's client extension bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginClientBundleRefDto {
    /// Relative bundle entry path.
    pub entry: String,
    /// Optional SHA-256 hex digest for `(pluginId, sha256)` client caching.
    pub sha256: Option<String>,
    /// Optional client extension API version requirement.
    pub api_version: Option<String>,
    /// Whether the bundle carries a valid signature for `nsh/extensions`.
    pub signed: Option<bool>,
    /// Whether the client already holds a matching cached copy.
    pub cached: Option<bool>,
}

/// Entry stored in the persistent `(pluginId, sha256)` client extension bundle cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginBundleCacheEntryDto {
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Verified lowercase 64-char SHA-256 hex digest.
    pub sha256: String,
    /// Stored bundle byte length.
    pub byte_len: u64,
    /// Optional client extension API version recorded alongside the bundle.
    pub api_version: Option<String>,
    /// Last-updated Unix epoch timestamp in milliseconds.
    pub updated_at_ms: u64,
}

/// Structured outcome of SHA-256 cached SVG validation and sanitization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSvgValidationResultDto {
    /// Whether the raw SVG passed all security rules without needing fallback.
    pub valid: bool,
    /// Safe sanitized inline SVG markup (or generic placeholder when `usedFallback` is `true`).
    pub sanitized_svg: String,
    /// Lowercase 64-char SHA-256 hex digest of the raw input string.
    pub sha256: String,
    /// Rejection reason when `valid` is `false`.
    pub reason: Option<String>,
    /// Whether the generic safe placeholder icon was returned instead of the input SVG.
    pub used_fallback: bool,
}

/// Summary descriptor for an installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSummaryDto {
    /// Unique plugin identifier.
    pub id: String,
    /// Installed plugin semantic version.
    pub version: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional short description.
    pub description: Option<String>,
    /// Whether the plugin is enabled.
    pub enabled: bool,
    /// Whether failure or unexpected exit triggers daemon fail-closed shutdown.
    pub required: bool,
    /// Current lifecycle state (`"disabled"`, `"starting"`, `"running"`, `"stopping"`, `"failed"`, `"incompatible"`).
    pub state: String,
    /// Optional installation source kind (`"builtin"`, `"directory"`, `"git"`, `"registry"`).
    pub source_kind: Option<String>,
    /// Optional source locator string.
    pub source: Option<String>,
    /// Optional persistent data directory (`<LYREL_HOME>/plugin-data/<pluginId>`).
    pub data_dir: Option<String>,
    /// Optional last error summary.
    pub error: Option<String>,
    /// Optional client extension bundle metadata.
    pub client_bundle: Option<PluginClientBundleRefDto>,
}

/// Catalog entry exposed to clients for UI discovery and bundle synchronization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogEntryDto {
    /// Unique plugin identifier.
    pub id: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional plugin version.
    pub version: Option<String>,
    /// Optional short description.
    pub description: Option<String>,
    /// Whether the plugin is currently enabled.
    pub enabled: bool,
    /// Whether the plugin is marked required.
    pub required: bool,
    /// Current lifecycle state.
    pub state: String,
    /// Optional icon reference (must pass `PluginSvgCache` before rendering).
    pub icon: Option<String>,
    /// Optional client extension bundle descriptor.
    pub client_bundle: Option<PluginClientBundleRefDto>,
    /// Optional serialized JSON settings schema for unsigned/remote UIs.
    pub settings_schema_json: Option<String>,
    /// Optional serialized JSON actions schema for unsigned/remote UIs.
    pub actions_schema_json: Option<String>,
    /// Optional serialized JSON zero-`eval` declarative client contributions resolved by the daemon.
    pub client_contributions_json: Option<String>,
}

/// One redacted structured log entry in a plugin's bounded ring buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogEntryDto {
    /// RFC-3339 timestamp string.
    pub timestamp: String,
    /// Log severity level (`"trace"`, `"debug"`, `"info"`, `"warn"`, `"error"`).
    pub level: String,
    /// Redacted log message.
    pub message: String,
    /// Optional serialized JSON of redacted structured metadata fields.
    pub fields_json: Option<String>,
}

/// Inspection result returned by `plugin.directory.inspect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInspectionDto {
    /// Inspected local directory path.
    pub path: String,
    /// Declared plugin identifier.
    pub id: String,
    /// Declared semantic version.
    pub version: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional short description.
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
    pub overview_markdown: Option<String>,
    /// Optional minimum permission hints.
    pub permissions: Option<Vec<String>>,
    /// Non-fatal static validation warnings.
    pub warnings: Vec<String>,
}

/// Managed source status entry returned by `plugin.source.status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceStatusDto {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Managed source kind (`"builtin"`, `"directory"`, `"git"`, `"registry"`).
    pub source_kind: String,
    /// Source locator string.
    pub source: String,
    /// Currently installed git ref or tag, if any.
    pub current_ref: Option<String>,
    /// Latest available git ref or tag, if any.
    pub latest_ref: Option<String>,
    /// Currently installed version, if any.
    pub current_version: Option<String>,
    /// Latest available version, if any.
    pub latest_version: Option<String>,
    /// Whether an update is available.
    pub update_available: bool,
    /// Optional source check error detail.
    pub error: Option<String>,
}

/// Summary of one configured Open Registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistrySummaryDto {
    /// Registry identifier.
    pub id: String,
    /// Registry base URL.
    pub url: String,
    /// Optional display label.
    pub label: Option<String>,
    /// Whether origin-scoped authentication headers are configured.
    pub authenticated: bool,
    /// Optional reachability probe outcome.
    pub reachable: Option<bool>,
    /// Optional reachability error detail.
    pub error: Option<String>,
}

/// One plugin entry exposed by an Open Registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryItemDto {
    /// Plugin identifier.
    pub id: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Latest published version.
    pub version: String,
    /// Optional short description.
    pub description: Option<String>,
    /// Optional sanitized overview Markdown.
    pub overview_markdown: Option<String>,
    /// Optional install source specifier.
    pub source: Option<String>,
    /// Optional icon reference.
    pub icon: Option<String>,
    /// Optional registry scorecard value.
    pub score: Option<f64>,
}

/// Detailed view of a single Open Registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryDetailDto {
    /// Registry identifier.
    pub id: String,
    /// Registry base URL.
    pub url: String,
    /// Optional display label.
    pub label: Option<String>,
    /// Plugins published by this registry.
    pub plugins: Vec<PluginRegistryItemDto>,
}

/// Preview proposal generated before applying a managed source update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateProposalDto {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Managed source specifier.
    pub source: String,
    /// Current installed version.
    pub current_version: Option<String>,
    /// Target version after applying the update.
    pub target_version: Option<String>,
    /// Current git ref or commit.
    pub current_ref: Option<String>,
    /// Target git ref or commit.
    pub target_ref: Option<String>,
    /// Optional human-readable change summary.
    pub summary: Option<String>,
    /// Whether the client extension bundle changed.
    pub client_bundle_changed: Option<bool>,
}

/// Outcome of applying a managed source update to one plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateOutcomeDto {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether the plugin was updated.
    pub updated: bool,
    /// Previous version prior to update.
    pub previous_version: Option<String>,
    /// New active version after update.
    pub new_version: Option<String>,
    /// Optional error when the update failed (previous instance retained).
    pub error: Option<PluginWireErrorDto>,
}

// -----------------------------------------------------------------------------
// Plugins RPC Input & Result DTOs
// -----------------------------------------------------------------------------

/// Input for `HostApi.installPluginDirectory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInstallInputDto {
    /// Local directory path containing `lyrel-plugin.json`.
    pub path: String,
    /// Optional explicit plugin identifier override.
    pub id: Option<String>,
}

/// Input for `HostApi.installPluginSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceInstallInputDto {
    /// Plugin source specifier (git URL with optional `:subdir`, or registry source).
    pub source: String,
    /// Optional explicit plugin identifier.
    pub id: Option<String>,
    /// Optional source git ref, branch, tag, or commit.
    pub git_ref: Option<String>,
    /// Optional plugin subdirectory path inside the repository.
    pub plugin_path: Option<String>,
}

/// Input for `HostApi.previewPluginSourceUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdatePreviewInputDto {
    /// Optional plugin identifier filter.
    pub plugin_id: Option<String>,
    /// Optional serialized JSON update target selection.
    pub target_json: Option<String>,
}

/// Input for `HostApi.applyPluginSourceUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateApplyInputDto {
    /// Approved update proposals returned by `previewPluginSourceUpdate`.
    pub proposals: Vec<PluginUpdateProposalDto>,
}

/// Input for `HostApi.invokePluginRpc` and `HostApi.subscribePluginRpc`.
///
/// Provide at most one of `inputJson` or `binaryBase64` (raw top-level bytes only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcInvokeInputDto {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// RPC method name exposed by the plugin.
    pub method: String,
    /// Optional serialized JSON input payload (must not embed binary payloads).
    pub input_json: Option<String>,
    /// Optional base64-encoded top-level binary input payload (sent as `0x22 Input`).
    pub binary_base64: Option<String>,
    /// Optional RPC timeout override in milliseconds.
    pub timeout_ms: Option<u64>,
}

/// Result for `plugin.catalog.get.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogGetResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Available plugin catalog entries.
    pub plugins: Vec<PluginCatalogEntryDto>,
    /// Optional client-cached bundle acknowledgements returned by the host.
    pub cached_bundles: Option<Vec<PluginClientBundleRefDto>>,
    /// Optional error string.
    pub error: Option<String>,
}

/// Result for `plugin.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginListResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Installed plugins.
    pub plugins: Vec<PluginSummaryDto>,
    /// Optional snapshot of host `pluginsEnabled` trust gate.
    pub plugins_enabled: Option<bool>,
    /// Optional error string.
    pub error: Option<String>,
}

/// Result for `plugin.logs.get.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogsGetResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Bounded redacted tail log entries.
    pub entries: Vec<PluginLogEntryDto>,
    /// Whether older entries were dropped by the ring buffer.
    pub truncated: Option<bool>,
    /// Optional error string.
    pub error: Option<String>,
}

/// Result for directory install, source install, reload, enable, and disable RPCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier, if known.
    pub plugin_id: Option<String>,
    /// Whether the operation succeeded.
    pub ok: bool,
    /// Updated (or preserved previous) plugin summary.
    pub plugin: Option<PluginSummaryDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.directory.inspect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginDirectoryInspectResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Inspection summary when successful.
    pub inspection: Option<PluginDirectoryInspectionDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.source.status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceStatusResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Status entries for matching managed sources.
    pub sources: Vec<PluginSourceStatusDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.registry.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryListResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Configured Open Registries.
    pub registries: Vec<PluginRegistrySummaryDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.registry.get.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryGetResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Detailed registry listing when found.
    pub registry: Option<PluginRegistryDetailDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.source.update.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Per-plugin update outcomes.
    pub updated: Vec<PluginUpdateOutcomeDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.source.update.preview.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdatePreviewResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Reviewable update proposals awaiting explicit confirmation.
    pub proposals: Vec<PluginUpdateProposalDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.source.update.apply.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSourceUpdateApplyResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Per-plugin apply outcomes.
    pub applied: Vec<PluginUpdateOutcomeDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.set_required.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginSetRequiredResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Resulting `required` flag.
    pub required: bool,
    /// Whether the update succeeded.
    pub ok: bool,
    /// Updated plugin summary.
    pub plugin: Option<PluginSummaryDto>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.remove.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRemoveResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Whether removal succeeded.
    pub removed: bool,
    /// Whether `<LYREL_HOME>/plugin-data/<pluginId>` was retained (always `true`).
    pub data_retained: Option<bool>,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.rpc.invoke.response` or a zero-copy `0x21 Output` binary reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcInvokeResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Responding plugin identifier, if present.
    pub plugin_id: Option<String>,
    /// Serialized JSON result when `isBinary` is `false`.
    pub result_json: Option<String>,
    /// Base64-encoded top-level binary result when `isBinary` is `true` (from `0x21 Output`).
    pub binary_base64: Option<String>,
    /// Whether the result arrived as a raw `0x21 Output` binary frame.
    pub is_binary: bool,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

/// Result for `plugin.rpc.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcSubscribeResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Assigned subscription identifier when accepted.
    pub subscription_id: Option<String>,
    /// Whether the subscription was accepted.
    pub ok: bool,
    /// Optional structured error.
    pub error: Option<PluginWireErrorDto>,
}

// -----------------------------------------------------------------------------
// Plugins Event DTOs
// -----------------------------------------------------------------------------

/// Event forwarded from `plugin.rpc.event` or a `0x20 Event` binary frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcEventDto {
    /// Owning host identifier.
    pub host_id: String,
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// Serialized JSON payload when `isBinary` is `false`.
    pub data_json: Option<String>,
    /// Base64-encoded top-level binary payload when `isBinary` is `true` (from `0x20 Event`).
    pub binary_base64: Option<String>,
    /// Whether this event originated from a raw `0x20 Event` binary frame.
    pub is_binary: bool,
    /// Optional monotonic per-subscription sequence number.
    pub seq: Option<u64>,
}

/// Event forwarded from `plugin.rpc.closed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginRpcClosedDto {
    /// Owning host identifier.
    pub host_id: String,
    /// Closed subscription identifier.
    pub subscription_id: String,
    /// Optional machine-readable close reason.
    pub reason: Option<String>,
    /// Optional close error code.
    pub code: Option<String>,
    /// Optional human-readable close detail.
    pub message: Option<String>,
}

/// Notification event forwarded from `plugin.notification`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotificationDto {
    /// Owning host identifier.
    pub host_id: String,
    /// Originating plugin identifier.
    pub plugin_id: String,
    /// Notification title (`<= 160` characters).
    pub title: String,
    /// Optional notification body (`<= 500` characters).
    pub body: Option<String>,
    /// Optional deduplication key (`<= 128` characters).
    pub key: Option<String>,
    /// Optional severity level (`"info"`, `"success"`, `"warning"`, `"error"`).
    pub level: Option<String>,
    /// Optional serialized JSON navigation target (`<= 1024` UTF-8 bytes).
    pub open_json: Option<String>,
    /// Optional serialized JSON auxiliary metadata (`<= 1024` UTF-8 bytes).
    pub data_json: Option<String>,
    /// Optional RFC-3339 emission timestamp.
    pub timestamp: Option<String>,
}

// -----------------------------------------------------------------------------
// Authentication DTOs (`7` inbound / `9` outbound)
// -----------------------------------------------------------------------------

/// Recoverable structured error returned inside `Authentication` wire responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationWireErrorDto {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Optional hint indicating whether retrying may succeed.
    pub retryable: Option<bool>,
}

/// One selectable login method exposed by an authentication source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationMethodDto {
    /// Method identifier unique within its source.
    pub id: String,
    /// Human-readable method label.
    pub label: String,
    /// Method kind (`"oauth"`, `"device_code"`, `"api_key"`, `"interactive"`, `"external"`, `"token"`).
    pub kind: String,
    /// Optional helper description.
    pub description: Option<String>,
    /// Whether this method must be started from a local client.
    pub requires_local_client: Option<bool>,
}

/// Descriptor for an authentication source registered by a plugin or built-in module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationSourceDto {
    /// Unique authentication source identifier.
    pub id: String,
    /// Owning plugin or built-in module identifier.
    pub plugin_id: String,
    /// Human-readable display label.
    pub label: String,
    /// Connection status (`"connected"`, `"disconnected"`, `"needs_attention"`, `"revoked"`, `"unknown"`).
    pub status: String,
    /// Optional source description.
    pub description: Option<String>,
    /// Optional connected account display label.
    pub account_label: Option<String>,
    /// Available interactive sign-in methods.
    pub methods: Vec<AuthenticationMethodDto>,
    /// Optional RFC-3339 last-updated timestamp.
    pub updated_at: Option<String>,
}

/// Prompt details attached to a waiting authentication attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationPromptDto {
    /// Prompt identifier echoed back in `authentication.input.request`.
    pub id: String,
    /// Prompt kind (`"text"`, `"secret"`, `"code"`, `"confirm"`, `"url"`).
    pub kind: String,
    /// Short field or action label.
    pub label: String,
    /// Optional explanatory instruction.
    pub message: Option<String>,
    /// Optional verification or OAuth URL.
    pub url: Option<String>,
    /// Optional user code for device authorization.
    pub user_code: Option<String>,
    /// Optional input placeholder text.
    pub placeholder: Option<String>,
    /// Optional RFC-3339 prompt expiry timestamp.
    pub expires_at: Option<String>,
}

/// Snapshot of an interactive authentication attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationAttemptDto {
    /// Unique attempt identifier.
    pub id: String,
    /// Current state (`"waiting"`, `"pending"`, `"succeeded"`, `"failed"`, `"cancelled"`, `"expired"`).
    pub state: String,
    /// Optional owning authentication source identifier.
    pub source_id: Option<String>,
    /// Optional selected method identifier.
    pub method_id: Option<String>,
    /// Optional active prompt when `state == "waiting"`.
    pub prompt: Option<AuthenticationPromptDto>,
    /// Optional status message.
    pub message: Option<String>,
    /// Optional error message when `state == "failed"`.
    pub error: Option<String>,
    /// Optional RFC-3339 last-updated timestamp.
    pub updated_at: Option<String>,
}

/// Input for `HostApi.startAuthAttempt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationStartInputDto {
    /// Target authentication source identifier.
    pub source_id: String,
    /// Selected authentication method identifier.
    pub method_id: String,
    /// Optional hint indicating a local client connection.
    pub is_local_client: Option<bool>,
}

/// Input for `HostApi.submitAuthInput` (redacts `value` in `Debug`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationInputDto {
    /// Target authentication attempt identifier.
    pub attempt_id: String,
    /// Prompt identifier being answered.
    pub prompt_id: String,
    /// Submitted credential/code/text value (redacted in `Debug` and never logged).
    pub value: String,
}

impl std::fmt::Debug for AuthenticationInputDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthenticationInputDto")
            .field("attempt_id", &self.attempt_id)
            .field("prompt_id", &self.prompt_id)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

/// Result for `authentication.list_sources.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationListSourcesResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Registered authentication sources.
    pub sources: Vec<AuthenticationSourceDto>,
    /// Optional subscription identifier when `subscribe: true`.
    pub subscription_id: Option<String>,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.start.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationStartResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Created attempt snapshot when accepted.
    pub attempt: Option<AuthenticationAttemptDto>,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.observe_attempt.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationObserveAttemptResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Current attempt snapshot if found.
    pub attempt: Option<AuthenticationAttemptDto>,
    /// Optional subscription identifier for `authentication.attempt.update`.
    pub subscription_id: Option<String>,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.input.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationInputResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target attempt identifier.
    pub attempt_id: String,
    /// Whether the input was accepted.
    pub accepted: bool,
    /// Optional updated attempt snapshot.
    pub attempt: Option<AuthenticationAttemptDto>,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.cancel.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationCancelResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target attempt identifier.
    pub attempt_id: String,
    /// Whether cancellation succeeded.
    pub cancelled: bool,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.disconnect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationDisconnectResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target source identifier.
    pub source_id: String,
    /// Whether disconnection succeeded.
    pub disconnected: bool,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Result for `authentication.revoke.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationRevokeResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target source identifier.
    pub source_id: String,
    /// Whether revocation succeeded.
    pub revoked: bool,
    /// Optional structured error.
    pub error: Option<AuthenticationWireErrorDto>,
}

/// Update event forwarded from `authentication.sources.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationSourcesUpdateDto {
    /// Owning host identifier.
    pub host_id: String,
    /// Optional owning subscription identifier.
    pub subscription_id: Option<String>,
    /// Updated authentication source list.
    pub sources: Vec<AuthenticationSourceDto>,
}

/// Update event forwarded from `authentication.attempt.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationAttemptUpdateDto {
    /// Owning host identifier.
    pub host_id: String,
    /// Optional owning subscription identifier.
    pub subscription_id: Option<String>,
    /// Updated attempt snapshot.
    pub attempt: AuthenticationAttemptDto,
}

// -----------------------------------------------------------------------------
// Enum → wire string conversions
// -----------------------------------------------------------------------------

fn lifecycle_state_str(s: PluginLifecycleState) -> String {
    match s {
        PluginLifecycleState::Disabled => "disabled",
        PluginLifecycleState::Starting => "starting",
        PluginLifecycleState::Running => "running",
        PluginLifecycleState::Stopping => "stopping",
        PluginLifecycleState::Failed => "failed",
        PluginLifecycleState::Incompatible => "incompatible",
    }
    .to_owned()
}

fn source_kind_str(k: PluginSourceKind) -> String {
    match k {
        PluginSourceKind::Builtin => "builtin",
        PluginSourceKind::Directory => "directory",
        PluginSourceKind::Git => "git",
        PluginSourceKind::Registry => "registry",
    }
    .to_owned()
}

fn log_level_str(l: PluginLogLevel) -> String {
    match l {
        PluginLogLevel::Trace => "trace",
        PluginLogLevel::Debug => "debug",
        PluginLogLevel::Info => "info",
        PluginLogLevel::Warn => "warn",
        PluginLogLevel::Error => "error",
    }
    .to_owned()
}

fn notification_level_str(l: PluginNotificationLevel) -> String {
    match l {
        PluginNotificationLevel::Info => "info",
        PluginNotificationLevel::Success => "success",
        PluginNotificationLevel::Warning => "warning",
        PluginNotificationLevel::Error => "error",
    }
    .to_owned()
}

fn auth_source_status_str(s: AuthenticationSourceStatus) -> String {
    match s {
        AuthenticationSourceStatus::Connected => "connected",
        AuthenticationSourceStatus::Disconnected => "disconnected",
        AuthenticationSourceStatus::NeedsAttention => "needs_attention",
        AuthenticationSourceStatus::Revoked => "revoked",
        AuthenticationSourceStatus::Unknown => "unknown",
    }
    .to_owned()
}

fn auth_method_kind_str(k: AuthenticationMethodKind) -> String {
    match k {
        AuthenticationMethodKind::Oauth => "oauth",
        AuthenticationMethodKind::DeviceCode => "device_code",
        AuthenticationMethodKind::ApiKey => "api_key",
        AuthenticationMethodKind::Interactive => "interactive",
        AuthenticationMethodKind::External => "external",
        AuthenticationMethodKind::Token => "token",
    }
    .to_owned()
}

fn auth_attempt_state_str(s: AuthenticationAttemptState) -> String {
    match s {
        AuthenticationAttemptState::Waiting => "waiting",
        AuthenticationAttemptState::Pending => "pending",
        AuthenticationAttemptState::Succeeded => "succeeded",
        AuthenticationAttemptState::Failed => "failed",
        AuthenticationAttemptState::Cancelled => "cancelled",
        AuthenticationAttemptState::Expired => "expired",
    }
    .to_owned()
}

fn auth_prompt_kind_str(k: AuthenticationPromptKind) -> String {
    match k {
        AuthenticationPromptKind::Text => "text",
        AuthenticationPromptKind::Secret => "secret",
        AuthenticationPromptKind::Code => "code",
        AuthenticationPromptKind::Confirm => "confirm",
        AuthenticationPromptKind::Url => "url",
    }
    .to_owned()
}

fn opt_value_json(v: Option<Value>) -> Option<String> {
    v.and_then(|val| serde_json::to_string(&val).ok())
}

fn extract_payload<T: serde::de::DeserializeOwned>(resp: &Value, label: &str) -> Result<T, String> {
    let payload = resp.get("payload").unwrap_or(resp);
    serde_json::from_value(payload.clone()).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid {label} payload: {err}"),
            false,
        )
    })
}

fn map_plugin_error(err: PluginWireError) -> PluginWireErrorDto {
    PluginWireErrorDto {
        code: err.code,
        message: err.message,
        retryable: err.retryable,
    }
}

fn map_bundle_ref(b: PluginClientBundleRef) -> PluginClientBundleRefDto {
    PluginClientBundleRefDto {
        entry: b.entry,
        sha256: b.sha256,
        api_version: b.api_version,
        signed: b.signed,
        cached: b.cached,
    }
}

fn map_plugin_summary(p: PluginSummary) -> PluginSummaryDto {
    PluginSummaryDto {
        id: p.id,
        version: p.version,
        name: p.name,
        description: p.description,
        enabled: p.enabled,
        required: p.required,
        state: lifecycle_state_str(p.state),
        source_kind: p.source_kind.map(source_kind_str),
        source: p.source,
        data_dir: p.data_dir,
        error: p.error,
        client_bundle: p.client_bundle.map(map_bundle_ref),
    }
}

fn map_catalog_entry(c: PluginCatalogEntry) -> PluginCatalogEntryDto {
    PluginCatalogEntryDto {
        id: c.id,
        name: c.name,
        version: c.version,
        description: c.description,
        enabled: c.enabled,
        required: c.required,
        state: lifecycle_state_str(c.state),
        icon: c.icon,
        client_bundle: c.client_bundle.map(map_bundle_ref),
        settings_schema_json: opt_value_json(c.settings_schema),
        actions_schema_json: opt_value_json(c.actions_schema),
        client_contributions_json: opt_value_json(c.client_contributions),
    }
}

fn map_log_entry(e: PluginLogEntry) -> PluginLogEntryDto {
    PluginLogEntryDto {
        timestamp: e.timestamp,
        level: log_level_str(e.level),
        message: e.message,
        fields_json: opt_value_json(e.fields),
    }
}

fn map_inspection(i: PluginDirectoryInspection) -> PluginDirectoryInspectionDto {
    PluginDirectoryInspectionDto {
        path: i.path,
        id: i.id,
        version: i.version,
        name: i.name,
        description: i.description,
        lyrel: i.lyrel,
        server: i.server,
        has_client: i.has_client,
        has_build: i.has_build,
        overview_markdown: i.overview_markdown,
        permissions: i.permissions,
        warnings: i.warnings,
    }
}

fn map_source_status(s: PluginSourceStatus) -> PluginSourceStatusDto {
    PluginSourceStatusDto {
        plugin_id: s.plugin_id,
        source_kind: source_kind_str(s.source_kind),
        source: s.source,
        current_ref: s.current_ref,
        latest_ref: s.latest_ref,
        current_version: s.current_version,
        latest_version: s.latest_version,
        update_available: s.update_available,
        error: s.error,
    }
}

fn map_registry_summary(r: PluginRegistrySummary) -> PluginRegistrySummaryDto {
    PluginRegistrySummaryDto {
        id: r.id,
        url: r.url,
        label: r.label,
        authenticated: r.authenticated,
        reachable: r.reachable,
        error: r.error,
    }
}

fn map_registry_item(i: PluginRegistryItem) -> PluginRegistryItemDto {
    PluginRegistryItemDto {
        id: i.id,
        name: i.name,
        version: i.version,
        description: i.description,
        overview_markdown: i.overview_markdown,
        source: i.source,
        icon: i.icon,
        score: i.score,
    }
}

fn map_registry_detail(d: PluginRegistryDetail) -> PluginRegistryDetailDto {
    PluginRegistryDetailDto {
        id: d.id,
        url: d.url,
        label: d.label,
        plugins: d.plugins.into_iter().map(map_registry_item).collect(),
    }
}

fn map_update_proposal(p: PluginUpdateProposal) -> PluginUpdateProposalDto {
    PluginUpdateProposalDto {
        plugin_id: p.plugin_id,
        source: p.source,
        current_version: p.current_version,
        target_version: p.target_version,
        current_ref: p.current_ref,
        target_ref: p.target_ref,
        summary: p.summary,
        client_bundle_changed: p.client_bundle_changed,
    }
}

fn map_update_outcome(o: PluginUpdateOutcome) -> PluginUpdateOutcomeDto {
    PluginUpdateOutcomeDto {
        plugin_id: o.plugin_id,
        updated: o.updated,
        previous_version: o.previous_version,
        new_version: o.new_version,
        error: o.error.map(map_plugin_error),
    }
}

fn map_auth_error(err: AuthenticationWireError) -> AuthenticationWireErrorDto {
    AuthenticationWireErrorDto {
        code: err.code,
        message: err.message,
        retryable: err.retryable,
    }
}

fn map_auth_method(m: AuthenticationMethod) -> AuthenticationMethodDto {
    AuthenticationMethodDto {
        id: m.id,
        label: m.label,
        kind: auth_method_kind_str(m.kind),
        description: m.description,
        requires_local_client: m.requires_local_client,
    }
}

fn map_auth_source(s: AuthenticationSource) -> AuthenticationSourceDto {
    AuthenticationSourceDto {
        id: s.id,
        plugin_id: s.plugin_id,
        label: s.label,
        status: auth_source_status_str(s.status),
        description: s.description,
        account_label: s.account_label,
        methods: s.methods.into_iter().map(map_auth_method).collect(),
        updated_at: s.updated_at,
    }
}

fn map_auth_prompt(p: AuthenticationPrompt) -> AuthenticationPromptDto {
    AuthenticationPromptDto {
        id: p.id,
        kind: auth_prompt_kind_str(p.kind),
        label: p.label,
        message: p.message,
        url: p.url,
        user_code: p.user_code,
        placeholder: p.placeholder,
        expires_at: p.expires_at,
    }
}

fn map_auth_attempt(a: AuthenticationAttempt) -> AuthenticationAttemptDto {
    AuthenticationAttemptDto {
        id: a.id,
        state: auth_attempt_state_str(a.state),
        source_id: a.source_id,
        method_id: a.method_id,
        prompt: a.prompt.map(map_auth_prompt),
        message: a.message,
        error: a.error,
        updated_at: a.updated_at,
    }
}

// -----------------------------------------------------------------------------
// Pure Binary Validation Helper (0x20-0x22 top-level-only rule)
// -----------------------------------------------------------------------------

/// Validates a [`PluginValue`] against Paseo's top-level-only binary rule before sending.
pub fn validate_plugin_wire_value(value: &PluginValue, label: &str) -> Result<(), String> {
    assert_plugin_wire_value(value, label)
        .map_err(|err| coded_error(CODE_PLUGIN_NESTED_BYTES, err.to_string(), false))
}

/// Decodes a base64 top-level binary plugin RPC payload and validates it against
/// [`assert_plugin_wire_value`]. Never logs the raw payload bytes.
pub fn decode_and_validate_plugin_binary(payload_base64: &str) -> Result<Bytes, String> {
    let raw = STANDARD.decode(payload_base64.trim()).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid base64 plugin binary payload: {err}"),
            false,
        )
    })?;
    let bytes = Bytes::from(raw);
    validate_plugin_wire_value(&PluginValue::Bytes(bytes.clone()), "input")?;
    Ok(bytes)
}

/// Parses an optional JSON input string for `plugin.rpc.invoke.request` / `subscribe.request`.
///
/// Rejects inputs specifying both `inputJson` and `binaryBase64`, and verifies no nested
/// `PluginValue::Bytes` can be produced.
pub fn parse_plugin_json_input(input_json: Option<&str>) -> Result<Option<Value>, String> {
    let Some(raw) = input_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(raw).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid plugin RPC inputJson: {err}"),
            false,
        )
    })?;
    Ok(Some(value))
}

/// Builds a `plugin.catalog.get.request` attaching the client's cached `(pluginId, sha256)` list.
pub fn build_plugin_catalog_request(cached_entries: &[PluginBundleCacheEntryDto]) -> Value {
    let mut msg = Map::new();
    msg.insert(
        "type".to_owned(),
        Value::String("plugin.catalog.get.request".to_owned()),
    );
    let cached: Vec<Value> = cached_entries
        .iter()
        .map(|entry| {
            let mut item = json!({
                "pluginId": entry.plugin_id,
                "sha256": entry.sha256,
            });
            if let Some(api_version) = &entry.api_version {
                item["apiVersion"] = Value::String(api_version.clone());
            }
            item
        })
        .collect();
    msg.insert("cachedClientBundles".to_owned(), Value::Array(cached));
    Value::Object(msg)
}

// -----------------------------------------------------------------------------
// Plugins Wire Response & Event Parsers
// -----------------------------------------------------------------------------

/// Parses `plugin.catalog.get.response`.
pub fn parse_plugin_catalog_response(resp: &Value) -> Result<PluginCatalogGetResultDto, String> {
    let p: PluginCatalogGetResponsePayload = extract_payload(resp, "plugin.catalog.get.response")?;
    Ok(PluginCatalogGetResultDto {
        request_id: p.request_id,
        plugins: p.plugins.into_iter().map(map_catalog_entry).collect(),
        cached_bundles: p
            .cached_bundles
            .map(|list| list.into_iter().map(map_bundle_ref).collect()),
        error: p.error,
    })
}

/// Parses `plugin.list.response`.
pub fn parse_plugin_list_response(resp: &Value) -> Result<PluginListResultDto, String> {
    let p: PluginListResponsePayload = extract_payload(resp, "plugin.list.response")?;
    Ok(PluginListResultDto {
        request_id: p.request_id,
        plugins: p.plugins.into_iter().map(map_plugin_summary).collect(),
        plugins_enabled: p.plugins_enabled,
        error: p.error,
    })
}

/// Parses `plugin.logs.get.response`.
pub fn parse_plugin_logs_response(resp: &Value) -> Result<PluginLogsGetResultDto, String> {
    let p: PluginLogsGetResponsePayload = extract_payload(resp, "plugin.logs.get.response")?;
    Ok(PluginLogsGetResultDto {
        request_id: p.request_id,
        plugin_id: p.plugin_id,
        entries: p.entries.into_iter().map(map_log_entry).collect(),
        truncated: p.truncated,
        error: p.error,
    })
}

/// Parses `plugin.directory.inspect.response`.
pub fn parse_plugin_directory_inspect_response(
    resp: &Value,
) -> Result<PluginDirectoryInspectResultDto, String> {
    let p: PluginDirectoryInspectResponsePayload =
        extract_payload(resp, "plugin.directory.inspect.response")?;
    Ok(PluginDirectoryInspectResultDto {
        request_id: p.request_id,
        inspection: p.inspection.map(map_inspection),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.directory.install.response`.
pub fn parse_plugin_directory_install_response(
    resp: &Value,
) -> Result<PluginActionResultDto, String> {
    let p: PluginDirectoryInstallResponsePayload =
        extract_payload(resp, "plugin.directory.install.response")?;
    let plugin = p.plugin.map(map_plugin_summary);
    let ok = plugin.is_some() && p.error.is_none();
    Ok(PluginActionResultDto {
        request_id: p.request_id,
        plugin_id: plugin.as_ref().map(|x| x.id.clone()),
        ok,
        plugin,
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.source.install.response`.
pub fn parse_plugin_source_install_response(resp: &Value) -> Result<PluginActionResultDto, String> {
    let p: PluginSourceInstallResponsePayload =
        extract_payload(resp, "plugin.source.install.response")?;
    let plugin = p.plugin.map(map_plugin_summary);
    let ok = plugin.is_some() && p.error.is_none();
    Ok(PluginActionResultDto {
        request_id: p.request_id,
        plugin_id: plugin.as_ref().map(|x| x.id.clone()),
        ok,
        plugin,
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.source.status.response`.
pub fn parse_plugin_source_status_response(
    resp: &Value,
) -> Result<PluginSourceStatusResultDto, String> {
    let p: PluginSourceStatusResponsePayload =
        extract_payload(resp, "plugin.source.status.response")?;
    Ok(PluginSourceStatusResultDto {
        request_id: p.request_id,
        sources: p.sources.into_iter().map(map_source_status).collect(),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.registry.list.response`.
pub fn parse_plugin_registry_list_response(
    resp: &Value,
) -> Result<PluginRegistryListResultDto, String> {
    let p: PluginRegistryListResponsePayload =
        extract_payload(resp, "plugin.registry.list.response")?;
    Ok(PluginRegistryListResultDto {
        request_id: p.request_id,
        registries: p.registries.into_iter().map(map_registry_summary).collect(),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.registry.get.response`.
pub fn parse_plugin_registry_get_response(
    resp: &Value,
) -> Result<PluginRegistryGetResultDto, String> {
    let p: PluginRegistryGetResponsePayload =
        extract_payload(resp, "plugin.registry.get.response")?;
    Ok(PluginRegistryGetResultDto {
        request_id: p.request_id,
        registry: p.registry.map(map_registry_detail),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.source.update.response`.
pub fn parse_plugin_source_update_response(
    resp: &Value,
) -> Result<PluginSourceUpdateResultDto, String> {
    let p: PluginSourceUpdateResponsePayload =
        extract_payload(resp, "plugin.source.update.response")?;
    Ok(PluginSourceUpdateResultDto {
        request_id: p.request_id,
        updated: p.updated.into_iter().map(map_update_outcome).collect(),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.source.update.preview.response`.
pub fn parse_plugin_source_update_preview_response(
    resp: &Value,
) -> Result<PluginSourceUpdatePreviewResultDto, String> {
    let p: PluginSourceUpdatePreviewResponsePayload =
        extract_payload(resp, "plugin.source.update.preview.response")?;
    Ok(PluginSourceUpdatePreviewResultDto {
        request_id: p.request_id,
        proposals: p.proposals.into_iter().map(map_update_proposal).collect(),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.source.update.apply.response`.
pub fn parse_plugin_source_update_apply_response(
    resp: &Value,
) -> Result<PluginSourceUpdateApplyResultDto, String> {
    let p: PluginSourceUpdateApplyResponsePayload =
        extract_payload(resp, "plugin.source.update.apply.response")?;
    Ok(PluginSourceUpdateApplyResultDto {
        request_id: p.request_id,
        applied: p.applied.into_iter().map(map_update_outcome).collect(),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.reload.response`.
pub fn parse_plugin_reload_response(resp: &Value) -> Result<PluginActionResultDto, String> {
    let p: PluginReloadResponsePayload = extract_payload(resp, "plugin.reload.response")?;
    Ok(PluginActionResultDto {
        request_id: p.request_id,
        plugin_id: Some(p.plugin_id),
        ok: p.ok,
        plugin: p.plugin.map(map_plugin_summary),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.enable.response`.
pub fn parse_plugin_enable_response(resp: &Value) -> Result<PluginActionResultDto, String> {
    let p: PluginEnableResponsePayload = extract_payload(resp, "plugin.enable.response")?;
    Ok(PluginActionResultDto {
        request_id: p.request_id,
        plugin_id: Some(p.plugin_id),
        ok: p.ok,
        plugin: p.plugin.map(map_plugin_summary),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.disable.response`.
pub fn parse_plugin_disable_response(resp: &Value) -> Result<PluginActionResultDto, String> {
    let p: PluginDisableResponsePayload = extract_payload(resp, "plugin.disable.response")?;
    Ok(PluginActionResultDto {
        request_id: p.request_id,
        plugin_id: Some(p.plugin_id),
        ok: p.ok,
        plugin: p.plugin.map(map_plugin_summary),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.set_required.response`.
pub fn parse_plugin_set_required_response(
    resp: &Value,
) -> Result<PluginSetRequiredResultDto, String> {
    let p: PluginSetRequiredResponsePayload =
        extract_payload(resp, "plugin.set_required.response")?;
    Ok(PluginSetRequiredResultDto {
        request_id: p.request_id,
        plugin_id: p.plugin_id,
        required: p.required,
        ok: p.ok,
        plugin: p.plugin.map(map_plugin_summary),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.remove.response`.
pub fn parse_plugin_remove_response(resp: &Value) -> Result<PluginRemoveResultDto, String> {
    let p: PluginRemoveResponsePayload = extract_payload(resp, "plugin.remove.response")?;
    Ok(PluginRemoveResultDto {
        request_id: p.request_id,
        plugin_id: p.plugin_id,
        removed: p.removed,
        data_retained: p.data_retained,
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.rpc.invoke.response`.
pub fn parse_plugin_rpc_invoke_response(resp: &Value) -> Result<PluginRpcInvokeResultDto, String> {
    let p: PluginRpcInvokeResponsePayload = extract_payload(resp, "plugin.rpc.invoke.response")?;
    Ok(PluginRpcInvokeResultDto {
        request_id: p.request_id,
        plugin_id: p.plugin_id,
        result_json: opt_value_json(p.result),
        binary_base64: None,
        is_binary: p.binary.unwrap_or(false),
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.rpc.subscribe.response`.
pub fn parse_plugin_rpc_subscribe_response(
    resp: &Value,
) -> Result<PluginRpcSubscribeResultDto, String> {
    let p: PluginRpcSubscribeResponsePayload =
        extract_payload(resp, "plugin.rpc.subscribe.response")?;
    Ok(PluginRpcSubscribeResultDto {
        request_id: p.request_id,
        subscription_id: p.subscription_id,
        ok: p.ok,
        error: p.error.map(map_plugin_error),
    })
}

/// Parses `plugin.rpc.event`.
pub fn parse_plugin_rpc_event(host_id: &str, msg: &Value) -> Result<PluginRpcEventDto, String> {
    let p: PluginRpcEventPayload = extract_payload(msg, "plugin.rpc.event")?;
    Ok(PluginRpcEventDto {
        host_id: host_id.to_owned(),
        subscription_id: p.subscription_id,
        data_json: opt_value_json(p.data),
        binary_base64: None,
        is_binary: false,
        seq: p.seq,
    })
}

/// Parses `plugin.rpc.closed`.
pub fn parse_plugin_rpc_closed(host_id: &str, msg: &Value) -> Result<PluginRpcClosedDto, String> {
    let p: PluginRpcClosedPayload = extract_payload(msg, "plugin.rpc.closed")?;
    Ok(PluginRpcClosedDto {
        host_id: host_id.to_owned(),
        subscription_id: p.subscription_id,
        reason: p.reason,
        code: p.code,
        message: p.message,
    })
}

/// Parses and validates `plugin.notification`.
pub fn parse_plugin_notification(
    host_id: &str,
    msg: &Value,
) -> Result<PluginNotificationDto, String> {
    let p: PluginNotificationPayload = extract_payload(msg, "plugin.notification")?;
    p.validate()
        .map_err(|err| coded_error(CODE_INVALID_ARGUMENT, err.to_string(), false))?;
    Ok(PluginNotificationDto {
        host_id: host_id.to_owned(),
        plugin_id: p.plugin_id,
        title: p.title,
        body: p.body,
        key: p.key,
        level: p.level.map(notification_level_str),
        open_json: opt_value_json(p.open),
        data_json: opt_value_json(p.data),
        timestamp: p.timestamp,
    })
}

// -----------------------------------------------------------------------------
// Authentication Wire Response & Event Parsers
// -----------------------------------------------------------------------------

/// Parses `authentication.list_sources.response`.
pub fn parse_auth_list_sources_response(
    resp: &Value,
) -> Result<AuthenticationListSourcesResultDto, String> {
    let p: AuthenticationListSourcesResponsePayload =
        extract_payload(resp, "authentication.list_sources.response")?;
    Ok(AuthenticationListSourcesResultDto {
        request_id: p.request_id,
        sources: p.sources.into_iter().map(map_auth_source).collect(),
        subscription_id: p.subscription_id,
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.start.response`.
pub fn parse_auth_start_response(resp: &Value) -> Result<AuthenticationStartResultDto, String> {
    let p: AuthenticationStartResponsePayload =
        extract_payload(resp, "authentication.start.response")?;
    Ok(AuthenticationStartResultDto {
        request_id: p.request_id,
        attempt: p.attempt.map(map_auth_attempt),
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.observe_attempt.response`.
pub fn parse_auth_observe_attempt_response(
    resp: &Value,
) -> Result<AuthenticationObserveAttemptResultDto, String> {
    let p: AuthenticationObserveAttemptResponsePayload =
        extract_payload(resp, "authentication.observe_attempt.response")?;
    Ok(AuthenticationObserveAttemptResultDto {
        request_id: p.request_id,
        attempt: p.attempt.map(map_auth_attempt),
        subscription_id: p.subscription_id,
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.input.response`.
pub fn parse_auth_input_response(resp: &Value) -> Result<AuthenticationInputResultDto, String> {
    let p: AuthenticationInputResponsePayload =
        extract_payload(resp, "authentication.input.response")?;
    Ok(AuthenticationInputResultDto {
        request_id: p.request_id,
        attempt_id: p.attempt_id,
        accepted: p.accepted,
        attempt: p.attempt.map(map_auth_attempt),
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.cancel.response`.
pub fn parse_auth_cancel_response(resp: &Value) -> Result<AuthenticationCancelResultDto, String> {
    let p: AuthenticationCancelResponsePayload =
        extract_payload(resp, "authentication.cancel.response")?;
    Ok(AuthenticationCancelResultDto {
        request_id: p.request_id,
        attempt_id: p.attempt_id,
        cancelled: p.cancelled,
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.disconnect.response`.
pub fn parse_auth_disconnect_response(
    resp: &Value,
) -> Result<AuthenticationDisconnectResultDto, String> {
    let p: AuthenticationDisconnectResponsePayload =
        extract_payload(resp, "authentication.disconnect.response")?;
    Ok(AuthenticationDisconnectResultDto {
        request_id: p.request_id,
        source_id: p.source_id,
        disconnected: p.disconnected,
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.revoke.response`.
pub fn parse_auth_revoke_response(resp: &Value) -> Result<AuthenticationRevokeResultDto, String> {
    let p: AuthenticationRevokeResponsePayload =
        extract_payload(resp, "authentication.revoke.response")?;
    Ok(AuthenticationRevokeResultDto {
        request_id: p.request_id,
        source_id: p.source_id,
        revoked: p.revoked,
        error: p.error.map(map_auth_error),
    })
}

/// Parses `authentication.sources.update`.
pub fn parse_auth_sources_update(
    host_id: &str,
    msg: &Value,
) -> Result<AuthenticationSourcesUpdateDto, String> {
    let p: AuthenticationSourcesUpdatePayload =
        extract_payload(msg, "authentication.sources.update")?;
    Ok(AuthenticationSourcesUpdateDto {
        host_id: host_id.to_owned(),
        subscription_id: p.subscription_id,
        sources: p.sources.into_iter().map(map_auth_source).collect(),
    })
}

/// Parses `authentication.attempt.update`.
pub fn parse_auth_attempt_update(
    host_id: &str,
    msg: &Value,
) -> Result<AuthenticationAttemptUpdateDto, String> {
    let p: AuthenticationAttemptUpdatePayload =
        extract_payload(msg, "authentication.attempt.update")?;
    Ok(AuthenticationAttemptUpdateDto {
        host_id: host_id.to_owned(),
        subscription_id: p.subscription_id,
        attempt: map_auth_attempt(p.attempt),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn builds_plugin_catalog_request_with_cached_client_bundles() {
        let entries = vec![PluginBundleCacheEntryDto {
            plugin_id: "hello-plugin".to_owned(),
            sha256: "a".repeat(64),
            byte_len: 128,
            api_version: Some("1.0.0".to_owned()),
            updated_at_ms: 42,
        }];
        let req = build_plugin_catalog_request(&entries);
        assert_eq!(req["type"], "plugin.catalog.get.request");
        assert_eq!(req["cachedClientBundles"][0]["pluginId"], "hello-plugin");
        assert_eq!(req["cachedClientBundles"][0]["sha256"], "a".repeat(64));
        assert_eq!(req["cachedClientBundles"][0]["apiVersion"], "1.0.0");
    }

    #[test]
    fn parses_plugin_list_and_notification_wire_payloads() {
        let list_resp = json!({
            "type": "plugin.list.response",
            "payload": {
                "requestId": "req_1",
                "pluginsEnabled": true,
                "plugins": [{
                    "id": "hello-plugin",
                    "version": "0.1.0",
                    "enabled": true,
                    "required": false,
                    "state": "running",
                    "sourceKind": "directory",
                    "clientBundle": {
                        "entry": "dist/index.js",
                        "sha256": "b".repeat(64),
                        "signed": true,
                        "cached": true
                    }
                }]
            }
        });
        let parsed = parse_plugin_list_response(&list_resp).expect("valid plugin list");
        assert_eq!(parsed.plugins_enabled, Some(true));
        assert_eq!(parsed.plugins.len(), 1);
        assert_eq!(parsed.plugins[0].state, "running");
        assert_eq!(parsed.plugins[0].source_kind.as_deref(), Some("directory"));
        assert_eq!(
            parsed.plugins[0]
                .client_bundle
                .as_ref()
                .and_then(|b| b.cached),
            Some(true)
        );

        let notif = json!({
            "type": "plugin.notification",
            "payload": {
                "pluginId": "hello-plugin",
                "title": "Build ready",
                "level": "success",
                "data": { "ok": true }
            }
        });
        let parsed_notif = parse_plugin_notification("h1", &notif).expect("valid notification");
        assert_eq!(parsed_notif.host_id, "h1");
        assert_eq!(parsed_notif.level.as_deref(), Some("success"));
        assert_eq!(parsed_notif.data_json.as_deref(), Some(r#"{"ok":true}"#));
    }

    #[test]
    fn rejects_nested_bytes_in_plugin_wire_value() {
        let mut obj = BTreeMap::new();
        obj.insert(
            "blob".to_owned(),
            PluginValue::Bytes(Bytes::from_static(b"hi")),
        );
        let err = validate_plugin_wire_value(&PluginValue::Object(obj), "input")
            .expect_err("nested bytes must be rejected");
        assert!(
            err.contains(CODE_PLUGIN_NESTED_BYTES),
            "unexpected error: {err}"
        );

        // Top-level bytes remain valid.
        validate_plugin_wire_value(&PluginValue::Bytes(Bytes::from_static(b"ok")), "input")
            .expect("top-level bytes allowed");
    }

    #[test]
    fn parses_auth_sources_and_redacts_input_debug() {
        let resp = json!({
            "type": "authentication.list_sources.response",
            "payload": {
                "requestId": "req_2",
                "sources": [{
                    "id": "acme-sso",
                    "pluginId": "acme-auth",
                    "label": "Acme SSO",
                    "status": "needs_attention",
                    "methods": [{
                        "id": "device",
                        "label": "Device Code",
                        "kind": "device_code"
                    }]
                }]
            }
        });
        let parsed = parse_auth_list_sources_response(&resp).expect("valid auth sources");
        assert_eq!(parsed.sources.len(), 1);
        assert_eq!(parsed.sources[0].status, "needs_attention");
        assert_eq!(parsed.sources[0].methods[0].kind, "device_code");

        let secret = AuthenticationInputDto {
            attempt_id: "att_1".to_owned(),
            prompt_id: "p_1".to_owned(),
            value: "super-secret-token".to_owned(),
        };
        let dbg = format!("{secret:?}");
        assert!(!dbg.contains("super-secret-token"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn rejects_oversized_plugin_notification_title() {
        let notif = json!({
            "type": "plugin.notification",
            "payload": {
                "pluginId": "hello-plugin",
                "title": "x".repeat(161)
            }
        });
        let err = parse_plugin_notification("h1", &notif).expect_err("title > 160 must fail");
        assert!(err.contains(CODE_INVALID_ARGUMENT), "unexpected: {err}");
    }
}

//! Providers & usage Session RPC domain (`15` inbound / `19` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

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

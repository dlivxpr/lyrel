//! Plugins Session RPC domain (`19` inbound / `22` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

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
        payload: Value,
    },
    /// `plugin.list.response`
    #[serde(rename = "plugin.list.response")]
    ListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.logs.get.response`
    #[serde(rename = "plugin.logs.get.response")]
    LogsGetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.directory.install.response`
    #[serde(rename = "plugin.directory.install.response")]
    DirectoryInstallResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.directory.inspect.response`
    #[serde(rename = "plugin.directory.inspect.response")]
    DirectoryInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.source.install.response`
    #[serde(rename = "plugin.source.install.response")]
    SourceInstallResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.source.status.response`
    #[serde(rename = "plugin.source.status.response")]
    SourceStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.registry.list.response`
    #[serde(rename = "plugin.registry.list.response")]
    RegistryListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.registry.get.response`
    #[serde(rename = "plugin.registry.get.response")]
    RegistryGetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.source.update.response`
    #[serde(rename = "plugin.source.update.response")]
    SourceUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.source.update.preview.response`
    #[serde(rename = "plugin.source.update.preview.response")]
    SourceUpdatePreviewResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.source.update.apply.response`
    #[serde(rename = "plugin.source.update.apply.response")]
    SourceUpdateApplyResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.reload.response`
    #[serde(rename = "plugin.reload.response")]
    ReloadResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.enable.response`
    #[serde(rename = "plugin.enable.response")]
    EnableResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.disable.response`
    #[serde(rename = "plugin.disable.response")]
    DisableResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.set_required.response`
    #[serde(rename = "plugin.set_required.response")]
    SetRequiredResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.remove.response`
    #[serde(rename = "plugin.remove.response")]
    RemoveResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.rpc.invoke.response`
    #[serde(rename = "plugin.rpc.invoke.response")]
    RpcInvokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.rpc.subscribe.response`
    #[serde(rename = "plugin.rpc.subscribe.response")]
    RpcSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `plugin.rpc.event`
    #[serde(rename = "plugin.rpc.event")]
    RpcEvent {
        /// Event payload.
        payload: Value,
    },
    /// `plugin.rpc.closed`
    #[serde(rename = "plugin.rpc.closed")]
    RpcClosed {
        /// Close payload.
        payload: Value,
    },
    /// `plugin.notification`
    #[serde(rename = "plugin.notification")]
    Notification {
        /// Notification payload.
        payload: Value,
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

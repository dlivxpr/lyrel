//! Session RPC dispatcher for the `Plugins` domain (`ws_plugin_rpc`).
//!
//! Wires all 19 inbound `Plugins` RPCs (`plugin.list`, `plugin.catalog.get`, `plugin.enable`,
//! `plugin.disable`, `plugin.set_required`, `plugin.reload`, `plugin.remove`, `plugin.logs.get`,
//! `plugin.directory.inspect/install`, `plugin.source.install/status/update`,
//! `plugin.source.update.preview/apply`, `plugin.registry.list/get`, `plugin.rpc.invoke`,
//! `plugin.rpc.subscribe`) and zero-copy `0x20`–`0x2f` binary frames.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use lyrel_plugin_sdk::protocol::RpcCaller;
use lyrel_protocol::binary::plugin::{PluginFrame, decode_plugin_frame};
use lyrel_protocol::session::plugins::{
    PluginCatalogEntry, PluginCatalogGetResponsePayload, PluginClientBundleRef,
    PluginDirectoryInspectResponsePayload, PluginDirectoryInstallResponsePayload,
    PluginDisableResponsePayload, PluginEnableResponsePayload, PluginListResponsePayload,
    PluginLogsGetResponsePayload, PluginRegistryGetResponsePayload,
    PluginRegistryListResponsePayload, PluginReloadResponsePayload, PluginRemoveResponsePayload,
    PluginSetRequiredResponsePayload, PluginSourceInstallResponsePayload,
    PluginSourceStatusResponsePayload, PluginSourceUpdateApplyResponsePayload,
    PluginSourceUpdatePreviewResponsePayload, PluginSourceUpdateResponsePayload, PluginWireError,
    PluginsInbound, PluginsOutbound,
};
use serde_json::Value;

use super::access::AccessCallerContext;
use super::outbound_sender::send_session_json;
use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::access::AccessTransport;
use crate::authorization::{AuthorizationService, InboundOperation, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::plugins::rpc::{
    ERR_INVALID_BINARY_FRAME, ERR_PLUGIN_NOT_RUNNING, RpcInvocation, plugin_frame_error_to_wire,
    send_invoke_error, send_subscribe_error,
};
use crate::plugins::{PluginRuntimeErrorCode, registry, sources};
use tokio_util::sync::CancellationToken;

fn build_rpc_caller(
    caller: &AccessCallerContext,
    transport_kind: AccessTransport,
    is_routed: bool,
) -> RpcCaller {
    RpcCaller {
        account_id: caller.account_id.clone(),
        client_id: Some(caller.session_id.clone()),
        is_local: !is_routed && transport_kind == AccessTransport::Direct,
    }
}

/// Parses client-supplied `cachedClientBundles`, marks matching installed manifests'
/// `client_bundle.cached = Some(true | false)`, and returns matching `PluginClientBundleRef`s.
pub(crate) fn match_cached_client_bundles(
    plugins: &mut [PluginCatalogEntry],
    raw_cached: Option<&Value>,
) -> Option<Vec<PluginClientBundleRef>> {
    let items = raw_cached?.as_array()?;
    let mut cached_by_plugin: HashMap<String, Vec<String>> = HashMap::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(plugin_id) = obj.get("pluginId").and_then(Value::as_str) else {
            continue;
        };
        let Some(sha256) = obj.get("sha256").and_then(Value::as_str) else {
            continue;
        };
        let pid = plugin_id.trim();
        let sha = sha256.trim().to_ascii_lowercase();
        if pid.is_empty() || sha.is_empty() {
            continue;
        }
        cached_by_plugin
            .entry(pid.to_owned())
            .or_default()
            .push(sha);
    }

    let mut matched_refs = Vec::new();
    for entry in plugins.iter_mut() {
        let Some(bundle) = entry.client_bundle.as_mut() else {
            continue;
        };
        let expected_sha = bundle
            .sha256
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        let matched = match expected_sha {
            Some(ref expected) if !expected.is_empty() => cached_by_plugin
                .get(&entry.id)
                .is_some_and(|shas| shas.iter().any(|s| s == expected)),
            _ => false,
        };
        bundle.cached = Some(matched);
        if matched {
            matched_refs.push(bundle.clone());
        }
    }
    Some(matched_refs)
}

fn check_plugin_handle(
    state: &SharedDaemonState,
    plugin_id: &str,
) -> Result<Arc<crate::plugins::PluginProcessHandle>, PluginWireError> {
    if let Some(handle) = state.plugins.get_running_handle(plugin_id) {
        return Ok(handle);
    }
    let exists = state
        .plugins
        .list_plugins()
        .iter()
        .any(|p| p.id == plugin_id);
    if !exists {
        return Err(PluginWireError {
            code: PluginRuntimeErrorCode::NotFound.as_str().to_owned(),
            message: format!("plugin '{plugin_id}' is not installed"),
            retryable: Some(false),
        });
    }
    Err(PluginWireError {
        code: ERR_PLUGIN_NOT_RUNNING.to_owned(),
        message: format!("plugin '{plugin_id}' is not running"),
        retryable: Some(true),
    })
}

/// Dispatches an authorized `PluginsInbound` Session RPC message.
pub(crate) fn handle_plugins_message(
    msg: PluginsInbound,
    source_id: SourceId,
    caller: &AccessCallerContext,
    transport_kind: AccessTransport,
    is_routed: bool,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) {
    match msg {
        PluginsInbound::ListRequest(req) => {
            let plugins = state.plugins.list_plugins();
            let plugins_enabled = Some(state.plugins.plugins_enabled());
            send_session_json_pub(
                &sender,
                &PluginsOutbound::ListResponse {
                    payload: PluginListResponsePayload {
                        request_id: req.request_id,
                        plugins,
                        plugins_enabled,
                        error: None,
                    },
                },
            );
        }
        PluginsInbound::CatalogGetRequest(req) => {
            let mut plugins = state.plugins.catalog();
            let cached_bundles =
                match_cached_client_bundles(&mut plugins, req.cached_client_bundles.as_ref());
            send_session_json_pub(
                &sender,
                &PluginsOutbound::CatalogGetResponse {
                    payload: PluginCatalogGetResponsePayload {
                        request_id: req.request_id,
                        plugins,
                        cached_bundles,
                        error: None,
                    },
                },
            );
        }
        PluginsInbound::LogsGetRequest(req) => {
            let (entries, truncated) = state.plugins.get_logs(&req.plugin_id);
            send_session_json_pub(
                &sender,
                &PluginsOutbound::LogsGetResponse {
                    payload: PluginLogsGetResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        entries,
                        truncated: Some(truncated),
                        error: None,
                    },
                },
            );
        }
        PluginsInbound::EnableRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.enable_plugin(&req.plugin_id).await {
                    Ok(summary) => PluginEnableResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        ok: true,
                        plugin: Some(summary),
                        error: None,
                    },
                    Err(err) => PluginEnableResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        ok: false,
                        plugin: None,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::EnableResponse { payload });
            });
        }
        PluginsInbound::DisableRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.disable_plugin(&req.plugin_id).await {
                    Ok(summary) => PluginDisableResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        ok: true,
                        plugin: Some(summary),
                        error: None,
                    },
                    Err(err) => PluginDisableResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        ok: false,
                        plugin: None,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::DisableResponse { payload });
            });
        }
        PluginsInbound::SetRequiredRequest(req) => {
            tokio::spawn(async move {
                let payload = match state
                    .plugins
                    .set_required(&req.plugin_id, req.required)
                    .await
                {
                    Ok(summary) => PluginSetRequiredResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        required: summary.required,
                        ok: true,
                        plugin: Some(summary),
                        error: None,
                    },
                    Err(err) => PluginSetRequiredResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        required: req.required,
                        ok: false,
                        plugin: None,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::SetRequiredResponse { payload });
            });
        }
        PluginsInbound::ReloadRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.reload_plugin(&req.plugin_id).await {
                    Ok(summary) => PluginReloadResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        ok: true,
                        plugin: Some(summary),
                        error: None,
                    },
                    Err(err) => {
                        let existing = state
                            .plugins
                            .list_plugins()
                            .into_iter()
                            .find(|p| p.id == req.plugin_id);
                        PluginReloadResponsePayload {
                            request_id: req.request_id,
                            plugin_id: req.plugin_id,
                            ok: false,
                            plugin: existing,
                            error: Some(err.to_wire()),
                        }
                    }
                };
                send_session_json_pub(&sender, &PluginsOutbound::ReloadResponse { payload });
            });
        }
        PluginsInbound::RemoveRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.remove_plugin(&req.plugin_id).await {
                    Ok(()) => PluginRemoveResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        removed: true,
                        data_retained: Some(true),
                        error: None,
                    },
                    Err(err) => PluginRemoveResponsePayload {
                        request_id: req.request_id,
                        plugin_id: req.plugin_id,
                        removed: false,
                        data_retained: Some(true),
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::RemoveResponse { payload });
            });
        }
        PluginsInbound::DirectoryInspectRequest(req) => {
            tokio::spawn(async move {
                let plugins = Arc::clone(&state.plugins);
                let path = req.path;
                let res = tokio::task::spawn_blocking(move || {
                    sources::inspect_directory(&plugins, &path)
                })
                .await;
                let payload = match res {
                    Ok(Ok(inspection)) => PluginDirectoryInspectResponsePayload {
                        request_id: req.request_id,
                        inspection: Some(inspection),
                        error: None,
                    },
                    Ok(Err(err)) => PluginDirectoryInspectResponsePayload {
                        request_id: req.request_id,
                        inspection: None,
                        error: Some(err.to_wire()),
                    },
                    Err(join_err) => PluginDirectoryInspectResponsePayload {
                        request_id: req.request_id,
                        inspection: None,
                        error: Some(
                            crate::plugins::PluginRuntimeError::new(
                                crate::plugins::PluginRuntimeErrorCode::Internal,
                                format!("directory inspect task failed: {join_err}"),
                            )
                            .to_wire(),
                        ),
                    },
                };
                send_session_json_pub(
                    &sender,
                    &PluginsOutbound::DirectoryInspectResponse { payload },
                );
            });
        }
        PluginsInbound::DirectoryInstallRequest(req) => {
            tokio::spawn(async move {
                let plugins = Arc::clone(&state.plugins);
                let path = req.path;
                let id_override = req.id;
                let res = tokio::task::spawn_blocking(move || {
                    sources::install_directory(&plugins, &path, id_override.as_deref())
                })
                .await;
                let payload = match res {
                    Ok(Ok(summary)) => PluginDirectoryInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: Some(summary),
                        error: None,
                    },
                    Ok(Err(err)) => PluginDirectoryInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: None,
                        error: Some(err.to_wire()),
                    },
                    Err(join_err) => PluginDirectoryInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: None,
                        error: Some(
                            crate::plugins::PluginRuntimeError::new(
                                crate::plugins::PluginRuntimeErrorCode::Internal,
                                format!("directory install task failed: {join_err}"),
                            )
                            .to_wire(),
                        ),
                    },
                };
                send_session_json_pub(
                    &sender,
                    &PluginsOutbound::DirectoryInstallResponse { payload },
                );
            });
        }
        PluginsInbound::SourceInstallRequest(req) => {
            tokio::spawn(async move {
                let plugins = Arc::clone(&state.plugins);
                let source = req.source;
                let id_override = req.id;
                let git_ref = req.r#ref;
                let plugin_path = req.plugin_path;
                let res = tokio::task::spawn_blocking(move || {
                    sources::install_git_source(
                        &plugins,
                        &source,
                        id_override.as_deref(),
                        git_ref.as_deref(),
                        plugin_path.as_deref(),
                    )
                })
                .await;
                let payload = match res {
                    Ok(Ok(summary)) => PluginSourceInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: Some(summary),
                        error: None,
                    },
                    Ok(Err(err)) => PluginSourceInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: None,
                        error: Some(err.to_wire()),
                    },
                    Err(join_err) => PluginSourceInstallResponsePayload {
                        request_id: req.request_id,
                        plugin: None,
                        error: Some(
                            crate::plugins::PluginRuntimeError::new(
                                crate::plugins::PluginRuntimeErrorCode::Internal,
                                format!("source install task failed: {join_err}"),
                            )
                            .to_wire(),
                        ),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::SourceInstallResponse { payload });
            });
        }
        PluginsInbound::SourceStatusRequest(req) => {
            tokio::spawn(async move {
                let plugins = Arc::clone(&state.plugins);
                let plugin_id = req.plugin_id;
                let res = tokio::task::spawn_blocking(move || {
                    sources::git_source_status(&plugins, plugin_id.as_deref())
                })
                .await;
                let payload = match res {
                    Ok(sources) => PluginSourceStatusResponsePayload {
                        request_id: req.request_id,
                        sources,
                        error: None,
                    },
                    Err(join_err) => PluginSourceStatusResponsePayload {
                        request_id: req.request_id,
                        sources: Vec::new(),
                        error: Some(
                            crate::plugins::PluginRuntimeError::new(
                                crate::plugins::PluginRuntimeErrorCode::Internal,
                                format!("source status task failed: {join_err}"),
                            )
                            .to_wire(),
                        ),
                    },
                };
                send_session_json_pub(&sender, &PluginsOutbound::SourceStatusResponse { payload });
            });
        }
        PluginsInbound::SourceUpdatePreviewRequest(req) => {
            tokio::spawn(async move {
                let plugins = Arc::clone(&state.plugins);
                let plugin_id = req.plugin_id;
                let target = req.target;
                let res = tokio::task::spawn_blocking(move || {
                    sources::preview_git_updates(&plugins, plugin_id.as_deref(), target.as_ref())
                })
                .await;
                let payload = match res {
                    Ok(Ok(proposals)) => PluginSourceUpdatePreviewResponsePayload {
                        request_id: req.request_id,
                        proposals,
                        error: None,
                    },
                    Ok(Err(err)) => PluginSourceUpdatePreviewResponsePayload {
                        request_id: req.request_id,
                        proposals: Vec::new(),
                        error: Some(err.to_wire()),
                    },
                    Err(join_err) => PluginSourceUpdatePreviewResponsePayload {
                        request_id: req.request_id,
                        proposals: Vec::new(),
                        error: Some(
                            crate::plugins::PluginRuntimeError::new(
                                crate::plugins::PluginRuntimeErrorCode::Internal,
                                format!("source update preview task failed: {join_err}"),
                            )
                            .to_wire(),
                        ),
                    },
                };
                send_session_json_pub(
                    &sender,
                    &PluginsOutbound::SourceUpdatePreviewResponse { payload },
                );
            });
        }
        PluginsInbound::SourceUpdateApplyRequest(req) => {
            tokio::spawn(async move {
                let applied = sources::apply_git_updates(&state.plugins, &req.proposals).await;
                let payload = PluginSourceUpdateApplyResponsePayload {
                    request_id: req.request_id,
                    applied,
                    error: None,
                };
                send_session_json_pub(
                    &sender,
                    &PluginsOutbound::SourceUpdateApplyResponse { payload },
                );
            });
        }
        PluginsInbound::SourceUpdateRequest(req) => {
            tokio::spawn(async move {
                let payload =
                    match sources::update_git_sources(&state.plugins, req.plugin_id.as_deref())
                        .await
                    {
                        Ok(updated) => PluginSourceUpdateResponsePayload {
                            request_id: req.request_id,
                            updated,
                            error: None,
                        },
                        Err(err) => PluginSourceUpdateResponsePayload {
                            request_id: req.request_id,
                            updated: Vec::new(),
                            error: Some(err.to_wire()),
                        },
                    };
                send_session_json_pub(&sender, &PluginsOutbound::SourceUpdateResponse { payload });
            });
        }
        PluginsInbound::RegistryListRequest(req) => {
            let registries = registry::list_registries(&state.daemon_config);
            send_session_json_pub(
                &sender,
                &PluginsOutbound::RegistryListResponse {
                    payload: PluginRegistryListResponsePayload {
                        request_id: req.request_id,
                        registries,
                        error: None,
                    },
                },
            );
        }
        PluginsInbound::RegistryGetRequest(req) => {
            tokio::spawn(async move {
                let policy = state.plugins.registry_policy();
                let payload =
                    match registry::get_registry(&state.daemon_config, &policy, &req.id).await {
                        Ok(detail) => PluginRegistryGetResponsePayload {
                            request_id: req.request_id,
                            registry: Some(detail),
                            error: None,
                        },
                        Err(err) => PluginRegistryGetResponsePayload {
                            request_id: req.request_id,
                            registry: None,
                            error: Some(err.to_wire()),
                        },
                    };
                send_session_json_pub(&sender, &PluginsOutbound::RegistryGetResponse { payload });
            });
        }
        PluginsInbound::RpcInvokeRequest(req) => {
            let rpc_caller = build_rpc_caller(caller, transport_kind, is_routed);
            tokio::spawn(async move {
                match check_plugin_handle(&state, &req.plugin_id) {
                    Ok(handle) => {
                        state
                            .plugins
                            .rpc()
                            .invoke_json(
                                handle,
                                RpcInvocation {
                                    source_id,
                                    sender: sender.as_sink(),
                                    client_request_id: req.request_id,
                                    method: req.method,
                                    input: req.input,
                                    caller: rpc_caller,
                                },
                            )
                            .await;
                    }
                    Err(err) => {
                        send_invoke_error(&sender, req.request_id, Some(req.plugin_id), err);
                    }
                }
            });
        }
        PluginsInbound::RpcSubscribeRequest(req) => {
            let rpc_caller = build_rpc_caller(caller, transport_kind, is_routed);
            tokio::spawn(async move {
                match check_plugin_handle(&state, &req.plugin_id) {
                    Ok(handle) => {
                        state
                            .plugins
                            .rpc()
                            .subscribe(
                                handle,
                                RpcInvocation {
                                    source_id,
                                    sender: sender.as_sink(),
                                    client_request_id: req.request_id,
                                    method: req.method,
                                    input: req.input,
                                    caller: rpc_caller,
                                },
                            )
                            .await;
                    }
                    Err(err) => {
                        send_subscribe_error(&sender, req.request_id, err);
                    }
                }
            });
        }
    }
}

/// Dispatches an inbound zero-copy plugin binary frame (`0x20`–`0x2f`).
///
/// Strictly enforces:
/// - `AuthorizationService` non-Hub client permissions (`PluginRpcInvokeRequest`).
/// - Only `0x22 Input` is permitted inbound from clients (`0x20`/`0x21`/reserved rejected).
/// - Zero raw binary payload bytes are ever logged.
pub(crate) fn handle_binary_plugin_frame(
    bin: Bytes,
    source_id: SourceId,
    authz: &SessionAuthorization,
    authz_service: &AuthorizationService,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) {
    if let Err(err) = authz_service.check_inbound(authz, InboundOperation::PluginRpcInvokeRequest) {
        send_rpc_error_pub(
            &sender,
            "",
            Some("plugin_binary"),
            err.code,
            &err.to_string(),
        );
        return;
    }

    let frame = match decode_plugin_frame(bin) {
        Ok(f) => f,
        Err(err) => {
            let wire_err = plugin_frame_error_to_wire(&err);
            send_rpc_error_pub(
                &sender,
                "",
                Some("plugin_binary"),
                &wire_err.code,
                &wire_err.message,
            );
            return;
        }
    };

    match frame {
        PluginFrame::Input {
            request_id,
            plugin_id,
            method,
            payload,
        } => {
            tokio::spawn(async move {
                match check_plugin_handle(&state, &plugin_id) {
                    Ok(handle) => {
                        state
                            .plugins
                            .rpc()
                            .invoke_binary(
                                handle,
                                source_id,
                                sender.as_sink(),
                                request_id,
                                method,
                                payload,
                            )
                            .await;
                    }
                    Err(err) => {
                        send_invoke_error(&sender, request_id, Some(plugin_id), err);
                    }
                }
            });
        }
        PluginFrame::Event {
            subscription_id, ..
        } => {
            send_rpc_error_pub(
                &sender,
                &subscription_id,
                Some("plugin_binary"),
                ERR_INVALID_BINARY_FRAME,
                "inbound 0x20 Event frames are forbidden from clients; use 0x22 Input",
            );
        }
        PluginFrame::Output { request_id, .. } => {
            send_invoke_error(
                &sender,
                request_id,
                None,
                PluginWireError {
                    code: ERR_INVALID_BINARY_FRAME.to_owned(),
                    message:
                        "inbound 0x21 Output frames are forbidden from clients; use 0x22 Input"
                            .to_owned(),
                    retryable: Some(false),
                },
            );
        }
    }
}

pub(crate) fn spawn_plugin_notification_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.plugins.notifications().subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        if state.notifications.has_any_presence_tracked() {
                            continue;
                        }
                        send_session_json(
                            &sender,
                            &lyrel_protocol::session::plugins::PluginsOutbound::Notification {
                                payload,
                            },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_protocol::session::plugins::PluginLifecycleState;
    use serde_json::json;

    #[test]
    fn match_cached_client_bundles_marks_cache_hit_and_sha256_mismatch() {
        let hit_sha = "a".repeat(64);
        let expected_sha = "b".repeat(64);
        let wrong_sha = "c".repeat(64);
        let mut plugins = vec![
            PluginCatalogEntry {
                id: "hit-plugin".to_owned(),
                name: Some("Hit".to_owned()),
                version: Some("1.0.0".to_owned()),
                description: None,
                enabled: true,
                required: false,
                state: PluginLifecycleState::Running,
                icon: None,
                client_bundle: Some(PluginClientBundleRef {
                    entry: "client/hit.js".to_owned(),
                    sha256: Some(hit_sha.clone()),
                    api_version: Some("1.0.0".to_owned()),
                    signed: Some(true),
                    cached: None,
                }),
                settings_schema: None,
                actions_schema: None,
                client_contributions: None,
            },
            PluginCatalogEntry {
                id: "miss-plugin".to_owned(),
                name: Some("Miss".to_owned()),
                version: Some("1.0.0".to_owned()),
                description: None,
                enabled: true,
                required: false,
                state: PluginLifecycleState::Running,
                icon: None,
                client_bundle: Some(PluginClientBundleRef {
                    entry: "client/miss.js".to_owned(),
                    sha256: Some(expected_sha),
                    api_version: Some("1.0.0".to_owned()),
                    signed: Some(true),
                    cached: None,
                }),
                settings_schema: None,
                actions_schema: None,
                client_contributions: None,
            },
        ];

        let raw_cached = json!([
            { "pluginId": "hit-plugin", "sha256": hit_sha.to_ascii_uppercase() },
            { "pluginId": "miss-plugin", "sha256": wrong_sha }
        ]);
        let matched = match_cached_client_bundles(&mut plugins, Some(&raw_cached))
            .expect("array should return Some");

        assert_eq!(
            plugins[0].client_bundle.as_ref().unwrap().cached,
            Some(true)
        );
        assert_eq!(
            plugins[1].client_bundle.as_ref().unwrap().cached,
            Some(false)
        );
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].entry, "client/hit.js");
        assert_eq!(matched[0].cached, Some(true));

        assert!(match_cached_client_bundles(&mut plugins, None).is_none());
    }
}

//! WebSocket RPC handlers for providers, provider instances, preferences, and usage reports.

use std::collections::BTreeMap;
use std::sync::Arc;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::providers_usage::{ProvidersUsageInbound, ProvidersUsageOutbound};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::agents::normalize_provider_id;
use crate::authorization::{AuthorizationService, ResourceTarget, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::daemon_config::{ProviderPreferenceEntry, ProviderPreferences};
use crate::provider_installation::ProviderUpdateEvent;
use crate::provider_instances::{
    CreateProviderInstanceInput, ProviderInstanceAdapter, UpdateProviderInstanceInput,
    custom_acp_config_from_record,
};
use crate::provider_snapshots::builtin_provider_manifest;
use crate::providers::build_custom_acp_provider;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

/// Checks and dispatches `lyrel.provider.*` provider management & preference extension tags:
/// - `lyrel.provider.set_enabled.request` / `response`
/// - `lyrel.provider.preferences_get.request` / `response`
/// - `lyrel.provider.preferences_set.request` / `response`
/// - `lyrel.provider.order_set.request` / `response`
pub fn try_handle_lyrel_provider_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.provider.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let authz_svc = AuthorizationService::new();
    if authz_svc.required_lyrel_provider_extension(tag).is_none() {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_method",
            &format!("Unknown provider extension tag '{tag}'"),
        );
        return true;
    }
    if let Err(err) = authz_svc.check_lyrel_provider_extension(authz, tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), err.code, &err.to_string());
        return true;
    }

    match tag {
        "lyrel.provider.preferences_get.request" => {
            let prefs = state.daemon_config.provider_preferences();
            send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.provider.preferences_get.response",
                    "payload": {
                        "requestId": request_id,
                        "preferences": prefs,
                    }
                }),
            );
        }
        "lyrel.provider.preferences_set.request" => {
            let snapshots = Arc::clone(state.agents.snapshots());
            if let Some(raw_provider) = raw_json
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let pref_val = raw_json
                    .get("preferences")
                    .or_else(|| raw_json.get("entry"))
                    .unwrap_or(raw_json);
                let Ok(entry) = serde_json::from_value::<ProviderPreferenceEntry>(pref_val.clone())
                else {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        "Invalid provider preference entry payload",
                    );
                    return true;
                };
                let canonical = snapshots
                    .get_provider(raw_provider)
                    .map(|p| p.provider_id().to_owned())
                    .unwrap_or_else(|| normalize_provider_id(raw_provider).to_owned());
                match state
                    .daemon_config
                    .set_provider_preference(&canonical, entry.clone())
                {
                    Ok(prefs) => {
                        if let Some(enabled) = entry.enabled
                            && let Some(p) = snapshots.get_provider(&canonical)
                        {
                            let _ = p.set_enabled(enabled);
                        }
                        snapshots.set_preferences(prefs.clone());
                        snapshots.invalidate_provider(&canonical);
                        send_session_json_pub(
                            sender,
                            &json!({
                                "type": "lyrel.provider.preferences_set.response",
                                "payload": {
                                    "requestId": request_id,
                                    "provider": canonical,
                                    "preferences": prefs,
                                }
                            }),
                        );
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &request_id,
                            Some(tag),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
                return true;
            }

            let prefs_val = raw_json.get("preferences").unwrap_or(raw_json);
            let Ok(prefs_input) = serde_json::from_value::<ProviderPreferences>(prefs_val.clone())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "Invalid provider preferences payload",
                );
                return true;
            };
            let affected: Vec<String> = prefs_input.overrides.keys().cloned().collect();
            match state.daemon_config.set_provider_preferences(prefs_input) {
                Ok(prefs) => {
                    for (pid, entry) in &prefs.overrides {
                        if let Some(enabled) = entry.enabled
                            && let Some(p) = snapshots.get_provider(pid)
                        {
                            let _ = p.set_enabled(enabled);
                        }
                    }
                    snapshots.set_preferences(prefs.clone());
                    for pid in affected {
                        snapshots.invalidate_provider(&pid);
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider.preferences_set.response",
                            "payload": {
                                "requestId": request_id,
                                "preferences": prefs,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        "lyrel.provider.order_set.request" => {
            let Some(arr) = raw_json.get("order").and_then(Value::as_array) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "order string array is required",
                );
                return true;
            };
            let mut order = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        "invalid_message",
                        "order entries must be non-empty provider IDs",
                    );
                    return true;
                };
                order.push(id.to_owned());
            }
            match state.daemon_config.set_provider_order(order) {
                Ok(prefs) => {
                    state.agents.snapshots().set_preferences(prefs.clone());
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider.order_set.response",
                            "payload": {
                                "requestId": request_id,
                                "order": prefs.order,
                                "preferences": prefs,
                            }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        "lyrel.provider.set_enabled.request" => {
            let Some(provider_id) = raw_json
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "provider is required",
                );
                return true;
            };
            let Some(enabled) = raw_json.get("enabled").and_then(Value::as_bool) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "enabled boolean is required",
                );
                return true;
            };
            let snapshots = Arc::clone(state.agents.snapshots());
            let Some(provider) = snapshots.get_provider(&provider_id) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "provider_not_found",
                    &format!("Provider '{provider_id}' not found"),
                );
                return true;
            };
            let canonical_id = provider.provider_id().to_owned();
            if let Err(err) = state
                .daemon_config
                .set_provider_enabled(&canonical_id, enabled)
            {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "config_write_failed",
                    &err.to_string(),
                );
                return true;
            }
            let _ = provider.set_enabled(enabled);
            let requires_opt_in = provider.requires_opt_in();
            snapshots.set_preferences(state.daemon_config.provider_preferences());
            snapshots.invalidate_provider(&canonical_id);
            let sender = sender.clone();
            tokio::spawn(async move {
                let installed = provider.is_binary_installed().await;
                let available = enabled && provider.is_available().await;
                send_session_json_pub(
                    &sender,
                    &json!({
                        "type": "lyrel.provider.set_enabled.response",
                        "payload": {
                            "requestId": request_id,
                            "provider": canonical_id,
                            "enabled": enabled,
                            "installed": installed,
                            "available": available,
                            "requiresOptIn": requires_opt_in,
                        }
                    }),
                );
            });
        }
        _ => {}
    }
    true
}

/// Checks and dispatches `lyrel.provider_instance.*` CRUD extension tags.
/// Returns `true` if the tag belonged to `lyrel.provider_instance.*` and was handled.
pub fn try_handle_lyrel_provider_instance_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.provider_instance.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }

    let is_read = matches!(
        tag,
        "lyrel.provider_instance.list.request" | "lyrel.provider_instance.get.request"
    );
    let allowed = if is_read {
        authz.allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
            || authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
    } else {
        authz.allows_permission_for(DaemonPermission::DaemonManage, &ResourceTarget::Global)
    };
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "Missing required permission for provider instance operation",
        );
        return true;
    }

    match tag {
        "lyrel.provider_instance.list.request" => match state.provider_instances.list() {
            Ok(instances) => send_session_json_pub(
                sender,
                &json!({
                    "type": "lyrel.provider_instance.list.response",
                    "payload": { "requestId": request_id, "instances": instances }
                }),
            ),
            Err(err) => {
                send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
            }
        },
        "lyrel.provider_instance.get.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.provider_instances.get(instance_id) {
                Ok(Some(instance)) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.provider_instance.get.response",
                        "payload": { "requestId": request_id, "instance": instance }
                    }),
                ),
                Ok(None) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "provider_instance_not_found",
                    &format!("Provider instance '{instance_id}' not found"),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.create.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let extends = raw_json
                .get("extends")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let display_name = raw_json
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(&instance_id)
                .to_owned();
            let config: BTreeMap<String, Value> = raw_json
                .get("config")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            let credentials_dir = raw_json
                .get("credentialsDir")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let isolate_credentials = raw_json
                .get("isolateCredentials")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let parent = if extends.trim() == "acp" {
                None
            } else {
                state.agents.snapshots().get_provider(&extends)
            };
            match state.provider_instances.create(
                CreateProviderInstanceInput {
                    instance_id,
                    extends,
                    display_name,
                    config,
                    credentials_dir,
                    isolate_credentials,
                },
                parent.as_ref(),
            ) {
                Ok(instance) => {
                    if instance.extends == "acp" {
                        match custom_acp_config_from_record(&instance).map_err(|e| e.to_string()) {
                            Ok(cfg) => match build_custom_acp_provider(
                                cfg,
                                Some(Arc::clone(&state.managed_processes)),
                            ) {
                                Ok(custom) => {
                                    state.agents.snapshots().upsert_provider(custom);
                                }
                                Err(err) => {
                                    let _ = state.provider_instances.delete(&instance.instance_id);
                                    send_rpc_error_pub(
                                        sender,
                                        &request_id,
                                        Some(tag),
                                        err.code(),
                                        &err.to_string(),
                                    );
                                    return true;
                                }
                            },
                            Err(err_msg) => {
                                let _ = state.provider_instances.delete(&instance.instance_id);
                                send_rpc_error_pub(
                                    sender,
                                    &request_id,
                                    Some(tag),
                                    "invalid_custom_provider_config",
                                    &err_msg,
                                );
                                return true;
                            }
                        }
                    } else if let Some(p) = parent {
                        state.agents.snapshots().upsert_provider(Arc::new(
                            ProviderInstanceAdapter::new(instance.clone(), p),
                        ));
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.create.response",
                            "payload": { "requestId": request_id, "instance": instance }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.update.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let display_name = raw_json
                .get("displayName")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let config: Option<BTreeMap<String, Value>> = raw_json
                .get("config")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            let credentials_dir = raw_json
                .get("credentialsDir")
                .map(|v| v.as_str().map(ToOwned::to_owned));
            let isolate_credentials = raw_json.get("isolateCredentials").and_then(Value::as_bool);
            match state.provider_instances.update(
                instance_id,
                UpdateProviderInstanceInput {
                    display_name,
                    config,
                    credentials_dir,
                    isolate_credentials,
                },
            ) {
                Ok(instance) => {
                    if instance.extends == "acp" {
                        if let Ok(cfg) = custom_acp_config_from_record(&instance)
                            && let Ok(custom) = build_custom_acp_provider(
                                cfg,
                                Some(Arc::clone(&state.managed_processes)),
                            )
                        {
                            state.agents.snapshots().upsert_provider(custom);
                        }
                    } else if let Some(p) = state.agents.snapshots().get_provider(&instance.extends)
                    {
                        state.agents.snapshots().upsert_provider(Arc::new(
                            ProviderInstanceAdapter::new(instance.clone(), p),
                        ));
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.update.response",
                            "payload": { "requestId": request_id, "instance": instance }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        "lyrel.provider_instance.delete.request" => {
            let instance_id = raw_json
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match state.provider_instances.delete(instance_id) {
                Ok(deleted) => {
                    if deleted {
                        state.agents.snapshots().remove_provider(instance_id);
                    }
                    send_session_json_pub(
                        sender,
                        &json!({
                            "type": "lyrel.provider_instance.delete.response",
                            "payload": { "requestId": request_id, "deleted": deleted }
                        }),
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "not_implemented",
            "Unknown provider instance extension tag",
        ),
    }
    true
}

/// Dispatches `ProvidersUsageInbound` messages onto [`ProviderSnapshotManager`],
/// [`ProviderInstallationService`], and [`ProviderInstanceStore`].
pub fn handle_providers_usage_message(
    msg: ProvidersUsageInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        ProvidersUsageInbound::ListAvailableProvidersRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let providers = snapshots.all_providers();
            let instances_by_id: BTreeMap<String, _> = state
                .provider_instances
                .list()
                .unwrap_or_default()
                .into_iter()
                .map(|i| (i.instance_id.clone(), i))
                .collect();
            let daemon_config = Arc::clone(&state.daemon_config);
            let prefs = daemon_config.provider_preferences();
            snapshots.set_preferences(prefs.clone());
            let sender = sender.clone();
            tokio::spawn(async move {
                let mut list = Vec::with_capacity(providers.len());
                for p in providers {
                    let id = p.provider_id().to_owned();
                    let canonical = normalize_provider_id(&id);
                    let pref_entry = prefs
                        .overrides
                        .get(canonical)
                        .or_else(|| prefs.overrides.get(&id));
                    let installed = p.is_binary_installed().await;
                    let enabled = pref_entry
                        .and_then(|e| e.enabled)
                        .or_else(|| daemon_config.provider_enabled(&id))
                        .unwrap_or_else(|| p.is_enabled());
                    let available = enabled && p.is_available().await;
                    let requires_opt_in = p.requires_opt_in();
                    let inst = instances_by_id.get(&id);
                    let parent_id = p.parent_provider_id();
                    let parent_pref_entry = parent_id.and_then(|pid| {
                        let parent_canon = normalize_provider_id(pid);
                        prefs
                            .overrides
                            .get(parent_canon)
                            .or_else(|| prefs.overrides.get(pid))
                    });
                    let manifest = builtin_provider_manifest(&id)
                        .or_else(|| parent_id.and_then(builtin_provider_manifest));
                    let label = inst
                        .map(|i| i.display_name.clone())
                        .or_else(|| (p.label() != id).then(|| p.label().to_owned()))
                        .or_else(|| {
                            manifest
                                .as_ref()
                                .filter(|_| parent_id.is_none())
                                .map(|mf| mf.label.to_owned())
                        })
                        .unwrap_or_else(|| id.clone());
                    let description = if !p.description().is_empty() {
                        Some(p.description().to_owned())
                    } else {
                        manifest.as_ref().map(|mf| mf.description.to_owned())
                    };
                    let docs_url = p.docs_url().map(ToOwned::to_owned).or_else(|| {
                        manifest
                            .as_ref()
                            .and_then(|mf| mf.docs_url.map(ToOwned::to_owned))
                    });
                    let pref_default_mode = pref_entry
                        .and_then(|e| e.default_mode.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            parent_pref_entry
                                .and_then(|e| e.default_mode.as_deref())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        });
                    let default_mode_id = pref_default_mode
                        .or_else(|| {
                            manifest
                                .as_ref()
                                .and_then(|mf| mf.default_mode_id.map(ToOwned::to_owned))
                        })
                        .or_else(|| {
                            p.default_mode_id()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        });
                    let extends = inst
                        .map(|i| i.extends.clone())
                        .or_else(|| parent_id.map(ToOwned::to_owned));
                    let diagnostic = if !available {
                        Some(p.diagnostic().await)
                    } else {
                        None
                    };
                    let status = if !enabled || !available {
                        "unavailable"
                    } else {
                        "ready"
                    };
                    list.push(json!({
                        "provider": id,
                        "label": label,
                        "description": description,
                        "docsUrl": docs_url,
                        "defaultModeId": default_mode_id,
                        "available": available,
                        "installed": installed,
                        "enabled": enabled,
                        "requiresOptIn": requires_opt_in,
                        "capabilities": p.capabilities(),
                        "declaredCapabilities": p.declared_capabilities(),
                        "catalogRefresh": p.catalog_refresh(),
                        "requiresConfiguration": p.requires_configuration(),
                        "multiInstance": p.supports_multi_instance(),
                        "cacheKey": p.custom_cache_key(),
                        "pluginId": p.plugin_owner_id(),
                        "supportsNativePaseoTools": p.supports_native_paseo_tools(),
                        "extends": extends,
                        "displayName": inst.map(|i| i.display_name.as_str()).unwrap_or(&label),
                        "hasInstallationHooks": p.installation().is_some(),
                        "status": status,
                        "diagnostic": diagnostic,
                        "preferences": pref_entry,
                    }));
                }
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ListAvailableProvidersResponse {
                        payload: json!({ "requestId": req.request_id, "providers": list }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ListProviderModelsRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_cached_or_refresh_provider(
                        &req.provider,
                        req.cwd.as_deref(),
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(entry) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ListProviderModelsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "provider": req.provider,
                                "models": entry.catalog.map(|c| c.models).unwrap_or_default(),
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("list_provider_models_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ListProviderModesRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_cached_or_refresh_provider(
                        &req.provider,
                        req.cwd.as_deref(),
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(entry) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ListProviderModesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "provider": req.provider,
                                "modes": entry.catalog.map(|c| c.modes).unwrap_or_default(),
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("list_provider_modes_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::GetProvidersSnapshotRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            let known = req.known_hashes.unwrap_or_default();
            tokio::spawn(async move {
                match snapshots
                    .get_snapshot(
                        req.cwd.as_deref(),
                        req.if_none_match.as_deref(),
                        &known,
                        None,
                        false,
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(snap) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::GetProvidersSnapshotResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "snapshot": snap,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("get_providers_snapshot_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::RefreshProvidersSnapshotRequest(req) => {
            let snapshots = Arc::clone(state.agents.snapshots());
            let sender = sender.clone();
            tokio::spawn(async move {
                match snapshots
                    .get_snapshot(
                        req.cwd.as_deref(),
                        None,
                        &[],
                        req.providers.as_deref(),
                        true,
                        CancellationToken::new(),
                    )
                    .await
                {
                    Ok(snap) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::RefreshProvidersSnapshotResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "snapshot": snap,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("refresh_providers_snapshot_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderDiagnosticRequest(req) => {
            let provider = state.agents.snapshots().get_provider(&req.provider);
            let sender = sender.clone();
            tokio::spawn(async move {
                let diag = match provider {
                    Some(p) => p.diagnostic().await,
                    None => format!("Provider '{}' not found", req.provider),
                };
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ProviderDiagnosticResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "provider": req.provider,
                            "diagnostic": diag,
                        }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ProviderInstallationInspectRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            let refresh = req.refresh.unwrap_or(false);
            tokio::spawn(async move {
                match svc.inspect(&req.provider, refresh).await {
                    Ok(info) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationInspectResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "installation": info,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationCheckUpdatesRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            let refresh = req.refresh.unwrap_or(false);
            tokio::spawn(async move {
                match svc.check_for_updates(&req.provider, refresh).await {
                    Ok(result) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationCheckUpdatesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "result": result,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.check_updates.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationUpdateRequest(req) => {
            let svc = Arc::clone(&state.provider_installation);
            let sender = sender.clone();
            // Spawned detached from WS connection lifetime: cancelled only on daemon shutdown.
            tokio::spawn(async move {
                match svc.update(&req.provider).await {
                    Ok(outcome) => send_session_json_pub(
                        &sender,
                        &ProvidersUsageOutbound::ProviderInstallationUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "outcome": outcome,
                            }),
                        },
                    ),
                    Err(err) => send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("provider.installation.update.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        ProvidersUsageInbound::ProviderInstallationUpdateSubscribeRequest(req) => {
            let mut rx = state.provider_installation.subscribe();
            let target_provider = req.provider.clone();
            let sender_sub = sender.clone();
            send_session_json_pub(
                sender,
                &ProvidersUsageOutbound::ProviderInstallationUpdateSubscribeResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "provider": req.provider,
                        "subscribed": true,
                    }),
                },
            );
            let stop = state.daemon_shutdown.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        res = rx.recv() => {
                            match res {
                                Ok(ProviderUpdateEvent::Progress { provider, stream, text, bytes_total, truncated }) if provider == target_provider => {
                                    send_session_json_pub(
                                        &sender_sub,
                                        &ProvidersUsageOutbound::ProviderInstallationUpdateProgress {
                                            payload: json!({
                                                "provider": provider,
                                                "stream": stream,
                                                "text": text,
                                                "bytesTotal": bytes_total,
                                                "truncated": truncated,
                                            }),
                                        },
                                    );
                                }
                                Ok(ProviderUpdateEvent::Cleared { provider, outcome }) if provider == target_provider => {
                                    send_session_json_pub(
                                        &sender_sub,
                                        &ProvidersUsageOutbound::ProviderInstallationUpdateCleared {
                                            payload: json!({
                                                "provider": provider,
                                                "outcome": outcome,
                                            }),
                                        },
                                    );
                                }
                                Ok(_) => continue,
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });
        }
        ProvidersUsageInbound::ProviderInstanceSecretsSetRequest(req) => {
            let Some(map) = req.secrets.as_object() else {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("provider.instance.secrets.set.request"),
                    "invalid_message",
                    "secrets must be a JSON object",
                );
                return;
            };
            match state.provider_instances.set_secrets(&req.provider, map) {
                Ok(keys) => send_session_json_pub(
                    sender,
                    &ProvidersUsageOutbound::ProviderInstanceSecretsSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "provider": req.provider,
                            "keys": keys,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some("provider.instance.secrets.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        ProvidersUsageInbound::UsageListReportsRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let options = crate::usage::service::ListReportsOptions {
                agent_id: req.agent_id,
                report_ids: req.report_ids,
                force_refresh: req.force_refresh.unwrap_or(false),
            };
            tokio::spawn(async move {
                let res = state
                    .usage
                    .list_reports(options, |report| {
                        let payload = json!({
                            "requestId": request_id,
                            "report": report,
                        });
                        send_session_json_pub(
                            &sender,
                            &ProvidersUsageOutbound::UsageListReportsUpdate { payload },
                        );
                    })
                    .await;
                let error = res.err();
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::UsageListReportsResponse {
                        payload: json!({
                            "requestId": request_id,
                            "error": error,
                        }),
                    },
                );
            });
        }
        ProvidersUsageInbound::ProviderUsageListRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                let (fetched_at, providers) = state.usage.list_legacy_provider_usage().await;
                send_session_json_pub(
                    &sender,
                    &ProvidersUsageOutbound::ProviderUsageListResponse {
                        payload: json!({
                            "requestId": request_id,
                            "fetchedAt": fetched_at,
                            "providers": providers,
                        }),
                    },
                );
            });
        }
        other => {
            send_rpc_error_pub(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Provider/usage operation not implemented",
            );
        }
    }
}

//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};

use super::{HostApi, host_id_from};
use crate::dto::providers::*;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::send_host_rpc;

impl HostApi {
    /// Lists all registered **Providers** and **Provider instances** with availability status.
    pub(super) async fn list_available_providers_impl(
        this: Instance<Self>,
    ) -> Result<Vec<AvailableProviderDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "list_available_providers_request" }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_available_providers(&resp))
    }

    /// Fetches cached or `stat`-validated provider catalog snapshot (`get_providers_snapshot_request`).
    pub(super) async fn get_providers_snapshot_impl(
        this: Instance<Self>,
        cwd: Option<String>,
        if_none_match: Option<String>,
        known_hashes: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "get_providers_snapshot_request" });
        if let Some(dir) = cwd {
            msg["cwd"] = Value::String(dir);
        }
        if let Some(etag) = if_none_match {
            msg["ifNoneMatch"] = Value::String(etag);
        }
        if let Some(hashes) = known_hashes {
            msg["knownHashes"] = json!(hashes);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Forces a manual refresh of provider catalog snapshots (`refresh_providers_snapshot_request`).
    pub(super) async fn refresh_providers_snapshot_impl(
        this: Instance<Self>,
        cwd: Option<String>,
        providers: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "refresh_providers_snapshot_request" });
        if let Some(dir) = cwd {
            msg["cwd"] = Value::String(dir);
        }
        if let Some(list) = providers {
            msg["providers"] = json!(list);
        }
        send_host_rpc(&host_id, msg, true, 125_000).await
    }

    /// Lists configured **Provider instances** (`lyrel.provider_instance.list.request`).
    pub(super) async fn list_provider_instances_impl(
        this: Instance<Self>,
    ) -> Result<Vec<ProviderInstanceDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.provider_instance.list.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_instances(&resp))
    }

    /// Retrieves one **Provider instance** (`lyrel.provider_instance.get.request`).
    pub(super) async fn get_provider_instance_impl(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider_instance.get.request",
                "instanceId": instance_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Creates a **Provider instance** extending a base provider (or `"acp"` for custom commands).
    pub(super) async fn create_provider_instance_impl(
        this: Instance<Self>,
        input: CreateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let config_val: Value = match input.config_json.as_deref().map(str::trim) {
            Some(raw) if !raw.is_empty() => serde_json::from_str(raw).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid provider instance config JSON: {err}"),
                    false,
                )
            })?,
            _ => json!({}),
        };
        if !config_val.is_object() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "provider instance config must be a JSON object",
                false,
            ));
        }
        let mut msg = json!({
            "type": "lyrel.provider_instance.create.request",
            "instanceId": input.instance_id,
            "extends": input.extends,
            "displayName": input.display_name,
            "config": config_val,
            "isolateCredentials": input.isolate_credentials.unwrap_or(false),
        });
        if let Some(dir) = input.credentials_dir.filter(|s| !s.trim().is_empty()) {
            msg["credentialsDir"] = Value::String(dir);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Updates an existing **Provider instance** (`lyrel.provider_instance.update.request`).
    pub(super) async fn update_provider_instance_impl(
        this: Instance<Self>,
        instance_id: String,
        patch: UpdateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.provider_instance.update.request",
            "instanceId": instance_id,
        });
        if let Some(name) = patch.display_name {
            msg["displayName"] = Value::String(name);
        }
        if let Some(raw) = patch.config_json {
            let trimmed = raw.trim();
            let parsed: Value = if trimmed.is_empty() {
                json!({})
            } else {
                serde_json::from_str(trimmed).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid provider instance config JSON: {err}"),
                        false,
                    )
                })?
            };
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "provider instance config must be a JSON object",
                    false,
                ));
            }
            msg["config"] = parsed;
        }
        if patch.clear_credentials_dir == Some(true) {
            msg["credentialsDir"] = Value::Null;
        } else if let Some(dir) = patch.credentials_dir.filter(|s| !s.trim().is_empty()) {
            msg["credentialsDir"] = Value::String(dir);
        }
        if let Some(iso) = patch.isolate_credentials {
            msg["isolateCredentials"] = Value::Bool(iso);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Deletes a **Provider instance** (`lyrel.provider_instance.delete.request`).
    pub(super) async fn delete_provider_instance_impl(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider_instance.delete.request",
                "instanceId": instance_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(resp
            .get("payload")
            .and_then(|p| p.get("deleted"))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Inspects CLI installation status (`provider.installation.inspect.request`).
    pub(super) async fn inspect_provider_installation_impl(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderInstallationInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.inspect.request",
                "provider": provider,
                "refresh": refresh.unwrap_or(false),
            }),
            true,
            25_000,
        )
        .await?;
        Ok(parse_installation_info(&resp))
    }

    /// Checks whether CLI updates are available (`provider.installation.check_updates.request`).
    pub(super) async fn check_provider_updates_impl(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderUpdateCheckResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.check_updates.request",
                "provider": provider,
                "refresh": refresh.unwrap_or(false),
            }),
            true,
            30_000,
        )
        .await?;
        Ok(parse_update_check_result(&resp))
    }

    /// Runs a mutually-exclusive provider CLI update (`provider.installation.update.request`).
    pub(super) async fn update_provider_installation_impl(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderUpdateOutcomeDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.update.request",
                "provider": provider,
            }),
            false,
            180_000,
        )
        .await?;
        Ok(parse_update_outcome(&resp))
    }

    /// Switches an existing agent session to another provider (`agent.provider.switch.request`).
    pub(super) async fn switch_agent_provider_impl(
        this: Instance<Self>,
        input: SwitchAgentProviderInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.provider.switch.request",
            "agentId": input.agent_id,
            "provider": input.provider,
        });
        if let Some(m) = input.model {
            msg["model"] = Value::String(m);
        }
        if let Some(mode) = input.mode_id {
            msg["modeId"] = Value::String(mode);
        }
        if let Some(th) = input.thinking_option_id {
            msg["thinkingOptionId"] = Value::String(th);
        }
        if let Some(raw_opts) = input.provider_options_json.as_deref().map(str::trim)
            && !raw_opts.is_empty()
        {
            let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid providerOptions JSON: {err}"),
                    false,
                )
            })?;
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "providerOptions must be a JSON object",
                    false,
                ));
            }
            msg["providerOptions"] = parsed;
        }
        if let Some(behavior) = input.active_turn_behavior {
            msg["activeTurnBehavior"] = Value::String(behavior);
        }
        if let Some(clear_perms) = input.clear_pending_permissions {
            msg["clearPendingPermissions"] = Value::Bool(clear_perms);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Sets an agent session's active model (`set_agent_model_request`).
    pub(super) async fn set_agent_model_impl(
        this: Instance<Self>,
        agent_id: String,
        model_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_model_request",
            "agentId": agent_id,
            "modelId": model_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Sets an agent session's active mode (`set_agent_mode_request`).
    pub(super) async fn set_agent_mode_impl(
        this: Instance<Self>,
        agent_id: String,
        mode_id: String,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_mode_request",
            "agentId": agent_id,
            "modeId": mode_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Sets an agent session's active thinking option (`set_agent_thinking_request`).
    pub(super) async fn set_agent_thinking_impl(
        this: Instance<Self>,
        agent_id: String,
        thinking_option_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_thinking_request",
            "agentId": agent_id,
            "thinkingOptionId": thinking_option_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Applies bundled model/mode/thinking/options to an agent session (`agent.config.apply.request`).
    pub(super) async fn apply_agent_config_impl(
        this: Instance<Self>,
        input: ApplyAgentConfigInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut config = serde_json::Map::new();
        if input.clear_model == Some(true) {
            config.insert("modelId".to_owned(), Value::Null);
        } else if let Some(m) = input.model_id {
            config.insert("modelId".to_owned(), Value::String(m));
        }
        if let Some(mode) = input.mode_id {
            config.insert("modeId".to_owned(), Value::String(mode));
        }
        if input.clear_thinking == Some(true) {
            config.insert("thinkingOptionId".to_owned(), Value::Null);
        } else if let Some(th) = input.thinking_option_id {
            config.insert("thinkingOptionId".to_owned(), Value::String(th));
        }
        if let Some(raw_opts) = input.options_json.as_deref().map(str::trim)
            && !raw_opts.is_empty()
        {
            let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid config options JSON: {err}"),
                    false,
                )
            })?;
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "config options must be a JSON object",
                    false,
                ));
            }
            config.insert("options".to_owned(), parsed);
        }
        let mut msg = json!({
            "type": "agent.config.apply.request",
            "agentId": input.agent_id,
            "config": Value::Object(config),
        });
        if let Some(exp) = input.expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Fetches troubleshooting diagnostics for a provider (`provider_diagnostic_request`).
    pub(super) async fn get_provider_diagnostic_impl(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderDiagnosticDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider_diagnostic_request",
                "provider": provider,
            }),
            true,
            30_000,
        )
        .await?;
        Ok(parse_provider_diagnostic(&resp))
    }

    /// Reads persisted provider ordering and per-provider preferences (`lyrel.provider.preferences_get.request`).
    pub(super) async fn get_provider_preferences_impl(
        this: Instance<Self>,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.provider.preferences_get.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Updates persisted provider preferences (`lyrel.provider.preferences_set.request`).
    pub(super) async fn set_provider_preferences_impl(
        this: Instance<Self>,
        input: SetProviderPreferencesInputDto,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = if let Some(provider) = input.provider.filter(|s| !s.trim().is_empty()) {
            let mut entry = serde_json::Map::new();
            if let Some(enabled) = input.enabled {
                entry.insert("enabled".to_owned(), Value::Bool(enabled));
            }
            if let Some(raw_env) = input.custom_env_json.as_deref().map(str::trim)
                && !raw_env.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_env).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid customEnv JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "customEnv must be a JSON object",
                        false,
                    ));
                }
                entry.insert("customEnv".to_owned(), parsed);
            }
            if let Some(args) = input.custom_args {
                entry.insert("customArgs".to_owned(), json!(args));
            }
            if let Some(model) = input.default_model {
                entry.insert("defaultModel".to_owned(), Value::String(model));
            }
            if let Some(mode) = input.default_mode {
                entry.insert("defaultMode".to_owned(), Value::String(mode));
            }
            if let Some(thinking) = input.default_thinking {
                entry.insert("defaultThinking".to_owned(), Value::String(thinking));
            }
            if let Some(raw_opts) = input.provider_options_json.as_deref().map(str::trim)
                && !raw_opts.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid providerOptions JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "providerOptions must be a JSON object",
                        false,
                    ));
                }
                entry.insert("providerOptions".to_owned(), parsed);
            }
            json!({
                "type": "lyrel.provider.preferences_set.request",
                "provider": provider,
                "preferences": Value::Object(entry),
            })
        } else {
            let mut prefs = serde_json::Map::new();
            if let Some(order) = input.order {
                prefs.insert("order".to_owned(), json!(order));
            }
            if let Some(raw_overrides) = input.overrides_json.as_deref().map(str::trim)
                && !raw_overrides.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_overrides).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid overrides JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "overrides must be a JSON object",
                        false,
                    ));
                }
                prefs.insert("overrides".to_owned(), parsed);
            }
            json!({
                "type": "lyrel.provider.preferences_set.request",
                "preferences": Value::Object(prefs),
            })
        };
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Persists explicit provider display ordering (`lyrel.provider.order_set.request`).
    pub(super) async fn set_provider_order_impl(
        this: Instance<Self>,
        order: Vec<String>,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider.order_set.request",
                "order": order,
            }),
            false,
            10_000,
        )
        .await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Toggles enablement for an opt-in built-in provider (e.g. `omp`) via
    /// `lyrel.provider.set_enabled.request`.
    pub(super) async fn set_provider_enabled_impl(
        this: Instance<Self>,
        provider: String,
        enabled: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider.set_enabled.request",
                "provider": provider,
                "enabled": enabled,
            }),
            false,
            10_000,
        )
        .await
    }
}

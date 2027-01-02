//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
use crate::dto::plugins_auth::*;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::plugin_bundle_cache::shared_plugin_bundle_cache;
use crate::runtime::engine_dispatch::{
    ENGINE_AUTH_ATTEMPT_LISTENERS, ENGINE_AUTH_SOURCES_LISTENERS,
    ENGINE_PLUGIN_RPC_CLOSED_LISTENERS, ENGINE_PLUGIN_RPC_EVENT_LISTENERS,
    current_thread_mailbox_id, maybe_prune_thread_mailbox,
};
use crate::runtime::host_registry::core;
use crate::runtime::{send_host_notification, send_host_rpc};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Fetches the plugin catalog, attaching local `(pluginId, sha256)` cached bundles
    /// from [`PluginBundleCache`] by default so the daemon skips redundant downloads.
    pub(super) async fn get_plugin_catalog_impl(
        this: Instance<Self>,
        include_cached_bundles: Option<bool>,
    ) -> Result<PluginCatalogGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let cached = if include_cached_bundles.unwrap_or(true) {
            shared_plugin_bundle_cache().cached_client_bundles()?
        } else {
            Vec::new()
        };
        let req = build_plugin_catalog_request(&cached);
        let resp = send_host_rpc(&host_id, req, true, 15_000).await?;
        parse_plugin_catalog_response(&resp)
    }

    /// Lists all installed plugins and updates Rust's single-writer plugin snapshot.
    pub(super) async fn list_plugins_impl(
        this: Instance<Self>,
    ) -> Result<PluginListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.list.request" }),
            true,
            10_000,
        )
        .await?;
        let parsed = parse_plugin_list_response(&resp)?;
        core()
            .plugins
            .apply_plugin_list(&host_id, &parsed.plugins, parsed.plugins_enabled);
        Ok(parsed)
    }

    /// Updates the host-wide third-party **Plugin** trust gate (`set_daemon_config_request`
    /// with `{ pluginsEnabled: enabled }`).
    pub(super) async fn set_plugins_enabled_impl(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": { "pluginsEnabled": enabled },
            }),
            false,
            10_000,
        )
        .await?;
        let effective = resp
            .get("config")
            .and_then(|c| c.get("pluginsEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(enabled);
        Ok(effective)
    }

    /// Reads the bounded redacted tail log ring buffer for one plugin.
    pub(super) async fn get_plugin_logs_impl(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginLogsGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.logs.get.request", "pluginId": pid }),
            true,
            10_000,
        )
        .await?;
        parse_plugin_logs_response(&resp)
    }

    /// Inspects a local plugin directory manifest without installing or running code.
    pub(super) async fn inspect_plugin_directory_impl(
        this: Instance<Self>,
        path: String,
    ) -> Result<PluginDirectoryInspectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin directory path must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.directory.inspect.request", "path": trimmed }),
            true,
            15_000,
        )
        .await?;
        parse_plugin_directory_inspect_response(&resp)
    }

    /// Installs a plugin from a local directory path (`plugin.directory.install.request`).
    pub(super) async fn install_plugin_directory_impl(
        this: Instance<Self>,
        input: PluginDirectoryInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = input.path.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin directory path must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.directory.install.request",
            "path": trimmed,
        });
        if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["id"] = Value::String(id.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, false, 60_000).await?;
        let parsed = parse_plugin_directory_install_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Installs a plugin from a managed source (`plugin.source.install.request`).
    pub(super) async fn install_plugin_source_impl(
        this: Instance<Self>,
        input: PluginSourceInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let source = input.source.trim();
        if source.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin source must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.source.install.request",
            "source": source,
        });
        if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["id"] = Value::String(id.to_owned());
        }
        if let Some(git_ref) = input
            .git_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["ref"] = Value::String(git_ref.to_owned());
        }
        if let Some(plugin_path) = input
            .plugin_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginPath"] = Value::String(plugin_path.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, false, 120_000).await?;
        let parsed = parse_plugin_source_install_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Checks managed source status for one or all installed plugins.
    pub(super) async fn get_plugin_source_status_impl(
        this: Instance<Self>,
        plugin_id: Option<String>,
    ) -> Result<PluginSourceStatusResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "plugin.source.status.request" });
        if let Some(pid) = plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginId"] = Value::String(pid.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, true, 30_000).await?;
        parse_plugin_source_status_response(&resp)
    }

    /// Lists configured Open Registries (`plugin.registry.list.request`).
    pub(super) async fn list_plugin_registries_impl(
        this: Instance<Self>,
    ) -> Result<PluginRegistryListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.registry.list.request" }),
            true,
            15_000,
        )
        .await?;
        parse_plugin_registry_list_response(&resp)
    }

    /// Fetches detailed listings for a configured Open Registry (`plugin.registry.get.request`).
    pub(super) async fn get_plugin_registry_impl(
        this: Instance<Self>,
        id: String,
    ) -> Result<PluginRegistryGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "registry id must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.registry.get.request", "id": trimmed }),
            true,
            30_000,
        )
        .await?;
        parse_plugin_registry_get_response(&resp)
    }

    /// Generates reviewable managed source update proposals prior to confirmation.
    pub(super) async fn preview_plugin_source_update_impl(
        this: Instance<Self>,
        input: PluginSourceUpdatePreviewInputDto,
    ) -> Result<PluginSourceUpdatePreviewResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "plugin.source.update.preview.request" });
        if let Some(pid) = input
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginId"] = Value::String(pid.to_owned());
        }
        if let Some(target_raw) = input
            .target_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target: Value = serde_json::from_str(target_raw).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid update preview targetJson: {err}"),
                    false,
                )
            })?;
            msg["target"] = target;
        }
        let resp = send_host_rpc(&host_id, msg, true, 60_000).await?;
        parse_plugin_source_update_preview_response(&resp)
    }

    /// Applies user-confirmed managed source update proposals (`plugin.source.update.apply.request`).
    pub(super) async fn apply_plugin_source_update_impl(
        this: Instance<Self>,
        input: PluginSourceUpdateApplyInputDto,
    ) -> Result<PluginSourceUpdateApplyResultDto, String> {
        let host_id = host_id_from(&this)?;
        let proposals = serde_json::to_value(&input.proposals).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("failed to serialize update proposals: {err}"),
                false,
            )
        })?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "plugin.source.update.apply.request",
                "proposals": proposals,
            }),
            false,
            120_000,
        )
        .await?;
        parse_plugin_source_update_apply_response(&resp)
    }

    /// Reloads a plugin atomically (`plugin.reload.request`), preserving the old instance on failure.
    pub(super) async fn reload_plugin_impl(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.reload.request", "pluginId": pid }),
            false,
            60_000,
        )
        .await?;
        let parsed = parse_plugin_reload_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Enables an installed plugin (`plugin.enable.request`).
    pub(super) async fn enable_plugin_impl(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.enable.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_enable_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Disables an installed plugin (`plugin.disable.request`).
    pub(super) async fn disable_plugin_impl(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.disable.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_disable_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Toggles the fail-closed `required` flag for an installed plugin (`plugin.set_required.request`).
    pub(super) async fn set_plugin_required_impl(
        this: Instance<Self>,
        plugin_id: String,
        required: bool,
    ) -> Result<PluginSetRequiredResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "plugin.set_required.request",
                "pluginId": pid,
                "required": required,
            }),
            false,
            15_000,
        )
        .await?;
        let parsed = parse_plugin_set_required_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Removes an installed plugin (`plugin.remove.request`), retaining its persistent data dir.
    pub(super) async fn remove_plugin_impl(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginRemoveResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.remove.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_remove_response(&resp)?;
        if parsed.removed {
            core().plugins.remove_plugin(&host_id, pid);
        }
        Ok(parsed)
    }

    /// Invokes a plugin RPC method with either JSON input or a top-level-only binary payload.
    ///
    /// Rejects requests supplying both `inputJson` and `binaryBase64` to enforce the
    /// `0x20`–`0x22` top-level-only binary rule before sending.
    pub(super) async fn invoke_plugin_rpc_impl(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcInvokeResultDto, String> {
        let pid = input.plugin_id.trim().to_owned();
        let method = input.method.trim().to_owned();
        if pid.is_empty() || method.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        let has_json = input
            .input_json
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_bin = input
            .binary_base64
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if has_json && has_bin {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin RPC accepts either inputJson or top-level binaryBase64, not both",
                false,
            ));
        }
        if has_bin {
            return Self::invoke_plugin_rpc_binary(
                this,
                pid,
                method,
                input.binary_base64.unwrap_or_default(),
                input.timeout_ms,
            )
            .await;
        }
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "plugin.rpc.invoke.request",
            "pluginId": pid,
            "method": method,
        });
        if let Some(json_val) = parse_plugin_json_input(input.input_json.as_deref())? {
            msg["input"] = json_val;
        }
        let resp = send_host_rpc(&host_id, msg, false, input.timeout_ms.unwrap_or(30_000)).await?;
        parse_plugin_rpc_invoke_response(&resp)
    }

    /// Invokes a plugin RPC method using a zero-copy `0x22 Input` binary frame.
    ///
    /// Enforces `assert_plugin_wire_value` before transmitting and handles either a raw
    /// `0x21 Output` binary reply or a JSON `plugin.rpc.invoke.response`.
    pub(super) async fn invoke_plugin_rpc_binary_impl(
        this: Instance<Self>,
        plugin_id: String,
        method: String,
        payload_base64: String,
        timeout_ms: Option<u64>,
    ) -> Result<PluginRpcInvokeResultDto, String> {
        let pid = plugin_id.trim().to_owned();
        let meth = method.trim().to_owned();
        if pid.is_empty() || meth.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        let bytes = decode_and_validate_plugin_binary(&payload_base64)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (this, bytes, timeout_ms);
            Err(feature_unavailable_error(
                "HostApi.invokePluginRpcBinary",
                "native WebSocket binary plugin transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use crate::transport::native_ws::PluginRpcWireResult;
            use base64::Engine as _;
            use base64::engine::general_purpose::STANDARD;

            let host_id = host_id_from(&this)?;
            let conn = core().get_conn(&host_id)?;
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000));
            let res = client_runtime()
                .spawn(async move {
                    conn.send_plugin_binary_rpc(&pid, &meth, bytes, timeout)
                        .await
                })
                .await
                .map_err(|err| format!("plugin binary RPC join error: {err}"))??;
            match res {
                PluginRpcWireResult::Binary(out) => Ok(PluginRpcInvokeResultDto {
                    request_id: String::new(),
                    plugin_id: Some(plugin_id),
                    result_json: None,
                    binary_base64: Some(STANDARD.encode(out)),
                    is_binary: true,
                    error: None,
                }),
                PluginRpcWireResult::Json(val) => parse_plugin_rpc_invoke_response(&val),
            }
        }
    }

    /// Starts a dedicated per-caller plugin RPC subscription (`plugin.rpc.subscribe.request`).
    pub(super) async fn subscribe_plugin_rpc_impl(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = input.plugin_id.trim().to_owned();
        let method = input.method.trim().to_owned();
        if pid.is_empty() || method.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        if input
            .binary_base64
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin.rpc.subscribe.request accepts JSON input only; binary events arrive via 0x20 Event",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.rpc.subscribe.request",
            "pluginId": pid,
            "method": method,
        });
        if let Some(json_val) = parse_plugin_json_input(input.input_json.as_deref())? {
            msg["input"] = json_val;
        }
        let resp = send_host_rpc(&host_id, msg, false, input.timeout_ms.unwrap_or(15_000)).await?;
        let parsed = parse_plugin_rpc_subscribe_response(&resp)?;
        if parsed.ok
            && let Some(sub_id) = &parsed.subscription_id
        {
            core()
                .plugins
                .register_rpc_subscription(&host_id, sub_id.clone(), pid, method);
        }
        Ok(parsed)
    }

    /// Detaches a tracked plugin RPC subscription from Rust's local registry.
    ///
    /// Note: the `Plugins` wire protocol (`v0.22.4`, 19 inbound) defines no
    /// `plugin.rpc.unsubscribe.request` tag, so this cleans up client-side tracking only.
    pub(super) fn unsubscribe_plugin_rpc_impl(&self, subscription_id: String) -> bool {
        core()
            .plugins
            .unregister_rpc_subscription(&self.host_id, subscription_id.trim())
    }

    /// Lists registered authentication sources (`authentication.list_sources.request`).
    pub(super) async fn list_auth_sources_impl(
        this: Instance<Self>,
        subscribe: Option<bool>,
    ) -> Result<AuthenticationListSourcesResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "authentication.list_sources.request" });
        if let Some(sub) = subscribe {
            msg["subscribe"] = Value::Bool(sub);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        let parsed = parse_auth_list_sources_response(&resp)?;
        core().plugins.apply_auth_sources(&host_id, &parsed.sources);
        Ok(parsed)
    }

    /// Starts an interactive authentication attempt (`authentication.start.request`).
    pub(super) async fn start_auth_attempt_impl(
        this: Instance<Self>,
        input: AuthenticationStartInputDto,
    ) -> Result<AuthenticationStartResultDto, String> {
        let host_id = host_id_from(&this)?;
        let source_id = input.source_id.trim();
        let method_id = input.method_id.trim();
        if source_id.is_empty() || method_id.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "sourceId and methodId must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "authentication.start.request",
            "sourceId": source_id,
            "methodId": method_id,
        });
        if let Some(is_local) = input.is_local_client {
            msg["isLocalClient"] = Value::Bool(is_local);
        }
        let resp = send_host_rpc(&host_id, msg, false, 30_000).await?;
        let parsed = parse_auth_start_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Observes an active authentication attempt (`authentication.observe_attempt.request`).
    pub(super) async fn observe_auth_attempt_impl(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationObserveAttemptResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = attempt_id.trim();
        if aid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.observe_attempt.request", "attemptId": aid }),
            true,
            15_000,
        )
        .await?;
        let parsed = parse_auth_observe_attempt_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Submits interactive prompt input for an authentication attempt without logging secrets.
    pub(super) async fn submit_auth_input_impl(
        this: Instance<Self>,
        input: AuthenticationInputDto,
    ) -> Result<AuthenticationInputResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = input.attempt_id.trim();
        let pid = input.prompt_id.trim();
        if aid.is_empty() || pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId and promptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "authentication.input.request",
                "attemptId": aid,
                "promptId": pid,
                "value": input.value,
            }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_auth_input_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Cancels an active authentication attempt (`authentication.cancel.request`).
    pub(super) async fn cancel_auth_attempt_impl(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationCancelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = attempt_id.trim();
        if aid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.cancel.request", "attemptId": aid }),
            false,
            15_000,
        )
        .await?;
        parse_auth_cancel_response(&resp)
    }

    /// Disconnects an authentication source (`authentication.disconnect.request`).
    pub(super) async fn disconnect_auth_source_impl(
        this: Instance<Self>,
        source_id: String,
    ) -> Result<AuthenticationDisconnectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let sid = source_id.trim();
        if sid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "sourceId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.disconnect.request", "sourceId": sid }),
            false,
            15_000,
        )
        .await?;
        parse_auth_disconnect_response(&resp)
    }

    /// Subscribes to `plugin.rpc.event` and `0x20 Event` binary plugin subscription frames.
    pub(super) fn on_plugin_rpc_event_impl(
        &self,
        listener: Callback<PluginRpcEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `plugin.rpc.closed` events.
    pub(super) fn on_plugin_rpc_closed_impl(
        &self,
        listener: Callback<PluginRpcClosedDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `authentication.sources.update` events.
    pub(super) fn on_auth_sources_update_impl(
        &self,
        listener: Callback<AuthenticationSourcesUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `authentication.attempt.update` events.
    pub(super) fn on_auth_attempt_update_impl(
        &self,
        listener: Callback<AuthenticationAttemptUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Returns a read-only snapshot of Rust-owned installed plugin summaries for this host.
    pub(super) fn plugins_snapshot_impl(&self) -> Vec<PluginSummaryDto> {
        core().plugins.plugins_snapshot(&self.host_id)
    }

    /// Returns a read-only snapshot of recent `plugin.notification` events for this host.
    pub(super) fn plugin_notifications_impl(&self) -> Vec<PluginNotificationDto> {
        core().plugins.recent_notifications(&self.host_id)
    }

    /// Returns a read-only snapshot of Rust-owned authentication sources for this host.
    pub(super) fn auth_sources_snapshot_impl(&self) -> Vec<AuthenticationSourceDto> {
        core().plugins.auth_sources_snapshot(&self.host_id)
    }

    /// Executes a raw session RPC with explicit idempotency and timeout control.
    pub(super) async fn raw_rpc_impl(
        this: Instance<Self>,
        message: Value,
        idempotent: bool,
        timeout_ms: Option<u64>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(&host_id, message, idempotent, timeout_ms.unwrap_or(10_000)).await
    }

    /// Sends a reply-less session notification frame (for example `client_heartbeat`
    /// or `register_push_token`) without registering a pending RPC waiter.
    pub(super) fn send_notification_impl(&self, message: Value) -> Result<(), String> {
        send_host_notification(&self.host_id, message)
    }
}

//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

use super::{HostApi, host_id_from, require_workflow_feature};
#[cfg(not(target_arch = "wasm32"))]
use crate::browser_proxy::TunnelTicketSpec;
use crate::dto::automation::*;
use crate::dto::browser::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::hosts_hub::*;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::derive_tunnel_ws_url;
use crate::runtime::engine_dispatch::{
    ENGINE_BROWSER_AUTOMATION_LISTENERS, ENGINE_SCRIPT_OUTPUT_LISTENERS,
    ENGINE_SCRIPT_STATUS_LISTENERS, ENGINE_WORKFLOW_RUN_LISTENERS, current_thread_mailbox_id,
    maybe_prune_thread_mailbox,
};
use crate::runtime::host_registry::core;
use crate::runtime::send_host_rpc;
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;
use crate::workflow_validator::{WorkflowYamlValidationDto, validate_workflow_yaml_local};

impl HostApi {
    /// Registers this desktop window/workspace as a browser automation host
    /// (`browser.host.register.request`).
    pub(super) async fn register_browser_host_impl(
        this: Instance<Self>,
        host_kind: String,
        label: Option<String>,
        instance_id: Option<String>,
        host_window: Option<String>,
        workspace_id: Option<String>,
        supported_commands: Vec<String>,
    ) -> Result<BrowserHostRegistrationDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_browser_host_register_request(
            &host_kind,
            label,
            instance_id,
            host_window,
            workspace_id,
            supported_commands,
        );
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        let reg = parse_browser_host_register_response(&resp)?;
        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&host_id) {
                entry.browser_host_sub_id = Some(reg.subscription_id.clone());
            }
        }
        Ok(reg)
    }

    /// Unregisters a previously registered browser host subscription
    /// (`subscription.release.request`).
    pub(super) async fn unregister_browser_host_impl(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "subscription.release.request",
                "subscriptionId": subscription_id,
            }),
            true,
            5_000,
        )
        .await?;
        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&host_id)
                && entry.browser_host_sub_id.as_deref() == Some(subscription_id.as_str())
            {
                entry.browser_host_sub_id = None;
            }
        }
        Ok(true)
    }

    /// Sends a validated `browser.automation.execute.response` reply back to the daemon.
    pub(super) fn send_browser_automation_response_impl(
        &self,
        raw_response_json: String,
    ) -> Result<(), String> {
        let msg = validate_browser_automation_response(&raw_response_json)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = msg;
            Err(feature_unavailable_error(
                "HostApi.sendBrowserAutomationResponse",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&self.host_id)?;
            conn.send_session_notification(msg)
        }
    }

    /// Subscribes to inbound `browser.automation.execute.request` reverse RPC commands.
    pub(super) fn on_browser_automation_request_impl(
        &self,
        listener: Callback<BrowserAutomationEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Lists the built-in `Default` and named browser profiles for `route`.
    pub(super) fn browser_list_profiles_impl(
        &self,
        route: String,
    ) -> Result<Vec<BrowserProfileDto>, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = route;
            Err(feature_unavailable_error(
                "HostApi.browserListProfiles",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            let records = store
                .list(&route)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?;
            Ok(records
                .into_iter()
                .map(|r| BrowserProfileDto {
                    route: r.route,
                    id: r.id,
                    label: r.label,
                    is_default: r.is_default,
                    created_at_ms: r.created_at_ms,
                    data_dir: r.data_dir.to_string_lossy().into_owned(),
                })
                .collect())
        }
    }

    /// Creates a new isolated named browser profile for `route`.
    pub(super) fn browser_create_profile_impl(
        &self,
        route: String,
        profile_id: String,
        label: Option<String>,
    ) -> Result<BrowserProfileDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id, label);
            Err(feature_unavailable_error(
                "HostApi.browserCreateProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            let r = store
                .create(&route, &profile_id, label.as_deref())
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?;
            Ok(BrowserProfileDto {
                route: r.route,
                id: r.id,
                label: r.label,
                is_default: r.is_default,
                created_at_ms: r.created_at_ms,
                data_dir: r.data_dir.to_string_lossy().into_owned(),
            })
        }
    }

    /// Clears stored cookies/cache/data inside a browser profile partition without deleting it.
    pub(super) fn browser_clear_profile_impl(
        &self,
        route: String,
        profile_id: String,
    ) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserClearProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            store
                .clear_data(&route, &profile_id)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))
        }
    }

    /// Deletes a named browser profile partition (`Default` is strictly protected).
    pub(super) fn browser_delete_profile_impl(
        &self,
        route: String,
        profile_id: String,
    ) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserDeleteProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            store
                .delete(&route, &profile_id)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))
        }
    }

    /// Ensures a single shared loopback SOCKS5 proxy exists for this remote host.
    ///
    /// Tickets are minted internally via `network.tunnel.create_ticket.request` and are never
    /// logged or returned to TSX.
    pub(super) async fn browser_ensure_remote_proxy_impl(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<BrowserProxyStatusDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserEnsureRemoteProxy",
                "native loopback SOCKS5 proxy is unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(addr) = core().browser_proxy_pool.local_addr(&host_id) {
                return Ok(BrowserProxyStatusDto {
                    host_id,
                    active: true,
                    local_port: Some(addr.port()),
                    proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                    error: None,
                });
            }

            let host_url = {
                let guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(&host_id)
                    .map(|e| e.summary.url.clone())
                    .ok_or_else(|| {
                        coded_error(
                            CODE_INVALID_ARGUMENT,
                            format!("unknown host_id '{host_id}'"),
                            false,
                        )
                    })?
            };

            let ticket_resp = send_host_rpc(
                &host_id,
                json!({ "type": "network.tunnel.create_ticket.request" }),
                false,
                10_000,
            )
            .await?;
            let ticket_dto = parse_network_tunnel_ticket_response(&ticket_resp)?;
            let tunnel_ws_url = derive_tunnel_ws_url(&host_url, &ticket_dto.path)?;
            let spec = TunnelTicketSpec::new(tunnel_ws_url, ticket_dto.ticket);
            let pool = core().browser_proxy_pool.clone();
            let hid_for_task = host_id.clone();
            let addr = client_runtime()
                .spawn(async move { pool.ensure_proxy(&hid_for_task, &profile_id, spec).await })
                .await
                .map_err(|err| format!("browser proxy task join error: {err}"))?
                .map_err(|err| coded_error(err.code, err.message, false))?;

            Ok(BrowserProxyStatusDto {
                host_id,
                active: true,
                local_port: Some(addr.port()),
                proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                error: None,
            })
        }
    }

    /// Returns the current loopback SOCKS5 proxy status for this host (ticket-free).
    pub(super) fn browser_get_proxy_status_impl(&self) -> BrowserProxyStatusDto {
        #[cfg(target_arch = "wasm32")]
        {
            BrowserProxyStatusDto {
                host_id: self.host_id.clone(),
                active: false,
                local_port: None,
                proxy_url: None,
                error: Some("native loopback SOCKS5 proxy is unavailable on Web/wasm32".to_owned()),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            match core().browser_proxy_pool.local_addr(&self.host_id) {
                Some(addr) => BrowserProxyStatusDto {
                    host_id: self.host_id.clone(),
                    active: true,
                    local_port: Some(addr.port()),
                    proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                    error: None,
                },
                None => BrowserProxyStatusDto {
                    host_id: self.host_id.clone(),
                    active: false,
                    local_port: None,
                    proxy_url: None,
                    error: None,
                },
            }
        }
    }

    /// Closes the shared loopback SOCKS5 proxy for this host, if active.
    pub(super) async fn browser_close_remote_proxy_impl(
        this: Instance<Self>,
    ) -> Result<BrowserProxyStatusDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = core().browser_proxy_pool.clone();
            let hid = host_id.clone();
            client_runtime()
                .spawn(async move {
                    pool.close_host(&hid).await;
                })
                .await
                .map_err(|err| format!("browser proxy close join error: {err}"))?;
        }
        Ok(BrowserProxyStatusDto {
            host_id,
            active: false,
            local_port: None,
            proxy_url: None,
            error: None,
        })
    }

    /// Lists declared workspace scripts and services (`workspace.script.list.request`).
    pub(super) async fn list_workspace_scripts_impl(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Vec<ScriptStatusEntryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.list.request",
                "workspaceId": workspace_id,
            }),
            true,
            10_000,
        )
        .await?;
        parse_script_list_response(&resp)
    }

    /// Starts a workspace script or service (`workspace.script.start.request`).
    pub(super) async fn start_workspace_script_impl(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.start.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_action_response(&resp)
    }

    /// Stops a running workspace script or service (`workspace.script.stop.request`).
    pub(super) async fn stop_workspace_script_impl(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.stop.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_action_response(&resp)
    }

    /// Opens a public tunnel for a running service (`workspace.script.tunnel.open.request`).
    pub(super) async fn open_workspace_script_tunnel_impl(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
        provider_id: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.tunnel.open.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
                "providerId": provider_id,
            }),
            false,
            30_000,
        )
        .await?;
        parse_script_tunnel_response(&resp)
    }

    /// Closes a service's public tunnel (`workspace.script.tunnel.close.request`).
    pub(super) async fn close_workspace_script_tunnel_impl(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.tunnel.close.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_tunnel_response(&resp)
    }

    /// Subscribes to deduplicated `script_status_update` events (`"*"` matches all workspaces).
    pub(super) fn on_script_status_update_impl(
        &self,
        workspace_id: String,
        listener: Callback<ScriptStatusUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, workspace_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Fetches the bounded ring-buffer output snapshot for a workspace script or service.
    pub(super) async fn get_workspace_script_output_impl(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptOutputDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.script.output.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            true,
            10_000,
        )
        .await?;
        parse_script_output_response(&resp)
    }

    /// Subscribes to `lyrel.script.output.update` / `script_output_update` events (`"*"` matches all workspaces).
    pub(super) fn on_script_output_update_impl(
        &self,
        workspace_id: String,
        listener: Callback<ScriptOutputUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, workspace_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Lists all persisted schedules (`schedule/list`).
    pub(super) async fn list_schedules_impl(
        this: Instance<Self>,
    ) -> Result<ScheduleListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp =
            send_host_rpc(&host_id, json!({ "type": "schedule/list" }), true, 10_000).await?;
        parse_schedule_list_response(&resp)
    }

    /// Creates a persisted schedule (`schedule/create`).
    pub(super) async fn create_schedule_impl(
        this: Instance<Self>,
        input: ScheduleCreateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_schedule_create_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_schedule_action_response(&resp)
    }

    /// Updates a persisted schedule (`schedule/update`).
    pub(super) async fn update_schedule_impl(
        this: Instance<Self>,
        input: ScheduleUpdateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_schedule_update_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_schedule_action_response(&resp)
    }

    /// Pauses an active schedule (`schedule/pause`).
    pub(super) async fn pause_schedule_impl(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/pause", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Resumes a paused schedule (`schedule/resume`).
    pub(super) async fn resume_schedule_impl(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/resume", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Deletes a persisted schedule (`schedule/delete`).
    pub(super) async fn delete_schedule_impl(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/delete", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_delete_response(&resp)
    }

    /// Executes a schedule immediately once (`schedule/run-once`).
    pub(super) async fn run_schedule_once_impl(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/run-once", "scheduleId": schedule_id }),
            false,
            30_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Lists execution log entries for one schedule (`schedule/logs`).
    pub(super) async fn list_schedule_logs_impl(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleLogsResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/logs", "scheduleId": schedule_id }),
            true,
            10_000,
        )
        .await?;
        parse_schedule_logs_response(&resp)
    }

    /// Validates workflow YAML locally using the pure-Rust `lyrel-workflows` engine
    /// (`wasm32`-clean, zero daemon round-trip).
    pub(super) fn validate_workflow_yaml_impl(
        &self,
        yaml: String,
        source_path: Option<String>,
    ) -> WorkflowYamlValidationDto {
        validate_workflow_yaml_local(&yaml, source_path.as_deref())
    }

    /// Lists workflow definitions and project triggers (`lyrel.workflow.definitions.list.request`).
    pub(super) async fn list_workflow_definitions_impl(
        this: Instance<Self>,
        project_root: Option<String>,
    ) -> Result<Vec<WorkflowDefinitionDto>, String> {
        let host_id = require_workflow_feature(&this)?;
        let mut msg = json!({ "type": "lyrel.workflow.definitions.list.request" });
        if let Some(root) = project_root {
            msg["projectRoot"] = Value::String(root);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        parse_workflow_definitions_list_response(&resp)
    }

    /// Saves a validated workflow YAML file into `<project_root>/.lyrel/triggers/<filename>`
    /// (`lyrel.workflow.definition.save.request`).
    pub(super) async fn save_workflow_definition_impl(
        this: Instance<Self>,
        project_root: String,
        filename: String,
        yaml: String,
        overwrite: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = require_workflow_feature(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.definition.save.request",
                "projectRoot": project_root,
                "filename": filename,
                "yaml": yaml,
                "overwrite": overwrite.unwrap_or(false),
            }),
            true,
            15_000,
        )
        .await
    }

    /// Lists durable workflow runs (`lyrel.workflow.runs.list.request`).
    pub(super) async fn list_workflow_runs_impl(
        this: Instance<Self>,
        workflow_id: Option<String>,
        status: Option<String>,
        limit: Option<u32>,
    ) -> Result<Vec<WorkflowRunSummaryDto>, String> {
        let host_id = require_workflow_feature(&this)?;
        let mut msg = json!({ "type": "lyrel.workflow.runs.list.request" });
        if let Some(wf) = workflow_id {
            msg["workflowId"] = Value::String(wf);
        }
        if let Some(st) = status {
            msg["status"] = Value::String(st);
        }
        if let Some(lim) = limit {
            msg["limit"] = Value::from(lim);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_workflow_runs_list_response(&resp)
    }

    /// Inspects one durable workflow run (`lyrel.workflow.runs.inspect.request`).
    pub(super) async fn inspect_workflow_run_impl(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.runs.inspect.request",
                "runId": run_id,
            }),
            true,
            10_000,
        )
        .await?;
        parse_workflow_run_inspect_response(&resp)
    }

    /// Manually triggers a workflow run (`lyrel.workflow.runs.trigger.request`).
    pub(super) async fn trigger_workflow_run_impl(
        this: Instance<Self>,
        input: WorkflowTriggerInputDto,
    ) -> Result<WorkflowTriggerResultDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let msg = build_workflow_trigger_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_workflow_trigger_response(&resp)
    }

    /// Cancels an active or parked workflow run (`lyrel.workflow.runs.cancel.request`).
    pub(super) async fn cancel_workflow_run_impl(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.runs.cancel.request",
                "runId": run_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_workflow_run_cancel_response(&resp)
    }

    /// Resolves an open human-in-the-loop workflow **Gate** (`lyrel.workflow.gate.resolve.request`).
    pub(super) async fn resolve_workflow_gate_impl(
        this: Instance<Self>,
        input: WorkflowGateResolveInputDto,
    ) -> Result<WorkflowGateResolveResultDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let msg = build_workflow_gate_resolve_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_workflow_gate_resolve_response(&resp)
    }

    /// Subscribes to live `lyrel.workflow.run.update` notifications.
    pub(super) fn on_workflow_run_update_impl(
        &self,
        listener: Callback<WorkflowRunSummaryDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }
}

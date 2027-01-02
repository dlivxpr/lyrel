//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
use crate::dto::mcp_tunnels::*;
use crate::dto::usage_daemon::*;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::host_registry::core;
use crate::runtime::send_host_rpc;
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Queries the daemon's external MCP server status (`mcp_server.get_status.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "mcpServerStatusChanged"`.
    pub(super) async fn mcp_server_get_status_impl(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<McpServerStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "mcp_server.get_status.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_mcp_server_status(&resp)
    }

    /// Updates the daemon's external MCP server settings (`mcp_server.configure.request`).
    ///
    /// Set `clearTunnelProviderId: true` or `clearPublicUrl: true` to transmit explicit JSON
    /// `null` clears; omit both value and clear flag to leave a field unchanged.
    pub(super) async fn mcp_server_configure_impl(
        this: Instance<Self>,
        input: McpServerConfigureInputDto,
    ) -> Result<McpServerStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_mcp_server_configure_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        parse_mcp_server_status(&resp)
    }

    /// Lists saved external MCP credentials and pending OAuth approvals
    /// (`mcp_server.access.list.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "mcpServerAccessChanged"`.
    pub(super) async fn mcp_server_list_access_impl(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<McpServerAccessSnapshotDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "mcp_server.access.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_mcp_server_access_snapshot(&resp)
    }

    /// Creates a static `pmcp_` bearer token (`mcp_server.tokens.create.request`).
    ///
    /// The plaintext `token` is returned **once** and is never logged or persisted in client cache.
    pub(super) async fn mcp_server_create_token_impl(
        this: Instance<Self>,
        input: McpServerTokenCreateInputDto,
    ) -> Result<McpServerTokenCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "mcp_server.tokens.create.request",
            "label": input.label,
            "permissions": input.permissions,
        });
        if let Some(expires_at) = input.expires_at {
            msg["expiresAt"] = Value::String(expires_at);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_mcp_server_token_create_response(&resp)
    }

    /// Revokes a static or OAuth external MCP credential (`mcp_server.credentials.revoke.request`).
    pub(super) async fn mcp_server_revoke_credential_impl(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<McpServerCredentialRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "mcp_server.credentials.revoke.request",
                "credentialId": credential_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_mcp_server_credential_revoke_response(&resp)
    }

    /// Approves or denies a pending OAuth 2.1 browser authorization request
    /// (`mcp_server.approvals.decide.request`).
    pub(super) async fn mcp_server_decide_approval_impl(
        this: Instance<Self>,
        input: McpServerApprovalDecideInputDto,
    ) -> Result<McpServerApprovalDecideResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_mcp_server_approval_decide_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_mcp_server_approval_decide_response(&resp)
    }

    /// Generates a one-time pre-authorized approval code (`XXXXX-XXXXX`)
    /// (`mcp_server.approval_codes.create.request`). The code is never logged.
    pub(super) async fn mcp_server_create_approval_code_impl(
        this: Instance<Self>,
        permissions: Vec<String>,
    ) -> Result<McpServerApprovalCodeCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "mcp_server.approval_codes.create.request",
                "permissions": permissions,
            }),
            false,
            10_000,
        )
        .await?;
        parse_mcp_server_approval_code_create_response(&resp)
    }

    /// Lists registered built-in tunnel providers and their availability
    /// (`tunnel.providers.list.request`).
    pub(super) async fn tunnel_list_providers_impl(
        this: Instance<Self>,
    ) -> Result<Vec<TunnelProviderInfoDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "tunnel.providers.list.request" }),
            true,
            15_000,
        )
        .await?;
        parse_tunnel_providers_list_response(&resp)
    }

    /// Lists active and recently closed tunnel exposures (`tunnel.exposures.list.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "tunnelExposureChanged"`.
    pub(super) async fn tunnel_list_exposures_impl(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<Vec<TunnelExposureDto>, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "tunnel.exposures.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_tunnel_exposures_list_response(&resp)
    }

    /// Streams **Usage reports** (`usage.list_reports.request`).
    ///
    /// Each `usage.list_reports.update` frame is emitted immediately as a `RuntimeEventDto`
    /// (`kind: "usageListReportsUpdate"`, JSON `UsageStreamEventDto` in `detail`) before
    /// the final `usage.list_reports.response` resolves this Promise.
    pub(super) async fn usage_list_reports_impl(
        this: Instance<Self>,
        input: Option<UsageListReportsInputDto>,
    ) -> Result<UsageListReportsResultDto, String> {
        let host_id = host_id_from(&this)?;
        let opts = input.unwrap_or_default();
        let timeout_ms = opts.timeout_ms.unwrap_or(30_000);
        let req_id = opts
            .request_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("usage_{n}")
            });
        let mut msg = json!({
            "type": "usage.list_reports.request",
            "requestId": req_id,
        });
        if let Some(agent_id) = opts.agent_id {
            msg["agentId"] = Value::String(agent_id);
        }
        if let Some(report_ids) = opts.report_ids {
            msg["reportIds"] = json!(report_ids);
        }
        if let Some(force) = opts.force_refresh {
            msg["forceRefresh"] = Value::Bool(force);
        }

        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, msg, timeout_ms);
            Err(feature_unavailable_error(
                "HostApi.usageListReports",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let rt = Arc::clone(core());
            let host_id_fwd = host_id.clone();
            let req_id_fwd = req_id.clone();
            let (update_tx, mut update_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let collector = client_runtime().spawn(async move {
                let mut reports = Vec::new();
                while let Some(frame) = update_rx.recv().await {
                    let payload = frame.get("payload").unwrap_or(&frame);
                    let raw_report = payload.get("report").unwrap_or(payload);
                    if let Ok(entry) = parse_usage_report_entry(raw_report) {
                        let evt = UsageStreamEventDto {
                            request_id: req_id_fwd.clone(),
                            host_id: host_id_fwd.clone(),
                            report: entry.clone(),
                        };
                        rt.emit_event(
                            "usageListReportsUpdate",
                            &host_id_fwd,
                            serde_json::to_string(&evt).ok(),
                        );
                        reports.push(entry);
                    }
                }
                reports
            });

            let rpc_res = client_runtime()
                .spawn(async move {
                    conn.send_streaming_rpc(
                        msg,
                        "usage.list_reports.update",
                        Duration::from_millis(timeout_ms),
                        update_tx,
                    )
                    .await
                })
                .await
                .map_err(|err| format!("usage stream task join error: {err}"))?;

            // Wait for every already-enqueued update to be emitted and collected.
            let reports = collector.await.unwrap_or_default();
            let (resolved_req_id, resp) = rpc_res?;
            let error = resp
                .get("payload")
                .unwrap_or(&resp)
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(UsageListReportsResultDto {
                request_id: resolved_req_id,
                error,
                reports,
            })
        }
    }

    /// Subscribes or unsubscribes live `status.usage_report_changed` events via
    /// `session.events.set_subscription.request` / `subscription.release.request`.
    ///
    /// Live updates arrive on `HostRuntime.onEvent` with `kind: "usageReportChanged"`.
    pub(super) async fn usage_subscribe_reports_impl(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let old_sub_id = {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            entry.usage_reports_subscribed = enabled;
            if !enabled {
                entry.usage_events_sub_id.take()
            } else {
                entry.usage_events_sub_id.clone()
            }
        };

        if enabled {
            let resp = send_host_rpc(
                &host_id,
                json!({
                    "type": "session.events.set_subscription.request",
                    "events": ["status.usage_report_changed"],
                }),
                true,
                10_000,
            )
            .await?;
            let sub_id = resp
                .get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            {
                let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&host_id) {
                    entry.usage_events_sub_id = sub_id;
                }
            }
            if let Some(prev) = old_sub_id {
                let _ = send_host_rpc(
                    &host_id,
                    json!({
                        "type": "subscription.release.request",
                        "subscriptionId": prev,
                    }),
                    true,
                    5_000,
                )
                .await;
            }
            Ok(true)
        } else {
            if let Some(prev) = old_sub_id {
                let _ = send_host_rpc(
                    &host_id,
                    json!({
                        "type": "subscription.release.request",
                        "subscriptionId": prev,
                    }),
                    true,
                    5_000,
                )
                .await;
            }
            Ok(false)
        }
    }

    /// Reads the host-wide **Check usage** toggle (`get_daemon_config_request`).
    ///
    /// Per `COMPAT(usageSetting)`, returns `{ enabled: true, supported: false }` when the
    /// connected host does not advertise `server_info.features.usageSetting`.
    pub(super) async fn usage_get_enabled_impl(
        this: Instance<Self>,
    ) -> Result<DaemonUsageSettingDto, String> {
        let host_id = host_id_from(&this)?;
        let supported = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_id)
            .and_then(|e| e.summary.server_features.as_ref())
            .is_some_and(|f| f.usage_setting);
        if !supported {
            return Ok(DaemonUsageSettingDto {
                enabled: true,
                supported: false,
            });
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            true,
            10_000,
        )
        .await?;
        Ok(DaemonUsageSettingDto {
            enabled: parse_daemon_usage_enabled(&resp),
            supported: true,
        })
    }

    /// Updates the host-wide **Check usage** toggle (`set_daemon_config_request` with
    /// `{ usage: { enabled } }`).
    ///
    /// Fails honestly with `unsupported_capability` if the host does not advertise `usageSetting`.
    pub(super) async fn usage_set_enabled_impl(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<DaemonUsageSettingDto, String> {
        let host_id = host_id_from(&this)?;
        let supported = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_id)
            .and_then(|e| e.summary.server_features.as_ref())
            .is_some_and(|f| f.usage_setting);
        if !supported {
            return Err(coded_error(
                "unsupported_capability",
                "host does not advertise usageSetting",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": { "usage": { "enabled": enabled } },
            }),
            false,
            10_000,
        )
        .await?;
        Ok(DaemonUsageSettingDto {
            enabled: parse_daemon_usage_enabled(&resp),
            supported: true,
        })
    }

    /// Fetches daemon runtime status including version, PID, listen address, password state,
    /// and Tailscale availability (`daemon.get_status.request`).
    pub(super) async fn get_daemon_status_impl(
        this: Instance<Self>,
        include_providers: Option<bool>,
        force_refresh: Option<bool>,
    ) -> Result<DaemonStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "daemon.get_status.request" });
        if let Some(inc) = include_providers {
            msg["includeProviders"] = Value::Bool(inc);
        }
        if let Some(force) = force_refresh {
            msg["forceRefresh"] = Value::Bool(force);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_daemon_status(&resp)
    }

    /// Enables or disables the Tailscale extra listener on the daemon (`daemon.tailscale.set.request`).
    pub(super) async fn set_tailscale_enabled_impl(
        this: Instance<Self>,
        enabled: bool,
        confirmed: Option<bool>,
    ) -> Result<TailscaleSetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "daemon.tailscale.set.request",
            "enabled": enabled,
        });
        if let Some(c) = confirmed {
            msg["confirmed"] = Value::Bool(c);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_tailscale_set_response(&resp)
    }

    /// Lists active connected client sessions (`daemon.clients.list.request`).
    /// When `observe` is `true`, updates arrive on `HostRuntime.onEvent` with `kind: "daemonClientsChanged"`.
    pub(super) async fn list_daemon_clients_impl(
        this: Instance<Self>,
        observe: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<DaemonClientsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "daemon.clients.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        if let Some(inc) = include_internal {
            msg["includeInternal"] = Value::Bool(inc);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_daemon_clients_list(&resp)
    }

    /// Sets, changes, or clears the daemon host password (`daemon.auth.password.set.request`).
    pub(super) async fn set_daemon_password_impl(
        this: Instance<Self>,
        password: Option<String>,
        current_password: Option<String>,
    ) -> Result<DaemonPasswordSetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "daemon.auth.password.set.request",
            "password": password,
        });
        if let Some(cur) = current_password {
            msg["currentPassword"] = Value::String(cur);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_daemon_password_set(&resp)
    }

    /// Requests a supervised daemon restart (`restart_server_request`).
    pub(super) async fn restart_server_impl(
        this: Instance<Self>,
        reason: Option<String>,
        kill_terminals: Option<bool>,
    ) -> Result<RestartServerResultDto, String> {
        let host_id = host_id_from(&this)?;
        let keep_terminals = kill_terminals != Some(true);
        let mut msg = json!({
            "type": "restart_server_request",
            "killTerminals": !keep_terminals,
        });
        if let Some(r) = reason {
            msg["reason"] = Value::String(r);
        }
        // The daemon replies with status="server_restarting" and reloads its worker shortly after.
        let _ = send_host_rpc(&host_id, msg, false, 5_000).await;
        Ok(RestartServerResultDto {
            status: "restarting".to_owned(),
            keep_terminals,
        })
    }
}

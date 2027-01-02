//! Multi-host connection completion, event-stream wiring, subscription restoration, and exponential-backoff reconnection.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::dto::automation::{
    parse_script_output_update, parse_script_status_update, parse_workflow_run_update,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::browser::parse_browser_automation_execute_event;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::fs_transfer::{
    parse_agent_attention_event, parse_directory_watch_update_event, parse_terminal_attention_event,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::git_forge::parse_checkout_status_update_event;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::mcp_tunnels::{
    parse_mcp_server_access_snapshot, parse_mcp_server_status, parse_tunnel_exposure,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::speech_voice::{
    parse_voice_capabilities, parse_voice_speech_event, voice_runtime_event_kind,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::usage_daemon::{
    UsageStreamEventDto, parse_daemon_session_summary, parse_server_features,
    parse_usage_report_entry,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::plugin_bridge::PluginBridgeEvent;
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::engine_dispatch::drain_pending_engine_dispatches;
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::host_registry::{RuntimeCore, is_non_retryable_auth_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::{
    BoxConnectFuture, HostConnectionState, connect_host_and_store, current_wall_ms,
    parse_server_version,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::ssh_tunnel::SshTunnelHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::terminal_bridge::TerminalStreamEventDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::{ConnectionEvent, WsConnectionHandle, client_runtime};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn restore_owned_subscriptions(
    runtime: &Arc<RuntimeCore>,
    host_id: &str,
    conn: &WsConnectionHandle,
) -> u32 {
    let subs: Vec<(u64, String, String)> = {
        let guard = runtime.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(host_id) else {
            return 0;
        };
        entry
            .subscriptions
            .values()
            .map(|s| (s.sub_key, s.kind.clone(), s.target.clone()))
            .collect()
    };

    let mut restored = 0u32;
    let want_usage_reports = {
        runtime
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .is_some_and(|e| e.usage_reports_subscribed)
    };
    if want_usage_reports {
        let req = json!({
            "type": "session.events.set_subscription.request",
            "events": ["status.usage_report_changed"],
        });
        if let Ok(resp) = conn.send_rpc(req, true, Duration::from_secs(5)).await {
            let sub_id = resp
                .get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut guard = runtime.hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(host_id) {
                entry.usage_events_sub_id = sub_id;
            }
            restored += 1;
        }
    }
    for (_sub_key, kind, target) in subs {
        let req = match kind.as_str() {
            "directory" => json!({
                "type": "session.events.set_subscription.request",
                "events": [],
            }),
            _ => json!({
                "type": "agent.timeline.set_subscription.request",
                "agentId": target,
            }),
        };
        if conn
            .send_rpc(req, true, Duration::from_secs(5))
            .await
            .is_ok()
        {
            restored += 1;
        }
    }
    if restored > 0 {
        runtime.emit_event("subscriptionsRestored", host_id, Some(restored.to_string()));
    }
    restored
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn finish_connected_host<'a>(
    rt: &'a Arc<RuntimeCore>,
    host_id: &'a str,
    conn: WsConnectionHandle,
    info: crate::transport::native_ws::AdmittedSessionInfo,
    ssh_tunnel: Option<SshTunnelHandle>,
    mut event_rx: tokio::sync::mpsc::UnboundedReceiver<ConnectionEvent>,
) -> BoxConnectFuture<'a> {
    Box::pin(async move {
        let (summary, my_conn_gen, old_tunnel) = {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = match guard.get_mut(host_id) {
                Some(e) => e,
                None => {
                    conn.close();
                    if let Some(tunnel) = ssh_tunnel {
                        client_runtime().spawn(tunnel.shutdown());
                    }
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("host '{host_id}' was removed during connect"),
                        false,
                    ));
                }
            };
            entry.conn_gen = entry.conn_gen.wrapping_add(1);
            entry.conn = Some(conn.clone());
            let old = std::mem::replace(&mut entry.ssh_tunnel, ssh_tunnel);
            entry.wants_connection = true;
            entry.summary.state = HostConnectionState::Connected;
            entry.summary.server_id = Some(info.server_id);
            entry.summary.server_version = parse_server_version(&info.server_info);
            entry.summary.latency_ms = None;
            entry.summary.subscription_ownership = Some(info.subscription_ownership);
            entry.summary.server_features = Some(parse_server_features(&info.server_info));
            entry.summary.voice_capabilities = parse_voice_capabilities(&info.server_info);
            entry.summary.last_error = None;
            (entry.summary.clone(), entry.conn_gen, old)
        };
        if let Some(old) = old_tunnel {
            client_runtime().spawn(old.shutdown());
        }

        // Spawn lightweight notification forwarder bound to `my_conn_gen` so a stale
        // socket closing after zero-backoff reconnect can never clobber the live state.
        let fwd_rt = Arc::clone(rt);
        let fwd_host_id = host_id.to_owned();
        let fwd_conn = conn.clone();
        client_runtime().spawn(async move {
        while let Some(evt) = event_rx.recv().await {
            match evt {
                ConnectionEvent::TerminalStream(ev) => {
                    fwd_rt.emit_terminal_stream(ev);
                }
                ConnectionEvent::DiffStream(ev) => {
                    fwd_rt.emit_diff_stream(ev);
                }
                ConnectionEvent::PluginBinaryEvent {
                    subscription_id,
                    payload,
                } => {
                    let evt = fwd_rt.plugins.on_inbound_binary_event(
                        &fwd_host_id,
                        &subscription_id,
                        &payload,
                    );
                    fwd_rt.emit_plugin_bridge_event(&fwd_host_id, PluginBridgeEvent::RpcEvent(evt));
                }
                ConnectionEvent::SessionNotification(val) => {
                    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                    if msg_type == "browser.automation.execute.request"
                        && let Ok(evt) = parse_browser_automation_execute_event(&fwd_host_id, &val)
                    {
                        fwd_rt.emit_browser_automation_request(evt.clone());
                        fwd_rt.emit_event(
                            "browserAutomationRequest",
                            &fwd_host_id,
                            serde_json::to_string(&evt).ok(),
                        );
                    }
                    if let Some(payload) = val.get("payload") {
                        match msg_type {
                            "terminal_stream_exit" => {
                                if let Some(tid) = payload.get("terminalId").and_then(Value::as_str)
                                {
                                    if let Some(tail) = fwd_conn.flush_terminal_exit(tid) {
                                        fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                            kind: "output".to_owned(),
                                            host_id: fwd_host_id.clone(),
                                            terminal_id: tid.to_owned(),
                                            slot: payload
                                                .get("slot")
                                                .and_then(Value::as_u64)
                                                .map(|s| s as u32),
                                            data: Some(tail),
                                            rows: None,
                                            cols: None,
                                            retained_history_lines: None,
                                            exit_code: None,
                                            signal: None,
                                            reason: None,
                                            error: None,
                                        });
                                    }
                                    fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                        kind: "exit".to_owned(),
                                        host_id: fwd_host_id.clone(),
                                        terminal_id: tid.to_owned(),
                                        slot: payload
                                            .get("slot")
                                            .and_then(Value::as_u64)
                                            .map(|s| s as u32),
                                        data: None,
                                        rows: None,
                                        cols: None,
                                        retained_history_lines: None,
                                        exit_code: payload
                                            .get("exitCode")
                                            .and_then(Value::as_i64)
                                            .map(|n| n as i32),
                                        signal: payload
                                            .get("signal")
                                            .and_then(Value::as_str)
                                            .map(ToOwned::to_owned),
                                        reason: None,
                                        error: None,
                                    });
                                }
                            }
                            "terminal_attention_required" => {
                                if let Some(tid) = payload.get("terminalId").and_then(Value::as_str)
                                {
                                    fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                        kind: "attention".to_owned(),
                                        host_id: fwd_host_id.clone(),
                                        terminal_id: tid.to_owned(),
                                        slot: None,
                                        data: None,
                                        rows: None,
                                        cols: None,
                                        retained_history_lines: None,
                                        exit_code: None,
                                        signal: None,
                                        reason: payload
                                            .get("reason")
                                            .and_then(Value::as_str)
                                            .map(ToOwned::to_owned),
                                        error: None,
                                    });
                                }
                                if let Some(attn) =
                                    parse_terminal_attention_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_terminal_attention(attn);
                                }
                            }
                            "terminals_changed" => {
                                let tid = payload
                                    .get("terminalId")
                                    .and_then(Value::as_str)
                                    .unwrap_or("*");
                                let removed = payload
                                    .get("removed")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                    kind: "changed".to_owned(),
                                    host_id: fwd_host_id.clone(),
                                    terminal_id: tid.to_owned(),
                                    slot: None,
                                    data: serde_json::to_string(payload).ok(),
                                    rows: None,
                                    cols: None,
                                    retained_history_lines: None,
                                    exit_code: None,
                                    signal: None,
                                    reason: if removed {
                                        Some("removed".to_owned())
                                    } else {
                                        None
                                    },
                                    error: None,
                                });
                            }
                            "mcp_server.status.changed" => {
                                if let Ok(status) = parse_mcp_server_status(payload) {
                                    let detail = json!({
                                        "subscriptionId": payload.get("subscriptionId").and_then(Value::as_str),
                                        "status": status,
                                    });
                                    fwd_rt.emit_event(
                                        "mcpServerStatusChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&detail).ok(),
                                    );
                                }
                            }
                            "mcp_server.access.changed" => {
                                if let Ok(snap) = parse_mcp_server_access_snapshot(payload) {
                                    fwd_rt.emit_event(
                                        "mcpServerAccessChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&snap).ok(),
                                    );
                                }
                            }
                            "tunnel.exposure.changed" => {
                                if let Ok(exposure) = parse_tunnel_exposure(payload) {
                                    let detail = json!({
                                        "subscriptionId": payload.get("subscriptionId").and_then(Value::as_str),
                                        "exposure": exposure,
                                    });
                                    fwd_rt.emit_event(
                                        "tunnelExposureChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&detail).ok(),
                                    );
                                }
                            }
                            "daemon.clients.changed" => {
                                let sessions: Vec<_> = payload
                                    .get("sessions")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|v| parse_daemon_session_summary(v).ok())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let detail = json!({ "sessions": sessions });
                                fwd_rt.emit_event(
                                    "daemonClientsChanged",
                                    &fwd_host_id,
                                    serde_json::to_string(&detail).ok(),
                                );
                            }
                            "access.accounts.changed" => {
                                fwd_rt.emit_event(
                                    "accessAccountsChanged",
                                    &fwd_host_id,
                                    serde_json::to_string(payload).ok(),
                                );
                            }
                            "status"
                                if payload.get("status").and_then(Value::as_str)
                                    == Some("usage_report_changed") =>
                            {
                                if let Some(raw_report) = payload.get("report")
                                    && let Ok(report) = parse_usage_report_entry(raw_report)
                                {
                                    let evt = UsageStreamEventDto {
                                        request_id: String::new(),
                                        host_id: fwd_host_id.clone(),
                                        report,
                                    };
                                    fwd_rt.emit_event(
                                        "usageReportChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&evt).ok(),
                                    );
                                }
                            }
                            "script_status_update" => {
                                if let Ok(update) = parse_script_status_update(&fwd_host_id, payload)
                                {
                                    fwd_rt.emit_script_status_update(update.clone());
                                    fwd_rt.emit_event(
                                        "scriptStatusUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&update).ok(),
                                    );
                                }
                            }
                            "lyrel.script.output.update" | "script_output_update" => {
                                if let Ok(update) = parse_script_output_update(&fwd_host_id, payload)
                                {
                                    fwd_rt.emit_script_output_update(update.clone());
                                    fwd_rt.emit_event(
                                        "scriptOutputUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&update).ok(),
                                    );
                                }
                            }
                            "lyrel.workflow.run.update" => {
                                if let Ok(run) = parse_workflow_run_update(payload) {
                                    fwd_rt.emit_workflow_run_update(&fwd_host_id, run.clone());
                                    fwd_rt.emit_event(
                                        "workflowRunUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&run).ok(),
                                    );
                                }
                            }
                            "checkout_status_update" => {
                                if let Some(evt) =
                                    parse_checkout_status_update_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_checkout_status_update(evt);
                                }
                            }
                            "lyrel.fs.directory.update" => {
                                if let Some(evt) =
                                    parse_directory_watch_update_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_directory_update(evt);
                                }
                            }
                            "agent_attention_required" => {
                                if let Some(evt) = parse_agent_attention_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_agent_attention(evt);
                                }
                            }
                            "workspace_update" => {
                                fwd_rt.emit_event(
                                    "workspaceUpdate",
                                    &fwd_host_id,
                                    serde_json::to_string(payload).ok(),
                                );
                            }
                            _ => {}
                        }
                    }
                    if let Some(voice_evt) = parse_voice_speech_event(&fwd_host_id, &val) {
                        // Update Rust-owned dictation/voice state and flush local TTS playback
                        // queue immediately on barge-in (`interrupted`) BEFORE notifying TSX.
                        fwd_rt.voice.on_inbound_event(&fwd_host_id, msg_type, &val);
                        if let Some(kind) = voice_runtime_event_kind(msg_type) {
                            fwd_rt.emit_event(
                                kind,
                                &fwd_host_id,
                                Some(voice_evt.payload_json.clone()),
                            );
                        }
                        fwd_rt.emit_voice_speech_event(voice_evt);
                    }
                    if let Some(plugin_evt) =
                        fwd_rt
                            .plugins
                            .on_inbound_json_event(&fwd_host_id, msg_type, &val)
                    {
                        fwd_rt.emit_plugin_bridge_event(&fwd_host_id, plugin_evt);
                    }
                    fwd_rt.notify_subscribers(&fwd_host_id, val.clone());
                    fwd_rt.emit_event(
                        "notification",
                        &fwd_host_id,
                        serde_json::to_string(&val).ok(),
                    );
                }
                ConnectionEvent::Disconnected { reason } => {
                    let (is_current, dead_tunnel, should_reconnect) = {
                        let mut guard = fwd_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&fwd_host_id)
                            && entry.conn_gen == my_conn_gen
                        {
                            entry.conn = None;
                            entry.usage_events_sub_id = None;
                            entry.browser_host_sub_id = None;
                            let dead = entry.ssh_tunnel.take();
                            let non_retryable = is_non_retryable_auth_error(&reason);
                            let retry = entry.wants_connection && !non_retryable;
                            if non_retryable {
                                entry.wants_connection = false;
                            }
                            entry.summary.state = if retry {
                                HostConnectionState::Reconnecting
                            } else if non_retryable {
                                HostConnectionState::Error
                            } else {
                                HostConnectionState::Disconnected
                            };
                            entry.summary.latency_ms = None;
                            entry.summary.last_error = Some(reason.clone());
                            (true, dead, retry)
                        } else {
                            (false, None, false)
                        }
                    };
                    if let Some(tunnel) = dead_tunnel {
                        client_runtime().spawn(tunnel.shutdown());
                    }
                    if is_current {
                        fwd_rt.clear_dir_muxes(&fwd_host_id);
                        fwd_rt.close_browser_proxy_for_host(&fwd_host_id);
                        fwd_rt.voice.cleanup_on_disconnect(&fwd_host_id);
                        fwd_rt.plugins.cleanup_on_disconnect(&fwd_host_id);
                        fwd_rt.publish_snapshot();
                        fwd_rt.emit_event("disconnected", &fwd_host_id, Some(reason));
                        if should_reconnect {
                            spawn_backoff_reconnect(
                                Arc::clone(&fwd_rt),
                                fwd_host_id.clone(),
                                my_conn_gen,
                            );
                        }
                    }
                    break;
                }
                ConnectionEvent::PongReceived => {}
            }
        }
    });

        // Automatically restore any previously registered `owned_subscriptions` exactly once.
        let restored = client_runtime()
            .spawn({
                let rt_clone = Arc::clone(rt);
                let hid = host_id.to_owned();
                let c = conn.clone();
                async move { restore_owned_subscriptions(&rt_clone, &hid, &c).await }
            })
            .await
            .unwrap_or(0);

        rt.save_persisted_hosts();
        rt.publish_snapshot();
        rt.emit_event("connected", host_id, summary.server_id.clone());
        drain_pending_engine_dispatches();

        // Non-blocking session-layer RTT probe bound to `my_conn_gen` so stale probes cannot overwrite
        // latency after reconnect or disconnect.
        let probe_rt = Arc::clone(rt);
        let probe_host_id = host_id.to_owned();
        let probe_conn = conn.clone();
        client_runtime().spawn(async move {
            let started = std::time::Instant::now();
            let sent_at = current_wall_ms();
            let req = json!({ "type": "ping", "clientSentAt": sent_at });
            let ok = probe_conn
                .send_rpc(req, true, std::time::Duration::from_millis(3_000))
                .await
                .is_ok();
            if ok {
                let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                let updated = {
                    let mut guard = probe_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(&probe_host_id)
                        && entry.conn_gen == my_conn_gen
                        && entry.summary.state == HostConnectionState::Connected
                    {
                        entry.summary.latency_ms = Some(rtt_ms);
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    probe_rt.publish_snapshot();
                }
            }
        });

        Ok((summary, restored))
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_backoff_reconnect(
    bg_rt: Arc<RuntimeCore>,
    bg_host_id: String,
    my_conn_gen: u64,
) {
    client_runtime().spawn(async move {
        let delays_ms = [3_000u64, 6_000, 12_000, 24_000, 30_000];
        for (attempt, delay) in delays_ms.iter().enumerate() {
            tokio::time::sleep(Duration::from_millis(*delay)).await;
            let target = {
                let guard = bg_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(&bg_host_id).and_then(|entry| {
                    if entry.conn.is_none()
                        && entry.wants_connection
                        && entry.conn_gen == my_conn_gen
                    {
                        Some((entry.summary.transport, entry.summary.url.clone()))
                    } else {
                        None
                    }
                })
            };
            let Some((transport, url)) = target else {
                break;
            };
            match connect_host_and_store(&bg_rt, &bg_host_id, transport, &url, None).await {
                Ok(_) => break,
                Err(err) => {
                    let non_retryable = is_non_retryable_auth_error(&err);
                    let mut keep_going = false;
                    {
                        let mut guard = bg_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&bg_host_id)
                            && entry.conn.is_none()
                            && entry.conn_gen == my_conn_gen
                        {
                            if non_retryable
                                || !entry.wants_connection
                                || attempt + 1 >= delays_ms.len()
                            {
                                entry.wants_connection = false;
                                entry.summary.state = HostConnectionState::Error;
                            } else {
                                entry.summary.state = HostConnectionState::Reconnecting;
                                keep_going = true;
                            }
                            entry.summary.last_error = Some(err);
                        }
                    }
                    bg_rt.publish_snapshot();
                    if !keep_going {
                        break;
                    }
                }
            }
        }
    });
}

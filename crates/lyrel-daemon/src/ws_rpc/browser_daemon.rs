//! WebSocket RPC handlers for daemon control, browser automation hosts, and voice/speech sessions.

use std::sync::Arc;
use std::time::Duration;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::envelope::{SessionPingMessage, SessionPongMessage, SessionPongPayload};
use lyrel_protocol::session::browser_automation::{
    BrowserAutomationInbound, BrowserAutomationOutbound,
};
use lyrel_protocol::session::daemon::{
    DaemonInbound, DaemonOutbound, RequestIdOnly, SessionEventSubscription, StatusPayload,
};
use lyrel_protocol::session::voice_speech::{
    SpeechLocalModelDeleteResponsePayload, SpeechLocalModelDownloadResponsePayload,
    SpeechLocalModelsListResponsePayload, VoiceSpeechInbound, VoiceSpeechOutbound,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::access::AccessCallerContext;
use super::outbound_sender::{
    OutboundSender, now_epoch_ms, send_rpc_error, send_session_json, send_session_outbound,
};
use crate::access::{AccessTransport, ActiveSessionToken};
use crate::authorization::SessionAuthorization;
use crate::context::{SessionFrameSink, SharedDaemonState, send_sink_json};
use crate::owned_subscriptions::SourceId;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_daemon_message(
    inner: DaemonInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<&str>,
    authz: &SessionAuthorization,
    caller: &AccessCallerContext,
    _routed_source_id: Option<&str>,
    _is_routed: bool,
    _transport_kind: AccessTransport,
    session_token: Option<&ActiveSessionToken>,
    session_cancel: &CancellationToken,
    request_id: Option<&str>,
    server_received_at: i64,
    _parsed_json: &Value,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match inner {
        DaemonInbound::Ping(SessionPingMessage {
            request_id,
            client_sent_at,
        }) => {
            let server_sent_at = now_epoch_ms();
            let pong = DaemonOutbound::Pong(SessionPongMessage {
                payload: SessionPongPayload {
                    request_id,
                    client_sent_at,
                    server_received_at,
                    server_sent_at,
                },
            });
            send_session_outbound(sender, &pong);
        }
        DaemonInbound::SubscriptionReleaseRequest(req) => {
            let released = state
                .delivery
                .release_subscription(source_id, &req.subscription_id)
                || state
                    .plugins
                    .rpc()
                    .unsubscribe(source_id, &req.subscription_id);
            let resp = DaemonOutbound::SubscriptionReleaseResponse {
                payload: json!({
                    "requestId": req.request_id,
                    "released": released,
                }),
            };
            send_session_outbound(sender, &resp);
        }
        DaemonInbound::SessionEventsSetSubscriptionRequest(req) => {
            if ownership == SubscriptionOwnership::Modern && client_subscription_id.is_some() {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("session.events.set_subscription.request"),
                    "invalid_subscription_id",
                    "Subscription IDs are assigned by the host in Modern mode",
                );
                return;
            }
            let Ok(ctx) =
                state
                    .delivery
                    .request_context(source_id, Some(req.request_id.clone()), None)
            else {
                return;
            };
            let requested = if ownership == SubscriptionOwnership::Legacy {
                client_subscription_id
            } else {
                None
            };
            let want_usage_updates = req
                .events
                .contains(&SessionEventSubscription::StatusUsageReportChanged);
            let want_config_updates = req
                .events
                .contains(&SessionEventSubscription::StatusDaemonConfigChanged);
            let forward_cancel = CancellationToken::new();
            let on_release_cancel = forward_cancel.clone();
            match state.delivery.begin_subscription(
                &ctx,
                "session-events",
                requested,
                Some("session-events"),
                Arc::new(|| true),
                Arc::new(move || on_release_cancel.cancel()),
            ) {
                Ok(sub) => {
                    if want_usage_updates {
                        let mut rx = state.usage.subscribe();
                        let sender_sub = sender.clone();
                        let stop = forward_cancel.clone();
                        let sub_stop = session_cancel.clone();
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    _ = stop.cancelled() => break,
                                    _ = sub_stop.cancelled() => break,
                                    res = rx.recv() => {
                                        match res {
                                            Ok(report) => {
                                                let mut extra = serde_json::Map::new();
                                                if let Ok(val) = serde_json::to_value(&report) {
                                                    extra.insert("report".to_owned(), val);
                                                }
                                                send_session_outbound(
                                                    &sender_sub,
                                                    &DaemonOutbound::Status {
                                                        payload: StatusPayload {
                                                            status: "usage_report_changed".to_owned(),
                                                            extra,
                                                        },
                                                    },
                                                );
                                            }
                                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                        }
                                    }
                                }
                            }
                        });
                    }
                    if want_config_updates {
                        let mut rx = state.daemon_config.subscribe();
                        let sender_sub = sender.clone();
                        let stop = forward_cancel;
                        let sub_stop = session_cancel.clone();
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    _ = stop.cancelled() => break,
                                    _ = sub_stop.cancelled() => break,
                                    res = rx.recv() => {
                                        match res {
                                            Ok(config) => {
                                                let mut extra = serde_json::Map::new();
                                                extra.insert("config".to_owned(), config);
                                                send_session_outbound(
                                                    &sender_sub,
                                                    &DaemonOutbound::Status {
                                                        payload: StatusPayload {
                                                            status: "daemon_config_changed".to_owned(),
                                                            extra,
                                                        },
                                                    },
                                                );
                                            }
                                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                        }
                                    }
                                }
                            }
                        });
                    }
                    let resp = DaemonOutbound::SessionEventsSetSubscriptionResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "subscriptionId": sub.response_id(),
                        }),
                    };
                    send_session_outbound(sender, &resp);
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("session.events.set_subscription.request"),
                        "invalid_subscription_id",
                        &err.to_string(),
                    );
                }
            }
        }
        DaemonInbound::DiagnosticsRequest(req) => {
            let payload =
                crate::diagnostics::build_redacted_diagnostics(&req.request_id, state).await;
            send_session_outbound(sender, &DaemonOutbound::DiagnosticsResponse { payload });
        }
        DaemonInbound::GetDaemonConfigRequest(req) => {
            let config = state.daemon_config.get();
            let resp = DaemonOutbound::GetDaemonConfigResponse {
                payload: json!({
                    "requestId": req.request_id,
                    "config": config,
                }),
            };
            send_session_outbound(sender, &resp);
        }
        DaemonInbound::SetDaemonConfigRequest(req) => {
            match state.daemon_config.apply_patch(&req.config) {
                Ok(config) => {
                    state.usage.notify_config_changed();
                    let resp = DaemonOutbound::SetDaemonConfigResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "config": config,
                        }),
                    };
                    send_session_outbound(sender, &resp);
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("set_daemon_config_request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        DaemonInbound::ClientHeartbeat(hb) => {
            if let Err(err) = state.notifications.record_heartbeat(
                source_id,
                &hb,
                crate::notifications::now_epoch_ms(),
            ) {
                send_rpc_error(
                    sender,
                    "",
                    Some("client_heartbeat"),
                    err.code(),
                    &err.to_string(),
                );
            }
        }
        DaemonInbound::RegisterPushToken(req) => {
            if let Err(err) = state.notifications.register_push_token(
                &req.token,
                &caller.account_id,
                req.preferences.as_ref(),
            ) {
                send_rpc_error(
                    sender,
                    "",
                    Some("register_push_token"),
                    err.code(),
                    &err.to_string(),
                );
            }
        }
        DaemonInbound::PushUnregisterRequest(req) => {
            let is_admin = authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::AccessManage,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::DaemonManage,
                &crate::authorization::ResourceTarget::Global,
            );
            match state.notifications.unregister_push_token(
                &req.token,
                &caller.account_id,
                is_admin,
            ) {
                Ok(_) => {
                    send_session_outbound(
                        sender,
                        &DaemonOutbound::PushUnregisterResponse {
                            payload: RequestIdOnly {
                                request_id: req.request_id,
                            },
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("push.unregister.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        DaemonInbound::DaemonGetStatusRequest(req) => {
            let listen_status = if req.force_refresh == Some(true) {
                state.listener_manager.refresh_status(None).await
            } else {
                state.listener_manager.status(None)
            };
            let relay_status = state.relay_controller().ok().map(|rc| rc.status());
            let main_listen = state.listener_manager.main_addr().map(|a| a.to_string());
            let payload = json!({
                "requestId": req.request_id,
                "serverId": state.access.server_id(),
                "version": env!("CARGO_PKG_VERSION"),
                "pid": state.worker_pid(),
                "startedAt": state.started_at,
                "listen": main_listen,
                "desktopManaged": state.is_desktop_managed(),
                "relay": relay_status,
                "tailscale": listen_status.tailscale,
                "extraListeners": listen_status.extra_listeners,
                "passwordConfigured": state.access.has_host_password(),
                "passwordManagedByEnv": false,
                "providers": [],
            });
            send_session_outbound(sender, &DaemonOutbound::DaemonGetStatusResponse { payload });
        }
        DaemonInbound::DaemonTailscaleSetRequest(req) => {
            let confirmed = req.confirmed == Some(true);
            match state
                .listener_manager
                .set_tailscale_enabled(req.enabled, None, confirmed)
                .await
            {
                Ok(res) => {
                    send_session_outbound(
                        sender,
                        &DaemonOutbound::DaemonTailscaleSetResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "tailscale": res.tailscale,
                                "confirmationRequired": res.confirmation_required,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("daemon.tailscale.set.request"),
                        "tailscale_error",
                        &err,
                    );
                }
            }
        }
        DaemonInbound::DaemonClientsListRequest(req) => {
            let include_internal = req.include_internal == Some(true);
            let sessions = state.active_sessions.list_sessions(include_internal);
            if req.observe != Some(true) {
                send_session_outbound(
                    sender,
                    &DaemonOutbound::DaemonClientsListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "sessions": sessions,
                        }),
                    },
                );
            } else {
                let forward_cancel = CancellationToken::new();
                let on_release_cancel = forward_cancel.clone();
                let Ok(ctx) =
                    state
                        .delivery
                        .request_context(source_id, Some(req.request_id.clone()), None)
                else {
                    return;
                };
                match state.delivery.begin_subscription(
                    &ctx,
                    "daemon-clients",
                    None,
                    None,
                    Arc::new(|| true),
                    Arc::new(move || on_release_cancel.cancel()),
                ) {
                    Ok(sub) => {
                        let sub_id = sub.response_id().to_owned();
                        let mut rx = state.active_sessions.subscribe_changes();
                        let sender_sub = sender.clone();
                        let state_sub = Arc::clone(state);
                        let sub_stop = session_cancel.clone();
                        let sub_id_fwd = sub_id.clone();
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    _ = forward_cancel.cancelled() => break,
                                    _ = sub_stop.cancelled() => break,
                                    res = rx.recv() => match res {
                                        Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                            let updated = state_sub.active_sessions.list_sessions(include_internal);
                                            send_session_outbound(
                                                &sender_sub,
                                                &DaemonOutbound::DaemonClientsChanged {
                                                    payload: json!({
                                                        "subscriptionId": sub_id_fwd,
                                                        "sessions": updated,
                                                    }),
                                                },
                                            );
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                    }
                                }
                            }
                        });
                        send_session_outbound(
                            sender,
                            &DaemonOutbound::DaemonClientsListResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "subscriptionId": sub_id,
                                    "sessions": sessions,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("daemon.clients.list.request"),
                            "invalid_subscription_id",
                            &err.to_string(),
                        );
                    }
                }
            }
        }
        DaemonInbound::DaemonAuthPasswordSetRequest(req) => {
            let is_local_owner = caller.account_id == "owner"
                && matches!(
                    session_token.map(|t| &t.kind),
                    Some(crate::access::AdmissionSessionKind::LocalOwnerIpc)
                        | Some(crate::access::AdmissionSessionKind::OpenMode)
                );
            match state
                .access
                .set_host_password(
                    is_local_owner,
                    caller.credential_id.as_deref(),
                    req.password.as_deref(),
                    &state.active_sessions,
                )
                .await
            {
                Ok(evicted) => {
                    send_session_outbound(
                        sender,
                        &DaemonOutbound::DaemonAuthPasswordSetResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "passwordConfigured": req.password.is_some(),
                                "disconnectedSessionCount": evicted,
                                "enrolledCredentialId": caller.credential_id,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("daemon.auth.password.set.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        DaemonInbound::RestartServerRequest(req) => {
            let kill_terminals = req.kill_terminals == Some(true);
            let keep_terminals = !kill_terminals;
            let reason = req
                .reason
                .clone()
                .unwrap_or_else(|| "settings_daemon_restart".to_owned());
            let Some(ipc_endpoint) = state.supervisor_ipc() else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("restart_server_request"),
                    "restart_unavailable",
                    "Daemon is not running under a supervisor that supports restart",
                );
                return;
            };
            let mut extra = serde_json::Map::new();
            extra.insert("requestId".to_owned(), json!(req.request_id));
            extra.insert("keepTerminals".to_owned(), json!(keep_terminals));
            send_session_outbound(
                sender,
                &DaemonOutbound::Status {
                    payload: StatusPayload {
                        status: "server_restarting".to_owned(),
                        extra,
                    },
                },
            );
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(mut stream) =
                        crate::ipc::connect_ipc(&ipc_endpoint, Duration::from_secs(5))
                    {
                        let _ = stream.write_json(&crate::ipc::ControlRequest::Reload {
                            reason: Some(reason),
                            keep_terminals,
                        });
                    }
                })
                .await;
            });
        }
        other => {
            send_rpc_error(
                sender,
                request_id.unwrap_or(""),
                Some(other.wire_type()),
                "not_implemented",
                "Operation not implemented",
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_browser_automation_message(
    inner: BrowserAutomationInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<&str>,
    parsed_json: &Value,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match inner {
        BrowserAutomationInbound::HostRegisterRequest(req) => {
            let host_window = parsed_json
                .get("hostWindow")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let workspace_id = parsed_json
                .get("workspaceId")
                .or_else(|| parsed_json.get("workspace"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let req_id = req.request_id.clone();
            match state.browser_tools.register_host(
                source_id,
                ownership,
                client_subscription_id,
                req,
                host_window,
                workspace_id,
                &state.delivery,
                sender.as_sink(),
            ) {
                Ok(resp) => {
                    send_session_json(
                        sender,
                        &BrowserAutomationOutbound::HostRegisterResponse(resp),
                    );
                }
                Err(err) => {
                    send_rpc_error(
                        sender,
                        &req_id,
                        Some("browser.host.register.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        BrowserAutomationInbound::ExecuteResponse { payload } => {
            let _ = state.browser_tools.complete_execute(source_id, payload);
        }
    }
}

pub(crate) async fn handle_voice_speech_message(
    inner: VoiceSpeechInbound,
    source_id: SourceId,
    _ownership: SubscriptionOwnership,
    _client_subscription_id: Option<&str>,
    request_id: Option<&str>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match inner {
        VoiceSpeechInbound::SpeechLocalModelsListRequest(req) => {
            let models = state.speech.models.list();
            send_session_json(
                sender,
                &VoiceSpeechOutbound::SpeechLocalModelsListResponse {
                    payload: SpeechLocalModelsListResponsePayload {
                        request_id: req.request_id,
                        models,
                        error: None,
                    },
                },
            );
        }
        VoiceSpeechInbound::SpeechLocalModelsDownloadRequest(req) => {
            let req_id = req.request_id.clone();
            let model_id = req.model_id.clone();
            let models = Arc::clone(&state.speech.models);
            let result = tokio::task::spawn_blocking(move || models.download(&model_id)).await;
            match result {
                Ok(Ok(model)) => {
                    send_session_json(
                        sender,
                        &VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
                            payload: SpeechLocalModelDownloadResponsePayload {
                                request_id: req_id,
                                model_id: req.model_id,
                                ok: true,
                                model: Some(model),
                                error: None,
                            },
                        },
                    );
                }
                Ok(Err(err))
                    if matches!(
                        err,
                        crate::speech::models::SpeechModelError::InvalidModelId(_)
                            | crate::speech::models::SpeechModelError::PathTraversal
                    ) =>
                {
                    send_rpc_error(
                        sender,
                        &req_id,
                        Some("speech.local_models.download.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
                Ok(Err(err)) => {
                    send_session_json(
                        sender,
                        &VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
                            payload: SpeechLocalModelDownloadResponsePayload {
                                request_id: req_id,
                                model_id: req.model_id,
                                ok: false,
                                model: None,
                                error: Some(err.to_string()),
                            },
                        },
                    );
                }
                Err(join_err) => {
                    send_rpc_error(
                        sender,
                        &req_id,
                        Some("speech.local_models.download.request"),
                        "internal_error",
                        &format!("model download task failed: {join_err}"),
                    );
                }
            }
        }
        VoiceSpeechInbound::SpeechLocalModelsDeleteRequest(req) => {
            let req_id = req.request_id.clone();
            let model_id = req.model_id.clone();
            let models = Arc::clone(&state.speech.models);
            let result = tokio::task::spawn_blocking(move || models.delete(&model_id)).await;
            match result {
                Ok(Ok(())) => {
                    send_session_json(
                        sender,
                        &VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
                            payload: SpeechLocalModelDeleteResponsePayload {
                                request_id: req_id,
                                model_id: req.model_id,
                                ok: true,
                                error: None,
                            },
                        },
                    );
                }
                Ok(Err(err))
                    if matches!(
                        err,
                        crate::speech::models::SpeechModelError::InvalidModelId(_)
                            | crate::speech::models::SpeechModelError::PathTraversal
                    ) =>
                {
                    send_rpc_error(
                        sender,
                        &req_id,
                        Some("speech.local_models.delete.request"),
                        err.code(),
                        &err.to_string(),
                    );
                }
                Ok(Err(err)) => {
                    send_session_json(
                        sender,
                        &VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
                            payload: SpeechLocalModelDeleteResponsePayload {
                                request_id: req_id,
                                model_id: req.model_id,
                                ok: false,
                                error: Some(err.to_string()),
                            },
                        },
                    );
                }
                Err(join_err) => {
                    send_rpc_error(
                        sender,
                        &req_id,
                        Some("speech.local_models.delete.request"),
                        "internal_error",
                        &format!("model delete task failed: {join_err}"),
                    );
                }
            }
        }
        msg @ (VoiceSpeechInbound::DictationStreamStart(_)
        | VoiceSpeechInbound::DictationStreamChunk(_)
        | VoiceSpeechInbound::DictationStreamFinish(_)
        | VoiceSpeechInbound::DictationStreamCancel(_)) => {
            let sender_sink = sender.clone();
            let sink: crate::speech::dictation::DictationEventSink = Arc::new(move |out| {
                send_session_json(&sender_sink, &out);
            });
            let _ = crate::speech::dictation::handle_dictation_inbound(
                msg,
                source_id,
                Arc::clone(&state.speech.dictation),
                sink,
            )
            .await;
        }
        other => {
            if let Err(unhandled) =
                handle_voice_inbound(other, source_id, request_id, state, &sender.as_sink()).await
            {
                send_rpc_error(
                    sender,
                    request_id.unwrap_or(""),
                    Some(unhandled.wire_type()),
                    "not_implemented",
                    "Voice/dictation RPC not implemented yet",
                );
            }
        }
    }
}

/// Dispatches Realtime Voice inbound messages (`SetVoiceMode`, `VoiceAudioChunk`, `AudioPlayed`,
/// `AbortRequest`) from `ws_rpc`. Returns `Err(msg)` for variants handled elsewhere.
pub async fn handle_voice_inbound(
    msg: VoiceSpeechInbound,
    source_id: SourceId,
    request_id: Option<&str>,
    state: &Arc<SharedDaemonState>,
    sender: &Arc<dyn SessionFrameSink>,
) -> Result<(), VoiceSpeechInbound> {
    match msg {
        VoiceSpeechInbound::SetVoiceMode(req) => {
            state
                .speech
                .voice
                .set_voice_mode(
                    source_id,
                    req,
                    &state.speech,
                    &state.agents,
                    &state.lyrel_home,
                    &**sender,
                )
                .await;
            Ok(())
        }
        VoiceSpeechInbound::VoiceAudioChunk(req) => {
            if let Err((code, message)) = state
                .speech
                .voice
                .handle_audio_chunk(source_id, req, &state.speech, &state.agents, sender)
                .await
            {
                send_voice_rpc_error(
                    &**sender,
                    request_id.unwrap_or(""),
                    "voice_audio_chunk",
                    code,
                    &message,
                );
            }
            Ok(())
        }
        VoiceSpeechInbound::AudioPlayed(req) => {
            state
                .speech
                .voice
                .handle_audio_played(source_id, req, &**sender);
            Ok(())
        }
        VoiceSpeechInbound::AbortRequest => {
            state.speech.voice.handle_abort(source_id, &**sender);
            Ok(())
        }
        other => Err(other),
    }
}

fn send_voice_rpc_error(
    sender: &dyn SessionFrameSink,
    request_id: &str,
    request_type: &str,
    code: &str,
    message: &str,
) {
    let envelope: Value = json!({
        "type": "session",
        "message": {
            "type": "rpc_error",
            "payload": {
                "requestId": request_id,
                "requestType": request_type,
                "code": code,
                "error": message,
            }
        }
    });
    let _ = send_sink_json(sender, &envelope);
}

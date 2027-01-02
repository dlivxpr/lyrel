//! Ed25519 challenge-response handshake, 5-step session admission, and `server_info` emission.

use std::sync::Arc;

use lyrel_protocol::capabilities::{
    ClientCapabilities, NegotiatedSessionCaps, ServerCapabilities, SessionCapsBinding,
    SourceSocketId, SubscriptionOwnership, TransportLocality, VoiceCapabilities,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::{
    WsHelloAuth, WsHelloDevice, WsHelloMessage, WsInboundEnvelope, WsOutboundEnvelope,
    decode_inbound_envelope,
};
use lyrel_protocol::frame_transport::FRAME_CODEC_DEFLATE_RAW;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::daemon::{DaemonOutbound, StatusPayload};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::access::AccessCallerContext;
use super::agent_event_forwarder::spawn_agent_event_forwarder;
use super::dispatcher::handle_session_message;
use super::git_checkout::spawn_checkout_status_forwarder;
use super::outbound_sender::{OutboundSender, default_server_features, send_session_outbound};
use super::plugins::spawn_plugin_notification_forwarder;
use super::session_loop::{FrameOutcome, SocketLease};
use super::terminals::{TerminalWsState, spawn_terminal_event_forwarder};
use super::workflows::spawn_workflow_event_forwarder;
use super::workspaces::{spawn_script_status_forwarder, spawn_workspace_update_forwarder};
use crate::access::{
    AccessTransport, ActiveSessionToken, AdmissionDecision, HelloRejectionSpec, SessionAdmission,
    close_reason_for_hello_rejection, format_hello_rejected_frame,
};
use crate::authorization::{AuthorizationService, SessionAuthorization};
use crate::connected_hosts::{
    HostLinkEndpoint, RoutedSessionContext, compute_routed_source_id, intersect_permissions,
};
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::owned_subscriptions::SourceId;

pub(crate) struct PendingChallenge {
    hello: WsHelloMessage,
    nonce: String,
    device: WsHelloDevice,
    caps: NegotiatedSessionCaps,
}

pub(crate) enum HandshakeState {
    AwaitingHello,
    AwaitingProof(Box<PendingChallenge>),
    Admitted {
        caps: NegotiatedSessionCaps,
        authz: SessionAuthorization,
        caller: Box<AccessCallerContext>,
        routed_source_id: Option<String>,
    },
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_text_envelope(
    text: &str,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    authz_service: &AuthorizationService,
    sender: &OutboundSender,
    lease: &SocketLease,
    caps_binding: &mut SessionCapsBinding,
    handshake: &mut HandshakeState,
    active_session_token: &mut Option<ActiveSessionToken>,
    event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    script_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_ws_state: &mut Option<Arc<TerminalWsState>>,
    link_endpoint: &mut Option<Arc<HostLinkEndpoint>>,
    routed_ctx: Option<&RoutedSessionContext>,
    timing: &ServerTimingConfig,
    shutdown: &CancellationToken,
    transport_kind: AccessTransport,
) -> Result<(), FrameOutcome> {
    let envelope = decode_inbound_envelope(text).map_err(|err| {
        FrameOutcome::Close(
            DaemonCloseCode::ProtocolError.code(),
            format!("Invalid envelope: {err}"),
        )
    })?;

    match envelope {
        WsInboundEnvelope::Ping => {
            // Top-level payloadless ping claims and renews the physical keepalive lease.
            lease.claim_and_renew();
            let _ = sender.send_json(&WsOutboundEnvelope::Pong);
            Ok(())
        }
        WsInboundEnvelope::RecordingState(_) => Ok(()),
        WsInboundEnvelope::TunnelHello(_) => Err(FrameOutcome::Close(
            DaemonCloseCode::PolicyViolation.code(),
            "Tunnel handshake not supported on /ws".to_owned(),
        )),
        WsInboundEnvelope::Hello(hello) => {
            if !matches!(handshake, HandshakeState::AwaitingHello) {
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::ProtocolError.code(),
                    "Duplicate hello / renegotiation forbidden".to_owned(),
                ));
            }

            let server_features = default_server_features();
            let client_caps = hello
                .capabilities
                .clone()
                .unwrap_or_else(ClientCapabilities::default);
            let locality = if routed_ctx.is_some() || transport_kind == AccessTransport::Relay {
                TransportLocality::Remote
            } else {
                TransportLocality::Local
            };
            let caps = NegotiatedSessionCaps::negotiate(
                SourceSocketId(source_id.get()),
                locality,
                &client_caps,
                &server_features,
                &[FRAME_CODEC_DEFLATE_RAW],
                None,
            );
            caps_binding.bind_once(caps.clone()).map_err(|_| {
                FrameOutcome::Close(
                    DaemonCloseCode::ProtocolError.code(),
                    "Capabilities already negotiated".to_owned(),
                )
            })?;

            // Validate protocol version first.
            if hello.protocol_version != WS_PROTOCOL_VERSION as i64 {
                let spec = HelloRejectionSpec {
                    reason: "incompatible_protocol".to_owned(),
                    accepts: Vec::new(),
                    message: Some(format!(
                        "Expected protocol version {WS_PROTOCOL_VERSION}, got {}",
                        hello.protocol_version
                    )),
                    action: None,
                };
                if let Some(frame) = format_hello_rejected_frame(
                    caps.hello_rejection_mode(),
                    hello.auth.is_some(),
                    &spec,
                ) {
                    let _ = sender.send_json(&WsOutboundEnvelope::HelloRejected(frame));
                }
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::IncompatibleProtocol.code(),
                    DaemonCloseCode::IncompatibleProtocol.reason().to_owned(),
                ));
            }

            // Routed virtual host sessions already authenticated on their parent physical link:
            // admit strictly under `parent_permissions ∩ hello.session_permissions` and preserve
            // `route:<principal>:<serverId>:<producer>` provenance.
            if let Some(rctx) = routed_ctx {
                if crate::access::is_reserved_plugin_principal(&rctx.parent_principal_id)
                    || crate::access::is_reserved_plugin_principal(&hello.client_id)
                {
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::DaemonAuthFailed.code(),
                        "Reserved 'plugin:<id>' identity cannot connect as a routed session"
                            .to_owned(),
                    ));
                }
                let effective_perms = match hello.session_permissions.as_deref() {
                    Some(requested) => intersect_permissions(&rctx.parent_permissions, requested),
                    None => rctx.parent_permissions.clone(),
                };
                let routed_source =
                    compute_routed_source_id(rctx, hello.producer.as_ref(), &hello.client_id);
                let routed_kind = match rctx.parent_credential_id.clone() {
                    Some(credential_id) => {
                        crate::access::AdmissionSessionKind::DeviceCredential { credential_id }
                    }
                    None => crate::access::AdmissionSessionKind::LocalOwnerIpc,
                };
                let admission = SessionAdmission {
                    account_id: rctx.parent_principal_id.clone(),
                    account_label: format!("routed:{}", rctx.parent_principal_id),
                    permissions: effective_perms,
                    kind: routed_kind,
                };
                state
                    .delivery
                    .attach(source_id, caps.subscription_ownership())
                    .map_err(|err| {
                        FrameOutcome::Close(DaemonCloseCode::ProtocolError.code(), err.to_string())
                    })?;
                let token = state.active_sessions.register_routed_session(
                    admission.account_id.clone(),
                    admission.kind.clone(),
                    transport_kind,
                );
                *active_session_token = Some(token.clone());
                let caller = AccessCallerContext {
                    account_id: admission.account_id.clone(),
                    account_label: admission.account_label.clone(),
                    session_id: token.public_session_id.clone(),
                    credential_id: rctx.parent_credential_id.clone(),
                    is_hub_session: false,
                };
                let authz = SessionAuthorization::from_permissions(admission.permissions.clone());
                send_server_info(
                    sender,
                    ServerInfoParams {
                        server_id: state.access.server_id(),
                        session_id: &token.public_session_id,
                        admission: &admission,
                        caps: &caps,
                        voice_caps: state.speech.capabilities(),
                        desktop_managed: state.is_desktop_managed(),
                        password_configured: state.access.has_host_password(),
                        current_credential_id: token.credential_id(),
                    },
                );
                let tws = Arc::new(TerminalWsState::new(source_id, caps.terminal_replay_mode()));
                *terminal_ws_state = Some(tws);
                *handshake = HandshakeState::Admitted {
                    caps,
                    authz,
                    caller: Box::new(caller),
                    routed_source_id: Some(routed_source),
                };
                return Ok(());
            }

            // All network & relay connections (including 127.0.0.1) carrying a device key
            // MUST complete the Ed25519 challenge before running the 5-step admission check.
            let has_plugin_auth = matches!(hello.auth, Some(WsHelloAuth::Plugin { .. }));
            if let Some(device) = hello.device.clone()
                && !has_plugin_auth
            {
                let challenge = state.access.create_challenge().map_err(|_| {
                    FrameOutcome::Close(
                        DaemonCloseCode::InternalError.code(),
                        DaemonCloseCode::InternalError.reason().to_owned(),
                    )
                })?;
                let nonce = challenge.nonce.clone();
                let _ = sender.send_json(&WsOutboundEnvelope::HelloChallenge(challenge));
                *handshake = HandshakeState::AwaitingProof(Box::new(PendingChallenge {
                    hello: *hello,
                    nonce,
                    device,
                    caps,
                }));
                return Ok(());
            }

            finalize_admission(
                source_id,
                state,
                sender,
                &hello,
                None,
                caps,
                transport_kind,
                handshake,
                active_session_token,
                event_forwarder,
                terminal_event_forwarder,
                script_event_forwarder,
                terminal_ws_state,
            )
            .await
        }
        WsInboundEnvelope::HelloProof(proof) => {
            let pending = match std::mem::replace(handshake, HandshakeState::AwaitingHello) {
                HandshakeState::AwaitingProof(p) => p,
                other => {
                    *handshake = other;
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::InvalidHello.code(),
                        "Unexpected hello.proof frame".to_owned(),
                    ));
                }
            };
            if let Err(err) = state.access.verify_challenge_proof(
                &pending.nonce,
                &pending.device.public_key_b64,
                &proof.signature_b64,
            ) {
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::DaemonAuthFailed.code(),
                    format!("Device proof verification failed: {err}"),
                ));
            }
            finalize_admission(
                source_id,
                state,
                sender,
                &pending.hello,
                Some(&pending.device),
                pending.caps,
                transport_kind,
                handshake,
                active_session_token,
                event_forwarder,
                terminal_event_forwarder,
                script_event_forwarder,
                terminal_ws_state,
            )
            .await
        }
        WsInboundEnvelope::Session { message } => {
            let (ownership, authz, caller, routed_source_id) = match handshake {
                HandshakeState::Admitted {
                    caps,
                    authz,
                    caller,
                    routed_source_id,
                } => (
                    caps.subscription_ownership(),
                    authz,
                    &**caller,
                    routed_source_id.as_deref(),
                ),
                _ => {
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::InvalidHello.code(),
                        "Session message received before admission".to_owned(),
                    ));
                }
            };
            let session_cancel = active_session_token
                .as_ref()
                .map(|t| t.cancel.clone())
                .unwrap_or_default();
            handle_session_message(
                source_id,
                ownership,
                authz,
                caller,
                routed_source_id,
                routed_ctx.is_some(),
                transport_kind,
                active_session_token.as_ref(),
                &session_cancel,
                authz_service,
                state,
                sender,
                terminal_ws_state.as_ref(),
                link_endpoint,
                *timing,
                shutdown,
                &message,
            )
            .await;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_admission(
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    hello: &WsHelloMessage,
    proven_device: Option<&WsHelloDevice>,
    caps: NegotiatedSessionCaps,
    transport_kind: AccessTransport,
    handshake: &mut HandshakeState,
    active_session_token: &mut Option<ActiveSessionToken>,
    event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    script_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_ws_state: &mut Option<Arc<TerminalWsState>>,
) -> Result<(), FrameOutcome> {
    match state
        .access
        .admit_network_hello(hello, transport_kind, proven_device)
        .await
    {
        AdmissionDecision::Throttled => Err(FrameOutcome::Close(
            DaemonCloseCode::TryAgainLater.code(),
            "Too many password attempts".to_owned(),
        )),
        AdmissionDecision::Rejected(spec) => {
            if let Some(frame) = format_hello_rejected_frame(
                caps.hello_rejection_mode(),
                hello.auth.is_some(),
                &spec,
            ) {
                let _ = sender.send_json(&WsOutboundEnvelope::HelloRejected(frame));
            }
            let close_code = if spec.reason == "incompatible_protocol" {
                DaemonCloseCode::IncompatibleProtocol.code()
            } else {
                DaemonCloseCode::DaemonAuthFailed.code()
            };
            Err(FrameOutcome::Close(
                close_code,
                close_reason_for_hello_rejection(&spec.reason).to_owned(),
            ))
        }
        AdmissionDecision::Admitted(admission) => {
            state
                .delivery
                .attach(source_id, caps.subscription_ownership())
                .map_err(|err| {
                    FrameOutcome::Close(DaemonCloseCode::ProtocolError.code(), err.to_string())
                })?;

            let token = state.active_sessions.register_session(
                admission.account_id.clone(),
                admission.kind.clone(),
                transport_kind,
            );
            let client_meta = crate::access::SessionClientMetadata {
                client_id: hello.client_id.clone(),
                client_type: match hello.client_type {
                    lyrel_protocol::envelope::WsClientType::Mobile => "mobile",
                    lyrel_protocol::envelope::WsClientType::Browser => "browser",
                    lyrel_protocol::envelope::WsClientType::Cli => "cli",
                    lyrel_protocol::envelope::WsClientType::Mcp => "mcp",
                    lyrel_protocol::envelope::WsClientType::Hub => "hub",
                }
                .to_owned(),
                name: hello.client_info.as_ref().and_then(|i| i.name.clone()),
                platform: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.platform)
                    .map(|p| {
                        match p {
                            lyrel_protocol::envelope::HelloClientPlatform::Macos => "macos",
                            lyrel_protocol::envelope::HelloClientPlatform::Linux => "linux",
                            lyrel_protocol::envelope::HelloClientPlatform::Windows => "windows",
                            lyrel_protocol::envelope::HelloClientPlatform::Ios => "ios",
                            lyrel_protocol::envelope::HelloClientPlatform::Android => "android",
                            lyrel_protocol::envelope::HelloClientPlatform::Web => "web",
                            lyrel_protocol::envelope::HelloClientPlatform::Unknown => "unknown",
                        }
                        .to_owned()
                    }),
                app_kind: hello.client_info.as_ref().and_then(|i| i.app_kind.clone()),
                app_version: None,
                os_name: hello.client_info.as_ref().and_then(|i| i.os_name.clone()),
                device_model: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.device_model.clone()),
                browser_name: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.browser_name.clone()),
                remote_ip: None,
                transport: match transport_kind {
                    AccessTransport::Relay => "relay",
                    AccessTransport::Direct => "direct",
                }
                .to_owned(),
                auth_method: Some(
                    match &admission.kind {
                        crate::access::AdmissionSessionKind::OpenMode => "open",
                        crate::access::AdmissionSessionKind::PasswordOnly => "password",
                        crate::access::AdmissionSessionKind::DeviceCredential { .. } => "device",
                        crate::access::AdmissionSessionKind::Plugin { .. } => "plugin",
                        crate::access::AdmissionSessionKind::LocalOwnerIpc => "local",
                    }
                    .to_owned(),
                ),
                connected_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                permissions: admission.permissions.clone(),
                internal: matches!(
                    hello.client_type,
                    lyrel_protocol::envelope::WsClientType::Hub
                ),
                via_session_id: None,
            };
            state
                .active_sessions
                .set_client_metadata(token.session_id, client_meta);
            *active_session_token = Some(token.clone());
            let caller = AccessCallerContext {
                account_id: admission.account_id.clone(),
                account_label: admission.account_label.clone(),
                session_id: token.public_session_id.clone(),
                credential_id: token.credential_id().map(ToOwned::to_owned),
                is_hub_session: crate::hub_controller::is_hub_principal(&admission.account_id),
            };
            let authz = SessionAuthorization::from_permissions(admission.permissions.clone());
            send_server_info(
                sender,
                ServerInfoParams {
                    server_id: state.access.server_id(),
                    session_id: &token.public_session_id,
                    admission: &admission,
                    caps: &caps,
                    voice_caps: state.speech.capabilities(),
                    desktop_managed: state.is_desktop_managed(),
                    password_configured: state.access.has_host_password(),
                    current_credential_id: token.credential_id(),
                },
            );

            // Spawn live agent event forwarder only for sessions holding workspace read access.
            if event_forwarder.is_none()
                && (authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                ) || authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::HubExecute,
                    &crate::authorization::ResourceTarget::Global,
                ))
            {
                *event_forwarder = Some(spawn_agent_event_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            let tws = Arc::new(TerminalWsState::new(source_id, caps.terminal_replay_mode()));
            if terminal_event_forwarder.is_none()
                && authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                )
            {
                *terminal_event_forwarder = Some(spawn_terminal_event_forwarder(
                    Arc::clone(state),
                    Arc::clone(&tws),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if script_event_forwarder.is_none()
                && authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                )
            {
                *script_event_forwarder = Some(spawn_script_status_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
                drop(spawn_checkout_status_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::HubExecute,
                &crate::authorization::ResourceTarget::Global,
            ) {
                drop(spawn_workspace_update_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::DaemonRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::AutomationManage,
                &crate::authorization::ResourceTarget::Global,
            ) {
                drop(spawn_workflow_event_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            let can_receive_notifications = AuthorizationService::new()
                .check_outbound(
                    &authz,
                    crate::authorization::OutboundOperation::PluginNotification,
                )
                .is_ok();
            state.notifications.attach_client(
                source_id,
                token.public_session_id.clone(),
                admission.account_id.clone(),
                sender.as_sink(),
                can_receive_notifications,
            );
            if can_receive_notifications {
                drop(spawn_plugin_notification_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            *terminal_ws_state = Some(tws);

            *handshake = HandshakeState::Admitted {
                caps,
                authz,
                caller: Box::new(caller),
                routed_source_id: None,
            };
            Ok(())
        }
    }
}

struct ServerInfoParams<'a> {
    server_id: &'a str,
    session_id: &'a str,
    admission: &'a SessionAdmission,
    caps: &'a NegotiatedSessionCaps,
    voice_caps: VoiceCapabilities,
    desktop_managed: bool,
    password_configured: bool,
    current_credential_id: Option<&'a str>,
}

fn send_server_info(sender: &OutboundSender, params: ServerInfoParams<'_>) {
    let mut extra = serde_json::Map::new();
    extra.insert("serverId".to_owned(), json!(params.server_id));
    extra.insert("sessionId".to_owned(), json!(params.session_id));
    extra.insert("version".to_owned(), json!(env!("CARGO_PKG_VERSION")));
    extra.insert("desktopManaged".to_owned(), json!(params.desktop_managed));
    extra.insert(
        "passwordConfigured".to_owned(),
        json!(params.password_configured),
    );
    extra.insert("passwordManagedByEnv".to_owned(), json!(false));
    if let Some(cid) = params.current_credential_id {
        extra.insert("currentCredentialId".to_owned(), json!(cid));
    }
    extra.insert("accountId".to_owned(), json!(params.admission.account_id));
    extra.insert(
        "accountLabel".to_owned(),
        json!(params.admission.account_label),
    );
    extra.insert(
        "permissions".to_owned(),
        json!(params.admission.permissions),
    );
    extra.insert(
        "subscriptionOwnership".to_owned(),
        json!(match params.caps.subscription_ownership() {
            SubscriptionOwnership::Modern => "modern",
            SubscriptionOwnership::Legacy => "legacy",
        }),
    );
    extra.insert(
        "features".to_owned(),
        serde_json::to_value(default_server_features()).unwrap_or_default(),
    );
    let server_caps = ServerCapabilities {
        voice: Some(params.voice_caps),
        ..ServerCapabilities::default()
    };
    extra.insert(
        "capabilities".to_owned(),
        serde_json::to_value(server_caps).unwrap_or_default(),
    );

    let msg = DaemonOutbound::Status {
        payload: StatusPayload {
            status: "server_info".to_owned(),
            extra,
        },
    };
    send_session_outbound(sender, &msg);
}

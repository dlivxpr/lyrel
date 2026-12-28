//! Session RPC dispatcher for the `Authentication` domain (`7` inbound / `9` outbound).
//!
//! Authorization (`DaemonRead` for `list_sources`; `DaemonManage` for `start`, `observe_attempt`,
//! `input`, `cancel`, `disconnect`, `revoke`) is enforced upstream by `AuthorizationService`.

use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::authentication::{
    AuthenticationAttemptUpdatePayload, AuthenticationCancelResponsePayload,
    AuthenticationDisconnectResponsePayload, AuthenticationInbound,
    AuthenticationInputResponsePayload, AuthenticationListSourcesResponsePayload,
    AuthenticationObserveAttemptResponsePayload, AuthenticationOutbound,
    AuthenticationRevokeResponsePayload, AuthenticationSourcesUpdatePayload,
    AuthenticationStartResponsePayload, AuthenticationWireError,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::ws_transport::{OutboundSender, send_session_json_pub};

/// Per-connection metadata passed into [`handle_authentication_message`].
pub(crate) struct AuthenticationRpcContext<'a> {
    /// Owning subscription source identifier.
    pub source_id: SourceId,
    /// Negotiated subscription ownership mode (`Modern` vs `Legacy`).
    pub ownership: SubscriptionOwnership,
    /// Optional legacy client-supplied subscription identifier.
    pub client_subscription_id: Option<String>,
    /// Server-observed locality (`!is_routed && transport_kind == AccessTransport::Direct`).
    ///
    /// Prevents relay or routed clients from spoofing `is_local_client: true`.
    pub server_is_local: bool,
    /// Cancellation token bound to the caller's session lifetime.
    pub session_cancel: &'a CancellationToken,
}

/// Dispatches all 7 inbound `Authentication` Session RPCs and streams `sources.update` /
/// `attempt.update` notifications bound to `owned_subscriptions`.
pub(crate) fn handle_authentication_message(
    msg: AuthenticationInbound,
    ctx: AuthenticationRpcContext<'_>,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) {
    match msg {
        AuthenticationInbound::ListSourcesRequest(req) => {
            let auth_sources = state.plugins.auth_sources();
            let sources = auth_sources.list_sources();
            let mut subscription_id = None;
            let mut error = None;

            if req.subscribe == Some(true) {
                match register_subscription(
                    &state,
                    ctx.source_id,
                    ctx.ownership,
                    &req.request_id,
                    ctx.client_subscription_id.as_deref(),
                    "authentication.sources",
                ) {
                    Ok((sub_id, sub_cancel)) => {
                        let mut rx = auth_sources.subscribe_sources();
                        let fwd_sender = sender.clone();
                        let fwd_session_cancel = ctx.session_cancel.clone();
                        let fwd_sub_id = sub_id.clone();
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    biased;
                                    _ = fwd_session_cancel.cancelled() => break,
                                    _ = sub_cancel.cancelled() => break,
                                    evt = rx.recv() => match evt {
                                        Ok(updated_sources) => {
                                            send_session_json_pub(
                                                &fwd_sender,
                                                &AuthenticationOutbound::SourcesUpdate {
                                                    payload: AuthenticationSourcesUpdatePayload {
                                                        subscription_id: Some(fwd_sub_id.clone()),
                                                        sources: updated_sources,
                                                    },
                                                },
                                            );
                                        }
                                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                        Err(broadcast::error::RecvError::Closed) => break,
                                    }
                                }
                            }
                        });
                        subscription_id = Some(sub_id);
                    }
                    Err(err) => {
                        error = Some(err);
                    }
                }
            }

            send_session_json_pub(
                &sender,
                &AuthenticationOutbound::ListSourcesResponse {
                    payload: AuthenticationListSourcesResponsePayload {
                        request_id: req.request_id,
                        sources,
                        subscription_id,
                        error,
                    },
                },
            );
        }
        AuthenticationInbound::StartRequest(req) => {
            // Intersect server-observed locality with any client hint so relay/routed callers
            // can never spoof `is_local_client: true` to bypass `requires_local_client`.
            let is_local_client = ctx.server_is_local && req.is_local_client.unwrap_or(true);
            let source_id = ctx.source_id;
            tokio::spawn(async move {
                let payload = match state
                    .plugins
                    .auth_sources()
                    .start(
                        Some(source_id),
                        &req.source_id,
                        &req.method_id,
                        is_local_client,
                    )
                    .await
                {
                    Ok(attempt) => AuthenticationStartResponsePayload {
                        request_id: req.request_id,
                        attempt: Some(attempt),
                        error: None,
                    },
                    Err(err) => AuthenticationStartResponsePayload {
                        request_id: req.request_id,
                        attempt: None,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &AuthenticationOutbound::StartResponse { payload });
            });
        }
        AuthenticationInbound::ObserveAttemptRequest(req) => {
            let auth_sources = state.plugins.auth_sources();
            let Some(attempt) = auth_sources.get_attempt(&req.attempt_id) else {
                send_session_json_pub(
                    &sender,
                    &AuthenticationOutbound::ObserveAttemptResponse {
                        payload: AuthenticationObserveAttemptResponsePayload {
                            request_id: req.request_id,
                            attempt: None,
                            subscription_id: None,
                            error: Some(AuthenticationWireError {
                                code: "attempt_not_found".to_owned(),
                                message: format!(
                                    "authentication attempt '{}' not found",
                                    req.attempt_id
                                ),
                                retryable: Some(false),
                            }),
                        },
                    },
                );
                return;
            };

            match register_subscription(
                &state,
                ctx.source_id,
                ctx.ownership,
                &req.request_id,
                ctx.client_subscription_id.as_deref(),
                "authentication.attempt",
            ) {
                Ok((sub_id, sub_cancel)) => {
                    let mut rx = auth_sources.subscribe_attempts();
                    let fwd_sender = sender.clone();
                    let fwd_session_cancel = ctx.session_cancel.clone();
                    let fwd_sub_id = sub_id.clone();
                    let target_attempt_id = req.attempt_id.clone();
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                biased;
                                _ = fwd_session_cancel.cancelled() => break,
                                _ = sub_cancel.cancelled() => break,
                                evt = rx.recv() => match evt {
                                    Ok(updated) if updated.id == target_attempt_id => {
                                        send_session_json_pub(
                                            &fwd_sender,
                                            &AuthenticationOutbound::AttemptUpdate {
                                                payload: AuthenticationAttemptUpdatePayload {
                                                    subscription_id: Some(fwd_sub_id.clone()),
                                                    attempt: updated,
                                                },
                                            },
                                        );
                                    }
                                    Ok(_) => continue,
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break,
                                }
                            }
                        }
                    });
                    send_session_json_pub(
                        &sender,
                        &AuthenticationOutbound::ObserveAttemptResponse {
                            payload: AuthenticationObserveAttemptResponsePayload {
                                request_id: req.request_id,
                                attempt: Some(attempt),
                                subscription_id: Some(sub_id),
                                error: None,
                            },
                        },
                    );
                }
                Err(err) => {
                    send_session_json_pub(
                        &sender,
                        &AuthenticationOutbound::ObserveAttemptResponse {
                            payload: AuthenticationObserveAttemptResponsePayload {
                                request_id: req.request_id,
                                attempt: Some(attempt),
                                subscription_id: None,
                                error: Some(err),
                            },
                        },
                    );
                }
            }
        }
        AuthenticationInbound::InputRequest(req) => {
            tokio::spawn(async move {
                // Never log `req.value` — it may carry a secret/API key/token.
                let payload = match state
                    .plugins
                    .auth_sources()
                    .input(&req.attempt_id, &req.prompt_id, &req.value)
                    .await
                {
                    Ok(attempt) => AuthenticationInputResponsePayload {
                        request_id: req.request_id,
                        attempt_id: req.attempt_id,
                        accepted: true,
                        attempt: Some(attempt),
                        error: None,
                    },
                    Err(err) => AuthenticationInputResponsePayload {
                        request_id: req.request_id,
                        attempt_id: req.attempt_id,
                        accepted: false,
                        attempt: None,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &AuthenticationOutbound::InputResponse { payload });
            });
        }
        AuthenticationInbound::CancelRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.auth_sources().cancel(&req.attempt_id).await {
                    Ok(cancelled) => AuthenticationCancelResponsePayload {
                        request_id: req.request_id,
                        attempt_id: req.attempt_id,
                        cancelled,
                        error: None,
                    },
                    Err(err) => AuthenticationCancelResponsePayload {
                        request_id: req.request_id,
                        attempt_id: req.attempt_id,
                        cancelled: false,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &AuthenticationOutbound::CancelResponse { payload });
            });
        }
        AuthenticationInbound::DisconnectRequest(req) => {
            tokio::spawn(async move {
                let payload = match state
                    .plugins
                    .auth_sources()
                    .disconnect(&req.source_id)
                    .await
                {
                    Ok(disconnected) => AuthenticationDisconnectResponsePayload {
                        request_id: req.request_id,
                        source_id: req.source_id,
                        disconnected,
                        error: None,
                    },
                    Err(err) => AuthenticationDisconnectResponsePayload {
                        request_id: req.request_id,
                        source_id: req.source_id,
                        disconnected: false,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(
                    &sender,
                    &AuthenticationOutbound::DisconnectResponse { payload },
                );
            });
        }
        AuthenticationInbound::RevokeRequest(req) => {
            tokio::spawn(async move {
                let payload = match state.plugins.auth_sources().revoke(&req.source_id).await {
                    Ok(revoked) => AuthenticationRevokeResponsePayload {
                        request_id: req.request_id,
                        source_id: req.source_id,
                        revoked,
                        error: None,
                    },
                    Err(err) => AuthenticationRevokeResponsePayload {
                        request_id: req.request_id,
                        source_id: req.source_id,
                        revoked: false,
                        error: Some(err.to_wire()),
                    },
                };
                send_session_json_pub(&sender, &AuthenticationOutbound::RevokeResponse { payload });
            });
        }
    }
}

fn register_subscription(
    state: &SharedDaemonState,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    request_id: &str,
    client_subscription_id: Option<&str>,
    kind: &'static str,
) -> Result<(String, CancellationToken), AuthenticationWireError> {
    let ctx = state
        .delivery
        .request_context(source_id, Some(request_id.to_owned()), None)
        .map_err(|err| AuthenticationWireError {
            code: "invalid_request_context".to_owned(),
            message: err.to_string(),
            retryable: Some(false),
        })?;
    let requested = if ownership == SubscriptionOwnership::Legacy {
        client_subscription_id
    } else {
        None
    };
    let sub_cancel = CancellationToken::new();
    let sub_cancel_release = sub_cancel.clone();
    let sub = state
        .delivery
        .begin_subscription(
            &ctx,
            kind,
            requested,
            Some(kind),
            Arc::new(|| true),
            Arc::new(move || sub_cancel_release.cancel()),
        )
        .map_err(|err| AuthenticationWireError {
            code: "invalid_subscription_id".to_owned(),
            message: err.to_string(),
            retryable: Some(false),
        })?;
    Ok((sub.response_id().to_owned(), sub_cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{
        AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
    };
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use crate::plugins::{AuthFuture, AuthSourceError, AuthenticationSourceBackend};
    use lyrel_plugin_sdk::extensions::AuthenticationSourceDescriptor;
    use lyrel_protocol::session::authentication::{
        AuthenticationAttempt, AuthenticationAttemptState, AuthenticationMethod,
        AuthenticationMethodKind, AuthenticationSourceStatus, AuthenticationStartRequest,
    };
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    struct LocalOnlyStubBackend;

    impl AuthenticationSourceBackend for LocalOnlyStubBackend {
        fn start<'a>(
            &'a self,
            source_id: &'a str,
            method_id: &'a str,
            is_local_client: bool,
        ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
            assert!(
                is_local_client,
                "backend must only receive verified local callers"
            );
            let source_id = source_id.to_owned();
            let method_id = method_id.to_owned();
            Box::pin(async move {
                Ok(AuthenticationAttempt {
                    id: "att_local_ok".to_owned(),
                    state: AuthenticationAttemptState::Waiting,
                    source_id: Some(source_id),
                    method_id: Some(method_id),
                    prompt: None,
                    message: None,
                    error: None,
                    updated_at: None,
                })
            })
        }

        fn input<'a>(
            &'a self,
            _source_id: &'a str,
            _attempt_id: &'a str,
            _prompt_id: &'a str,
            _value: &'a str,
        ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
            Box::pin(async { Err(AuthSourceError::new("unsupported", "unused")) })
        }

        fn cancel<'a>(
            &'a self,
            _source_id: &'a str,
            _attempt_id: &'a str,
        ) -> AuthFuture<'a, Result<(), AuthSourceError>> {
            Box::pin(async { Ok(()) })
        }

        fn disconnect<'a>(
            &'a self,
            _source_id: &'a str,
        ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
            Box::pin(async { Ok(AuthenticationSourceStatus::Disconnected) })
        }

        fn revoke<'a>(
            &'a self,
            _source_id: &'a str,
        ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
            Box::pin(async { Ok(AuthenticationSourceStatus::Revoked) })
        }
    }

    #[tokio::test]
    async fn non_local_caller_cannot_spoof_is_local_client_true() {
        let tmp = TempDir::new().unwrap();
        let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).unwrap());
        let keypair = DaemonKeyPair::load_or_generate(tmp.path()).unwrap();
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            tmp.path().to_path_buf(),
            "srv_auth_local_test".to_owned(),
            keypair,
            limiter,
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                tmp.path().to_path_buf(),
            )
            .unwrap(),
        );
        state
            .plugins
            .auth_sources()
            .register_source(
                "plugin-local",
                1,
                AuthenticationSourceDescriptor {
                    id: "local-only".to_owned(),
                    label: "Local Only".to_owned(),
                    description: None,
                    methods: vec![AuthenticationMethod {
                        id: "cli".to_owned(),
                        label: "CLI".to_owned(),
                        kind: AuthenticationMethodKind::External,
                        description: None,
                        requires_local_client: Some(true),
                    }],
                },
                AuthenticationSourceStatus::Disconnected,
                Arc::new(LocalOnlyStubBackend),
            )
            .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let sender = OutboundSender::new(tx, 1024 * 1024, cancel.clone());

        // 1. Relay/routed caller spoofing `is_local_client: true` MUST be rejected.
        handle_authentication_message(
            AuthenticationInbound::StartRequest(AuthenticationStartRequest {
                request_id: "spoof_req".to_owned(),
                source_id: "local-only".to_owned(),
                method_id: "cli".to_owned(),
                is_local_client: Some(true),
            }),
            AuthenticationRpcContext {
                source_id: SourceId::new(10),
                ownership: SubscriptionOwnership::Modern,
                client_subscription_id: None,
                server_is_local: false,
                session_cancel: &cancel,
            },
            Arc::clone(&state),
            sender.clone(),
        );
        let (frame, _) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout")
            .expect("channel open");
        let text = frame.to_text().expect("text frame");
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["message"]["payload"]["requestId"], "spoof_req");
        assert_eq!(
            parsed["message"]["payload"]["error"]["code"],
            "local_client_required"
        );

        // 2. Direct local caller omitting `is_local_client` succeeds.
        handle_authentication_message(
            AuthenticationInbound::StartRequest(AuthenticationStartRequest {
                request_id: "local_req".to_owned(),
                source_id: "local-only".to_owned(),
                method_id: "cli".to_owned(),
                is_local_client: None,
            }),
            AuthenticationRpcContext {
                source_id: SourceId::new(11),
                ownership: SubscriptionOwnership::Modern,
                client_subscription_id: None,
                server_is_local: true,
                session_cancel: &cancel,
            },
            Arc::clone(&state),
            sender,
        );
        let (frame, _) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout")
            .expect("channel open");
        let text = frame.to_text().expect("text frame");
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["message"]["payload"]["requestId"], "local_req");
        assert!(parsed["message"]["payload"]["error"].is_null());
        assert_eq!(
            parsed["message"]["payload"]["attempt"]["id"],
            "att_local_ok"
        );
    }
}

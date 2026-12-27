//! Session RPC handlers for the `Tunnels` domain (`tunnel.*`), backed by [`TunnelManager`]
//! and `owned_subscriptions`.
//!
//! `network.tunnel.create_ticket.request` remains wired in `ws_transport.rs`.

use std::sync::Arc;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::tunnels::{TunnelExposureTarget, TunnelsInbound, TunnelsOutbound};
use serde_json::json;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Dispatches `tunnel.*` inbound Session RPCs (non-`network.tunnel.create_ticket.request`).
///
/// Async operations (`providers.list`, `exposure.open`, `exposure.close`) spawn onto the runtime
/// so long-running CLI probes or tunnel startups never block WS keepalive or concurrent requests.
pub(crate) fn handle_tunnels_rpc(
    msg: TunnelsInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    session_cancel: &CancellationToken,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) {
    match msg {
        TunnelsInbound::ProvidersListRequest(req) => {
            tokio::spawn(async move {
                let providers = state.tunnels.list_providers().await;
                send_session_json_pub(
                    &sender,
                    &TunnelsOutbound::ProvidersListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "providers": providers,
                        }),
                    },
                );
            });
        }
        TunnelsInbound::ExposuresListRequest(req) => {
            let exposures = state.tunnels.list_exposures();
            let mut subscription_id = None;
            if req.observe == Some(true) {
                let ctx = match state.delivery.request_context(
                    source_id,
                    Some(req.request_id.clone()),
                    None,
                ) {
                    Ok(ctx) => ctx,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("tunnel.exposures.list.request"),
                            "invalid_request_context",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let requested = if ownership == SubscriptionOwnership::Legacy {
                    client_subscription_id.as_deref()
                } else {
                    None
                };
                let sub_cancel = CancellationToken::new();
                let sub_cancel_release = sub_cancel.clone();
                let sub = match state.delivery.begin_subscription(
                    &ctx,
                    "tunnel.exposures",
                    requested,
                    Some("tunnel.exposures"),
                    Arc::new(|| true),
                    Arc::new(move || sub_cancel_release.cancel()),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("tunnel.exposures.list.request"),
                            "invalid_subscription_id",
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let sub_id = sub.response_id().to_owned();
                subscription_id = Some(sub_id.clone());

                let mut rx = state.tunnels.subscribe_exposures();
                let fwd_sender = sender.clone();
                let fwd_session_cancel = session_cancel.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = fwd_session_cancel.cancelled() => break,
                            _ = sub_cancel.cancelled() => break,
                            evt = rx.recv() => match evt {
                                Ok(exposure) => {
                                    send_session_json_pub(
                                        &fwd_sender,
                                        &TunnelsOutbound::ExposureChanged {
                                            payload: json!({
                                                "subscriptionId": sub_id,
                                                "exposure": exposure,
                                            }),
                                        },
                                    );
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                });
            }

            let mut payload = json!({
                "requestId": req.request_id,
                "exposures": exposures,
            });
            if let Some(sub_id) = subscription_id
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert("subscriptionId".to_owned(), json!(sub_id));
            }
            send_session_json_pub(&sender, &TunnelsOutbound::ExposuresListResponse { payload });
        }
        TunnelsInbound::ExposureOpenRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("tunnel.exposure.open.request"),
                    "invalid_tunnel_request",
                    &err.to_string(),
                );
                return;
            }
            let target = TunnelExposureTarget {
                host: req.host,
                port: req.port,
                label: req.label,
                slug: req.slug,
            };
            tokio::spawn(async move {
                match state
                    .tunnels
                    .open_exposure(req.id, &req.provider_id, target)
                    .await
                {
                    Ok(exposure) => {
                        send_session_json_pub(
                            &sender,
                            &TunnelsOutbound::ExposureOpenResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "exposure": exposure,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("tunnel.exposure.open.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            });
        }
        TunnelsInbound::ExposureCloseRequest(req) => {
            if let Err(err) = req.validate() {
                send_rpc_error_pub(
                    &sender,
                    &req.request_id,
                    Some("tunnel.exposure.close.request"),
                    "invalid_tunnel_request",
                    &err.to_string(),
                );
                return;
            }
            tokio::spawn(async move {
                match state.tunnels.close_exposure(&req.exposure_id).await {
                    Ok(closed) => {
                        send_session_json_pub(
                            &sender,
                            &TunnelsOutbound::ExposureCloseResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "exposureId": req.exposure_id,
                                    "closed": closed,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            &sender,
                            &req.request_id,
                            Some("tunnel.exposure.close.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            });
        }
        TunnelsInbound::NetworkTunnelCreateTicketRequest(_) => {
            // Handled directly in `ws_transport.rs`.
        }
    }
}

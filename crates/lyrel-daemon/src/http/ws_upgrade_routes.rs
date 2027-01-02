//! WebSocket `/ws` and binary `/ws/tunnel` HTTP upgrade routes.

use std::sync::Arc;

use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

use crate::access::AccessTransport;
use crate::network_tunnel::handle_tunnel_ws_connection;
use crate::ws_rpc::handle_ws_connection;

use super::security_middleware::is_origin_allowed_with_scheme;
use super::{AppContext, json_error};

pub(crate) async fn ws_upgrade_handler(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }

    let state = Arc::clone(&ctx.state);
    let timing = ctx.config.ws_timing;
    let shutdown = ctx.shutdown.clone();

    ws.max_message_size(timing.max_message_bytes)
        .max_frame_size(timing.max_message_bytes)
        .on_upgrade(move |socket| async move {
            handle_ws_connection(socket, state, timing, shutdown, AccessTransport::Direct).await;
        })
}

pub(crate) async fn network_tunnel_ws_upgrade_handler(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }

    let service = Arc::clone(&ctx.state.network_tunnel);
    let max_msg = ctx.config.ws_timing.max_message_bytes;
    let shutdown = ctx.shutdown.clone();

    ws.max_message_size(max_msg)
        .max_frame_size(max_msg)
        .on_upgrade(move |socket| async move {
            handle_tunnel_ws_connection(socket, service, shutdown).await;
        })
}

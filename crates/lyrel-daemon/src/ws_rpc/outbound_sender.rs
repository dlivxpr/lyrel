//! WebSocket outbound frame queue with strict buffered-byte backpressure and session envelope helpers.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::ws::{CloseFrame, Message as WsMessage};
use bytes::Bytes;
use lyrel_protocol::capabilities::ServerFeatures;
use lyrel_protocol::envelope::WsOutboundEnvelope;
use lyrel_protocol::frame_transport::FRAME_CODEC_DEFLATE_RAW;
use lyrel_protocol::session::daemon::{DaemonOutbound, RpcErrorPayload};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use crate::context::{OutboundSendError, SessionFrameSink};

///
/// If enqueueing a frame would exceed `max_buffered_bytes`, `hard_close` is cancelled immediately
/// so stalled slow clients are disconnected without unbounded memory growth.
#[derive(Clone)]
pub struct OutboundSender {
    tx: mpsc::UnboundedSender<(WsMessage, usize)>,
    buffered_bytes: Arc<AtomicUsize>,
    max_buffered_bytes: usize,
    hard_close: CancellationToken,
}

impl OutboundSender {
    /// Creates a new [`OutboundSender`] backed by an unbounded channel and strict byte accounting.
    pub fn new(
        tx: mpsc::UnboundedSender<(WsMessage, usize)>,
        max_buffered_bytes: usize,
        hard_close: CancellationToken,
    ) -> Self {
        Self {
            tx,
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
            max_buffered_bytes,
            hard_close,
        }
    }

    /// Returns the shared byte counter drained by the socket writer task.
    pub fn buffered_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.buffered_bytes)
    }

    /// Returns a cancellation token triggered when this socket disconnects or hard-closes.
    pub fn hard_close_token(&self) -> CancellationToken {
        self.hard_close.clone()
    }

    /// Current buffered outbound bytes awaiting socket write completion.
    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes.load(Ordering::Acquire)
    }

    /// Wraps this sender as a transport-agnostic [`SessionFrameSink`].
    pub fn as_sink(&self) -> Arc<dyn SessionFrameSink> {
        Arc::new(self.clone())
    }

    /// Enqueues a UTF-8 text frame, hard-closing if buffered bytes exceed the watermark.
    pub fn send_text(&self, text: String) -> Result<(), OutboundSendError> {
        let len = text.len();
        self.enqueue(WsMessage::Text(text.into()), len)
    }

    /// Enqueues a binary frame, hard-closing if buffered bytes exceed the watermark.
    pub fn send_binary(&self, data: Bytes) -> Result<(), OutboundSendError> {
        let len = data.len();
        self.enqueue(WsMessage::Binary(data), len)
    }

    /// Enqueues a JSON-serializable envelope as a text frame.
    pub fn send_json<T: serde::Serialize>(&self, value: &T) -> Result<(), OutboundSendError> {
        let text = serde_json::to_string(value).map_err(|_| OutboundSendError::Encode)?;
        self.send_text(text)
    }

    /// Enqueues an RFC 6455 close frame without counting against the data watermark.
    pub fn send_close(&self, code: u16, reason: impl Into<String>) {
        let reason_str: String = reason.into();
        let _ = self.tx.send((
            WsMessage::Close(Some(CloseFrame {
                code,
                reason: reason_str.into(),
            })),
            0,
        ));
    }

    fn enqueue(&self, msg: WsMessage, len: usize) -> Result<(), OutboundSendError> {
        if self.hard_close.is_cancelled() {
            return Err(OutboundSendError::Closed);
        }
        let prev = self.buffered_bytes.fetch_add(len, Ordering::AcqRel);
        if prev.saturating_add(len) > self.max_buffered_bytes {
            self.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
            self.hard_close.cancel();
            return Err(OutboundSendError::BackpressureOverflow);
        }
        if self.tx.send((msg, len)).is_err() {
            self.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
            return Err(OutboundSendError::Closed);
        }
        Ok(())
    }
}

impl SessionFrameSink for OutboundSender {
    fn send_text(&self, text: String) -> Result<(), OutboundSendError> {
        OutboundSender::send_text(self, text)
    }

    fn send_binary(&self, data: Bytes) -> Result<(), OutboundSendError> {
        OutboundSender::send_binary(self, data)
    }
}

pub fn default_server_features() -> ServerFeatures {
    ServerFeatures {
        owned_subscriptions: Some(true),
        binary_chunking_v1: Some(true),
        frame_codecs: Some(vec![FRAME_CODEC_DEFLATE_RAW.to_owned()]),
        terminal_collection: Some(true),
        workspace_terminals: Some(true),
        terminals_survive_restart: Some(true),
        terminal_restore_modes: Some(true),
        terminal_input_mode_replay: Some(true),
        terminal_size_ownership: Some(true),
        daemon_accounts: Some(true),
        relay_protected_security: Some(true),
        network_tunnel: Some(true),
        hub_relationship: Some(true),
        hub_agent_rpc: Some(true),
        connected_hosts: Some(true),
        host_multiplexing: Some(true),
        usage_setting: Some(true),
        usage_sources: Some(true),
        usage_report_updates: Some(true),
        provider_usage_list: Some(true),
        tunnel_providers: Some(true),
        mcp_server: Some(true),
        mcp_server_oauth: Some(true),
        workspace_script_management: Some(true),
        workspace_script_tunnels: Some(true),
        speech_settings: Some(true),
        workflows: Some(true),
        daemon_status_rpc: Some(true),
        tailscale: Some(true),
        connected_clients: Some(true),
        daemon_password_management: Some(true),
        ..ServerFeatures::default()
    }
}

pub(crate) fn send_session_json_pub<T: serde::Serialize>(sender: &OutboundSender, msg: &T) {
    send_session_json(sender, msg);
}

pub(crate) fn send_rpc_error_pub(
    sender: &OutboundSender,
    request_id: &str,
    request_type: Option<&str>,
    code: &str,
    error: &str,
) {
    send_rpc_error(sender, request_id, request_type, code, error);
}

pub(crate) fn send_session_json<T: serde::Serialize>(sender: &OutboundSender, msg: &T) {
    if let Ok(json_str) = serde_json::to_string(msg)
        && let Ok(raw) = serde_json::value::RawValue::from_string(json_str)
    {
        let _ = sender.send_json(&WsOutboundEnvelope::Session { message: raw });
    }
}

pub(crate) fn send_session_outbound(sender: &OutboundSender, msg: &DaemonOutbound) {
    send_session_json(sender, msg);
}

pub(crate) fn send_rpc_error(
    sender: &OutboundSender,
    request_id: &str,
    request_type: Option<&str>,
    code: &str,
    error: &str,
) {
    let msg = DaemonOutbound::RpcError {
        payload: RpcErrorPayload {
            request_id: request_id.to_owned(),
            request_type: request_type.map(ToOwned::to_owned),
            error: error.to_owned(),
            code: Some(code.to_owned()),
        },
    };
    send_session_outbound(sender, &msg);
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

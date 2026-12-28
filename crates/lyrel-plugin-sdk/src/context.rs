//! Plugin runtime context (`host`, `data_dir`, `lyrel` handle) passed to handlers.

use std::io::Write;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use lyrel_protocol::binary::plugin::PluginFrame;
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde_json::Value;

use crate::extensions::PluginNotificationInput;
use crate::frame::{IpcFrame, IpcFrameError, write_ipc_frame};
use crate::protocol::{HostInfo, IpcControlMessage, PluginSettingsState};

/// Host-facing service handle exposed on [`PluginContext::lyrel`].
pub struct LyrelHandle<'w, W: Write> {
    writer: &'w mut W,
    plugin_id: &'w str,
    settings: &'w PluginSettingsState,
}

impl<'w, W: Write> LyrelHandle<'w, W> {
    pub(crate) fn new(
        writer: &'w mut W,
        plugin_id: &'w str,
        settings: &'w PluginSettingsState,
    ) -> Self {
        Self {
            writer,
            plugin_id,
            settings,
        }
    }

    /// Returns the latest validated or invalid settings snapshot.
    pub const fn settings(&self) -> &PluginSettingsState {
        self.settings
    }

    /// Emits a structured log record to the host's redacted ring buffer and `daemon.log`.
    pub fn log(
        &mut self,
        level: PluginLogLevel,
        message: impl Into<String>,
        fields: Option<Value>,
    ) -> Result<(), IpcFrameError> {
        write_ipc_frame(
            self.writer,
            &IpcFrame::Control(IpcControlMessage::Log {
                level,
                message: message.into(),
                fields,
            }),
        )
    }

    /// Validates and sends a plugin notification to `PluginNotificationDispatcher`.
    pub fn notify(&mut self, notification: PluginNotificationInput) -> Result<(), IpcFrameError> {
        if let Err(err) = notification.validate(self.plugin_id) {
            return Err(IpcFrameError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                err.to_string(),
            )));
        }
        write_ipc_frame(
            self.writer,
            &IpcFrame::Control(IpcControlMessage::Notify { notification }),
        )
    }

    /// Sends one JSON event frame to an exclusive subscriber.
    pub fn emit_event(
        &mut self,
        subscription_id: impl Into<String>,
        data: Value,
        seq: Option<u64>,
    ) -> Result<(), IpcFrameError> {
        write_ipc_frame(
            self.writer,
            &IpcFrame::Control(IpcControlMessage::RpcEvent {
                subscription_id: subscription_id.into(),
                data,
                seq,
            }),
        )
    }

    /// Sends one zero-copy binary `0x20 Event` frame to an exclusive subscriber.
    pub fn emit_binary_event(
        &mut self,
        subscription_id: impl Into<String>,
        payload: Bytes,
    ) -> Result<(), IpcFrameError> {
        write_ipc_frame(
            self.writer,
            &IpcFrame::Binary(PluginFrame::Event {
                subscription_id: subscription_id.into(),
                payload,
            }),
        )
    }

    /// Closes an active subscription explicitly.
    pub fn close_subscription(
        &mut self,
        subscription_id: impl Into<String>,
        reason: Option<String>,
        code: Option<String>,
    ) -> Result<(), IpcFrameError> {
        write_ipc_frame(
            self.writer,
            &IpcFrame::Control(IpcControlMessage::RpcClosed {
                subscription_id: subscription_id.into(),
                reason,
                code,
            }),
        )
    }
}

/// Execution context supplied to every plugin handler callback (`host`, `data_dir`, `lyrel`).
pub struct PluginContext<'w, W: Write> {
    /// Read-only host identity metadata.
    pub host: &'w HostInfo,
    /// Persistent data directory (`<LYREL_HOME>/plugin-data/<pluginId>`).
    pub data_dir: &'w Path,
    /// Assigned plugin identifier.
    pub plugin_id: &'w str,
    /// Exclusive reserved service account identity (`plugin:<id>`).
    pub service_account: &'w str,
    /// Host interaction handle for logs, notifications, settings, and subscription events.
    pub lyrel: LyrelHandle<'w, W>,
}

/// Owned snapshot of immutable handshake metadata retained by [`crate::runtime::PluginServer`].
#[derive(Debug, Clone)]
pub(crate) struct HandshakeState {
    pub host: HostInfo,
    pub data_dir: PathBuf,
    pub plugin_id: String,
    pub service_account: String,
    pub settings: PluginSettingsState,
}

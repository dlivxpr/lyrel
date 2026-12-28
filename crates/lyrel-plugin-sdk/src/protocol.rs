//! Language-agnostic JSON control envelopes carried on IPC frame kind `0x01`.

use lyrel_protocol::session::plugins::PluginLogLevel;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::extensions::{PluginNotificationInput, PluginRegistration};
use crate::hooks::{HookDecision, PluginHookName};

/// Current version of the language-agnostic stdio/IPC plugin protocol.
pub const PLUGIN_IPC_PROTOCOL_VERSION: u32 = 1;

/// Read-only host identity metadata supplied during handshake (`PluginContext.host`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    /// Stable host identifier.
    pub id: String,
    /// Human-readable host name.
    pub name: String,
    /// Host Lyrel version string (SemVer).
    pub lyrel_version: String,
    /// Host operating system family (e.g. `"windows"`, `"macos"`, `"linux"`).
    pub platform: String,
    /// Host CPU architecture (e.g. `"x86_64"`, `"aarch64"`).
    pub arch: String,
}

/// Caller identity attached to an RPC invocation or subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcCaller {
    /// Account identifier or reserved service account (`plugin:<id>`).
    pub account_id: String,
    /// Optional client origin label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Whether the caller connected locally.
    #[serde(default)]
    pub is_local: bool,
}

/// Structured validation error entry for invalid plugin settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSettingError {
    /// Setting key or JSON path.
    pub path: String,
    /// Human-readable validation problem.
    pub message: String,
}

/// Plugin settings snapshot distinguishing `ready` and `invalid` states.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PluginSettingsState {
    /// Settings passed validation and are ready for plugin reads.
    Ready {
        /// Monotonic revision number.
        revision: u64,
        /// Validated JSON settings object.
        values: Value,
    },
    /// Settings failed validation; plugins must treat values as unavailable.
    Invalid {
        /// Monotonic revision number.
        revision: u64,
        /// Field-level validation errors.
        errors: Vec<PluginSettingError>,
    },
}

/// Recoverable error returned across the plugin IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSdkError {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Optional retryable hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

impl PluginSdkError {
    /// Constructs a new non-retryable error.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: None,
        }
    }
}

/// JSON control messages exchanged between the **Daemon** host and a plugin subprocess.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcControlMessage {
    /// Host greeting initiating handshake and providing `host`, `dataDir`, and settings.
    #[serde(rename_all = "camelCase")]
    HostHello {
        /// IPC protocol version (`1`).
        protocol_version: u32,
        /// Host Lyrel version string (SemVer).
        lyrel_version: String,
        /// Host metadata exposed as `ctx.host`.
        host: HostInfo,
        /// Persistent plugin data directory (`<LYREL_HOME>/plugin-data/<pluginId>`).
        data_dir: String,
        /// Assigned plugin identifier.
        plugin_id: String,
        /// Exclusive reserved service account identity (`plugin:<id>`).
        service_account: String,
        /// Initial settings snapshot.
        settings: PluginSettingsState,
    },
    /// Plugin greeting declaring its version and registered extension points.
    #[serde(rename_all = "camelCase")]
    PluginHello {
        /// IPC protocol version (`1`).
        protocol_version: u32,
        /// Plugin identifier matching `HostHello.pluginId`.
        plugin_id: String,
        /// Plugin semantic version string.
        version: String,
        /// Declared RPC methods, subscriptions, hooks, and extension points.
        registration: PluginRegistration,
    },
    /// Host acknowledgement completing handshake.
    #[serde(rename_all = "camelCase")]
    HostReady {
        /// Whether handshake succeeded and normal traffic may begin.
        accepted: bool,
        /// Optional diagnostic reason when rejected.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Live notification of updated plugin settings.
    #[serde(rename_all = "camelCase")]
    SettingsUpdated {
        /// New settings state (`ready` or `invalid`).
        state: PluginSettingsState,
    },
    /// JSON RPC invocation sent from host to plugin.
    #[serde(rename_all = "camelCase")]
    RpcInvokeRequest {
        /// Correlating request identifier.
        request_id: String,
        /// Target method name.
        method: String,
        /// Optional JSON input payload (top-level bytes use binary `0x22 Input`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        /// Calling account identity for secondary authorization.
        caller: RpcCaller,
    },
    /// JSON RPC response sent from plugin to host.
    #[serde(rename_all = "camelCase")]
    RpcInvokeResponse {
        /// Correlating request identifier.
        request_id: String,
        /// Optional JSON result (omitted when a binary `0x21 Output` frame carries the result).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        /// Whether the result was emitted as a binary `0x21 Output` frame.
        #[serde(default)]
        binary: bool,
        /// Optional structured error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<PluginSdkError>,
    },
    /// Subscription request creating an exclusive per-subscriber handler lifecycle.
    #[serde(rename_all = "camelCase")]
    RpcSubscribeRequest {
        /// Correlating request identifier.
        request_id: String,
        /// Exclusive subscription identifier.
        subscription_id: String,
        /// Target subscription method name.
        method: String,
        /// Optional JSON input payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        /// Calling account identity.
        caller: RpcCaller,
    },
    /// Acknowledgement of a subscription request.
    #[serde(rename_all = "camelCase")]
    RpcSubscribeResponse {
        /// Correlating request identifier.
        request_id: String,
        /// Subscription identifier echoed back.
        subscription_id: String,
        /// Whether the subscription was accepted.
        ok: bool,
        /// Optional structured error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<PluginSdkError>,
    },
    /// JSON event emitted for an active subscription (binary events use `0x20 Event`).
    #[serde(rename_all = "camelCase")]
    RpcEvent {
        /// Owning subscription identifier.
        subscription_id: String,
        /// JSON event data payload.
        data: Value,
        /// Optional monotonic per-subscription sequence number.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    /// Host request to cancel one active subscription.
    #[serde(rename_all = "camelCase")]
    RpcUnsubscribe {
        /// Subscription identifier to cancel.
        subscription_id: String,
    },
    /// Terminal event closing one active subscription.
    #[serde(rename_all = "camelCase")]
    RpcClosed {
        /// Closed subscription identifier.
        subscription_id: String,
        /// Optional close reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Optional error code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    /// Lifecycle hook dispatch from host to plugin.
    #[serde(rename_all = "camelCase")]
    HookInvokeRequest {
        /// Correlating request identifier.
        request_id: String,
        /// Exact `subject.operation.position` hook name.
        hook: PluginHookName,
        /// Hook input payload JSON.
        payload: Value,
    },
    /// Lifecycle hook response from plugin to host.
    #[serde(rename_all = "camelCase")]
    HookInvokeResponse {
        /// Correlating request identifier.
        request_id: String,
        /// Decision (`continue`, `block`, or `modify`).
        decision: HookDecision,
        /// Optional unexpected handler error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<PluginSdkError>,
    },
    /// Notification emission request sent from plugin to host.
    #[serde(rename_all = "camelCase")]
    Notify {
        /// Notification fields validated against length and byte caps.
        notification: PluginNotificationInput,
    },
    /// Structured redacted log entry sent from plugin to host.
    #[serde(rename_all = "camelCase")]
    Log {
        /// Severity level.
        level: PluginLogLevel,
        /// Log message (must never contain credentials or raw binary payloads).
        message: String,
        /// Optional structured metadata fields.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<Value>,
    },
    /// Graceful shutdown request from host to plugin.
    #[serde(rename_all = "camelCase")]
    Shutdown {
        /// Optional shutdown reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Plugin acknowledgement before exiting cleanly.
    ShutdownAck,
}

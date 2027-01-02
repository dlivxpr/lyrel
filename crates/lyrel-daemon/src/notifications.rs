//! Daemon notification planning (`compute_notification_plan`), `client_heartbeat` presence
//! tracking (`PRESENCE_THRESHOLD_MS = 180_000`), push token persistence, `hidePreviews`
//! server-side redaction, plugin notification filtering, and outbound HTTP push delivery.
//!
//! Hard invariant: presence heartbeats govern notification delivery ONLY and MUST NEVER gate
//! `agent_stream` subscriptions, event forwarding, or directory sync correctness.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::session::agents_timeline::AgentsTimelineOutbound;
use lyrel_protocol::session::daemon::ClientHeartbeat;
use lyrel_protocol::session::plugins::{PluginNotificationPayload, PluginsOutbound};
use lyrel_protocol::session::terminals::TerminalsOutbound;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::agents::AgentManagerEvent;
use crate::agents::AgentStatus;
use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};
use crate::context::{SessionFrameSink, SharedDaemonState, send_sink_session_json};
use crate::daemon_config::DaemonConfigStore;
use crate::owned_subscriptions::SourceId;
use crate::proxy::ProxyConfig;
use crate::terminal_activity::TerminalAttentionReason;
use crate::terminal_service::TerminalDaemonEvent;
use crate::usage::http::{UsageHttpClient, UsageHttpError, UsageHttpRequest};

/// Fixed online presence threshold in milliseconds (`3` minutes).
pub const PRESENCE_THRESHOLD_MS: i64 = 180_000;

/// Maximum push messages sent per outbound HTTP request batch.
pub const PUSH_BATCH_SIZE_LIMIT: usize = 100;

/// Default push priority (`"high"` minimizes Android Doze delivery delay).
pub const PUSH_DEFAULT_PRIORITY: &str = "high";

/// Default production push gateway endpoint (Expo-compatible push API).
pub const DEFAULT_PUSH_GATEWAY_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Environment variable overriding the outbound push gateway URL.
pub const PUSH_GATEWAY_URL_ENV: &str = "LYREL_PUSH_GATEWAY_URL";

/// Environment variable supplying an optional Bearer token for the push gateway.
pub const PUSH_ACCESS_TOKEN_ENV: &str = "LYREL_PUSH_ACCESS_TOKEN";

/// Filename storing persisted push tokens and preferences under `$LYREL_HOME`.
pub const PUSH_TOKENS_FILE_NAME: &str = "push-tokens.json";

/// Maximum accepted push token length in UTF-8 bytes.
pub const MAX_PUSH_TOKEN_BYTES: usize = 4096;

/// Errors returned by notification presence tracking or push token management.
#[derive(Debug, Error)]
pub enum NotificationError {
    /// Push token failed validation (empty, oversized, whitespace, or control chars).
    #[error("invalid push token: {0}")]
    InvalidToken(&'static str),
    /// Push preferences payload was malformed.
    #[error("invalid push preferences: {0}")]
    InvalidPreferences(String),
    /// `client_heartbeat` carried an invalid RFC 3339 timestamp.
    #[error("invalid client_heartbeat timestamp")]
    InvalidHeartbeat,
    /// Caller attempted to unregister a token owned by another account without admin rights.
    #[error("permission denied: push token belongs to another account")]
    PermissionDenied,
    /// Persisted token store I/O error.
    #[error(transparent)]
    Io(#[from] AtomicFsError),
}

impl NotificationError {
    /// Stable `snake_case` RPC error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidToken(_) => "invalid_push_token",
            Self::InvalidPreferences(_) => "invalid_push_preferences",
            Self::InvalidHeartbeat => "invalid_heartbeat",
            Self::PermissionDenied => "permission_denied",
            Self::Io(_) => "push_store_io_error",
        }
    }
}

/// Presence snapshot reported by a connected client via `client_heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientPresenceSnapshot {
    /// Internal transport connection identifier.
    pub source_id: SourceId,
    /// Public daemon session identifier.
    pub session_id: String,
    /// Owning account identifier.
    pub account_id: String,
    /// Client device category (e.g. `"web"`, `"mobile"`, `"desktop"`).
    pub device_type: String,
    /// Currently focused agent ID, if any.
    pub focused_agent_id: Option<String>,
    /// Currently focused terminal ID, if any.
    pub focused_terminal_id: Option<String>,
    /// Whether the client application window/screen is currently visible.
    pub app_visible: bool,
    /// Parsed `lastActivityAt` epoch milliseconds (clamped `<=` server receive time).
    pub last_activity_at_ms: i64,
    /// Server receive epoch milliseconds used as a deterministic tiebreaker.
    pub received_at_ms: i64,
}

impl ClientPresenceSnapshot {
    /// Returns `true` when this client is within `threshold_ms` of `now_ms`.
    pub fn is_online(&self, now_ms: i64, threshold_ms: i64) -> bool {
        now_ms.saturating_sub(self.last_activity_at_ms) < threshold_ms
    }

    /// Returns `true` when this client is visible and actively focused on `target`.
    pub fn is_focused_on(&self, target: &NotificationTarget) -> bool {
        if !self.app_visible {
            return false;
        }
        match target {
            NotificationTarget::Agent { agent_id } => {
                self.focused_agent_id.as_deref() == Some(agent_id.as_str())
            }
            NotificationTarget::Terminal { terminal_id } => {
                self.focused_terminal_id.as_deref() == Some(terminal_id.as_str())
            }
            NotificationTarget::Plugin {
                agent_id,
                terminal_id,
                ..
            } => {
                agent_id
                    .as_deref()
                    .is_some_and(|id| self.focused_agent_id.as_deref() == Some(id))
                    || terminal_id
                        .as_deref()
                        .is_some_and(|id| self.focused_terminal_id.as_deref() == Some(id))
            }
        }
    }
}

/// Target resource for focus suppression, unread `finished` deduplication, and routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationTarget {
    /// Agent session target (`agent:<agent_id>`).
    Agent {
        /// Agent session ID.
        agent_id: String,
    },
    /// Terminal target (`terminal:<terminal_id>`).
    Terminal {
        /// Terminal ID.
        terminal_id: String,
    },
    /// Plugin notification target (optionally referencing an agent or terminal for focus checks).
    Plugin {
        /// Originating plugin ID.
        plugin_id: String,
        /// Optional agent ID referenced by the plugin notification.
        agent_id: Option<String>,
        /// Optional terminal ID referenced by the plugin notification.
        terminal_id: Option<String>,
    },
}

impl NotificationTarget {
    /// Stable key used for per-target unread `finished` timestamp deduplication.
    pub fn dedupe_key(&self) -> String {
        match self {
            Self::Agent { agent_id } => format!("agent:{agent_id}"),
            Self::Terminal { terminal_id } => format!("terminal:{terminal_id}"),
            Self::Plugin { plugin_id, .. } => format!("plugin:{plugin_id}"),
        }
    }
}

/// Output of [`compute_notification_plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationPlan {
    /// `true` when at least one online visible client is focused on the target.
    pub suppressed_by_focus: bool,
    /// Single most-recently-active online client selected for in-app notification delivery.
    pub in_app_target_source_id: Option<u64>,
    /// Public session ID corresponding to `in_app_target_source_id`.
    pub in_app_target_session_id: Option<String>,
    /// `true` only when NO online client exists and the event is push-eligible.
    pub should_push: bool,
}

/// Computes the deterministic notification delivery plan for a target event:
/// 1. If any online client with `app_visible == true` is focused on `target`, return
///    `suppressed_by_focus: true` (suppress both in-app notification and remote push).
/// 2. Else if at least one online client exists, select ONLY the single most-recently-active
///    client for in-app delivery with `should_push: false`.
/// 3. Only when NO online client exists, allow remote push (`should_push: push_eligible`).
pub fn compute_notification_plan(
    clients: &[ClientPresenceSnapshot],
    target: &NotificationTarget,
    now_ms: i64,
    push_eligible: bool,
    presence_threshold_ms: i64,
) -> NotificationPlan {
    let online: Vec<&ClientPresenceSnapshot> = clients
        .iter()
        .filter(|c| c.is_online(now_ms, presence_threshold_ms))
        .collect();

    if online.iter().any(|c| c.is_focused_on(target)) {
        return NotificationPlan {
            suppressed_by_focus: true,
            in_app_target_source_id: None,
            in_app_target_session_id: None,
            should_push: false,
        };
    }

    if let Some(best) = online
        .iter()
        .max_by_key(|c| (c.last_activity_at_ms, c.received_at_ms, c.source_id.get()))
    {
        return NotificationPlan {
            suppressed_by_focus: false,
            in_app_target_source_id: Some(best.source_id.get()),
            in_app_target_session_id: Some(best.session_id.clone()),
            should_push: false,
        };
    }

    NotificationPlan {
        suppressed_by_focus: false,
        in_app_target_source_id: None,
        in_app_target_session_id: None,
        should_push: push_eligible,
    }
}

const fn default_true() -> bool {
    true
}

/// Per-source push preference filter rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PushSubscriptionFilter {
    /// Controls push delivery for notifications emitted by a specific plugin.
    Plugin {
        /// Plugin identifier (`pluginId`).
        #[serde(rename = "pluginId")]
        plugin_id: String,
        /// Whether push notifications from this plugin are enabled (defaults to `true`).
        #[serde(default = "default_true")]
        enabled: bool,
    },
}

/// Notification preferences persisted alongside each registered push token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushTokenPreferences {
    /// Master toggle for remote push delivery on this token (defaults to `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// When `true`, strip preview text and local filesystem paths server-side before push.
    #[serde(default)]
    pub hide_previews: bool,
    /// Global toggle for plugin notifications (defaults to `true`).
    #[serde(default = "default_true")]
    pub plugin_notifications: bool,
    /// Optional per-plugin filter entries (`{ kind: "plugin", pluginId, enabled? }`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<PushSubscriptionFilter>,
    /// Optional explicit allowlist of plugin IDs; when `Some`, only listed plugins may push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_plugins: Option<Vec<String>>,
}

impl Default for PushTokenPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            hide_previews: false,
            plugin_notifications: true,
            filters: Vec::new(),
            allowed_plugins: None,
        }
    }
}

impl PushTokenPreferences {
    /// Returns `true` if this token accepts push notifications for `event`.
    pub fn allows_event(&self, event: &NotificationEvent) -> bool {
        if !self.enabled {
            return false;
        }
        if event.kind == NotificationEventKind::Plugin {
            let Some(plugin_id) = event.plugin_id.as_deref() else {
                return false;
            };
            return self.allows_plugin(plugin_id);
        }
        true
    }

    /// Returns `true` if this token accepts `{ kind: "plugin", pluginId }` notifications.
    pub fn allows_plugin(&self, plugin_id: &str) -> bool {
        if !self.enabled {
            return false;
        }
        // An explicit per-plugin filter overrides the global toggle and allowlist.
        let mut explicit_match: Option<bool> = None;
        for filter in &self.filters {
            match filter {
                PushSubscriptionFilter::Plugin {
                    plugin_id: id,
                    enabled,
                } if id == plugin_id => {
                    explicit_match = Some(*enabled);
                }
                _ => {}
            }
        }
        if let Some(allowed) = explicit_match {
            return allowed;
        }
        if !self.plugin_notifications {
            return false;
        }
        if let Some(ref allowlist) = self.allowed_plugins {
            return allowlist.iter().any(|id| id == plugin_id);
        }
        true
    }
}

/// Persisted push token entry stored atomically under `$LYREL_HOME/push-tokens.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushTokenRecord {
    /// Push registration token.
    pub token: String,
    /// Account that registered this token.
    pub account_id: String,
    /// Per-token delivery and privacy preferences.
    #[serde(default)]
    pub preferences: PushTokenPreferences,
    /// RFC 3339 registration timestamp.
    pub registered_at: String,
    /// RFC 3339 last update timestamp.
    pub updated_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedPushStore {
    version: u32,
    tokens: BTreeMap<String, PushTokenRecord>,
}

/// Category of notification event routed through [`NotificationService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationEventKind {
    /// Agent turn transitioned to `finished` / `idle`.
    AgentFinished,
    /// Agent raised an attention-required state (e.g. error).
    AgentAttention,
    /// Agent requested user permission/approval.
    AgentPermission,
    /// Terminal requires attention (`finished` or `needs_input`).
    TerminalAttention,
    /// Normalized `plugin.notification` emitted by `PluginNotificationDispatcher`.
    Plugin,
}

impl NotificationEventKind {
    /// Stable wire string for `data.kind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentFinished => "agent_finished",
            Self::AgentAttention => "agent_attention",
            Self::AgentPermission => "agent_permission",
            Self::TerminalAttention => "terminal_attention",
            Self::Plugin => "plugin",
        }
    }

    /// Generic non-sensitive title used when `hidePreviews` is enabled.
    pub const fn redacted_title(self) -> &'static str {
        match self {
            Self::AgentFinished => "Agent finished",
            Self::AgentAttention => "Agent needs attention",
            Self::AgentPermission => "Approval required",
            Self::TerminalAttention => "Terminal needs input",
            Self::Plugin => "Plugin notification",
        }
    }
}

/// Normalized notification event fed into [`NotificationService`].
#[derive(Debug, Clone)]
pub struct NotificationEvent {
    /// Event category.
    pub kind: NotificationEventKind,
    /// Target for focus suppression and unread `finished` deduplication.
    pub target: NotificationTarget,
    /// Daemon server ID routing hint.
    pub server_id: String,
    /// Optional workspace ID routing hint.
    pub workspace_id: Option<String>,
    /// Optional agent ID routing hint.
    pub agent_id: Option<String>,
    /// Optional terminal ID routing hint.
    pub terminal_id: Option<String>,
    /// Optional plugin ID routing hint.
    pub plugin_id: Option<String>,
    /// Notification title (stripped when `hidePreviews == true`).
    pub title: String,
    /// Optional preview body text (stripped when `hidePreviews == true`).
    pub body: Option<String>,
    /// Optional unread `finished` timestamp used for per-target deduplication.
    pub finished_timestamp: Option<String>,
    /// Whether this event is eligible for remote push when no client is online.
    pub push_eligible: bool,
    /// Optional reason string (e.g. `"finished"`, `"needs_input"`, `"permission_request"`).
    pub reason: Option<String>,
    /// Original normalized plugin payload for in-app WS emission.
    pub plugin_payload: Option<PluginNotificationPayload>,
    /// Original terminal activity snapshot for in-app WS emission.
    pub terminal_activity: Option<Value>,
}

/// Outbound push message serialized to the configured push gateway.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundPushMessage {
    /// Destination push token.
    pub to: String,
    /// Notification title (generic when `hidePreviews == true`).
    pub title: String,
    /// Optional preview body (always `None` when `hidePreviews == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Delivery priority (`"high"` by default for Android Doze).
    pub priority: String,
    /// Routing metadata (strictly minimal routing IDs when `hidePreviews == true`).
    pub data: Value,
}

/// Builds an outbound push message for `record`, stripping preview text and local paths
/// server-side when `record.preferences.hide_previews` is `true`.
pub fn build_push_message(
    record: &PushTokenRecord,
    event: &NotificationEvent,
) -> OutboundPushMessage {
    let mut data = Map::new();
    data.insert(
        "kind".to_owned(),
        Value::String(event.kind.as_str().to_owned()),
    );
    data.insert(
        "serverId".to_owned(),
        Value::String(event.server_id.clone()),
    );
    if let Some(ref wid) = event.workspace_id
        && is_safe_routing_id(wid)
    {
        data.insert("workspaceId".to_owned(), Value::String(wid.clone()));
    }
    if let Some(ref aid) = event.agent_id
        && is_safe_routing_id(aid)
    {
        data.insert("agentId".to_owned(), Value::String(aid.clone()));
    }
    if let Some(ref tid) = event.terminal_id
        && is_safe_routing_id(tid)
    {
        data.insert("terminalId".to_owned(), Value::String(tid.clone()));
    }
    if let Some(ref pid) = event.plugin_id
        && is_safe_routing_id(pid)
    {
        data.insert("pluginId".to_owned(), Value::String(pid.clone()));
    }

    if record.preferences.hide_previews {
        return OutboundPushMessage {
            to: record.token.clone(),
            title: event.kind.redacted_title().to_owned(),
            body: None,
            priority: PUSH_DEFAULT_PRIORITY.to_owned(),
            data: Value::Object(data),
        };
    }

    if let Some(ref reason) = event.reason {
        data.insert("reason".to_owned(), Value::String(reason.clone()));
    }
    if let Some(ref payload) = event.plugin_payload {
        if let Some(ref key) = payload.key {
            data.insert("key".to_owned(), Value::String(key.clone()));
        }
        if let Some(level) = payload.level
            && let Ok(val) = serde_json::to_value(level)
        {
            data.insert("level".to_owned(), val);
        }
    }

    OutboundPushMessage {
        to: record.token.clone(),
        title: event.title.clone(),
        body: event.body.clone(),
        priority: PUSH_DEFAULT_PRIORITY.to_owned(),
        data: Value::Object(data),
    }
}

/// Outcome of routing one [`NotificationEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationDispatchResult {
    /// Computed plan (or `None` when dropped as a duplicate unread `finished` timestamp).
    pub plan: Option<NotificationPlan>,
    /// `true` when suppressed because the same target + `finished` timestamp was already notified.
    pub deduplicated_finished: bool,
    /// `true` when an in-app WS notification frame was sent to the single winning client.
    pub sent_in_app: bool,
    /// Number of outbound push messages queued for delivery.
    pub push_messages_queued: usize,
    /// Tokens automatically revoked due to `DeviceNotRegistered` / `InvalidCredentials` receipts.
    pub revoked_tokens: Vec<String>,
}

/// Error returned by the push HTTP delivery step.
#[derive(Debug, Error)]
pub enum PushDeliveryError {
    /// Outbound HTTP error (redirect refused, timeout, network/TLS failure).
    #[error(transparent)]
    Http(#[from] UsageHttpError),
    /// Gateway returned a non-2xx HTTP status.
    #[error("push gateway returned HTTP {status}")]
    GatewayStatus {
        /// HTTP status code.
        status: u16,
    },
    /// Failed to serialize outbound push batch.
    #[error("failed to encode push payload: {0}")]
    Encode(String),
}

struct ClientEntry {
    sender: Arc<dyn SessionFrameSink>,
    session_id: String,
    account_id: String,
    can_receive_notifications: bool,
    presence: Option<ClientPresenceSnapshot>,
}

#[derive(Default)]
struct NotificationState {
    clients: HashMap<SourceId, ClientEntry>,
    tokens: BTreeMap<String, PushTokenRecord>,
    notified_finished: HashMap<String, String>,
    agent_was_running: HashSet<String>,
}

/// Daemon-wide notification planner, presence registry, push token store, and delivery client.
pub struct NotificationService {
    server_id: String,
    tokens_path: PathBuf,
    daemon_config: Arc<DaemonConfigStore>,
    http_client: UsageHttpClient,
    gateway_url_override: Mutex<Option<String>>,
    access_token_override: Mutex<Option<String>>,
    state: Mutex<NotificationState>,
}

impl NotificationService {
    /// Creates a new [`NotificationService`], loading persisted tokens from
    /// `$LYREL_HOME/push-tokens.json` when present.
    pub fn new(
        lyrel_home: PathBuf,
        server_id: String,
        daemon_config: Arc<DaemonConfigStore>,
        proxy_config: ProxyConfig,
    ) -> Self {
        let tokens_path = lyrel_home.join(PUSH_TOKENS_FILE_NAME);
        let tokens = load_tokens(&tokens_path);
        Self {
            server_id,
            tokens_path,
            daemon_config,
            http_client: UsageHttpClient::new(proxy_config),
            gateway_url_override: Mutex::new(None),
            access_token_override: Mutex::new(None),
            state: Mutex::new(NotificationState {
                tokens,
                ..NotificationState::default()
            }),
        }
    }

    /// Path to the persisted push token store (`$LYREL_HOME/push-tokens.json`).
    pub fn tokens_path(&self) -> &Path {
        &self.tokens_path
    }

    /// Returns the daemon server ID stamped on routed push payloads.
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// Overrides the outbound push gateway URL programmatically (used by tests or embedding).
    pub fn set_gateway_url_override(&self, url: Option<String>) {
        *self
            .gateway_url_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = url;
    }

    /// Resolves the effective push gateway URL:
    /// 1. programmatic override
    /// 2. `daemon_config` (`push.gatewayUrl` or `daemon.push.gatewayUrl`)
    /// 3. `LYREL_PUSH_GATEWAY_URL` env var
    /// 4. [`DEFAULT_PUSH_GATEWAY_URL`]
    pub fn effective_gateway_url(&self) -> String {
        if let Some(url) = self
            .gateway_url_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return url.to_owned();
        }
        let cfg = self.daemon_config.get();
        if let Some(url) = cfg
            .get("push")
            .and_then(|p| p.get("gatewayUrl"))
            .and_then(Value::as_str)
            .or_else(|| {
                cfg.get("daemon")
                    .and_then(|d| d.get("push"))
                    .and_then(|p| p.get("gatewayUrl"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return url.to_owned();
        }
        if let Ok(env_url) = std::env::var(PUSH_GATEWAY_URL_ENV) {
            let trimmed = env_url.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        DEFAULT_PUSH_GATEWAY_URL.to_owned()
    }

    fn effective_access_token(&self) -> Option<String> {
        if let Some(tok) = self
            .access_token_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(tok.to_owned());
        }
        let cfg = self.daemon_config.get();
        if let Some(tok) = cfg
            .get("push")
            .and_then(|p| p.get("accessToken"))
            .and_then(Value::as_str)
            .or_else(|| {
                cfg.get("daemon")
                    .and_then(|d| d.get("push"))
                    .and_then(|p| p.get("accessToken"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(tok.to_owned());
        }
        std::env::var(PUSH_ACCESS_TOKEN_ENV)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// Registers a newly admitted WebSocket session for targeted in-app notifications.
    pub fn attach_client(
        &self,
        source_id: SourceId,
        session_id: String,
        account_id: String,
        sender: Arc<dyn SessionFrameSink>,
        can_receive_notifications: bool,
    ) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.clients.insert(
            source_id,
            ClientEntry {
                sender,
                session_id,
                account_id,
                can_receive_notifications,
                presence: None,
            },
        );
    }

    /// Removes a disconnected WebSocket session and its presence state.
    pub fn detach_client(&self, source_id: SourceId) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.clients.remove(&source_id);
    }

    /// Returns `true` if at least one connected client has sent `client_heartbeat`.
    pub fn has_any_presence_tracked(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.clients.values().any(|c| c.presence.is_some())
    }

    /// Records a `client_heartbeat` presence update for `source_id`.
    /// Never affects `agent_stream` subscriptions or event delivery.
    pub fn record_heartbeat(
        &self,
        source_id: SourceId,
        heartbeat: &ClientHeartbeat,
        now_ms: i64,
    ) -> Result<ClientPresenceSnapshot, NotificationError> {
        let parsed_ms = parse_rfc3339_ms(&heartbeat.last_activity_at)?;
        // Clamp client-reported future timestamps to `now_ms` so clock skew cannot pin online status.
        let clamped_ms = parsed_ms.min(now_ms);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.clients.get_mut(&source_id) else {
            return Err(NotificationError::InvalidHeartbeat);
        };
        let snapshot = ClientPresenceSnapshot {
            source_id,
            session_id: entry.session_id.clone(),
            account_id: entry.account_id.clone(),
            device_type: heartbeat.device_type.clone(),
            focused_agent_id: heartbeat
                .focused_agent_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            focused_terminal_id: heartbeat
                .focused_terminal_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            app_visible: heartbeat.app_visible,
            last_activity_at_ms: clamped_ms,
            received_at_ms: now_ms,
        };
        entry.presence = Some(snapshot.clone());
        Ok(snapshot)
    }

    /// Registers or updates a push token and persists the token store atomically.
    pub fn register_push_token(
        &self,
        token: &str,
        account_id: &str,
        raw_preferences: Option<&Value>,
    ) -> Result<PushTokenRecord, NotificationError> {
        let trimmed = validate_push_token(token)?;
        let preferences = parse_preferences(raw_preferences)?;
        let now = now_rfc3339();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let registered_at = guard
            .tokens
            .get(&trimmed)
            .map(|r| r.registered_at.clone())
            .unwrap_or_else(|| now.clone());
        let record = PushTokenRecord {
            token: trimmed.clone(),
            account_id: account_id.to_owned(),
            preferences,
            registered_at,
            updated_at: now,
        };
        let mut next = guard.tokens.clone();
        next.insert(trimmed, record.clone());
        persist_tokens(&self.tokens_path, &next)?;
        guard.tokens = next;
        Ok(record)
    }

    /// Unregisters a push token (idempotent if absent), enforcing ownership unless `is_admin`.
    pub fn unregister_push_token(
        &self,
        token: &str,
        caller_account_id: &str,
        is_admin: bool,
    ) -> Result<bool, NotificationError> {
        let trimmed = validate_push_token(token)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(existing) = guard.tokens.get(&trimmed) else {
            return Ok(false);
        };
        if !is_admin && existing.account_id != caller_account_id {
            return Err(NotificationError::PermissionDenied);
        }
        let mut next = guard.tokens.clone();
        next.remove(&trimmed);
        persist_tokens(&self.tokens_path, &next)?;
        guard.tokens = next;
        Ok(true)
    }

    /// Returns a cloned snapshot of all currently persisted push token records.
    pub fn list_push_tokens(&self) -> Vec<PushTokenRecord> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.tokens.values().cloned().collect()
    }

    /// Removes invalidated push tokens atomically from memory and disk.
    pub fn revoke_tokens(&self, tokens: &[String]) -> Result<usize, NotificationError> {
        if tokens.is_empty() {
            return Ok(0);
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.tokens.clone();
        let mut removed = 0usize;
        for token in tokens {
            if next.remove(token).is_some() {
                removed += 1;
            }
        }
        if removed > 0 {
            persist_tokens(&self.tokens_path, &next)?;
            guard.tokens = next;
        }
        Ok(removed)
    }

    /// Computes the notification plan, applies unread `finished` deduplication, delivers in-app
    /// notification to the single winning online client (if any), and builds the outbound push
    /// batch (if no client is online and `push_eligible`).
    pub fn prepare_dispatch(
        &self,
        event: &NotificationEvent,
        now_ms: i64,
    ) -> (NotificationDispatchResult, Vec<OutboundPushMessage>) {
        let (result, messages, target_sender) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

            // Check unread `finished` deduplication before dispatching.
            if let Some(ref ts) = event.finished_timestamp {
                let key = event.target.dedupe_key();
                if guard.notified_finished.get(&key).map(String::as_str) == Some(ts.as_str()) {
                    return (
                        NotificationDispatchResult {
                            plan: None,
                            deduplicated_finished: true,
                            sent_in_app: false,
                            push_messages_queued: 0,
                            revoked_tokens: Vec::new(),
                        },
                        Vec::new(),
                    );
                }
            }

            let snapshots: Vec<ClientPresenceSnapshot> = guard
                .clients
                .values()
                .filter_map(|c| c.presence.clone())
                .collect();

            let plan = compute_notification_plan(
                &snapshots,
                &event.target,
                now_ms,
                event.push_eligible,
                PRESENCE_THRESHOLD_MS,
            );

            // Focus-suppressed events MUST NOT mark `finished` timestamps as notified.
            if plan.suppressed_by_focus {
                return (
                    NotificationDispatchResult {
                        plan: Some(plan),
                        deduplicated_finished: false,
                        sent_in_app: false,
                        push_messages_queued: 0,
                        revoked_tokens: Vec::new(),
                    },
                    Vec::new(),
                );
            }

            let mut target_sender: Option<Arc<dyn SessionFrameSink>> = None;
            let mut messages: Vec<OutboundPushMessage> = Vec::new();

            if let Some(winner_id) = plan.in_app_target_source_id {
                if let Some(entry) = guard.clients.get(&SourceId::new(winner_id))
                    && entry.can_receive_notifications
                {
                    target_sender = Some(entry.sender.clone());
                }
            } else if plan.should_push {
                for record in guard.tokens.values() {
                    if record.preferences.allows_event(event) {
                        messages.push(build_push_message(record, event));
                    }
                }
            }

            let delivered = target_sender.is_some() || !messages.is_empty();
            if delivered && let Some(ref ts) = event.finished_timestamp {
                guard
                    .notified_finished
                    .insert(event.target.dedupe_key(), ts.clone());
            }

            let result = NotificationDispatchResult {
                plan: Some(plan),
                deduplicated_finished: false,
                sent_in_app: target_sender.is_some(),
                push_messages_queued: messages.len(),
                revoked_tokens: Vec::new(),
            };
            (result, messages, target_sender)
        };

        if let Some(sender) = target_sender {
            send_in_app_notification(&*sender, event);
        }

        (result, messages)
    }

    /// Executes full notification planning, targeted in-app delivery, batched outbound HTTP push
    /// (`<= 100` messages/request, default priority `"high"`), and automatic revocation on
    /// `DeviceNotRegistered` / `InvalidCredentials` receipts.
    pub async fn dispatch_event(
        &self,
        event: NotificationEvent,
        now_ms: i64,
    ) -> NotificationDispatchResult {
        let (mut result, messages) = self.prepare_dispatch(&event, now_ms);
        if messages.is_empty() {
            return result;
        }
        let gateway_url = self.effective_gateway_url();
        let access_token = self.effective_access_token();
        match self
            .send_push_batches(&gateway_url, access_token.as_deref(), &messages)
            .await
        {
            Ok(to_revoke) => {
                if !to_revoke.is_empty() {
                    let _ = self.revoke_tokens(&to_revoke);
                    result.revoked_tokens = to_revoke;
                }
            }
            Err(_) => {
                // Push delivery failures are best-effort and never break daemon state sync.
            }
        }
        result
    }

    /// Sends push messages in chunks of at most [`PUSH_BATCH_SIZE_LIMIT`] (`100`) and returns
    /// any tokens flagged `DeviceNotRegistered` or `InvalidCredentials` by gateway receipts.
    pub async fn send_push_batches(
        &self,
        gateway_url: &str,
        access_token: Option<&str>,
        messages: &[OutboundPushMessage],
    ) -> Result<Vec<String>, PushDeliveryError> {
        let mut revoke = Vec::new();
        for chunk in messages.chunks(PUSH_BATCH_SIZE_LIMIT) {
            let body = serde_json::to_vec(chunk)
                .map_err(|err| PushDeliveryError::Encode(err.to_string()))?;
            let mut req =
                UsageHttpRequest::post_json(gateway_url, body).header("Accept", "application/json");
            if let Some(tok) = access_token {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = self.http_client.send(req).await?;
            if !(200..300).contains(&resp.status) {
                return Err(PushDeliveryError::GatewayStatus {
                    status: resp.status,
                });
            }
            revoke.extend(parse_revoked_tokens_from_response(chunk, &resp.body));
        }
        Ok(revoke)
    }

    /// Spawns background listeners bridging `AgentManager`, `TerminalService`, and plugin
    /// `PluginNotificationDispatcher` events into [`NotificationService::dispatch_event`].
    pub fn start_background_forwarders(
        self: &Arc<Self>,
        state: Arc<SharedDaemonState>,
        shutdown: CancellationToken,
    ) {
        let mut agent_rx = state.agents.subscribe();
        let mut terminal_rx = state.terminals.subscribe_events();
        let mut plugin_rx = state.plugins.notifications().subscribe();
        let service = Arc::clone(self);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    agent_evt = agent_rx.recv() => match agent_evt {
                        Ok(evt) => {
                            if let Some(notif) = service.event_from_agent(&state, evt) {
                                let _ = service.dispatch_event(notif, now_epoch_ms()).await;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    term_evt = terminal_rx.recv() => match term_evt {
                        Ok(evt) => {
                            if let Some(notif) = service.event_from_terminal(&state, evt) {
                                let _ = service.dispatch_event(notif, now_epoch_ms()).await;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    plugin_evt = plugin_rx.recv() => match plugin_evt {
                        Ok(payload) => {
                            let notif = service.event_from_plugin(payload);
                            let _ = service.dispatch_event(notif, now_epoch_ms()).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        });
    }

    fn event_from_agent(
        &self,
        state: &SharedDaemonState,
        evt: AgentManagerEvent,
    ) -> Option<NotificationEvent> {
        match evt {
            AgentManagerEvent::AgentStatus { agent_id, status } => match status {
                AgentStatus::Running => {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .agent_was_running
                        .insert(agent_id);
                    None
                }
                AgentStatus::Idle => {
                    let was_running = self
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .agent_was_running
                        .remove(&agent_id);
                    if !was_running {
                        return None;
                    }
                    let record = state.agents.get_agent(&agent_id).ok().flatten();
                    let finished_ts = record
                        .as_ref()
                        .map(|r| r.updated_at.clone())
                        .unwrap_or_else(now_rfc3339);
                    let title = record
                        .as_ref()
                        .and_then(|r| r.title.clone())
                        .unwrap_or_else(|| "Agent finished".to_owned());
                    let workspace_id = record.and_then(|r| r.workspace_id);
                    Some(NotificationEvent {
                        kind: NotificationEventKind::AgentFinished,
                        target: NotificationTarget::Agent {
                            agent_id: agent_id.clone(),
                        },
                        server_id: self.server_id.clone(),
                        workspace_id,
                        agent_id: Some(agent_id),
                        terminal_id: None,
                        plugin_id: None,
                        title,
                        body: Some("Agent finished its turn.".to_owned()),
                        finished_timestamp: Some(finished_ts),
                        push_eligible: true,
                        reason: Some("finished".to_owned()),
                        plugin_payload: None,
                        terminal_activity: None,
                    })
                }
                AgentStatus::Error => {
                    let was_running = self
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .agent_was_running
                        .remove(&agent_id);
                    if !was_running {
                        return None;
                    }
                    let record = state.agents.get_agent(&agent_id).ok().flatten();
                    let title = record
                        .as_ref()
                        .and_then(|r| r.title.clone())
                        .unwrap_or_else(|| "Agent needs attention".to_owned());
                    let workspace_id = record.and_then(|r| r.workspace_id);
                    Some(NotificationEvent {
                        kind: NotificationEventKind::AgentAttention,
                        target: NotificationTarget::Agent {
                            agent_id: agent_id.clone(),
                        },
                        server_id: self.server_id.clone(),
                        workspace_id,
                        agent_id: Some(agent_id),
                        terminal_id: None,
                        plugin_id: None,
                        title,
                        body: Some("Agent encountered an error.".to_owned()),
                        finished_timestamp: None,
                        push_eligible: true,
                        reason: Some("error".to_owned()),
                        plugin_payload: None,
                        terminal_activity: None,
                    })
                }
                _ => None,
            },
            AgentManagerEvent::PermissionRequested { agent_id, request } => {
                let record = state.agents.get_agent(&agent_id).ok().flatten();
                let workspace_id = record.and_then(|r| r.workspace_id);
                let title = request
                    .title
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Approval required".to_owned());
                let body = request
                    .description
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        let tool = request.tool_name.trim();
                        if tool.is_empty() {
                            Some("Waiting for permission approval.".to_owned())
                        } else {
                            Some(format!("Tool: {tool}"))
                        }
                    });
                Some(NotificationEvent {
                    kind: NotificationEventKind::AgentPermission,
                    target: NotificationTarget::Agent {
                        agent_id: agent_id.clone(),
                    },
                    server_id: self.server_id.clone(),
                    workspace_id,
                    agent_id: Some(agent_id),
                    terminal_id: None,
                    plugin_id: None,
                    title,
                    body,
                    finished_timestamp: None,
                    push_eligible: true,
                    reason: Some("permission_request".to_owned()),
                    plugin_payload: None,
                    terminal_activity: None,
                })
            }
            AgentManagerEvent::AgentUpdated { agent } => {
                let reason = agent.attention_required.as_deref()?;
                let (kind, finished_timestamp, default_body) = match reason {
                    "finished" => (
                        NotificationEventKind::AgentFinished,
                        Some(agent.updated_at.clone()),
                        "Agent finished its turn.",
                    ),
                    "permission_request" | "needs_input" => (
                        NotificationEventKind::AgentPermission,
                        None,
                        "Waiting for permission approval.",
                    ),
                    _ => (
                        NotificationEventKind::AgentAttention,
                        None,
                        "Agent encountered an error.",
                    ),
                };
                Some(NotificationEvent {
                    kind,
                    target: NotificationTarget::Agent {
                        agent_id: agent.id.clone(),
                    },
                    server_id: self.server_id.clone(),
                    workspace_id: agent.workspace_id.clone(),
                    agent_id: Some(agent.id.clone()),
                    terminal_id: None,
                    plugin_id: None,
                    title: agent
                        .title
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| kind.redacted_title().to_owned()),
                    body: Some(default_body.to_owned()),
                    finished_timestamp,
                    push_eligible: true,
                    reason: Some(reason.to_owned()),
                    plugin_payload: None,
                    terminal_activity: None,
                })
            }
            _ => None,
        }
    }

    fn event_from_terminal(
        &self,
        state: &SharedDaemonState,
        evt: TerminalDaemonEvent,
    ) -> Option<NotificationEvent> {
        let TerminalDaemonEvent::AttentionRequired {
            terminal_id,
            reason,
            activity,
        } = evt
        else {
            return None;
        };
        let info = state.terminals.get_terminal(&terminal_id);
        let workspace_id = info.as_ref().and_then(|t| t.workspace_id.clone());
        let title = info
            .as_ref()
            .map(|t| t.title.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Terminal needs input".to_owned());
        let is_finished = reason == "finished"
            || activity.attention_reason == Some(TerminalAttentionReason::Finished);
        let finished_timestamp = if is_finished {
            activity.attention_timestamp.clone()
        } else {
            None
        };
        let body = if is_finished {
            "Terminal task finished.".to_owned()
        } else {
            "Terminal needs input.".to_owned()
        };
        Some(NotificationEvent {
            kind: NotificationEventKind::TerminalAttention,
            target: NotificationTarget::Terminal {
                terminal_id: terminal_id.clone(),
            },
            server_id: self.server_id.clone(),
            workspace_id,
            agent_id: None,
            terminal_id: Some(terminal_id),
            plugin_id: None,
            title,
            body: Some(body),
            finished_timestamp,
            push_eligible: true,
            reason: Some(reason),
            plugin_payload: None,
            terminal_activity: serde_json::to_value(activity).ok(),
        })
    }

    fn event_from_plugin(&self, payload: PluginNotificationPayload) -> NotificationEvent {
        let agent_id = extract_routing_id(payload.open.as_ref(), &["agentId"])
            .or_else(|| extract_routing_id(payload.data.as_ref(), &["agentId"]));
        let terminal_id = extract_routing_id(payload.open.as_ref(), &["terminalId"])
            .or_else(|| extract_routing_id(payload.data.as_ref(), &["terminalId"]));
        let workspace_id = extract_routing_id(payload.open.as_ref(), &["workspaceId"])
            .or_else(|| extract_routing_id(payload.data.as_ref(), &["workspaceId"]));
        NotificationEvent {
            kind: NotificationEventKind::Plugin,
            target: NotificationTarget::Plugin {
                plugin_id: payload.plugin_id.clone(),
                agent_id: agent_id.clone(),
                terminal_id: terminal_id.clone(),
            },
            server_id: self.server_id.clone(),
            workspace_id,
            agent_id,
            terminal_id,
            plugin_id: Some(payload.plugin_id.clone()),
            title: payload.title.clone(),
            body: payload.body.clone(),
            finished_timestamp: None,
            push_eligible: true,
            reason: Some("plugin_notification".to_owned()),
            plugin_payload: Some(payload),
            terminal_activity: None,
        }
    }
}

fn send_in_app_notification(sender: &dyn SessionFrameSink, event: &NotificationEvent) {
    match event.kind {
        NotificationEventKind::AgentFinished
        | NotificationEventKind::AgentAttention
        | NotificationEventKind::AgentPermission => {
            let mut payload = json!({
                "agentId": event.agent_id,
                "reason": event.reason.as_deref().unwrap_or(event.kind.as_str()),
                "title": event.title,
                "timestamp": event.finished_timestamp.clone().unwrap_or_else(now_rfc3339),
            });
            if let Some(ref wid) = event.workspace_id {
                payload["workspaceId"] = Value::String(wid.clone());
            }
            if let Some(ref body) = event.body {
                payload["body"] = Value::String(body.clone());
            }
            send_sink_session_json(
                sender,
                &AgentsTimelineOutbound::AgentAttentionRequired { payload },
            );
        }
        NotificationEventKind::TerminalAttention => {
            let mut payload = json!({
                "terminalId": event.terminal_id,
                "reason": event.reason.as_deref().unwrap_or("needs_input"),
                "title": event.title,
                "activity": event.terminal_activity.clone().unwrap_or(Value::Null),
            });
            if let Some(ref wid) = event.workspace_id {
                payload["workspaceId"] = Value::String(wid.clone());
            }
            if let Some(ref body) = event.body {
                payload["body"] = Value::String(body.clone());
            }
            send_sink_session_json(
                sender,
                &TerminalsOutbound::TerminalAttentionRequired { payload },
            );
        }
        NotificationEventKind::Plugin => {
            if let Some(ref payload) = event.plugin_payload {
                send_sink_session_json(
                    sender,
                    &PluginsOutbound::Notification {
                        payload: payload.clone(),
                    },
                );
            }
        }
    }
}

/// Parses gateway receipt JSON and returns tokens flagged with `DeviceNotRegistered` or
/// `InvalidCredentials`.
pub fn parse_revoked_tokens_from_response(
    batch: &[OutboundPushMessage],
    body: &[u8],
) -> Vec<String> {
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let mut revoked = Vec::new();
    if let Some(tickets) = val.get("data").and_then(Value::as_array) {
        for (idx, ticket) in tickets.iter().enumerate() {
            if !is_revocation_ticket(ticket) {
                continue;
            }
            let explicit_token = ticket.get("token").and_then(Value::as_str);
            if let Some(tok) = explicit_token {
                revoked.push(tok.to_owned());
            } else if let Some(msg) = batch.get(idx) {
                revoked.push(msg.to.clone());
            }
        }
    } else if is_revocation_ticket(&val)
        && let Some(tok) = val.get("token").and_then(Value::as_str)
    {
        revoked.push(tok.to_owned());
    }
    revoked
}

fn is_revocation_ticket(ticket: &Value) -> bool {
    if ticket.get("status").and_then(Value::as_str) != Some("error") {
        return false;
    }
    matches!(
        ticket
            .get("details")
            .and_then(|d| d.get("error"))
            .and_then(Value::as_str),
        Some("DeviceNotRegistered" | "InvalidCredentials")
    )
}

fn validate_push_token(raw: &str) -> Result<String, NotificationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NotificationError::InvalidToken("token must not be empty"));
    }
    if trimmed.len() > MAX_PUSH_TOKEN_BYTES {
        return Err(NotificationError::InvalidToken(
            "token exceeds maximum length",
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(NotificationError::InvalidToken(
            "token must not contain whitespace or control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn parse_preferences(raw: Option<&Value>) -> Result<PushTokenPreferences, NotificationError> {
    let Some(val) = raw else {
        return Ok(PushTokenPreferences::default());
    };
    if val.is_null() {
        return Ok(PushTokenPreferences::default());
    }
    if !val.is_object() {
        return Err(NotificationError::InvalidPreferences(
            "preferences must be a JSON object".to_owned(),
        ));
    }
    serde_json::from_value(val.clone())
        .map_err(|err| NotificationError::InvalidPreferences(err.to_string()))
}

fn extract_routing_id(val: Option<&Value>, keys: &[&str]) -> Option<String> {
    let obj = val?.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if is_safe_routing_id(trimmed) {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn is_safe_routing_id(raw: &str) -> bool {
    !raw.is_empty() && !raw.contains('/') && !raw.contains('\\') && !raw.contains('\0')
}

fn load_tokens(path: &Path) -> BTreeMap<String, PushTokenRecord> {
    let bytes = match read_file_with_retry(path) {
        Ok(b) => b,
        Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return BTreeMap::new();
        }
        Err(_) => return BTreeMap::new(),
    };
    serde_json::from_slice::<PersistedPushStore>(&bytes)
        .map(|s| s.tokens)
        .unwrap_or_default()
}

fn persist_tokens(
    path: &Path,
    tokens: &BTreeMap<String, PushTokenRecord>,
) -> Result<(), AtomicFsError> {
    let store = PersistedPushStore {
        version: 1,
        tokens: tokens.clone(),
    };
    write_json_atomic(path, &store)
}

fn parse_rfc3339_ms(raw: &str) -> Result<i64, NotificationError> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.timestamp_millis())
        .map_err(|_| NotificationError::InvalidHeartbeat)
}

/// Current UTC wall-clock time as epoch milliseconds.
pub fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn snap(
        source_id: u64,
        session_id: &str,
        app_visible: bool,
        focused_agent_id: Option<&str>,
        focused_terminal_id: Option<&str>,
        last_activity_at_ms: i64,
    ) -> ClientPresenceSnapshot {
        ClientPresenceSnapshot {
            source_id: SourceId::new(source_id),
            session_id: session_id.to_owned(),
            account_id: "owner".to_owned(),
            device_type: "desktop".to_owned(),
            focused_agent_id: focused_agent_id.map(ToOwned::to_owned),
            focused_terminal_id: focused_terminal_id.map(ToOwned::to_owned),
            app_visible,
            last_activity_at_ms,
            received_at_ms: last_activity_at_ms,
        }
    }

    #[test]
    fn compute_plan_suppresses_when_online_visible_client_focuses_target() {
        let now = 1_000_000;
        let clients = vec![
            snap(1, "s1", true, Some("a1"), None, now - 10_000),
            snap(2, "s2", true, None, None, now - 1_000),
        ];
        let plan = compute_notification_plan(
            &clients,
            &NotificationTarget::Agent {
                agent_id: "a1".to_owned(),
            },
            now,
            true,
            PRESENCE_THRESHOLD_MS,
        );
        assert!(plan.suppressed_by_focus);
        assert_eq!(plan.in_app_target_source_id, None);
        assert!(!plan.should_push);
    }

    #[test]
    fn compute_plan_does_not_suppress_when_focused_client_is_hidden_or_stale() {
        let now = 1_000_000;
        let clients = vec![
            snap(1, "s1", false, Some("a1"), None, now - 1_000),
            snap(2, "s2", true, Some("a1"), None, now - PRESENCE_THRESHOLD_MS),
        ];
        let plan = compute_notification_plan(
            &clients,
            &NotificationTarget::Agent {
                agent_id: "a1".to_owned(),
            },
            now,
            true,
            PRESENCE_THRESHOLD_MS,
        );
        assert!(!plan.suppressed_by_focus);
        assert_eq!(plan.in_app_target_source_id, Some(1));
        assert!(!plan.should_push);
    }

    #[test]
    fn compute_plan_picks_most_recently_active_client_and_never_pushes_when_online() {
        let now = 1_000_000;
        let clients = vec![
            snap(1, "s1", true, None, None, now - 50_000),
            snap(2, "s2", false, None, None, now - 5_000),
            snap(3, "s3", true, None, None, now - 180_000),
        ];
        let plan = compute_notification_plan(
            &clients,
            &NotificationTarget::Terminal {
                terminal_id: "t1".to_owned(),
            },
            now,
            true,
            PRESENCE_THRESHOLD_MS,
        );
        assert!(!plan.suppressed_by_focus);
        assert_eq!(plan.in_app_target_source_id, Some(2));
        assert_eq!(plan.in_app_target_session_id.as_deref(), Some("s2"));
        assert!(!plan.should_push);
    }

    #[test]
    fn compute_plan_pushes_only_when_no_online_client_exists() {
        let now = 1_000_000;
        let stale = vec![snap(1, "s1", true, None, None, now - PRESENCE_THRESHOLD_MS)];
        let plan = compute_notification_plan(
            &stale,
            &NotificationTarget::Agent {
                agent_id: "a1".to_owned(),
            },
            now,
            true,
            PRESENCE_THRESHOLD_MS,
        );
        assert!(!plan.suppressed_by_focus);
        assert_eq!(plan.in_app_target_source_id, None);
        assert!(plan.should_push);

        let ineligible = compute_notification_plan(
            &stale,
            &NotificationTarget::Agent {
                agent_id: "a1".to_owned(),
            },
            now,
            false,
            PRESENCE_THRESHOLD_MS,
        );
        assert!(!ineligible.should_push);
    }

    #[test]
    fn hide_previews_strips_body_title_and_local_paths_leaving_only_routing_ids() {
        let record = PushTokenRecord {
            token: "tok-private".to_owned(),
            account_id: "owner".to_owned(),
            preferences: PushTokenPreferences {
                hide_previews: true,
                ..PushTokenPreferences::default()
            },
            registered_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        };
        let event = NotificationEvent {
            kind: NotificationEventKind::AgentPermission,
            target: NotificationTarget::Agent {
                agent_id: "ag-42".to_owned(),
            },
            server_id: "srv-1".to_owned(),
            workspace_id: Some("ws-7".to_owned()),
            agent_id: Some("ag-42".to_owned()),
            terminal_id: Some("term-9".to_owned()),
            plugin_id: None,
            title: "Read C:\\Users\\alice\\secrets.env".to_owned(),
            body: Some("Sensitive preview /home/alice/key.pem".to_owned()),
            finished_timestamp: None,
            push_eligible: true,
            reason: Some("C:\\Users\\alice\\secret-reason".to_owned()),
            plugin_payload: None,
            terminal_activity: None,
        };
        let msg = build_push_message(&record, &event);
        assert_eq!(msg.priority, "high");
        assert_eq!(msg.title, "Approval required");
        assert_eq!(msg.body, None);
        assert_eq!(
            msg.data,
            json!({
                "kind": "agent_permission",
                "serverId": "srv-1",
                "workspaceId": "ws-7",
                "agentId": "ag-42",
                "terminalId": "term-9",
            })
        );
    }

    #[test]
    fn plugin_preferences_filter_by_kind_and_plugin_id() {
        let prefs: PushTokenPreferences = serde_json::from_value(json!({
            "hidePreviews": false,
            "filters": [
                { "kind": "plugin", "pluginId": "noisy", "enabled": false },
                { "kind": "plugin", "pluginId": "alerts", "enabled": true }
            ]
        }))
        .unwrap();
        assert!(!prefs.allows_plugin("noisy"));
        assert!(prefs.allows_plugin("alerts"));
        assert!(prefs.allows_plugin("other"));

        let allowlist_prefs: PushTokenPreferences = serde_json::from_value(json!({
            "pluginNotifications": false,
            "filters": [
                { "kind": "plugin", "pluginId": "vip", "enabled": true }
            ]
        }))
        .unwrap();
        assert!(allowlist_prefs.allows_plugin("vip"));
        assert!(!allowlist_prefs.allows_plugin("other"));
    }

    #[test]
    fn parses_device_not_registered_and_invalid_credentials_receipts() {
        let batch = vec![
            OutboundPushMessage {
                to: "tok-ok".to_owned(),
                title: "t".to_owned(),
                body: None,
                priority: "high".to_owned(),
                data: json!({}),
            },
            OutboundPushMessage {
                to: "tok-gone".to_owned(),
                title: "t".to_owned(),
                body: None,
                priority: "high".to_owned(),
                data: json!({}),
            },
            OutboundPushMessage {
                to: "tok-bad-cred".to_owned(),
                title: "t".to_owned(),
                body: None,
                priority: "high".to_owned(),
                data: json!({}),
            },
            OutboundPushMessage {
                to: "tok-retry".to_owned(),
                title: "t".to_owned(),
                body: None,
                priority: "high".to_owned(),
                data: json!({}),
            },
        ];
        let body = json!({
            "data": [
                { "status": "ok", "id": "1" },
                { "status": "error", "details": { "error": "DeviceNotRegistered" } },
                { "status": "error", "details": { "error": "InvalidCredentials" } },
                { "status": "error", "details": { "error": "MessageRateExceeded" } },
            ]
        })
        .to_string();
        assert_eq!(
            parse_revoked_tokens_from_response(&batch, body.as_bytes()),
            vec!["tok-gone".to_owned(), "tok-bad-cred".to_owned()]
        );
    }

    #[test]
    fn unread_finished_dedup_does_not_mark_focus_suppressed_events_notified() {
        let dir = TempDir::new().unwrap();
        let cfg = Arc::new(DaemonConfigStore::open(dir.path()));
        let svc = NotificationService::new(
            dir.path().to_path_buf(),
            "srv-1".to_owned(),
            cfg,
            ProxyConfig::default(),
        );
        svc.register_push_token("tok-1", "owner", None).unwrap();

        struct TestFrameSink(tokio::sync::mpsc::UnboundedSender<String>);
        impl SessionFrameSink for TestFrameSink {
            fn send_text(&self, text: String) -> Result<(), crate::context::OutboundSendError> {
                self.0
                    .send(text)
                    .map_err(|_| crate::context::OutboundSendError::Closed)
            }
            fn send_binary(
                &self,
                _data: bytes::Bytes,
            ) -> Result<(), crate::context::OutboundSendError> {
                Ok(())
            }
        }
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let sender: Arc<dyn SessionFrameSink> = Arc::new(TestFrameSink(tx));
        svc.attach_client(
            SourceId::new(10),
            "s10".to_owned(),
            "owner".to_owned(),
            sender,
            true,
        );
        let now = now_epoch_ms();
        let now_iso = DateTime::from_timestamp_millis(now)
            .unwrap()
            .to_rfc3339_opts(SecondsFormat::Millis, true);

        svc.record_heartbeat(
            SourceId::new(10),
            &ClientHeartbeat {
                device_type: "desktop".to_owned(),
                focused_agent_id: Some("a1".to_owned()),
                focused_terminal_id: None,
                last_activity_at: now_iso.clone(),
                app_visible: true,
                app_visibility_changed_at: None,
            },
            now,
        )
        .unwrap();

        let evt = NotificationEvent {
            kind: NotificationEventKind::AgentFinished,
            target: NotificationTarget::Agent {
                agent_id: "a1".to_owned(),
            },
            server_id: "srv-1".to_owned(),
            workspace_id: None,
            agent_id: Some("a1".to_owned()),
            terminal_id: None,
            plugin_id: None,
            title: "Done".to_owned(),
            body: Some("Finished".to_owned()),
            finished_timestamp: Some("2026-12-28T01:00:00.000Z".to_owned()),
            push_eligible: true,
            reason: Some("finished".to_owned()),
            plugin_payload: None,
            terminal_activity: None,
        };

        // 1. Focus-suppressed: must NOT mark finished timestamp notified.
        let (r1, m1) = svc.prepare_dispatch(&evt, now);
        assert!(r1.plan.unwrap().suppressed_by_focus);
        assert!(m1.is_empty());

        // 2. Client disconnects -> same unread finished timestamp MUST push now.
        svc.detach_client(SourceId::new(10));
        let (r2, m2) = svc.prepare_dispatch(&evt, now + 1000);
        assert!(r2.plan.unwrap().should_push);
        assert!(!r2.deduplicated_finished);
        assert_eq!(m2.len(), 1);

        // 3. Same finished timestamp again -> deduplicated.
        let (r3, m3) = svc.prepare_dispatch(&evt, now + 2000);
        assert!(r3.deduplicated_finished);
        assert!(r3.plan.is_none());
        assert!(m3.is_empty());
    }

    #[test]
    fn unread_finished_dedup_does_not_mark_undelivered_offline_events_notified() {
        let dir = TempDir::new().unwrap();
        let cfg = Arc::new(DaemonConfigStore::open(dir.path()));
        let svc = NotificationService::new(
            dir.path().to_path_buf(),
            "srv-1".to_owned(),
            cfg,
            ProxyConfig::default(),
        );
        let now = now_epoch_ms();
        let evt = NotificationEvent {
            kind: NotificationEventKind::AgentFinished,
            target: NotificationTarget::Agent {
                agent_id: "a2".to_owned(),
            },
            server_id: "srv-1".to_owned(),
            workspace_id: None,
            agent_id: Some("a2".to_owned()),
            terminal_id: None,
            plugin_id: None,
            title: "Done".to_owned(),
            body: Some("Finished offline".to_owned()),
            finished_timestamp: Some("2026-12-28T02:00:00.000Z".to_owned()),
            push_eligible: true,
            reason: Some("finished".to_owned()),
            plugin_payload: None,
            terminal_activity: None,
        };

        // 1. Offline with zero registered push tokens: must NOT mark finished timestamp notified.
        let (r1, m1) = svc.prepare_dispatch(&evt, now);
        assert!(r1.plan.unwrap().should_push);
        assert!(!r1.deduplicated_finished);
        assert_eq!(r1.push_messages_queued, 0);
        assert!(m1.is_empty());

        // 2. Register a token that filters notifications out -> still undelivered.
        let muted_prefs = json!({
            "enabled": false,
            "hidePreviews": false,
            "pluginNotifications": true,
            "filters": []
        });
        svc.register_push_token("tok-muted", "owner", Some(&muted_prefs))
            .unwrap();
        let (r2, m2) = svc.prepare_dispatch(&evt, now + 1000);
        assert!(!r2.deduplicated_finished);
        assert_eq!(r2.push_messages_queued, 0);
        assert!(m2.is_empty());

        // 3. Register an eligible token -> same unread finished timestamp MUST push now.
        svc.register_push_token("tok-active", "owner", None)
            .unwrap();
        let (r3, m3) = svc.prepare_dispatch(&evt, now + 2000);
        assert!(!r3.deduplicated_finished);
        assert_eq!(r3.push_messages_queued, 1);
        assert_eq!(m3.len(), 1);
        assert_eq!(m3[0].to, "tok-active");

        // 4. Subsequent dispatch with same timestamp is now deduplicated.
        let (r4, m4) = svc.prepare_dispatch(&evt, now + 3000);
        assert!(r4.deduplicated_finished);
        assert!(m4.is_empty());
    }

    #[test]
    fn in_app_attention_payloads_include_workspace_id_title_and_body_for_agent_and_terminal() {
        let dir = TempDir::new().unwrap();
        let cfg = Arc::new(DaemonConfigStore::open(dir.path()));
        let svc = NotificationService::new(
            dir.path().to_path_buf(),
            "srv-1".to_owned(),
            cfg,
            ProxyConfig::default(),
        );

        struct TestFrameSink(tokio::sync::mpsc::UnboundedSender<String>);
        impl SessionFrameSink for TestFrameSink {
            fn send_text(&self, text: String) -> Result<(), crate::context::OutboundSendError> {
                self.0
                    .send(text)
                    .map_err(|_| crate::context::OutboundSendError::Closed)
            }
            fn send_binary(
                &self,
                _data: bytes::Bytes,
            ) -> Result<(), crate::context::OutboundSendError> {
                Ok(())
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sender: Arc<dyn SessionFrameSink> = Arc::new(TestFrameSink(tx));
        svc.attach_client(
            SourceId::new(20),
            "s20".to_owned(),
            "owner".to_owned(),
            sender,
            true,
        );
        let now = now_epoch_ms();
        let now_iso = DateTime::from_timestamp_millis(now)
            .unwrap()
            .to_rfc3339_opts(SecondsFormat::Millis, true);

        svc.record_heartbeat(
            SourceId::new(20),
            &ClientHeartbeat {
                device_type: "desktop".to_owned(),
                focused_agent_id: None,
                focused_terminal_id: None,
                last_activity_at: now_iso,
                app_visible: false,
                app_visibility_changed_at: None,
            },
            now,
        )
        .unwrap();

        let agent_events = [
            (
                NotificationEventKind::AgentPermission,
                "permission_request",
                "Run shell command",
                "Tool: bash",
            ),
            (
                NotificationEventKind::AgentFinished,
                "finished",
                "Build agent",
                "Agent finished its turn.",
            ),
            (
                NotificationEventKind::AgentAttention,
                "error",
                "Test agent",
                "Agent encountered an error.",
            ),
        ];

        for (idx, (kind, reason, title, body)) in agent_events.into_iter().enumerate() {
            let evt = NotificationEvent {
                kind,
                target: NotificationTarget::Agent {
                    agent_id: format!("ag-{idx}"),
                },
                server_id: "srv-1".to_owned(),
                workspace_id: Some("ws-42".to_owned()),
                agent_id: Some(format!("ag-{idx}")),
                terminal_id: None,
                plugin_id: None,
                title: title.to_owned(),
                body: Some(body.to_owned()),
                finished_timestamp: None,
                push_eligible: true,
                reason: Some(reason.to_owned()),
                plugin_payload: None,
                terminal_activity: None,
            };
            let (res, _) = svc.prepare_dispatch(&evt, now + idx as i64);
            assert!(res.sent_in_app);
            let txt = rx.try_recv().expect("agent_attention_required frame");
            let frame: Value = serde_json::from_str(&txt).unwrap();
            assert_eq!(frame["type"], "session");
            assert_eq!(frame["message"]["type"], "agent_attention_required");
            assert_eq!(frame["message"]["payload"]["workspaceId"], "ws-42");
            assert_eq!(frame["message"]["payload"]["reason"], reason);
            assert_eq!(frame["message"]["payload"]["title"], title);
            assert_eq!(frame["message"]["payload"]["body"], body);
        }

        let term_evt = NotificationEvent {
            kind: NotificationEventKind::TerminalAttention,
            target: NotificationTarget::Terminal {
                terminal_id: "term-7".to_owned(),
            },
            server_id: "srv-1".to_owned(),
            workspace_id: Some("ws-42".to_owned()),
            agent_id: None,
            terminal_id: Some("term-7".to_owned()),
            plugin_id: None,
            title: "PowerShell".to_owned(),
            body: Some("Terminal needs input.".to_owned()),
            finished_timestamp: None,
            push_eligible: true,
            reason: Some("needs_input".to_owned()),
            plugin_payload: None,
            terminal_activity: Some(json!({ "terminalId": "term-7", "workspaceId": "ws-42" })),
        };
        let (term_res, _) = svc.prepare_dispatch(&term_evt, now + 10);
        assert!(term_res.sent_in_app);
        let term_txt = rx.try_recv().expect("terminal_attention_required frame");
        let term_frame: Value = serde_json::from_str(&term_txt).unwrap();
        assert_eq!(term_frame["type"], "session");
        assert_eq!(term_frame["message"]["type"], "terminal_attention_required");
        assert_eq!(term_frame["message"]["payload"]["terminalId"], "term-7");
        assert_eq!(term_frame["message"]["payload"]["workspaceId"], "ws-42");
        assert_eq!(term_frame["message"]["payload"]["reason"], "needs_input");
        assert_eq!(term_frame["message"]["payload"]["title"], "PowerShell");
        assert_eq!(
            term_frame["message"]["payload"]["body"],
            "Terminal needs input."
        );
    }
}

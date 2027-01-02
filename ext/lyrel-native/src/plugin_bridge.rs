//! Single-writer Rust ownership bridge for `Plugins` (`19` inbound / `22` outbound),
//! zero-copy `0x20`–`0x22` binary subscription events, and `Authentication` (`7` inbound / `9` outbound).
//!
//! Architecture invariants:
//! - Rust owns mutable plugin summary maps, active RPC subscription tracking, recent
//!   notification tail history, authentication sources, and active authentication attempts.
//! - Inbound `plugin.rpc.event`, `plugin.rpc.closed`, `plugin.notification`,
//!   `authentication.sources.update`, and `authentication.attempt.update` update Rust state
//!   BEFORE forwarding typed DTOs to TSX listeners.
//! - Disconnect clears transient active RPC subscriptions and authentication attempts cleanly.
//! - Never logs credentials, tokens, or raw binary payloads.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;

use crate::dto::plugins_auth::{
    AuthenticationAttemptDto, AuthenticationAttemptUpdateDto, AuthenticationSourceDto,
    AuthenticationSourcesUpdateDto, PluginNotificationDto, PluginRpcClosedDto, PluginRpcEventDto,
    PluginSummaryDto, parse_auth_attempt_update, parse_auth_sources_update,
    parse_plugin_notification, parse_plugin_rpc_closed, parse_plugin_rpc_event,
};

/// Maximum number of recent `plugin.notification` entries kept per host in memory.
const MAX_RECENT_NOTIFICATIONS: usize = 64;

/// Maximum detached subscription IDs remembered per host to drop late events.
const MAX_DETACHED_RPC_SUBS: usize = 1024;

/// Metadata tracked for an active client-side `plugin.rpc.subscribe` subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRpcSubMeta {
    /// Target plugin identifier.
    pub plugin_id: String,
    /// Subscribed RPC method name.
    pub method: String,
    /// Highest observed event sequence number, if reported.
    pub last_seq: Option<u64>,
}

/// Typed event produced by [`PluginBridge`] for forwarding to TSX listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginBridgeEvent {
    /// `plugin.rpc.event` (JSON or `0x20 Event` binary frame).
    RpcEvent(PluginRpcEventDto),
    /// `plugin.rpc.closed`.
    RpcClosed(PluginRpcClosedDto),
    /// `plugin.notification`.
    Notification(PluginNotificationDto),
    /// `authentication.sources.update`.
    AuthSourcesUpdate(AuthenticationSourcesUpdateDto),
    /// `authentication.attempt.update`.
    AuthAttemptUpdate(AuthenticationAttemptUpdateDto),
}

#[derive(Default)]
struct HostPluginState {
    plugins: BTreeMap<String, PluginSummaryDto>,
    plugins_enabled: Option<bool>,
    active_rpc_subs: HashMap<String, PluginRpcSubMeta>,
    detached_rpc_subs: HashSet<String>,
    recent_notifications: VecDeque<PluginNotificationDto>,
    auth_sources: BTreeMap<String, AuthenticationSourceDto>,
    auth_attempts: HashMap<String, AuthenticationAttemptDto>,
}

/// Process-wide single-writer bridge holding per-host plugin and authentication state.
#[derive(Default)]
pub struct PluginBridge {
    hosts: Mutex<HashMap<String, HostPluginState>>,
}

impl PluginBridge {
    /// Creates an empty [`PluginBridge`].
    pub fn new() -> Self {
        Self::default()
    }

    // -------------------------------------------------------------------------
    // Plugin state updates
    // -------------------------------------------------------------------------

    /// Replaces the cached installed-plugin map and `pluginsEnabled` gate for `host_id`.
    pub fn apply_plugin_list(
        &self,
        host_id: &str,
        plugins: &[PluginSummaryDto],
        plugins_enabled: Option<bool>,
    ) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        entry.plugins.clear();
        for plugin in plugins {
            entry.plugins.insert(plugin.id.clone(), plugin.clone());
        }
        if plugins_enabled.is_some() {
            entry.plugins_enabled = plugins_enabled;
        }
    }

    /// Upserts one plugin summary after install/reload/enable/disable/set_required.
    pub fn upsert_plugin(&self, host_id: &str, plugin: &PluginSummaryDto) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        entry.plugins.insert(plugin.id.clone(), plugin.clone());
    }

    /// Removes one plugin summary after `plugin.remove.response` reports `removed: true`.
    pub fn remove_plugin(&self, host_id: &str, plugin_id: &str) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            entry.plugins.remove(plugin_id);
            entry
                .active_rpc_subs
                .retain(|_, meta| meta.plugin_id != plugin_id);
        }
    }

    /// Returns a read-only snapshot of known plugins for `host_id`.
    pub fn plugins_snapshot(&self, host_id: &str) -> Vec<PluginSummaryDto> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.plugins.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns the last observed host `pluginsEnabled` trust gate, if known.
    pub fn plugins_enabled(&self, host_id: &str) -> Option<bool> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(host_id).and_then(|e| e.plugins_enabled)
    }

    // -------------------------------------------------------------------------
    // Plugin RPC subscription tracking
    // -------------------------------------------------------------------------

    /// Registers an accepted `plugin.rpc.subscribe` subscription for local event routing.
    pub fn register_rpc_subscription(
        &self,
        host_id: &str,
        subscription_id: String,
        plugin_id: String,
        method: String,
    ) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        entry.detached_rpc_subs.remove(&subscription_id);
        entry.active_rpc_subs.insert(
            subscription_id,
            PluginRpcSubMeta {
                plugin_id,
                method,
                last_seq: None,
            },
        );
    }

    /// Detaches an active RPC subscription locally so subsequent events for it are ignored.
    pub fn unregister_rpc_subscription(&self, host_id: &str, subscription_id: &str) -> bool {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            let removed = entry.active_rpc_subs.remove(subscription_id).is_some();
            if removed {
                if entry.detached_rpc_subs.len() >= MAX_DETACHED_RPC_SUBS {
                    entry.detached_rpc_subs.clear();
                }
                entry.detached_rpc_subs.insert(subscription_id.to_owned());
            }
            removed
        } else {
            false
        }
    }

    /// Returns the number of currently tracked RPC subscriptions on `host_id`.
    pub fn active_rpc_subscription_count(&self, host_id: &str) -> usize {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.active_rpc_subs.len())
            .unwrap_or(0)
    }

    // -------------------------------------------------------------------------
    // Notifications & Authentication snapshots
    // -------------------------------------------------------------------------

    /// Returns a read-only snapshot of recent `plugin.notification` entries for `host_id`.
    pub fn recent_notifications(&self, host_id: &str) -> Vec<PluginNotificationDto> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.recent_notifications.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Replaces the cached authentication source map for `host_id`.
    pub fn apply_auth_sources(&self, host_id: &str, sources: &[AuthenticationSourceDto]) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        entry.auth_sources.clear();
        for src in sources {
            entry.auth_sources.insert(src.id.clone(), src.clone());
        }
    }

    /// Upserts one authentication attempt snapshot.
    pub fn upsert_auth_attempt(&self, host_id: &str, attempt: &AuthenticationAttemptDto) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        entry
            .auth_attempts
            .insert(attempt.id.clone(), attempt.clone());
    }

    /// Returns a read-only snapshot of authentication sources for `host_id`.
    pub fn auth_sources_snapshot(&self, host_id: &str) -> Vec<AuthenticationSourceDto> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.auth_sources.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns a read-only snapshot of a tracked authentication attempt if known.
    pub fn auth_attempt_snapshot(
        &self,
        host_id: &str,
        attempt_id: &str,
    ) -> Option<AuthenticationAttemptDto> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .and_then(|e| e.auth_attempts.get(attempt_id).cloned())
    }

    // -------------------------------------------------------------------------
    // Inbound event handlers (single-writer state update BEFORE TSX emission)
    // -------------------------------------------------------------------------

    /// Handles an inbound `Plugins` or `Authentication` JSON notification before forwarding.
    ///
    /// Returns `None` for unrelated tags, malformed payloads, or events belonging to a
    /// locally-unsubscribed `subscription_id`.
    pub fn on_inbound_json_event(
        &self,
        host_id: &str,
        msg_type: &str,
        msg: &serde_json::Value,
    ) -> Option<PluginBridgeEvent> {
        match msg_type {
            "plugin.rpc.event" => {
                let evt = parse_plugin_rpc_event(host_id, msg).ok()?;
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.entry(host_id.to_owned()).or_default();
                if entry.detached_rpc_subs.contains(&evt.subscription_id) {
                    return None;
                }
                if let Some(meta) = entry.active_rpc_subs.get_mut(&evt.subscription_id)
                    && let Some(seq) = evt.seq
                {
                    meta.last_seq = Some(seq);
                }
                Some(PluginBridgeEvent::RpcEvent(evt))
            }
            "plugin.rpc.closed" => {
                let evt = parse_plugin_rpc_closed(host_id, msg).ok()?;
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(host_id) {
                    entry.active_rpc_subs.remove(&evt.subscription_id);
                }
                Some(PluginBridgeEvent::RpcClosed(evt))
            }
            "plugin.notification" => {
                let evt = parse_plugin_notification(host_id, msg).ok()?;
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.entry(host_id.to_owned()).or_default();
                if entry.recent_notifications.len() >= MAX_RECENT_NOTIFICATIONS {
                    entry.recent_notifications.pop_front();
                }
                entry.recent_notifications.push_back(evt.clone());
                Some(PluginBridgeEvent::Notification(evt))
            }
            "authentication.sources.update" => {
                let evt = parse_auth_sources_update(host_id, msg).ok()?;
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.entry(host_id.to_owned()).or_default();
                entry.auth_sources.clear();
                for src in &evt.sources {
                    entry.auth_sources.insert(src.id.clone(), src.clone());
                }
                Some(PluginBridgeEvent::AuthSourcesUpdate(evt))
            }
            "authentication.attempt.update" => {
                let evt = parse_auth_attempt_update(host_id, msg).ok()?;
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.entry(host_id.to_owned()).or_default();
                entry
                    .auth_attempts
                    .insert(evt.attempt.id.clone(), evt.attempt.clone());
                Some(PluginBridgeEvent::AuthAttemptUpdate(evt))
            }
            _ => None,
        }
    }

    /// Converts an inbound `0x20 Event` binary plugin frame into a [`PluginRpcEventDto`].
    ///
    /// Never logs the raw payload bytes.
    pub fn on_inbound_binary_event(
        &self,
        host_id: &str,
        subscription_id: &str,
        payload: &Bytes,
    ) -> PluginRpcEventDto {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(host_id.to_owned()).or_default();
        let next_seq = if let Some(meta) = entry.active_rpc_subs.get_mut(subscription_id) {
            let seq = meta.last_seq.map(|s| s.saturating_add(1)).unwrap_or(0);
            meta.last_seq = Some(seq);
            Some(seq)
        } else {
            None
        };
        PluginRpcEventDto {
            host_id: host_id.to_owned(),
            subscription_id: subscription_id.to_owned(),
            data_json: None,
            binary_base64: Some(STANDARD.encode(payload)),
            is_binary: true,
            seq: next_seq,
        }
    }

    /// Clears transient RPC subscriptions and authentication attempts on socket disconnect.
    pub fn cleanup_on_disconnect(&self, host_id: &str) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            entry.active_rpc_subs.clear();
            entry.detached_rpc_subs.clear();
            entry.auth_attempts.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn tracks_subscriptions_notifications_and_auth_updates_then_cleans_on_disconnect() {
        let bridge = PluginBridge::new();
        bridge.register_rpc_subscription(
            "h1",
            "sub_1".to_owned(),
            "hello-plugin".to_owned(),
            "stream".to_owned(),
        );
        assert_eq!(bridge.active_rpc_subscription_count("h1"), 1);

        let bin_evt = bridge.on_inbound_binary_event("h1", "sub_1", &Bytes::from_static(b"abc"));
        assert!(bin_evt.is_binary);
        assert_eq!(bin_evt.seq, Some(0));
        assert_eq!(bin_evt.binary_base64.as_deref(), Some("YWJj"));

        let notif_msg = json!({
            "type": "plugin.notification",
            "payload": { "pluginId": "hello-plugin", "title": "Ready" }
        });
        let emitted = bridge
            .on_inbound_json_event("h1", "plugin.notification", &notif_msg)
            .expect("notification event");
        assert!(matches!(emitted, PluginBridgeEvent::Notification(_)));
        assert_eq!(bridge.recent_notifications("h1").len(), 1);

        let sources_msg = json!({
            "type": "authentication.sources.update",
            "payload": {
                "sources": [{
                    "id": "sso",
                    "pluginId": "auth-p",
                    "label": "SSO",
                    "status": "connected",
                    "methods": []
                }]
            }
        });
        assert!(matches!(
            bridge.on_inbound_json_event("h1", "authentication.sources.update", &sources_msg),
            Some(PluginBridgeEvent::AuthSourcesUpdate(_))
        ));
        assert_eq!(bridge.auth_sources_snapshot("h1").len(), 1);

        let attempt_msg = json!({
            "type": "authentication.attempt.update",
            "payload": {
                "attempt": { "id": "att_1", "state": "waiting", "sourceId": "sso" }
            }
        });
        assert!(matches!(
            bridge.on_inbound_json_event("h1", "authentication.attempt.update", &attempt_msg),
            Some(PluginBridgeEvent::AuthAttemptUpdate(_))
        ));
        assert!(bridge.auth_attempt_snapshot("h1", "att_1").is_some());

        // Disconnect clears transient subs and attempts but keeps last-known notifications/sources.
        bridge.cleanup_on_disconnect("h1");
        assert_eq!(bridge.active_rpc_subscription_count("h1"), 0);
        assert!(bridge.auth_attempt_snapshot("h1", "att_1").is_none());
        assert_eq!(bridge.auth_sources_snapshot("h1").len(), 1);

        // Plugin removal also removes its summary cleanly.
        bridge.upsert_plugin(
            "h1",
            &PluginSummaryDto {
                id: "hello-plugin".to_owned(),
                version: "0.1.0".to_owned(),
                name: None,
                description: None,
                enabled: true,
                required: false,
                state: "running".to_owned(),
                source_kind: None,
                source: None,
                data_dir: None,
                error: None,
                client_bundle: None,
            },
        );
        assert_eq!(bridge.plugins_snapshot("h1").len(), 1);
        bridge.remove_plugin("h1", "hello-plugin");
        assert!(bridge.plugins_snapshot("h1").is_empty());
    }

    #[test]
    fn rpc_closed_removes_subscription_and_notification_buffer_is_bounded() {
        let bridge = PluginBridge::new();
        bridge.register_rpc_subscription(
            "h1",
            "sub_x".to_owned(),
            "hello".to_owned(),
            "events".to_owned(),
        );
        let closed = json!({
            "type": "plugin.rpc.closed",
            "payload": { "subscriptionId": "sub_x", "reason": "done" }
        });
        assert!(matches!(
            bridge.on_inbound_json_event("h1", "plugin.rpc.closed", &closed),
            Some(PluginBridgeEvent::RpcClosed(_))
        ));
        assert_eq!(bridge.active_rpc_subscription_count("h1"), 0);

        for i in 0..(MAX_RECENT_NOTIFICATIONS + 10) {
            let msg = json!({
                "type": "plugin.notification",
                "payload": { "pluginId": "hello", "title": format!("msg {i}") }
            });
            bridge.on_inbound_json_event("h1", "plugin.notification", &msg);
        }
        let history = bridge.recent_notifications("h1");
        assert_eq!(history.len(), MAX_RECENT_NOTIFICATIONS);
        assert_eq!(history.first().unwrap().title, "msg 10");
    }

    #[test]
    fn detached_subscription_events_are_dropped() {
        let bridge = PluginBridge::new();
        bridge.register_rpc_subscription(
            "h1",
            "sub_det".to_owned(),
            "hello".to_owned(),
            "stream".to_owned(),
        );
        let evt = json!({
            "type": "plugin.rpc.event",
            "payload": {
                "subscriptionId": "sub_det",
                "data": { "n": 1 },
                "seq": 1
            }
        });
        assert!(matches!(
            bridge.on_inbound_json_event("h1", "plugin.rpc.event", &evt),
            Some(PluginBridgeEvent::RpcEvent(_))
        ));

        assert!(bridge.unregister_rpc_subscription("h1", "sub_det"));
        assert!(
            bridge
                .on_inbound_json_event("h1", "plugin.rpc.event", &evt)
                .is_none(),
            "events for detached subscription_id must be dropped"
        );
    }
}

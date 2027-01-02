//! Active session registry supporting scoped metadata, transport accounting, and immediate eviction.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lyrel_protocol::envelope::DaemonPermission;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::{AccessTransport, AdmissionSessionKind, SessionScope};

/// Client metadata captured at admission time for `daemon.clients.list.response`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionClientMetadata {
    /// Client identifier declared in `hello.clientId`.
    pub client_id: String,
    /// Client type (`"mobile"`, `"browser"`, `"cli"`, `"mcp"`, `"hub"`).
    pub client_type: String,
    /// Optional client display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional client platform (`"macos"`, `"windows"`, `"linux"`, `"ios"`, `"android"`, `"web"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Optional application kind (`"desktop"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_kind: Option<String>,
    /// Optional app version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Optional OS name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// Optional device model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// Optional browser name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_name: Option<String>,
    /// Remote peer IP address, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    /// Classified transport (`"local"`, `"direct"`, `"tailscale"`, `"relay"`).
    pub transport: String,
    /// Auth method label (`"open"`, `"password"`, `"device"`, `"invite"`, `"plugin"`, `"local"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// ISO-8601 connection timestamp.
    pub connected_at: String,
    /// Permissions granted to this session.
    #[serde(default)]
    pub permissions: Vec<DaemonPermission>,
    /// Optional internal flag (excluded when `includeInternal` is false).
    #[serde(default)]
    pub internal: bool,
    /// Parent link session ID for routed sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_session_id: Option<String>,
}

/// Wire summary entry emitted by `daemon.clients.list.response` and `daemon.clients.changed`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSessionSummary {
    /// Public session identifier (e.g. `"sess_1"`).
    pub session_id: String,
    /// Client identifier.
    pub client_id: String,
    /// Client type.
    pub client_type: String,
    /// Account identifier.
    pub account_id: String,
    /// Optional device credential ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Platform label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// App kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_kind: Option<String>,
    /// App version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// OS name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// Device model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// Browser name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_name: Option<String>,
    /// Transport label (`"local"`, `"direct"`, `"tailscale"`, `"relay"`).
    pub transport: String,
    /// Remote peer IP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    /// Auth method label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// ISO-8601 connected timestamp.
    pub connected_at: String,
    /// Permissions granted.
    pub permissions: Vec<DaemonPermission>,
    /// Parent link session ID if routed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_session_id: Option<String>,
    /// Connection state (`"online"`).
    pub state: String,
}

/// Active session handle registered so evictions and revocations can immediately close live sessions.
#[derive(Debug, Clone)]
pub struct ActiveSessionToken {
    /// Numeric session identifier.
    pub session_id: u64,
    /// Public string session identifier (`sess_<n>`).
    pub public_session_id: String,
    /// Account / principal identifier that owns this session.
    pub account_id: String,
    /// Transport used when this session was admitted.
    pub transport: AccessTransport,
    /// `true` when this session is a multiplexed virtual session riding over a parent link.
    pub is_routed: bool,
    /// Admission mechanism used by this session.
    pub kind: AdmissionSessionKind,
    /// Optional mutable session scope applied via `access.session.set_scope`.
    pub scope: Arc<Mutex<Option<SessionScope>>>,
    /// Optional client metadata attached after admission.
    pub metadata: Arc<Mutex<Option<SessionClientMetadata>>>,
    /// Cancelled immediately when evicted (e.g. account/credential revoked or password changed).
    pub cancel: CancellationToken,
}

impl ActiveSessionToken {
    /// Returns the credential ID if this session was admitted with a device credential.
    pub fn credential_id(&self) -> Option<&str> {
        match &self.kind {
            AdmissionSessionKind::DeviceCredential { credential_id } => {
                Some(credential_id.as_str())
            }
            _ => None,
        }
    }

    /// Returns `true` when this session was admitted solely by host password.
    pub fn is_password_only(&self) -> bool {
        matches!(self.kind, AdmissionSessionKind::PasswordOnly)
    }

    /// Returns `true` when this session is an unprotected relay connection.
    pub fn is_unprotected_relay(&self) -> bool {
        self.transport == AccessTransport::Relay
            && matches!(self.kind, AdmissionSessionKind::OpenMode)
    }
}

/// Registry tracking live sessions for immediate revocation/eviction.
pub struct ActiveSessionRegistry {
    next_id: AtomicU64,
    sessions: Mutex<HashMap<u64, ActiveSessionToken>>,
    changes_tx: broadcast::Sender<()>,
}

impl Default for ActiveSessionRegistry {
    fn default() -> Self {
        let (changes_tx, _) = broadcast::channel(64);
        Self {
            next_id: AtomicU64::new(0),
            sessions: Mutex::new(HashMap::new()),
            changes_tx,
        }
    }
}

impl ActiveSessionRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribes to live session list changes (`daemon.clients.changed`).
    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.changes_tx.subscribe()
    }

    fn notify_changed(&self) {
        let _ = self.changes_tx.send(());
    }

    /// Attaches client metadata to a registered session and notifies observers.
    pub fn set_client_metadata(&self, session_id: u64, meta: SessionClientMetadata) {
        let slot = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&session_id).map(|s| Arc::clone(&s.metadata))
        };
        if let Some(slot) = slot {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(meta);
            self.notify_changed();
        }
    }

    /// Lists currently active sessions as [`DaemonSessionSummary`] entries.
    pub fn list_sessions(&self, include_internal: bool) -> Vec<DaemonSessionSummary> {
        let snapshot: Vec<ActiveSessionToken> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.values().cloned().collect()
        };
        let mut out = Vec::with_capacity(snapshot.len());
        for tok in snapshot {
            let meta = tok
                .metadata
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(m) = meta else {
                continue;
            };
            if m.internal && !include_internal {
                continue;
            }
            out.push(DaemonSessionSummary {
                session_id: tok.public_session_id.clone(),
                client_id: m.client_id,
                client_type: m.client_type,
                account_id: tok.account_id.clone(),
                credential_id: tok.credential_id().map(ToOwned::to_owned),
                name: m.name,
                platform: m.platform,
                app_kind: m.app_kind,
                app_version: m.app_version,
                os_name: m.os_name,
                device_model: m.device_model,
                browser_name: m.browser_name,
                transport: m.transport,
                remote_ip: m.remote_ip,
                auth_method: m.auth_method,
                connected_at: m.connected_at,
                permissions: m.permissions,
                via_session_id: m.via_session_id,
                state: "online".to_owned(),
            });
        }
        out.sort_by(|a, b| {
            a.connected_at
                .cmp(&b.connected_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        out
    }

    /// Registers a newly admitted session and returns its eviction handle.
    pub fn register(&self, kind: AdmissionSessionKind) -> ActiveSessionToken {
        self.register_session("owner".to_owned(), kind, AccessTransport::Direct)
    }

    /// Registers a newly admitted physical session with full principal and transport identity.
    pub fn register_session(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
    ) -> ActiveSessionToken {
        self.register_session_inner(account_id, kind, transport, false)
    }

    /// Registers a multiplexed virtual routed session riding over a parent physical link.
    pub fn register_routed_session(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
    ) -> ActiveSessionToken {
        self.register_session_inner(account_id, kind, transport, true)
    }

    fn register_session_inner(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
        is_routed: bool,
    ) -> ActiveSessionToken {
        let session_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = ActiveSessionToken {
            session_id,
            public_session_id: format!("sess_{session_id}"),
            account_id,
            transport,
            is_routed,
            kind,
            scope: Arc::new(Mutex::new(None)),
            metadata: Arc::new(Mutex::new(None)),
            cancel: CancellationToken::new(),
        };
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(session_id, token.clone());
        drop(guard);
        self.notify_changed();
        token
    }

    /// Removes a closed session from the registry.
    pub fn unregister(&self, session_id: u64) {
        let removed = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&session_id).is_some()
        };
        if removed {
            self.notify_changed();
        }
    }

    /// Immediately cancels and removes every `PasswordOnly` session.
    pub fn evict_password_only(&self) -> usize {
        self.evict_matching(|s| s.is_password_only())
    }

    /// Immediately cancels and removes every session matching `session_id` (e.g. `"sess_1"`).
    pub fn evict_by_session_id(&self, session_id: &str) -> usize {
        self.evict_matching(|s| s.public_session_id == session_id)
    }

    /// Immediately cancels and removes every session owned by `account_id`.
    pub fn evict_by_account(&self, account_id: &str) -> usize {
        self.evict_matching(|s| s.account_id == account_id)
    }

    /// Immediately cancels and removes every session authenticated via `credential_id`.
    pub fn evict_by_credential(&self, credential_id: &str) -> usize {
        self.evict_matching(|s| s.credential_id() == Some(credential_id))
    }

    /// Immediately cancels and removes every unprotected `OpenMode` session over `Relay`.
    pub fn evict_unprotected_relay(&self) -> usize {
        self.evict_matching(|s| s.is_unprotected_relay())
    }

    fn evict_matching(&self, predicate: impl Fn(&ActiveSessionToken) -> bool) -> usize {
        let evicted: Vec<ActiveSessionToken> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<u64> = guard
                .iter()
                .filter(|(_, s)| predicate(s))
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
        };
        let count = evicted.len();
        for s in evicted {
            s.cancel.cancel();
        }
        if count > 0 {
            self.notify_changed();
        }
        count
    }

    /// Applies or clears `scope` on a live session. Returns `true` if the session was found.
    pub fn set_session_scope(&self, session_id: &str, scope: Option<SessionScope>) -> bool {
        let slot = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .find(|s| s.public_session_id == session_id)
                .map(|s| Arc::clone(&s.scope))
        };
        let Some(slot) = slot else {
            return false;
        };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = scope;
        true
    }

    /// Returns the account ID owning `session_id`, if currently active.
    pub fn session_account_id(&self, session_id: &str) -> Option<String> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .find(|s| s.public_session_id == session_id)
            .map(|s| s.account_id.clone())
    }

    /// Cancels and removes every registered session (used during graceful daemon shutdown).
    pub fn evict_all(&self) -> usize {
        let evicted: Vec<ActiveSessionToken> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, s)| s).collect()
        };
        let count = evicted.len();
        for s in evicted {
            s.cancel.cancel();
        }
        if count > 0 {
            self.notify_changed();
        }
        count
    }

    /// Current active session count.
    pub fn len(&self) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }

    /// Counts active sessions matching a specific transport kind.
    pub fn count_by_transport(&self, transport: AccessTransport) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().filter(|s| s.transport == transport).count()
    }

    /// Counts active non-routed physical sessions matching a specific transport kind.
    pub fn count_physical_by_transport(&self, transport: AccessTransport) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .filter(|s| !s.is_routed && s.transport == transport)
            .count()
    }

    /// Returns `true` when no sessions are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

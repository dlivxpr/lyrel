//! In-process real-time revocation event bus backed by `tokio::sync::broadcast`.
//!
//! All revocation sources (account revoke, credential revoke, session eviction,
//! host password change/removal, and unprotected-relay revocation) publish a
//! strongly-typed [`RevocationEvent`]. Active WebSocket sessions, future
//! **Connected host** routing channels, and `network-tunnel` connections subscribe
//! via [`RevocationBus::subscribe`] to immediately tear down matching credentials
//! and sessions without polling.

use tokio::sync::broadcast;

const DEFAULT_BUS_CAPACITY: usize = 256;

/// Strongly-typed revocation event broadcast to all live daemon subsystems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevocationEvent {
    /// A **Principal** (account) was revoked or evicted by account ID.
    PrincipalRevoked {
        /// Revoked account / principal identifier.
        principal_id: String,
        /// Human-readable reason (never contains secrets).
        reason: String,
    },
    /// A specific live session was evicted by session ID.
    SessionEvicted {
        /// Public session identifier (`sess_<n>`).
        session_id: String,
        /// Optional owning principal/account identifier.
        principal_id: Option<String>,
        /// Human-readable reason (never contains secrets).
        reason: String,
    },
    /// A specific enrolled device credential was revoked.
    CredentialRevoked {
        /// Revoked credential identifier (`cred_...`).
        credential_id: String,
        /// Optional owning principal/account identifier.
        principal_id: Option<String>,
        /// Human-readable reason (never contains secrets).
        reason: String,
    },
    /// The host password was changed or removed; `PasswordOnly` sessions must disconnect.
    PasswordChanged {
        /// `true` when the host password was removed rather than rotated.
        removed: bool,
        /// Human-readable reason (never contains secrets).
        reason: String,
    },
    /// Unprotected relay access was revoked (`relay_requires_auth` or `mode = protected`).
    UnprotectedRelayRevoked {
        /// Human-readable reason (never contains secrets).
        reason: String,
    },
}

impl RevocationEvent {
    /// Returns the targeted principal ID when this event revokes a principal.
    pub fn principal_id(&self) -> Option<&str> {
        match self {
            Self::PrincipalRevoked { principal_id, .. } => Some(principal_id.as_str()),
            _ => None,
        }
    }

    /// Returns the targeted session ID when this event evicts a specific session.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::SessionEvicted { session_id, .. } => Some(session_id.as_str()),
            _ => None,
        }
    }

    /// Returns the targeted credential ID when this event revokes a device credential.
    pub fn credential_id(&self) -> Option<&str> {
        match self {
            Self::CredentialRevoked { credential_id, .. } => Some(credential_id.as_str()),
            _ => None,
        }
    }

    /// Returns a concise, secret-free human-readable close reason.
    pub fn reason(&self) -> &str {
        match self {
            Self::PrincipalRevoked { reason, .. }
            | Self::SessionEvicted { reason, .. }
            | Self::CredentialRevoked { reason, .. }
            | Self::PasswordChanged { reason, .. }
            | Self::UnprotectedRelayRevoked { reason } => reason.as_str(),
        }
    }

    /// Evaluates whether this revocation event matches a live session/ticket identity.
    pub fn matches(
        &self,
        principal_id: &str,
        session_id: &str,
        credential_id: Option<&str>,
        is_password_only: bool,
        is_unprotected_relay: bool,
    ) -> bool {
        match self {
            Self::PrincipalRevoked {
                principal_id: target,
                ..
            } => target == principal_id,
            Self::SessionEvicted {
                session_id: target, ..
            } => target == session_id,
            Self::CredentialRevoked {
                credential_id: target,
                ..
            } => credential_id == Some(target.as_str()),
            Self::PasswordChanged { .. } => is_password_only,
            Self::UnprotectedRelayRevoked { .. } => is_unprotected_relay,
        }
    }
}

/// Broadcast-backed in-process revocation event bus.
pub struct RevocationBus {
    tx: broadcast::Sender<RevocationEvent>,
}

impl Default for RevocationBus {
    fn default() -> Self {
        Self::new()
    }
}

impl RevocationBus {
    /// Creates a new revocation bus with default buffer capacity.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_BUS_CAPACITY)
    }

    /// Creates a new revocation bus with an explicit broadcast buffer capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        let (tx, _rx) = broadcast::channel(capacity.max(16));
        Self { tx }
    }

    /// Publishes a revocation event to all active subscribers.
    ///
    /// Returns the number of currently connected receivers (0 if none are attached).
    pub fn publish(&self, event: RevocationEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    /// Subscribes to all future revocation events.
    pub fn subscribe(&self) -> broadcast::Receiver<RevocationEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_every_revocation_granularity() {
        let p = RevocationEvent::PrincipalRevoked {
            principal_id: "acc_1".to_owned(),
            reason: "revoked".to_owned(),
        };
        assert!(p.matches("acc_1", "sess_1", None, false, false));
        assert!(!p.matches("acc_2", "sess_1", None, false, false));

        let s = RevocationEvent::SessionEvicted {
            session_id: "sess_9".to_owned(),
            principal_id: Some("acc_1".to_owned()),
            reason: "evicted".to_owned(),
        };
        assert!(s.matches("acc_1", "sess_9", None, false, false));
        assert!(!s.matches("acc_1", "sess_1", None, false, false));

        let c = RevocationEvent::CredentialRevoked {
            credential_id: "cred_7".to_owned(),
            principal_id: Some("acc_1".to_owned()),
            reason: "revoked".to_owned(),
        };
        assert!(c.matches("acc_1", "sess_1", Some("cred_7"), false, false));
        assert!(!c.matches("acc_1", "sess_1", Some("cred_8"), false, false));
        assert!(!c.matches("acc_1", "sess_1", None, false, false));

        let pw = RevocationEvent::PasswordChanged {
            removed: false,
            reason: "password changed".to_owned(),
        };
        assert!(pw.matches("owner", "sess_1", None, true, false));
        assert!(!pw.matches("owner", "sess_1", None, false, false));

        let relay = RevocationEvent::UnprotectedRelayRevoked {
            reason: "relay auth required".to_owned(),
        };
        assert!(relay.matches("owner", "sess_1", None, false, true));
        assert!(!relay.matches("owner", "sess_1", None, false, false));
    }
}

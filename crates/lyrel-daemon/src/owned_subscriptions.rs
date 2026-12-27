//! Strongly-typed `owned_subscriptions` registry backed by `SourceId`, `DeliveryProof`, and `CancellationToken`.
//!
//! Replaces Paseo's Node `WeakMap` + `AsyncLocalStorage` with compile-time-safe handles:
//! - Each physical connection (`SourceId`) binds `Modern` or `Legacy` **once** at handshake; renegotiation fails.
//! - `Modern` mode mandates server-assigned UUID `subscriptionId` and rejects client-chosen IDs.
//! - Disconnecting a source cancels its root `CancellationToken`, automatically cancelling every
//!   request-scoped and subscription-scoped child token.
//! - Permission revocation emits close notifications via [`TerminalBypassProof`], bypassing the
//!   now-false `allow()` predicate so clients never hang waiting.
//! - Binary replies are strictly limited to [`BinaryReplyRequestKind`] (`file_explorer_request` and
//!   `plugin.rpc.invoke.request`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lyrel_protocol::capabilities::SubscriptionOwnership;
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Strongly-typed identifier for a physical WebSocket or IPC source connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceId(u64);

impl SourceId {
    /// Wraps a monotonically assigned source identifier.
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// Returns the raw numeric identifier.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Request types permitted to answer with binary WebSocket frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryReplyRequestKind {
    /// `file_explorer_request`
    FileExplorerRequest,
    /// `plugin.rpc.invoke.request`
    PluginRpcInvokeRequest,
}

impl BinaryReplyRequestKind {
    /// Matches strictly the Paseo `BINARY_REPLY_REQUESTS` allowlist.
    pub fn from_wire_tag(tag: &str) -> Option<Self> {
        match tag {
            "file_explorer_request" => Some(Self::FileExplorerRequest),
            "plugin.rpc.invoke.request" => Some(Self::PluginRpcInvokeRequest),
            _ => None,
        }
    }
}

/// Errors emitted by [`SessionDelivery`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SubscriptionError {
    /// Attempted to change `Modern`/`Legacy` subscription ownership after handshake binding.
    #[error("cannot renegotiate subscription ownership on an active source")]
    RenegotiationForbidden,
    /// Source connection is not attached or has already been detached.
    #[error("subscription source is closed")]
    SourceClosed,
    /// `Modern` mode requires a non-empty `requestId` to open an owned subscription.
    #[error("owned subscriptions require a non-empty requestId")]
    MissingRequestId,
    /// `Modern` mode forbids client-chosen `subscriptionId` values.
    #[error("subscription IDs are assigned by the host in Modern mode")]
    ClientSubscriptionIdForbidden,
    /// Binary reply attempted for a request kind outside `BINARY_REPLY_REQUESTS`.
    #[error("binary reply is not permitted for this request type")]
    BinaryReplyNotAllowed,
}

/// Request-scoped provenance carrying a child `CancellationToken` bound to the owning source.
#[derive(Debug, Clone)]
pub struct RequestContext {
    /// Owning physical connection.
    pub source_id: SourceId,
    /// Optional correlating `requestId`.
    pub request_id: Option<String>,
    /// Populated only for requests in `BINARY_REPLY_REQUESTS`.
    pub binary_reply_kind: Option<BinaryReplyRequestKind>,
    /// Child cancellation token automatically cancelled when the source disconnects.
    pub cancel: CancellationToken,
}

/// Unforgeable proof token authorizing a normal outbound delivery to a specific source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryProof {
    source_id: SourceId,
    subscription_id: Option<String>,
}

/// Unforgeable terminal-only proof allowing a close frame to bypass a revoked `allow()` predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBypassProof {
    source_id: SourceId,
}

/// Predicate checked before delivering events on a subscription.
pub type AllowFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Cleanup callback invoked exactly once when a subscription is cancelled or released.
pub type StopFn = Arc<dyn Fn() + Send + Sync>;

struct SubscriptionEntry {
    id: String,
    response_id: String,
    family: String,
    legacy_slot: String,
    active: AtomicBool,
    cancel: CancellationToken,
    allow: AllowFn,
    stop: StopFn,
}

struct SourceEntry {
    ownership: SubscriptionOwnership,
    active: bool,
    cancel: CancellationToken,
    subscriptions: HashMap<String, Arc<SubscriptionEntry>>,
}

/// Metadata passed to `release_disallowed` revocation callbacks.
pub struct RevokedSubscription<'a> {
    /// Source connection that owned the revoked subscription.
    pub source_id: SourceId,
    /// Subscription family (e.g. `"plugin-rpc"`).
    pub family: &'a str,
    /// Wire `subscriptionId` echoed in the terminal close notification.
    pub response_id: &'a str,
}

impl RevokedSubscription<'_> {
    /// Issues a terminal bypass proof so `plugin.rpc.closed` can still reach the client.
    pub fn issue_terminal_bypass_proof(&self) -> TerminalBypassProof {
        TerminalBypassProof {
            source_id: self.source_id,
        }
    }
}

/// Handle to a live server-owned subscription.
#[derive(Clone)]
pub struct OwnedSubscriptionHandle {
    source_id: SourceId,
    entry: Arc<SubscriptionEntry>,
}

impl std::fmt::Debug for OwnedSubscriptionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedSubscriptionHandle")
            .field("source_id", &self.source_id)
            .field("id", &self.entry.id)
            .field("response_id", &self.entry.response_id)
            .field("family", &self.entry.family)
            .finish()
    }
}

impl OwnedSubscriptionHandle {
    /// Server-assigned UUID subscription identifier.
    pub fn id(&self) -> &str {
        &self.entry.id
    }

    /// Identifier echoed to the client (always equals [`Self::id`] in `Modern` mode).
    pub fn response_id(&self) -> &str {
        &self.entry.response_id
    }

    /// Owning physical source.
    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    /// Subscription family name.
    pub fn family(&self) -> &str {
        &self.entry.family
    }

    /// Cancellation token cancelled on release, revocation, or source disconnect.
    pub fn token(&self) -> &CancellationToken {
        &self.entry.cancel
    }

    /// Issues a [`DeliveryProof`] if and only if the subscription is still active and allowed.
    pub fn delivery_proof(&self) -> Option<DeliveryProof> {
        if self.entry.active.load(Ordering::Acquire)
            && !self.entry.cancel.is_cancelled()
            && (self.entry.allow)()
        {
            Some(DeliveryProof {
                source_id: self.source_id,
                subscription_id: Some(self.entry.id.clone()),
            })
        } else {
            None
        }
    }
}

/// Connection-scoped subscription ownership registry.
#[derive(Default)]
pub struct SessionDelivery {
    sources: Mutex<HashMap<SourceId, SourceEntry>>,
}

impl SessionDelivery {
    /// Creates an empty [`SessionDelivery`] registry.
    pub fn new() -> Self {
        Self {
            sources: Mutex::new(HashMap::new()),
        }
    }

    /// Binds `ownership` (`Modern` or `Legacy`) once for `source_id`.
    ///
    /// Re-attaching with the same mode is idempotent; attempting to switch modes returns
    /// [`SubscriptionError::RenegotiationForbidden`].
    pub fn attach(
        &self,
        source_id: SourceId,
        ownership: SubscriptionOwnership,
    ) -> Result<(), SubscriptionError> {
        let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&source_id) {
            if existing.ownership != ownership {
                return Err(SubscriptionError::RenegotiationForbidden);
            }
            return Ok(());
        }
        guard.insert(
            source_id,
            SourceEntry {
                ownership,
                active: true,
                cancel: CancellationToken::new(),
                subscriptions: HashMap::new(),
            },
        );
        Ok(())
    }

    /// Returns the bound ownership mode for `source_id`, if attached.
    pub fn ownership(&self, source_id: SourceId) -> Option<SubscriptionOwnership> {
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&source_id).map(|s| s.ownership)
    }

    /// Creates a request-scoped [`RequestContext`] whose `cancel` token is tied to `source_id`.
    pub fn request_context(
        &self,
        source_id: SourceId,
        request_id: Option<String>,
        binary_reply_kind: Option<BinaryReplyRequestKind>,
    ) -> Result<RequestContext, SubscriptionError> {
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        let source = guard
            .get(&source_id)
            .filter(|s| s.active)
            .ok_or(SubscriptionError::SourceClosed)?;
        Ok(RequestContext {
            source_id,
            request_id,
            binary_reply_kind,
            cancel: source.cancel.child_token(),
        })
    }

    /// Opens a subscription owned by `ctx.source_id`.
    pub fn begin_subscription(
        &self,
        ctx: &RequestContext,
        family: &str,
        requested_id: Option<&str>,
        legacy_slot: Option<&str>,
        allow: AllowFn,
        stop: StopFn,
    ) -> Result<OwnedSubscriptionHandle, SubscriptionError> {
        let (handle, replaced_legacy) = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let source = guard
                .get_mut(&ctx.source_id)
                .filter(|s| s.active)
                .ok_or(SubscriptionError::SourceClosed)?;

            if source.ownership == SubscriptionOwnership::Modern {
                let has_req_id = ctx
                    .request_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_req_id {
                    return Err(SubscriptionError::MissingRequestId);
                }
                if requested_id.is_some() {
                    return Err(SubscriptionError::ClientSubscriptionIdForbidden);
                }
            }

            let slot = legacy_slot.unwrap_or(family).to_owned();
            let mut replaced = Vec::new();
            if source.ownership == SubscriptionOwnership::Legacy {
                let prior_ids: Vec<String> = source
                    .subscriptions
                    .iter()
                    .filter(|(_, entry)| entry.legacy_slot == slot)
                    .map(|(id, _)| id.clone())
                    .collect();
                for pid in prior_ids {
                    if let Some(entry) = source.subscriptions.remove(&pid) {
                        replaced.push(entry);
                    }
                }
            }

            let server_id = Uuid::new_v4().to_string();
            let response_id = match source.ownership {
                SubscriptionOwnership::Modern => server_id.clone(),
                SubscriptionOwnership::Legacy => requested_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| server_id.clone()),
            };

            let entry = Arc::new(SubscriptionEntry {
                id: server_id.clone(),
                response_id,
                family: family.to_owned(),
                legacy_slot: slot,
                active: AtomicBool::new(true),
                cancel: ctx.cancel.child_token(),
                allow,
                stop,
            });
            source.subscriptions.insert(server_id, Arc::clone(&entry));
            (
                OwnedSubscriptionHandle {
                    source_id: ctx.source_id,
                    entry,
                },
                replaced,
            )
        };

        for old in replaced_legacy {
            terminate_entry(&old);
        }
        Ok(handle)
    }

    /// Releases a single subscription belonging to `source_id`.
    pub fn release_subscription(&self, source_id: SourceId, id_or_response_id: &str) -> bool {
        let removed = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let Some(source) = guard.get_mut(&source_id) else {
                return false;
            };
            if let Some(entry) = source.subscriptions.remove(id_or_response_id) {
                Some(entry)
            } else if source.ownership == SubscriptionOwnership::Legacy {
                let found_key = source
                    .subscriptions
                    .iter()
                    .find(|(_, e)| e.response_id == id_or_response_id)
                    .map(|(k, _)| k.clone());
                found_key.and_then(|k| source.subscriptions.remove(&k))
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            terminate_entry(&entry);
            true
        } else {
            false
        }
    }

    /// Revokes all subscriptions whose `allow()` predicate now returns `false`.
    ///
    /// Invokes `on_revoke` while the subscription metadata is still intact so callers can emit
    /// terminal close frames (e.g. `plugin.rpc.closed`) via [`RevokedSubscription::issue_terminal_bypass_proof`].
    pub fn release_disallowed<F>(&self, family: Option<&str>, mut on_revoke: F) -> usize
    where
        F: FnMut(RevokedSubscription<'_>),
    {
        let revoked: Vec<(SourceId, Arc<SubscriptionEntry>)> = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            for (&source_id, source) in guard.iter_mut() {
                if !source.active {
                    continue;
                }
                let doomed: Vec<String> = source
                    .subscriptions
                    .iter()
                    .filter(|(_, entry)| {
                        family.is_none_or(|f| entry.family == f) && !(entry.allow)()
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in doomed {
                    if let Some(entry) = source.subscriptions.remove(&id) {
                        list.push((source_id, entry));
                    }
                }
            }
            list
        };

        let count = revoked.len();
        for (source_id, entry) in revoked {
            if entry.active.load(Ordering::Acquire) {
                on_revoke(RevokedSubscription {
                    source_id,
                    family: &entry.family,
                    response_id: &entry.response_id,
                });
            }
            terminate_entry(&entry);
        }
        count
    }

    /// Detaches a disconnected source, cancelling its root token and all owned subscriptions.
    pub fn detach(&self, source_id: SourceId) {
        let removed = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let Some(mut source) = guard.remove(&source_id) else {
                return;
            };
            source.active = false;
            source.cancel.cancel();
            source
                .subscriptions
                .into_values()
                .collect::<Vec<Arc<SubscriptionEntry>>>()
        };
        for entry in removed {
            terminate_entry(&entry);
        }
    }

    /// Authorizes a binary reply for `ctx`, enforcing the strict `BINARY_REPLY_REQUESTS` allowlist.
    pub fn authorize_binary_reply(
        &self,
        ctx: &RequestContext,
    ) -> Result<DeliveryProof, SubscriptionError> {
        if ctx.binary_reply_kind.is_none() {
            return Err(SubscriptionError::BinaryReplyNotAllowed);
        }
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        let source = guard
            .get(&ctx.source_id)
            .filter(|s| s.active)
            .ok_or(SubscriptionError::SourceClosed)?;
        if ctx.cancel.is_cancelled() || source.cancel.is_cancelled() {
            return Err(SubscriptionError::SourceClosed);
        }
        Ok(DeliveryProof {
            source_id: ctx.source_id,
            subscription_id: None,
        })
    }

    /// Verifies that `proof` permits normal delivery to `source_id` right now.
    pub fn permits(&self, source_id: SourceId, proof: &DeliveryProof) -> bool {
        if proof.source_id != source_id {
            return false;
        }
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        let Some(source) = guard.get(&source_id) else {
            return false;
        };
        if !source.active || source.cancel.is_cancelled() {
            return false;
        }
        match &proof.subscription_id {
            Some(sub_id) => {
                let Some(entry) = source.subscriptions.get(sub_id) else {
                    return false;
                };
                entry.active.load(Ordering::Acquire)
                    && !entry.cancel.is_cancelled()
                    && (entry.allow)()
            }
            None => true,
        }
    }

    /// Verifies that a terminal close bypass proof may still reach an active `source_id`.
    pub fn permits_terminal_bypass(
        &self,
        source_id: SourceId,
        proof: &TerminalBypassProof,
    ) -> bool {
        if proof.source_id != source_id {
            return false;
        }
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&source_id)
            .is_some_and(|s| s.active && !s.cancel.is_cancelled())
    }

    /// Number of active subscriptions currently owned by `source_id`.
    pub fn source_registration_count(&self, source_id: SourceId) -> usize {
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&source_id)
            .map(|s| s.subscriptions.len())
            .unwrap_or(0)
    }
}

fn terminate_entry(entry: &SubscriptionEntry) {
    if entry.active.swap(false, Ordering::AcqRel) {
        entry.cancel.cancel();
        (entry.stop)();
    }
}

//! `PluginNotificationDispatcher`: validation, 60s same-key deduplication, dual token-bucket
//! rate limiting, normalization, and broadcast delivery to authorized connected clients.
//!
//! Enforced limits:
//! - `title <= 160` Unicode scalar characters
//! - `body <= 500` Unicode scalar characters
//! - `key <= 128` Unicode scalar characters
//! - `open` / `data` `<= 1024` UTF-8 bytes serialized
//! - Same `(pluginId, key)` deduplicated for `60s`
//! - Per-scope token bucket: burst `10`, refills `1` token every `6s`
//! - Per-plugin global token bucket: burst `60`, refills `1` token every `1s`

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lyrel_plugin_sdk::extensions::PluginNotificationInput;
use lyrel_protocol::session::plugins::{PluginNotificationLevel, PluginNotificationPayload};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::broadcast;

use crate::plugins::store::now_rfc3339;

/// Deduplication window for identical `(pluginId, key)` notifications (`60s`).
pub const NOTIFICATION_DEDUPE_WINDOW: Duration = Duration::from_secs(60);

/// Burst capacity for the per-scope notification token bucket.
pub const SCOPE_BUCKET_CAPACITY: u32 = 10;

/// Refill interval for `1` token in the per-scope notification bucket (`6s`).
pub const SCOPE_BUCKET_REFILL_INTERVAL: Duration = Duration::from_secs(6);

/// Burst capacity for the per-plugin global notification token bucket.
pub const PLUGIN_BUCKET_CAPACITY: u32 = 60;

/// Refill interval for `1` token in the per-plugin global notification bucket (`1s`).
pub const PLUGIN_BUCKET_REFILL_INTERVAL: Duration = Duration::from_secs(1);

/// Default scope key when a notification specifies no explicit scope or `open` target.
const DEFAULT_NOTIFICATION_SCOPE: &str = "__default__";

/// Broadcast channel capacity for normalized `plugin.notification` payloads.
const NOTIFICATION_CHANNEL_CAPACITY: usize = 256;

/// Clock abstraction enabling deterministic, sleep-free tests for dedup & token buckets.
pub trait NotificationClock: Send + Sync {
    /// Returns the current monotonic instant.
    fn now(&self) -> Instant;
}

/// Default production clock backed by [`Instant::now`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl NotificationClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Structured rejection reason returned when a notification is dropped.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NotificationDropReason {
    /// Notification payload failed length, byte cap, or schema validation.
    #[error("invalid_notification: {message}")]
    Invalid {
        /// Field that failed validation.
        field: &'static str,
        /// Human-readable validation message.
        message: String,
    },
    /// Plugin did not declare `notifications: true` during handshake.
    #[error(
        "notifications_disabled: plugin '{plugin_id}' did not register notifications capability"
    )]
    CapabilityDisabled {
        /// Originating plugin identifier.
        plugin_id: String,
    },
    /// Duplicate `(pluginId, key)` arrived within the `60s` deduplication window.
    #[error("deduplicated: notification key '{key}' suppressed within 60s window")]
    Deduplicated {
        /// Suppressed dedupe key.
        key: String,
    },
    /// Per-scope bucket (`10` burst / `6s` refill) was exhausted.
    #[error("scope_rate_limited: notification scope '{scope}' exceeded burst 10 / 6s refill")]
    ScopeRateLimited {
        /// Rate-limited scope identifier.
        scope: String,
    },
    /// Per-plugin global bucket (`60` burst / `1s` refill) was exhausted.
    #[error("plugin_rate_limited: plugin '{plugin_id}' exceeded global burst 60 / 1s refill")]
    PluginRateLimited {
        /// Rate-limited plugin identifier.
        plugin_id: String,
    },
}

impl NotificationDropReason {
    /// Returns the stable `snake_case` diagnostic error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Invalid { .. } => "invalid_notification",
            Self::CapabilityDisabled { .. } => "notifications_disabled",
            Self::Deduplicated { .. } => "deduplicated",
            Self::ScopeRateLimited { .. } => "scope_rate_limited",
            Self::PluginRateLimited { .. } => "plugin_rate_limited",
        }
    }
}

#[derive(Debug, Clone)]
struct TokenBucket {
    capacity: u32,
    refill_interval: Duration,
    tokens: u32,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(capacity: u32, refill_interval: Duration, now: Instant) -> Self {
        Self {
            capacity,
            refill_interval,
            tokens: capacity,
            last_refill: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_refill);
        let interval_nanos = self.refill_interval.as_nanos();
        if interval_nanos == 0 {
            self.tokens = self.capacity;
            self.last_refill = now;
            return;
        }
        let gained = elapsed.as_nanos() / interval_nanos;
        if gained > 0 {
            let add = gained.min(u128::from(self.capacity)) as u32;
            self.tokens = self.tokens.saturating_add(add).min(self.capacity);
            let advance = gained.saturating_mul(interval_nanos);
            let advance_u64 = advance.min(u128::from(u64::MAX)) as u64;
            self.last_refill += Duration::from_nanos(advance_u64);
        }
    }

    fn has_token(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.tokens > 0
    }

    fn consume_one(&mut self) {
        self.tokens = self.tokens.saturating_sub(1);
    }
}

#[derive(Default)]
struct DispatcherState {
    dedupe: HashMap<(String, String), Instant>,
    scope_buckets: HashMap<(String, String), TokenBucket>,
    plugin_buckets: HashMap<String, TokenBucket>,
}

/// Maximum bucket entries retained before pruning idle/fully-refilled buckets.
const MAX_SCOPE_BUCKETS: usize = 512;
const MAX_PLUGIN_BUCKETS: usize = 256;

impl DispatcherState {
    fn prune_expired_dedupe(&mut self, now: Instant) {
        if self.dedupe.len() > 256 {
            self.dedupe.retain(|_, emitted_at| {
                now.saturating_duration_since(*emitted_at) < NOTIFICATION_DEDUPE_WINDOW
            });
        }
        if self.scope_buckets.len() > MAX_SCOPE_BUCKETS {
            self.scope_buckets.retain(|_, bucket| {
                bucket.refill(now);
                bucket.tokens < bucket.capacity
            });
        }
        if self.plugin_buckets.len() > MAX_PLUGIN_BUCKETS {
            self.plugin_buckets.retain(|_, bucket| {
                bucket.refill(now);
                bucket.tokens < bucket.capacity
            });
        }
    }
}

/// Thread-safe notification validator, deduplicator, dual-bucket rate limiter, and broadcaster.
pub struct PluginNotificationDispatcher {
    clock: Arc<dyn NotificationClock>,
    state: Mutex<DispatcherState>,
    tx: broadcast::Sender<PluginNotificationPayload>,
}

impl Default for PluginNotificationDispatcher {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock))
    }
}

impl PluginNotificationDispatcher {
    /// Creates a new dispatcher using the supplied monotonic clock.
    pub fn new(clock: Arc<dyn NotificationClock>) -> Self {
        let (tx, _) = broadcast::channel(NOTIFICATION_CHANNEL_CAPACITY);
        Self {
            clock,
            state: Mutex::new(DispatcherState::default()),
            tx,
        }
    }

    /// Subscribes to normalized accepted `plugin.notification` payloads.
    pub fn subscribe(&self) -> broadcast::Receiver<PluginNotificationPayload> {
        self.tx.subscribe()
    }

    /// Validates, deduplicates, rate-limits, normalizes, and broadcasts one plugin notification,
    /// deriving its per-scope bucket key from `input.open` (or a default per-plugin scope).
    pub fn dispatch(
        &self,
        plugin_id: &str,
        input: PluginNotificationInput,
    ) -> Result<PluginNotificationPayload, NotificationDropReason> {
        let scope = derive_scope(input.open.as_ref());
        self.dispatch_with_scope(plugin_id, &scope, input)
    }

    /// Validates, deduplicates, rate-limits, normalizes, and broadcasts one plugin notification
    /// under an explicit per-scope bucket key.
    pub fn dispatch_with_scope(
        &self,
        plugin_id: &str,
        scope: &str,
        input: PluginNotificationInput,
    ) -> Result<PluginNotificationPayload, NotificationDropReason> {
        let candidate = PluginNotificationPayload {
            plugin_id: plugin_id.to_owned(),
            title: input.title,
            body: input.body,
            key: input.key,
            level: Some(input.level.unwrap_or(PluginNotificationLevel::Info)),
            open: input.open,
            data: input.data,
            timestamp: Some(now_rfc3339()),
        };

        candidate
            .validate()
            .map_err(|err| NotificationDropReason::Invalid {
                field: err.field,
                message: err.message,
            })?;

        let now = self.clock.now();
        let scope_key = if scope.is_empty() {
            DEFAULT_NOTIFICATION_SCOPE
        } else {
            scope
        };

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prune_expired_dedupe(now);

            // 1. Check 60s same-(pluginId, key) deduplication before touching token buckets.
            if let Some(ref key) = candidate.key {
                let dkey = (plugin_id.to_owned(), key.clone());
                if let Some(&last_sent) = guard.dedupe.get(&dkey)
                    && now.saturating_duration_since(last_sent) < NOTIFICATION_DEDUPE_WINDOW
                {
                    return Err(NotificationDropReason::Deduplicated { key: key.clone() });
                }
            }

            // 2. Check BOTH token buckets before consuming from either one so a rejection
            //    in one bucket never drains the other.
            let scope_bucket_key = (plugin_id.to_owned(), scope_key.to_owned());
            let scope_ok = guard
                .scope_buckets
                .entry(scope_bucket_key.clone())
                .or_insert_with(|| {
                    TokenBucket::new(SCOPE_BUCKET_CAPACITY, SCOPE_BUCKET_REFILL_INTERVAL, now)
                })
                .has_token(now);
            if !scope_ok {
                return Err(NotificationDropReason::ScopeRateLimited {
                    scope: scope_key.to_owned(),
                });
            }

            let plugin_ok = guard
                .plugin_buckets
                .entry(plugin_id.to_owned())
                .or_insert_with(|| {
                    TokenBucket::new(PLUGIN_BUCKET_CAPACITY, PLUGIN_BUCKET_REFILL_INTERVAL, now)
                })
                .has_token(now);
            if !plugin_ok {
                return Err(NotificationDropReason::PluginRateLimited {
                    plugin_id: plugin_id.to_owned(),
                });
            }

            // 3. Commit consumption and record dedupe timestamp.
            if let Some(bucket) = guard.scope_buckets.get_mut(&scope_bucket_key) {
                bucket.consume_one();
            }
            if let Some(bucket) = guard.plugin_buckets.get_mut(plugin_id) {
                bucket.consume_one();
            }
            if let Some(ref key) = candidate.key {
                guard
                    .dedupe
                    .insert((plugin_id.to_owned(), key.clone()), now);
            }
        }

        let _ = self.tx.send(candidate.clone());
        Ok(candidate)
    }

    /// Drops dedupe and bucket entries for a removed plugin (optional housekeeping).
    pub fn clear_plugin(&self, plugin_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.dedupe.retain(|(pid, _), _| pid != plugin_id);
        guard.scope_buckets.retain(|(pid, _), _| pid != plugin_id);
        guard.plugin_buckets.remove(plugin_id);
    }
}

fn derive_scope(open: Option<&Value>) -> String {
    match open {
        None | Some(Value::Null) => DEFAULT_NOTIFICATION_SCOPE.to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => {
            serde_json::to_string(other).unwrap_or_else(|_| DEFAULT_NOTIFICATION_SCOPE.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeClock {
        now: Mutex<Instant>,
    }

    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Instant::now()),
            })
        }

        fn advance(&self, delta: Duration) {
            let mut guard = self.now.lock().unwrap();
            *guard += delta;
        }
    }

    impl NotificationClock for FakeClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }
    }

    fn make_input(title: &str, key: Option<&str>) -> PluginNotificationInput {
        PluginNotificationInput {
            title: title.to_owned(),
            body: None,
            key: key.map(ToOwned::to_owned),
            level: None,
            open: None,
            data: None,
        }
    }

    #[test]
    fn enforces_character_and_utf8_byte_limits() {
        let clock = FakeClock::new();
        let dispatcher = PluginNotificationDispatcher::new(clock);

        // Title > 160 chars rejected, exactly 160 accepted (including multibyte UTF-8).
        let ok_title = "中".repeat(160);
        assert!(
            dispatcher
                .dispatch("demo", make_input(&ok_title, None))
                .is_ok()
        );

        let bad_title = "中".repeat(161);
        let err = dispatcher
            .dispatch("demo", make_input(&bad_title, None))
            .unwrap_err();
        assert_eq!(err.code(), "invalid_notification");

        // Body > 500 chars rejected, exactly 500 accepted.
        let mut ok_body = make_input("ok", None);
        ok_body.body = Some("字".repeat(500));
        assert!(dispatcher.dispatch("demo", ok_body).is_ok());
        let mut bad_body = make_input("ok", None);
        bad_body.body = Some("字".repeat(501));
        assert_eq!(
            dispatcher.dispatch("demo", bad_body).unwrap_err().code(),
            "invalid_notification"
        );

        // Key > 128 chars rejected.
        let bad_key = "k".repeat(129);
        assert_eq!(
            dispatcher
                .dispatch("demo", make_input("ok", Some(&bad_key)))
                .unwrap_err()
                .code(),
            "invalid_notification"
        );

        // open / data > 1024 UTF-8 bytes rejected.
        let mut bad_open = make_input("ok", None);
        bad_open.open = Some(json!({ "p": "a".repeat(1024) }));
        assert_eq!(
            dispatcher.dispatch("demo", bad_open).unwrap_err().code(),
            "invalid_notification"
        );
        let mut bad_data = make_input("ok", None);
        bad_data.data = Some(json!({ "p": "b".repeat(1024) }));
        assert_eq!(
            dispatcher.dispatch("demo", bad_data).unwrap_err().code(),
            "invalid_notification"
        );
    }

    #[test]
    fn deduplicates_same_key_per_plugin_for_60_seconds() {
        let clock = FakeClock::new();
        let dispatcher = PluginNotificationDispatcher::new(clock.clone());

        assert!(
            dispatcher
                .dispatch("p1", make_input("hi", Some("same")))
                .is_ok()
        );
        // Different plugin with same key is independent.
        assert!(
            dispatcher
                .dispatch("p2", make_input("hi", Some("same")))
                .is_ok()
        );

        // Same plugin + same key suppressed at 0s and 59s.
        assert_eq!(
            dispatcher
                .dispatch("p1", make_input("hi again", Some("same")))
                .unwrap_err()
                .code(),
            "deduplicated"
        );
        clock.advance(Duration::from_secs(59));
        assert_eq!(
            dispatcher
                .dispatch("p1", make_input("still suppressed", Some("same")))
                .unwrap_err()
                .code(),
            "deduplicated"
        );

        // Allowed again once 60s elapses.
        clock.advance(Duration::from_secs(1));
        assert!(
            dispatcher
                .dispatch("p1", make_input("allowed", Some("same")))
                .is_ok()
        );
    }

    #[test]
    fn enforces_per_scope_bucket_burst_10_and_6s_refill() {
        let clock = FakeClock::new();
        let dispatcher = PluginNotificationDispatcher::new(clock.clone());

        for i in 0..10 {
            assert!(
                dispatcher
                    .dispatch_with_scope("p1", "ws-1", make_input(&format!("n-{i}"), None))
                    .is_ok()
            );
        }
        assert_eq!(
            dispatcher
                .dispatch_with_scope("p1", "ws-1", make_input("n-10", None))
                .unwrap_err()
                .code(),
            "scope_rate_limited"
        );

        // Different scope still has full burst.
        assert!(
            dispatcher
                .dispatch_with_scope("p1", "ws-2", make_input("other", None))
                .is_ok()
        );

        // 5s is not enough to refill 1 token.
        clock.advance(Duration::from_secs(5));
        assert_eq!(
            dispatcher
                .dispatch_with_scope("p1", "ws-1", make_input("too-soon", None))
                .unwrap_err()
                .code(),
            "scope_rate_limited"
        );

        // At 6s exactly 1 token is refilled.
        clock.advance(Duration::from_secs(1));
        assert!(
            dispatcher
                .dispatch_with_scope("p1", "ws-1", make_input("refilled", None))
                .is_ok()
        );
        assert_eq!(
            dispatcher
                .dispatch_with_scope("p1", "ws-1", make_input("empty-again", None))
                .unwrap_err()
                .code(),
            "scope_rate_limited"
        );
    }

    #[test]
    fn enforces_per_plugin_global_bucket_burst_60_and_1s_refill() {
        let clock = FakeClock::new();
        let dispatcher = PluginNotificationDispatcher::new(clock.clone());

        for scope_idx in 0..6 {
            let scope = format!("scope-{scope_idx}");
            for n in 0..10 {
                assert!(
                    dispatcher
                        .dispatch_with_scope(
                            "p1",
                            &scope,
                            make_input(&format!("{scope}-{n}"), None)
                        )
                        .is_ok()
                );
            }
        }
        // 61st notification on a brand-new scope hits the per-plugin global cap.
        assert_eq!(
            dispatcher
                .dispatch_with_scope("p1", "scope-overflow", make_input("over", None))
                .unwrap_err()
                .code(),
            "plugin_rate_limited"
        );

        // Other plugin unaffected.
        assert!(
            dispatcher
                .dispatch_with_scope("p2", "scope-overflow", make_input("ok", None))
                .is_ok()
        );

        // After 1s exactly 1 global token is refilled.
        clock.advance(Duration::from_secs(1));
        assert!(
            dispatcher
                .dispatch_with_scope("p1", "scope-overflow", make_input("one-more", None))
                .is_ok()
        );
        assert_eq!(
            dispatcher
                .dispatch_with_scope("p1", "scope-overflow", make_input("blocked-again", None))
                .unwrap_err()
                .code(),
            "plugin_rate_limited"
        );
    }

    #[test]
    fn normalizes_level_and_timestamp_and_broadcasts() {
        let clock = FakeClock::new();
        let dispatcher = PluginNotificationDispatcher::new(clock);
        let mut rx = dispatcher.subscribe();

        let emitted = dispatcher
            .dispatch("hello", make_input("Hello", Some("k1")))
            .unwrap();
        assert_eq!(emitted.plugin_id, "hello");
        assert_eq!(emitted.level, Some(PluginNotificationLevel::Info));
        assert!(emitted.timestamp.is_some());

        let received = rx.try_recv().unwrap();
        assert_eq!(received, emitted);
    }
}

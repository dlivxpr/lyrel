//! Global shared `PasswordAttemptLimiter` and blocking `argon2id` / `bcrypt` password verification.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use thiserror::Error;
use tokio::sync::oneshot;

/// Default maximum concurrent password verification operations.
pub const DEFAULT_MAX_CONCURRENT: usize = 2;

/// Default maximum queued password verification waiters before returning `1013` / `Throttled`.
pub const DEFAULT_MAX_QUEUED: usize = 16;

/// Default consecutive failed attempts allowed before exponential backoff engages.
pub const DEFAULT_FREE_FAILURES: usize = 3;

/// Default initial backoff delay in milliseconds after exceeding [`DEFAULT_FREE_FAILURES`].
pub const DEFAULT_BASE_BACKOFF_MS: u64 = 500;

/// Default maximum backoff delay ceiling in milliseconds.
pub const DEFAULT_MAX_BACKOFF_MS: u64 = 5_000;

/// Default inactivity window in milliseconds after which failure counters reset.
pub const DEFAULT_RESET_WINDOW_MS: u64 = 60_000;

/// Configuration for [`PasswordAttemptLimiter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordAttemptLimiterConfig {
    /// Maximum concurrent password hash verifications (`>= 1`).
    pub max_concurrent: usize,
    /// Maximum queued waiters beyond `max_concurrent` (`>= 0`).
    pub max_queued: usize,
    /// Number of consecutive failures allowed with zero pacing delay.
    pub free_failures: usize,
    /// Initial exponential backoff delay in milliseconds.
    pub base_backoff_ms: u64,
    /// Ceiling backoff delay in milliseconds.
    pub max_backoff_ms: u64,
    /// Inactivity reset window in milliseconds.
    pub reset_window_ms: u64,
}

impl Default for PasswordAttemptLimiterConfig {
    fn default() -> Self {
        Self {
            max_concurrent: DEFAULT_MAX_CONCURRENT,
            max_queued: DEFAULT_MAX_QUEUED,
            free_failures: DEFAULT_FREE_FAILURES,
            base_backoff_ms: DEFAULT_BASE_BACKOFF_MS,
            max_backoff_ms: DEFAULT_MAX_BACKOFF_MS,
            reset_window_ms: DEFAULT_RESET_WINDOW_MS,
        }
    }
}

/// Outcome of a rate-limited password verification attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordVerifyOutcome {
    /// Candidate password matched.
    Ok,
    /// Candidate password did not match.
    Invalid,
    /// Limiter queue was full; caller must close with WS `1013` before invoking other auth hooks.
    Throttled,
}

/// Clock callback returning current monotonic/wall milliseconds.
pub type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Sleep callback returning a future that resolves after the requested duration.
pub type SleepFn = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

struct LimiterState {
    in_flight: usize,
    queue: VecDeque<oneshot::Sender<()>>,
    consecutive_failures: usize,
    last_failure_at: u64,
    next_slot_at: u64,
}

/// Global concurrency/queue/backoff limiter shared across all password-auth entry points.
pub struct PasswordAttemptLimiter {
    config: PasswordAttemptLimiterConfig,
    now: ClockFn,
    sleep: SleepFn,
    state: Mutex<LimiterState>,
}

impl PasswordAttemptLimiter {
    /// Creates a limiter using wall-clock time and `tokio::time::sleep`.
    pub fn new(config: PasswordAttemptLimiterConfig) -> Self {
        Self::with_hooks(
            config,
            Arc::new(default_now_ms),
            Arc::new(|d| Box::pin(tokio::time::sleep(d))),
        )
    }

    /// Creates a limiter with injectable clock and sleep hooks for deterministic testing.
    pub fn with_hooks(
        mut config: PasswordAttemptLimiterConfig,
        now: ClockFn,
        sleep: SleepFn,
    ) -> Self {
        config.max_concurrent = config.max_concurrent.max(1);
        config.max_backoff_ms = config.max_backoff_ms.max(config.base_backoff_ms);
        Self {
            config,
            now,
            sleep,
            state: Mutex::new(LimiterState {
                in_flight: 0,
                queue: VecDeque::new(),
                consecutive_failures: 0,
                last_failure_at: 0,
                next_slot_at: 0,
            }),
        }
    }

    /// Returns `true` when all concurrent slots are occupied and the wait queue is at capacity.
    ///
    /// Callers can check this before invoking sign-in plugin hooks to fast-fail with WS `1013`.
    pub fn is_queue_full(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight >= self.config.max_concurrent && guard.queue.len() >= self.config.max_queued
    }

    /// Clears consecutive failure tracking and armed pacing delay.
    pub fn reset(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::reset_state(&mut guard);
    }

    /// Runs `verify` under concurrency, queue, and exponential-backoff bounds.
    pub async fn run<F, Fut>(&self, verify: F) -> PasswordVerifyOutcome
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = bool>,
    {
        let waiter = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.in_flight >= self.config.max_concurrent {
                if guard.queue.len() >= self.config.max_queued {
                    return PasswordVerifyOutcome::Throttled;
                }
                let (tx, rx) = oneshot::channel();
                guard.queue.push_back(tx);
                Some(rx)
            } else {
                guard.in_flight += 1;
                None
            }
        };

        if let Some(rx) = waiter
            && rx.await.is_err()
        {
            return PasswordVerifyOutcome::Throttled;
        }

        let _slot_guard = SlotGuard { limiter: self };

        let wait_ms = self.reserve_pacing_delay_ms();
        if wait_ms > 0 {
            (self.sleep)(Duration::from_millis(wait_ms)).await;
        }

        let matched = verify().await;
        if matched {
            self.reset();
            PasswordVerifyOutcome::Ok
        } else {
            self.record_failure();
            PasswordVerifyOutcome::Invalid
        }
    }

    fn reserve_pacing_delay_ms(&self) -> u64 {
        let current = (self.now)();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.consecutive_failures > 0
            && current.saturating_sub(guard.last_failure_at) >= self.config.reset_window_ms
        {
            Self::reset_state(&mut guard);
            return 0;
        }
        if guard.next_slot_at <= current {
            return 0;
        }
        let wait_ms = guard.next_slot_at - current;
        // Space concurrent attempts while backoff is active so burst requests cannot double throughput.
        let spacing = self.compute_backoff_ms(guard.consecutive_failures);
        if spacing > 0 {
            guard.next_slot_at = guard.next_slot_at.saturating_add(spacing);
        }
        wait_ms
    }

    fn record_failure(&self) {
        let current = (self.now)();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.consecutive_failures > 0
            && current.saturating_sub(guard.last_failure_at) >= self.config.reset_window_ms
        {
            guard.consecutive_failures = 0;
        }
        guard.consecutive_failures += 1;
        guard.last_failure_at = current;
        let backoff_ms = self.compute_backoff_ms(guard.consecutive_failures);
        if backoff_ms > 0 {
            guard.next_slot_at = guard.next_slot_at.max(current.saturating_add(backoff_ms));
        }
    }

    fn compute_backoff_ms(&self, failures: usize) -> u64 {
        if failures <= self.config.free_failures || self.config.base_backoff_ms == 0 {
            return 0;
        }
        let exponent = (failures - self.config.free_failures - 1).min(31) as u32;
        let scaled = self
            .config
            .base_backoff_ms
            .saturating_mul(1u64.checked_shl(exponent).unwrap_or(u64::MAX));
        scaled.min(self.config.max_backoff_ms)
    }

    fn release_slot(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(next) = guard.queue.pop_front() {
            if next.send(()).is_ok() {
                return;
            }
        }
        guard.in_flight = guard.in_flight.saturating_sub(1);
    }

    fn reset_state(state: &mut LimiterState) {
        state.consecutive_failures = 0;
        state.last_failure_at = 0;
        state.next_slot_at = 0;
    }
}

struct SlotGuard<'a> {
    limiter: &'a PasswordAttemptLimiter,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.limiter.release_slot();
    }
}

/// Errors produced when hashing a new host password.
#[derive(Debug, Error)]
pub enum PasswordHashError {
    /// CSPRNG salt generation failed.
    #[error("failed to generate password salt: {0}")]
    Entropy(String),
    /// Argon2id hashing failed.
    #[error("failed to hash password: {0}")]
    Hash(String),
}

/// Hashes a new host password using `argon2id` PHC format with a CSPRNG random salt.
pub fn hash_password(plain: &str) -> Result<String, PasswordHashError> {
    let mut salt_bytes = [0u8; 16];
    getrandom::fill(&mut salt_bytes).map_err(|e| PasswordHashError::Entropy(e.to_string()))?;
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| PasswordHashError::Entropy(e.to_string()))?;
    let hash = Argon2::default()
        .hash_password(plain.as_bytes(), &salt)
        .map_err(|e| PasswordHashError::Hash(e.to_string()))?;
    Ok(hash.to_string())
}

/// Offloads [`hash_password`] onto Tokio's blocking thread pool.
pub async fn hash_password_blocking(plain: String) -> Result<String, PasswordHashError> {
    tokio::task::spawn_blocking(move || hash_password(&plain))
        .await
        .map_err(|e| PasswordHashError::Hash(format!("blocking hash task failed: {e}")))?
}

/// Verifies a plaintext password against either an `argon2id` PHC hash or a legacy `bcrypt` hash.
pub fn verify_password(plain: &str, stored_hash: &str) -> bool {
    if stored_hash.starts_with("$argon2") {
        let Ok(parsed) = PasswordHash::new(stored_hash) else {
            return false;
        };
        Argon2::default()
            .verify_password(plain.as_bytes(), &parsed)
            .is_ok()
    } else if stored_hash.starts_with("$2a$")
        || stored_hash.starts_with("$2b$")
        || stored_hash.starts_with("$2y$")
    {
        bcrypt::verify(plain, stored_hash).unwrap_or(false)
    } else {
        false
    }
}

/// Offloads [`verify_password`] onto Tokio's blocking thread pool.
pub async fn verify_password_blocking(
    plain: String,
    stored_hash: String,
) -> Result<bool, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || verify_password(&plain, &stored_hash)).await
}

fn default_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

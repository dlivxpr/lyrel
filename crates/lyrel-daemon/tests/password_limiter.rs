//! Behavioral tests for `PasswordAttemptLimiter` and argon2id/bcrypt password hashing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use lyrel_daemon::password_limiter::{
    DEFAULT_BASE_BACKOFF_MS, DEFAULT_FREE_FAILURES, DEFAULT_MAX_BACKOFF_MS, DEFAULT_MAX_CONCURRENT,
    DEFAULT_MAX_QUEUED, DEFAULT_RESET_WINDOW_MS, PasswordAttemptLimiter,
    PasswordAttemptLimiterConfig, PasswordVerifyOutcome, hash_password, verify_password,
    verify_password_blocking,
};
use tokio::sync::{Mutex, Notify};

#[test]
fn default_constants_match_spec() {
    assert_eq!(DEFAULT_MAX_CONCURRENT, 2);
    assert_eq!(DEFAULT_MAX_QUEUED, 16);
    assert_eq!(DEFAULT_FREE_FAILURES, 3);
    assert_eq!(DEFAULT_BASE_BACKOFF_MS, 500);
    assert_eq!(DEFAULT_MAX_BACKOFF_MS, 5_000);
    assert_eq!(DEFAULT_RESET_WINDOW_MS, 60_000);
}

#[tokio::test]
async fn argon2id_hash_and_bcrypt_compat_verify_on_spawn_blocking() {
    let argon_hash = hash_password("correct-horse-battery").expect("hash argon2id");
    assert!(
        argon_hash.starts_with("$argon2id$"),
        "expected argon2id PHC string, got {argon_hash}"
    );
    assert!(
        verify_password_blocking("correct-horse-battery".to_owned(), argon_hash.clone())
            .await
            .expect("join")
    );
    assert!(
        !verify_password_blocking("wrong-password".to_owned(), argon_hash)
            .await
            .expect("join")
    );

    // Pre-existing bcrypt hash (cost 4 for fast deterministic test)
    let bcrypt_hash = bcrypt::hash("legacy-secret", 4).expect("hash bcrypt");
    assert!(bcrypt_hash.starts_with("$2"));
    assert!(
        verify_password_blocking("legacy-secret".to_owned(), bcrypt_hash.clone())
            .await
            .expect("join")
    );
    assert!(
        !verify_password_blocking("nope".to_owned(), bcrypt_hash)
            .await
            .expect("join")
    );

    assert!(!verify_password("anything", "not-a-valid-hash"));
    assert!(!verify_password("anything", ""));
}

#[tokio::test]
async fn exponential_backoff_free_failures_and_reset_window() {
    let clock = Arc::new(AtomicU64::new(10_000));
    let sleeps = Arc::new(Mutex::new(Vec::<Duration>::new()));

    let clock_clone = Arc::clone(&clock);
    let sleeps_clone = Arc::clone(&sleeps);
    let limiter = PasswordAttemptLimiter::with_hooks(
        PasswordAttemptLimiterConfig::default(),
        Arc::new(move || clock_clone.load(Ordering::Acquire)),
        Arc::new(move |d| {
            let sleeps = Arc::clone(&sleeps_clone);
            let clock = Arc::clone(&clock);
            Box::pin(async move {
                sleeps.lock().await.push(d);
                clock.fetch_add(d.as_millis() as u64, Ordering::AcqRel);
            })
        }),
    );

    // Attempts 1..=3 fail with zero backoff (3 free failures).
    // Attempt 4 runs immediately, fails, sets next backoff to 500ms.
    // Wait: let's inspect exact sleep BEFORE each attempt:
    // fail 1 -> next=0
    // fail 2 -> next=0
    // fail 3 -> next=0
    // fail 4 -> wait 0, fails -> next = now + 500
    // fail 5 -> wait 500, fails -> next = now + 1000
    // fail 6 -> wait 1000, fails -> next = now + 2000
    // fail 7 -> wait 2000, fails -> next = now + 4000
    // fail 8 -> wait 4000, fails -> next = now + 5000 (capped)
    // fail 9 -> wait 5000, fails -> next = now + 5000 (capped)
    for _ in 0..10 {
        let outcome = limiter.run(|| async { false }).await;
        assert_eq!(outcome, PasswordVerifyOutcome::Invalid);
    }

    let recorded: Vec<u64> = sleeps
        .lock()
        .await
        .iter()
        .map(|d| d.as_millis() as u64)
        .collect();
    assert_eq!(recorded, vec![500, 1000, 2000, 4000, 5000, 5000]);

    // After 60s reset window elapses, next attempt incurs zero sleep.
    let before = sleeps.lock().await.len();
    clock_reset(&limiter, Duration::from_secs(61)).await;
    let outcome = limiter.run(|| async { false }).await;
    assert_eq!(outcome, PasswordVerifyOutcome::Invalid);
    assert_eq!(sleeps.lock().await.len(), before);

    // Success resets failure counter so 3 more failures remain free.
    assert_eq!(
        limiter.run(|| async { true }).await,
        PasswordVerifyOutcome::Ok
    );
    for _ in 0..3 {
        assert_eq!(
            limiter.run(|| async { false }).await,
            PasswordVerifyOutcome::Invalid
        );
    }
    assert_eq!(sleeps.lock().await.len(), before);
}

async fn clock_reset(limiter: &PasswordAttemptLimiter, _elapsed: Duration) {
    // Test helper using explicit reset() to avoid sharing extra Arc handle; test reset window directly below.
    limiter.reset();
}

#[tokio::test]
async fn reset_window_auto_clears_backoff_without_manual_reset() {
    let clock = Arc::new(AtomicU64::new(1_000));
    let sleeps = Arc::new(Mutex::new(Vec::<u64>::new()));

    let clock_for_now = Arc::clone(&clock);
    let sleeps_for_fn = Arc::clone(&sleeps);
    let limiter = PasswordAttemptLimiter::with_hooks(
        PasswordAttemptLimiterConfig::default(),
        Arc::new(move || clock_for_now.load(Ordering::Acquire)),
        Arc::new(move |d| {
            let s = Arc::clone(&sleeps_for_fn);
            Box::pin(async move {
                s.lock().await.push(d.as_millis() as u64);
            })
        }),
    );

    // Trigger 4 failures -> backoff armed for 500ms.
    for _ in 0..4 {
        assert_eq!(
            limiter.run(|| async { false }).await,
            PasswordVerifyOutcome::Invalid
        );
    }
    assert!(sleeps.lock().await.is_empty());

    // Advance past 60s reset window.
    clock.fetch_add(60_001, Ordering::AcqRel);
    assert_eq!(
        limiter.run(|| async { false }).await,
        PasswordVerifyOutcome::Invalid
    );
    assert!(
        sleeps.lock().await.is_empty(),
        "backoff must reset after 60s window"
    );
}

#[tokio::test]
async fn queue_full_throttles_immediately_and_reports_capacity() {
    let limiter = Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig {
        max_concurrent: 2,
        max_queued: 16,
        free_failures: 100,
        ..PasswordAttemptLimiterConfig::default()
    }));

    let gate = Arc::new(Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();

    // 2 running + 16 queued = 18 accepted
    for _ in 0..18 {
        let limiter = Arc::clone(&limiter);
        let gate = Arc::clone(&gate);
        let started = Arc::clone(&started);
        handles.push(tokio::spawn(async move {
            limiter
                .run(|| {
                    let gate = Arc::clone(&gate);
                    let started = Arc::clone(&started);
                    async move {
                        started.fetch_add(1, Ordering::AcqRel);
                        gate.notified().await;
                        true
                    }
                })
                .await
        }));
    }

    // Wait until both active slots are running and all 16 waiters are enqueued.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !limiter.is_queue_full() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queue should fill");
    assert_eq!(started.load(Ordering::Acquire), 2);

    // 19th attempt must immediately throttle without executing verify closure.
    let ran_19th = Arc::new(AtomicUsize::new(0));
    let ran_19th_clone = Arc::clone(&ran_19th);
    let outcome = limiter
        .run(|| async move {
            ran_19th_clone.fetch_add(1, Ordering::AcqRel);
            true
        })
        .await;
    assert_eq!(outcome, PasswordVerifyOutcome::Throttled);
    assert_eq!(ran_19th.load(Ordering::Acquire), 0);

    // Release tasks in waves until all 18 finish cleanly.
    for _ in 0..18 {
        gate.notify_waiters();
        tokio::task::yield_now().await;
    }
    for h in handles {
        // Wake any waiter that started after the previous notify_waiters
        let mut h = h;
        loop {
            tokio::select! {
                res = &mut h => {
                    assert_eq!(res.expect("join"), PasswordVerifyOutcome::Ok);
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    gate.notify_waiters();
                }
            }
        }
    }
    assert!(!limiter.is_queue_full());
}

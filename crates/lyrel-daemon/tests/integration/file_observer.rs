//! Behavioral tests for `FsBudget` and `FileObserverService`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use lyrel_daemon::file_observer::{
    BACKOFF_LADDER, DEFAULT_MAX_INVENTORY_ENTRIES, FileChangeKind, FileObservationPrecision,
    FileObserverConfig, FileObserverError, FileObserverEvent, FileObserverService, IgnoreRules,
    SAFETY_AUDIT_DEBOUNCE, SAFETY_AUDIT_MAX_WAIT, SAFETY_AUDIT_MIN_INTERVAL, SafetyAuditScheduler,
    SubscribeOptions, backoff_delay, repair_renamed_directory_scope, scan_directory_tree,
};
use lyrel_daemon::fs_budget::{DEFAULT_STAT_CONCURRENCY, FsBudget, FsBudgetError, FsPool};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn fs_budget_separates_scan_and_live_pools_and_rejects_nested_acquisition() {
    let budget = Arc::new(FsBudget::new(1, 1, DEFAULT_STAT_CONCURRENCY));

    // Exhaust the scan pool on task 1.
    let scan_permit = budget.acquire(FsPool::Scan).await.unwrap();

    // Nested acquisition on the SAME task MUST fail immediately instead of deadlocking.
    let nested_err = budget.acquire(FsPool::Live).await.unwrap_err();
    assert_eq!(nested_err, FsBudgetError::NestedAcquisition);
    let nested_same_err = budget.acquire(FsPool::Scan).await.unwrap_err();
    assert_eq!(nested_same_err, FsBudgetError::NestedAcquisition);

    // Exhausted scan pool must NOT starve a live-pool acquisition on another task.
    let budget_live = Arc::clone(&budget);
    tokio::time::timeout(
        Duration::from_millis(200),
        tokio::spawn(async move {
            let permit = budget_live.acquire(FsPool::Live).await.unwrap();
            assert_eq!(permit.pool(), FsPool::Live);
        }),
    )
    .await
    .expect("live pool must not be blocked by exhausted scan pool")
    .expect("live task panicked");

    // A second scan-pool acquisition on another task blocks until `scan_permit` is dropped.
    let budget_scan2 = Arc::clone(&budget);
    let blocked = tokio::time::timeout(
        Duration::from_millis(50),
        tokio::spawn(async move {
            let _p = budget_scan2.acquire(FsPool::Scan).await.unwrap();
        }),
    )
    .await;
    assert!(blocked.is_err(), "second scan permit should wait");

    drop(scan_permit);

    // Once released, scan pool is immediately available again.
    let scan_permit2 =
        tokio::time::timeout(Duration::from_millis(200), budget.acquire(FsPool::Scan))
            .await
            .expect("scan permit should succeed after drop")
            .expect("scan permit acquire failed");
    assert_eq!(scan_permit2.pool(), FsPool::Scan);
}

#[tokio::test]
async fn fs_budget_stat_semaphore_caps_concurrency() {
    let budget = Arc::new(FsBudget::new(4, 4, 3));
    assert_eq!(DEFAULT_STAT_CONCURRENCY, 32);
    assert_eq!(DEFAULT_MAX_INVENTORY_ENTRIES, 250_000);

    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..16 {
        let b = Arc::clone(&budget);
        let in_flight = Arc::clone(&in_flight);
        let peak = Arc::clone(&peak);
        handles.push(tokio::spawn(async move {
            let _p = b.acquire_stat().await.unwrap();
            let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(cur, Ordering::SeqCst);
            tokio::task::yield_now().await;
            in_flight.fetch_sub(1, Ordering::SeqCst);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert!(peak.load(Ordering::SeqCst) <= 3);
}

#[test]
fn backoff_ladder_matches_30s_5m_1h_with_up_to_20_percent_jitter() {
    assert_eq!(
        BACKOFF_LADDER,
        [
            Duration::from_secs(30),
            Duration::from_secs(300),
            Duration::from_secs(3600),
        ]
    );

    assert_eq!(backoff_delay(0, 0.0), Duration::from_secs(30));
    assert_eq!(backoff_delay(0, 1.0), Duration::from_secs(36));

    assert_eq!(backoff_delay(1, 0.0), Duration::from_secs(300));
    assert_eq!(backoff_delay(1, 1.0), Duration::from_secs(360));

    assert_eq!(backoff_delay(2, 0.0), Duration::from_secs(3600));
    assert_eq!(backoff_delay(2, 1.0), Duration::from_secs(4320));

    // Higher attempts clamp at 1h (+20% max jitter).
    assert_eq!(backoff_delay(10, 0.0), Duration::from_secs(3600));
    assert_eq!(backoff_delay(10, 1.0), Duration::from_secs(4320));
}

#[tokio::test]
async fn subscribe_retries_with_backoff_and_cancels_cleanly() {
    let missing_dir = TempDir::new().unwrap();
    let missing_root = missing_dir.path().join("does-not-exist");

    let service = FileObserverService::new(FileObserverConfig {
        backoff_ladder: vec![
            Duration::from_secs(5),
            Duration::from_secs(10),
            Duration::from_secs(20),
        ],
        ..Default::default()
    });

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_trigger.cancel();
    });

    let mut opts = SubscribeOptions::new(missing_root);
    opts.cancel = cancel;

    let started = Instant::now();
    let err = service
        .subscribe(opts, Arc::new(|_| {}))
        .await
        .expect_err("expected cancellation error");
    assert_eq!(err, FileObserverError::Cancelled);
    assert_eq!(err.code(), "cancelled");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation must interrupt backoff sleep promptly"
    );
    assert_eq!(service.active_subscription_count().await, 0);
}

#[tokio::test]
async fn initial_scan_emits_zero_events_and_unsubscribe_is_awaited_barrier() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("preexisting.txt"), "initial").unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src").join("main.rs"), "fn main() {}").unwrap();

    let service = FileObserverService::new(FileObserverConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let sub_id = service
        .subscribe(
            SubscribeOptions::new(dir.path().to_path_buf()),
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    // Initial scan must emit ZERO events.
    let initial = tokio::time::timeout(Duration::from_millis(120), rx.recv()).await;
    assert!(
        initial.is_err(),
        "initial scan must emit zero events, got {initial:?}"
    );

    // Live change produces an event.
    fs::write(dir.path().join("live.txt"), "hello").unwrap();
    let ev = wait_for_change(&mut rx, "live.txt").await;
    assert_eq!(ev.0, FileChangeKind::Create);

    // Awaited barrier unsubscribe: no events after unsubscribe().await returns.
    assert!(service.unsubscribe(&sub_id).await);
    assert!(!service.unsubscribe(&sub_id).await);

    // Drain any event that was already queued before unsubscribe completed.
    while rx.try_recv().is_ok() {}

    fs::write(dir.path().join("after_unsub.txt"), "ignored").unwrap();
    let post = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await;
    assert!(
        matches!(post, Err(_) | Ok(None)),
        "no events may be emitted after unsubscribe barrier, got {post:?}"
    );
}

#[tokio::test]
async fn update_ignore_is_awaited_barrier_for_new_rules() {
    let dir = TempDir::new().unwrap();
    let service = FileObserverService::new(FileObserverConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let mut opts = SubscribeOptions::new(dir.path().to_path_buf());
    opts.ignore = IgnoreRules::empty();

    let sub_id = service
        .subscribe(
            opts,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    // Before updating ignore, `.log` files emit events.
    fs::write(dir.path().join("before.log"), "1").unwrap();
    let _ = wait_for_change(&mut rx, "before.log").await;

    // Update ignore rules (awaited barrier) to exclude `*.log` and `secret/`.
    service
        .update_ignore(
            &sub_id,
            IgnoreRules {
                ignored_dir_names: vec!["secret".to_owned()],
                ignored_patterns: vec!["*.log".to_owned()],
            },
        )
        .await
        .unwrap();

    while rx.try_recv().is_ok() {}

    // Write ignored files AND an allowed sentinel file.
    fs::write(dir.path().join("after.log"), "2").unwrap();
    fs::create_dir_all(dir.path().join("secret")).unwrap();
    fs::write(dir.path().join("secret").join("token.txt"), "x").unwrap();
    fs::write(dir.path().join("allowed.rs"), "pub fn ok() {}").unwrap();

    // Wait until the allowed sentinel arrives; verify zero ignored events slipped through.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_allowed = false;
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            Ok(Some(FileObserverEvent::Change { path, .. })) => {
                assert!(
                    !path.ends_with(".log"),
                    "ignored .log event emitted after update_ignore barrier: {path}"
                );
                assert!(
                    !path.starts_with("secret"),
                    "ignored secret/ event emitted after update_ignore barrier: {path}"
                );
                if path == "allowed.rs" {
                    saw_allowed = true;
                    break;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    assert!(saw_allowed, "expected allowed.rs event after update_ignore");
    service.shutdown().await;
}

#[tokio::test]
async fn inventory_limit_errors_and_supports_downgrade_to_changes_precision() {
    let dir = TempDir::new().unwrap();
    for i in 0..8 {
        fs::write(dir.path().join(format!("file_{i}.txt")), "data").unwrap();
    }

    let service = FileObserverService::new(FileObserverConfig {
        max_inventory_entries: 5,
        ..Default::default()
    });

    // Full precision exceeds cap -> returns FileObservationLimitError immediately.
    let err = service
        .subscribe(
            SubscribeOptions::new(dir.path().to_path_buf()),
            Arc::new(|_| {}),
        )
        .await
        .expect_err("expected FileObservationLimitError");

    match err {
        FileObserverError::ObservationLimit(limit_err) => {
            assert_eq!(limit_err.limit, 5);
            assert_eq!(limit_err.observed, 6);
        }
        other => panic!("expected ObservationLimit, got {other:?}"),
    }

    // Consumer downgrades to `precision: "changes"`, which skips inventory and succeeds.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut opts = SubscribeOptions::new(dir.path().to_path_buf());
    opts.precision = FileObservationPrecision::Changes;
    let sub_id = service
        .subscribe(
            opts,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    fs::write(dir.path().join("degraded_live.txt"), "ok").unwrap();
    let _ = wait_for_change(&mut rx, "degraded_live.txt").await;
    service.unsubscribe(&sub_id).await;
}

#[test]
fn safety_audit_scheduler_enforces_debounce_min_interval_and_starvation_ceiling() {
    assert_eq!(SAFETY_AUDIT_DEBOUNCE, Duration::from_secs(30));
    assert_eq!(SAFETY_AUDIT_MIN_INTERVAL, Duration::from_secs(30));
    assert_eq!(SAFETY_AUDIT_MAX_WAIT, Duration::from_secs(300));

    let base = Instant::now();
    let mut sched = SafetyAuditScheduler::new(
        Duration::from_secs(30),
        Duration::from_secs(30),
        Duration::from_secs(300),
    );

    // 1. Single burst fires at t=30s.
    sched.record_activity(base);
    assert_eq!(sched.next_deadline(), Some(base + Duration::from_secs(30)));
    assert!(!sched.poll_due(base + Duration::from_secs(29)));
    assert!(sched.poll_due(base + Duration::from_secs(30)));
    assert_eq!(sched.next_deadline(), None);

    // 2. Min interval enforced when next burst quiets down earlier than last_audit + min_interval.
    let mut fast_debounce = SafetyAuditScheduler::new(
        Duration::from_secs(5),
        Duration::from_secs(30),
        Duration::from_secs(300),
    );
    fast_debounce.record_activity(base);
    assert!(fast_debounce.poll_due(base + Duration::from_secs(5)));
    fast_debounce.record_activity(base + Duration::from_secs(6));
    assert_eq!(
        fast_debounce.next_deadline(),
        Some(base + Duration::from_secs(35))
    );

    // 3. Continuous activity cannot starve audit past 5min ceiling.
    let mut starving = SafetyAuditScheduler::new(
        Duration::from_secs(30),
        Duration::from_secs(30),
        Duration::from_secs(300),
    );
    for step in (0..=300).step_by(10) {
        starving.record_activity(base + Duration::from_secs(step));
        if step < 300 {
            assert!(!starving.poll_due(base + Duration::from_secs(step)));
        }
    }
    assert!(starving.poll_due(base + Duration::from_secs(300)));
}

#[tokio::test]
async fn safety_audit_emits_audit_event_after_activity_debounce() {
    let dir = TempDir::new().unwrap();
    let service = FileObserverService::new(FileObserverConfig {
        safety_audit_debounce: Duration::from_millis(80),
        safety_audit_min_interval: Duration::from_millis(80),
        safety_audit_max_wait: Duration::from_millis(500),
        ..Default::default()
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    let sub_id = service
        .subscribe(
            SubscribeOptions::new(dir.path().to_path_buf()),
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    fs::write(dir.path().join("trigger.txt"), "x").unwrap();

    let audit = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(FileObserverEvent::Audit {
                    entries_observed,
                    degraded,
                    ..
                }) => break (entries_observed, degraded),
                Some(_) => continue,
                None => panic!("channel closed before audit event"),
            }
        }
    })
    .await
    .expect("expected safety audit event after debounce");

    assert!(!audit.1);
    assert!(audit.0 >= 1);
    service.unsubscribe(&sub_id).await;
}

#[tokio::test]
async fn root_deletion_immediately_closes_watcher_and_emits_enoent_without_spinning() {
    let parent = TempDir::new().unwrap();
    let root = parent.path().join("observed_root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("hello.txt"), "world").unwrap();

    let service = FileObserverService::new(FileObserverConfig {
        root_check_interval: Duration::from_millis(50),
        ..Default::default()
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let saw_enoent = Arc::new(AtomicBool::new(false));
    let saw_enoent_cb = Arc::clone(&saw_enoent);
    let post_enoent_events = Arc::new(AtomicUsize::new(0));
    let post_enoent_cb = Arc::clone(&post_enoent_events);

    let sub_id = service
        .subscribe(
            SubscribeOptions::new(root.clone()),
            Arc::new(move |ev| {
                if saw_enoent_cb.load(Ordering::Acquire) {
                    post_enoent_cb.fetch_add(1, Ordering::Relaxed);
                }
                if matches!(
                    &ev,
                    FileObserverEvent::Error {
                        code,
                        fatal: true,
                        ..
                    } if code == "ENOENT"
                ) {
                    saw_enoent_cb.store(true, Ordering::Release);
                }
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    // Confirm live watcher works before deletion.
    fs::write(root.join("ping.txt"), "1").unwrap();
    let _ = wait_for_change(&mut rx, "ping.txt").await;

    // Externally delete the observed root directory.
    fs::remove_dir_all(&root).unwrap();

    let enoent_received = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(FileObserverEvent::Error { code, fatal, .. }) => {
                    if code == "ENOENT" && fatal {
                        break true;
                    }
                }
                Some(_) => continue,
                None => break false,
            }
        }
    })
    .await
    .expect("expected fatal ENOENT when observed root is deleted");
    assert!(enoent_received);

    // Ensure no spinning/flooding after ENOENT (channel closes when worker drops callback, or times out empty).
    let extra = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await;
    assert!(
        matches!(extra, Err(_) | Ok(None)),
        "watcher must close immediately on ENOENT without emitting extra events: {extra:?}"
    );
    assert_eq!(post_enoent_events.load(Ordering::Relaxed), 0);

    service.unsubscribe(&sub_id).await;
}

#[tokio::test]
async fn directory_scan_and_scoped_rename_repair_respect_ignores_and_budget() {
    use lyrel_daemon::file_guard::{relative_inside_root, resolve_best_effort};

    let dir = TempDir::new().unwrap();
    let root = resolve_best_effort(&fs::canonicalize(dir.path()).unwrap());
    fs::create_dir_all(root.join("pkg").join("nested")).unwrap();
    fs::create_dir_all(root.join("node_modules").join("dep")).unwrap();
    fs::create_dir_all(root.join("other")).unwrap();
    fs::write(root.join("pkg").join("nested").join("a.rs"), "").unwrap();
    fs::write(root.join("node_modules").join("dep").join("index.js"), "").unwrap();
    fs::write(root.join("other").join("keep.rs"), "").unwrap();

    // Strict 1-permit scan & live pools prove zero nested permit acquisition!
    let budget = FsBudget::new(1, 1, 2);
    let ignore = IgnoreRules::default_workspace();
    let scan = scan_directory_tree(&root, &root, &ignore, &budget, FsPool::Scan, true, None)
        .await
        .unwrap();

    let watched_rel: HashSet<String> = scan
        .watched_dirs
        .iter()
        .filter_map(|p| relative_inside_root(&root, p))
        .collect();
    assert!(watched_rel.contains(""));
    assert!(watched_rel.contains("pkg"));
    assert!(watched_rel.contains("pkg/nested"));
    assert!(watched_rel.contains("other"));
    assert!(!watched_rel.contains("node_modules"));
    assert!(!watched_rel.contains("node_modules/dep"));

    // Rename `pkg` -> `renamed_pkg` and run scoped repair.
    let old_pkg = root.join("pkg");
    let new_pkg = root.join("renamed_pkg");
    fs::rename(&old_pkg, &new_pkg).unwrap();

    let mut watched_dirs: HashSet<PathBuf> = scan.watched_dirs;
    let (unwatched, added) = repair_renamed_directory_scope(
        &root,
        Some(&old_pkg),
        Some(&new_pkg),
        &mut watched_dirs,
        &ignore,
        &budget,
    )
    .await
    .unwrap();

    assert_eq!(unwatched.len(), 2);
    assert_eq!(added.len(), 2);
    let added_rel: HashSet<String> = added
        .iter()
        .filter_map(|p| relative_inside_root(&root, p))
        .collect();
    assert!(added_rel.contains("renamed_pkg"));
    assert!(added_rel.contains("renamed_pkg/nested"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_inotify_directory_level_watches_and_scoped_rename_repair() {
    let dir = TempDir::new().unwrap();
    let service = FileObserverService::new(FileObserverConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let sub_id = service
        .subscribe(
            SubscribeOptions::new(dir.path().to_path_buf()),
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .await
        .unwrap();

    let old_dir = dir.path().join("dir_a");
    let new_dir = dir.path().join("dir_b");
    fs::create_dir(&old_dir).unwrap();
    fs::write(old_dir.join("inside.txt"), "1").unwrap();
    let _ = wait_for_change(&mut rx, "dir_a/inside.txt").await;

    fs::rename(&old_dir, &new_dir).unwrap();
    fs::write(new_dir.join("after_rename.txt"), "2").unwrap();
    let _ = wait_for_change(&mut rx, "dir_b/after_rename.txt").await;

    service.unsubscribe(&sub_id).await;
}

async fn wait_for_change(
    rx: &mut mpsc::UnboundedReceiver<FileObserverEvent>,
    expected_rel: &str,
) -> (FileChangeKind, String) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            Ok(Some(FileObserverEvent::Change { kind, path, .. })) if path == expected_rel => {
                return (kind, path);
            }
            Ok(Some(_)) => continue,
            Ok(None) => panic!("event channel closed while waiting for {expected_rel}"),
            Err(_) => continue,
        }
    }
    panic!("timed out waiting for change event on {expected_rel}");
}

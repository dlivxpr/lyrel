use std::time::{Duration, SystemTime};

use lyrel_daemon::ipc::{ControlRequest, ControlResponse, IpcListener, send_control_request};
use lyrel_daemon::pid_lock::{
    BOOT_INSTANT_TOLERANCE_MS, PID_LOCK_HEARTBEAT_INTERVAL_MS, PidLockError, PidLockInfo,
    acquire_pid_lock, current_boot_id, read_pid_lock, refresh_pid_lock, release_pid_lock,
    update_pid_lock, written_during_this_boot,
};

#[test]
fn pid_lock_records_required_fields_heartbeat_and_stale_takeover_with_boot_id_and_tolerance() {
    assert_eq!(PID_LOCK_HEARTBEAT_INTERVAL_MS, 30_000);
    assert_eq!(BOOT_INSTANT_TOLERANCE_MS, 5_000);

    // bootId mismatch always flags stale even if PID exists.
    assert!(!written_during_this_boot(
        "2026-12-26T16:00:00.000Z",
        Some("boot-old"),
        1_800_000_000_000,
        10_000,
        Some("boot-new"),
    ));
    assert!(written_during_this_boot(
        "2026-12-26T16:00:00.000Z",
        Some("boot-same"),
        1_800_000_000_000,
        10_000,
        Some("boot-same"),
    ));

    // Without bootId, apply 5,000ms boot-instant tolerance.
    let now_ms = 1_800_000_100_000i64;
    let uptime_ms = 50_000u64; // boot ~= now - 50_000
    let inside_tolerance = chrono::DateTime::from_timestamp_millis(now_ms - 54_000)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let outside_tolerance = chrono::DateTime::from_timestamp_millis(now_ms - 56_000)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert!(written_during_this_boot(
        &inside_tolerance,
        None,
        now_ms,
        uptime_ms,
        None
    ));
    assert!(!written_during_this_boot(
        &outside_tolerance,
        None,
        now_ms,
        uptime_ms,
        None
    ));

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();

    // Seed a stale lock pointing at the CURRENT PID but stamped before boot (PID reuse guard!).
    let stale_lock = PidLockInfo {
        pid: std::process::id(),
        started_at: "2020-01-01T00:00:00.000Z".to_owned(),
        hostname: "old-host".to_owned(),
        uid: 1000,
        listen: Some("127.0.0.1:6789".to_owned()),
        owner_endpoint: Some("old-endpoint".to_owned()),
        server_id: Some("srv_old".to_owned()),
        desktop_managed: Some(false),
        heartbeat: Some(true),
        boot_id: current_boot_id().map(|_| "stale-boot-id".to_owned()),
        version: None,
    };
    lyrel_daemon::atomic_fs::write_json_atomic(&home.join("lyrel.pid"), &stale_lock).unwrap();

    // Must safely take over the stale lock instead of refusing or killing ourselves.
    let acquired = acquire_pid_lock(home, None, true).unwrap();
    assert_eq!(acquired.pid, std::process::id());
    assert_eq!(acquired.heartbeat, Some(true));
    assert_eq!(acquired.desktop_managed, Some(true));
    assert_eq!(acquired.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));

    // Verify all required camelCase JSON fields exist on disk.
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("lyrel.pid")).unwrap()).unwrap();
    for key in [
        "pid",
        "startedAt",
        "hostname",
        "uid",
        "listen",
        "desktopManaged",
        "heartbeat",
    ] {
        assert!(
            raw.get(key).is_some(),
            "missing key {key} in lyrel.pid: {raw}"
        );
    }
    assert_eq!(raw["heartbeat"], serde_json::json!(true));

    // Update with listener + ownerEndpoint + serverId.
    update_pid_lock(
        home,
        std::process::id(),
        Some("127.0.0.1:6789"),
        Some("srv_new"),
        Some("ipc://owner"),
    )
    .unwrap();
    let updated = read_pid_lock(home).unwrap().unwrap();
    assert_eq!(updated.listen.as_deref(), Some("127.0.0.1:6789"));
    assert_eq!(updated.server_id.as_deref(), Some("srv_new"));
    assert_eq!(updated.owner_endpoint.as_deref(), Some("ipc://owner"));

    // Acquiring with a different live lock PID must fail with AlreadyRunning.
    let live_other = PidLockInfo {
        pid: std::process::id(),
        started_at: updated.started_at.clone(),
        hostname: updated.hostname.clone(),
        uid: updated.uid,
        listen: Some("127.0.0.1:6789".to_owned()),
        owner_endpoint: Some("ipc://owner".to_owned()),
        server_id: Some("srv_new".to_owned()),
        desktop_managed: Some(true),
        heartbeat: Some(true),
        boot_id: updated.boot_id.clone(),
        version: updated.version.clone(),
    };
    lyrel_daemon::atomic_fs::write_json_atomic(&home.join("lyrel.pid"), &live_other).unwrap();
    let err = acquire_pid_lock(home, Some(std::process::id().wrapping_add(1)), false).unwrap_err();
    assert!(matches!(err, PidLockError::AlreadyRunning { .. }));

    // Refresh heartbeat advances mtime.
    let before = SystemTime::now() - Duration::from_secs(60);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(home.join("lyrel.pid"))
        .unwrap();
    file.set_modified(before).unwrap();
    drop(file);
    refresh_pid_lock(home, std::process::id()).unwrap();
    let after = std::fs::metadata(home.join("lyrel.pid"))
        .unwrap()
        .modified()
        .unwrap();
    assert!(after > before + Duration::from_secs(30));

    // Wrong startedAt must not delete someone else's lock.
    release_pid_lock(home, std::process::id(), Some("wrong-started-at")).unwrap();
    assert!(home.join("lyrel.pid").exists());

    // Correct owner releases cleanly.
    release_pid_lock(home, std::process::id(), Some(&updated.started_at)).unwrap();
    assert!(!home.join("lyrel.pid").exists());
}

#[test]
fn local_private_ipc_round_trips_control_frames_and_enforces_owner_only_security() {
    let dir = tempfile::tempdir().unwrap();
    let listener = IpcListener::bind(dir.path(), "owner-test").unwrap();
    let endpoint = listener.endpoint().to_owned();

    #[cfg(windows)]
    {
        let sddl = listener.verify_owner_only_security().unwrap();
        let user_sid = lyrel_daemon::win_security::current_user_sid_string().unwrap();
        assert!(
            sddl.contains(&user_sid),
            "pipe DACL SDDL '{sddl}' must grant access to current user SID '{user_sid}'"
        );
        assert!(
            !sddl.contains("WD") && !sddl.contains("BU") && !sddl.contains("AU"),
            "pipe DACL SDDL '{sddl}' must not grant access to Everyone/Users/Authenticated Users"
        );
        assert!(
            sddl.starts_with("D:P("),
            "pipe DACL SDDL '{sddl}' must be protected (D:P)"
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock_mode = std::fs::metadata(&endpoint).unwrap().permissions().mode() & 0o777;
        assert_eq!(sock_mode, 0o600);
        let dir_mode = std::fs::metadata(std::path::Path::new(&endpoint).parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }

    let handle = std::thread::spawn(move || {
        let mut conn = listener.accept().unwrap();
        let req: ControlRequest = conn.read_json().unwrap();
        assert_eq!(
            req,
            ControlRequest::Stop {
                keep_terminals: true,
                reason: Some("upgrade".to_owned()),
            }
        );
        conn.write_json(&ControlResponse::Ok {
            status: "stopping".to_owned(),
            worker_pid: Some(1234),
            listen: Some("127.0.0.1:6789".to_owned()),
            server_id: Some("srv_test".to_owned()),
            desktop_managed: false,
            keep_terminals: Some(true),
            reload_count: 0,
        })
        .unwrap();
    });

    let resp = send_control_request(
        &endpoint,
        &ControlRequest::Stop {
            keep_terminals: true,
            reason: Some("upgrade".to_owned()),
        },
        Duration::from_secs(5),
    )
    .unwrap();
    handle.join().unwrap();

    match resp {
        ControlResponse::Ok {
            status,
            keep_terminals,
            ..
        } => {
            assert_eq!(status, "stopping");
            assert_eq!(keep_terminals, Some(true));
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

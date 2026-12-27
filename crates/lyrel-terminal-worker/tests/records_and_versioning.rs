use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Duration;

use lyrel_terminal_worker::atomic_fs::{
    ATOMIC_RETRY_BUDGET, ATOMIC_RETRY_STEP, FsOps, PlatformKind, read_file_with_retry_with_ops,
    write_file_atomic_with_ops,
};
use lyrel_terminal_worker::records::{
    ExitReason, OrphanState, ProcessInspection, ProcessInspector, RecordIdentityStatus,
    WorkerRecord, WorkerRuntimeInfo, active_record_path, closing_from_active, closing_record_path,
    evaluate_orphan_exit, has_cmdline_record_id, read_active_record, read_closing_record,
    reap_stale_records, verify_record_identity, write_active_record, write_closing_record,
};
use lyrel_terminal_worker::versioning::{
    AdoptionAction, VersionClass, WorkerInventoryEntry, WorkerSlotState, adoption_action,
    check_worker_cap, classify_protocol_version,
};
use lyrel_terminal_worker::{ERR_TERMINAL_WORKER_CAP_REACHED, ERR_TERMINAL_WORKER_INCOMPATIBLE};

struct FakeInspector {
    boot_id: Option<String>,
    uptime_ms: Option<u64>,
    now_ms: i64,
    procs: BTreeMap<u32, ProcessInspection>,
}

impl ProcessInspector for FakeInspector {
    fn inspect(&self, pid: u32) -> ProcessInspection {
        self.procs
            .get(&pid)
            .cloned()
            .unwrap_or(ProcessInspection::NotFound)
    }

    fn current_boot_id(&self) -> Option<String> {
        self.boot_id.clone()
    }

    fn uptime_ms(&self) -> Option<u64> {
        self.uptime_ms
    }

    fn now_ms(&self) -> i64 {
        self.now_ms
    }
}

fn sample_record(
    record_id: &str,
    pid: u32,
    boot_id: Option<&str>,
    protocol_version: u32,
) -> WorkerRecord {
    WorkerRecord {
        record_id: record_id.to_owned(),
        pid,
        boot_id: boot_id.map(str::to_owned),
        created_at: "2026-12-27T02:00:00.000Z".to_owned(),
        protocol_version,
        lyrel_version: "0.1.0".to_owned(),
        socket_path: format!(r"\\.\pipe\lyrel-tw-deadbeef01234567-{pid}-{record_id}"),
        secret: "a".repeat(64),
        runtime: WorkerRuntimeInfo {
            copied: true,
            executable_path: "/opt/lyrel/lyrel-terminal-worker".to_owned(),
            copy_dir: Some("/home/u/.lyrel/terminal-worker/0.1.0-abc123".to_owned()),
            breakaway_applied: Some(true),
        },
        terminals: Vec::new(),
    }
}

#[test]
fn cmdline_record_id_matching_is_exact_and_quote_aware() {
    assert!(has_cmdline_record_id(
        r#""C:\Program Files\Lyrel\lyrel-terminal-worker.exe" --serve --record-id rec-123 --home C:\h"#,
        "rec-123"
    ));
    assert!(has_cmdline_record_id(
        "lyrel-terminal-worker --serve --record-id \"rec-123\"",
        "rec-123"
    ));
    assert!(!has_cmdline_record_id(
        "lyrel-terminal-worker --serve --record-id rec-12345",
        "rec-123"
    ));
    assert!(!has_cmdline_record_id(
        "lyrel-terminal-worker --other rec-123",
        "rec-123"
    ));
}

#[test]
fn dual_records_are_physically_separated_and_reaped_with_identity_guard() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path();

    let alive = sample_record("rec-alive", 1001, Some("boot-1"), 1);
    let reused = sample_record("rec-reused", 1002, Some("boot-1"), 1);
    let old_boot = sample_record("rec-oldboot", 1003, Some("boot-0"), 1);
    let exited = sample_record("rec-exited", 1004, Some("boot-1"), 1);
    let closing_alive = closing_from_active(
        &sample_record("rec-closing-alive", 1005, Some("boot-1"), 1),
        "force_kill_unconfirmed",
    );
    let closing_dead = closing_from_active(
        &sample_record("rec-closing-dead", 1006, Some("boot-1"), 1),
        "force_kill_unconfirmed",
    );

    for r in [&alive, &reused, &old_boot, &exited] {
        write_active_record(home, r).expect("write active");
    }
    write_closing_record(home, &closing_alive).expect("write closing alive");
    write_closing_record(home, &closing_dead).expect("write closing dead");

    assert!(active_record_path(home, 1001).exists());
    assert!(
        closing_record_path(home, "rec-closing-alive")
            .unwrap()
            .exists()
    );
    assert_ne!(
        active_record_path(home, 1005),
        closing_record_path(home, "rec-closing-alive").unwrap()
    );

    let mut procs = BTreeMap::new();
    procs.insert(
        1001,
        ProcessInspection::Alive {
            command_line: Some("lyrel-terminal-worker --serve --record-id rec-alive".to_owned()),
        },
    );
    procs.insert(
        1002,
        ProcessInspection::Alive {
            command_line: Some("notepad.exe readme.txt".to_owned()),
        },
    );
    procs.insert(
        1003,
        ProcessInspection::Alive {
            command_line: Some("lyrel-terminal-worker --serve --record-id rec-oldboot".to_owned()),
        },
    );
    procs.insert(
        1005,
        ProcessInspection::Alive {
            command_line: Some(
                "lyrel-terminal-worker --serve --record-id rec-closing-alive".to_owned(),
            ),
        },
    );

    let inspector = FakeInspector {
        boot_id: Some("boot-1".to_owned()),
        uptime_ms: Some(60_000),
        now_ms: 1_798_336_830_000,
        procs,
    };

    assert_eq!(
        verify_record_identity(
            "rec-reused",
            1002,
            &reused.created_at,
            reused.boot_id.as_deref(),
            &inspector
        ),
        RecordIdentityStatus::PidReusedOrMismatch
    );
    assert_eq!(
        verify_record_identity(
            "rec-oldboot",
            1003,
            &old_boot.created_at,
            old_boot.boot_id.as_deref(),
            &inspector
        ),
        RecordIdentityStatus::StaleBoot
    );

    let report = reap_stale_records(home, 1, &inspector).expect("reap");
    assert!(report.retired.contains(&"1002.json".to_owned()));
    assert!(report.retired.contains(&"1003.json".to_owned()));
    assert!(report.retired.contains(&"1004.json".to_owned()));
    assert!(
        report
            .retired
            .contains(&"closing-rec-closing-dead.json".to_owned())
    );

    assert!(read_active_record(home, 1001).unwrap().is_some());
    assert!(read_active_record(home, 1002).unwrap().is_none());
    assert!(read_active_record(home, 1003).unwrap().is_none());
    assert!(read_active_record(home, 1004).unwrap().is_none());
    assert!(
        read_closing_record(home, "rec-closing-alive")
            .unwrap()
            .is_some()
    );
    assert!(
        read_closing_record(home, "rec-closing-dead")
            .unwrap()
            .is_none()
    );

    // Surviving: 1001.json + closing-rec-closing-alive.json => 2 slots => cap reached!
    assert_eq!(report.surviving.len(), 2);
    let err = check_worker_cap(&report.surviving).expect_err("cap must be reached");
    assert_eq!(err.code(), ERR_TERMINAL_WORKER_CAP_REACHED);
}

#[test]
fn version_classification_and_2_worker_cap_matrix() {
    // N = 1
    assert_eq!(classify_protocol_version(Some(1), 1), VersionClass::Current);
    assert_eq!(classify_protocol_version(Some(2), 1), VersionClass::Newer);
    assert_eq!(classify_protocol_version(Some(0), 1), VersionClass::Newer);
    assert_eq!(classify_protocol_version(None, 1), VersionClass::Newer);

    // N = 3
    assert_eq!(classify_protocol_version(Some(3), 3), VersionClass::Current);
    assert_eq!(
        classify_protocol_version(Some(2), 3),
        VersionClass::Previous
    );
    assert_eq!(
        classify_protocol_version(Some(1), 3),
        VersionClass::Obsolete
    );
    assert_eq!(classify_protocol_version(Some(4), 3), VersionClass::Newer);

    assert_eq!(
        adoption_action(VersionClass::Current, Some(3), 3),
        AdoptionAction::AdoptAndAllowCreate
    );
    assert_eq!(
        adoption_action(VersionClass::Previous, Some(2), 3),
        AdoptionAction::AdoptDraining
    );
    assert_eq!(
        adoption_action(VersionClass::Obsolete, Some(1), 3),
        AdoptionAction::ShutdownOnStartup
    );
    match adoption_action(VersionClass::Newer, Some(4), 3) {
        AdoptionAction::RejectIncompatible { code, .. } => {
            assert_eq!(code, ERR_TERMINAL_WORKER_INCOMPATIBLE);
        }
        other => panic!("expected RejectIncompatible, got {other:?}"),
    }

    // Cap counts unreachable, unknown, and closing-* identically.
    let one = vec![WorkerInventoryEntry {
        file_name: "100.json".to_owned(),
        record_id: Some("r1".to_owned()),
        pid: Some(100),
        state: WorkerSlotState::Unreachable,
    }];
    assert!(check_worker_cap(&one).is_ok());

    let two = vec![
        one[0].clone(),
        WorkerInventoryEntry {
            file_name: "corrupt.json".to_owned(),
            record_id: None,
            pid: None,
            state: WorkerSlotState::Unknown,
        },
    ];
    assert_eq!(
        check_worker_cap(&two).expect_err("cap reached").code(),
        ERR_TERMINAL_WORKER_CAP_REACHED
    );
}

#[test]
fn orphan_self_exit_rules() {
    let base = OrphanState {
        shutdown_requested: false,
        record_file_exists: true,
        draining: false,
        ever_connected: false,
        active_controllers: 0,
        live_terminals: 0,
        had_terminals: false,
        elapsed_since_start: Duration::from_secs(5),
        first_connect_timeout: Duration::from_secs(30),
    };
    assert_eq!(evaluate_orphan_exit(&base), None);

    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            elapsed_since_start: Duration::from_secs(30),
            ..base
        }),
        Some(ExitReason::FirstConnectTimeout)
    );
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            record_file_exists: false,
            ..base
        }),
        Some(ExitReason::RecordFileMissing)
    );
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            shutdown_requested: true,
            ..base
        }),
        Some(ExitReason::ShutdownRequested)
    );
    // Live terminal survives controller disconnect.
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            ever_connected: true,
            active_controllers: 0,
            live_terminals: 1,
            ..base
        }),
        None
    );
    // No controller & no live terminals exits cleanly.
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            ever_connected: true,
            active_controllers: 0,
            live_terminals: 0,
            ..base
        }),
        Some(ExitReason::OrphanNoControllerNoTerminals)
    );
    // Draining worker exits immediately when its last terminal exits even if a controller is connected.
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            draining: true,
            ever_connected: true,
            active_controllers: 1,
            live_terminals: 0,
            had_terminals: true,
            ..base
        }),
        Some(ExitReason::DrainedEmpty)
    );
    // Draining worker that never had terminals stays alive while a controller is connected.
    assert_eq!(
        evaluate_orphan_exit(&OrphanState {
            draining: true,
            ever_connected: true,
            active_controllers: 1,
            live_terminals: 0,
            had_terminals: false,
            ..base
        }),
        None
    );
}

struct FlakyWindowsFsOps {
    failures_remaining: Cell<usize>,
    elapsed_ms: Cell<u64>,
    sleeps: std::cell::RefCell<Vec<Duration>>,
}

impl FlakyWindowsFsOps {
    fn new(failures: usize) -> Self {
        Self {
            failures_remaining: Cell::new(failures),
            elapsed_ms: Cell::new(0),
            sleeps: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl FsOps for FlakyWindowsFsOps {
    fn platform(&self) -> PlatformKind {
        PlatformKind::Windows
    }

    fn ensure_private_dir(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn write_temp_and_sync(&self, _temp_path: &Path, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        let left = self.failures_remaining.get();
        if left > 0 {
            self.failures_remaining.set(left - 1);
            return Err(io::Error::from_raw_os_error(32)); // ERROR_SHARING_VIOLATION
        }
        Ok(())
    }

    fn remove_file_if_exists(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn read_file(&self, _path: &Path) -> io::Result<Vec<u8>> {
        let left = self.failures_remaining.get();
        if left > 0 {
            self.failures_remaining.set(left - 1);
            return Err(io::Error::from_raw_os_error(32)); // ERROR_SHARING_VIOLATION
        }
        Ok(b"{\"ok\":true}".to_vec())
    }

    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.elapsed_ms.get())
    }

    fn sleep(&self, duration: Duration) {
        self.sleeps.borrow_mut().push(duration);
        self.elapsed_ms
            .set(self.elapsed_ms.get() + duration.as_millis() as u64);
    }
}

#[test]
fn windows_atomic_write_and_read_retry_within_250ms_10ms_step() {
    let ops = FlakyWindowsFsOps::new(3);
    write_file_atomic_with_ops(Path::new("record.json"), b"data", &ops).expect("should succeed");
    assert_eq!(ops.sleeps.borrow().len(), 3);
    assert!(ops.sleeps.borrow().iter().all(|&d| d == ATOMIC_RETRY_STEP));

    let ops_read = FlakyWindowsFsOps::new(2);
    let data = read_file_with_retry_with_ops(Path::new("record.json"), &ops_read)
        .expect("read should retry and succeed");
    assert_eq!(data, b"{\"ok\":true}");
    assert_eq!(ops_read.sleeps.borrow().len(), 2);

    // Exhausts 250ms budget and surfaces the error cleanly.
    let ops_exhaust = FlakyWindowsFsOps::new(100);
    assert!(read_file_with_retry_with_ops(Path::new("record.json"), &ops_exhaust).is_err());
    let total_slept: Duration = ops_exhaust.sleeps.borrow().iter().copied().sum();
    assert_eq!(total_slept, ATOMIC_RETRY_BUDGET);
}

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_daemon::managed_processes::{
    FORCE_SHUTDOWN_TIMEOUT, GRACEFUL_SHUTDOWN_TIMEOUT, ManagedProcessInspection,
    ManagedProcessKind, ManagedProcessLedger, ManagedProcessRecordInput, ManagedProcessSnapshot,
    ProcessOwner, ProcessTable, ProcessTerminator, TerminateRequest,
};

struct MockProcessTable {
    entries: Mutex<HashMap<u32, ManagedProcessInspection>>,
}

impl MockProcessTable {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn set(&self, pid: u32, inspection: ManagedProcessInspection) {
        self.entries.lock().unwrap().insert(pid, inspection);
    }
}

impl ProcessTable for MockProcessTable {
    fn inspect(&self, pid: u32) -> ManagedProcessInspection {
        self.entries
            .lock()
            .unwrap()
            .get(&pid)
            .cloned()
            .unwrap_or(ManagedProcessInspection::NotFound)
    }
}

struct MockTerminator {
    calls: Mutex<Vec<TerminateRequest>>,
    graceful_succeeds: bool,
}

impl MockTerminator {
    fn new(graceful_succeeds: bool) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            graceful_succeeds,
        }
    }
}

impl ProcessTerminator for MockTerminator {
    fn terminate(&self, req: &TerminateRequest) -> Result<bool, String> {
        self.calls.lock().unwrap().push(req.clone());
        Ok(!self.graceful_succeeds)
    }
}

#[test]
fn ledger_reaps_only_identity_verified_orphans_with_5s_graceful_and_1s_force_budgets() {
    assert_eq!(GRACEFUL_SHUTDOWN_TIMEOUT, Duration::from_secs(5));
    assert_eq!(FORCE_SHUTDOWN_TIMEOUT, Duration::from_secs(1));

    let dir = tempfile::tempdir().unwrap();
    let table = Arc::new(MockProcessTable::new());
    let terminator = Arc::new(MockTerminator::new(true));
    let ledger = ManagedProcessLedger::new(dir.path(), table.clone(), terminator.clone());

    // 1. Dead orphan -> removed without terminate call.
    table.set(
        101,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 101,
            command_line: Some("helper-a --port 1".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );
    let rec_dead = ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "mock".to_owned(),
                kind: "helper".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 101,
            command: "helper-a".to_owned(),
            args: vec!["--port".to_owned(), "1".to_owned()],
        })
        .unwrap();
    assert!(!rec_dead.in_daemon_kill_job);
    table.set(101, ManagedProcessInspection::NotFound);

    // 2. PID reused with different start time -> removed WITHOUT killing!
    table.set(
        202,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 202,
            command_line: Some("helper-b --port 2".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );
    ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "mock".to_owned(),
                kind: "helper".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 202,
            command: "helper-b".to_owned(),
            args: vec!["--port".to_owned(), "2".to_owned()],
        })
        .unwrap();
    table.set(
        202,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 202,
            command_line: Some("helper-b --port 2".to_owned()),
            started_at: Some("2026-12-26T11:00:00Z".to_owned()), // different start time!
        }),
    );

    // 3. PID reused with same start time but mismatched command line -> NOT killed!
    table.set(
        250,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 250,
            command_line: Some("helper-c --port 9".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );
    ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "mock".to_owned(),
                kind: "helper".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 250,
            command: "helper-c".to_owned(),
            args: vec!["--port".to_owned(), "9".to_owned()],
        })
        .unwrap();
    table.set(
        250,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 250,
            command_line: Some("unrelated-app --note helper-c".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );

    // 4. Inspection error -> kept in ledger so we never orphan a live helper!
    table.set(
        303,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 303,
            command_line: Some("helper-d --run".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );
    ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "mock".to_owned(),
                kind: "helper".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 303,
            command: "helper-d".to_owned(),
            args: vec!["--run".to_owned()],
        })
        .unwrap();
    table.set(
        303,
        ManagedProcessInspection::Error("access denied".to_owned()),
    );

    // 5. Verified matching orphan -> gracefully terminated (5s -> 1s) and removed!
    table.set(
        404,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 404,
            command_line: Some("/usr/local/bin/helper-e --serve 8080".to_owned()),
            started_at: Some("2026-12-26T10:00:00Z".to_owned()),
        }),
    );
    ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "mock".to_owned(),
                kind: "helper".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 404,
            command: "/usr/local/bin/helper-e".to_owned(),
            args: vec!["--serve".to_owned(), "8080".to_owned()],
        })
        .unwrap();

    // 6. Future TerminalWorker record is explicitly excluded from daemon kill-on-close Job Object.
    let term_rec = ledger
        .record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: "lyrel".to_owned(),
                kind: "terminal-worker".to_owned(),
            },
            kind: ManagedProcessKind::TerminalWorker,
            pid: 505,
            command: "lyrel".to_owned(),
            args: vec!["terminal-worker".to_owned()],
        })
        .unwrap();
    assert!(!term_rec.in_daemon_kill_job);
    table.set(
        505,
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid: 505,
            command_line: Some("lyrel terminal-worker".to_owned()),
            started_at: None,
        }),
    );

    let result = ledger.reap_stale();
    assert_eq!(result.checked, 6);
    assert_eq!(result.dead, 1);
    assert_eq!(result.mismatched, 2);
    assert_eq!(result.terminated, 1);
    assert_eq!(result.removed, 4);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].pid, 303);

    let calls = terminator.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].pid, 404);
    assert_eq!(calls[0].graceful_timeout, Duration::from_secs(5));
    assert_eq!(calls[0].force_timeout, Duration::from_secs(1));

    // Only PID 303 (error) and PID 505 (TerminalWorker never auto-reaped by helper reaper) remain.
    let remaining_pids: Vec<u32> = ledger.list().into_iter().map(|r| r.pid).collect();
    assert!(remaining_pids.contains(&303));
    assert!(remaining_pids.contains(&505));
    assert_eq!(remaining_pids.len(), 2);
}

#[test]
fn spawn_uses_shell_false_and_preserves_child_env_without_daemon_proxy_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let table = Arc::new(MockProcessTable::new());
    let terminator = Arc::new(MockTerminator::new(true));
    let ledger = ManagedProcessLedger::new(dir.path(), table, terminator);

    // Build command without touching process env; verifies `shell: false` literal argv handling.
    let cmd = ledger.build_command(
        std::env::current_exe().unwrap().to_str().unwrap(),
        &["--help-nonexistent-flag-with-meta&echo".to_owned()],
    );
    // Ensure we never inject HTTP_PROXY/HTTPS_PROXY/NO_PROXY into child env overlays.
    let envs: Vec<_> = cmd.get_envs().collect();
    assert!(
        envs.is_empty(),
        "daemon must not mutate child process env; got {envs:?}"
    );
    assert_eq!(
        cmd.get_args().count(),
        1,
        "arguments must be passed verbatim (shell: false)"
    );
}

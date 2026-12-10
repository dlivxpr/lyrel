//! H3 (#652) long-lived runtime state bounds:
//! 1. `agent.wait` on an unknown `block_id` never allocates a phantom lifecycle
//!    entry, and `agent.list` defaults to active Blocks with an opt-in for
//!    retained closed tombstones.
//! 2. Closed-block lifecycle tombstones stay bounded (5-minute TTL, max 256
//!    closed entries) while concurrent `wait(BlockClosed)` observers still
//!    observe closure before eviction.
//! 3. `StoredWorkspace` idempotency (`seen`) and retired-ID (`used_block_ids`)
//!    tracking stay bounded on disk and in memory without losing replay-guard
//!    semantics for recent closes; persistence stays durable across restarts.
//! 4. `SubscribeAppEvents` applies bounded backpressure: a stalled subscriber
//!    is disconnected instead of growing the runtime without limit.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{AgentListing, PushClient};
use lyrel_wire::agent::{BlockActivityState, WaitFilter};
use lyrel_wire::terminal::{ClientRequest, Terminal};
use lyrel_wire::workspace::{
    Axis, Block, ReceiptOutcome, UnknownBlock, WorkspaceMutation, WorkspaceOp,
};
use tempfile::TempDir;
use uuid::Uuid;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path, host_id: Option<&str>) -> Self {
        crate::ensure_sibling_binaries();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        cmd.arg(state).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(id) = host_id {
            cmd.env("LYREL_RUNTIME_HOST_ID", id);
        }
        let child = cmd.spawn().expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !state.join("runtime-endpoint.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct FixtureState {
    _sandbox: TempDir,
    root: PathBuf,
}

impl FixtureState {
    fn path(&self) -> &Path {
        &self.root
    }
}

fn fixture_state() -> FixtureState {
    let sandbox = tempfile::Builder::new()
        .prefix("lyrel-h3-bounds-")
        .tempdir()
        .unwrap();
    let root = sandbox.path().join("next-state");
    FixtureState {
        _sandbox: sandbox,
        root,
    }
}

fn cli_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    dir.join(format!("lyrel{}", std::env::consts::EXE_SUFFIX))
}

fn terminal_block() -> Block {
    Block::Terminal {
        terminal: Terminal {
            id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        },
    }
}

fn split_op(
    workspace_id: Uuid,
    op_id: Uuid,
    anchor: Option<Uuid>,
    block_id: Uuid,
    rev: u64,
) -> WorkspaceMutation {
    WorkspaceMutation {
        workspace_id,
        op_id,
        expected_layout_rev: rev,
        operation: WorkspaceOp::SplitBlock {
            anchor,
            new_block_id: block_id,
            block: Block::Unknown(UnknownBlock {
                kind: "core.unknown".into(),
                raw_payload: format!("{{\"n\":\"{block_id}\"}}"),
            }),
            axis: Axis::Horizontal,
            first: false,
        },
    }
}

fn close_op(workspace_id: Uuid, op_id: Uuid, block_id: Uuid, rev: u64) -> WorkspaceMutation {
    WorkspaceMutation {
        workspace_id,
        op_id,
        expected_layout_rev: rev,
        operation: WorkspaceOp::CloseBlockLeaf { block_id },
    }
}

/// Waits until the sequential persistence writer flushes `rev` to disk.
fn wait_persisted_rev(state: &Path, workspace_id: Uuid, rev: u64) {
    let file = state.join(format!("workspace-{workspace_id}.json"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let parsed: Option<serde_json::Value> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if parsed
            .as_ref()
            .and_then(|v| v["layout"]["layout_rev"].as_u64())
            .is_some_and(|persisted| persisted == rev)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "workspace rev={rev} did not persist"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Seed a workspace with one root terminal block and one split child so the
/// layout contains a resizable split node. Returns `(workspace_id, root_block,
/// child_block, layout_rev_after)`.
fn seed_resizable_workspace(client: &mut PushClient) -> (Uuid, Uuid, Uuid, u64) {
    let workspace_id = Uuid::new_v4();
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    let r1 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: root,
                block: terminal_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);
    let r2 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 1,
            operation: WorkspaceOp::SplitBlock {
                anchor: Some(root),
                new_block_id: child,
                block: Block::Unknown(UnknownBlock {
                    kind: "core.unknown".into(),
                    raw_payload: "{}".into(),
                }),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r2.outcome, ReceiptOutcome::Applied);
    (workspace_id, root, child, 2)
}

#[test]
fn agent_wait_unknown_block_creates_no_phantom_entry() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-phantom-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let unknown = Uuid::new_v4();
    let result = client
        .agent_wait_slice(unknown, None, 30, Vec::new())
        .unwrap();
    assert!(result.timed_out);
    assert!(result.events.is_empty());
    assert_eq!(result.snapshot.block_id, unknown);
    assert_eq!(result.snapshot.state, BlockActivityState::Idle);

    // Neither the default nor the `--all` agents listing may contain a phantom.
    let active = client.list_agents(AgentListing::Active).unwrap();
    assert!(
        !active.iter().any(|snap| snap.block_id == unknown),
        "unknown block_id must not leak into agent.list"
    );
    let all = client.list_agents(AgentListing::IncludeClosed).unwrap();
    assert!(!all.iter().any(|snap| snap.block_id == unknown));

    // A zero-timeout probe behaves the same way.
    let probe = client
        .agent_wait_slice(unknown, Some(0), 0, Vec::new())
        .unwrap();
    assert!(probe.events.is_empty());

    drop(client);
    runtime.shutdown(state.path());
}

#[test]
fn agents_list_defaults_to_active_and_all_includes_closed_tombstones() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-agents-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let block = Uuid::new_v4();
    let r1 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block,
                block: terminal_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);

    // Binding a terminal block registers an active lifecycle entry.
    let active = client.list_agents(AgentListing::Active).unwrap();
    assert!(
        active
            .iter()
            .any(|snap| snap.block_id == block && snap.state != BlockActivityState::Closed),
        "active block must appear in the default agents listing"
    );

    // A concurrent `wait(BlockClosed)` observer must observe the closure.
    let mut waiter = PushClient::connect(state.path()).unwrap();
    let observed = std::thread::spawn(move || {
        let result = waiter
            .agent_wait(
                block,
                Some(0),
                Some(Duration::from_millis(3_000)),
                vec![WaitFilter::BlockClosed],
            )
            .unwrap();
        assert!(
            !result.timed_out,
            "wait(BlockClosed) must observe the closure event"
        );
        assert!(
            result.events.iter().any(|ev| matches!(
                ev.kind,
                lyrel_wire::agent::LifecycleEventKind::BlockClosed { .. }
            )),
            "expected a BlockClosed event"
        );
    });

    let r2 = client
        .mutate_workspace(close_op(workspace_id, Uuid::new_v4(), block, 1))
        .unwrap();
    assert_eq!(r2.outcome, ReceiptOutcome::Applied);
    observed.join().expect("wait observer thread");

    // Default listing hides the closed tombstone; `--all` retains it briefly.
    let active = client.list_agents(AgentListing::Active).unwrap();
    assert!(
        !active.iter().any(|snap| snap.block_id == block),
        "closed block must be hidden from the default agents listing"
    );
    let all = client.list_agents(AgentListing::IncludeClosed).unwrap();
    assert!(
        all.iter()
            .any(|snap| snap.block_id == block && snap.state == BlockActivityState::Closed),
        "--all must include the retained closed tombstone"
    );

    drop(client);
    runtime.shutdown(state.path());
}

#[test]
fn closed_block_tombstones_stay_bounded() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-tombstone-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let root = Uuid::new_v4();
    let r1 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: root,
                block: terminal_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);

    let mut closed = Vec::new();
    let mut rev = 1u64;
    for _ in 0..260 {
        let block = Uuid::new_v4();
        let split = client
            .mutate_workspace(split_op(
                workspace_id,
                Uuid::new_v4(),
                Some(root),
                block,
                rev,
            ))
            .unwrap();
        assert_eq!(split.outcome, ReceiptOutcome::Applied);
        rev += 1;
        let close = client
            .mutate_workspace(close_op(workspace_id, Uuid::new_v4(), block, rev))
            .unwrap();
        assert_eq!(close.outcome, ReceiptOutcome::Applied);
        rev += 1;
        closed.push(block);
    }

    let tombstones = client.list_agents(AgentListing::IncludeClosed).unwrap();
    let closed_count = tombstones
        .iter()
        .filter(|snap| snap.state == BlockActivityState::Closed)
        .count();
    assert_eq!(
        closed_count, 256,
        "closed tombstones must be capped at 256 entries"
    );
    assert!(
        !tombstones.iter().any(|snap| snap.block_id == closed[0]),
        "oldest closed tombstones must be evicted first"
    );
    assert!(
        tombstones
            .iter()
            .any(|snap| snap.block_id == closed[closed.len() - 1]),
        "most recent closed tombstone must still be retained"
    );

    drop(client);
    runtime.shutdown(state.path());
}

#[test]
fn workspace_seen_and_used_ids_stay_bounded_with_durable_persistence() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-ws-bounds-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let (workspace_id, _root, _child, mut rev) = seed_resizable_workspace(&mut client);

    // Drive well past the 1024-entry idempotency window with distinct ops.
    let first_op = Uuid::new_v4();
    let mut recent_op = first_op;
    let mut recent_ratio = 0u16;
    for i in 0..1_100u32 {
        let op_id = Uuid::new_v4();
        recent_ratio = (1_500 + (i as u16 % 7_000)).max(1_500);
        let receipt = client
            .mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev: rev,
                operation: WorkspaceOp::ResizeSplit {
                    path: vec![],
                    ratio_bps: recent_ratio,
                },
            })
            .unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
        rev += 1;
        recent_op = op_id;
    }

    // Replay of a recent op returns the retained receipt verbatim.
    let replay = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: recent_op,
            expected_layout_rev: rev - 1,
            operation: WorkspaceOp::ResizeSplit {
                path: vec![],
                ratio_bps: recent_ratio,
            },
        })
        .unwrap();
    assert_eq!(replay.outcome, ReceiptOutcome::Applied);
    assert_eq!(replay.layout_rev, rev);

    // Reusing a recent op_id with different bytes is still flagged.
    let reused = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: recent_op,
            expected_layout_rev: rev,
            operation: WorkspaceOp::ResizeSplit {
                path: vec![],
                ratio_bps: 4_200,
            },
        })
        .unwrap();
    assert_eq!(reused.outcome, ReceiptOutcome::OpIdReused);

    // The oldest op has fallen out of both receipts and `seen`.
    assert!(
        client
            .workspace_receipt(workspace_id, first_op)
            .unwrap()
            .is_none(),
        "receipts and seen must evict the oldest entries together"
    );

    // The persisted file must plateau instead of growing per mutation.
    let file = state.path().join(format!("workspace-{workspace_id}.json"));
    wait_persisted_rev(state.path(), workspace_id, rev);
    let size_after_first_round = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    for i in 0..1_100u32 {
        let receipt = client
            .mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: rev,
                operation: WorkspaceOp::ResizeSplit {
                    path: vec![],
                    ratio_bps: 1_500 + (i as u16 % 7_000),
                },
            })
            .unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
        rev += 1;
    }
    let size_after_second_round = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    assert!(
        size_after_second_round <= size_after_first_round + 32 * 1024,
        "persisted workspace must stay bounded: {size_after_first_round} -> {size_after_second_round}"
    );

    // Wait for the sequential writer to flush, then restart and confirm the
    // authoritative layout survived on disk.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let parsed: Option<serde_json::Value> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if parsed
            .as_ref()
            .and_then(|v| v["layout"]["layout_rev"].as_u64())
            .is_some_and(|persisted| persisted == rev)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sequential writer did not flush layout_rev={rev} in time"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(client);
    runtime.shutdown(state.path());

    let runtime = TestRuntime::start(state.path(), Some("h3-ws-bounds-host"));
    let mut client = PushClient::connect(state.path()).unwrap();
    let snap = client.workspace_snapshot(workspace_id).unwrap();
    assert_eq!(snap.layout_rev, rev);
    assert_eq!(snap.blocks.len(), 2);
    // Mutations keep working against the reloaded bounded state.
    let again = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: rev,
            operation: WorkspaceOp::ResizeSplit {
                path: vec![],
                ratio_bps: 5_000,
            },
        })
        .unwrap();
    assert_eq!(again.outcome, ReceiptOutcome::Applied);
    drop(client);
    runtime.shutdown(state.path());
}

#[test]
fn used_block_id_replay_guard_covers_active_blocks_plus_recent_tombstones() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-replay-guard-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let root = Uuid::new_v4();
    let r1 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: root,
                block: terminal_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);

    let mut closed = Vec::new();
    let mut rev = 1u64;
    for _ in 0..1_030 {
        let block = Uuid::new_v4();
        let split = client
            .mutate_workspace(split_op(
                workspace_id,
                Uuid::new_v4(),
                Some(root),
                block,
                rev,
            ))
            .unwrap();
        assert_eq!(split.outcome, ReceiptOutcome::Applied);
        rev += 1;
        let close = client
            .mutate_workspace(close_op(workspace_id, Uuid::new_v4(), block, rev))
            .unwrap();
        assert_eq!(close.outcome, ReceiptOutcome::Applied);
        rev += 1;
        closed.push(block);
    }

    // The earliest closed id fell out of the bounded tombstone queue, so the
    // replay guard no longer rejects it (the id may be recycled).
    let recycled = client
        .mutate_workspace(split_op(
            workspace_id,
            Uuid::new_v4(),
            Some(root),
            closed[0],
            rev,
        ))
        .unwrap();
    assert_eq!(
        recycled.outcome,
        ReceiptOutcome::Applied,
        "tombstone evicted after the bound must allow id recycling"
    );
    rev += 1;
    let reclose = client
        .mutate_workspace(close_op(workspace_id, Uuid::new_v4(), closed[0], rev))
        .unwrap();
    assert_eq!(reclose.outcome, ReceiptOutcome::Applied);
    rev += 1;

    // A recently closed id is still protected by the replay guard.
    let recent = client
        .mutate_workspace(split_op(
            workspace_id,
            Uuid::new_v4(),
            Some(root),
            closed[closed.len() - 1],
            rev,
        ))
        .unwrap();
    assert!(
        matches!(recent.outcome, ReceiptOutcome::Invalid { .. }),
        "recently closed id must stay non-reusable, got {:?}",
        recent.outcome
    );

    drop(client);
    runtime.shutdown(state.path());
}

#[test]
fn agents_cli_defaults_to_active_and_all_includes_closed() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-agents-cli-host"));
    let mut client = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let active_block = Uuid::new_v4();
    let closed_block = Uuid::new_v4();
    let seed = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: active_block,
                block: terminal_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(seed.outcome, ReceiptOutcome::Applied);
    let second = client
        .mutate_workspace(split_op(
            workspace_id,
            Uuid::new_v4(),
            Some(active_block),
            closed_block,
            1,
        ))
        .unwrap();
    assert_eq!(second.outcome, ReceiptOutcome::Applied);
    let close = client
        .mutate_workspace(close_op(workspace_id, Uuid::new_v4(), closed_block, 2))
        .unwrap();
    assert_eq!(close.outcome, ReceiptOutcome::Applied);
    drop(client);

    let cli = cli_binary_path();
    let parse = |out: std::process::Output| -> serde_json::Value {
        assert!(
            out.status.success(),
            "lyrel agents failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("lyrel agents --json must emit JSON")
    };

    // Default: only the active Block is listed.
    let out = Command::new(&cli)
        .args(["--json", "agents", "--runtime-dir"])
        .arg(state.path())
        .output()
        .expect("run lyrel agents");
    let value = parse(out);
    let agents = value["agents"].as_array().expect("agents array");
    assert!(
        agents
            .iter()
            .any(|a| a["block_id"] == active_block.to_string()),
        "active block must be listed by default: {value}"
    );
    assert!(
        !agents
            .iter()
            .any(|a| a["block_id"] == closed_block.to_string()),
        "closed tombstone must be hidden by default: {value}"
    );

    // `--all` includes the retained closed tombstone.
    let out = Command::new(&cli)
        .args(["--json", "agents", "--all", "--runtime-dir"])
        .arg(state.path())
        .output()
        .expect("run lyrel agents --all");
    let value = parse(out);
    let agents = value["agents"].as_array().expect("agents array");
    assert!(
        agents
            .iter()
            .any(|a| a["block_id"] == closed_block.to_string() && a["state"] == "closed"),
        "--all must include the closed tombstone: {value}"
    );

    runtime.shutdown(state.path());
}

#[test]
fn stalled_app_event_subscriber_is_disconnected_instead_of_growing() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("h3-app-events-host"));
    let mut caller = PushClient::connect(state.path()).unwrap();

    // Subscribe a desktop receiver that never drains its channel.
    let mut stalled = PushClient::connect(state.path()).unwrap();
    stalled.subscribe_app_events().unwrap();
    assert_eq!(caller.runtime_status().unwrap().app_subscribers, 1);

    // Push large events until the bounded (256) subscriber channel overflows
    // and the stalled subscriber is disconnected. The stalled client's OS
    // socket buffers absorb several megabytes before the connection loop stops
    // draining, so the disconnect needs far more than 256 events; oversized
    // payloads reach that point with far fewer round trips.
    let fat_path = format!("/tmp/overflow/{:0>4096}", 0);
    let mut delivered_any = false;
    let mut disconnected = false;
    for _ in 0..50_000 {
        let delivered = caller.gui_open(Some(fat_path.clone()), None, None).unwrap();
        if delivered {
            delivered_any = true;
        } else {
            disconnected = true;
            break;
        }
    }
    assert!(delivered_any, "events must flow until the bound is hit");
    assert!(
        disconnected,
        "stalled subscriber must be disconnected once the bounded channel overflows"
    );
    assert_eq!(
        caller.runtime_status().unwrap().app_subscribers,
        0,
        "overflowed subscriber must be removed"
    );

    drop(stalled);
    drop(caller);
    runtime.shutdown(state.path());
}

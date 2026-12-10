//! GPUI-independent background Roaming Workspace actor (ADR-0016 §3, #652).
//!
//! One OS thread per `(Route, WorkspaceId)` owns the persistent `PushClient`
//! used for workspace hydration, serialized mutation submission with rebase on
//! normal conflicts, and live `WORKSPACE_EVENTS` streaming back to the UI
//! thread. The GPUI side only ever enqueues [`Command`]s (never blocking on
//! IPC) and applies [`Event`]s.
//!
//! Disconnects reconnect with exponential backoff; before the authoritative
//! snapshot overwrite, in-flight `op_id`s are settled via `workspace_receipt`.
//! Undelivered offline mutations are deliberately dropped (never replayed),
//! with the drop count surfaced as `Event::Resynced::dropped_offline`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{
    Receiver, Sender, SyncSender, TryRecvError, TrySendError, channel, sync_channel,
};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::workspace::{
    Axis, Block, BlockId, ReceiptOutcome, WorkspaceId, WorkspaceLayout, WorkspaceMutation,
    WorkspaceOp,
};
use uuid::Uuid;

use crate::ui::terminal_view::{Route, connect_push};

const EVENT_PUMP_TIMEOUT: Duration = Duration::from_millis(10);
const EVENT_CHANNEL_CAPACITY: usize = 256;
const INITIAL_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(5);
const MAX_REBASE_ATTEMPTS: usize = 3;

/// An idempotent terminal-block split submission: the fields shared by
/// [`ActorHandle::submit_split`] and [`Command::SubmitSplit`].
pub(crate) struct SplitRequest {
    pub(crate) op_id: Uuid,
    pub(crate) anchor: Option<BlockId>,
    pub(crate) new_block_id: BlockId,
    pub(crate) block: Block,
    pub(crate) axis: Axis,
    pub(crate) first: bool,
}

pub(crate) enum Command {
    Submit(WorkspaceMutation),
    SubmitSplit(SplitRequest),
}

/// Actor → UI notifications. `Hydrated`/`Updated`/`Resynced` carry the full
/// authoritative layout so the UI reconciles identically for local edits,
/// remote roaming edits, and post-reconnect convergence.
#[derive(Debug)]
pub(crate) enum Event {
    Hydrated(WorkspaceLayout),
    Updated(WorkspaceLayout),
    Resynced {
        layout: WorkspaceLayout,
        dropped_offline: usize,
    },
    Disconnected(String),
    Error(String),
}

/// UI-side actor handle. Dropping it (i.e. closing the tab) signals the actor
/// thread to stop reconnecting and exit.
pub(crate) struct ActorHandle {
    commands: Sender<Command>,
    closed: Arc<AtomicBool>,
}

impl ActorHandle {
    /// Enqueues a mutation; returns immediately without touching IPC.
    pub(crate) fn submit(&self, mutation: WorkspaceMutation) -> Result<()> {
        self.commands
            .send(Command::Submit(mutation))
            .map_err(|_| anyhow::anyhow!("roaming workspace actor is not accepting commands"))
    }

    /// Enqueues an idempotent terminal-block split with rebase semantics.
    pub(crate) fn submit_split(&self, request: SplitRequest) -> Result<()> {
        self.commands
            .send(Command::SubmitSplit(request))
            .map_err(|_| anyhow::anyhow!("roaming workspace actor is not accepting commands"))
    }
}

impl Drop for ActorHandle {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Spawns the background actor thread and returns the UI-side handle plus the
/// event stream. `state` is the local runtime directory used to dial
/// `Route::Local`/`Route::BareSsh` and to locate the runtime binary for the
/// `Route::Managed` SSH transport; workspace authority always follows `route`.
pub(crate) fn start(
    route: Route,
    state: PathBuf,
    workspace_id: WorkspaceId,
) -> (ActorHandle, Receiver<Event>) {
    let (commands_tx, commands_rx) = channel();
    let (events_tx, events_rx) = sync_channel(EVENT_CHANNEL_CAPACITY);
    let closed = Arc::new(AtomicBool::new(false));
    let handle = ActorHandle {
        commands: commands_tx,
        closed: Arc::clone(&closed),
    };
    thread::Builder::new()
        .name(format!("workspace-roam-{workspace_id}"))
        .spawn(move || {
            if let Err(error) = serve(route, state, workspace_id, commands_rx, &events_tx, closed) {
                let _ = send_event(&events_tx, Event::Error(format!("{error:#}")));
            }
        })
        .expect("spawn roaming workspace actor");
    (handle, events_rx)
}

struct Session {
    client: PushClient,
    latest: WorkspaceLayout,
    /// `(op_id, mutation)` pairs whose outcome is unknown (never confirmed by
    /// a received receipt). Settled via `workspace_receipt` on reconnect.
    in_flight: Vec<(Uuid, WorkspaceMutation)>,
}

/// Delivers one event to the UI pump through the bounded std channel, retrying
/// with plain thread sleeps while the UI is backlogged. (Smol channels park
/// through `event_listener`, which the GPUI test scheduler forbids on
/// non-test threads.)
fn send_event(events: &SyncSender<Event>, mut event: Event) -> Result<()> {
    loop {
        match events.try_send(event) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => {
                anyhow::bail!("roaming workspace UI is gone");
            }
            Err(TrySendError::Full(back)) => {
                event = back;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Awaits the next actor event, parking the GPUI background executor on a
/// short timer while the channel is empty (the actor thread cannot wake the
/// executor across threads). Returns `None` once the actor is gone, which
/// ends the caller's pump loop.
pub(crate) async fn next_event(
    events: &Receiver<Event>,
    cx: &mut gpui_kit::AsyncWindowContext,
) -> Option<Event> {
    loop {
        match events.try_recv() {
            Ok(event) => return Some(event),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {
                cx.background_executor().timer(EVENT_PUMP_TIMEOUT).await;
            }
        }
    }
}

/// Control flow between the connected loop and the reconnect path.
enum Flow {
    /// The command channel closed (tab gone); stop the actor.
    Done,
    /// The connection broke; reconcile and reconnect with backoff.
    Reconnect(String),
}

fn serve(
    route: Route,
    state: PathBuf,
    workspace_id: WorkspaceId,
    commands: Receiver<Command>,
    events: &SyncSender<Event>,
    closed: Arc<AtomicBool>,
) -> Result<()> {
    let mut backoff = INITIAL_BACKOFF;
    let mut session = loop {
        match connect_push(&route, &state) {
            Ok(Some(client)) => {
                let mut client = client;
                match client.subscribe_workspace(workspace_id) {
                    Ok(latest) => {
                        backoff = INITIAL_BACKOFF;
                        break Session {
                            client,
                            latest,
                            in_flight: Vec::new(),
                        };
                    }
                    Err(error) => {
                        drop(client);
                        send_event(events, Event::Disconnected(format!("{error:#}")))?;
                        let Some(next) = backoff_or_stop(&closed, backoff) else {
                            return Ok(());
                        };
                        backoff = next;
                    }
                }
            }
            Ok(None) => {
                // Managed route without a push endpoint (e.g. draining).
                let Some(next) = backoff_or_stop(&closed, backoff) else {
                    return Ok(());
                };
                backoff = next;
            }
            Err(error) => {
                send_event(events, Event::Disconnected(format!("{error:#}")))?;
                let Some(next) = backoff_or_stop(&closed, backoff) else {
                    return Ok(());
                };
                backoff = next;
            }
        }
    };
    send_event(events, Event::Hydrated(session.latest.clone()))?;

    loop {
        match connected(&mut session, workspace_id, &commands, events)? {
            Flow::Done => return Ok(()),
            Flow::Reconnect(reason) => {
                send_event(events, Event::Disconnected(reason))?;
            }
        }

        // Reconnect with exponential backoff. Offline commands and unconfirmed
        // mutations are dropped, never replayed (ADR-0016 §3).
        if closed.load(Ordering::Acquire) {
            return Ok(());
        }
        loop {
            if sleep_or_closed(&closed, backoff) {
                return Ok(());
            }
            backoff = (backoff + backoff).min(MAX_BACKOFF);
            let candidate = connect_push(&route, &state);
            let Ok(Some(mut client)) = candidate else {
                continue;
            };
            // Settle in-flight op_ids against the (possibly restarted)
            // runtime before the authoritative snapshot overwrite: applied ops
            // survive through the snapshot, undelivered ones are reported as
            // dropped instead of being replayed.
            let mut dropped_offline = 0usize;
            for (op_id, _) in std::mem::take(&mut session.in_flight) {
                match client.workspace_receipt(workspace_id, op_id) {
                    Ok(Some(_)) => {}
                    Ok(None) => dropped_offline += 1,
                    Err(_) => dropped_offline += 1,
                }
            }
            // Commands queued while offline are stale by definition.
            while let Ok(command) = commands.try_recv() {
                if matches!(command, Command::Submit(_) | Command::SubmitSplit(_)) {
                    dropped_offline += 1;
                }
            }
            match client.subscribe_workspace(workspace_id) {
                Ok(latest) => {
                    backoff = INITIAL_BACKOFF;
                    send_event(
                        events,
                        Event::Resynced {
                            layout: latest.clone(),
                            dropped_offline,
                        },
                    )?;
                    session = Session {
                        client,
                        latest,
                        in_flight: Vec::new(),
                    };
                    break;
                }
                Err(_) => continue,
            }
        }
    }
}

/// Connected phase: drain queued submissions (serialized, rebased on normal
/// conflicts) and pump workspace events until the connection breaks or the
/// command channel closes.
fn connected(
    session: &mut Session,
    workspace_id: WorkspaceId,
    commands: &Receiver<Command>,
    events: &SyncSender<Event>,
) -> Result<Flow> {
    loop {
        loop {
            let command = match commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(Flow::Done),
            };
            let build = |latest: &WorkspaceLayout| -> WorkspaceMutation {
                match command {
                    Command::Submit(ref mutation) => mutation.clone(),
                    Command::SubmitSplit(ref req) => WorkspaceMutation {
                        workspace_id,
                        op_id: req.op_id,
                        expected_layout_rev: latest.layout_rev,
                        operation: WorkspaceOp::SplitBlock {
                            anchor: if latest.root.is_none() {
                                None
                            } else {
                                req.anchor
                                    .filter(|a| latest.blocks.contains_key(a))
                                    .or_else(|| latest.blocks.keys().next().copied())
                            },
                            new_block_id: req.new_block_id,
                            block: req.block.clone(),
                            axis: req.axis,
                            first: req.first,
                        },
                    },
                }
            };
            if let Err(reason) = submit_with_rebase(session, build, events) {
                return Ok(Flow::Reconnect(reason));
            }
        }
        match session.client.next(EVENT_PUMP_TIMEOUT) {
            Ok(Some(PushNotice::WorkspaceEvent(WorkspaceEvent::LayoutUpdated { layout }))) => {
                if layout.layout_rev > session.latest.layout_rev {
                    session.latest = layout.clone();
                    if send_event(events, Event::Updated(layout)).is_err() {
                        return Ok(Flow::Done);
                    }
                }
            }
            Ok(_) => {}
            Err(error) => return Ok(Flow::Reconnect(format!("{error:#}"))),
        }
    }
}

/// Submits one mutation (built against the freshest layout so splits can
/// re-resolve anchors) with up to [`MAX_REBASE_ATTEMPTS`] conflict rebases,
/// then converges `latest` to an authoritative snapshot. Returns the disconnect
/// reason when the connection itself broke; such ops stay in `in_flight` and
/// are reconciled after reconnect instead of being replayed.
fn submit_with_rebase(
    session: &mut Session,
    mut build: impl FnMut(&WorkspaceLayout) -> WorkspaceMutation,
    events: &SyncSender<Event>,
) -> std::result::Result<(), String> {
    let initial = build(&session.latest);
    let mut op_id = initial.op_id;
    session.in_flight.push((op_id, initial));

    let mut attempt = 0;
    loop {
        let mut mutation = build(&session.latest);
        mutation.op_id = op_id;
        mutation.expected_layout_rev = session.latest.layout_rev;
        match session.client.mutate_workspace(mutation) {
            Ok(receipt) => match receipt.outcome {
                ReceiptOutcome::Applied
                | ReceiptOutcome::Invalid { .. }
                | ReceiptOutcome::Unknown
                | ReceiptOutcome::OpIdReused => {
                    return settle(session, op_id, events);
                }
                ReceiptOutcome::Conflict { .. } => {
                    attempt += 1;
                    if attempt >= MAX_REBASE_ATTEMPTS {
                        return settle(session, op_id, events);
                    }
                    let latest = session
                        .client
                        .workspace_snapshot(session.latest.workspace_id)
                        .map_err(|error| format!("{error:#}"))?;
                    if latest.layout_rev > session.latest.layout_rev {
                        session.latest = latest;
                    }
                    // The server recorded the conflicted op_id against the old
                    // expected_layout_rev binding, so rebasing onto the newer
                    // snapshot requires a fresh op_id to avoid OpIdReused.
                    let prev_op_id = op_id;
                    op_id = Uuid::new_v4();
                    let mut rebased = build(&session.latest);
                    rebased.op_id = op_id;
                    rebased.expected_layout_rev = session.latest.layout_rev;
                    session.in_flight.retain(|(id, _)| *id != prev_op_id);
                    session.in_flight.push((op_id, rebased));
                }
            },
            Err(error) => return Err(format!("{error:#}")),
        }
    }
}

/// Fetches the authoritative snapshot after a terminal receipt outcome and
/// confirms the in-flight op.
fn settle(
    session: &mut Session,
    op_id: Uuid,
    events: &SyncSender<Event>,
) -> std::result::Result<(), String> {
    session.in_flight.retain(|(id, _)| *id != op_id);
    let latest = session
        .client
        .workspace_snapshot(session.latest.workspace_id)
        .map_err(|error| format!("{error:#}"))?;
    if latest.layout_rev >= session.latest.layout_rev {
        session.latest = latest.clone();
        send_event(events, Event::Updated(latest))
            .map_err(|_| "roaming workspace UI is gone".to_owned())?;
    }
    Ok(())
}

/// Sleeps `duration` unless the tab closes first. Returns `true` when the
/// actor should stop.
fn sleep_or_closed(closed: &AtomicBool, duration: Duration) -> bool {
    // Polling with short slices keeps close latency low while still backing
    // off connection retries.
    let deadline = std::time::Instant::now() + duration;
    loop {
        if closed.load(Ordering::Acquire) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

/// Sleeps one backoff slice, then returns the doubled (capped) backoff for
/// the next attempt, or `None` when the tab closed and the actor must stop.
fn backoff_or_stop(closed: &AtomicBool, backoff: Duration) -> Option<Duration> {
    if sleep_or_closed(closed, backoff) {
        None
    } else {
        Some((backoff + backoff).min(MAX_BACKOFF))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use lyrel_client::PushClient;
    use lyrel_wire::terminal::{ManagedSsh, SshHost};
    use lyrel_wire::workspace::{Block, UnknownBlock, WorkspaceMutation, WorkspaceOp};

    use super::*;

    struct LiveRuntime {
        child: Child,
    }

    impl LiveRuntime {
        fn start(state: &Path) -> Self {
            let bin = runtime_binary();
            let mut cmd = Command::new(&bin);
            cmd.arg(state)
                .env(
                    lyrel_foundation::runtime_helpers::ENV_RUNTIME_HOST_ID,
                    "roaming-actor-test-host",
                )
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut child = cmd
                .spawn()
                .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));
            // A previously killed runtime may leave a stale endpoint file
            // behind, so wait for an actual connectable push endpoint.
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Ok(Some(status)) = child.try_wait() {
                    panic!("lyrel-runtime exited prematurely with {status}");
                }
                if PushClient::connect(state).is_ok() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for lyrel-runtime endpoint in {}",
                    state.display()
                );
                std::thread::sleep(Duration::from_millis(25));
            }
            Self { child }
        }

        fn kill(mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Drop for LiveRuntime {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn runtime_binary() -> PathBuf {
        let dir = lyrel_test_support::sibling_bins::ensure_sibling_bins(&["lyrel-runtime"]);
        dir.join(format!("lyrel-runtime{}", std::env::consts::EXE_SUFFIX))
    }

    fn recv_event(rx: &Receiver<Event>, timeout: Duration) -> Event {
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(event) => return event,
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for a roaming event"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => panic!("roaming event channel closed"),
            }
        }
    }

    /// Receives events until `predicate` accepts one, skipping others.
    fn recv_until(
        rx: &Receiver<Event>,
        timeout: Duration,
        predicate: impl Fn(&Event) -> bool,
    ) -> Event {
        let deadline = Instant::now() + timeout;
        loop {
            let event = recv_event(rx, deadline.saturating_duration_since(Instant::now()));
            if predicate(&event) {
                return event;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a matching roaming event"
            );
        }
    }

    fn unknown_block() -> Block {
        Block::Unknown(UnknownBlock {
            kind: "core.unknown".into(),
            raw_payload: "{}".into(),
        })
    }

    fn split_mutation(
        workspace_id: Uuid,
        new_block_id: Uuid,
        anchor: Option<Uuid>,
        rev: u64,
    ) -> WorkspaceMutation {
        WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: rev,
            operation: WorkspaceOp::SplitBlock {
                anchor,
                new_block_id,
                block: unknown_block(),
                axis: Axis::Horizontal,
                first: false,
            },
        }
    }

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

    #[test]
    fn local_submit_returns_immediately_and_layout_events_arrive() {
        let sandbox = tempfile::tempdir().unwrap();
        let state = sandbox.path().join("state");
        let runtime = LiveRuntime::start(&state);

        let workspace_id = Uuid::new_v4();
        let (handle, events) = start(Route::Local, state.clone(), workspace_id);
        match recv_event(&events, Duration::from_secs(15)) {
            Event::Hydrated(layout) => {
                assert_eq!(layout.workspace_id, workspace_id);
                assert!(layout.root.is_none());
            }
            other => panic!("expected Hydrated, got {other:?}"),
        }

        // Submission returns immediately; the applied layout arrives asynchronously.
        let block = Uuid::new_v4();
        handle
            .submit(split_mutation(workspace_id, block, None, 0))
            .expect("submit must not block on IPC");
        let updated = recv_until(
            &events,
            Duration::from_secs(15),
            |event| matches!(event, Event::Updated(l) if l.blocks.contains_key(&block)),
        );
        match updated {
            Event::Updated(layout) => assert_eq!(layout.layout_rev, 1),
            _ => unreachable!(),
        }

        // The mutation is authoritative on the runtime.
        let mut direct = PushClient::connect(&state).unwrap();
        assert!(
            direct
                .workspace_snapshot(workspace_id)
                .unwrap()
                .blocks
                .contains_key(&block)
        );

        drop(handle);
        drop(events);
        runtime.kill();
    }

    #[test]
    fn runtime_restart_reconnects_and_converges_to_authoritative_snapshot() {
        let sandbox = tempfile::tempdir().unwrap();
        let state = sandbox.path().join("state");
        let runtime = LiveRuntime::start(&state);

        let workspace_id = Uuid::new_v4();
        let (handle, events) = start(Route::Local, state.clone(), workspace_id);
        recv_until(&events, Duration::from_secs(15), |event| {
            matches!(event, Event::Hydrated(_))
        });

        let block_a = Uuid::new_v4();
        handle
            .submit(split_mutation(workspace_id, block_a, None, 0))
            .unwrap();
        recv_until(
            &events,
            Duration::from_secs(15),
            |event| matches!(event, Event::Updated(l) if l.blocks.contains_key(&block_a)),
        );
        wait_persisted_rev(&state, workspace_id, 1);

        // Abrupt runtime loss (no graceful drain).
        runtime.kill();
        recv_until(&events, Duration::from_secs(15), |event| {
            matches!(event, Event::Disconnected(_))
        });

        // The runtime comes back and another device applies a newer change.
        let _runtime2 = LiveRuntime::start(&state);
        let mut other = PushClient::connect(&state).unwrap();
        let snap = other.workspace_snapshot(workspace_id).unwrap();
        let block_b = Uuid::new_v4();
        let receipt = other
            .mutate_workspace(split_mutation(
                workspace_id,
                block_b,
                Some(block_a),
                snap.layout_rev,
            ))
            .unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);

        // The actor reconnects, reconciles, and converges strictly to the
        // authoritative snapshot without replaying anything. Its resubscribe
        // races the other device's mutation: the first Resynced may carry the
        // pre-mutation snapshot (block_a only), with the authoritative rev2
        // delivered afterwards as a streamed LayoutUpdated. Wait for both
        // milestones event-driven instead of assuming one snapshot carries
        // both blocks.
        let resynced = recv_until(&events, Duration::from_secs(30), |event| {
            matches!(event, Event::Resynced { .. })
        });
        let converged = match resynced {
            Event::Resynced {
                layout,
                dropped_offline,
            } => {
                assert_eq!(
                    dropped_offline, 0,
                    "the confirmed split was settled via workspace_receipt, not dropped"
                );
                layout
            }
            _ => unreachable!(),
        };
        if !(converged.blocks.contains_key(&block_a) && converged.blocks.contains_key(&block_b)) {
            recv_until(&events, Duration::from_secs(30), |event| match event {
                Event::Resynced { layout, .. } | Event::Updated(layout) => {
                    layout.blocks.contains_key(&block_a) && layout.blocks.contains_key(&block_b)
                }
                _ => false,
            });
        }

        drop(handle);
        drop(events);
    }

    #[test]
    fn undelivered_offline_mutation_is_dropped_without_replay() {
        let sandbox = tempfile::tempdir().unwrap();
        let state = sandbox.path().join("state");
        let runtime = LiveRuntime::start(&state);

        let workspace_id = Uuid::new_v4();
        let (handle, events) = start(Route::Local, state.clone(), workspace_id);
        recv_until(&events, Duration::from_secs(15), |event| {
            matches!(event, Event::Hydrated(_))
        });

        runtime.kill();
        recv_until(&events, Duration::from_secs(15), |event| {
            matches!(event, Event::Disconnected(_))
        });

        // A mutation queued while the runtime is down must be accepted
        // immediately but never replayed after reconnect.
        let offline_block = Uuid::new_v4();
        let started = Instant::now();
        handle
            .submit(split_mutation(workspace_id, offline_block, None, 0))
            .expect("offline submit must still return immediately");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "submission blocked on IPC: {:?}",
            started.elapsed()
        );

        let _runtime2 = LiveRuntime::start(&state);
        let resynced = recv_until(&events, Duration::from_secs(30), |event| {
            matches!(event, Event::Resynced { .. })
        });
        match resynced {
            Event::Resynced {
                layout,
                dropped_offline,
            } => {
                assert_eq!(
                    dropped_offline, 1,
                    "the undelivered offline mutation must be reported as dropped"
                );
                assert!(
                    !layout.blocks.contains_key(&offline_block),
                    "offline mutation must not appear in the converged layout"
                );
            }
            _ => unreachable!(),
        }

        // The runtime's own authority agrees: nothing was applied.
        let mut direct = PushClient::connect(&state).unwrap();
        assert!(
            direct
                .workspace_snapshot(workspace_id)
                .unwrap()
                .blocks
                .is_empty()
        );

        drop(handle);
        drop(events);
    }

    #[test]
    fn managed_route_never_leaks_mutations_into_the_local_runtime() {
        let sandbox = tempfile::tempdir().unwrap();
        let local_state = sandbox.path().join("local-state");
        let runtime = LiveRuntime::start(&local_state);

        // An unreachable managed host: the transport fails fast, but the actor
        // must not fall back to the local runtime as workspace authority.
        let spec = ManagedSsh {
            host: SshHost {
                host: "127.0.0.1".into(),
                port: 1,
                user: "nobody".into(),
                identity: sandbox.path().join("missing-identity"),
                known_hosts: sandbox.path().join("missing-known-hosts"),
                passphrase: None,
                password: None,
            },
            runtime: "/nonexistent/lyrel-runtime".into(),
            state: "/nonexistent/state".into(),
        };
        let workspace_id = Uuid::new_v4();
        let (handle, events) = start(Route::Managed(spec), local_state.clone(), workspace_id);
        recv_until(&events, Duration::from_secs(45), |event| {
            matches!(event, Event::Disconnected(_) | Event::Error(_))
        });

        // A queued mutation must not reach the local runtime either.
        let leaked = Uuid::new_v4();
        let _ = handle.submit(split_mutation(workspace_id, leaked, None, 0));
        std::thread::sleep(Duration::from_millis(300));

        let mut direct = PushClient::connect(&local_state).unwrap();
        assert!(
            direct.list_workspaces().unwrap().is_empty(),
            "managed workspace must never be written to the local runtime"
        );
        assert!(
            !local_state
                .join(format!("workspace-{workspace_id}.json"))
                .exists(),
            "no workspace file may appear in the local state dir"
        );

        drop(handle);
        drop(events);
        runtime.kill();
    }

    #[test]
    fn conflict_rebase_uses_fresh_op_id_and_applies_mutation() {
        let sandbox = tempfile::tempdir().unwrap();
        let state = sandbox.path().join("state");
        let runtime = LiveRuntime::start(&state);

        let workspace_id = Uuid::new_v4();
        let mut client = PushClient::connect(&state).unwrap();
        let mut other = PushClient::connect(&state).unwrap();

        // Seed rev=1 with block_a so both clients see a non-empty layout.
        let block_a = Uuid::new_v4();
        let r1 = other
            .mutate_workspace(split_mutation(workspace_id, block_a, None, 0))
            .unwrap();
        assert_eq!(r1.outcome, ReceiptOutcome::Applied);
        let stale_snapshot = client.workspace_snapshot(workspace_id).unwrap();
        assert_eq!(stale_snapshot.layout_rev, 1);

        // Advance the server to rev=2 behind `session`'s back so the first
        // attempt inside `submit_with_rebase` deterministically hits Conflict.
        let block_b = Uuid::new_v4();
        let r2 = other
            .mutate_workspace(split_mutation(workspace_id, block_b, Some(block_a), 1))
            .unwrap();
        assert_eq!(r2.outcome, ReceiptOutcome::Applied);

        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let mut session = Session {
            client,
            latest: stale_snapshot,
            in_flight: Vec::new(),
        };
        let block_c = Uuid::new_v4();
        let original_op_id = Uuid::new_v4();
        submit_with_rebase(
            &mut session,
            |latest| WorkspaceMutation {
                workspace_id,
                op_id: original_op_id,
                expected_layout_rev: latest.layout_rev,
                operation: WorkspaceOp::SplitBlock {
                    anchor: Some(block_a),
                    new_block_id: block_c,
                    block: unknown_block(),
                    axis: Axis::Vertical,
                    first: false,
                },
            },
            &tx,
        )
        .expect("rebased submit must succeed");

        assert!(session.in_flight.is_empty());
        assert!(
            session.latest.blocks.contains_key(&block_b)
                && session.latest.blocks.contains_key(&block_c),
            "rebased mutation must apply on top of the concurrent change instead of hitting OpIdReused"
        );
        assert_eq!(session.latest.layout_rev, 3);
        let event = recv_event(&rx, Duration::from_secs(5));
        assert!(matches!(event, Event::Updated(layout) if layout.blocks.contains_key(&block_c)));

        let server = other.workspace_snapshot(workspace_id).unwrap();
        assert!(server.blocks.contains_key(&block_c));
        assert_eq!(server.layout_rev, 3);

        runtime.kill();
    }
}

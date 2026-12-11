//! Host-owned workspace and Block layout authority (ADR-0009).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use lyrel_wire::workspace::{
    BlockId, DEFAULT_SPLIT_RATIO_BPS, HostId, LayoutNode, OpReceipt, ReceiptOutcome,
    WORKSPACE_CLOSED_TOMBSTONE_LIMIT, WORKSPACE_MAX_BLOCKS, WORKSPACE_RECEIPT_LIMIT,
    WORKSPACE_RECEIPT_TTL_SECONDS, WorkspaceId, WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
    WorkspaceRequest, WorkspaceResponse, WorkspaceSummary,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::store;

const HOST_IDENTITY_FILE: &str = "workspace-host-v1.json";
const WORKSPACE_FORMAT_V1: u32 = 1;

#[derive(Serialize, Deserialize)]
struct HostIdentity {
    host_id: HostId,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredReceipt {
    op_id: Uuid,
    at: u64,
    receipt: OpReceipt,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredWorkspace {
    format: u32,
    layout: WorkspaceLayout,
    /// Replay guard for currently active Blocks only. Closed ids move to the
    /// bounded `closed_block_tombstones` queue so this set stays flat (#652).
    used_block_ids: BTreeSet<BlockId>,
    /// Bounded FIFO of recently closed Block ids (non-reusable while retained).
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    closed_block_tombstones: VecDeque<BlockId>,
    receipts: VecDeque<StoredReceipt>,
    seen: BTreeMap<Uuid, [u8; 32]>,
    /// Insertion order of `seen`, aligned 1:1 with `receipts` so TTL/cap
    /// eviction drops idempotency entries together with their receipts.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    seen_order: VecDeque<Uuid>,
}

impl StoredWorkspace {
    fn empty(workspace_id: WorkspaceId, owner_host: HostId) -> Self {
        Self {
            format: WORKSPACE_FORMAT_V1,
            layout: WorkspaceLayout {
                workspace_id,
                owner_host,
                layout_rev: 0,
                root: None,
                blocks: BTreeMap::new(),
            },
            used_block_ids: BTreeSet::new(),
            closed_block_tombstones: VecDeque::new(),
            receipts: VecDeque::new(),
            seen: BTreeMap::new(),
            seen_order: VecDeque::new(),
        }
    }
}

const WORKSPACE_EVENT_HISTORY_LIMIT: usize = 64;

/// One full-snapshot disk write awaiting the sequential persistence writer.
/// Every entry supersedes earlier entries for the same workspace, which is
/// what allows bursty `ResizeSplit` writes to coalesce.
struct PendingWrite {
    workspace_id: WorkspaceId,
    coalesce: bool,
    stored: StoredWorkspace,
}

#[derive(Default)]
struct PendingWrites {
    queue: Mutex<VecDeque<PendingWrite>>,
    wake: Condvar,
    stop: AtomicBool,
}

pub(crate) struct Workspaces {
    host_id: HostId,
    entries: HashMap<WorkspaceId, StoredWorkspace>,
    revision_seq: u64,
    history: VecDeque<(u64, WorkspaceLayout)>,
    pending: Arc<PendingWrites>,
    writer: Option<std::thread::JoinHandle<()>>,
}

impl Workspaces {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        let host_id = if let Ok(env_id) =
            std::env::var(lyrel_foundation::runtime_helpers::ENV_RUNTIME_HOST_ID)
            && !env_id.trim().is_empty()
        {
            env_id
        } else if let Some(stored) = store::read::<HostIdentity>(root, HOST_IDENTITY_FILE)? {
            stored.host_id
        } else {
            let generated = format!("host-{}", Uuid::new_v4());
            store::write(
                root,
                HOST_IDENTITY_FILE,
                &HostIdentity {
                    host_id: generated.clone(),
                },
            )?;
            generated
        };

        let mut entries = HashMap::new();
        for entry in std::fs::read_dir(root)?.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(id_str) = name
                .strip_prefix("workspace-")
                .and_then(|rest| rest.strip_suffix(".json"))
            else {
                continue;
            };
            let Ok(workspace_id) = Uuid::parse_str(id_str) else {
                continue;
            };
            if let Some(mut stored) = store::read::<StoredWorkspace>(root, name)?
                && stored.format == WORKSPACE_FORMAT_V1
                && stored.layout.workspace_id == workspace_id
            {
                migrate_bounded_state(&mut stored);
                entries.insert(workspace_id, stored);
            }
        }

        let pending = Arc::new(PendingWrites::default());
        let writer = spawn_persistence_writer(root.to_path_buf(), Arc::clone(&pending));

        Ok(Self {
            host_id,
            entries,
            revision_seq: 0,
            history: VecDeque::new(),
            pending,
            writer: Some(writer),
        })
    }

    /// Drains the sequential persistence writer on graceful shutdown so no
    /// acknowledged mutation is lost when the daemon exits.
    pub(crate) fn shutdown(&mut self) {
        self.pending.stop.store(true, Ordering::Release);
        self.pending.wake.notify_all();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }

    fn enqueue_write(&self, workspace_id: WorkspaceId, coalesce: bool, stored: StoredWorkspace) {
        let mut queue = self.pending.queue.lock().unwrap();
        queue.push_back(PendingWrite {
            workspace_id,
            coalesce,
            stored,
        });
        self.pending.wake.notify_one();
    }

    pub(crate) fn subscribe(&self, workspace_id: WorkspaceId) -> (u64, WorkspaceLayout) {
        (self.revision_seq, self.snapshot(workspace_id))
    }

    pub(crate) fn changes_since(
        &self,
        subscribed: &HashMap<WorkspaceId, u64>,
        after_seq: u64,
    ) -> (u64, Vec<WorkspaceLayout>) {
        if after_seq >= self.revision_seq {
            return (self.revision_seq, Vec::new());
        }
        let mut updates = Vec::new();
        let can_replay = self
            .history
            .front()
            .is_some_and(|(first_seq, _)| *first_seq <= after_seq + 1);
        if can_replay {
            for (seq, layout) in &self.history {
                if *seq <= after_seq {
                    continue;
                }
                if let Some(&last_rev) = subscribed.get(&layout.workspace_id)
                    && layout.layout_rev > last_rev
                {
                    updates.push(layout.clone());
                }
            }
        } else {
            for (&workspace_id, &last_rev) in subscribed {
                let layout = self.snapshot(workspace_id);
                if layout.layout_rev > last_rev {
                    updates.push(layout);
                }
            }
        }
        (self.revision_seq, updates)
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.host_id
    }

    pub(crate) fn has_diff_block(&self, block_id: BlockId) -> bool {
        self.entries.values().any(|stored| {
            matches!(
                stored.layout.blocks.get(&block_id),
                Some(lyrel_wire::workspace::Block::Diff(_))
            )
        })
    }

    /// Populates `AgentHub` with all persisted `Block::Terminal` bindings.
    pub(crate) fn sync_bindings(&self, agent: &crate::agent::AgentHub) {
        for (workspace_id, stored) in &self.entries {
            for (block_id, block) in &stored.layout.blocks {
                if let lyrel_wire::workspace::Block::Terminal { terminal } = block {
                    agent.bind_terminal_block(*workspace_id, *block_id, *terminal);
                }
            }
        }
    }

    pub(crate) fn handle(
        &mut self,
        request: WorkspaceRequest,
        agent: &crate::agent::AgentHub,
    ) -> Result<WorkspaceResponse> {
        match request {
            WorkspaceRequest::List => Ok(WorkspaceResponse::Listed {
                workspaces: self.list(),
            }),
            WorkspaceRequest::Snapshot { workspace_id } => Ok(WorkspaceResponse::Snapshot {
                layout: self.snapshot(workspace_id),
            }),
            WorkspaceRequest::Mutate { mutation } => {
                let workspace_id = mutation.workspace_id;
                let op = mutation.operation.clone();
                let receipt = self.mutate(mutation)?;
                if receipt.outcome == ReceiptOutcome::Applied {
                    match op {
                        WorkspaceOp::SplitBlock {
                            new_block_id,
                            block: lyrel_wire::workspace::Block::Terminal { terminal },
                            ..
                        } => {
                            agent.bind_terminal_block(workspace_id, new_block_id, terminal);
                        }
                        WorkspaceOp::CloseBlockLeaf { block_id } => {
                            agent.on_block_closed(block_id, "workspace block closed".into());
                        }
                        _ => {}
                    }
                    self.revision_seq += 1;
                    self.history
                        .push_back((self.revision_seq, self.snapshot(workspace_id)));
                    while self.history.len() > WORKSPACE_EVENT_HISTORY_LIMIT {
                        self.history.pop_front();
                    }
                }
                Ok(WorkspaceResponse::Receipt { receipt })
            }
            WorkspaceRequest::GetReceipt {
                workspace_id,
                op_id,
            } => Ok(WorkspaceResponse::ReceiptLookup {
                receipt: self.get_receipt(workspace_id, op_id),
            }),
        }
    }

    pub(crate) fn list(&self) -> Vec<WorkspaceSummary> {
        let mut out: Vec<WorkspaceSummary> = self
            .entries
            .values()
            .map(|stored| WorkspaceSummary {
                workspace_id: stored.layout.workspace_id,
                owner_host: stored.layout.owner_host.clone(),
                layout_rev: stored.layout.layout_rev,
                block_count: stored.layout.blocks.len(),
            })
            .collect();
        out.sort_by_key(|summary| summary.workspace_id);
        out
    }

    fn snapshot(&self, workspace_id: WorkspaceId) -> WorkspaceLayout {
        self.entries
            .get(&workspace_id)
            .map(|stored| stored.layout.clone())
            .unwrap_or_else(|| WorkspaceLayout {
                workspace_id,
                owner_host: self.host_id.clone(),
                layout_rev: 0,
                root: None,
                blocks: BTreeMap::new(),
            })
    }

    fn get_receipt(&self, workspace_id: WorkspaceId, op_id: Uuid) -> Option<OpReceipt> {
        let stored = self.entries.get(&workspace_id)?;
        let now = unix_now();
        if let Some(entry) = stored.receipts.iter().find(|entry| {
            entry.op_id == op_id && now.saturating_sub(entry.at) < WORKSPACE_RECEIPT_TTL_SECONDS
        }) {
            return Some(entry.receipt.clone());
        }
        if stored.seen.contains_key(&op_id) {
            return Some(OpReceipt {
                op_id,
                workspace_id,
                outcome: ReceiptOutcome::Unknown,
                layout_rev: stored.layout.layout_rev,
            });
        }
        None
    }

    fn mutate(&mut self, mutation: WorkspaceMutation) -> Result<OpReceipt> {
        if self.pending.stop.load(Ordering::Acquire) {
            anyhow::bail!("workspace persistence writer is shut down");
        }
        let workspace_id = mutation.workspace_id;
        let op_id = mutation.op_id;
        let coalesce = matches!(mutation.operation, WorkspaceOp::ResizeSplit { .. });
        let binding: [u8; 32] = Sha256::digest(serde_json::to_vec(&mutation)?).into();
        let now = unix_now();

        let stored = self
            .entries
            .entry(workspace_id)
            .or_insert_with(|| StoredWorkspace::empty(workspace_id, self.host_id.clone()));

        // Align `seen` eviction with the receipt window: every receipt expired
        // by TTL evicts its idempotency entry too, and both are capped together.
        let expired = {
            let before = stored.receipts.len();
            stored
                .receipts
                .retain(|entry| now.saturating_sub(entry.at) < WORKSPACE_RECEIPT_TTL_SECONDS);
            before - stored.receipts.len()
        };
        for _ in 0..expired {
            if let Some(id) = stored.seen_order.pop_front() {
                stored.seen.remove(&id);
            }
        }

        if let Some(previous) = stored.seen.get(&op_id) {
            if previous != &binding {
                return Ok(OpReceipt {
                    op_id,
                    workspace_id,
                    outcome: ReceiptOutcome::OpIdReused,
                    layout_rev: stored.layout.layout_rev,
                });
            }
            return Ok(stored
                .receipts
                .iter()
                .find(|entry| entry.op_id == op_id)
                .map(|entry| entry.receipt.clone())
                .unwrap_or_else(|| OpReceipt {
                    op_id,
                    workspace_id,
                    outcome: ReceiptOutcome::Unknown,
                    layout_rev: stored.layout.layout_rev,
                }));
        }

        let is_optimistic_block_update =
            matches!(mutation.operation, WorkspaceOp::UpdateBlock { .. });
        let outcome = if !is_optimistic_block_update
            && mutation.expected_layout_rev != stored.layout.layout_rev
        {
            ReceiptOutcome::Conflict {
                current_layout_rev: stored.layout.layout_rev,
            }
        } else {
            match apply_op(
                &mut stored.layout,
                &mut stored.used_block_ids,
                &mut stored.closed_block_tombstones,
                mutation.operation,
            ) {
                Ok(()) => {
                    stored.layout.layout_rev =
                        stored.layout.layout_rev.checked_add(1).ok_or_else(|| {
                            anyhow::anyhow!("workspace layout revision exhausted")
                        })?;
                    ReceiptOutcome::Applied
                }
                Err(ApplyOpError::Conflict) => ReceiptOutcome::Conflict {
                    current_layout_rev: stored.layout.layout_rev,
                },
                Err(ApplyOpError::Invalid(reason)) => ReceiptOutcome::Invalid { reason },
            }
        };

        let receipt = OpReceipt {
            op_id,
            workspace_id,
            outcome,
            layout_rev: stored.layout.layout_rev,
        };
        stored.seen.insert(op_id, binding);
        stored.seen_order.push_back(op_id);
        while stored.seen.len() > WORKSPACE_RECEIPT_LIMIT
            && let Some(id) = stored.seen_order.pop_front()
        {
            stored.seen.remove(&id);
        }
        stored.receipts.push_back(StoredReceipt {
            op_id,
            at: now,
            receipt: receipt.clone(),
        });
        while stored.receipts.len() > WORKSPACE_RECEIPT_LIMIT {
            stored.receipts.pop_front();
        }

        // Persistence moved off the global workspace lock (#652): the mutation
        // is already authoritative in memory; the sequential writer serializes,
        // fsyncs, and coalesces bursts outside this lock.
        let snapshot = stored.clone();
        self.enqueue_write(workspace_id, coalesce, snapshot);
        Ok(receipt)
    }
}

enum ApplyOpError {
    Conflict,
    Invalid(String),
}

fn apply_op(
    layout: &mut WorkspaceLayout,
    used_block_ids: &mut BTreeSet<BlockId>,
    closed_block_tombstones: &mut VecDeque<BlockId>,
    operation: WorkspaceOp,
) -> std::result::Result<(), ApplyOpError> {
    match operation {
        WorkspaceOp::SplitBlock {
            anchor,
            new_block_id,
            block,
            axis,
            first,
        } => {
            if used_block_ids.contains(&new_block_id)
                || layout.blocks.contains_key(&new_block_id)
                || closed_block_tombstones.contains(&new_block_id)
            {
                return Err(ApplyOpError::Invalid(
                    "BlockId is non-reusable and already used".into(),
                ));
            }
            if layout.blocks.len() >= WORKSPACE_MAX_BLOCKS {
                return Err(ApplyOpError::Invalid(
                    "workspace block limit reached".into(),
                ));
            }
            match (anchor, &mut layout.root) {
                (None, None) => {
                    layout.root = Some(LayoutNode::Leaf {
                        block_id: new_block_id,
                    });
                }
                (Some(anchor_id), Some(root)) => {
                    if !root.split_leaf(
                        anchor_id,
                        new_block_id,
                        axis,
                        DEFAULT_SPLIT_RATIO_BPS,
                        first,
                    ) {
                        return Err(ApplyOpError::Invalid(
                            "anchor block not found in workspace layout".into(),
                        ));
                    }
                }
                (None, Some(_)) => {
                    return Err(ApplyOpError::Invalid(
                        "anchor is required when workspace already has blocks".into(),
                    ));
                }
                (Some(_), None) => {
                    return Err(ApplyOpError::Invalid(
                        "cannot split an anchor in an empty workspace".into(),
                    ));
                }
            }
            used_block_ids.insert(new_block_id);
            layout.blocks.insert(new_block_id, block);
            Ok(())
        }
        WorkspaceOp::MoveBlock {
            block_id,
            anchor,
            axis,
            first,
        } => {
            let Some(root) = &mut layout.root else {
                return Err(ApplyOpError::Invalid("workspace layout is empty".into()));
            };
            if block_id == anchor {
                return Err(ApplyOpError::Invalid(
                    "cannot move a block onto itself".into(),
                ));
            }
            if !root.contains(block_id) || !root.contains(anchor) {
                return Err(ApplyOpError::Invalid(
                    "block or anchor not found in workspace layout".into(),
                ));
            }
            root.remove_leaf(block_id);
            if !root.split_leaf(anchor, block_id, axis, DEFAULT_SPLIT_RATIO_BPS, first) {
                return Err(ApplyOpError::Invalid(
                    "failed to re-attach moved block".into(),
                ));
            }
            Ok(())
        }
        WorkspaceOp::CloseBlockLeaf { block_id } => {
            let Some(root) = &mut layout.root else {
                return Err(ApplyOpError::Invalid("workspace layout is empty".into()));
            };
            match root.remove_leaf(block_id) {
                Some(false) => {
                    return Err(ApplyOpError::Invalid(
                        "block not found in workspace layout".into(),
                    ));
                }
                Some(true) => {}
                None => layout.root = None,
            }
            layout.blocks.remove(&block_id);
            // Retired ids stay non-reusable while their tombstone is retained.
            used_block_ids.remove(&block_id);
            closed_block_tombstones.push_back(block_id);
            while closed_block_tombstones.len() > WORKSPACE_CLOSED_TOMBSTONE_LIMIT {
                closed_block_tombstones.pop_front();
            }
            Ok(())
        }
        WorkspaceOp::UpdateBlock {
            block_id,
            expected_block_rev,
            mut block,
        } => {
            let Some(existing) = layout.blocks.get(&block_id) else {
                return Err(ApplyOpError::Invalid(
                    "block not found in workspace layout".into(),
                ));
            };
            if existing.is_terminal() || block.is_terminal() {
                return Err(ApplyOpError::Invalid(
                    "terminal blocks use single-controller semantics and cannot be optimistically replaced via update_block".into(),
                ));
            }
            let current_rev = existing.block_rev();
            if let Some(expected) = expected_block_rev
                && expected != current_rev
            {
                return Err(ApplyOpError::Conflict);
            }
            let next_rev = current_rev.saturating_add(1);
            if block.block_rev() <= current_rev {
                block.set_block_rev(next_rev);
            }
            layout.blocks.insert(block_id, block);
            Ok(())
        }
        WorkspaceOp::ResizeSplit { path, ratio_bps } => {
            let Some(root) = &mut layout.root else {
                return Err(ApplyOpError::Invalid("workspace layout is empty".into()));
            };
            if !root.set_split_ratio(&path, ratio_bps) {
                return Err(ApplyOpError::Invalid(
                    "split path does not resolve to a split node".into(),
                ));
            }
            Ok(())
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Migrates a persisted workspace written before the #652 bounds to the new
/// bounded shape: `used_block_ids` shrinks to the active Block set with recent
/// closes becoming the bounded tombstone queue, and `seen_order` is rebuilt
/// from the insertion-ordered receipts so aligned eviction can resume.
fn migrate_bounded_state(stored: &mut StoredWorkspace) {
    let active: BTreeSet<BlockId> = stored.layout.blocks.keys().copied().collect();
    if stored.used_block_ids != active {
        let retired: Vec<BlockId> = stored.used_block_ids.difference(&active).copied().collect();
        let keep = retired
            .len()
            .saturating_sub(WORKSPACE_CLOSED_TOMBSTONE_LIMIT);
        stored.closed_block_tombstones = retired[keep..].iter().copied().collect();
        stored.used_block_ids = active;
    }
    if stored.seen_order.len() != stored.seen.len() {
        let retained: HashSet<Uuid> = stored.receipts.iter().map(|entry| entry.op_id).collect();
        stored.seen.retain(|op_id, _| retained.contains(op_id));
        stored.seen_order = stored.receipts.iter().map(|entry| entry.op_id).collect();
    }
}

/// Runs the sequential workspace persistence writer: a single background
/// thread that owns all serialized writes/`fsync`s outside the global
/// workspace lock, preserving per-workspace `layout_rev` write order and
/// coalescing superseded bursty `ResizeSplit` snapshots.
fn spawn_persistence_writer(
    root: PathBuf,
    pending: Arc<PendingWrites>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("workspace-persist".into())
        .spawn(move || {
            loop {
                let next = {
                    let mut queue = pending.queue.lock().unwrap();
                    loop {
                        if pending.stop.load(Ordering::Acquire) && queue.is_empty() {
                            return;
                        }
                        if let Some(write) = queue.pop_front() {
                            // Each pending write is a full snapshot, so a queued
                            // ResizeSplit write superseded by a newer write for the
                            // same workspace can be skipped without losing state.
                            if write.coalesce
                                && queue
                                    .iter()
                                    .any(|later| later.workspace_id == write.workspace_id)
                            {
                                continue;
                            }
                            break Some(write);
                        }
                        queue = pending.wake.wait(queue).unwrap();
                    }
                };
                let Some(write) = next else { return };
                let filename = format!("workspace-{}.json", write.workspace_id);
                let mut outcome = store::write(&root, &filename, &write.stored);
                for attempt in 1..3 {
                    if outcome.is_ok() {
                        break;
                    }
                    // Transient platform locks (indexers, antivirus) can briefly
                    // reject the atomic rename; memory stays authoritative and the
                    // next enqueued full snapshot self-heals a persistent failure.
                    std::thread::sleep(Duration::from_millis(25 * attempt));
                    outcome = store::write(&root, &filename, &write.stored);
                }
                if let Err(error) = outcome {
                    eprintln!(
                        "lyrel-runtime: persisting workspace {} failed: {error:#}",
                        write.workspace_id
                    );
                }
            }
        })
        .expect("spawn workspace persistence writer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_wire::workspace::{Axis, Block, UnknownBlock};

    #[test]
    fn mutate_after_shutdown_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut workspaces = Workspaces::load(dir.path()).unwrap();
        workspaces.shutdown();

        let err = workspaces
            .mutate(WorkspaceMutation {
                workspace_id: Uuid::new_v4(),
                op_id: Uuid::new_v4(),
                expected_layout_rev: 0,
                operation: WorkspaceOp::SplitBlock {
                    anchor: None,
                    new_block_id: Uuid::new_v4(),
                    block: Block::Unknown(UnknownBlock {
                        kind: "core.unknown".into(),
                        raw_payload: "{}".into(),
                    }),
                    axis: Axis::Horizontal,
                    first: false,
                },
            })
            .expect_err("mutating after shutdown must fail");
        assert!(
            format!("{err:#}").contains("shut down"),
            "unexpected error: {err:#}"
        );
    }
}

//! M3c Agent Orchestration core in `lyrel-runtime`:
//! - Per-Block bounded FIFO Inbox (256 messages / 4 MiB, `dropped_count`, peek/ack/consume,
//!   authenticated sender identity, Holder memory handover, `block_closed` cleanup)
//! - Fail-closed PTY injection authorization (revocable scoped tokens + live controller
//!   confirmation + `draft_wait` output quiescence + alt-screen guard)
//! - Safe draft delivery (`TSP` `features: ["send"]` + `sendable: true`, native editable drafts)
//! - Unified per-Block lifecycle (`osc7501 > hook > osc133`, `(task_gen, source, observed_at,
//!   freshness)` with `Unknown` on disconnect, distinct lifecycle events) & atomic `wait` RPC.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lyrel_wire::agent::{
    BlockActivityState, BlockLifecycleSnapshot, DEFAULT_INBOX_MAX_BYTES,
    DEFAULT_INBOX_MAX_MESSAGES, Freshness, InboxMessage, InboxSnapshot, LifecycleEvent,
    LifecycleEventKind, PtyTokenGrant, PtyTokenScope, SenderIdentity, SignalSource, WaitFilter,
    WaitResult,
};
use lyrel_wire::push::{ProgramState, ProgramStatusSnapshot};
use lyrel_wire::terminal::{Process, Terminal};
use lyrel_wire::workspace::{BlockId, WorkspaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const MAX_LIFECYCLE_EVENTS_PER_BLOCK: usize = 512;
/// Closed-block tombstones stay queryable briefly for concurrent
/// `wait(BlockClosed)` observers, then are reclaimed (#652).
const CLOSED_TOMBSTONE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CLOSED_TOMBSTONES: usize = 256;
/// Lazy `AgentState` maintenance throttle for hot-path entry points.
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(30);
/// Consumed/denied confirmation records and unanswered prompts do not live
/// forever.
const PTY_CONFIRM_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BlockInbox {
    block_id: BlockId,
    next_id: u64,
    dropped_count: u64,
    total_bytes: usize,
    messages: VecDeque<InboxMessage>,
}

impl BlockInbox {
    fn new(block_id: BlockId) -> Self {
        Self {
            block_id,
            next_id: 1,
            dropped_count: 0,
            total_bytes: 0,
            messages: VecDeque::new(),
        }
    }

    fn deliver(
        &mut self,
        sender: SenderIdentity,
        body: String,
        kind: Option<String>,
        metadata: Option<Value>,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<(u64, u64), &'static str> {
        let byte_len = estimate_message_bytes(&body, kind.as_deref(), metadata.as_ref());
        if byte_len > max_bytes {
            return Err("Inbox message exceeds 4 MiB capacity limit");
        }
        while !self.messages.is_empty()
            && (self.messages.len() >= max_messages
                || self.total_bytes.saturating_add(byte_len) > max_bytes)
        {
            if let Some(evicted) = self.messages.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.byte_len);
                self.dropped_count += 1;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.total_bytes = self.total_bytes.saturating_add(byte_len);
        self.messages.push_back(InboxMessage {
            id,
            sender,
            kind,
            body,
            metadata,
            delivered_at: unix_now_ms(),
            byte_len,
        });
        Ok((id, self.dropped_count))
    }

    fn read(&mut self, consume: bool, limit: Option<usize>) -> InboxSnapshot {
        let count = limit.map_or(self.messages.len(), |n| n.min(self.messages.len()));
        let messages = if consume {
            let mut drained = Vec::with_capacity(count);
            for _ in 0..count {
                if let Some(msg) = self.messages.pop_front() {
                    self.total_bytes = self.total_bytes.saturating_sub(msg.byte_len);
                    drained.push(msg);
                }
            }
            drained
        } else {
            self.messages.iter().take(count).cloned().collect()
        };
        InboxSnapshot {
            block_id: self.block_id,
            messages,
            dropped_count: self.dropped_count,
            total_bytes: self.total_bytes,
        }
    }

    fn ack(&mut self, message_ids: &[u64], up_to_id: Option<u64>) -> (usize, usize) {
        let id_set: HashSet<u64> = message_ids.iter().copied().collect();
        let before = self.messages.len();
        self.messages.retain(|msg| {
            let remove = id_set.contains(&msg.id) || up_to_id.is_some_and(|bound| msg.id <= bound);
            if remove {
                self.total_bytes = self.total_bytes.saturating_sub(msg.byte_len);
            }
            !remove
        });
        let acked = before - self.messages.len();
        (acked, self.messages.len())
    }
}

#[derive(Clone, Debug)]
struct StoredPtyToken {
    secret: String,
    scope: PtyTokenScope,
    expires_at: Option<u64>,
    revoked: bool,
}

#[derive(Clone, Debug)]
struct PendingConfirm {
    target_block: BlockId,
    submit: bool,
    approved: Option<bool>,
    consumed: bool,
    created_at: u64,
}

#[derive(Clone, Debug, Default)]
struct EditableDraftState {
    text: String,
    submitted: bool,
}

#[derive(Clone, Debug)]
struct SourceSignal {
    state: BlockActivityState,
    observed_at: u64,
    exit_code: Option<i32>,
    message: Option<String>,
}

#[derive(Clone, Debug)]
struct BlockLifecycle {
    block_id: BlockId,
    state: BlockActivityState,
    task_gen: u64,
    source: SignalSource,
    observed_at: u64,
    freshness: Freshness,
    exit_code: Option<i32>,
    message: Option<String>,
    signals: BTreeMap<u8, (SignalSource, SourceSignal)>,
    cursor: u64,
    events: VecDeque<LifecycleEvent>,
}

impl BlockLifecycle {
    fn new(block_id: BlockId) -> Self {
        Self {
            block_id,
            state: BlockActivityState::Idle,
            task_gen: 0,
            source: SignalSource::Runtime,
            observed_at: unix_now_ms(),
            freshness: Freshness::Fresh,
            exit_code: None,
            message: None,
            signals: BTreeMap::new(),
            cursor: 0,
            events: VecDeque::new(),
        }
    }

    fn snapshot(&self) -> BlockLifecycleSnapshot {
        BlockLifecycleSnapshot {
            block_id: self.block_id,
            state: self.state,
            task_gen: self.task_gen,
            source: self.source,
            observed_at: self.observed_at,
            freshness: self.freshness,
            cursor: self.cursor,
            exit_code: self.exit_code,
            message: self.message.clone(),
        }
    }

    fn push_event(&mut self, source: SignalSource, kind: LifecycleEventKind) -> LifecycleEvent {
        self.cursor += 1;
        let ev = LifecycleEvent {
            cursor: self.cursor,
            block_id: self.block_id,
            task_gen: self.task_gen,
            source,
            observed_at: self.observed_at,
            freshness: self.freshness,
            kind,
        };
        self.events.push_back(ev.clone());
        while self.events.len() > MAX_LIFECYCLE_EVENTS_PER_BLOCK {
            self.events.pop_front();
        }
        ev
    }

    /// Resolves the active state according to `osc7501 > hook > osc133` precedence.
    fn resolve_signal_state(&mut self) {
        if matches!(
            self.state,
            BlockActivityState::Closed
                | BlockActivityState::Hibernated
                | BlockActivityState::Exited
        ) {
            return;
        }
        if let Some((_, (src, sig))) = self.signals.iter().next_back() {
            self.state = sig.state;
            self.source = *src;
            self.observed_at = sig.observed_at;
            self.exit_code = sig.exit_code;
            self.message = sig.message.clone();
        }
    }

    fn record_signal(
        &mut self,
        source: SignalSource,
        state: BlockActivityState,
        exit_code: Option<i32>,
        message: Option<String>,
        turn_completed: bool,
    ) -> Vec<LifecycleEvent> {
        let now = unix_now_ms();
        self.freshness = Freshness::Fresh;
        let rank = source.precedence();
        let prev_top_rank = self.signals.keys().next_back().copied().unwrap_or(0);
        let prev_state = self.state;

        if state == BlockActivityState::Working
            && prev_state != BlockActivityState::Working
            && rank >= prev_top_rank
        {
            self.task_gen += 1;
        }

        self.signals.insert(
            rank,
            (
                source,
                SourceSignal {
                    state,
                    observed_at: now,
                    exit_code,
                    message,
                },
            ),
        );
        self.resolve_signal_state();

        let mut emitted = Vec::new();
        if rank >= prev_top_rank {
            if self.state != prev_state {
                emitted.push(self.push_event(
                    source,
                    LifecycleEventKind::StateChanged {
                        state: self.state,
                        task_gen: self.task_gen,
                        source,
                    },
                ));
            }
            if turn_completed {
                if self.task_gen == 0 {
                    self.task_gen = 1;
                }
                emitted.push(self.push_event(
                    source,
                    LifecycleEventKind::TurnCompleted {
                        task_gen: self.task_gen,
                        source,
                        exit_code,
                    },
                ));
            }
        }
        emitted
    }

    fn events_since(&self, since_cursor: u64, filter: &[WaitFilter]) -> Vec<LifecycleEvent> {
        self.events
            .iter()
            .filter(|ev| ev.cursor > since_cursor)
            .filter(|ev| filter.is_empty() || filter.iter().any(|f| f.matches(&ev.kind)))
            .cloned()
            .collect()
    }
}

struct AgentState {
    inboxes: HashMap<BlockId, BlockInbox>,
    max_messages: usize,
    max_bytes: usize,
    /// Bidirectional binding between workspace Blocks and Next Terminals.
    terminal_to_block: HashMap<Terminal, (WorkspaceId, BlockId)>,
    block_to_terminal: HashMap<BlockId, (WorkspaceId, Terminal)>,
    pty_tokens: HashMap<Uuid, StoredPtyToken>,
    pty_confirms: HashMap<Uuid, PendingConfirm>,
    editable_drafts: HashMap<BlockId, EditableDraftState>,
    lifecycles: HashMap<BlockId, BlockLifecycle>,
    last_maintain_at: Option<u64>,
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            inboxes: HashMap::new(),
            max_messages: DEFAULT_INBOX_MAX_MESSAGES,
            max_bytes: DEFAULT_INBOX_MAX_BYTES,
            terminal_to_block: HashMap::new(),
            block_to_terminal: HashMap::new(),
            pty_tokens: HashMap::new(),
            pty_confirms: HashMap::new(),
            editable_drafts: HashMap::new(),
            lifecycles: HashMap::new(),
            last_maintain_at: None,
        }
    }
}

/// Thread-safe leaf manager owned by `Runtime` for all M3c agent orchestration state.
pub(crate) struct AgentHub {
    state: Mutex<AgentState>,
    wait_cv: Condvar,
}

impl AgentHub {
    pub(crate) fn new() -> Self {
        let mut state = AgentState::default();
        if let Ok(val) = std::env::var("LYREL_INBOX_MAX_MESSAGES")
            && let Ok(parsed) = val.parse::<usize>()
            && parsed > 0
        {
            state.max_messages = parsed;
        }
        if let Ok(val) = std::env::var("LYREL_INBOX_MAX_BYTES")
            && let Ok(parsed) = val.parse::<usize>()
            && parsed > 0
        {
            state.max_bytes = parsed;
        }
        Self {
            state: Mutex::new(state),
            wait_cv: Condvar::new(),
        }
    }

    pub(crate) fn bind_terminal_block(
        &self,
        workspace_id: WorkspaceId,
        block_id: BlockId,
        terminal: Terminal,
    ) {
        let mut state = self.state.lock().unwrap();
        state
            .terminal_to_block
            .insert(terminal, (workspace_id, block_id));
        state
            .block_to_terminal
            .insert(block_id, (workspace_id, terminal));
        let pre_bound = (block_id != terminal.id)
            .then(|| state.lifecycles.remove(&terminal.id))
            .flatten();
        state.lifecycles.entry(block_id).or_insert_with(|| {
            if let Some(mut existing) = pre_bound {
                existing.block_id = block_id;
                for ev in &mut existing.events {
                    ev.block_id = block_id;
                }
                existing
            } else {
                BlockLifecycle::new(block_id)
            }
        });
    }

    pub(crate) fn block_for_terminal(&self, terminal: Terminal) -> Option<BlockId> {
        let state = self.state.lock().unwrap();
        state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, block_id)| *block_id)
    }

    pub(crate) fn terminal_for_block(
        &self,
        block_id: BlockId,
    ) -> Option<(Option<WorkspaceId>, Terminal)> {
        let state = self.state.lock().unwrap();
        state
            .block_to_terminal
            .get(&block_id)
            .map(|(ws, term)| (Some(*ws), *term))
    }

    pub(crate) fn workspace_for_block(&self, block_id: BlockId) -> Option<WorkspaceId> {
        let state = self.state.lock().unwrap();
        state.block_to_terminal.get(&block_id).map(|(ws, _)| *ws)
    }

    // --- Per-Block Inbox ---

    pub(crate) fn deliver_inbox(
        &self,
        target_block: BlockId,
        sender: SenderIdentity,
        body: String,
        kind: Option<String>,
        metadata: Option<Value>,
    ) -> Result<(u64, u64), &'static str> {
        let mut state = self.state.lock().unwrap();
        let max_messages = state.max_messages;
        let max_bytes = state.max_bytes;
        let inbox = state
            .inboxes
            .entry(target_block)
            .or_insert_with(|| BlockInbox::new(target_block));
        inbox.deliver(sender, body, kind, metadata, max_messages, max_bytes)
    }

    pub(crate) fn read_inbox(
        &self,
        block_id: BlockId,
        consume: bool,
        limit: Option<usize>,
    ) -> InboxSnapshot {
        let mut state = self.state.lock().unwrap();
        match state.inboxes.get_mut(&block_id) {
            Some(inbox) => inbox.read(consume, limit),
            None => InboxSnapshot {
                block_id,
                messages: Vec::new(),
                dropped_count: 0,
                total_bytes: 0,
            },
        }
    }

    pub(crate) fn ack_inbox(
        &self,
        block_id: BlockId,
        message_ids: &[u64],
        up_to_id: Option<u64>,
    ) -> (usize, usize) {
        let mut state = self.state.lock().unwrap();
        match state.inboxes.get_mut(&block_id) {
            Some(inbox) => inbox.ack(message_ids, up_to_id),
            None => (0, 0),
        }
    }

    pub(crate) fn has_inbox_for_terminal(&self, terminal: Terminal) -> bool {
        let state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        state
            .inboxes
            .get(&block_id)
            .is_some_and(|inbox| !inbox.messages.is_empty() || inbox.dropped_count > 0)
    }

    /// Exports the Inbox for the Block bound to `terminal` into bytes suitable for
    /// `MemoryHandoverPayload.inbox_payload` (strictly in-memory, zero disk writes).
    pub(crate) fn export_inbox_for_terminal(&self, terminal: Terminal) -> Option<Vec<u8>> {
        let state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let inbox = state.inboxes.get(&block_id)?;
        if inbox.messages.is_empty() && inbox.dropped_count == 0 {
            return None;
        }
        serde_json::to_vec(inbox).ok()
    }

    /// Restores an Inbox transferred via Holder chunked memory handover.
    pub(crate) fn restore_inbox_payload(&self, bytes: &[u8]) {
        if let Ok(inbox) = serde_json::from_slice::<BlockInbox>(bytes) {
            let mut state = self.state.lock().unwrap();
            state.inboxes.insert(inbox.block_id, inbox);
        }
    }

    // --- PTY Injection Auth & Editable Drafts ---

    pub(crate) fn grant_pty_token(
        &self,
        scope: PtyTokenScope,
        ttl_secs: Option<u64>,
    ) -> PtyTokenGrant {
        let token_id = Uuid::new_v4();
        let secret = format!(
            "pty_{}_{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        let expires_at =
            ttl_secs.map(|secs| unix_now_ms().saturating_add(secs.saturating_mul(1000)));
        let stored = StoredPtyToken {
            secret: secret.clone(),
            scope,
            expires_at,
            revoked: false,
        };
        self.state
            .lock()
            .unwrap()
            .pty_tokens
            .insert(token_id, stored);
        PtyTokenGrant {
            token_id,
            secret,
            scope,
            expires_at,
        }
    }

    pub(crate) fn revoke_pty_token(&self, token_id: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(tok) = state.pty_tokens.get_mut(&token_id) {
            tok.revoked = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn request_pty_confirm(&self, target_block: BlockId, submit: bool) -> Uuid {
        let confirm_id = Uuid::new_v4();
        self.state.lock().unwrap().pty_confirms.insert(
            confirm_id,
            PendingConfirm {
                target_block,
                submit,
                approved: None,
                consumed: false,
                created_at: unix_now_ms(),
            },
        );
        confirm_id
    }

    pub(crate) fn confirm_target_block(&self, confirm_id: Uuid) -> Option<BlockId> {
        self.state
            .lock()
            .unwrap()
            .pty_confirms
            .get(&confirm_id)
            .map(|c| c.target_block)
    }

    pub(crate) fn respond_pty_confirm(
        &self,
        confirm_id: Uuid,
        approved: bool,
    ) -> Result<bool, &'static str> {
        let mut state = self.state.lock().unwrap();
        let confirm = state
            .pty_confirms
            .get_mut(&confirm_id)
            .ok_or("unknown PTY confirmation request")?;
        if confirm.consumed {
            return Err("PTY confirmation already consumed");
        }
        confirm.approved = Some(approved);
        Ok(approved)
    }

    /// Fail-closed authorization check for raw interactive PTY injection.
    pub(crate) fn authorize_pty_injection(
        &self,
        target_block: BlockId,
        target_workspace: Option<WorkspaceId>,
        submit: bool,
        token: Option<&str>,
        confirm_id: Option<Uuid>,
    ) -> Result<(), &'static str> {
        let mut state = self.state.lock().unwrap();
        let now = unix_now_ms();

        if let Some(secret) = token {
            let valid = state.pty_tokens.values().any(|tok| {
                !tok.revoked
                    && tok.secret == secret
                    && tok.expires_at.is_none_or(|exp| now < exp)
                    && match tok.scope {
                        PtyTokenScope::Block { block_id } => block_id == target_block,
                        PtyTokenScope::Workspace { workspace_id } => {
                            target_workspace == Some(workspace_id)
                        }
                    }
            });
            if valid {
                return Ok(());
            }
            return Err("PTY injection token is invalid, expired, revoked, or out of scope");
        }

        if let Some(cid) = confirm_id {
            if let Some(confirm) = state.pty_confirms.get_mut(&cid)
                && !confirm.consumed
                && confirm.target_block == target_block
                && (!submit || confirm.submit)
                && confirm.approved == Some(true)
            {
                confirm.consumed = true;
                return Ok(());
            }
            return Err("PTY injection confirmation was not approved by the controller window");
        }

        Err(
            "PTY injection denied by default (fail-closed): provide a scoped token or live controller confirmation",
        )
    }

    pub(crate) fn register_editable_draft(&self, block_id: BlockId) {
        self.state
            .lock()
            .unwrap()
            .editable_drafts
            .entry(block_id)
            .or_default();
    }

    pub(crate) fn deliver_editable_draft(
        &self,
        block_id: BlockId,
        text: &str,
        submit: bool,
    ) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(draft) = state.editable_drafts.get_mut(&block_id) {
            draft.text = text.to_owned();
            draft.submitted = submit;
            true
        } else {
            false
        }
    }

    pub(crate) fn read_editable_draft(&self, block_id: BlockId) -> Option<(String, bool)> {
        let state = self.state.lock().unwrap();
        state
            .editable_drafts
            .get(&block_id)
            .map(|d| (d.text.clone(), d.submitted))
    }

    // --- Unified Per-Block Lifecycle & Atomic Wait ---

    pub(crate) fn on_block_closed(
        &self,
        block_id: BlockId,
        reason: String,
    ) -> Option<LifecycleEvent> {
        let mut state = self.state.lock().unwrap();
        // Automatically clear Inbox on block_closed.
        state.inboxes.remove(&block_id);
        state.editable_drafts.remove(&block_id);
        if let Some((_, term)) = state.block_to_terminal.remove(&block_id) {
            state.terminal_to_block.remove(&term);
        }
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        lc.state = BlockActivityState::Closed;
        lc.source = SignalSource::Runtime;
        lc.observed_at = unix_now_ms();
        lc.freshness = Freshness::Fresh;
        let ev = lc.push_event(
            SignalSource::Runtime,
            LifecycleEventKind::BlockClosed { reason },
        );
        self.wait_cv.notify_all();
        Some(ev)
    }

    pub(crate) fn observe_osc7501(
        &self,
        terminal: Terminal,
        snapshot: &ProgramStatusSnapshot,
    ) -> Vec<LifecycleEvent> {
        let mut state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));

        let primary = snapshot
            .records
            .iter()
            .find(|r| r.id.is_empty())
            .or_else(|| snapshot.records.last());
        let Some(rec) = primary else {
            // Cleared OSC 7501 records: drop OSC 7501 signal and re-resolve lower sources.
            lc.signals.remove(&SignalSource::Osc7501.precedence());
            lc.resolve_signal_state();
            return Vec::new();
        };
        let mapped = match rec.state {
            ProgramState::Idle => BlockActivityState::Idle,
            ProgramState::Working => BlockActivityState::Working,
            ProgramState::Done => BlockActivityState::Done,
            ProgramState::Blocked => BlockActivityState::Blocked,
            ProgramState::Error => BlockActivityState::Error,
        };
        let turn_completed = matches!(rec.state, ProgramState::Done | ProgramState::Error);
        let events = lc.record_signal(
            SignalSource::Osc7501,
            mapped,
            None,
            rec.message.clone(),
            turn_completed,
        );
        if !events.is_empty() {
            self.wait_cv.notify_all();
        }
        events
    }

    pub(crate) fn observe_osc133_running(&self, terminal: Terminal) -> Vec<LifecycleEvent> {
        let mut state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        let events = lc.record_signal(
            SignalSource::Osc133,
            BlockActivityState::Working,
            None,
            None,
            false,
        );
        if !events.is_empty() {
            self.wait_cv.notify_all();
        }
        events
    }

    pub(crate) fn observe_osc133_finished(
        &self,
        terminal: Terminal,
        exit_code: Option<i32>,
    ) -> Vec<LifecycleEvent> {
        let mut state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        let mapped = if exit_code.is_some_and(|c| c != 0) {
            BlockActivityState::Error
        } else {
            BlockActivityState::Done
        };
        let events = lc.record_signal(SignalSource::Osc133, mapped, exit_code, None, true);
        if !events.is_empty() {
            self.wait_cv.notify_all();
        }
        events
    }

    pub(crate) fn report_hook(
        &self,
        block_id: BlockId,
        activity: BlockActivityState,
        message: Option<String>,
        exit_code: Option<i32>,
        turn_completed: bool,
    ) -> (BlockLifecycleSnapshot, Vec<LifecycleEvent>) {
        let mut state = self.state.lock().unwrap();
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        let events = lc.record_signal(
            SignalSource::Hook,
            activity,
            exit_code,
            message,
            turn_completed,
        );
        let snap = lc.snapshot();
        if !events.is_empty() {
            self.wait_cv.notify_all();
        }
        (snap, events)
    }

    pub(crate) fn observe_process(
        &self,
        terminal: Terminal,
        process: &Process,
        hibernated: bool,
    ) -> Option<LifecycleEvent> {
        let mut state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        if hibernated {
            // Hibernation emits TerminalHibernated separately and must never be
            // conflated with ProcessExited.
            return None;
        }
        let ev = match process {
            Process::Exited { pid, code } => {
                lc.state = BlockActivityState::Exited;
                lc.source = SignalSource::Process;
                lc.observed_at = unix_now_ms();
                lc.freshness = Freshness::Fresh;
                lc.exit_code = Some(*code as i32);
                Some(lc.push_event(
                    SignalSource::Process,
                    LifecycleEventKind::ProcessExited {
                        pid: *pid,
                        exit_code: *code,
                    },
                ))
            }
            Process::HolderLost { .. } | Process::SshDisconnected { .. } => {
                lc.observed_at = unix_now_ms();
                lc.freshness = Freshness::Unknown;
                self.wait_cv.notify_all();
                None
            }
            Process::Running { .. } | Process::SshConnected => {
                lc.freshness = Freshness::Fresh;
                None
            }
        };
        if ev.is_some() {
            self.wait_cv.notify_all();
        }
        ev
    }

    pub(crate) fn observe_hibernated(&self, terminal: Terminal) -> LifecycleEvent {
        let mut state = self.state.lock().unwrap();
        let block_id = state
            .terminal_to_block
            .get(&terminal)
            .map(|(_, b)| *b)
            .unwrap_or(terminal.id);
        let lc = state
            .lifecycles
            .entry(block_id)
            .or_insert_with(|| BlockLifecycle::new(block_id));
        lc.state = BlockActivityState::Hibernated;
        lc.source = SignalSource::Runtime;
        lc.observed_at = unix_now_ms();
        lc.freshness = Freshness::Fresh;
        let ev = lc.push_event(
            SignalSource::Runtime,
            LifecycleEventKind::TerminalHibernated,
        );
        self.wait_cv.notify_all();
        ev
    }

    /// Lifecycle snapshots for tracked Blocks. Defaults to active Blocks;
    /// `include_closed` adds the bounded closed-block tombstones retained for
    /// recent `wait(BlockClosed)` observers (#652).
    pub(crate) fn list_snapshots(&self, include_closed: bool) -> Vec<BlockLifecycleSnapshot> {
        let mut state = self.state.lock().unwrap();
        self.maintain(&mut state);
        let mut out: Vec<BlockLifecycleSnapshot> = state
            .lifecycles
            .values()
            .filter(|lc| include_closed || lc.state != BlockActivityState::Closed)
            .map(BlockLifecycle::snapshot)
            .collect();
        out.sort_by_key(|snap| snap.block_id);
        out
    }

    /// Bounded lazy maintenance for long-lived daemon state (#652): reclaims
    /// closed lifecycle tombstones past their retention window, expired or
    /// revoked PTY tokens, and consumed/denied/expired PTY confirmations.
    /// Runs at most every [`MAINTENANCE_INTERVAL`] unless the closed-tombstone
    /// cap is already exceeded.
    fn maintain(&self, state: &mut AgentState) {
        let now = unix_now_ms();
        let interval_ms = u64::try_from(MAINTENANCE_INTERVAL.as_millis()).unwrap_or(u64::MAX);
        let due = state
            .last_maintain_at
            .is_none_or(|at| now.saturating_sub(at) >= interval_ms);
        let closed_count = state
            .lifecycles
            .values()
            .filter(|lc| lc.state == BlockActivityState::Closed)
            .count();
        if !due && closed_count <= MAX_CLOSED_TOMBSTONES {
            return;
        }
        state.last_maintain_at = Some(now);

        let ttl_ms = u64::try_from(CLOSED_TOMBSTONE_TTL.as_millis()).unwrap_or(u64::MAX);
        let cutoff = now.saturating_sub(ttl_ms);
        let mut closed: Vec<(u64, BlockId)> = state
            .lifecycles
            .iter()
            .filter(|(_, lc)| lc.state == BlockActivityState::Closed)
            .map(|(id, lc)| (lc.observed_at, *id))
            .collect();
        closed.sort_unstable();
        let mut to_remove: Vec<BlockId> = closed
            .iter()
            .take_while(|(observed_at, _)| *observed_at < cutoff)
            .map(|(_, id)| *id)
            .collect();
        let retained_after_ttl = closed.len().saturating_sub(to_remove.len());
        if retained_after_ttl > MAX_CLOSED_TOMBSTONES {
            let extra = retained_after_ttl - MAX_CLOSED_TOMBSTONES;
            let first_retained = closed.len() - retained_after_ttl;
            to_remove.extend(
                closed[first_retained..first_retained + extra]
                    .iter()
                    .map(|(_, id)| *id),
            );
        }
        for id in to_remove {
            state.lifecycles.remove(&id);
        }

        state
            .pty_tokens
            .retain(|_, tok| !tok.revoked && tok.expires_at.is_none_or(|exp| now < exp));
        state.pty_confirms.retain(|_, confirm| {
            !confirm.consumed
                && confirm.approved != Some(false)
                && now.saturating_sub(confirm.created_at)
                    < u64::try_from(PTY_CONFIRM_TTL.as_millis()).unwrap_or(u64::MAX)
        });
    }

    /// Atomic snapshot-plus-cursor `wait` RPC.
    ///
    /// Acquires the lifecycle lock once to capture the current snapshot + cursor
    /// and check/wait for subsequent matching events, so short-lived task exits
    /// never race past subscription setup. Querying an unknown `block_id` never
    /// allocates a permanent phantom lifecycle entry (#652): the wait blocks on
    /// the condvar and reports an ephemeral snapshot if the block stays unknown.
    pub(crate) fn wait(
        &self,
        block_id: BlockId,
        since_cursor: Option<u64>,
        timeout_ms: u64,
        filter: &[WaitFilter],
    ) -> WaitResult {
        // Cap one server-side wait slice (ADR-0016) so an extreme client timeout
        // can neither overflow the deadline math below nor hold the shared state
        // lock longer than the slice; clients re-loop across slices via
        // `since_cursor`.
        let timeout_ms = timeout_ms.min(lyrel_wire::agent::MAX_AGENT_WAIT_SLICE_MS);
        let mut state = self.state.lock().unwrap();
        self.maintain(&mut state);
        let base_cursor = match state.lifecycles.get(&block_id) {
            Some(lc) => since_cursor.unwrap_or(lc.cursor),
            None => since_cursor.unwrap_or(0),
        };

        // If the caller supplied a prior cursor and matching events already arrived,
        // return immediately without blocking.
        if since_cursor.is_some()
            && let Some(lc) = state.lifecycles.get(&block_id)
        {
            let matching = lc.events_since(base_cursor, filter);
            if !matching.is_empty() {
                let cursor = lc.cursor;
                return WaitResult {
                    snapshot: lc.snapshot(),
                    events: matching,
                    cursor,
                    timed_out: false,
                };
            }
        }

        if timeout_ms == 0 {
            let (snapshot, cursor) = match state.lifecycles.get(&block_id) {
                Some(lc) => (lc.snapshot(), lc.cursor),
                None => (orphan_snapshot(block_id), 0),
            };
            return WaitResult {
                snapshot,
                events: Vec::new(),
                cursor,
                timed_out: false,
            };
        }

        let deadline = Instant::now()
            .checked_add(Duration::from_millis(timeout_ms))
            .expect("clamped wait slice cannot overflow an Instant deadline");
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let (snapshot, cursor) = match state.lifecycles.get(&block_id) {
                    Some(lc) => (lc.snapshot(), lc.cursor),
                    None => (orphan_snapshot(block_id), 0),
                };
                return WaitResult {
                    snapshot,
                    events: Vec::new(),
                    cursor,
                    timed_out: true,
                };
            }
            let (guard, _) = self.wait_cv.wait_timeout(state, remaining).unwrap();
            state = guard;
            if let Some(lc) = state.lifecycles.get(&block_id) {
                let matching = lc.events_since(base_cursor, filter);
                if !matching.is_empty() {
                    let cursor = lc.cursor;
                    return WaitResult {
                        snapshot: lc.snapshot(),
                        events: matching,
                        cursor,
                        timed_out: false,
                    };
                }
            }
        }
    }
}

/// Ephemeral snapshot reported for `block_id`s the runtime has never tracked,
/// without persisting a phantom lifecycle entry.
fn orphan_snapshot(block_id: BlockId) -> BlockLifecycleSnapshot {
    BlockLifecycle::new(block_id).snapshot()
}

fn estimate_message_bytes(body: &str, kind: Option<&str>, metadata: Option<&Value>) -> usize {
    let kind_len = kind.map_or(0, str::len);
    let meta_len = metadata
        .and_then(|v| serde_json::to_vec(v).ok())
        .map_or(0, |v| v.len());
    body.len().saturating_add(kind_len).saturating_add(meta_len)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn handle_agent_request(
    runtime: &crate::Runtime,
    client_id: Uuid,
    view: Option<&crate::View>,
    request: lyrel_wire::agent::AgentRequest,
) -> Result<lyrel_wire::agent::AgentResponse, (&'static str, String)> {
    use lyrel_wire::agent::{
        AgentRequest, AgentResponse, DEFAULT_DRAFT_WAIT_MS, DEFAULT_DRAFT_WAIT_TIMEOUT_MS,
        ResumeStatus, SendMode, SendOutcome,
    };
    use lyrel_wire::terminal::TerminalModes;

    let attached_terminal = view.map(|v| v.terminal);
    let attached_block = attached_terminal.and_then(|t| runtime.agent.block_for_terminal(t));
    // Strictly populated from the authenticated connection; never read from $LYREL_BLOCK_ID.
    let sender = SenderIdentity {
        client_id,
        terminal: attached_terminal,
        block_id: attached_block,
    };

    let resolve_block_terminal = |block_id: BlockId| -> (
        Option<WorkspaceId>,
        Option<std::sync::Arc<Mutex<crate::local::Local>>>,
    ) {
        if let Some((ws, term)) = runtime.agent.terminal_for_block(block_id) {
            return (ws, runtime.terminal(term).ok());
        }
        let ws = runtime.agent.workspace_for_block(block_id);
        let terminals = runtime.terminals.lock().unwrap();
        let fallback = terminals
            .iter()
            .find(|(t, _)| t.id == block_id)
            .map(|(_, h)| h.clone());
        (ws, fallback)
    };

    match request {
        AgentRequest::InboxDeliver {
            target_block,
            body,
            kind,
            metadata,
        } => {
            let (message_id, dropped_count) = runtime
                .agent
                .deliver_inbox(target_block, sender.clone(), body, kind, metadata)
                .map_err(|msg| ("InboxMessageTooLarge", msg.to_owned()))?;
            Ok(AgentResponse::InboxDelivered {
                message_id,
                dropped_count,
                sender,
            })
        }
        AgentRequest::InboxRead {
            block_id,
            consume,
            limit,
        } => Ok(AgentResponse::Inbox(
            runtime.agent.read_inbox(block_id, consume, limit),
        )),
        AgentRequest::InboxAck {
            block_id,
            message_ids,
            up_to_id,
        } => {
            let (acked, remaining) = runtime.agent.ack_inbox(block_id, &message_ids, up_to_id);
            Ok(AgentResponse::InboxAcked { acked, remaining })
        }
        AgentRequest::Send {
            target_block,
            text,
            mode,
        } => match mode {
            SendMode::Inbox { kind, metadata } => {
                let (message_id, dropped_count) = runtime
                    .agent
                    .deliver_inbox(target_block, sender.clone(), text, kind, metadata)
                    .map_err(|msg| ("InboxMessageTooLarge", msg.to_owned()))?;
                Ok(AgentResponse::Sent(SendOutcome::InboxDelivered {
                    message_id,
                    dropped_count,
                    sender,
                }))
            }
            SendMode::Draft { submit } => {
                let (_, handle) = resolve_block_terminal(target_block);
                if let Some(handle) = handle {
                    let mut local = handle.lock().unwrap();
                    if let Some(surface_id) = local.tsp.sendable_surface_id().map(str::to_owned) {
                        let bytes = local
                            .tsp
                            .encode_send_draft(&surface_id, &text, submit)
                            .map_err(|msg| ("TspSendFailed", msg.to_owned()))?;
                        local
                            .write_pty_bytes(&bytes)
                            .map_err(|e| ("TspSendFailed", format!("{e:#}")))?;
                        return Ok(AgentResponse::Sent(SendOutcome::TspDraftDelivered {
                            surface_id,
                            submit,
                        }));
                    }
                }
                if runtime
                    .agent
                    .deliver_editable_draft(target_block, &text, submit)
                {
                    return Ok(AgentResponse::Sent(SendOutcome::EditableDraftDelivered {
                        block_id: target_block,
                        submit,
                    }));
                }
                Err((
                    "NotSendable",
                    "target block has neither a TSP sendable surface nor a native editable draft"
                        .into(),
                ))
            }
            SendMode::InjectPty {
                submit,
                token,
                confirm_id,
                draft_wait_ms,
                draft_wait_timeout_ms,
                allow_alt_screen,
            } => {
                let (target_ws, handle) = resolve_block_terminal(target_block);
                let Some(handle) = handle else {
                    return Err((
                        "UnknownBlock",
                        format!("no terminal bound to block {target_block}"),
                    ));
                };
                runtime
                    .agent
                    .authorize_pty_injection(
                        target_block,
                        target_ws,
                        submit,
                        token.as_deref(),
                        confirm_id,
                    )
                    .map_err(|msg| ("PtyInjectionDenied", msg.to_owned()))?;

                if submit {
                    {
                        let local = handle.lock().unwrap();
                        if !allow_alt_screen
                            && local.grid.modes().contains(TerminalModes::ALT_SCREEN)
                        {
                            return Err((
                                "AltScreenActive",
                                "refusing --submit while terminal is in alt-screen; override explicitly to allow".into(),
                            ));
                        }
                    }
                    let wait_ms = draft_wait_ms.unwrap_or(DEFAULT_DRAFT_WAIT_MS);
                    let timeout_ms = draft_wait_timeout_ms.unwrap_or(DEFAULT_DRAFT_WAIT_TIMEOUT_MS);
                    if wait_ms > 0 {
                        let quiet_window = Duration::from_millis(wait_ms);
                        // Overflow-safe: an extreme `draft_wait_timeout_ms`
                        // saturates to a far-future deadline (wait for
                        // quiescence) instead of panicking the connection.
                        let deadline = Instant::now()
                            .checked_add(Duration::from_millis(timeout_ms))
                            .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));
                        loop {
                            let elapsed = handle.lock().unwrap().last_output_at.elapsed();
                            if elapsed >= quiet_window {
                                break;
                            }
                            if Instant::now() >= deadline {
                                return Err((
                                    "OutputNotQuiescent",
                                    "terminal output did not reach draft_wait quiescence before timeout".into(),
                                ));
                            }
                            let remaining = quiet_window.saturating_sub(elapsed);
                            let sleep_for = remaining.min(Duration::from_millis(15));
                            std::thread::sleep(sleep_for);
                        }
                    }
                    let mut local = handle.lock().unwrap();
                    if !allow_alt_screen && local.grid.modes().contains(TerminalModes::ALT_SCREEN) {
                        return Err((
                            "AltScreenActive",
                            "terminal entered alt-screen before --submit".into(),
                        ));
                    }
                    let mut payload = text.into_bytes();
                    if !payload.ends_with(b"\r") && !payload.ends_with(b"\n") {
                        payload.push(b'\r');
                    }
                    local
                        .write_pty_bytes(&payload)
                        .map_err(|e| ("PtyWriteFailed", format!("{e:#}")))?;
                    Ok(AgentResponse::Sent(SendOutcome::PtyInjected {
                        submitted: true,
                    }))
                } else {
                    let mut local = handle.lock().unwrap();
                    local
                        .write_pty_bytes(text.as_bytes())
                        .map_err(|e| ("PtyWriteFailed", format!("{e:#}")))?;
                    Ok(AgentResponse::Sent(SendOutcome::PtyInjected {
                        submitted: false,
                    }))
                }
            }
        },
        AgentRequest::GrantPtyToken { scope, ttl_secs } => Ok(AgentResponse::PtyTokenGranted(
            runtime.agent.grant_pty_token(scope, ttl_secs),
        )),
        AgentRequest::RevokePtyToken { token_id } => Ok(AgentResponse::PtyTokenRevoked {
            revoked: runtime.agent.revoke_pty_token(token_id),
        }),
        AgentRequest::RequestPtyConfirm {
            target_block,
            submit,
            preview,
        } => {
            let (_, handle) = resolve_block_terminal(target_block);
            let Some(handle) = handle else {
                return Err((
                    "UnknownBlock",
                    format!("no terminal bound to block {target_block}"),
                ));
            };
            let mut local = handle.lock().unwrap();
            if local.controller.is_none() {
                return Err((
                    "NoController",
                    "no live interactive controller window is attached to confirm PTY injection"
                        .into(),
                ));
            }
            let confirm_id = runtime.agent.request_pty_confirm(target_block, submit);
            local
                .journal
                .push(lyrel_wire::push::Change::PtyConfirmRequest {
                    confirm_id,
                    target_block,
                    sender,
                    submit,
                    preview,
                });
            Ok(AgentResponse::PtyConfirmRequested { confirm_id })
        }
        AgentRequest::RespondPtyConfirm {
            confirm_id,
            approved,
        } => {
            let Some(target_block) = runtime.agent.confirm_target_block(confirm_id) else {
                return Err(("UnknownConfirm", "unknown PTY confirmation request".into()));
            };
            let (_, handle) = resolve_block_terminal(target_block);
            let Some(handle) = handle else {
                return Err((
                    "UnknownBlock",
                    format!("no terminal bound to block {target_block}"),
                ));
            };
            let is_controller = handle.lock().unwrap().controller == Some(client_id);
            if !is_controller {
                return Err((
                    "NotController",
                    "only the active controller window may approve or deny PTY injection".into(),
                ));
            }
            let approved = runtime
                .agent
                .respond_pty_confirm(confirm_id, approved)
                .map_err(|msg| ("InvalidConfirm", msg.to_owned()))?;
            Ok(AgentResponse::PtyConfirmResponded {
                confirm_id,
                approved,
            })
        }
        AgentRequest::RegisterEditableDraft { block_id } => {
            runtime.agent.register_editable_draft(block_id);
            Ok(AgentResponse::EditableDraftRegistered { block_id })
        }
        AgentRequest::ReadEditableDraft { block_id } => {
            let Some((text, submitted)) = runtime.agent.read_editable_draft(block_id) else {
                return Err((
                    "UnknownEditableDraft",
                    format!("no editable draft registered for block {block_id}"),
                ));
            };
            Ok(AgentResponse::EditableDraft {
                block_id,
                text,
                submitted,
            })
        }
        AgentRequest::ReportHook {
            block_id,
            state,
            message,
            exit_code,
            turn_completed,
        } => {
            let (snap, events) =
                runtime
                    .agent
                    .report_hook(block_id, state, message, exit_code, turn_completed);
            let (_, handle) = resolve_block_terminal(block_id);
            if let Some(handle) = handle {
                let mut local = handle.lock().unwrap();
                for ev in events {
                    local.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
                }
            }
            Ok(AgentResponse::HookRecorded(snap))
        }
        AgentRequest::Wait {
            block_id,
            since_cursor,
            timeout_ms,
            filter,
        } => Ok(AgentResponse::Wait(runtime.agent.wait(
            block_id,
            since_cursor,
            timeout_ms,
            &filter,
        ))),
        AgentRequest::ListAgents { include_closed } => Ok(AgentResponse::Agents {
            agents: runtime.agent.list_snapshots(include_closed),
        }),
        AgentRequest::ResumeStatus { terminal } => {
            let handle = runtime
                .terminal(terminal)
                .map_err(|e| ("UnknownTerminal", format!("{e:#}")))?;
            let local = handle.lock().unwrap();
            let verified = local.resume.as_ref().is_some_and(|r| r.verified);
            let stored = local
                .resume
                .as_ref()
                .and_then(|r| r.stored.as_ref())
                .or(local.cold_stored_resume.as_ref())
                .map(crate::resume::summarize);
            let decision = if local.resume_decision != lyrel_wire::agent::ResumeDecision::None {
                local.resume_decision.clone()
            } else {
                local
                    .resume
                    .as_ref()
                    .map_or(lyrel_wire::agent::ResumeDecision::None, |r| {
                        r.decision.clone()
                    })
            };
            Ok(AgentResponse::ResumeStatus(ResumeStatus {
                terminal,
                verified,
                stored,
                decision,
            }))
        }
    }
}

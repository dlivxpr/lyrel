//! Agent orchestration wire types: per-Block Inbox, fail-closed PTY injection
//! authorization, unified lifecycle state, atomic `wait`, and OSC 7577 resume
//! status (ADR-0011).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::terminal::Terminal;
use crate::workspace::{BlockId, WorkspaceId};

pub const DEFAULT_INBOX_MAX_MESSAGES: usize = 256;
pub const DEFAULT_INBOX_MAX_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_DRAFT_WAIT_MS: u64 = 150;
pub const DEFAULT_DRAFT_WAIT_TIMEOUT_MS: u64 = 3000;

/// Maximum duration a single server-side `AgentHub::wait` call blocks before
/// answering `timed_out`; longer waits are the client's job to loop across
/// atomic `since_cursor` slices (ADR-0016).
pub const MAX_AGENT_WAIT_SLICE_MS: u64 = 5_000;

/// Authenticated sender identity populated strictly by `lyrel-runtime` from the
/// authenticated connection (never trusted from `$LYREL_BLOCK_ID` or client claims).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderIdentity {
    pub client_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Terminal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<BlockId>,
}

/// One message stored in a Block's bounded FIFO Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxMessage {
    pub id: u64,
    pub sender: SenderIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    pub delivered_at: u64,
    pub byte_len: usize,
}

/// Snapshot returned by `inbox.read` (peek or consume).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSnapshot {
    pub block_id: BlockId,
    pub messages: Vec<InboxMessage>,
    pub dropped_count: u64,
    pub total_bytes: usize,
}

/// Authorization scope for a revocable PTY injection token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum PtyTokenScope {
    Block { block_id: BlockId },
    Workspace { workspace_id: WorkspaceId },
}

/// Issued revocable scoped PTY injection authorization token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyTokenGrant {
    pub token_id: Uuid,
    pub secret: String,
    pub scope: PtyTokenScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// Delivery mode for `agent.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SendMode {
    /// Default: deliver structured report to target Block's Inbox.
    Inbox {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    /// Safe structured draft delivery to a `TSP` `sendable: true` surface
    /// (negotiating `features: ["send"]`) or a native editable Block draft.
    Draft {
        #[serde(default)]
        submit: bool,
    },
    /// Explicit raw interactive PTY injection (fail-closed by default).
    InjectPty {
        #[serde(default)]
        submit: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_wait_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_wait_timeout_ms: Option<u64>,
        #[serde(default)]
        allow_alt_screen: bool,
    },
}

impl Default for SendMode {
    fn default() -> Self {
        Self::Inbox {
            kind: None,
            metadata: None,
        }
    }
}

/// Outcome of `agent.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SendOutcome {
    InboxDelivered {
        message_id: u64,
        dropped_count: u64,
        sender: SenderIdentity,
    },
    TspDraftDelivered {
        surface_id: String,
        submit: bool,
    },
    EditableDraftDelivered {
        block_id: BlockId,
        submit: bool,
    },
    PtyInjected {
        submitted: bool,
    },
}

/// Signal source for unified per-Block lifecycle state.
///
/// Explicit precedence: `osc7501 > hook > osc133`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalSource {
    Osc7501,
    Hook,
    Osc133,
    Process,
    Runtime,
}

impl SignalSource {
    /// Higher numeric rank wins when resolving concurrent activity signals.
    pub const fn precedence(self) -> u8 {
        match self {
            Self::Osc7501 => 3,
            Self::Hook => 2,
            Self::Osc133 => 1,
            Self::Process => 0,
            Self::Runtime => 0,
        }
    }
}

/// Freshness of a lifecycle state observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Stale,
    Unknown,
}

/// Unified activity state of a Block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockActivityState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Exited,
    Closed,
    Hibernated,
}

/// Snapshot of a Block's unified lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockLifecycleSnapshot {
    pub block_id: BlockId,
    pub state: BlockActivityState,
    pub task_gen: u64,
    pub source: SignalSource,
    pub observed_at: u64,
    pub freshness: Freshness,
    pub cursor: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Distinct per-Block lifecycle events (never conflated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LifecycleEventKind {
    ProcessExited {
        pid: u32,
        exit_code: u32,
    },
    TurnCompleted {
        task_gen: u64,
        source: SignalSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    BlockClosed {
        reason: String,
    },
    TerminalHibernated,
    StateChanged {
        state: BlockActivityState,
        task_gen: u64,
        source: SignalSource,
    },
}

/// Sequenced lifecycle event stored per Block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleEvent {
    pub cursor: u64,
    pub block_id: BlockId,
    pub task_gen: u64,
    pub source: SignalSource,
    pub observed_at: u64,
    pub freshness: Freshness,
    pub kind: LifecycleEventKind,
}

/// Filter for atomic `agent.wait`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitFilter {
    Any,
    ProcessExited,
    TurnCompleted,
    BlockClosed,
    TerminalHibernated,
}

impl WaitFilter {
    pub fn matches(self, kind: &LifecycleEventKind) -> bool {
        match self {
            Self::Any => true,
            Self::ProcessExited => matches!(kind, LifecycleEventKind::ProcessExited { .. }),
            Self::TurnCompleted => matches!(kind, LifecycleEventKind::TurnCompleted { .. }),
            Self::BlockClosed => matches!(kind, LifecycleEventKind::BlockClosed { .. }),
            Self::TerminalHibernated => matches!(kind, LifecycleEventKind::TerminalHibernated),
        }
    }
}

/// Atomic snapshot + subsequent event cursor returned by `agent.wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitResult {
    pub snapshot: BlockLifecycleSnapshot,
    pub events: Vec<LifecycleEvent>,
    pub cursor: u64,
    pub timed_out: bool,
}

/// Outcome of the dual-stack `OSC 7577` resume pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ResumeDecision {
    None,
    SkippedLiveHolder,
    Executed { argv: Vec<String>, cwd: String },
    Refused { reason: String },
}

/// Sanitized summary of a stored `OSC 7577` resume record (never includes secret/MAC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRecordSummary {
    pub host: String,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub owning_pid: u32,
    pub reported_ts: u64,
    pub attempted: bool,
}

/// Per-terminal `OSC 7577` resume inspection status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeStatus {
    pub terminal: Terminal,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<ResumeRecordSummary>,
    pub decision: ResumeDecision,
}

/// Agent orchestration RPC requests sent over `CONTROL`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AgentRequest {
    InboxDeliver {
        target_block: BlockId,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    InboxRead {
        block_id: BlockId,
        #[serde(default)]
        consume: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    InboxAck {
        block_id: BlockId,
        #[serde(default)]
        message_ids: Vec<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        up_to_id: Option<u64>,
    },
    Send {
        target_block: BlockId,
        text: String,
        #[serde(default)]
        mode: SendMode,
    },
    GrantPtyToken {
        scope: PtyTokenScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_secs: Option<u64>,
    },
    RevokePtyToken {
        token_id: Uuid,
    },
    RequestPtyConfirm {
        target_block: BlockId,
        #[serde(default)]
        submit: bool,
        preview: String,
    },
    RespondPtyConfirm {
        confirm_id: Uuid,
        approved: bool,
    },
    RegisterEditableDraft {
        block_id: BlockId,
    },
    ReadEditableDraft {
        block_id: BlockId,
    },
    ReportHook {
        block_id: BlockId,
        state: BlockActivityState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default)]
        turn_completed: bool,
    },
    Wait {
        block_id: BlockId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_cursor: Option<u64>,
        #[serde(default)]
        timeout_ms: u64,
        #[serde(default)]
        filter: Vec<WaitFilter>,
    },
    /// Lifecycle snapshots for tracked Blocks. Defaults to active Blocks only;
    /// `include_closed` adds the bounded closed-block tombstones retained for
    /// recent `wait(BlockClosed)` observers (#652).
    ListAgents {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_closed: bool,
    },
    ResumeStatus {
        terminal: Terminal,
    },
}

/// Agent orchestration RPC responses returned over `CONTROL`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentResponse {
    InboxDelivered {
        message_id: u64,
        dropped_count: u64,
        sender: SenderIdentity,
    },
    Inbox(InboxSnapshot),
    InboxAcked {
        acked: usize,
        remaining: usize,
    },
    Sent(SendOutcome),
    PtyTokenGranted(PtyTokenGrant),
    PtyTokenRevoked {
        revoked: bool,
    },
    PtyConfirmRequested {
        confirm_id: Uuid,
    },
    PtyConfirmResponded {
        confirm_id: Uuid,
        approved: bool,
    },
    EditableDraftRegistered {
        block_id: BlockId,
    },
    EditableDraft {
        block_id: BlockId,
        text: String,
        submitted: bool,
    },
    HookRecorded(BlockLifecycleSnapshot),
    Wait(WaitResult),
    Agents {
        agents: Vec<BlockLifecycleSnapshot>,
    },
    ResumeStatus(ResumeStatus),
}

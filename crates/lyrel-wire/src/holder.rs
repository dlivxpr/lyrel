//! Independently versioned, authenticated Runtime–Holder interface.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::terminal::{Launch, Process, RecoveryIssue, Size, Terminal, WriteOutcome};

mod recovery;
pub use recovery::{
    COLD_INDEX_VERSION, COLD_PAGE_VERSION, ColdIndex, ColdKey, ColdPage, HistoryPoint, HistorySpan,
    LOGICAL_CHECKPOINT_VERSION, LOGICAL_STATE_BYTES, LogicalCheckpoint,
    MEMORY_HANDOVER_BUDGET_BYTES, MEMORY_HANDOVER_CHUNK_BYTES, MEMORY_STATE_VERSION,
    MemoryStateMeta, RecoveryMaterial,
};

pub const VERSION_V2: u16 = 2;

#[derive(Serialize, Deserialize)]
pub struct Bootstrap {
    pub terminal: Terminal,
    pub owner: Uuid,
    pub launch: Launch,
    pub retained_bytes: usize,
    pub state_dir: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disk_history: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_handover_budget: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub next_needed: u64,
    pub last_resize: u64,
}

impl Position {
    pub const INITIAL: Self = Self {
        next_needed: 0,
        last_resize: 0,
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    Output {
        start: u64,
        bytes: Vec<u8>,
    },
    Resize {
        offset: u64,
        serial: u64,
        size: Size,
    },
}

pub const CHECKPOINT_BYTES: usize = 1024 * 1024;
pub const CHECKPOINT_VERSION: u16 = 1;

/// A lossless checkpoint encoded as a replay prefix from the initial state.
/// The prefix reconstructs the parser as well as both grids, so the endpoint
/// can be inside an escape sequence without treating it as a safe cut.
#[derive(Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: u16,
    pub terminal: Terminal,
    pub through: Position,
    pub events: Vec<Event>,
}

impl Checkpoint {
    pub fn valid_for(&self, terminal: Terminal) -> bool {
        let mut at = Position::INITIAL;
        let mut cost = 0usize;
        if self.version != CHECKPOINT_VERSION || self.terminal != terminal {
            return false;
        }
        for event in &self.events {
            if !event.advance(&mut at) {
                return false;
            }
            cost = cost.saturating_add(event.checkpoint_cost());
            if cost > CHECKPOINT_BYTES {
                return false;
            }
        }
        at == self.through
    }
}

impl Position {
    pub fn covers(self, other: Self) -> bool {
        self.next_needed >= other.next_needed && self.last_resize >= other.last_resize
    }
}

impl Event {
    pub fn checkpoint_cost(&self) -> usize {
        match self {
            Self::Output { bytes, .. } => bytes.len().saturating_add(64),
            Self::Resize { .. } => 64,
        }
    }

    pub fn advance(&self, at: &mut Position) -> bool {
        match self {
            Self::Output { start, bytes } if *start == at.next_needed && !bytes.is_empty() => {
                let Some(next) = start.checked_add(bytes.len() as u64) else {
                    return false;
                };
                at.next_needed = next;
                true
            }
            Self::Resize {
                offset,
                serial,
                size,
            } if *offset == at.next_needed
                && at.last_resize.checked_add(1) == Some(*serial)
                && size.valid() =>
            {
                at.last_resize = *serial;
                true
            }
            _ => false,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Evidence {
    pub terminal: Terminal,
    pub holder_pid: u32,
    pub process: Process,
    pub initial_size: Size,
    pub current_size: Size,
    pub first_kept: Position,
    #[serde(default)]
    pub first_size: Option<Size>,
    pub head: Position,
    #[serde(default)]
    pub rendered: Option<Position>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Writer {
    pub owner: Uuid,
    pub epoch: u64,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Read {
        from: Position,
    },
    Owner {
        owner: Uuid,
    },
    CaughtUp {
        writer: Writer,
    },
    Seal {
        writer: Writer,
        through: u64,
    },
    MarkRendered {
        writer: Writer,
        through: Position,
    },
    Prepare {
        writer: Writer,
        target: Uuid,
    },
    PrepareTransfer {
        writer: Writer,
        target: Uuid,
        checkpoint: Option<Checkpoint>,
        allow_inexact: bool,
    },
    Preparation {
        writer: Writer,
        target: Uuid,
    },
    PrepareLogical {
        writer: Writer,
        target: Uuid,
        pin_from: Position,
        checkpoint: LogicalCheckpoint,
    },
    PrepareMemoryBegin {
        writer: Writer,
        target: Uuid,
        through: Position,
        total_bytes: usize,
        sha256: String,
    },
    PrepareMemoryChunk {
        writer: Writer,
        target: Uuid,
        offset: usize,
        data: String,
    },
    PrepareMemoryCommit {
        writer: Writer,
        target: Uuid,
    },
    ReadMemoryInfo {
        writer: Writer,
    },
    ReadMemoryChunk {
        writer: Writer,
        offset: usize,
        max_bytes: usize,
    },
    ReadRecovery {
        writer: Writer,
    },
    BeginColdWrite {
        writer: Writer,
        terminal: Terminal,
    },
    CommitCold {
        writer: Writer,
        terminal: Terminal,
        expected: u64,
        index: ColdIndex,
        checkpoint: LogicalCheckpoint,
    },
    ReadCheckpoint {
        writer: Writer,
    },
    Abort {
        writer: Writer,
        target: Uuid,
    },
    Claim {
        source: Uuid,
        target: Uuid,
    },
    Input {
        writer: Writer,
        bytes: Vec<u8>,
    },
    Reply {
        writer: Writer,
        generation: Uuid,
        end: u64,
        bytes: Vec<u8>,
    },
    Resize {
        writer: Writer,
        size: Size,
    },
    Interrupt {
        writer: Writer,
    },
    Close {
        writer: Writer,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Response {
    Read {
        evidence: Evidence,
        events: Vec<Event>,
    },
    Prepared,
    Preparation {
        evidence: Evidence,
        saturated: bool,
    },
    Recovery(RecoveryMaterial),
    MemoryInfo(Option<MemoryStateMeta>),
    MemoryChunk {
        offset: usize,
        data: String,
    },
    ColdWriter(u64),
    ColdCommitted(u64),
    Checkpoint(Option<Checkpoint>),
    Claimed {
        writer: Writer,
        resume_token: String,
        rex_token: String,
    },
    Written(WriteOutcome),
    Done,
    Error {
        code: String,
        message: String,
    },
}

pub const TRANSFER_FILE: &str = "terminal-transfer-v1.json";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct HistoryPreparation {
    pub terminal: Terminal,
    pub from: Position,
    pub through: Position,
    pub allowance: usize,
}

#[derive(Serialize, Deserialize)]
pub struct Decision {
    pub version: u16,
    pub source: Uuid,
    pub target: Uuid,
    pub terminals: Vec<Terminal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<RecoveryIssue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryPreparation>,
}

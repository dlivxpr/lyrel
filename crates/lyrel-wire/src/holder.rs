//! Independently versioned, authenticated Runtime–Holder interface.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::terminal::{Launch, Process, Size, Terminal, WriteOutcome};

#[derive(Serialize, Deserialize)]
pub struct Bootstrap {
    pub terminal: Terminal,
    pub owner: Uuid,
    pub launch: Launch,
    pub retained_bytes: usize,
    pub state_dir: std::path::PathBuf,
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

#[derive(Debug, Serialize, Deserialize)]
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
    Prepare {
        writer: Writer,
        target: Uuid,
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

#[derive(Serialize, Deserialize)]
pub struct Decision {
    pub version: u16,
    pub source: Uuid,
    pub target: Uuid,
    pub terminals: Vec<Terminal>,
}

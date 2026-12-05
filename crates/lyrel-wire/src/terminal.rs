//! Next terminal protocol. The public and Holder conversations negotiate separately.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CLIENT_VERSION: u16 = 1;
pub const HOLDER_VERSION: u16 = 1;
pub const STATE_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Terminal {
    pub id: Uuid,
    pub generation: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    pub fn valid(self) -> bool {
        (2..=400).contains(&self.cols) && (1..=200).contains(&self.rows)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub size: Size,
}

/// Local key and trust store paths are supplied by the connecting workstation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHost {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity: std::path::PathBuf,
    pub known_hosts: std::path::PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedSsh {
    pub host: SshHost,
    pub runtime: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Process {
    Running { pid: u32 },
    Exited { pid: u32, code: u32 },
    HolderLost { last_pid: u32 },
    /// An SSH channel has no trustworthy process ID in the SSH protocol.
    SshConnected,
    SshDisconnected { exit_code: Option<u32> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Precision {
    Exact,
    Inexact {
        missing: Option<std::ops::Range<u64>>,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRange {
    pub first: u64,
    pub end: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    Named(u8),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub flags: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleRun {
    pub column: u16,
    pub style: Style,
    /// A cell per entry; wide-cell continuation has empty text.
    pub cells: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub index: u16,
    pub anchor: u64,
    pub wrapped: bool,
    pub runs: Vec<StyleRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
    pub shape: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub terminal: Terminal,
    pub process: Process,
    pub precision: Precision,
    pub history: HistoryRange,
    pub controlling: bool,
    pub rev: u64,
    pub geometry_rev: u64,
    pub size: Size,
    pub viewport: Size,
    pub cursor: Cursor,
    pub modes: u64,
    pub resume_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub screen: Screen,
    /// None is a complete viewport and resets a mismatching baseline.
    pub base_rev: Option<u64>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientRequest {
    List,
    Open(Launch),
    Attach { terminal: Terminal, viewport: Size },
    Update { base_rev: u64 },
    History { before: u64, limit: u16 },
    TakeControl,
    Resize(Size),
    Input(Vec<u8>),
    Interrupt,
    Close,
    Handover,
    Shutdown,
    OpenSsh { host: SshHost, launch: Launch },
    DrainingTerminals,
    DisconnectDraining { terminals: Vec<Terminal> },
    File(crate::file::Request),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientResponse {
    Listed(Vec<Terminal>),
    Opened(Terminal),
    Frame(Frame),
    History {
        available: HistoryRange,
        rows: Vec<Row>,
    },
    Written(WriteOutcome),
    Done,
    Transferred {
        target: Uuid,
    },
    UpdateBlocked { terminals: Vec<Terminal> },
    File(crate::file::Reply),
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteOutcome {
    Applied,
    OutcomeUnknown,
    Sealed,
}

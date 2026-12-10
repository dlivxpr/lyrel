//! Public terminal dialect v4.
//! The Holder wire types remain independent.
use std::io;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::{AgentRequest, AgentResponse, LifecycleEvent, SenderIdentity};
use crate::file::{Baseline, Target, Version as FileVersion};
use crate::host::{HostRequest, HostResponse};
use crate::methods::{ApiCatalog, MethodDescriptor, PermissionScope};
use crate::patch::{PatchApplyRequest, PatchApplyResult};
use crate::terminal::{
    ClientRequest, ClientResponse, Frame, Hyperlink, Process, Row, Screen, Size, Style, StyleRun,
    Terminal, ViewportResources,
};
use crate::workspace::{
    BlockId, WorkspaceId, WorkspaceLayout, WorkspaceRequest, WorkspaceResponse,
};

pub const VERSION: u16 = 4;
pub const CONTROL: u32 = 0;
pub const DISPLAY: u32 = 1;
pub const EVENTS: u32 = 2;
pub const BULK: u32 = 3;
pub const SURFACE: u32 = 4;
pub const WORKSPACE_EVENTS: u32 = 5;
pub const SURFACE_MAX_BYTES: usize = 64 * 1024;
pub const FRAGMENT_BYTES: usize = 16 * 1024;
pub const BULK_WINDOW: usize = 640 * 1024;
pub const BULK_ACK_BYTES: usize = 8 * FRAGMENT_BYTES;
pub const MAX_STREAMED_FILE: usize = 16 * 1024 * 1024;
pub const RUNTIME_STAGING_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    Attach {
        terminal: Terminal,
        viewport: Size,
        resume: Option<EventCursor>,
    },
    Request(ClientRequest),
    Pong(Uuid),
    History(HistoryRequest),
    StartSave {
        id: Uuid,
        target: Target,
        baseline: Baseline,
        candidate: FileVersion,
    },
    FinishSave(Uuid),
    ReadImage(crate::terminal::ImageRef),
    ImageCredit {
        received: usize,
    },
    OfferMapping {
        image: crate::terminal::ImageRef,
        proof: MapProof,
    },
    AcceptMapping(Uuid),
    Unmap(Uuid),
    ApiList,
    ApiDescribe {
        method: String,
    },
    Workspace(WorkspaceRequest),
    ReadSurfaceSnapshot {
        surface_id: String,
    },
    ReadBlob {
        blob_id: String,
    },
    BulkCredit {
        received: usize,
    },
    Agent(AgentRequest),
    /// Monotonically restrict the permission scopes granted to this connection.
    /// A connection can only narrow its active scopes, never escalate them.
    RestrictScopes {
        scopes: Vec<PermissionScope>,
    },
    /// Query cross-client reconstructible Host Blocks emitted by `host.luau` plugins.
    ListHostBlocks,
    /// v4 connection-level capability negotiation handshake.
    Hello {
        capabilities: Vec<String>,
    },
    /// v4 subscribe to live workspace-level layout events (decoupled from per-terminal journals).
    SubscribeWorkspace {
        workspace_id: WorkspaceId,
    },
    /// v4 unsubscribe from live workspace-level layout events.
    UnsubscribeWorkspace {
        workspace_id: WorkspaceId,
    },
    /// v4 host RPC (file/dir/search/content_search/sqlite/git/session operations).
    Host(HostRequest),
    /// v4 Patch Approval Card execution (`CONTROL` channel, `MutateWorkspace`-gated).
    ApplyPatch(PatchApplyRequest),
    /// v4 subscribe to desktop app callbacks (`GuiOpen`, `BrowserOpen`, `Preview`) over `WORKSPACE_EVENTS`.
    SubscribeAppEvents,
    /// v4 unsubscribe from desktop app callbacks.
    UnsubscribeAppEvents,
    /// v4 single-instance desktop activation / open-path callback.
    GuiOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    /// v4 terminal `$BROWSER` / `forward open` URL hand-off to an attached desktop client.
    BrowserOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<BlockId>,
        url: String,
    },
    /// v4 Side Panel preview request (`lyrel preview`).
    Preview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<BlockId>,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    /// v4 query runtime process health, uptime, and counts (`lyrel status` / `lyrel doctor`).
    RuntimeStatus,
}

/// Runtime health & diagnostics snapshot returned by `Command::RuntimeStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeStatusInfo {
    pub pid: u32,
    pub uptime_secs: u64,
    pub build: String,
    pub os: String,
    pub separator: char,
    pub state_dir: String,
    pub host_id: String,
    pub terminals: usize,
    pub workspaces: usize,
    pub app_subscribers: usize,
}

/// Wire-safe classification of `std::io::ErrorKind` for `Command::Host` RPCs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostRpcErrorKind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    InvalidInput,
    InvalidData,
    Unsupported,
    TimedOut,
    BrokenPipe,
    UnexpectedEof,
    Interrupted,
    FileTooLarge,
    DirectoryNotEmpty,
    NotADirectory,
    IsADirectory,
    #[serde(other)]
    Other,
}

impl From<std::io::ErrorKind> for HostRpcErrorKind {
    fn from(kind: std::io::ErrorKind) -> Self {
        match kind {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            std::io::ErrorKind::InvalidInput => Self::InvalidInput,
            std::io::ErrorKind::InvalidData => Self::InvalidData,
            std::io::ErrorKind::Unsupported => Self::Unsupported,
            std::io::ErrorKind::TimedOut => Self::TimedOut,
            std::io::ErrorKind::BrokenPipe => Self::BrokenPipe,
            std::io::ErrorKind::UnexpectedEof => Self::UnexpectedEof,
            std::io::ErrorKind::Interrupted => Self::Interrupted,
            std::io::ErrorKind::FileTooLarge => Self::FileTooLarge,
            std::io::ErrorKind::DirectoryNotEmpty => Self::DirectoryNotEmpty,
            std::io::ErrorKind::NotADirectory => Self::NotADirectory,
            std::io::ErrorKind::IsADirectory => Self::IsADirectory,
            _ => Self::Other,
        }
    }
}

impl From<HostRpcErrorKind> for std::io::ErrorKind {
    fn from(kind: HostRpcErrorKind) -> Self {
        match kind {
            HostRpcErrorKind::NotFound => Self::NotFound,
            HostRpcErrorKind::PermissionDenied => Self::PermissionDenied,
            HostRpcErrorKind::AlreadyExists => Self::AlreadyExists,
            HostRpcErrorKind::InvalidInput => Self::InvalidInput,
            HostRpcErrorKind::InvalidData => Self::InvalidData,
            HostRpcErrorKind::Unsupported => Self::Unsupported,
            HostRpcErrorKind::TimedOut => Self::TimedOut,
            HostRpcErrorKind::BrokenPipe => Self::BrokenPipe,
            HostRpcErrorKind::UnexpectedEof => Self::UnexpectedEof,
            HostRpcErrorKind::Interrupted => Self::Interrupted,
            HostRpcErrorKind::FileTooLarge => Self::FileTooLarge,
            HostRpcErrorKind::DirectoryNotEmpty => Self::DirectoryNotEmpty,
            HostRpcErrorKind::NotADirectory => Self::NotADirectory,
            HostRpcErrorKind::IsADirectory => Self::IsADirectory,
            HostRpcErrorKind::Other => Self::Other,
        }
    }
}

/// Structured host RPC error preserving `std::io::ErrorKind` across the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRpcError {
    pub kind: HostRpcErrorKind,
    pub message: String,
}

impl HostRpcError {
    pub fn from_io(err: &std::io::Error) -> Self {
        Self {
            kind: HostRpcErrorKind::from(err.kind()),
            message: err.to_string(),
        }
    }

    pub fn into_io(self) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::from(self.kind), self.message)
    }
}

/// Wire representation of a cross-client reconstructible Host Block emitted by `host.luau`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBlockInfo {
    pub plugin_id: String,
    pub kind: String,
    pub title: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    Probe(Uuid),
    Attached(Attachment),
    Reply(ClientResponse),
    History(HistoryPage),
    SaveProgress {
        id: Uuid,
        received: u64,
    },
    SaveFinished {
        id: Uuid,
        response: ClientResponse,
    },
    Image {
        image: crate::terminal::ImageRef,
        result: Result<ImageHeader, String>,
    },
    Mapping(Option<MapOffer>),
    MappingAccepted {
        id: Uuid,
        file: Option<MappedFile>,
    },
    MappingWithdrawn(Uuid),
    ApiList(ApiCatalog),
    ApiDescribe(Option<MethodDescriptor>),
    Workspace(WorkspaceResponse),
    SurfaceSnapshot {
        surface_id: String,
        result: Result<SurfaceSnapshotHeader, String>,
    },
    Blob {
        blob_id: String,
        result: Result<BlobHeader, String>,
    },
    Agent(AgentResponse),
    ScopesRestricted {
        scopes: Vec<PermissionScope>,
    },
    HostBlocks(Vec<HostBlockInfo>),
    /// v4 connection-level capability negotiation response.
    Hello {
        protocol_version: u16,
        capabilities: Vec<String>,
    },
    /// v4 structured control error (e.g., unknown command) returned without closing the connection.
    Error {
        code: String,
        message: String,
    },
    /// v4 acknowledgement of workspace event subscription with the current authoritative layout.
    WorkspaceSubscribed {
        workspace_id: WorkspaceId,
        layout: WorkspaceLayout,
    },
    /// v4 acknowledgement of workspace event unsubscription.
    WorkspaceUnsubscribed {
        workspace_id: WorkspaceId,
    },
    /// v4 host RPC reply; when `bulk_bytes` is `Some(n)`, `n` payload bytes
    /// follow immediately over 16 KiB `BULK` fragments with `BulkCredit` flow control.
    Host {
        result: Result<HostResponse, HostRpcError>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bulk_bytes: Option<usize>,
    },
    /// v4 result of a `CONTROL`-channel Patch Approval Card execution.
    PatchApplied(PatchApplyResult),
    /// v4 acknowledgement of desktop app-callback subscription.
    AppEventsSubscribed,
    /// v4 acknowledgement of desktop app-callback unsubscription.
    AppEventsUnsubscribed,
    /// v4 delivery result for `GuiOpen`, `BrowserOpen`, and `Preview`.
    AppEventDelivered {
        delivered: bool,
    },
    /// v4 runtime health and diagnostics snapshot.
    RuntimeStatus(RuntimeStatusInfo),
}

/// Workspace-level push events streamed on `WORKSPACE_EVENTS` (v4+),
/// decoupled from per-terminal `EVENTS` journals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceEvent {
    LayoutUpdated {
        layout: WorkspaceLayout,
    },
    GuiOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    BrowserOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<BlockId>,
        url: String,
    },
    Preview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<BlockId>,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceSnapshotHeader {
    pub seq: u64,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobHeader {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    pub bytes: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ImageHeader {
    pub width: usize,
    pub height: usize,
    pub channels: u8,
    pub bytes: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MapProof {
    pub pid: u32,
    pub fd: i32,
    pub nonce: Uuid,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MapOffer {
    pub id: Uuid,
    pub image: crate::terminal::ImageRef,
    pub header: ImageHeader,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MappedFile {
    pub pid: u32,
    pub fd: i32,
    pub device: u64,
    pub inode: u64,
}

pub const HISTORY_ROWS: u16 = 64;
pub const HISTORY_BYTES: u32 = 256 * 1024;
pub const MIN_HISTORY_BYTES: u32 = 1024;

/// A point in the public v2 history of the request's terminal generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub anchor: u64,
    pub grapheme: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct HistoryRequest {
    pub terminal: Terminal,
    /// Exclusive. None starts at the newest retained history.
    pub before: Option<HistoryPoint>,
    pub rows: u16,
    /// Maximum JSON control payload bytes, excluding the envelope.
    pub bytes: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryPage {
    pub terminal: Terminal,
    pub earliest: Option<HistoryPoint>,
    pub truncated: Option<HistoryGap>,
    /// Oldest to newest, including gaps in chronological order.
    pub items: Vec<HistoryItem>,
    /// None means there is no earlier page.
    pub next: Option<HistoryPoint>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum HistoryItem {
    Row(HistoryRow),
    Gap(HistoryGap),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryRow {
    pub start: HistoryPoint,
    pub end_grapheme: u64,
    pub wrapped: bool,
    pub runs: Vec<StyleRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryGap {
    pub first: HistoryPoint,
    pub end: HistoryPoint,
    pub reason: HistoryLoss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryLoss {
    Quota,
    MissingPage,
    DamagedPage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub client: Uuid,
    /// Acknowledge consecutive events after this cursor.
    pub cursor: EventCursor,
    pub gap: Option<Gap>,
    pub reliable_bytes: usize,
    #[serde(default)]
    pub logical_history: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gap {
    pub requested: EventCursor,
    pub process: Process,
    pub controller: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCursor {
    pub stream: Uuid,
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramRecord {
    pub id: String,
    pub state: ProgramState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    pub updated: u64,
    pub semantic_version: u64,
    pub result_version: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatusSnapshot {
    pub semantic_version: u64,
    pub result_version: u64,
    pub records: Vec<ProgramRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandBoundary {
    pub start_anchor: u64,
    pub end_anchor: u64,
    pub cmdline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    Process(Process),
    Controller(Option<Uuid>),
    ProgramStatus(ProgramStatusSnapshot),
    CommandBoundary(CommandBoundary),
    Lifecycle(LifecycleEvent),
    PtyConfirmRequest {
        confirm_id: Uuid,
        target_block: BlockId,
        sender: SenderIdentity,
        submit: bool,
        preview: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub cursor: EventCursor,
    pub change: Change,
}

/// Terminal cell dimensions in pixels, reported by the controlling window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellSize {
    pub w: u32,
    pub h: u32,
}

/// Optional live environment metadata reported alongside window visibility.
///
/// Every field is omitted on the wire when `None` so older runtimes and older
/// clients interoperate unchanged (ADR-0006 / ADR-0015).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SurfaceEnvironment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour12: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceFrame {
    Ops {
        surface_id: String,
        seq: u64,
        payload: serde_json::Value,
    },
    PaintAck {
        surface_id: String,
        seq: u64,
    },
    Event {
        surface_id: String,
        event: serde_json::Value,
    },
    Visibility {
        visible: bool,
        #[serde(flatten)]
        environment: SurfaceEnvironment,
    },
    SnapshotAvailable {
        surface_id: String,
        seq: u64,
        bytes: usize,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DisplayAck {
    Applied(u64),
    /// Drop the baseline and return credit through the latest received frame.
    Resync(Option<u64>),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Display {
    pub screen: Screen,
    pub base_rev: Option<u64>,
    rows: Vec<PackedRow>,
    resources: Option<ViewportResources>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PackedRow {
    index: u16,
    anchor: u64,
    wrapped: bool,
    runs: Vec<PackedRun>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PackedRun {
    column: u16,
    style: Style,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hyperlink: Option<Hyperlink>,
    text: String,
    /// UTF-8 byte lengths in display-cell order. Zero denotes a wide continuation.
    lengths: Vec<u32>,
}

impl From<Frame> for Display {
    fn from(frame: Frame) -> Self {
        Self {
            screen: frame.screen,
            base_rev: frame.base_rev,
            rows: frame
                .rows
                .into_iter()
                .map(|row| PackedRow {
                    index: row.index,
                    anchor: row.anchor,
                    wrapped: row.wrapped,
                    runs: row
                        .runs
                        .into_iter()
                        .map(|run| {
                            let mut text =
                                String::with_capacity(run.cells.iter().map(String::len).sum());
                            let lengths = run
                                .cells
                                .into_iter()
                                .map(|cell| {
                                    text.push_str(&cell);
                                    cell.len() as u32
                                })
                                .collect();
                            PackedRun {
                                column: run.column,
                                style: run.style,
                                hyperlink: run.hyperlink,
                                text,
                                lengths,
                            }
                        })
                        .collect(),
                })
                .collect(),
            resources: frame.resources,
        }
    }
}

impl TryFrom<Display> for Frame {
    type Error = io::Error;

    fn try_from(frame: Display) -> io::Result<Self> {
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidData, "invalid packed viewport cells");
        let mut rows = Vec::with_capacity(frame.rows.len());
        for row in frame.rows {
            let mut runs = Vec::with_capacity(row.runs.len());
            for run in row.runs {
                let mut remainder = run.text.as_str();
                let mut cells = Vec::with_capacity(run.lengths.len());
                for length in run.lengths {
                    let (cell, rest) = remainder
                        .split_at_checked(length as usize)
                        .ok_or_else(invalid)?;
                    cells.push(cell.to_owned());
                    remainder = rest;
                }
                if !remainder.is_empty() {
                    return Err(invalid());
                }
                runs.push(StyleRun {
                    column: run.column,
                    style: run.style,
                    hyperlink: run.hyperlink,
                    cells,
                });
            }
            rows.push(Row {
                index: row.index,
                anchor: row.anchor,
                wrapped: row.wrapped,
                runs,
            });
        }
        Ok(Self {
            screen: frame.screen,
            base_rev: frame.base_rev,
            rows,
            resources: frame.resources,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_history_cursor_keeps_v2_request_bytes() {
        let json = br#"{"History":{"terminal":{"id":"00000000-0000-0000-0000-000000000001","generation":"00000000-0000-0000-0000-000000000002"},"before":{"anchor":31,"grapheme":73},"rows":64,"bytes":262144}}"#;
        let command = serde_json::from_slice::<Command>(json).unwrap();
        let Command::History(request) = command else {
            panic!("expected a history request");
        };
        assert_eq!(
            request.before,
            Some(HistoryPoint {
                anchor: 31,
                grapheme: 73,
            })
        );
        assert_eq!(
            serde_json::to_vec(&Command::History(request)).unwrap(),
            json
        );
    }

    #[test]
    fn surface_visibility_environment_fields_are_additive_and_backwards_compatible() {
        // Older clients omit environment metadata entirely.
        let legacy = br#"{"kind":"visibility","visible":true}"#;
        let decoded: SurfaceFrame = serde_json::from_slice(legacy).unwrap();
        assert_eq!(
            decoded,
            SurfaceFrame::Visibility {
                visible: true,
                environment: SurfaceEnvironment::default(),
            }
        );
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), legacy);

        // Older runtimes ignore unknown environment fields sent by newer clients.
        let extended = br#"{"kind":"visibility","visible":false,"cell":{"w":11,"h":23},"dark":false,"hour12":true}"#;
        let decoded: SurfaceFrame = serde_json::from_slice(extended).unwrap();
        assert_eq!(
            decoded,
            SurfaceFrame::Visibility {
                visible: false,
                environment: SurfaceEnvironment {
                    cell: Some(CellSize { w: 11, h: 23 }),
                    dark: Some(false),
                    hour12: Some(true),
                },
            }
        );
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), extended);

        // A legacy peer deserializing the extended payload ignores the new keys.
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum LegacySurfaceFrame {
            Visibility { visible: bool },
        }
        let legacy_peer: LegacySurfaceFrame = serde_json::from_slice(extended).unwrap();
        assert!(matches!(
            legacy_peer,
            LegacySurfaceFrame::Visibility { visible: false }
        ));
    }
}

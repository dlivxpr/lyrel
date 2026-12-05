use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::protocol::{MAX_FRAME, read_frame, write_frame};

/// The control dialect this build speaks. A peer that answers the hello with a
/// different number is refused outright, and the number is half of the remote
/// server's filename (`lyrel-server-c{control}p{protocol}`), so moving it also
/// makes a client install the server that matches instead of trusting the one
/// already sitting at that path.
///
/// Move it whenever a variant is added to or removed from [`ControlRequest`],
/// [`ReplyOk`] or [`ControlEvent`]. The [`feature`] strings cover only what a
/// peer can safely ignore — a field added to a message it already decodes. A
/// request it has never heard of is not ignorable: the frame fails to decode
/// and the read loop that failed on it takes the whole link down, which is how
/// a remote workspace opens with no tabs and a git detail pane never fills.
///
/// v6 pays off the drift since v5, which was most of the dialect: the machine
/// tree replaced `WorkspaceList`/`Get`/`Put`/`Delete` with `WorkspaceTree`,
/// `MachineGet` and the tab/pane verbs, `GitStream` arrived with its chunk and
/// end events, and `ReplyOk::Attached` and `FileMeta` went away. All of it
/// shipped against a number that never moved, so every one of those servers
/// still answers the hello and then drops the link on the first call.
///
/// v7 changes no message at all. It is here so that the handling of a dialect
/// refusal — the parked strip, its Update Server button, and the installer
/// refusing to kill a server it has nothing to replace with — can be exercised
/// against the v6 servers already deployed. A number is the only way to reach
/// that path, and a mismatch nobody can reproduce is a mismatch nobody can fix.
///
/// v8 added the project verbs; v9 takes them back out. The dialect this build
/// speaks is v7's again, message for message, but the number does not go back
/// to 7 with it: v8 is deployed, and a number that moves backwards stops being
/// an identity and becomes a coincidence. A 7 on the wire would then mean
/// either "before projects" or "after them" depending on which build put it
/// there, and the handshake — which has nothing but the number — cannot tell
/// the two apart. A v8 peer meeting this one must be turned away, and only a
/// number it has never seen does that.
///
/// v10, like v7, changes no message. It moves because the number is also the
/// only thing that makes a client replace the server on a remote host: a
/// same-dialect install trusts whatever binary already sits at
/// `lyrel-server-c9p6`, and "Update Server" only restarts that same file. So
/// daemon-side fixes shipped under v9 — modes restored on re-attach (#828),
/// the replay ring and clipboard sniffer that never cut an escape sequence in
/// half (#857) — would have stayed on this machine and never reached a remote
/// one. A new filename is what gets them uploaded, at the price of one Update
/// Server per host, which ends the sessions on it.
///
/// v11 replaces the sidebar's hand-made groups. A tab now names a pinned group
/// by id (`TabSetGroup` carries a `GroupId`, not a string), the groups
/// themselves live on the workspace and move as `WorkspaceSetGroups` and
/// `LayoutDelta::GroupsChanged`, and a v10 peer can decode none of that.
///
/// v12 adds `AgentSessions`: the search's Sessions tab in a remote workspace
/// lists the coding-agent sessions of the machine the workspace is on.
/// v13 adds scoped `SessionOperation` requests and removes Cursor-only history
/// directory hints. Both belong to one unpublished cutover; pane framing stays v7.
/// v14 adds independently gated native statistics requests; pane framing stays v7.
/// v15 adds raw symbolic-link/junction target reads; pane framing stays v7.
/// v16 adds whole-host metrics and shared pane presentations; pane framing stays v7.
/// v17 adds versioned segmented reads (`OpenRead`/`ReadChunk`/`CloseRead`), the
/// `FileChanged` refusal and the `host-file-range-v1` feature. A read session
/// keeps one opened file version on the far side instead of reopening a path
/// per segment; pane framing stays v7.
/// v18 adds read-only SQLite browsing (`Sqlite`) and the `sqlite-browse-v1`
/// feature. One request carries the whole operation, so later browsing
/// operations stay additive inside it; pane framing stays v7.
/// v19 lets `AgentSessions` carry a directory: the scoped answer is filtered
/// on the host, before the recent-history cap, so a busy store cannot crowd
/// out the queried directory's own sessions. A v18 peer cannot decode the
/// request and is turned away at the handshake, as with any other dialect
/// change; pane framing stays v7.
/// v20 adds verified pane-process termination (`PaneEndProcessPlan` /
/// `PaneEndProcess`) and the `pane-end-process` feature (#372). The owning
/// daemon plans the scope from its complete walk, then re-verifies each
/// confirmed identity against the live process and the pane's tree before
/// signaling; a peer without the feature is never asked, and the caller's
/// monitor stays read-only instead.
/// v21 adds `DirectoryScan` and the `disk-usage-v1` feature. The owning
/// host scans the directory under a work bound and reports its volume size.
/// v22 adds the bounded native session `SessionBatch` request/reply pair.
/// v23 adds `GitBlob` and the `git-blob-v1` feature: one revision-addressed
/// file version read under a byte bound on the owning host, so the
/// content-aware Diff never transfers an unbounded `git show`. A peer
/// without the feature is never asked; the view keeps its line fallback and
/// names the missing capability instead.
/// v24 adds `PreviewOpen` and its event: the agent-facing entry point that
/// asks the one control link holding a pane's workspace — and negotiated the
/// `preview` capability — to show a Side Panel page without taking keyboard
/// focus. The request is never broadcast: an unclaimed workspace, or one
/// held by a link that did not ask for previews, has no target. `preview` is
/// additive on the wire, while the request and event variants are not.
/// v25 adds controlled Host stdio child processes (ADR-0003) and the
/// `lsp-process-v1` capability: `ResolveExecutable`, `StdioSpawn`,
/// `StdioWrite`, `StdioCloseStdin`, `StdioCredit`, `StdioClose`,
/// `ReplyOk::StdioSpawned`, and `ControlEvent::{StdioOutput, StdioExited}`.
/// A peer without `lsp-process-v1` is never sent stdio process requests.
/// v26 adds whole-host process snapshots (`HostProcs`) and verified
/// whole-host process termination (`HostEndProcess`) gated by `host-procs-v1`.
/// v27 separates closed-tab selection from durable layout acceptance (#516).
/// v28 identifies reopen attempts and acknowledges delivery separately from durable acceptance.
/// v29 adds server-side same-host copy (`CopyPath`, gated by `host-copy-v1`)
/// and chunked streaming file writes (`OpenWrite`/`WriteChunk`/`CommitWrite`/
/// `CancelWrite` + `ReplyOk::WriteOpened`, gated by `host-file-write-v1`),
/// removing the 63 MiB single-frame ceiling for remote file operations (#530).
/// v30 adds ETag-validated conditional reads (`OpenReadValidated`,
/// `ReplyOk::ReadNotModified`, `ReplyOk::ReadValidatedOpened`) and isolated
/// bulk vs control queue scheduling (`bulk-transfer-v1`, #550).
/// v31 adds batched visible-pane attach ticket requests (`RequestAttachTickets`,
/// `ReplyOk::AttachTickets`, gated by `multi-client-v1`, #569) and remote
/// browser hand-off (`ControlRequest::BrowserOpen`, `ReplyOk::BrowserOpen`,
/// `ControlEvent::BrowserOpen`, `browser-handoff-v1`, #573).
/// v32 adds CLI workspace/machine lifecycle verbs (`WorkspaceStop`,
/// `MachineConnect`, `MachineDisconnect`, `ReplyOk::Route`, gated by
/// `workspace-stop-v1` and `machine-link-v1`), explicit focus control
/// (`focus` on `TabCreate`, `PaneSplit`, `LayoutDelta::{TabCreated, TabRestructured}`)
/// so agent-opened task panes do not steal keyboard focus unless requested (#558),
/// and daemon-owned pending-close retention and undo close
/// (`TabClosePending`, `PaneClosePending`, `PendingCloseList`, `UndoClose`,
/// `ReplyOk::{PendingClose, PendingCloses, UndoneClose}`, gated by
/// `undo-close-v1`, #547), and atomic cross-workspace tab transfer
/// (`TabMoveToWorkspace`, gated by `tab-transfer-v1`, #554).
pub const CONTROL_VERSION: u32 = 32;

const DIALECT_MARKER: &str = "speaks control v";

fn dialect_refusal(peer_build: &str, peer: u32, ours: u32) -> String {
    format!("control peer (build {peer_build}) {DIALECT_MARKER}{peer}, this build speaks v{ours}")
}

/// Whether this is a refusal over the control dialect — the whole shape of one,
/// not just the marker.
///
/// Every reader of a `true` here goes on to restate the refusal with
/// [`parse_dialect_refusal`], and one of them parks a link in a state only a
/// person can leave. Two predicates for one question is how those two come
/// apart: a message carrying the marker in some other shape would be parked on
/// and then shown as the raw protocol wording it was supposed to replace.
pub fn is_dialect_refusal(message: &str) -> bool {
    parse_dialect_refusal(message).is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialectRefusal {
    pub peer_build: String,
    pub peer: u32,
    pub ours: u32,
}

pub fn parse_dialect_refusal(message: &str) -> Option<DialectRefusal> {
    const OPEN: &str = "control peer (build ";
    const TAIL: &str = ", this build speaks v";

    let rest = &message[message.find(OPEN)? + OPEN.len()..];
    let (peer_build, rest) = rest.split_once(") ")?;
    let rest = rest.strip_prefix(DIALECT_MARKER)?;
    let (peer, rest) = rest.split_once(TAIL)?;
    let ours: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some(DialectRefusal {
        peer_build: peer_build.to_string(),
        peer: peer.parse().ok()?,
        ours: ours.parse().ok()?,
    })
}

pub fn server_instance() -> &'static str {
    static INSTANCE: OnceLock<String> = OnceLock::new();
    INSTANCE.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

pub fn server_started() -> Instant {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    *STARTED.get_or_init(Instant::now)
}

/// Wall-clock Unix epoch seconds when the server process started.
///
/// Advertised in [`ControlHelloOk::started_at`] so clients can display server
/// uptime from the cached handshake without an extra `Status` round-trip.
pub fn server_started_epoch_secs() -> u64 {
    static STARTED_EPOCH: OnceLock<u64> = OnceLock::new();
    *STARTED_EPOCH.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    })
}

pub const WATCH_BURST_CAP: usize = 1024;

pub const WATCH_COALESCE_WINDOW: Duration = Duration::from_millis(100);

pub mod kind {

    pub const HELLO: u8 = 60;
    pub const REQUEST: u8 = 61;
    pub const REQUEST_BLOB: u8 = 62;
    pub const CANCEL: u8 = 63;

    pub const HELLO_OK: u8 = 60;
    pub const RESPONSE: u8 = 61;
    pub const RESPONSE_BLOB: u8 = 62;
    pub const EVENT: u8 = 63;
}

pub const GIT_STREAM_CHUNK: usize = 64 * 1024;

pub const GIT_STREAM_CHUNK_MAX: usize = crate::daemon::protocol::MAX_FRAME / 2;

pub const GIT_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

pub const MAX_CONCURRENT_GIT_STREAMS: usize = 8;

/// Maximum payload bytes carried in one [`ControlEvent::StdioOutput`] frame.
/// Kept modest so high-volume stdio output yields the connection Sink between
/// chunks and cannot starve concurrent file/Git control RPCs.
pub const STDIO_CHUNK_BYTES: usize = 32 * 1024;

/// Initial per-process receive window (bytes) granted to the server for
/// [`ControlEvent::StdioOutput`] frames. The server pauses reading from the
/// child once this window is exhausted until the client posts
/// [`ControlRequest::StdioCredit`].
pub const STDIO_INITIAL_WINDOW_BYTES: u32 = 256 * 1024;

/// Consumed-byte threshold at which [`RemoteHost`] posts a
/// [`ControlRequest::StdioCredit`] frame to replenish the server's send window.
pub const STDIO_WINDOW_REFILL_THRESHOLD: u32 = 128 * 1024;

/// Maximum concurrent controlled stdio child processes one control connection
/// may hold open on `lyrel-server`.
pub const MAX_CONCURRENT_STDIO_PROCESSES: usize = 32;

pub mod feature {
    pub const CONTROL: &str = "control";
    pub const HOST_RPC: &str = "host-rpc";
    /// Raw symbolic-link/junction targets; older peers must be upgraded first.
    pub const READ_LINK: &str = "host-read-link-v1";
    /// Versioned segmented reads: [`ControlRequest::OpenRead`],
    /// [`ControlRequest::ReadChunk`] and [`ControlRequest::CloseRead`]. A peer
    /// without it is asked for nothing; the caller sees `Unsupported` rather
    /// than a whole-file read pretending to be one version.
    pub const FILE_RANGE: &str = "host-file-range-v1";
    /// Read-only SQLite browsing: [`ControlRequest::Sqlite`] carrying one
    /// [`crate::host::sqlite::SqliteRequest`]. A peer without it is asked for
    /// nothing, and the caller sees `Unsupported` rather than an empty schema.
    pub const SQLITE_BROWSE: &str = "sqlite-browse-v1";
    /// The peer answers [`ControlRequest::GitBlob`] on the owning host: one
    /// revision-addressed file version, bounded before it crosses the wire.
    /// A peer without it is never asked — a `Git` request would carry the
    /// whole `git show` output — and the content-aware Diff shows its line
    /// fallback with the missing-capability reason (#389).
    pub const GIT_BLOB: &str = "git-blob-v1";
    pub const HOST_METRICS: &str = "host-metrics-v1";
    /// The peer's `HostMetrics` answer may carry `lyrel_usage`: its own
    /// daemon process stamped with the control instance. Appended as an
    /// ignorable field on control v19, so a peer without the name simply
    /// answers without the field and a client without it drops it on decode.
    pub const LYREL_USAGE: &str = "lyrel-usage-v1";
    /// The peer answers [`ControlRequest::DirectoryScan`] on the owning host.
    pub const DISK_USAGE: &str = "disk-usage-v1";
    pub const MACHINE_TREE: &str = "machine-tree";
    pub const WORKBENCH_LAYOUT: &str = "workbench-layout-v1";
    pub const STDIO_BRIDGE: &str = "stdio-bridge";
    /// The peer can say what is running inside one of its panes, and what that
    /// is listening on. Without it a remote pane's processes and ports are
    /// simply unknown here: the pane lives in the peer's registry, and the
    /// local daemon this client would otherwise ask has never heard of it.
    pub const PANE_PROCS: &str = "pane-procs";
    /// The peer can end a process in one of its panes — or the process's whole
    /// verified subtree — after re-checking identity and pane ownership on its
    /// own process table (#372). Without it a caller must keep its process
    /// monitor read-only: the far side cannot vouch for a scope, and signaling
    /// through a heuristic guess is how an innocent reused pid gets killed.
    pub const PANE_END_PROCESS: &str = "pane-end-process";
    /// The peer can put a tab to sleep: mark it in the tree and stop its panes
    /// while keeping their screens (#762). Needs both a tree and panes, so a
    /// peer serving either alone does not say it.
    pub const TAB_HIBERNATE: &str = "tab-hibernate";
    /// The peer answers [`ControlRequest::SearchContent`] — find in files for
    /// the right panel's Search tab. A peer without it has never heard of the
    /// request, and sending it would take the link down, so a client asks for
    /// the name first and tells the user the server needs updating instead.
    pub const CONTENT_SEARCH: &str = "content-search";
    /// The peer keeps each workspace's recently closed tabs in its tree and
    /// answers the recently closed tab selection, acceptance, and finish requests.
    /// Like [`TAB_HIBERNATE`], this needs
    /// a tree and panes — the entries and the screens they restore from.
    /// Without it a client closes and reopens tabs the way it always did, from
    /// a list of its own that ends with the window.
    pub const CLOSED_TABS: &str = "closed-tabs";
    /// Native session preparation; never send the new request to older peers.
    pub const SESSION_OPERATIONS: &str = "session-operations-v1";
    /// The peer can resume one exact Antigravity CLI conversation. History is
    /// read through `sqlite-browse-v1` + `agent-environment`, but the session
    /// operation itself executes there, so an older peer must be refused
    /// before the request reaches the wire.
    pub const ANTIGRAVITY: &str = "antigravity-v1";
    pub const AGENT_ENVIRONMENT: &str = "agent-environment";
    pub const HERMES_HISTORY: &str = "hermes-history-v1";
    /// Optional since_ms in AgentStates; absent means unknown age.
    pub const AGENT_STATE_AGE: &str = "agent-state-age";
    pub const HERMES_STATISTICS: &str = "hermes-statistics-v1";
    pub const OPENCODE_STATISTICS: &str = "opencode-statistics-v1";
    /// The peer can prepare and execute a bounded native session batch.
    pub const SESSION_BATCH: &str = "session-batch-v1";
    /// Whole-host samples include receive and transmit rates when available.
    pub const HOST_NETWORK_METRICS: &str = "host-network-metrics-v1";
    /// The peer accepts workspace HTML file paths in [`ControlRequest::PreviewOpen`]
    /// and delivers them to GUI links that negotiated `preview_html` (#424).
    pub const PREVIEW_HTML: &str = "preview-html-v1";
    /// Controlled Host stdio child processes and executable lookup (ADR-0003, #457).
    /// A peer without this feature is never sent `ResolveExecutable` or `Stdio*`
    /// requests; the caller sees `Unsupported` instead.
    pub const LSP_PROCESS_V1: &str = "lsp-process-v1";
    /// Whole-host process listing and verified single-process termination.
    pub const HOST_PROCS: &str = "host-procs-v1";
    /// `ControlRequest::GuiOpen` and `ControlEvent::GuiOpen` accept an optional
    /// `machine` route origin key so a remote `lyrel -m <machine> new --open`
    /// can hand off to a local desktop GUI (#533). Additive on v26.
    pub const GUI_OPEN_REMOTE: &str = "gui-open-remote-v1";
    /// Server-side same-host file/directory copy (`ControlRequest::CopyPath`),
    /// preserving executable/permission bits without pulling bytes through the
    /// client (#530). A peer without it is never asked; callers see `Unsupported`.
    pub const HOST_COPY: &str = "host-copy-v1";
    /// Chunked streaming file writes (`OpenWrite`/`WriteChunk`/`CommitWrite`/
    /// `CancelWrite`), removing the single-frame ceiling (#530). A peer without
    /// it is never asked; callers see `Unsupported`.
    pub const FILE_WRITE: &str = "host-file-write-v1";
    pub const DOCUMENT_WRITE: &str = "document-write-v1";
    /// ETag-validated conditional reads (`OpenReadValidated`) and isolated bulk
    /// transport scheduling (#550). A peer without it is never sent
    /// `OpenReadValidated`; callers see `Unsupported`.
    pub const BULK_TRANSFER: &str = "bulk-transfer-v1";
    /// Batched visible-pane attach tickets (`RequestAttachTickets`, #569).
    /// A peer without it is never sent `RequestAttachTickets`; callers see
    /// `Unsupported`.
    pub const MULTI_CLIENT: &str = "multi-client-v1";
    /// Remote browser hand-off (`ControlRequest::BrowserOpen`,
    /// `ReplyOk::BrowserOpen`, `ControlEvent::BrowserOpen`, #573). A peer
    /// without it is never sent `BrowserOpen`; callers see an explicit
    /// unsupported error instead.
    pub const BROWSER_HANDOFF: &str = "browser-handoff-v1";
    /// Stop all running shells in a workspace while keeping its layout
    /// (`ControlRequest::WorkspaceStop`, #558).
    pub const WORKSPACE_STOP: &str = "workspace-stop-v1";
    /// Open or drop SSH machine links through the local daemon
    /// (`ControlRequest::MachineConnect`, `ControlRequest::MachineDisconnect`, #558).
    pub const MACHINE_LINK: &str = "machine-link-v1";
    /// Daemon-owned 60-second pending-close retention and undo close for panes
    /// and tabs (`TabClosePending`, `PaneClosePending`, `PendingCloseList`,
    /// `UndoClose`, #547). Needs both a tree and panes.
    pub const UNDO_CLOSE: &str = "undo-close-v1";
    /// Atomic cross-workspace tab transfer within a single daemon
    /// (`ControlRequest::TabMoveToWorkspace`, #554). Keeps every pane process
    /// and record intact across the move.
    pub const TAB_TRANSFER: &str = "tab-transfer-v1";
}

pub use crate::host::{
    ContentLimits, ContentQuery, ContentResults, Entry, MTime, Meta, Output, SearchHit,
};

pub use crate::core::shells::{DetectedShell, ShellInventory};

pub use crate::core::machine::{
    Axis, LayoutDelta, Machine, PaneSeed, PendingClose, PendingCloseId, ReopenedTab, Side, Tab,
    TabId, UndoneClose,
};
pub use crate::core::session::WorkspaceId;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlRequest {
    Ping,
    HostMetrics,
    HostProcs,
    HostEndProcess {
        target: crate::daemon::protocol::ProcIdentity,
    },
    DirectoryScan {
        path: String,
    },

    ReadDir {
        dir: String,
        root: Option<String>,
    },
    Stat {
        path: String,
    },
    Exists {
        path: String,
    },
    Canonicalize {
        path: String,
    },
    /// Read the stored target without canonicalization. Gated on [`feature::READ_LINK`].
    ReadLink {
        path: String,
    },
    ReadFile {
        path: String,
        max_bytes: u64,
    },
    /// Open one file version on the peer and keep it open. Gated on
    /// [`feature::FILE_RANGE`]; the reply carries the far-side session id.
    OpenRead {
        path: String,
    },
    /// Open one file version on the peer validated with a strong content ETag.
    /// Gated on [`feature::BULK_TRANSFER`]. Answers [`ReplyOk::ReadNotModified`]
    /// when `if_none_match` matches the source's current ETag, or
    /// [`ReplyOk::ReadValidatedOpened`] otherwise.
    OpenReadValidated {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        if_none_match: Option<String>,
    },
    /// The next bytes of an open read session, at most `max_bytes`.
    ReadChunk {
        session: u64,
        max_bytes: u64,
    },
    /// End a read session early and release its handle. Safe for a peer to
    /// ignore when the session is already gone.
    CloseRead {
        session: u64,
    },
    /// One read-only SQLite operation. Gated on [`feature::SQLITE_BROWSE`];
    /// the peer opens, pages, closes and reports a bounded read view. Only
    /// schema metadata and bounded rows cross the wire, never the file.
    Sqlite {
        request: Box<crate::host::sqlite::SqliteRequest>,
    },
    Search {
        roots: Vec<String>,
        query: String,
        limit: u64,
        max_dirs: u64,
        show_hidden: bool,
    },
    /// Find in files. Gated on [`feature::CONTENT_SEARCH`].
    SearchContent {
        roots: Vec<String>,
        query: ContentQuery,
        limits: ContentLimits,
    },

    WriteFile(FileWriteTarget),
    /// Open a streaming write session targeting `path` on the peer. Gated on
    /// [`feature::FILE_WRITE`]; answers [`ReplyOk::WriteOpened`].
    OpenWrite {
        path: String,
    },
    /// Append the accompanying binary request blob (up to `SEGMENT_BYTES_MAX`)
    /// to an open write session. Gated on [`feature::FILE_WRITE`].
    WriteChunk {
        session: u64,
    },
    /// Flush and atomically publish an open write session at its target path.
    /// Gated on [`feature::FILE_WRITE`]; answers [`ReplyOk::Meta`].
    CommitWrite {
        session: u64,
    },
    /// Abort an open write session and discard its temporary staging file.
    /// Safe for a peer to ignore when the session is already gone.
    CancelWrite {
        session: u64,
    },
    /// Server-side copy of a file or directory tree on the owning Host,
    /// preserving permission bits without transferring payload bytes through
    /// the client. Gated on [`feature::HOST_COPY`].
    CopyPath {
        from: String,
        to: String,
    },
    CreateFileNew {
        path: String,
    },
    CreateDir {
        path: String,
        recursive: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Remove {
        path: String,
        recursive: bool,
    },

    RepoRoot {
        path: String,
    },
    Git {
        cwd: String,
        args: Vec<String>,
    },
    GitStream {
        id: u64,
        cwd: String,
        args: Vec<String>,
    },
    /// One file version from a git revision expression (`rev:path`, or
    /// `:path` for the index), bounded by `max_bytes` on the owning host.
    /// Gated on [`feature::GIT_BLOB`]; the bytes ride as the reply blob and
    /// `present` distinguishes an empty file from an absent side.
    GitBlob {
        cwd: String,
        spec: String,
        max_bytes: u64,
    },

    Shells,

    /// Past supported coding-agent sessions on this machine. `directory`,
    /// when set, scopes the answer to sessions that ran there, matched on
    /// this host before the recent cap is applied.
    AgentSessions {
        #[serde(default)]
        directory: Option<String>,
    },
    SessionOperation {
        request: Box<crate::host::session_operations::SessionOperation>,
    },
    OpenCodeSessions {
        request: Box<crate::host::session_operations::SessionOperation>,
    },
    OpenCodeStatistics {
        request: Box<crate::host::session_operations::SessionOperation>,
    },
    HermesSessions {
        request: Box<crate::host::session_operations::SessionOperation>,
    },
    HermesStatistics {
        request: Box<crate::host::session_operations::SessionOperation>,
    },
    SessionBatch {
        request: Box<crate::host::session_operations::batch::SessionBatchRequest>,
    },

    WatchOpen {
        dirs: Vec<String>,
    },
    WatchSet {
        id: u64,
        dirs: Vec<String>,
    },
    WatchClose {
        id: u64,
    },

    /// Resolve an executable name or path on the owning Host. Gated on
    /// [`feature::LSP_PROCESS_V1`].
    ResolveExecutable {
        program: String,
    },
    /// Spawn a controlled stdio child process on the owning Host. Gated on
    /// [`feature::LSP_PROCESS_V1`]. The client assigns `id` so early output or
    /// exit events arriving before the reply are never missed.
    StdioSpawn {
        id: u64,
        program: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        env: std::collections::BTreeMap<String, String>,
    },
    /// Write the accompanying binary request blob to a running stdio child's
    /// stdin. Gated on [`feature::LSP_PROCESS_V1`].
    StdioWrite {
        id: u64,
    },
    /// Close a running stdio child's stdin (sending EOF) without killing it.
    /// Gated on [`feature::LSP_PROCESS_V1`].
    StdioCloseStdin {
        id: u64,
    },
    /// Replenish the server's outbound flow-control window for a stdio child
    /// by `bytes`. Gated on [`feature::LSP_PROCESS_V1`].
    StdioCredit {
        id: u64,
        bytes: u32,
    },
    /// Terminate and reap a stdio child process owned by this connection.
    /// Gated on [`feature::LSP_PROCESS_V1`].
    StdioClose {
        id: u64,
    },

    WorkspaceAttach {
        id: String,
    },
    WorkspaceDetach {
        id: String,
    },

    GuiOpen {
        path: Option<String>,
        /// A workspace that already exists on this machine, for the GUI to
        /// open a window onto. Without it the GUI picks its own — which is
        /// what `lyrel [PATH]` wants, and what a workspace the CLI just made
        /// does not: that one has an id, and any other window would be the
        /// wrong one.
        #[serde(default)]
        workspace: Option<WorkspaceId>,
        /// Optional remote route origin key (e.g. `user@host:port` or
        /// `wsl:<distro>`) when asking a local desktop GUI to open a workspace
        /// created on a connected remote machine (#533). Gated on
        /// [`feature::GUI_OPEN_REMOTE`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },

    /// An agent's request to show one page in the Side Panel of the control
    /// link that currently holds the requesting pane's workspace and
    /// negotiated preview delivery (#393).
    ///
    /// The owning daemon resolves `pane` to its workspace and Host from its
    /// own tree — never from a client-supplied workspace — and refuses a
    /// pane it does not serve. Delivery is targeted, never broadcast: an
    /// unclaimed workspace, or one held by a link that did not ask for
    /// previews, answers `false`. The receiving GUI reveals the page without
    /// taking keyboard focus or activating a window. `scratch` is an
    /// absolute directory on that pane's Host where the explicit user share
    /// action may later write a screenshot; the owning daemon accepts an
    /// absolute path from its caller and otherwise resolves one in its own
    /// temporary directory, so a client routed through `-m` never guesses
    /// another machine's paths. A web page never supplies it.
    PreviewOpen {
        pane: u64,
        url: String,
        scratch: String,
        /// Workspace-local or absolute HTML file path resolved and
        /// canonicalized by the owning daemon (#424). Additive on v24.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    /// Open an `http(s)://` URL in the OS system browser of the desktop client
    /// attached to `pane`'s workspace (#573). Gated on [`feature::BROWSER_HANDOFF`].
    ///
    /// When `client` is `None` and multiple desktop clients make the target
    /// ambiguous, the daemon answers [`BrowserOpenOutcome::Ambiguous`] without
    /// opening anything so the caller can prompt the user to select a client.
    BrowserOpen {
        pane: u64,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },

    MachineGet,
    WorkspaceTree {
        workspace: WorkspaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workbench: Option<WorkbenchCommand>,
    },
    WorkspaceSidecarGet {
        remote: crate::core::session::RemoteRef,
    },
    WorkspaceSidecarApply {
        remote: crate::core::session::RemoteRef,
        updates: Vec<crate::core::pane_sidecar::SidecarUpdate>,
        #[serde(default)]
        panes: Vec<PaneSeed>,
    },
    WorkspaceCreate {
        name: Option<String>,
        #[serde(default)]
        workspace: Option<WorkspaceId>,
    },
    WorkspaceRename {
        workspace: WorkspaceId,
        name: Option<String>,
    },
    WorkspaceRemove {
        workspace: WorkspaceId,
    },
    /// Stop every running shell in `workspace` while keeping its tab/pane
    /// layout intact (tabs are marked hibernated and their panes stopped).
    /// Answers [`ReplyOk::Panes`] with the pane IDs stopped. Gated on
    /// [`feature::WORKSPACE_STOP`].
    WorkspaceStop {
        workspace: WorkspaceId,
    },
    WorkspaceTouch {
        workspace: WorkspaceId,
    },
    WorkspaceSetActiveTab {
        workspace: WorkspaceId,
        tab: TabId,
    },
    TabCreate {
        workspace: WorkspaceId,
        at: Option<u64>,
        pane: PaneSeed,
        #[serde(default)]
        tab: Option<TabId>,
        /// Move keyboard focus to the new tab in attached GUIs when `true`.
        /// Defaults to `false` so agent/CLI-opened tabs never steal focus.
        #[serde(default, skip_serializing_if = "is_false")]
        focus: bool,
    },
    TabClose {
        workspace: WorkspaceId,
        tab: TabId,
    },
    /// Close a tab into the workspace's recently-closed list rather than for
    /// good: the peer stops its panes keeping their screens, so a later
    /// [`Self::TabReopen`] — from any client, after any restart — can put it
    /// back. `panes` is every pane the client held in the tab; any the tree
    /// never recorded there are ended outright. Answers the panes stopped.
    /// Gated on [`feature::CLOSED_TABS`].
    TabCloseRemembered {
        workspace: WorkspaceId,
        tab: TabId,
        #[serde(default)]
        panes: Vec<u64>,
    },
    /// Close a tab into the daemon's 60-second pending-close retention table
    /// (#547): its processes stay alive so [`Self::UndoClose`] can restore the
    /// same tab, layout, and PIDs. On expiry the daemon saves screens, stops
    /// processes, and moves the tab into 24-hour closed-tab history.
    /// Gated on [`feature::UNDO_CLOSE`].
    TabClosePending {
        workspace: WorkspaceId,
        tab: TabId,
        #[serde(default)]
        panes: Vec<u64>,
    },
    /// Close a single pane into the daemon's 60-second pending-close retention
    /// table (#547): its process stays alive so [`Self::UndoClose`] can restore
    /// the same pane and PID in its original layout position.
    /// Gated on [`feature::UNDO_CLOSE`].
    PaneClosePending {
        workspace: WorkspaceId,
        pane: u64,
    },
    /// List active (non-expired) daemon-retained pending closes for a workspace
    /// with freshly computed remaining milliseconds (#547).
    /// Gated on [`feature::UNDO_CLOSE`].
    PendingCloseList {
        workspace: WorkspaceId,
    },
    /// Undo a daemon-retained pending close (by id, or newest in workspace)
    /// while its retention window is still open (#547).
    /// Gated on [`feature::UNDO_CLOSE`].
    UndoClose {
        workspace: WorkspaceId,
        #[serde(default)]
        id: Option<PendingCloseId>,
    },
    /// Return the outstanding reopen, or reserve the named or most recent closed tab.
    /// Answers [`ReplyOk::ReopenedTab`] without releasing its layout or screens.
    /// Gated on [`feature::CLOSED_TABS`].
    TabReopen {
        workspace: WorkspaceId,
        #[serde(default)]
        tab: Option<TabId>,
    },
    /// Accept a reserved layout before starting any successor panes. Returns
    /// [`ReplyOk::ReopenedTab`] after the original tab identity and all its
    /// pane references are durable, using the current layout on a retry.
    TabAcceptReopen {
        workspace: WorkspaceId,
        tab: TabId,
        attempt: uuid::Uuid,
        at: u64,
    },
    /// Confirm the client applied an accepted reopen. This releases the
    /// receipt, leaving the open layout and any pending screens untouched.
    TabFinishReopen {
        workspace: WorkspaceId,
        attempt: uuid::Uuid,
    },
    TabRename {
        workspace: WorkspaceId,
        tab: TabId,
        name: Option<String>,
    },
    TabMove {
        workspace: WorkspaceId,
        tab: TabId,
        to: u64,
    },
    /// Atomically move `tab` from workspace `from` to workspace `to` on this
    /// daemon, preserving every pane record and running process (#554).
    /// Gated on [`feature::TAB_TRANSFER`].
    TabMoveToWorkspace {
        from: WorkspaceId,
        to: WorkspaceId,
        tab: TabId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    TabSetGroup {
        workspace: WorkspaceId,
        tab: TabId,
        group: Option<crate::core::group_key::GroupId>,
        /// The auto group the tab last resolved to — see `Tab::last_auto`.
        #[serde(default)]
        last_auto: Option<crate::core::group_key::AutoKey>,
    },
    /// The workspace's pinned sidebar groups and folds, replaced whole.
    WorkspaceSetGroups {
        workspace: WorkspaceId,
        groups: crate::core::group_key::WorkspaceGroups,
    },
    /// Put a tab to sleep or mark it awake. Going to sleep, the peer also
    /// stops every pane the tab holds, keeping each one's screen on disk for
    /// the wake to restore; waking only clears the mark, because the panes a
    /// wake brings up are spawned by the client like any restored pane.
    /// Answers the tab's panes. Gated on [`feature::TAB_HIBERNATE`].
    TabSetHibernated {
        workspace: WorkspaceId,
        tab: TabId,
        hibernated: bool,
    },
    PaneSplit {
        workspace: WorkspaceId,
        pane: u64,
        axis: Axis,
        ratio: f32,
        new: PaneSeed,
        first: bool,
        /// Move keyboard focus to the new pane in attached GUIs when `true`.
        /// Defaults to `false` so agent-opened task panes appear alongside the
        /// user's work without stealing keyboard focus (#558).
        #[serde(default, skip_serializing_if = "is_false")]
        focus: bool,
    },
    PaneClose {
        workspace: WorkspaceId,
        pane: u64,
    },
    PaneSetPresentation {
        workspace: WorkspaceId,
        pane: u64,
        pip: bool,
        fallback: Option<u64>,
        #[serde(default)]
        restore: Option<crate::core::machine::PipPane>,
    },
    PanePark {
        workspace: WorkspaceId,
        pane: u64,
        #[serde(default)]
        restore: Option<crate::core::machine::PipPane>,
    },
    PaneRestore {
        workspace: WorkspaceId,
        pane: u64,
        fallback: Option<u64>,
    },
    PaneSetPipGeometry {
        workspace: WorkspaceId,
        pane: u64,
        geometry: Option<crate::core::machine::PipGeometry>,
    },
    PaneSetRatio {
        workspace: WorkspaceId,
        tab: TabId,
        path: Vec<Side>,
        ratio: f32,
    },
    PaneMove {
        workspace: WorkspaceId,
        pane: u64,
        to: u64,
        axis: Axis,
        first: bool,
    },
    PaneReplace {
        workspace: WorkspaceId,
        old: u64,
        new: PaneSeed,
    },

    AgentStates,
    /// What is running inside one of the peer's panes, and what it is
    /// listening on. `pane_id` is the peer's own id for it — the same one the
    /// client spawned the pane with.
    PaneProcs {
        pane_id: u64,
    },
    /// The scope an End Process action would cover, computed by the daemon
    /// that owns the pane from its complete walk — never from the client's
    /// capped snapshot. `started` is the birth stamp the client's selected row
    /// carries; a live process whose stamp does not match, or that no longer
    /// belongs to the pane's tree, refuses the plan. Answered with
    /// [`ReplyOk::EndProcessPlan`].
    PaneEndProcessPlan {
        pane_id: u64,
        pid: u32,
        started: Option<u64>,
    },
    /// Terminate exactly the confirmed identities, in the order the plan gave
    /// them. The owning daemon re-verifies each identity against the live
    /// process and the pane's tree immediately before signaling it, drops any
    /// that have drifted, and never adds a process the client did not confirm.
    /// Answered with [`ReplyOk::EndProcessReport`], one entry per confirmed
    /// identity.
    PaneEndProcess {
        pane_id: u64,
        scope: Vec<crate::daemon::protocol::ProcIdentity>,
    },
    /// Request single-use attach tickets for a batch of visible panes in one
    /// control round-trip so a reconnecting client can open read-only data
    /// connections without per-pane control queries (#569).
    RequestAttachTickets {
        pane_ids: Vec<u64>,
    },
    Routes,
    /// Open (or reuse) a daemon-managed SSH link for the named saved profile.
    /// Answers [`ReplyOk::Route`]. Gated on [`feature::MACHINE_LINK`].
    MachineConnect {
        profile: String,
    },
    /// Deliberately disconnect a daemon-managed machine link (remote server
    /// keeps running). Answers [`ReplyOk::Route`]. Gated on
    /// [`feature::MACHINE_LINK`].
    MachineDisconnect {
        machine: String,
    },
    Status,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One pane's batched attach ticket issued by the owning daemon (#569).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneAttachTicket {
    pub pane_id: u64,
    /// Single-use attach token; `None` if `pane_id` is not live on this daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    pub current_seq: u64,
    pub oldest_seq: u64,
    pub has_controller: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<crate::daemon::protocol::WinSize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneAgentState {
    pub pane_id: u64,
    #[serde(default)]
    #[serde(deserialize_with = "crate::core::cli_agent::deserialize_optional_agent")]
    pub agent: Option<crate::core::cli_agent::CLIAgent>,
    pub state: crate::core::cli_agent::AgentSessionState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteInfo {
    pub key: String,
    pub kind: String,
    pub connected: bool,
}

impl RouteInfo {
    /// The host a link reaches: `build-box` in `me@build-box:22`. `None` for a
    /// key of another shape.
    pub fn host(&self) -> Option<&str> {
        let first = self.key.split('|').next()?;
        let after_user = first.split('@').nth(1)?;
        after_user.split(':').next()
    }

    /// Rebuilds the target to route to this link over the local server, from
    /// its key.
    ///
    /// Routing over a link the server already holds only needs the key's
    /// `user@host:port` — the link is found by it and its credentials are
    /// never used again — so an `auto` auth mode stands in for the profile's.
    /// A jump/proxy chain would need the whole chain rebuilt, which the key
    /// alone cannot do yet.
    pub fn target(&self) -> Result<crate::daemon::router::RouteTarget, String> {
        let unrecognized = || format!("unrecognized machine key '{}'", self.key);
        if self.kind != "ssh" {
            return Err(format!(
                "machine '{}' is a {} link — lyrel can only route over ssh links yet",
                self.key, self.kind
            ));
        }
        if self.key.contains('|') {
            return Err(format!(
                "machine '{}' is reached through a jump/proxy chain, which cannot be rebuilt \
                 from the link key yet — use the GUI for this machine",
                self.key
            ));
        }
        let (user, rest) = self.key.split_once('@').ok_or_else(unrecognized)?;
        let (host, port) = rest.rsplit_once(':').ok_or_else(unrecognized)?;
        let port: u16 = port.parse().map_err(|_| unrecognized())?;
        let spec = serde_json::from_value(serde_json::json!({
            "user": user,
            "host": host,
            "port": port,
            "auth_mode": "auto",
        }))
        .map_err(|e| e.to_string())?;
        Ok(crate::daemon::router::RouteTarget::Ssh(Box::new(spec)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub pid: u32,
    pub uptime_secs: u64,
    pub panes: u64,
    pub control_version: u32,
    pub protocol_version: u32,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub socket: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum FileWriteTarget {
    Unconditional {
        path: String,
    },
    /// An old decoder requires `path`. This form uses a different field so
    /// a conditional write can never become an unconditional legacy write.
    Conditional {
        document_path: String,
        baseline: crate::host::WriteBaseline,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchCommand {
    Get,
    Change(Box<crate::core::machine::workbench::WorkbenchLayoutChange>),
}

impl ControlRequest {
    pub fn write_file(path: String) -> Self {
        Self::WriteFile(FileWriteTarget::Unconditional { path })
    }

    pub fn write_document(document_path: String, baseline: crate::host::WriteBaseline) -> Self {
        Self::WriteFile(FileWriteTarget::Conditional {
            document_path,
            baseline,
        })
    }

    pub fn workspace_tree(workspace: WorkspaceId) -> Self {
        Self::WorkspaceTree {
            workspace,
            workbench: None,
        }
    }

    pub fn workbench_layout(workspace: WorkspaceId) -> Self {
        Self::WorkspaceTree {
            workspace,
            workbench: Some(WorkbenchCommand::Get),
        }
    }

    pub fn workbench_change(
        workspace: WorkspaceId,
        change: crate::core::machine::workbench::WorkbenchLayoutChange,
    ) -> Self {
        Self::WorkspaceTree {
            workspace,
            workbench: Some(WorkbenchCommand::Change(Box::new(change))),
        }
    }

    pub fn deadline(&self) -> Duration {
        use ControlRequest::*;
        match self {
            Ping | HostMetrics | HostProcs => Duration::from_secs(5),
            HostEndProcess { .. } => Duration::from_secs(15),
            DirectoryScan { .. } => Duration::from_secs(30),
            ReadDir { .. }
            | Stat { .. }
            | Exists { .. }
            | Canonicalize { .. }
            | ReadLink { .. }
            | RepoRoot { .. }
            | WatchOpen { .. }
            | WatchSet { .. }
            | WatchClose { .. }
            | ResolveExecutable { .. }
            | StdioCloseStdin { .. }
            | StdioCredit { .. }
            // A poll, on a two-second timer: waiting longer than the gap
            // between asks would only stack up requests behind a peer that has
            // stopped answering.
            | PaneProcs { .. } => Duration::from_secs(5),
            StdioSpawn { .. } | StdioWrite { .. } | StdioClose { .. } => Duration::from_secs(10),
            // Planning is a walk plus one identity read. Termination signals a
            // verified batch and then waits on the same handles for it to take,
            // bounded by one deadline on the daemon side; this deadline sits
            // past that so a slow batch still gets its per-target report
            // instead of a dead link.
            PaneEndProcessPlan { .. } => Duration::from_secs(10),
            PaneEndProcess { .. } => Duration::from_secs(15),
            ReadFile { .. }
            | WriteFile(_)
            | ReadChunk { .. }
            | WriteChunk { .. }
            | OpenReadValidated { .. } => Duration::from_secs(30),
            OpenRead { .. } | CloseRead { .. } | OpenWrite { .. } | CancelWrite { .. } => {
                Duration::from_secs(5)
            }
            CommitWrite { .. } => Duration::from_secs(30),
            CopyPath { .. } => Duration::from_secs(300),
            // The server's own progress handler ends a query on its seconds
            // budget; this deadline sits past it, so the peer still gets to
            // report the timeout as a SQLite error instead of a dead link.
            Sqlite { request } => match &**request {
                crate::host::sqlite::SqliteRequest::Open { .. }
                | crate::host::sqlite::SqliteRequest::Close { .. }
                | crate::host::sqlite::SqliteRequest::Columns { .. } => Duration::from_secs(30),
                crate::host::sqlite::SqliteRequest::Count { query, .. }
                | crate::host::sqlite::SqliteRequest::Page { query, .. }
                | crate::host::sqlite::SqliteRequest::Value { query, .. } => {
                    let seconds = query.seconds.clamp(
                        crate::host::sqlite::QUERY_SECONDS,
                        crate::host::sqlite::QUERY_SECONDS_MAX,
                    );
                    Duration::from_secs(seconds).saturating_add(Duration::from_secs(10))
                }
            },
            CreateFileNew { .. } | CreateDir { .. } | Rename { .. } | Remove { .. } => {
                Duration::from_secs(10)
            }
            Git { .. } | GitStream { .. } | GitBlob { .. } | Search { .. } => {
                Duration::from_secs(20)
            }
            // Past the host's own time budget (`ContentLimits::max_millis`),
            // so a search that ran long still gets to say what it found.
            SearchContent { .. } => Duration::from_secs(30),
            Shells | AgentSessions { .. } => Duration::from_secs(20),
            SessionOperation { .. } | OpenCodeSessions { .. } | OpenCodeStatistics { .. } | HermesSessions { .. } | HermesStatistics { .. } => Duration::from_secs(120),
            SessionBatch { .. } => Duration::from_secs(180),
            WorkspaceAttach { .. } | WorkspaceDetach { .. } => Duration::from_secs(10),
            GuiOpen { .. } => Duration::from_secs(5),
            PreviewOpen { .. } | BrowserOpen { .. } => Duration::from_secs(5),
            MachineGet
            | WorkspaceTree { .. }
            | WorkspaceSidecarGet { .. }
            | WorkspaceSidecarApply { .. }
            | WorkspaceCreate { .. }
            | WorkspaceRename { .. }
            | WorkspaceRemove { .. }
            | WorkspaceTouch { .. }
            | WorkspaceSetActiveTab { .. }
            | TabCreate { .. }
            | TabClose { .. }
            | TabCloseRemembered { .. }
            | TabClosePending { .. }
            | PaneClosePending { .. }
            | PendingCloseList { .. }
            | UndoClose { .. }
            | TabReopen { .. }
            | TabAcceptReopen { .. }
            | TabFinishReopen { .. }
            | TabRename { .. }
            | TabMove { .. }
            | TabMoveToWorkspace { .. }
            | TabSetGroup { .. }
            | WorkspaceSetGroups { .. }
            | TabSetHibernated { .. }
            | PaneSplit { .. }
            | PaneClose { .. }
            | PaneSetPresentation { .. }
            | PanePark { .. }
            | PaneRestore { .. }
            | PaneSetPipGeometry { .. }
            | PaneSetRatio { .. }
            | PaneMove { .. }
            | PaneReplace { .. } => Duration::from_secs(10),
            WorkspaceStop { .. } => Duration::from_secs(30),
            MachineConnect { .. } => Duration::from_secs(60),
            MachineDisconnect { .. } => Duration::from_secs(10),
            AgentStates | Routes | Status | RequestAttachTickets { .. } => Duration::from_secs(5),
        }
    }

    pub fn takes_blob(&self) -> bool {
        matches!(
            self,
            ControlRequest::WriteFile(_)
                | ControlRequest::WriteChunk { .. }
                | ControlRequest::StdioWrite { .. }
        )
    }

    pub fn returns_blob(&self) -> bool {
        matches!(
            self,
            ControlRequest::ReadFile { .. }
                | ControlRequest::ReadChunk { .. }
                | ControlRequest::GitBlob { .. }
        )
    }

    /// Whether this request belongs to the bounded bulk data queue rather than
    /// the low-latency interactive control queue (#550).
    pub fn is_bulk(&self) -> bool {
        matches!(
            self,
            ControlRequest::ReadFile { .. }
                | ControlRequest::ReadChunk { .. }
                | ControlRequest::WriteFile(_)
                | ControlRequest::WriteChunk { .. }
                | ControlRequest::CopyPath { .. }
                | ControlRequest::GitBlob { .. }
                | ControlRequest::DirectoryScan { .. }
                | ControlRequest::Search { .. }
                | ControlRequest::SearchContent { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum ControlReply {
    #[serde(rename = "ok")]
    Ok(ReplyOk),
    #[serde(rename = "err")]
    Err(WireError),
}

impl ControlReply {
    pub fn into_result(self) -> io::Result<ReplyOk> {
        match self {
            ControlReply::Ok(v) => Ok(v),
            ControlReply::Err(e) => Err(e.into_io()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyOk {
    Unit,
    Pong,
    HostMetrics(crate::host::metrics::HostMetrics),
    HostProcs(crate::daemon::protocol::HostProcs),
    HostEndProcess(crate::daemon::protocol::EndProcessOutcome),
    DiskUsage(crate::host::disk::DiskUsage),
    Entries(Vec<Entry>),
    Meta(Meta),
    Bool(bool),
    Path(String),
    OptPath(Option<String>),
    FileMeta {
        meta: Meta,
    },
    /// One bound read session and the version it carries.
    ReadOpened {
        session: u64,
        meta: Meta,
    },
    /// Cached ETag matched the source file; no bytes need to be transferred.
    ReadNotModified {
        meta: Meta,
        etag: String,
    },
    /// One bound read session whose strong ETag differed from `if_none_match`
    /// (or no ETag was supplied).
    ReadValidatedOpened {
        session: u64,
        meta: Meta,
        etag: String,
    },
    /// One open streaming write session.
    WriteOpened {
        session: u64,
    },
    /// One revision-addressed file version; `present` separates an absent
    /// side from an empty file, and `len` is the byte count of the blob that
    /// travels with this reply.
    GitBlob {
        present: bool,
        len: u64,
    },
    Hits(Vec<SearchHit>),
    ContentHits(ContentResults),
    Output(Output),
    WatchId(u64),
    StdioSpawned {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    Shells(ShellInventory),
    AgentSessions(Vec<crate::core::agent_history::PastSession>),
    SessionOperation(
        Box<
            Result<
                crate::host::session_operations::PreparedSession,
                crate::host::session_operations::SessionOperationError,
            >,
        >,
    ),
    OpenCodeSessions(
        Box<
            Result<
                Vec<crate::core::agent_history::PastSession>,
                crate::host::session_operations::SessionOperationError,
            >,
        >,
    ),
    OpenCodeStatistics(
        Box<
            Result<
                crate::host::session_operations::opencode::OpenCodeStatistics,
                crate::host::session_operations::SessionOperationError,
            >,
        >,
    ),
    HermesSessions(
        Box<
            Result<
                Vec<crate::core::agent_history::PastSession>,
                crate::host::session_operations::SessionOperationError,
            >,
        >,
    ),
    HermesStatistics(
        Box<Result<serde_json::Value, crate::host::session_operations::SessionOperationError>>,
    ),
    SessionBatch(
        Box<
            Result<
                crate::host::session_operations::batch::SessionBatchReply,
                crate::host::session_operations::SessionOperationError,
            >,
        >,
    ),
    Attached {
        took_over_from: Option<String>,
    },
    MachineTree(Box<Machine>),
    WorkspaceTree(Box<crate::core::machine::Workspace>),
    WorkspaceSidecar(Option<Box<crate::core::pane_sidecar::SidecarSnapshot>>),
    TabTree(Box<Tab>),
    /// The answer to [`ControlRequest::Sqlite`].
    Sqlite(Box<crate::host::sqlite::SqliteReply>),
    /// The answer to tab selection and acceptance. Selection returns `None`
    /// when the workspace has nothing left to reopen.
    ReopenedTab(Option<Box<ReopenedTab>>),
    /// The answer to [`ControlRequest::TabClosePending`] and
    /// [`ControlRequest::PaneClosePending`] (#547).
    PendingClose(Box<PendingClose>),
    /// The answer to [`ControlRequest::PendingCloseList`] (#547).
    PendingCloses(Vec<PendingClose>),
    /// The answer to [`ControlRequest::UndoClose`] (#547). `None` when no
    /// unexpired pending close matches.
    UndoneClose(Option<Box<UndoneClose>>),
    Panes(Vec<u64>),
    AgentStates(Vec<PaneAgentState>),
    PaneProcs(crate::daemon::protocol::PaneProcs),
    /// The answer to [`ControlRequest::PaneEndProcessPlan`]: the complete
    /// scope the owning daemon would act on, each row with its plan-time
    /// identity.
    EndProcessPlan(crate::daemon::protocol::EndProcessPlan),
    /// The answer to [`ControlRequest::PaneEndProcess`]: one outcome per
    /// confirmed identity, in the order given.
    EndProcessReport(Vec<crate::daemon::protocol::EndProcessOutcome>),
    /// The answer to [`ControlRequest::RequestAttachTickets`]: one ticket
    /// entry per requested visible pane in request order (#569).
    AttachTickets(Vec<PaneAttachTicket>),
    Routes(Vec<RouteInfo>),
    Route(RouteInfo),
    Status(ServerStatus),
    /// The answer to [`ControlRequest::BrowserOpen`] (#573).
    BrowserOpen(BrowserOpenOutcome),
}

/// Identifying summary of one desktop client registered for browser hand-off (#573).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserClientInfo {
    pub token: String,
    pub hostname: String,
}

/// Result of routing a [`ControlRequest::BrowserOpen`] to attached desktop clients (#573).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserOpenOutcome {
    /// Delivered to the resolved desktop client.
    Delivered { client: BrowserClientInfo },
    /// Multiple attached desktops could receive the URL; the caller must
    /// prompt or let the user select one and retry with `--client`.
    Ambiguous { clients: Vec<BrowserClientInfo> },
    /// No desktop client capable of opening a browser is attached.
    NoClient,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    pub kind: WireErrorKind,
    pub msg: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorKind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    InvalidInput,
    NotADirectory,
    IsADirectory,
    DirectoryNotEmpty,
    FileTooLarge,
    /// The file under an open read session is no longer that version.
    FileChanged,
    GitUnavailable,
    TimedOut,
    /// An operation stopped because its caller cancelled it.
    Interrupted,
    /// The database is locked by another connection.
    Busy,
    /// A SQLite read view was closed, refreshed or retired for idleness/age.
    StaleView,
    /// The peer does not serve this capability.
    Unsupported,
    /// Bytes or schema did not have the shape they claimed.
    InvalidData,
    ConnectionReset,
    Other,
}

impl WireError {
    pub fn new(kind: WireErrorKind, msg: impl Into<String>) -> Self {
        WireError {
            kind,
            msg: msg.into(),
        }
    }

    pub fn from_io(e: &io::Error) -> Self {
        use io::ErrorKind as K;
        if crate::host::read::is_file_changed(e) {
            return WireError {
                kind: WireErrorKind::FileChanged,
                msg: e.to_string(),
            };
        }
        if crate::host::sqlite::is_stale_view(e) {
            return WireError {
                kind: WireErrorKind::StaleView,
                msg: e.to_string(),
            };
        }
        let kind = match e.kind() {
            K::NotFound => WireErrorKind::NotFound,
            K::PermissionDenied => WireErrorKind::PermissionDenied,
            K::AlreadyExists => WireErrorKind::AlreadyExists,
            K::InvalidInput | K::InvalidFilename => WireErrorKind::InvalidInput,
            K::NotADirectory => WireErrorKind::NotADirectory,
            K::IsADirectory => WireErrorKind::IsADirectory,
            K::DirectoryNotEmpty => WireErrorKind::DirectoryNotEmpty,
            K::FileTooLarge => WireErrorKind::FileTooLarge,
            K::TimedOut => WireErrorKind::TimedOut,
            K::Interrupted => WireErrorKind::Interrupted,
            K::WouldBlock => WireErrorKind::Busy,
            K::Unsupported => WireErrorKind::Unsupported,
            K::InvalidData => WireErrorKind::InvalidData,
            K::ConnectionReset | K::BrokenPipe | K::UnexpectedEof => WireErrorKind::ConnectionReset,
            _ => WireErrorKind::Other,
        };
        WireError {
            kind,
            msg: e.to_string(),
        }
    }

    pub fn into_io(self) -> io::Error {
        if self.kind == WireErrorKind::FileChanged {
            return crate::host::read::file_changed(self.msg);
        }
        if self.kind == WireErrorKind::StaleView {
            return crate::host::sqlite::stale_view_message(self.msg);
        }
        io::Error::new(self.kind.to_io_kind(), self.msg)
    }
}

impl WireErrorKind {
    pub fn to_io_kind(self) -> io::ErrorKind {
        use io::ErrorKind as K;
        match self {
            WireErrorKind::NotFound | WireErrorKind::GitUnavailable => K::NotFound,
            WireErrorKind::PermissionDenied => K::PermissionDenied,
            WireErrorKind::AlreadyExists => K::AlreadyExists,
            WireErrorKind::InvalidInput => K::InvalidInput,
            WireErrorKind::NotADirectory => K::NotADirectory,
            WireErrorKind::IsADirectory => K::IsADirectory,
            WireErrorKind::DirectoryNotEmpty => K::DirectoryNotEmpty,
            WireErrorKind::FileTooLarge => K::FileTooLarge,
            WireErrorKind::FileChanged => K::InvalidData,
            WireErrorKind::TimedOut => K::TimedOut,
            WireErrorKind::Interrupted => K::Interrupted,
            WireErrorKind::Busy => K::WouldBlock,
            WireErrorKind::StaleView => K::NotFound,
            WireErrorKind::Unsupported => K::Unsupported,
            WireErrorKind::InvalidData => K::InvalidData,
            WireErrorKind::ConnectionReset => K::ConnectionReset,
            WireErrorKind::Other => K::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlEvent {
    Watch {
        id: u64,
        paths: Vec<String>,
    },
    WatchOverflow {
        id: u64,
    },

    GitChunk {
        id: u64,
        #[serde(with = "crate::host::b64")]
        bytes: Vec<u8>,
    },
    GitEnd {
        id: u64,
        code: Option<i32>,
        failed: bool,
    },

    StdioOutput {
        id: u64,
        stream: crate::host::StdioStream,
        #[serde(with = "crate::host::b64")]
        bytes: Vec<u8>,
    },
    StdioExited {
        id: u64,
        code: Option<i32>,
    },

    PaneExited {
        pane_id: u64,
        code: Option<i32>,
    },
    AgentStatus {
        pane_id: u64,
        json: serde_json::Value,
    },
    Preempted {
        workspace: String,
        by: String,
    },
    GuiOpen {
        path: Option<String>,
        #[serde(default)]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    /// One preview an agent requested, delivered only to the control link
    /// that holds the pane's workspace and negotiated preview support
    /// (#393). `workspace` is the owning machine's workspace id; the
    /// receiving GUI maps it (for a remote Host, through its own view
    /// record) and refuses to guess another window. `scratch` is the
    /// absolute screenshot directory on the pane's Host.
    PreviewOpen {
        workspace: String,
        pane: u64,
        url: String,
        scratch: String,
        /// Canonical HTML file path on the owning Host (#424). Additive on v24.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    /// Open an `http(s)://` URL in the receiving desktop's system browser (#573).
    /// Delivered only to the selected desktop control link.
    BrowserOpen {
        workspace: String,
        pane: u64,
        url: String,
    },
    Layout {
        workspace: String,
        /// Boxed: a `LayoutDelta` is hundreds of bytes and this event rides
        /// every control frame; serde treats the box transparently.
        delta: Box<LayoutDelta>,
    },
    LayoutResync,
}

pub type EventObserver = Arc<dyn Fn(crate::host::HostId, ControlEvent) + Send + Sync>;

static EVENT_OBSERVER: Mutex<Option<EventObserver>> = Mutex::new(None);

pub fn set_event_observer(f: EventObserver) {
    if let Ok(mut slot) = EVENT_OBSERVER.lock() {
        *slot = Some(f);
    }
}

pub fn observe_event(host: crate::host::HostId, event: ControlEvent) {
    let observer = match EVENT_OBSERVER.lock() {
        Ok(slot) => slot.clone(),
        Err(_) => None,
    };
    match observer {
        Some(f) => f(host, event),
        None => log::trace!("control event with nobody to hear it: {event:?}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlHello {
    pub control_version: u32,
    pub workspace: Option<String>,
    pub client_token: String,
    /// Stable across this client's transport reconnects. Attachment tokens
    /// still name individual links and must not be reused on reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench_client: Option<String>,
    pub client_hostname: String,
    #[serde(default)]
    pub gui: bool,
    /// This connection accepts agent preview requests for its GUI process
    /// (#393). Separate from `gui`, which names the app that may be told to
    /// open a window: a desktop's remote control link must receive previews
    /// without making a remote `GuiOpen` believe a GUI lives on that Host.
    /// Additive on the wire — an older daemon ignores it.
    #[serde(default)]
    pub preview: bool,
    /// This connection accepts workspace HTML file previews (`file` field in
    /// [`ControlEvent::PreviewOpen`]) (#424). Additive on the wire — an older
    /// daemon ignores it.
    #[serde(default)]
    pub preview_html: bool,
    /// This connection can open URLs in its desktop's OS system browser
    /// (`ControlEvent::BrowserOpen`, #573). Additive on the wire — an older
    /// daemon ignores it.
    #[serde(default)]
    pub browser_handoff: bool,
}

impl ControlHello {
    pub fn host_rpc(client_token: impl Into<String>, client_hostname: impl Into<String>) -> Self {
        ControlHello {
            control_version: CONTROL_VERSION,
            workspace: None,
            client_token: client_token.into(),
            workbench_client: None,
            client_hostname: client_hostname.into(),
            gui: false,
            preview: false,
            preview_html: false,
            browser_handoff: false,
        }
    }

    pub fn gui(client_token: impl Into<String>, client_hostname: impl Into<String>) -> Self {
        ControlHello {
            gui: true,
            preview: true,
            preview_html: true,
            browser_handoff: true,
            ..Self::host_rpc(client_token, client_hostname)
        }
    }

    pub fn with_workbench_client(mut self, client: impl Into<String>) -> Self {
        self.workbench_client = Some(client.into());
        self
    }

    /// Marks a desktop connection that consumes preview requests and remote
    /// browser hand-offs, without marking this machine as a local GUI launcher.
    /// Used by the remote workspace link.
    pub fn with_preview(mut self) -> Self {
        self.preview = true;
        self.preview_html = true;
        self.browser_handoff = true;
        self
    }

    /// Marks a desktop connection that consumes remote browser hand-offs (#573).
    pub fn with_browser_handoff(mut self) -> Self {
        self.browser_handoff = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlHelloOk {
    pub control_version: u32,
    pub protocol_version: u32,
    pub build: String,
    pub separator: char,
    pub home: String,
    /// Target host OS (`std::env::consts::OS`: `"windows"`, `"macos"`, `"linux"`).
    /// Additive optional field so older servers decode as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_environment: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub instance: String,
    /// Unix epoch seconds when the server process started (#567).
    /// Additive optional field so older servers decode as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
}

impl ControlHelloOk {
    pub fn has_feature(&self, name: &str) -> bool {
        self.features.iter().any(|f| f == name)
    }

    /// Elapsed uptime in seconds derived from [`Self::started_at`], if present.
    pub fn uptime_secs(&self) -> Option<u64> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        self.uptime_secs_at(now)
    }

    /// Elapsed uptime in seconds relative to `now_epoch_secs`.
    pub fn uptime_secs_at(&self, now_epoch_secs: u64) -> Option<u64> {
        self.started_at
            .map(|started| now_epoch_secs.saturating_sub(started))
    }
}

const CONTROL_HEADER: usize = 12;

fn to_json<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn from_json<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn encode_body(req_id: u64, json: &[u8], blob: &[u8]) -> io::Result<Vec<u8>> {
    let json_n = u32::try_from(json.len())
        .map_err(|_| invalid("control JSON exceeds the u32 length prefix"))?;
    let mut out = Vec::with_capacity(CONTROL_HEADER + json.len() + blob.len());
    out.extend_from_slice(&req_id.to_le_bytes());
    out.extend_from_slice(&json_n.to_le_bytes());
    out.extend_from_slice(json);
    out.extend_from_slice(blob);
    Ok(out)
}

fn decode_body(payload: &[u8]) -> io::Result<(u64, &[u8], &[u8])> {
    if payload.len() < CONTROL_HEADER {
        return Err(invalid(format!(
            "control payload is {} bytes, shorter than the {CONTROL_HEADER}-byte header",
            payload.len()
        )));
    }
    let req_id = u64::from_le_bytes(payload[..8].try_into().unwrap());
    let json_n = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
    let json_end = CONTROL_HEADER
        .checked_add(json_n)
        .ok_or_else(|| invalid("control json_len overflows the payload offset"))?;
    if json_end > payload.len() {
        return Err(invalid(format!(
            "control json_len {json_n} runs past the {}-byte payload",
            payload.len()
        )));
    }
    Ok((
        req_id,
        &payload[CONTROL_HEADER..json_end],
        &payload[json_end..],
    ))
}

fn decode_body_exact<'a>(payload: &'a [u8], what: &str) -> io::Result<(u64, &'a [u8])> {
    let (req_id, json, blob) = decode_body(payload)?;
    if !blob.is_empty() {
        return Err(invalid(format!(
            "{what} carries {} trailing bytes; only the *_BLOB kinds may",
            blob.len()
        )));
    }
    Ok((req_id, json))
}

fn require_nonzero(req_id: u64, what: &str) -> io::Result<()> {
    if req_id == 0 {
        return Err(invalid(format!(
            "{what} used req_id 0, which is reserved for server pushes"
        )));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControlClientMsg {
    Hello(ControlHello),
    Request {
        req_id: u64,
        req: ControlRequest,
    },
    RequestBlob {
        req_id: u64,
        req: ControlRequest,
        blob: Vec<u8>,
    },
    Cancel {
        req_id: u64,
    },
}

impl ControlClientMsg {
    pub fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        let (k, payload) = self.to_frame()?;
        write_frame(w, k, &payload)
    }

    pub fn to_frame(&self) -> io::Result<(u8, Vec<u8>)> {
        let (k, payload) = match self {
            ControlClientMsg::Hello(hello) => (kind::HELLO, to_json(hello)?),
            ControlClientMsg::Request { req_id, req } => {
                require_nonzero(*req_id, "CONTROL_REQUEST")?;
                (kind::REQUEST, encode_body(*req_id, &to_json(req)?, &[])?)
            }
            ControlClientMsg::RequestBlob { req_id, req, blob } => {
                require_nonzero(*req_id, "CONTROL_REQUEST_BLOB")?;
                (
                    kind::REQUEST_BLOB,
                    encode_body(*req_id, &to_json(req)?, blob)?,
                )
            }
            ControlClientMsg::Cancel { req_id } => {
                require_nonzero(*req_id, "CONTROL_CANCEL")?;
                (kind::CANCEL, encode_body(*req_id, &[], &[])?)
            }
        };
        if payload.len() > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "control frame of {} bytes exceeds the {MAX_FRAME}-byte limit",
                    payload.len()
                ),
            ));
        }
        Ok((k, payload))
    }

    pub fn from_frame(k: u8, payload: Vec<u8>) -> io::Result<Self> {
        match k {
            kind::HELLO => Ok(ControlClientMsg::Hello(from_json(&payload)?)),
            kind::REQUEST => {
                let (req_id, json) = decode_body_exact(&payload, "CONTROL_REQUEST")?;
                require_nonzero(req_id, "CONTROL_REQUEST")?;
                Ok(ControlClientMsg::Request {
                    req_id,
                    req: from_json(json)?,
                })
            }
            kind::REQUEST_BLOB => {
                let (req_id, json, blob) = decode_body(&payload)?;
                require_nonzero(req_id, "CONTROL_REQUEST_BLOB")?;
                Ok(ControlClientMsg::RequestBlob {
                    req_id,
                    req: from_json(json)?,
                    blob: blob.to_vec(),
                })
            }
            kind::CANCEL => {
                let (req_id, json) = decode_body_exact(&payload, "CONTROL_CANCEL")?;
                require_nonzero(req_id, "CONTROL_CANCEL")?;
                if !json.is_empty() {
                    return Err(invalid("CONTROL_CANCEL must carry an empty JSON head"));
                }
                Ok(ControlClientMsg::Cancel { req_id })
            }
            other => Err(invalid(format!("unknown ControlClientMsg kind {other}"))),
        }
    }

    pub fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        let (k, payload) = read_frame(r)?;
        Self::from_frame(k, payload)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControlServerMsg {
    HelloOk(ControlHelloOk),
    Response {
        req_id: u64,
        reply: ControlReply,
    },
    ResponseBlob {
        req_id: u64,
        reply: ControlReply,
        blob: Vec<u8>,
    },
    Event(ControlEvent),
}

impl ControlServerMsg {
    pub fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        let (k, payload) = self.to_frame()?;
        write_frame(w, k, &payload)
    }

    pub fn to_frame(&self) -> io::Result<(u8, Vec<u8>)> {
        let (k, payload) = match self {
            ControlServerMsg::HelloOk(ok) => (kind::HELLO_OK, to_json(ok)?),
            ControlServerMsg::Response { req_id, reply } => {
                require_nonzero(*req_id, "CONTROL_RESPONSE")?;
                (kind::RESPONSE, encode_body(*req_id, &to_json(reply)?, &[])?)
            }
            ControlServerMsg::ResponseBlob {
                req_id,
                reply,
                blob,
            } => {
                require_nonzero(*req_id, "CONTROL_RESPONSE_BLOB")?;
                (
                    kind::RESPONSE_BLOB,
                    encode_body(*req_id, &to_json(reply)?, blob)?,
                )
            }
            ControlServerMsg::Event(event) => (kind::EVENT, encode_body(0, &to_json(event)?, &[])?),
        };
        if payload.len() > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "control frame of {} bytes exceeds the {MAX_FRAME}-byte limit",
                    payload.len()
                ),
            ));
        }
        Ok((k, payload))
    }

    pub fn from_frame(k: u8, payload: Vec<u8>) -> io::Result<Self> {
        match k {
            kind::HELLO_OK => Ok(ControlServerMsg::HelloOk(from_json(&payload)?)),
            kind::RESPONSE => {
                let (req_id, json) = decode_body_exact(&payload, "CONTROL_RESPONSE")?;
                require_nonzero(req_id, "CONTROL_RESPONSE")?;
                Ok(ControlServerMsg::Response {
                    req_id,
                    reply: from_json(json)?,
                })
            }
            kind::RESPONSE_BLOB => {
                let (req_id, json, blob) = decode_body(&payload)?;
                require_nonzero(req_id, "CONTROL_RESPONSE_BLOB")?;
                Ok(ControlServerMsg::ResponseBlob {
                    req_id,
                    reply: from_json(json)?,
                    blob: blob.to_vec(),
                })
            }
            kind::EVENT => {
                let (req_id, json) = decode_body_exact(&payload, "CONTROL_EVENT")?;
                if req_id != 0 {
                    return Err(invalid(format!(
                        "CONTROL_EVENT carried req_id {req_id}; pushes must use 0"
                    )));
                }
                Ok(ControlServerMsg::Event(from_json(json)?))
            }
            other => Err(invalid(format!("unknown ControlServerMsg kind {other}"))),
        }
    }

    pub fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        let (k, payload) = read_frame(r)?;
        Self::from_frame(k, payload)
    }
}

pub const KEEPALIVE_PING_INTERVAL: Duration = Duration::from_secs(15);
pub const KEEPALIVE_IDLE_BEFORE_PING: Duration = Duration::from_secs(30);
pub const KEEPALIVE_DEAD_AFTER: Duration = Duration::from_secs(45);

pub const CLOSE_GRACE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub struct ControlResponse {
    pub reply: ReplyOk,
    pub blob: Vec<u8>,
}

/// The local side of a cancelled request: the caller asked to stop, so no
/// peer reply is awaited (the server drops it for a cancelled id).
fn cancelled_request() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "the request was cancelled")
}

pub type EventSink = Box<dyn Fn(ControlEvent) + Send + Sync + 'static>;

pub trait LinkShutdown: Send + Sync + 'static {
    fn shutdown_link(&self) -> io::Result<()>;
}

impl LinkShutdown for std::net::TcpStream {
    fn shutdown_link(&self) -> io::Result<()> {
        self.shutdown(std::net::Shutdown::Both)
    }
}

#[cfg(unix)]
impl LinkShutdown for std::os::unix::net::UnixStream {
    fn shutdown_link(&self) -> io::Result<()> {
        self.shutdown(std::net::Shutdown::Both)
    }
}

pub struct ControlClient {
    inner: Arc<ClientInner>,
    reader: Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct ClientInner {
    writer: Mutex<Box<dyn Write + Send>>,
    next_req_id: AtomicU64,
    pending: Mutex<HashMap<u64, SyncSender<ControlReply>>>,
    blobs: Mutex<HashMap<u64, Vec<u8>>>,
    connected: AtomicBool,
    last_inbound: Mutex<Instant>,
    /// How long the last `Ping` took to come back, in microseconds; zero until
    /// one has. Only `Ping` is timed: every other request does work on the far
    /// side, so its round trip measures that work and not the link, and a
    /// `ReadFile` of a large file would report the network as seconds slow.
    last_rtt_us: AtomicU64,
    hello: ControlHelloOk,
    shutdown: Option<Arc<dyn LinkShutdown>>,
    reader_done: Mutex<bool>,
    reader_exit: Condvar,
    link_down: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl ControlClient {
    pub fn connect<R, W>(
        r: R,
        w: W,
        hello: &ControlHello,
        events: EventSink,
    ) -> io::Result<ControlClient>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Self::connect_with(r, w, None, hello, events)
    }

    pub fn over_tcp(
        sock: std::net::TcpStream,
        hello: &ControlHello,
        events: EventSink,
    ) -> io::Result<ControlClient> {
        let r = sock.try_clone()?;
        let closer: Arc<dyn LinkShutdown> = Arc::new(sock.try_clone()?);
        Self::connect_with(r, sock, Some(closer), hello, events)
    }

    #[cfg(unix)]
    pub fn over_unix(
        sock: std::os::unix::net::UnixStream,
        hello: &ControlHello,
        events: EventSink,
    ) -> io::Result<ControlClient> {
        let r = sock.try_clone()?;
        let closer: Arc<dyn LinkShutdown> = Arc::new(sock.try_clone()?);
        Self::connect_with(r, sock, Some(closer), hello, events)
    }

    pub fn connect_with<R, W>(
        mut r: R,
        mut w: W,
        shutdown: Option<Arc<dyn LinkShutdown>>,
        hello: &ControlHello,
        events: EventSink,
    ) -> io::Result<ControlClient>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        ControlClientMsg::Hello(hello.clone()).encode(&mut w)?;
        w.flush()?;

        let ok = match ControlServerMsg::read(&mut r)? {
            ControlServerMsg::HelloOk(ok) => ok,
            other => {
                return Err(invalid(format!(
                    "control peer answered the handshake with {other:?} instead of HELLO_OK"
                )));
            }
        };
        if ok.control_version != hello.control_version {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                dialect_refusal(&ok.build, ok.control_version, hello.control_version),
            ));
        }

        let inner = Arc::new(ClientInner {
            writer: Mutex::new(Box::new(w)),
            next_req_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            blobs: Mutex::new(HashMap::new()),
            connected: AtomicBool::new(true),
            last_inbound: Mutex::new(Instant::now()),
            last_rtt_us: AtomicU64::new(0),
            hello: ok,
            shutdown,
            reader_done: Mutex::new(false),
            reader_exit: Condvar::new(),
            link_down: Mutex::new(Vec::new()),
        });

        let reader_inner = Arc::clone(&inner);
        let reader = std::thread::Builder::new()
            .name("lyrel-control-reader".into())
            .spawn(move || reader_loop(reader_inner, r, events))?;

        Ok(ControlClient {
            inner,
            reader: Mutex::new(Some(reader)),
        })
    }

    pub fn hello(&self) -> &ControlHelloOk {
        &self.inner.hello
    }

    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::Acquire)
    }

    pub fn on_link_down<F: Fn() + Send + Sync + 'static>(&self, hook: F) {
        if let Ok(mut hooks) = self.inner.link_down.lock() {
            hooks.push(Box::new(hook));
        }
        if !self.is_connected() {
            self.inner.run_link_down();
        }
    }

    pub fn idle_for(&self) -> Duration {
        self.inner
            .last_inbound
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or_default()
    }

    /// The last measured round trip to the peer, or `None` on a link nothing
    /// has pinged yet.
    ///
    /// Fed by every [`ControlRequest::Ping`] that comes back — the keepalive's
    /// as well as any a caller sends itself — so a link that is being kept
    /// alive already carries a number without anyone asking for one.
    pub fn last_rtt(&self) -> Option<Duration> {
        match self.inner.last_rtt_us.load(Ordering::Relaxed) {
            0 => None,
            us => Some(Duration::from_micros(us)),
        }
    }

    pub fn call(&self, req: ControlRequest) -> io::Result<ReplyOk> {
        self.call_full(req, &[]).map(|r| r.reply)
    }

    pub fn call_with_blob(&self, req: ControlRequest, blob: &[u8]) -> io::Result<ReplyOk> {
        self.call_full(req, blob).map(|r| r.reply)
    }

    /// Sends `req` without waiting for its answer. The reply, when it comes,
    /// finds nobody waiting for its `req_id` and the reader drops it.
    ///
    /// For requests whose answer nobody acts on, made from places that cannot
    /// afford a round trip: a `Drop` that may run on the UI thread, where a
    /// `call` parks every window for as long as the peer takes to answer — up
    /// to the request's whole deadline on a link that has gone quiet.
    pub fn post(&self, req: ControlRequest) -> io::Result<()> {
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "control connection is down",
            ));
        }
        let req_id = self.inner.next_req_id.fetch_add(1, Ordering::Relaxed);
        log::debug!(target: "lyrel::control", "#{req_id} {req:?} (not awaited)");
        self.inner.send(&ControlClientMsg::Request { req_id, req })
    }

    pub fn call_full(&self, req: ControlRequest, blob: &[u8]) -> io::Result<ControlResponse> {
        let deadline = req.deadline();
        self.call_with_deadline(req, blob, deadline)
    }

    pub fn call_with_deadline(
        &self,
        req: ControlRequest,
        blob: &[u8],
        deadline: Duration,
    ) -> io::Result<ControlResponse> {
        self.call_inner(req, blob, deadline, None)
    }

    /// [`ControlClient::call_full`] with a token bound to this one request.
    ///
    /// Cancelling the token posts `CANCEL` for this request's id — never for
    /// a view or a later request that shares it — and returns to the caller
    /// with `Interrupted` instead of waiting for the peer's reply, which the
    /// server drops for a cancelled request. The hook is unregistered before
    /// returning, so a token kept alive by a document cannot cancel a request
    /// that already has an answer.
    pub fn call_full_with_cancel(
        &self,
        req: ControlRequest,
        blob: &[u8],
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<ControlResponse> {
        let deadline = req.deadline();
        self.call_inner(req, blob, deadline, Some(cancel))
    }

    fn call_inner(
        &self,
        req: ControlRequest,
        blob: &[u8],
        deadline: Duration,
        cancel: Option<&crate::host::sqlite::SqliteCancel>,
    ) -> io::Result<ControlResponse> {
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "control connection is down",
            ));
        }
        if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
            return Err(cancelled_request());
        }

        let req_id = self.inner.next_req_id.fetch_add(1, Ordering::Relaxed);
        // Read off before `req` is moved into the message below.
        let timed = matches!(req, ControlRequest::Ping);
        let sent_at = Instant::now();
        log::debug!(target: "lyrel::control", "#{req_id} {req:?}");
        let (tx, rx) = sync_channel(1);
        self.inner.pending()?.insert(req_id, tx);

        let msg = if blob.is_empty() && !req.takes_blob() {
            ControlClientMsg::Request { req_id, req }
        } else {
            ControlClientMsg::RequestBlob {
                req_id,
                req,
                blob: blob.to_vec(),
            }
        };

        // The request must be on the wire before `CANCEL` can be useful, so
        // the hook checks a flag the send below sets. A cancellation that
        // arrives first is caught by the second check and posted immediately
        // after the send.
        let sent = Arc::new(AtomicBool::new(false));
        let hook = cancel.map(|cancel| {
            let inner = Arc::clone(&self.inner);
            let sent = Arc::clone(&sent);
            cancel.on_cancel(move || {
                if sent.load(Ordering::Acquire) {
                    let _ = inner.send(&ControlClientMsg::Cancel { req_id });
                }
            })
        });

        if let Err(e) = self.inner.send(&msg) {
            self.inner.forget(req_id);
            return Err(e);
        }
        sent.store(true, Ordering::Release);
        if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
            // Either the hook ran before `sent` was visible, or both run; a
            // second CANCEL for an id the server already cancelled is a no-op.
            let _ = self.inner.send(&ControlClientMsg::Cancel { req_id });
        }

        let started = Instant::now();
        loop {
            if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
                self.inner.forget(req_id);
                drop(hook);
                return Err(cancelled_request());
            }
            let remaining = deadline.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                self.inner.forget(req_id);
                drop(hook);
                let _ = self.inner.send(&ControlClientMsg::Cancel { req_id });
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("control request {req_id} timed out after {deadline:?}"),
                ));
            }
            // A cancellable call polls its token; everything else waits for
            // the answer or the deadline exactly as before.
            let wait = if cancel.is_some() {
                remaining.min(Duration::from_millis(50))
            } else {
                remaining
            };
            match rx.recv_timeout(wait) {
                Ok(reply) => {
                    drop(hook);
                    let blob = self.inner.take_blob(req_id);
                    let out = reply
                        .into_result()
                        .map(|reply| ControlResponse { reply, blob });
                    // Only a ping that actually came back. A timeout leaves the
                    // last good number in place rather than recording the deadline
                    // as the link's latency, and a refusal measures the peer's
                    // opinion of the request rather than the distance to it.
                    if timed && out.is_ok() {
                        let us = sent_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        // Zero means "never measured", so a sub-microsecond round
                        // trip on a loopback link rounds up rather than reading as
                        // no measurement at all.
                        self.inner.last_rtt_us.store(us.max(1), Ordering::Relaxed);
                    }
                    return out;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_some() {
                        // Poll the token again; the loop top sees a zero
                        // remaining deadline when it really expired.
                        continue;
                    }
                    self.inner.forget(req_id);
                    drop(hook);
                    let _ = self.inner.send(&ControlClientMsg::Cancel { req_id });
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("control request {req_id} timed out after {deadline:?}"),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.inner.forget(req_id);
                    drop(hook);
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "control connection closed while the request was in flight",
                    ));
                }
            }
        }
    }

    pub fn ping(&self) -> io::Result<()> {
        self.call(ControlRequest::Ping).map(|_| ())
    }

    /// Request attach tickets for a batch of visible panes in one control RPC,
    /// returning the tickets together with the measured control request time
    /// so callers can record control request time and data connection time
    /// separately (#569).
    pub fn request_attach_tickets(
        &self,
        pane_ids: Vec<u64>,
    ) -> io::Result<(Vec<PaneAttachTicket>, Duration)> {
        crate::host::guard_off_ui();
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "control link is disconnected",
            ));
        }
        if !self.hello().has_feature(feature::MULTI_CLIENT) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon does not support batched attach tickets",
            ));
        }
        let started = Instant::now();
        match self.call(ControlRequest::RequestAttachTickets { pane_ids })? {
            ReplyOk::AttachTickets(tickets) => Ok((tickets, started.elapsed())),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "attach tickets reply had an unexpected variant",
            )),
        }
    }

    /// Ask this daemon only. Missing capability, a dead link, or an invalid
    /// subject never falls back to a sample taken in the client process.
    pub fn host_metrics(&self) -> io::Result<crate::host::metrics::HostMetrics> {
        crate::host::guard_off_ui();
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "host metrics daemon is disconnected",
            ));
        }
        if !self.hello().has_feature(feature::HOST_METRICS) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon does not support whole-host metrics",
            ));
        }
        match self.call(ControlRequest::HostMetrics)? {
            ReplyOk::HostMetrics(metrics) if metrics.instance() == self.hello().instance => {
                Ok(metrics)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "host metrics came from an unexpected daemon",
            )),
        }
    }

    /// Snapshot of top whole-host processes from this daemon.
    pub fn host_procs(&self) -> io::Result<crate::daemon::protocol::HostProcs> {
        crate::host::guard_off_ui();
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "host processes daemon is disconnected",
            ));
        }
        if !self.hello().has_feature(feature::HOST_PROCS) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon does not support whole-host process snapshots",
            ));
        }
        match self.call(ControlRequest::HostProcs)? {
            ReplyOk::HostProcs(procs) => Ok(procs),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "host processes reply had an unexpected variant",
            )),
        }
    }

    /// Terminate one verified host process on this daemon.
    pub fn host_end_process(
        &self,
        target: crate::daemon::protocol::ProcIdentity,
    ) -> io::Result<crate::daemon::protocol::EndProcessOutcome> {
        crate::host::guard_off_ui();
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "host processes daemon is disconnected",
            ));
        }
        if !self.hello().has_feature(feature::HOST_PROCS) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon does not support whole-host process termination",
            ));
        }
        match self.call(ControlRequest::HostEndProcess { target })? {
            ReplyOk::HostEndProcess(outcome) => Ok(outcome),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "host end-process reply had an unexpected variant",
            )),
        }
    }

    /// Scan the exact directory on this daemon. Check the returned instance
    /// and directory before handing a result to the desktop.
    pub fn disk_usage(&self, path: &str) -> io::Result<crate::host::disk::DiskUsage> {
        crate::host::guard_off_ui();
        if !self.is_connected() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "disk scan daemon is disconnected",
            ));
        }
        if !self.hello().has_feature(feature::DISK_USAGE) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon does not support directory disk scans",
            ));
        }
        match self.call(ControlRequest::DirectoryScan {
            path: path.to_owned(),
        })? {
            ReplyOk::DiskUsage(usage)
                if usage.instance() == self.hello().instance && usage.directory() == path =>
            {
                Ok(usage)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "disk usage came from an unexpected daemon or directory",
            )),
        }
    }

    pub fn close(&self) {
        self.inner
            .fail_all("control connection closed by this client");
        if let Some(closer) = &self.inner.shutdown
            && let Err(e) = closer.shutdown_link()
        {
            log::trace!("control link shutdown reported {e}");
        }

        let Ok(mut slot) = self.reader.lock() else {
            return;
        };
        let Some(handle) = slot.take() else { return };

        let reaped = match self.inner.reader_done.lock() {
            Ok(done) => self
                .inner
                .reader_exit
                .wait_timeout_while(done, CLOSE_GRACE, |done| !*done)
                .map(|(done, _)| *done)
                .unwrap_or(false),
            Err(_) => false,
        };
        if reaped {
            let _ = handle.join();
        } else {
            log::debug!(
                "control reader did not exit within {CLOSE_GRACE:?}; detaching it \
                 rather than blocking the caller"
            );
            drop(handle);
        }
    }
}

impl Drop for ControlClient {
    fn drop(&mut self) {
        self.close();
    }
}

impl std::fmt::Debug for ControlClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let in_flight = self.inner.pending.lock().map(|p| p.len()).unwrap_or(0);
        f.debug_struct("ControlClient")
            .field("build", &self.inner.hello.build)
            .field("control_version", &self.inner.hello.control_version)
            .field("connected", &self.is_connected())
            .field("in_flight", &in_flight)
            .finish()
    }
}

impl ClientInner {
    fn pending(
        &self,
    ) -> io::Result<std::sync::MutexGuard<'_, HashMap<u64, SyncSender<ControlReply>>>> {
        self.pending
            .lock()
            .map_err(|_| io::Error::other("control request table was poisoned"))
    }

    fn send(&self, msg: &ControlClientMsg) -> io::Result<()> {
        let (k, payload) = msg.to_frame()?;

        let mut w = self
            .writer
            .lock()
            .map_err(|_| io::Error::other("control writer was poisoned"))?;
        let r = write_frame(&mut *w, k, &payload).and_then(|()| w.flush());
        if r.is_err() {
            self.connected.store(false, Ordering::Release);
        }
        r
    }

    fn forget(&self, req_id: u64) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(&req_id);
        }
        if let Ok(mut b) = self.blobs.lock() {
            b.remove(&req_id);
        }
    }

    fn take_blob(&self, req_id: u64) -> Vec<u8> {
        self.blobs
            .lock()
            .ok()
            .and_then(|mut b| b.remove(&req_id))
            .unwrap_or_default()
    }

    fn deliver(&self, req_id: u64, reply: ControlReply, blob: Vec<u8>) {
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        let Some(tx) = pending.remove(&req_id) else {
            log::trace!("control reply for unknown req_id {req_id}; dropping");
            return;
        };
        if !blob.is_empty()
            && let Ok(mut blobs) = self.blobs.lock()
        {
            blobs.insert(req_id, blob);
        }
        drop(pending);
        let _ = tx.try_send(reply);
    }

    fn fail_all(&self, why: &str) {
        self.connected.store(false, Ordering::Release);
        let drained: Vec<_> = match self.pending.lock() {
            Ok(mut p) => p.drain().collect(),
            Err(_) => Vec::new(),
        };
        for (req_id, tx) in drained {
            let _ = tx.try_send(ControlReply::Err(WireError::new(
                WireErrorKind::ConnectionReset,
                format!("{why} (request {req_id})"),
            )));
        }
        self.run_link_down();
    }

    fn run_link_down(&self) {
        if let Ok(hooks) = self.link_down.lock() {
            for hook in hooks.iter() {
                hook();
            }
        }
    }
}

fn reader_loop<R: Read>(inner: Arc<ClientInner>, r: R, events: EventSink) {
    read_until_closed(&inner, r, events);
    if let Ok(mut done) = inner.reader_done.lock() {
        *done = true;
    }
    inner.reader_exit.notify_all();
}

fn read_until_closed<R: Read>(inner: &Arc<ClientInner>, mut r: R, events: EventSink) {
    loop {
        let frame = match read_frame(&mut r) {
            Ok(f) => f,
            Err(e) => {
                log::debug!("control reader stopping: {e}");
                inner.fail_all("control connection lost");
                return;
            }
        };
        if let Ok(mut t) = inner.last_inbound.lock() {
            *t = Instant::now();
        }
        match ControlServerMsg::from_frame(frame.0, frame.1) {
            Ok(ControlServerMsg::Response { req_id, reply }) => {
                inner.deliver(req_id, reply, Vec::new());
            }
            Ok(ControlServerMsg::ResponseBlob {
                req_id,
                reply,
                blob,
            }) => {
                inner.deliver(req_id, reply, blob);
            }
            Ok(ControlServerMsg::Event(event)) => events(event),
            Ok(ControlServerMsg::HelloOk(_)) => {
                log::warn!("control peer sent a second HELLO_OK; dropping the connection");
                inner.fail_all("control peer re-sent its handshake");
                return;
            }
            Err(e) => {
                log::warn!("control decode error: {e}");
                inner.fail_all("control stream desynchronized");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::MAX_FRAME;
    use std::io::Cursor;
    use std::path::PathBuf;

    fn meta() -> Meta {
        Meta {
            is_dir: false,
            is_symlink: false,
            len: 4096,
            mtime: Some(MTime {
                secs: 1_769_000_000,
                nanos: 123_456_789,
            }),
            readonly: false,
        }
    }

    fn detached_inner() -> Arc<ClientInner> {
        Arc::new(ClientInner {
            writer: Mutex::new(Box::new(Cursor::new(Vec::new()))),
            next_req_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            blobs: Mutex::new(HashMap::new()),
            connected: AtomicBool::new(true),
            last_inbound: Mutex::new(Instant::now()),
            last_rtt_us: AtomicU64::new(0),
            hello: ControlHelloOk {
                control_version: CONTROL_VERSION,
                protocol_version: 0,
                build: "test".into(),
                separator: '/',
                home: "/home/me".into(),
                os: None,
                agent_environment: None,
                features: Vec::new(),
                instance: "test-instance".into(),
                started_at: None,
            },
            shutdown: None,
            reader_done: Mutex::new(false),
            reader_exit: Condvar::new(),
            link_down: Mutex::new(Vec::new()),
        })
    }

    fn unrepresentable_path() -> PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/caf\xe9.rs"))
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            PathBuf::from(std::ffi::OsString::from_wide(&[
                0x0043, 0x003a, 0x005c, 0xd800, 0x002e, 0x0072, 0x0073,
            ]))
        }
    }

    #[test]
    fn to_frame_refuses_what_cannot_be_sent_without_writing_it() {
        let unrepresentable = ControlServerMsg::Response {
            req_id: 1,
            reply: ControlReply::Ok(ReplyOk::Hits(vec![SearchHit {
                name: "caf\u{fffd}.rs".into(),
                path: unrepresentable_path(),
                is_dir: false,
                ignored: false,
            }])),
        };
        assert!(
            unrepresentable.to_frame().is_err(),
            "a path that is not valid Unicode must not encode"
        );

        let huge = ControlServerMsg::ResponseBlob {
            req_id: 1,
            reply: ControlReply::Ok(ReplyOk::Meta(meta())),
            blob: vec![0u8; MAX_FRAME + 1],
        };
        let err = huge
            .to_frame()
            .expect_err("an oversize reply must not encode");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_frame_too_large_to_send_does_not_condemn_the_link() {
        let inner = detached_inner();
        let oversize = ControlClientMsg::RequestBlob {
            req_id: 1,
            req: ControlRequest::write_file("/home/me/huge.bin".into()),
            blob: vec![0u8; MAX_FRAME + 1],
        };

        let err = inner
            .send(&oversize)
            .expect_err("an oversize frame must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            inner.connected.load(Ordering::Acquire),
            "a local encode failure marked the connection dead"
        );

        inner.send(&ControlClientMsg::Cancel { req_id: 1 }).unwrap();
    }

    #[test]
    fn a_blob_racing_its_callers_timeout_is_not_retained() {
        for req_id in 1..2_000u64 {
            let inner = detached_inner();
            let (tx, _rx) = std::sync::mpsc::sync_channel(1);
            inner.pending.lock().unwrap().insert(req_id, tx);

            let giving_up = Arc::clone(&inner);
            let t = std::thread::spawn(move || giving_up.forget(req_id));
            inner.deliver(req_id, ControlReply::Ok(ReplyOk::Unit), vec![7u8; 64]);
            t.join().unwrap();

            assert!(
                inner.blobs.lock().unwrap().is_empty(),
                "a blob outlived the request it belonged to (req_id {req_id})"
            );
        }
    }

    fn every_request() -> Vec<ControlRequest> {
        vec![
            ControlRequest::Ping,
            ControlRequest::ReadDir {
                dir: "/home/me/proj/src".into(),
                root: Some("/home/me/proj".into()),
            },
            ControlRequest::ReadDir {
                dir: "/tmp".into(),
                root: None,
            },
            ControlRequest::Stat {
                path: "/home/me/.zshrc".into(),
            },
            ControlRequest::Exists {
                path: "/nope".into(),
            },
            ControlRequest::Canonicalize {
                path: "/a/../b".into(),
            },
            ControlRequest::ReadLink {
                path: "/private/alias".into(),
            },
            ControlRequest::ReadFile {
                path: "/home/me/proj/Cargo.toml".into(),
                max_bytes: 10 * 1024 * 1024,
            },
            ControlRequest::Search {
                roots: vec!["/home/me/proj".into(), "/srv".into()],
                query: "widget".into(),
                limit: 200,
                max_dirs: 2000,
                show_hidden: false,
            },
            ControlRequest::SearchContent {
                roots: vec!["/home/me/proj".into()],
                query: ContentQuery {
                    pattern: r"fn \w+".into(),
                    case_sensitive: true,
                    whole_word: false,
                    regex: true,
                    show_hidden: false,
                },
                limits: ContentLimits::default(),
            },
            ControlRequest::write_file("/home/me/proj/src/main.rs".into()),
            ControlRequest::CreateFileNew {
                path: "/home/me/new.txt".into(),
            },
            ControlRequest::CreateDir {
                path: "/home/me/a/b/c".into(),
                recursive: true,
            },
            ControlRequest::Rename {
                from: "/a".into(),
                to: "/b".into(),
            },
            ControlRequest::Remove {
                path: "/home/me/tmp".into(),
                recursive: true,
            },
            ControlRequest::RepoRoot {
                path: "/home/me/proj/src/deep".into(),
            },
            ControlRequest::Git {
                cwd: "/home/me/proj".into(),
                args: vec!["status".into(), "--porcelain".into()],
            },
            ControlRequest::GitBlob {
                cwd: "/home/me/proj".into(),
                spec: ":src/main.rs".into(),
                max_bytes: 1 << 20,
            },
            ControlRequest::WatchOpen {
                dirs: vec!["/home/me/proj".into()],
            },
            ControlRequest::WatchSet {
                id: 7,
                dirs: vec!["/home/me/proj".into(), "/home/me/proj/src".into()],
            },
            ControlRequest::WatchClose { id: 7 },
            ControlRequest::GuiOpen {
                path: Some("/home/me/proj".into()),
                workspace: None,
                machine: None,
            },
            ControlRequest::GuiOpen {
                path: None,
                workspace: Some(WorkspaceId::new()),
                machine: Some("me@build-box:22".into()),
            },
            ControlRequest::PreviewOpen {
                pane: 7,
                url: "http://localhost:5173/app".into(),
                scratch: "/tmp/lyrel-preview".into(),
                file: None,
            },
            ControlRequest::PreviewOpen {
                pane: 7,
                url: String::new(),
                scratch: "/tmp/lyrel-preview".into(),
                file: Some("/workspace/index.html".into()),
            },
            ControlRequest::AgentStates,
            ControlRequest::PaneProcs { pane_id: 7 },
            ControlRequest::PaneEndProcessPlan {
                pane_id: 7,
                pid: 4242,
                started: Some(1_700_000_000_000_000),
            },
            ControlRequest::PaneEndProcess {
                pane_id: 7,
                scope: vec![
                    crate::daemon::protocol::ProcIdentity {
                        pid: 4242,
                        started: Some(1_700_000_000_000_000),
                    },
                    crate::daemon::protocol::ProcIdentity {
                        pid: 4243,
                        started: Some(1_700_000_000_000_001),
                    },
                ],
            },
            ControlRequest::Sqlite {
                request: Box::new(crate::host::sqlite::SqliteRequest::Open {
                    path: "/home/me/proj/data.sqlite".into(),
                }),
            },
            ControlRequest::Sqlite {
                request: Box::new(crate::host::sqlite::SqliteRequest::Page {
                    view: 4,
                    query: crate::host::sqlite::SqliteQuery {
                        table: "items".into(),
                        columns: vec!["id".into(), "name".into()],
                        order: vec!["rowid".into()],
                        search: "needle".into(),
                        sort: Some((1, true)),
                        page: 3,
                        start_column: 1,
                        seconds: 5,
                    },
                }),
            },
            ControlRequest::Sqlite {
                request: Box::new(crate::host::sqlite::SqliteRequest::Value {
                    view: 4,
                    query: crate::host::sqlite::SqliteQuery {
                        table: "items".into(),
                        columns: vec!["body".into()],
                        ..crate::host::sqlite::SqliteQuery::default()
                    },
                    row: 2,
                    column: 0,
                    offset: 4096,
                    max_bytes: 1024,
                }),
            },
            ControlRequest::Routes,
            ControlRequest::Status,
        ]
    }

    fn every_reply() -> Vec<ControlReply> {
        vec![
            ControlReply::Ok(ReplyOk::Unit),
            ControlReply::Ok(ReplyOk::Pong),
            ControlReply::Ok(ReplyOk::Entries(vec![
                Entry {
                    name: "src".into(),
                    is_dir: true,
                    is_symlink: false,
                    ignored: false,
                },
                Entry {
                    name: "target".into(),
                    is_dir: true,
                    is_symlink: false,
                    ignored: true,
                },
                Entry {
                    name: "link".into(),
                    is_dir: false,
                    is_symlink: true,
                    ignored: false,
                },
            ])),
            ControlReply::Ok(ReplyOk::Meta(meta())),
            ControlReply::Ok(ReplyOk::Bool(true)),
            ControlReply::Ok(ReplyOk::Bool(false)),
            ControlReply::Ok(ReplyOk::Path("/home/me/proj".into())),
            ControlReply::Ok(ReplyOk::OptPath(Some("/home/me/proj".into()))),
            ControlReply::Ok(ReplyOk::OptPath(None)),
            ControlReply::Ok(ReplyOk::FileMeta { meta: meta() }),
            ControlReply::Ok(ReplyOk::GitBlob {
                present: false,
                len: 0,
            }),
            ControlReply::Ok(ReplyOk::GitBlob {
                present: true,
                len: 11,
            }),
            ControlReply::Ok(ReplyOk::Hits(vec![SearchHit {
                name: "widget.rs".into(),
                path: PathBuf::from("/home/me/proj/src/widget.rs"),
                is_dir: false,
                ignored: false,
            }])),
            ControlReply::Ok(ReplyOk::ContentHits(ContentResults {
                hits: vec![crate::host::ContentHit {
                    path: PathBuf::from("/home/me/proj/src/widget.rs"),
                    line: 12,
                    column: 5,
                    text: "fn widget() {".into(),
                    ranges: vec![crate::host::ContentRange { start: 3, end: 9 }],
                }],
                truncated: true,
                files_searched: 40,
            })),
            ControlReply::Ok(ReplyOk::Output(Output {
                status: Some(1),
                stdout: b"?? src/new.rs\n".to_vec(),
                stderr: vec![0x00, 0xff, 0xfe, b'\n'],
            })),
            ControlReply::Ok(ReplyOk::WatchId(42)),
            ControlReply::Ok(ReplyOk::AgentStates(vec![PaneAgentState {
                pane_id: 9,
                agent: Some(crate::core::cli_agent::CLIAgent::OhMyPi),
                state: crate::core::cli_agent::AgentSessionState {
                    status: crate::core::cli_agent::AgentStatus::Waiting,
                    message: Some("needs permission".into()),
                    session_id: Some("sess-1".into()),
                    launch_argv: Some(vec!["omp".into()]),
                    rich: true,
                    cwd: Some("/work/api".into()),
                    activity: 3,
                    turns: 1,
                    pending_requests: Vec::new(),
                    request_resume_status: Default::default(),
                    pending_stop: false,
                    readout: Default::default(),
                    since_ms: None,
                },
            }])),
            ControlReply::Ok(ReplyOk::AgentStates(Vec::new())),
            ControlReply::Ok(ReplyOk::Routes(vec![RouteInfo {
                key: "me@build-box:22".into(),
                kind: "ssh".into(),
                connected: true,
            }])),
            ControlReply::Ok(ReplyOk::Status(ServerStatus {
                pid: 4242,
                uptime_secs: 61,
                panes: 3,
                control_version: CONTROL_VERSION,
                protocol_version: crate::daemon::protocol::PROTOCOL_VERSION,
                build: "26.7.5".into(),
                socket: "/run/user/1000/lyrel/daemon.sock".into(),
            })),
            ControlReply::Err(WireError::new(WireErrorKind::NotFound, "no such file")),
            ControlReply::Err(WireError::new(
                WireErrorKind::PermissionDenied,
                "permission denied",
            )),
            ControlReply::Err(WireError::new(
                WireErrorKind::AlreadyExists,
                "already exists",
            )),
            ControlReply::Err(WireError::new(WireErrorKind::InvalidInput, "bad path")),
            ControlReply::Err(WireError::new(WireErrorKind::NotADirectory, "not a dir")),
            ControlReply::Err(WireError::new(WireErrorKind::IsADirectory, "is a dir")),
            ControlReply::Err(WireError::new(
                WireErrorKind::DirectoryNotEmpty,
                "not empty",
            )),
            ControlReply::Err(WireError::new(WireErrorKind::FileTooLarge, "too large")),
            ControlReply::Err(WireError::new(WireErrorKind::GitUnavailable, "no git")),
            ControlReply::Err(WireError::new(WireErrorKind::TimedOut, "timed out")),
            ControlReply::Err(WireError::new(WireErrorKind::Interrupted, "cancelled")),
            ControlReply::Err(WireError::new(WireErrorKind::Busy, "database is busy")),
            ControlReply::Err(WireError::new(WireErrorKind::StaleView, "view expired")),
            ControlReply::Err(WireError::new(WireErrorKind::Unsupported, "not served")),
            ControlReply::Err(WireError::new(WireErrorKind::InvalidData, "not a database")),
            ControlReply::Err(WireError::new(WireErrorKind::ConnectionReset, "reset")),
            ControlReply::Err(WireError::new(WireErrorKind::Other, "something else")),
            ControlReply::Ok(ReplyOk::Sqlite(Box::new(
                crate::host::sqlite::SqliteReply::Opened(crate::host::sqlite::SqliteOpened {
                    view: 4,
                    objects: vec![crate::host::sqlite::SqliteObject {
                        name: "名,称".into(),
                        kind: crate::host::sqlite::SqliteObjectKind::View,
                        sql: "CREATE VIEW \"名,称\" AS SELECT 1".into(),
                    }],
                    journal_mode: "wal".into(),
                    idle_millis: 30_000,
                    max_age_millis: 180_000,
                }),
            ))),
            ControlReply::Ok(ReplyOk::Sqlite(Box::new(
                crate::host::sqlite::SqliteReply::Page(crate::host::sqlite::SqlitePage {
                    page: 2,
                    start_column: 1,
                    rows: vec![vec![
                        crate::host::sqlite::SqliteValue::Null,
                        crate::host::sqlite::SqliteValue::Integer { value: -7 },
                        crate::host::sqlite::SqliteValue::real(f64::INFINITY.to_bits()),
                        crate::host::sqlite::SqliteValue::Text {
                            preview: vec![0xff, 0xfe, b'a'],
                            total: 900,
                        },
                        crate::host::sqlite::SqliteValue::Blob {
                            preview: vec![0x00, 0xff],
                            total: 8,
                        },
                    ]],
                    more: true,
                }),
            ))),
        ]
    }

    fn every_event() -> Vec<ControlEvent> {
        vec![
            ControlEvent::Watch {
                id: 3,
                paths: vec!["/home/me/proj/src/main.rs".into()],
            },
            ControlEvent::WatchOverflow { id: 3 },
            ControlEvent::PaneExited {
                pane_id: 9,
                code: Some(0),
            },
            ControlEvent::PaneExited {
                pane_id: 9,
                code: None,
            },
            ControlEvent::AgentStatus {
                pane_id: 9,
                json: serde_json::json!({ "state": "thinking" }),
            },
            ControlEvent::Preempted {
                workspace: "w1".into(),
                by: "other-laptop".into(),
            },
            ControlEvent::GuiOpen {
                path: Some("/home/me/proj".into()),
                workspace: Some(WorkspaceId::new()),
                machine: None,
            },
            ControlEvent::GuiOpen {
                path: None,
                workspace: Some(WorkspaceId::new()),
                machine: Some("me@build-box:22".into()),
            },
            ControlEvent::PreviewOpen {
                workspace: WorkspaceId::new().to_string(),
                pane: 7,
                url: "http://localhost:5173/app".into(),
                scratch: "/tmp/lyrel-preview".into(),
                file: None,
            },
            ControlEvent::PreviewOpen {
                workspace: WorkspaceId::new().to_string(),
                pane: 7,
                url: String::new(),
                scratch: "/tmp/lyrel-preview".into(),
                file: Some("/workspace/index.html".into()),
            },
        ]
    }

    fn hello() -> ControlHello {
        ControlHello {
            control_version: CONTROL_VERSION,
            workspace: Some("w1".into()),
            client_token: "tok".into(),
            workbench_client: None,
            client_hostname: "laptop".into(),
            gui: false,
            preview: false,
            preview_html: false,
            browser_handoff: false,
        }
    }

    #[test]
    fn the_server_instance_is_one_value_per_process() {
        let first = server_instance();
        assert!(!first.is_empty(), "an empty instance means \"unknown\"");
        assert_eq!(first, server_instance());
    }

    #[test]
    fn the_server_start_instant_is_fixed_per_process() {
        let first = server_started();
        assert_eq!(first, server_started(), "uptime needs one fixed origin");
        assert!(first.elapsed() >= Duration::ZERO);
    }

    #[test]
    fn a_hello_without_an_instance_still_decodes() {
        let json = r#"{"control_version":2,"protocol_version":3,"build":"26.7.6",
                       "separator":"/","home":"/home/me"}"#;
        let ok: ControlHelloOk = serde_json::from_str(json).expect("decodes without instance");
        assert_eq!(ok.instance, "");
        assert!(ok.features.is_empty());
    }

    #[test]
    fn an_old_client_hello_defaults_to_a_non_gui_connection() {
        let json = r#"{"control_version":5,"workspace":null,"client_token":"tok",
                       "client_hostname":"laptop"}"#;
        let hello: ControlHello = serde_json::from_str(json).expect("decodes without gui role");
        assert!(!hello.gui);
        assert!(!hello.preview);
        assert!(!hello.preview_html);
    }

    #[test]
    fn preview_open_without_file_decodes_from_earlier_v24_wire() {
        let req: ControlRequest = serde_json::from_str(
            r#"{"preview_open":{"pane":7,"url":"http://localhost:5173","scratch":"/tmp/s"}}"#,
        )
        .expect("decodes without file field");
        assert_eq!(
            req,
            ControlRequest::PreviewOpen {
                pane: 7,
                url: "http://localhost:5173".into(),
                scratch: "/tmp/s".into(),
                file: None,
            }
        );

        let event: ControlEvent = serde_json::from_str(
            r#"{"preview_open":{"workspace":"w1","pane":7,"url":"http://localhost:5173","scratch":"/tmp/s"}}"#,
        )
        .expect("decodes event without file field");
        assert_eq!(
            event,
            ControlEvent::PreviewOpen {
                workspace: "w1".into(),
                pane: 7,
                url: "http://localhost:5173".into(),
                scratch: "/tmp/s".into(),
                file: None,
            }
        );
    }

    fn hello_ok() -> ControlHelloOk {
        ControlHelloOk {
            control_version: CONTROL_VERSION,
            protocol_version: crate::daemon::protocol::PROTOCOL_VERSION,
            build: "26.7.5".into(),
            separator: '/',
            home: "/home/me".into(),
            os: None,
            agent_environment: None,
            features: vec![feature::CONTROL.into(), feature::HOST_RPC.into()],
            instance: "test-instance".into(),
            started_at: None,
        }
    }

    #[test]
    fn client_messages_round_trip() {
        let mut msgs = vec![
            ControlClientMsg::Hello(hello()),
            ControlClientMsg::Hello(ControlHello::host_rpc("tok", "laptop")),
            ControlClientMsg::Cancel { req_id: 1 },
            ControlClientMsg::Cancel { req_id: u64::MAX },
            ControlClientMsg::RequestBlob {
                req_id: 5,
                req: ControlRequest::write_file("/tmp/x".into()),
                blob: vec![0x00, 0xff, b'h', b'i'],
            },
            ControlClientMsg::RequestBlob {
                req_id: 6,
                req: ControlRequest::write_file("/tmp/empty".into()),
                blob: Vec::new(),
            },
        ];
        for (i, req) in every_request().into_iter().enumerate() {
            msgs.push(ControlClientMsg::Request {
                req_id: i as u64 + 1,
                req,
            });
        }

        for msg in &msgs {
            let mut buf = Vec::new();
            msg.encode(&mut buf).unwrap();
            let got = ControlClientMsg::read(&mut Cursor::new(&buf)).unwrap();
            assert_eq!(&got, msg, "client message did not survive the round trip");
        }
    }

    #[test]
    fn server_messages_round_trip() {
        let mut msgs = vec![
            ControlServerMsg::HelloOk(hello_ok()),
            ControlServerMsg::ResponseBlob {
                req_id: 9,
                reply: ControlReply::Ok(ReplyOk::FileMeta { meta: meta() }),
                blob: b"file contents\0\xff".to_vec(),
            },
            ControlServerMsg::ResponseBlob {
                req_id: 10,
                reply: ControlReply::Ok(ReplyOk::FileMeta { meta: meta() }),
                blob: Vec::new(),
            },
        ];
        for (i, reply) in every_reply().into_iter().enumerate() {
            msgs.push(ControlServerMsg::Response {
                req_id: i as u64 + 1,
                reply,
            });
        }
        for event in every_event() {
            msgs.push(ControlServerMsg::Event(event));
        }

        for msg in &msgs {
            let mut buf = Vec::new();
            msg.encode(&mut buf).unwrap();
            let got = ControlServerMsg::read(&mut Cursor::new(&buf)).unwrap();
            assert_eq!(&got, msg, "server message did not survive the round trip");
        }
    }

    #[test]
    fn frame_layout_matches_the_contract() {
        let mut buf = Vec::new();
        ControlClientMsg::RequestBlob {
            req_id: 0x0102_0304_0506_0708,
            req: ControlRequest::write_file("/x".into()),
            blob: vec![0xaa, 0xbb],
        }
        .encode(&mut buf)
        .unwrap();

        let payload_len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        assert_eq!(buf[4], 62, "REQUEST_BLOB is kind 62");
        assert_eq!(
            buf.len(),
            5 + payload_len,
            "frame length covers the payload"
        );

        let payload = &buf[5..];
        assert_eq!(
            &payload[..8],
            &0x0102_0304_0506_0708u64.to_le_bytes(),
            "req_id is 8 bytes, little-endian, first"
        );
        let json_n = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
        let json = &payload[12..12 + json_n];
        assert_eq!(
            serde_json::from_slice::<ControlRequest>(json).unwrap(),
            ControlRequest::write_file("/x".into())
        );
        assert_eq!(&payload[12 + json_n..], &[0xaa, 0xbb], "blob is the tail");
        assert_eq!(
            payload_len,
            12 + json_n + 2,
            "payload_len == 12 + json_n + blob_len"
        );
    }

    #[test]
    fn non_blob_frames_have_no_tail() {
        let mut buf = Vec::new();
        ControlClientMsg::Request {
            req_id: 1,
            req: ControlRequest::Ping,
        }
        .encode(&mut buf)
        .unwrap();
        let payload_len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        let json_n = u32::from_le_bytes(buf[13..17].try_into().unwrap()) as usize;
        assert_eq!(payload_len, 12 + json_n);
    }

    #[test]
    fn cancel_is_twelve_bytes_with_an_empty_json_head() {
        let mut buf = Vec::new();
        ControlClientMsg::Cancel { req_id: 77 }
            .encode(&mut buf)
            .unwrap();
        assert_eq!(u32::from_le_bytes(buf[..4].try_into().unwrap()), 12);
        assert_eq!(buf[4], 63);
        assert_eq!(&buf[5..13], &77u64.to_le_bytes());
        assert_eq!(&buf[13..17], &0u32.to_le_bytes());
        assert_eq!(buf.len(), 17);
    }

    #[test]
    fn a_git_chunk_crosses_the_wire_as_base64() {
        let bytes: Vec<u8> = (0..8192u32).map(|i| b'a' + (i % 26) as u8).collect();
        let event = ControlEvent::GitChunk {
            id: 7,
            bytes: bytes.clone(),
        };
        let json = to_json(&event).unwrap();
        assert!(
            json.len() < bytes.len() * 2,
            "a {}-byte chunk encoded to {} bytes of JSON — the array-of-numbers \
             encoding is back",
            bytes.len(),
            json.len()
        );

        let (k, payload) = ControlServerMsg::Event(event).to_frame().unwrap();
        match ControlServerMsg::from_frame(k, payload).unwrap() {
            ControlServerMsg::Event(ControlEvent::GitChunk { id, bytes: got }) => {
                assert_eq!(id, 7);
                assert_eq!(got, bytes, "the bytes survive the encoding exactly");
            }
            other => panic!("expected a GitChunk, got {other:?}"),
        }
    }

    #[test]
    fn the_git_chunk_ceiling_leaves_room_for_base64_and_the_envelope() {
        let encoded = GIT_STREAM_CHUNK_MAX / 3 * 4 + 4;
        assert!(
            encoded + 4096 < MAX_FRAME,
            "a full chunk encodes to {encoded} bytes against a {MAX_FRAME}-byte frame limit"
        );
        const {
            assert!(
                GIT_STREAM_CHUNK_MAX > GIT_STREAM_CHUNK,
                "the ceiling is a backstop for an oversized line, not the batch target"
            )
        };
    }

    #[test]
    fn events_carry_a_zero_req_id() {
        let mut buf = Vec::new();
        ControlServerMsg::Event(ControlEvent::WatchOverflow { id: 1 })
            .encode(&mut buf)
            .unwrap();
        assert_eq!(buf[4], 63);
        assert_eq!(&buf[5..13], &0u64.to_le_bytes());
    }

    #[test]
    fn short_payload_is_invalid_data() {
        for len in 0..CONTROL_HEADER {
            let payload = vec![0u8; len];
            for k in [kind::REQUEST, kind::REQUEST_BLOB, kind::CANCEL] {
                let e = ControlClientMsg::from_frame(k, payload.clone()).unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::InvalidData, "kind {k}, len {len}");
            }
            for k in [kind::RESPONSE, kind::RESPONSE_BLOB, kind::EVENT] {
                let e = ControlServerMsg::from_frame(k, payload.clone()).unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::InvalidData, "kind {k}, len {len}");
            }
        }
    }

    #[test]
    fn oversized_json_len_is_invalid_data_not_a_panic() {
        for json_n in [13u32, 1_000_000, u32::MAX] {
            let mut payload = Vec::new();
            payload.extend_from_slice(&1u64.to_le_bytes());
            payload.extend_from_slice(&json_n.to_le_bytes());
            payload.extend_from_slice(b"{}");
            let e = ControlClientMsg::from_frame(kind::REQUEST, payload.clone()).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "json_n {json_n}");
            let e = ControlServerMsg::from_frame(kind::RESPONSE_BLOB, payload).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "json_n {json_n}");
        }
    }

    #[test]
    fn trailing_bytes_on_a_non_blob_kind_are_invalid_data() {
        let json = serde_json::to_vec(&ControlRequest::Ping).unwrap();
        let mut payload = encode_body(1, &json, b"extra").unwrap();
        let e = ControlClientMsg::from_frame(kind::REQUEST, payload.clone()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);

        payload = encode_body(1, &[], b"extra").unwrap();
        let e = ControlClientMsg::from_frame(kind::CANCEL, payload).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);

        let json = serde_json::to_vec(&ControlEvent::WatchOverflow { id: 1 }).unwrap();
        let payload = encode_body(0, &json, b"extra").unwrap();
        let e = ControlServerMsg::from_frame(kind::EVENT, payload).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn event_with_a_nonzero_req_id_is_invalid_data() {
        let json = serde_json::to_vec(&ControlEvent::WatchOverflow { id: 1 }).unwrap();
        let payload = encode_body(9, &json, &[]).unwrap();
        let e = ControlServerMsg::from_frame(kind::EVENT, payload).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn zero_req_id_is_rejected_on_requests_and_responses() {
        let json = serde_json::to_vec(&ControlRequest::Ping).unwrap();
        let payload = encode_body(0, &json, &[]).unwrap();
        for k in [kind::REQUEST, kind::CANCEL] {
            let e = ControlClientMsg::from_frame(k, payload.clone()).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "kind {k}");
        }
        let e = ControlClientMsg::from_frame(kind::REQUEST_BLOB, payload).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);

        let json = serde_json::to_vec(&ControlReply::Ok(ReplyOk::Unit)).unwrap();
        let payload = encode_body(0, &json, &[]).unwrap();
        for k in [kind::RESPONSE, kind::RESPONSE_BLOB] {
            let e = ControlServerMsg::from_frame(k, payload.clone()).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "kind {k}");
        }

        let mut buf = Vec::new();
        assert!(
            ControlClientMsg::Request {
                req_id: 0,
                req: ControlRequest::Ping
            }
            .encode(&mut buf)
            .is_err()
        );
    }

    #[test]
    fn unknown_kinds_are_invalid_data() {
        for k in [0u8, 1, 13, 40, 50, 59, 64, 69, 200, 255] {
            let e = ControlClientMsg::from_frame(k, vec![0; 32]).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "client kind {k}");
            let e = ControlServerMsg::from_frame(k, vec![0; 32]).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "server kind {k}");
        }
    }

    #[test]
    fn control_kinds_sit_in_their_own_range() {
        let ours = [
            kind::HELLO,
            kind::REQUEST,
            kind::REQUEST_BLOB,
            kind::CANCEL,
            kind::HELLO_OK,
            kind::RESPONSE,
            kind::RESPONSE_BLOB,
            kind::EVENT,
        ];
        for k in ours {
            assert!((60..=63).contains(&k), "control kind {k} left its range");
            assert_ne!(k, 13, "13 is retired and must never be reused");
        }
        let taken: Vec<u8> = (1..=24).chain(30..=36).chain([40, 50]).collect();
        for k in ours {
            assert!(
                !taken.contains(&k),
                "control kind {k} collides with protocol"
            );
        }
    }

    #[test]
    fn malformed_json_is_invalid_data() {
        let payload = encode_body(1, b"{not json", &[]).unwrap();
        let e = ControlClientMsg::from_frame(kind::REQUEST, payload).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);

        let e = ControlClientMsg::from_frame(kind::HELLO, b"nope".to_vec()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn oversize_blob_is_refused_at_encode() {
        let blob = vec![0u8; MAX_FRAME];
        let mut sink = Vec::new();
        let e = ControlClientMsg::RequestBlob {
            req_id: 1,
            req: ControlRequest::write_file("/tmp/huge".into()),
            blob,
        }
        .encode(&mut sink)
        .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn oversize_declared_length_is_refused_at_decode() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&((MAX_FRAME + 1) as u32).to_le_bytes());
        buf.push(kind::REQUEST);
        let e = ControlClientMsg::read(&mut Cursor::new(&buf)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_frame_exactly_at_max_frame_survives() {
        let json = serde_json::to_vec(&ControlRequest::write_file("/tmp/big".into())).unwrap();
        let blob = vec![0x5a; MAX_FRAME - CONTROL_HEADER - json.len()];
        let msg = ControlClientMsg::RequestBlob {
            req_id: 1,
            req: ControlRequest::write_file("/tmp/big".into()),
            blob,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        assert_eq!(
            u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize,
            MAX_FRAME
        );
        assert_eq!(ControlClientMsg::read(&mut Cursor::new(&buf)).unwrap(), msg);
    }

    #[test]
    fn error_kinds_round_trip_through_io() {
        use io::ErrorKind as K;
        let pairs = [
            (K::NotFound, WireErrorKind::NotFound),
            (K::PermissionDenied, WireErrorKind::PermissionDenied),
            (K::AlreadyExists, WireErrorKind::AlreadyExists),
            (K::InvalidInput, WireErrorKind::InvalidInput),
            (K::NotADirectory, WireErrorKind::NotADirectory),
            (K::IsADirectory, WireErrorKind::IsADirectory),
            (K::DirectoryNotEmpty, WireErrorKind::DirectoryNotEmpty),
            (K::FileTooLarge, WireErrorKind::FileTooLarge),
            (K::TimedOut, WireErrorKind::TimedOut),
            (K::Interrupted, WireErrorKind::Interrupted),
            (K::WouldBlock, WireErrorKind::Busy),
            (K::Unsupported, WireErrorKind::Unsupported),
            (K::InvalidData, WireErrorKind::InvalidData),
            (K::ConnectionReset, WireErrorKind::ConnectionReset),
        ];
        for (io_kind, wire_kind) in pairs {
            let wire = WireError::from_io(&io::Error::new(io_kind, "boom"));
            assert_eq!(wire.kind, wire_kind, "io {io_kind:?} -> wire");
            assert_eq!(wire.into_io().kind(), io_kind, "wire {wire_kind:?} -> io");
        }
    }

    #[test]
    fn a_stale_view_marker_crosses_the_wire() {
        let wire = WireError::from_io(&crate::host::sqlite::stale_view(9));
        assert_eq!(wire.kind, WireErrorKind::StaleView);
        assert!(crate::host::sqlite::is_stale_view(&wire.into_io()));
    }

    #[test]
    fn error_kinds_that_collapse_do_so_predictably() {
        use io::ErrorKind as K;
        for k in [K::BrokenPipe, K::UnexpectedEof, K::ConnectionReset] {
            assert_eq!(
                WireError::from_io(&io::Error::new(k, "x")).kind,
                WireErrorKind::ConnectionReset
            );
        }
        assert_eq!(
            WireError::from_io(&io::Error::new(K::InvalidFilename, "x")).kind,
            WireErrorKind::InvalidInput
        );
        assert_eq!(WireErrorKind::GitUnavailable.to_io_kind(), K::NotFound);
    }

    #[test]
    fn wire_error_message_survives_into_io() {
        let e = WireError::new(WireErrorKind::NotFound, "/home/me/gone: no such file").into_io();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(e.to_string().contains("/home/me/gone"));
    }

    #[test]
    fn a_nonzero_git_exit_is_ok_not_err() {
        let reply = ControlReply::Ok(ReplyOk::Output(Output {
            status: Some(128),
            stdout: Vec::new(),
            stderr: b"not a git repository".to_vec(),
        }));
        let mut buf = Vec::new();
        ControlServerMsg::Response { req_id: 1, reply }
            .encode(&mut buf)
            .unwrap();
        match ControlServerMsg::read(&mut Cursor::new(&buf)).unwrap() {
            ControlServerMsg::Response { reply, .. } => {
                let ok = reply
                    .into_result()
                    .expect("a non-zero exit is not an error");
                match ok {
                    ReplyOk::Output(o) => {
                        assert_eq!(o.status, Some(128));
                        assert!(!o.success());
                        assert_eq!(o.stderr_trimmed(), "not a git repository");
                    }
                    other => panic!("expected Output, got {other:?}"),
                }
            }
            other => panic!("expected Response, got {other:?}"),
        }
    }

    #[test]
    fn output_bytes_ride_as_base64_not_a_number_array() {
        let out = Output {
            status: Some(0),
            stdout: vec![0u8; 3000],
            stderr: Vec::new(),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(
            json.contains("\"stdout\":\"AAAA"),
            "stdout should be a base64 string, got: {}",
            &json[..60.min(json.len())]
        );
        assert!(!json.contains("[0,0,0"), "must not be a number array");
        assert!(json.len() < 4200, "base64 payload is {} bytes", json.len());
        assert_eq!(serde_json::from_str::<Output>(&json).unwrap(), out);
    }

    #[test]
    fn deadlines_match_the_contract_table() {
        use ControlRequest as R;
        let s = Duration::from_secs;
        let cases: Vec<(R, Duration)> = vec![
            (R::Ping, s(5)),
            (
                R::ReadDir {
                    dir: "/".into(),
                    root: None,
                },
                s(5),
            ),
            (
                R::ReadDir {
                    dir: "/".into(),
                    root: Some("/".into()),
                },
                s(5),
            ),
            (R::Stat { path: "/".into() }, s(5)),
            (R::Exists { path: "/".into() }, s(5)),
            (R::Canonicalize { path: "/".into() }, s(5)),
            (
                R::ReadLink {
                    path: "/alias".into(),
                },
                s(5),
            ),
            (R::RepoRoot { path: "/".into() }, s(5)),
            (R::WatchOpen { dirs: vec![] }, s(5)),
            (
                R::WatchSet {
                    id: 1,
                    dirs: vec![],
                },
                s(5),
            ),
            (R::WatchClose { id: 1 }, s(5)),
            (
                R::ReadFile {
                    path: "/".into(),
                    max_bytes: 1,
                },
                s(30),
            ),
            (
                R::Sqlite {
                    request: Box::new(crate::host::sqlite::SqliteRequest::Open {
                        path: "/data.sqlite".into(),
                    }),
                },
                s(30),
            ),
            (
                R::Sqlite {
                    request: Box::new(crate::host::sqlite::SqliteRequest::Page {
                        view: 1,
                        query: crate::host::sqlite::SqliteQuery {
                            seconds: u64::MAX,
                            ..Default::default()
                        },
                    }),
                },
                s(70),
            ),
            (
                R::Sqlite {
                    request: Box::new(crate::host::sqlite::SqliteRequest::Value {
                        view: 1,
                        query: crate::host::sqlite::SqliteQuery::default(),
                        row: 0,
                        column: 0,
                        offset: 0,
                        max_bytes: 1024,
                    }),
                },
                s(15),
            ),
            (R::WriteFile { path: "/".into() }, s(30)),
            (R::CreateFileNew { path: "/".into() }, s(10)),
            (
                R::CreateDir {
                    path: "/".into(),
                    recursive: false,
                },
                s(10),
            ),
            (
                R::Rename {
                    from: "/".into(),
                    to: "/".into(),
                },
                s(10),
            ),
            (
                R::Remove {
                    path: "/".into(),
                    recursive: false,
                },
                s(10),
            ),
            (
                R::Git {
                    cwd: "/".into(),
                    args: vec![],
                },
                s(20),
            ),
            (
                R::GitBlob {
                    cwd: "/".into(),
                    spec: ":a.rs".into(),
                    max_bytes: 1024,
                },
                s(20),
            ),
            (
                R::Search {
                    roots: vec![],
                    query: String::new(),
                    limit: 1,
                    max_dirs: 1,
                    show_hidden: true,
                },
                s(20),
            ),
            (
                R::SearchContent {
                    roots: vec![],
                    query: ContentQuery::default(),
                    limits: ContentLimits::default(),
                },
                s(30),
            ),
            (
                R::GuiOpen {
                    path: None,
                    workspace: None,
                    machine: None,
                },
                s(5),
            ),
            (R::AgentStates, s(5)),
            (R::PaneProcs { pane_id: 7 }, s(5)),
            (
                R::PaneEndProcessPlan {
                    pane_id: 7,
                    pid: 4242,
                    started: None,
                },
                s(10),
            ),
            (
                R::PaneEndProcess {
                    pane_id: 7,
                    scope: vec![],
                },
                s(15),
            ),
            (R::Routes, s(5)),
            (R::Status, s(5)),
        ];
        for (req, want) in cases {
            assert_eq!(req.deadline(), want, "deadline for {req:?}");
        }
    }

    #[test]
    fn blob_shape_is_known_per_request() {
        for req in every_request() {
            let takes = matches!(req, ControlRequest::WriteFile(_));
            let returns = matches!(
                req,
                ControlRequest::ReadFile { .. }
                    | ControlRequest::ReadChunk { .. }
                    | ControlRequest::GitBlob { .. }
            );
            assert_eq!(req.takes_blob(), takes, "takes_blob for {req:?}");
            assert_eq!(req.returns_blob(), returns, "returns_blob for {req:?}");
        }
    }

    #[test]
    fn hello_ok_round_trips_with_features() {
        let mut buf = Vec::new();
        ControlServerMsg::HelloOk(hello_ok())
            .encode(&mut buf)
            .unwrap();
        match ControlServerMsg::read(&mut Cursor::new(&buf)).unwrap() {
            ControlServerMsg::HelloOk(ok) => {
                assert_eq!(ok.separator, '/');
                assert_eq!(ok.home, "/home/me");
                assert!(ok.has_feature(feature::CONTROL));
                assert!(ok.has_feature(feature::HOST_RPC));
                assert!(!ok.has_feature("workspace-store"));
            }
            other => panic!("expected HelloOk, got {other:?}"),
        }
    }

    #[test]
    fn hello_ok_without_features_still_decodes() {
        let json = br#"{"control_version":1,"protocol_version":3,"build":"old",
                        "separator":"/","home":"/root"}"#;
        let ok: ControlHelloOk = serde_json::from_slice(json).unwrap();
        assert!(ok.features.is_empty());
        assert!(!ok.has_feature(feature::CONTROL));
    }

    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;

    fn connect_to_peer<F, T>(serve: F) -> (TcpStream, thread::JoinHandle<T>)
    where
        F: FnOnce(TcpStream) -> T + Send + 'static,
        T: Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Hello(h) => assert_eq!(h.control_version, CONTROL_VERSION),
                other => panic!("expected Hello, got {other:?}"),
            }
            ControlServerMsg::HelloOk(hello_ok())
                .encode(&mut sock)
                .unwrap();
            sock.flush().unwrap();
            serve(sock)
        });
        (TcpStream::connect(addr).unwrap(), peer)
    }

    fn client_with_peer<F>(events: EventSink, serve: F) -> ControlClient
    where
        F: FnOnce(TcpStream) + Send + 'static,
    {
        let (sock, _) = connect_to_peer(serve);
        ControlClient::over_tcp(sock, &hello(), events).unwrap()
    }

    fn no_events() -> EventSink {
        Box::new(|_| {})
    }

    fn reply_to<W: Write>(w: &mut W, req_id: u64, reply: ReplyOk) {
        ControlServerMsg::Response {
            req_id,
            reply: ControlReply::Ok(reply),
        }
        .encode(w)
        .unwrap();
        w.flush().unwrap();
    }

    #[test]
    fn a_request_and_its_reply_cross_a_real_duplex_stream() {
        let client = client_with_peer(no_events(), |mut sock| {
            for _ in 0..3 {
                match ControlClientMsg::read(&mut sock) {
                    Ok(ControlClientMsg::Request { req_id, req }) => {
                        let reply = match req {
                            ControlRequest::Ping => ReplyOk::Pong,
                            ControlRequest::Stat { .. } => ReplyOk::Meta(meta()),
                            ControlRequest::Exists { .. } => ReplyOk::Bool(true),
                            other => panic!("unexpected request {other:?}"),
                        };
                        reply_to(&mut sock, req_id, reply);
                    }
                    other => panic!("unexpected message {other:?}"),
                }
            }
        });

        assert_eq!(client.hello().separator, '/');
        assert_eq!(client.hello().home, "/home/me");
        assert!(client.is_connected());

        assert_eq!(client.call(ControlRequest::Ping).unwrap(), ReplyOk::Pong);
        assert_eq!(
            client
                .call(ControlRequest::Stat {
                    path: "/etc/hosts".into()
                })
                .unwrap(),
            ReplyOk::Meta(meta())
        );
        assert_eq!(
            client
                .call(ControlRequest::Exists {
                    path: "/etc".into()
                })
                .unwrap(),
            ReplyOk::Bool(true)
        );
    }

    #[test]
    fn a_slow_request_does_not_block_a_fast_one_behind_it() {
        let client = Arc::new(client_with_peer(no_events(), |mut sock| {
            let mut parked_git = None;
            loop {
                match ControlClientMsg::read(&mut sock).unwrap() {
                    ControlClientMsg::Request { req_id, req } => match req {
                        ControlRequest::Git { .. } => parked_git = Some(req_id),
                        ControlRequest::ReadDir { .. } => {
                            reply_to(&mut sock, req_id, ReplyOk::Entries(vec![]));
                            thread::sleep(Duration::from_millis(250));
                            reply_to(
                                &mut sock,
                                parked_git.expect("git arrived first"),
                                ReplyOk::Output(Output {
                                    status: Some(0),
                                    stdout: b"clean".to_vec(),
                                    stderr: Vec::new(),
                                }),
                            );
                            return;
                        }
                        other => panic!("unexpected request {other:?}"),
                    },
                    other => panic!("unexpected message {other:?}"),
                }
            }
        }));

        let (done_tx, done_rx) = mpsc::channel::<&'static str>();

        let slow_client = Arc::clone(&client);
        let slow_done = done_tx.clone();
        let slow = thread::spawn(move || {
            let out = slow_client
                .call(ControlRequest::Git {
                    cwd: "/repo".into(),
                    args: vec!["status".into()],
                })
                .unwrap();
            slow_done.send("git").unwrap();
            out
        });

        thread::sleep(Duration::from_millis(100));
        let entries = client
            .call(ControlRequest::ReadDir {
                dir: "/repo".into(),
                root: None,
            })
            .unwrap();
        done_tx.send("read_dir").unwrap();

        assert_eq!(entries, ReplyOk::Entries(vec![]));
        assert_eq!(
            done_rx.recv().unwrap(),
            "read_dir",
            "the fast request must finish first even though it was issued second"
        );
        assert_eq!(done_rx.recv().unwrap(), "git");
        assert!(matches!(
            slow.join().unwrap(),
            ReplyOk::Output(o) if o.stdout_trimmed() == "clean"
        ));
    }

    /// `post` returns while the peer is still sitting on its answer, and that
    /// answer, when it does arrive, is not handed to the next caller.
    #[test]
    fn a_post_does_not_wait_for_its_answer() {
        let (seen_tx, seen_rx) = mpsc::channel::<u64>();
        let (answer_tx, answer_rx) = mpsc::channel::<()>();
        let client = client_with_peer(no_events(), move |mut sock| {
            let closed = match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request {
                    req_id,
                    req: ControlRequest::WatchClose { id: 7 },
                } => req_id,
                other => panic!("unexpected message {other:?}"),
            };
            seen_tx.send(closed).unwrap();
            answer_rx.recv().unwrap();
            reply_to(&mut sock, closed, ReplyOk::Unit);
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { req_id, .. } => {
                    reply_to(&mut sock, req_id, ReplyOk::Path("/next".into()))
                }
                other => panic!("unexpected message {other:?}"),
            }
        });

        client.post(ControlRequest::WatchClose { id: 7 }).unwrap();
        seen_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the post reached the peer");
        answer_tx.send(()).unwrap();

        let next = client
            .call(ControlRequest::Canonicalize {
                path: "/next".into(),
            })
            .unwrap();
        assert_eq!(next, ReplyOk::Path("/next".into()));
    }

    #[test]
    fn concurrent_callers_each_get_their_own_reply() {
        const N: u64 = 16;
        let client = Arc::new(client_with_peer(no_events(), |mut sock| {
            let mut seen = Vec::new();
            while (seen.len() as u64) < N {
                match ControlClientMsg::read(&mut sock).unwrap() {
                    ControlClientMsg::Request { req_id, req } => seen.push((req_id, req)),
                    other => panic!("unexpected message {other:?}"),
                }
            }
            for (req_id, req) in seen.into_iter().rev() {
                let path = match req {
                    ControlRequest::Canonicalize { path } => path,
                    other => panic!("unexpected request {other:?}"),
                };
                reply_to(&mut sock, req_id, ReplyOk::Path(path));
            }
        }));

        let handles: Vec<_> = (0..N)
            .map(|i| {
                let c = Arc::clone(&client);
                thread::spawn(move || {
                    let want = format!("/p/{i}");
                    let got = c
                        .call(ControlRequest::Canonicalize { path: want.clone() })
                        .unwrap();
                    assert_eq!(
                        got,
                        ReplyOk::Path(want),
                        "caller {i} received another caller's reply"
                    );
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn a_timeout_cancels_that_request_and_leaves_the_connection_usable() {
        let (saw_cancel_tx, saw_cancel_rx) = mpsc::channel();
        let client = client_with_peer(no_events(), move |mut sock| {
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { .. } => {}
                other => panic!("unexpected message {other:?}"),
            }
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Cancel { req_id } => saw_cancel_tx.send(req_id).unwrap(),
                other => panic!("expected Cancel, got {other:?}"),
            }
            reply_to(&mut sock, 1, ReplyOk::Path("/late".into()));
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { req_id, .. } => {
                    reply_to(&mut sock, req_id, ReplyOk::Pong)
                }
                other => panic!("unexpected message {other:?}"),
            }
        });

        let e = client
            .call_with_deadline(
                ControlRequest::Canonicalize {
                    path: "/slow".into(),
                },
                &[],
                Duration::from_millis(150),
            )
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert_eq!(saw_cancel_rx.recv().unwrap(), 1, "cancel names the request");

        assert!(client.is_connected(), "a timeout must not kill the link");
        assert_eq!(
            client.call(ControlRequest::Ping).unwrap(),
            ReplyOk::Pong,
            "the late reply to the abandoned request must not have been \
             mistaken for this one's"
        );
    }

    #[test]
    fn losing_the_link_fails_in_flight_requests_at_once() {
        let client = Arc::new(client_with_peer(no_events(), |mut sock| {
            let _ = ControlClientMsg::read(&mut sock);
            drop(sock);
        }));

        let started = Instant::now();
        let e = client
            .call(ControlRequest::ReadFile {
                path: "/big".into(),
                max_bytes: u64::MAX,
            })
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "should fail on the hangup, not wait out the 30s ReadFile deadline"
        );
        assert!(!client.is_connected());

        let e = client.call(ControlRequest::Ping).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn blobs_ride_in_both_directions() {
        let content: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
        let echoed = content.clone();
        let client = client_with_peer(no_events(), move |mut sock| {
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::RequestBlob { req_id, req, blob } => {
                    assert_eq!(req, ControlRequest::write_file("/tmp/f".into()));
                    assert_eq!(blob, echoed);
                    reply_to(&mut sock, req_id, ReplyOk::Meta(meta()));
                }
                other => panic!("expected RequestBlob, got {other:?}"),
            }
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { req_id, .. } => {
                    ControlServerMsg::ResponseBlob {
                        req_id,
                        reply: ControlReply::Ok(ReplyOk::FileMeta { meta: meta() }),
                        blob: echoed.clone(),
                    }
                    .encode(&mut sock)
                    .unwrap();
                    sock.flush().unwrap();
                }
                other => panic!("expected Request, got {other:?}"),
            }
        });

        let wrote = client
            .call_with_blob(ControlRequest::write_file("/tmp/f".into()), &content)
            .unwrap();
        assert_eq!(wrote, ReplyOk::Meta(meta()));

        let read = client
            .call_full(
                ControlRequest::ReadFile {
                    path: "/tmp/f".into(),
                    max_bytes: u64::MAX,
                },
                &[],
            )
            .unwrap();
        assert_eq!(read.reply, ReplyOk::FileMeta { meta: meta() });
        assert_eq!(read.blob, content, "the blob is the file's content");
    }

    #[test]
    fn an_error_reply_becomes_a_matching_io_error() {
        let client = client_with_peer(no_events(), |mut sock| {
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { req_id, .. } => {
                    ControlServerMsg::Response {
                        req_id,
                        reply: ControlReply::Err(WireError::new(
                            WireErrorKind::FileTooLarge,
                            "/big is 900 MB, over the 10 MB limit",
                        )),
                    }
                    .encode(&mut sock)
                    .unwrap();
                    sock.flush().unwrap();
                }
                other => panic!("unexpected message {other:?}"),
            }
        });

        let e = client
            .call(ControlRequest::ReadFile {
                path: "/big".into(),
                max_bytes: 10 * 1024 * 1024,
            })
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::FileTooLarge);
        assert!(e.to_string().contains("900 MB"));
    }

    #[test]
    fn events_reach_the_sink_interleaved_with_replies() {
        let (tx, rx) = mpsc::channel();
        let sink: EventSink = Box::new(move |e| tx.send(e).unwrap());
        let client = client_with_peer(sink, |mut sock| {
            ControlServerMsg::Event(ControlEvent::Watch {
                id: 1,
                paths: vec!["/a".into()],
            })
            .encode(&mut sock)
            .unwrap();
            match ControlClientMsg::read(&mut sock).unwrap() {
                ControlClientMsg::Request { req_id, .. } => {
                    ControlServerMsg::Event(ControlEvent::WatchOverflow { id: 1 })
                        .encode(&mut sock)
                        .unwrap();
                    reply_to(&mut sock, req_id, ReplyOk::Pong);
                }
                other => panic!("unexpected message {other:?}"),
            }
            ControlServerMsg::Event(ControlEvent::Preempted {
                workspace: "w1".into(),
                by: "other".into(),
            })
            .encode(&mut sock)
            .unwrap();
            sock.flush().unwrap();
        });

        assert_eq!(client.call(ControlRequest::Ping).unwrap(), ReplyOk::Pong);
        let mut got = Vec::new();
        for _ in 0..3 {
            got.push(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(
            got,
            vec![
                ControlEvent::Watch {
                    id: 1,
                    paths: vec!["/a".into()]
                },
                ControlEvent::WatchOverflow { id: 1 },
                ControlEvent::Preempted {
                    workspace: "w1".into(),
                    by: "other".into()
                },
            ]
        );
    }

    #[test]
    fn request_ids_start_at_one_and_increase() {
        let (tx, rx) = mpsc::channel();
        let client = client_with_peer(no_events(), move |mut sock| {
            for _ in 0..4 {
                match ControlClientMsg::read(&mut sock).unwrap() {
                    ControlClientMsg::Request { req_id, .. } => {
                        tx.send(req_id).unwrap();
                        reply_to(&mut sock, req_id, ReplyOk::Pong);
                    }
                    other => panic!("unexpected message {other:?}"),
                }
            }
        });
        for _ in 0..4 {
            client.call(ControlRequest::Ping).unwrap();
        }
        let ids: Vec<u64> = (0..4).map(|_| rx.recv().unwrap()).collect();
        assert_eq!(ids, vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_control_version_mismatch_names_both_versions() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = ControlClientMsg::read(&mut sock);
            let mut ok = hello_ok();
            ok.control_version = CONTROL_VERSION + 7;
            ok.build = "from-the-future".into();
            ControlServerMsg::HelloOk(ok).encode(&mut sock).unwrap();
            sock.flush().unwrap();
        });

        let sock = TcpStream::connect(addr).unwrap();
        let e = ControlClient::over_tcp(sock, &hello(), no_events()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        let msg = e.to_string();
        assert!(msg.contains("from-the-future"), "names the peer: {msg}");
        assert!(
            msg.contains(&format!("v{}", CONTROL_VERSION + 7)),
            "names their version: {msg}"
        );
        assert!(
            msg.contains(&format!("v{CONTROL_VERSION}")),
            "names ours: {msg}"
        );
        assert!(
            is_dialect_refusal(&msg),
            "and the GUI can tell this apart from an unreachable host, which is what \
             decides whether it may offer to replace the far end's binary: {msg}"
        );
    }

    #[test]
    fn other_connect_failures_are_not_dialect_refusals() {
        for other in [
            "Connection refused (os error 61)",
            "ssh: handshake failed: no matching key exchange method",
            "the remote lyrel-server did not start: exit status 127",
            "could not resolve the remote home directory: Permission denied",
            "control peer answered the handshake with Bye instead of HELLO_OK",
        ] {
            assert!(!is_dialect_refusal(other), "{other}");
        }
        assert!(is_dialect_refusal(&dialect_refusal("26.7.6", 2, 3)));
    }

    #[test]
    fn a_dialect_refusal_parses_back_into_its_parts() {
        let wrapped = format!("java answered: {}", dialect_refusal("26.7.7-nightly", 4, 5));
        assert_eq!(
            parse_dialect_refusal(&wrapped),
            Some(DialectRefusal {
                peer_build: "26.7.7-nightly".into(),
                peer: 4,
                ours: 5,
            }),
            "the GUI reads the build and both versions back out to say which side is behind"
        );
        for other in [
            "Connection refused (os error 61)",
            "control peer answered the handshake with Bye instead of HELLO_OK",
        ] {
            assert_eq!(parse_dialect_refusal(other), None, "{other}");
        }
    }

    #[test]
    fn a_handshake_answered_with_the_wrong_frame_is_invalid_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = ControlClientMsg::read(&mut sock);
            ControlServerMsg::Event(ControlEvent::WatchOverflow { id: 1 })
                .encode(&mut sock)
                .unwrap();
            sock.flush().unwrap();
        });
        let sock = TcpStream::connect(addr).unwrap();
        let e = ControlClient::over_tcp(sock, &hello(), no_events()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    struct IdleReader {
        socket: TcpStream,
        handshake_thread: thread::ThreadId,
        started: Option<mpsc::Sender<()>>,
    }

    impl Read for IdleReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // HELLO_OK is read synchronously. Signal from inside the reader
            // thread's first read, which has no data or EOF to return.
            if thread::current().id() != self.handshake_thread
                && let Some(started) = self.started.take()
            {
                started.send(()).unwrap();
            }
            self.socket.read(buf)
        }
    }

    fn idle_client() -> (ControlClient, thread::JoinHandle<()>) {
        let (socket, peer) = connect_to_peer(|mut socket| {
            // Keep receiving without replying. The client's shutdown sends EOF,
            // and closing this end wakes any pending read on the client socket.
            io::copy(&mut socket, &mut io::sink()).unwrap();
        });
        let (started, ready) = mpsc::channel();
        let reader = IdleReader {
            socket: socket.try_clone().unwrap(),
            handshake_thread: thread::current().id(),
            started: Some(started),
        };
        let shutdown = Arc::new(socket.try_clone().unwrap());
        let client =
            ControlClient::connect_with(reader, socket, Some(shutdown), &hello(), no_events())
                .unwrap();
        ready.recv().unwrap();
        (client, peer)
    }

    #[test]
    fn closing_an_idle_client_returns_promptly() {
        let (client, peer) = idle_client();
        assert_eq!(
            client
                .call_with_deadline(ControlRequest::Ping, &[], Duration::ZERO)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );

        let started = Instant::now();
        client.close();
        assert!(
            started.elapsed() < CLOSE_GRACE * 2,
            "close() took {:?}; it must not wait on a peer that will never speak",
            started.elapsed()
        );
        peer.join().unwrap();
    }

    #[test]
    fn dropping_an_idle_client_returns_promptly() {
        let (client, peer) = idle_client();
        let started = Instant::now();
        drop(client);
        assert!(
            started.elapsed() < CLOSE_GRACE * 2,
            "drop took {:?}",
            started.elapsed()
        );
        peer.join().unwrap();
    }

    #[test]
    fn close_reaps_the_reader_when_the_link_can_be_shut_down() {
        let (client, peer) = idle_client();
        let started = Instant::now();
        client.close();
        assert!(
            started.elapsed() < CLOSE_GRACE,
            "reader should have been reaped, not waited out: {:?}",
            started.elapsed()
        );
        assert!(!client.is_connected());
        peer.join().unwrap();
    }

    #[test]
    fn a_malformed_frame_tears_the_connection_down() {
        let client = client_with_peer(no_events(), |mut sock| {
            let _ = ControlClientMsg::read(&mut sock);
            write_frame(&mut sock, 64, &[0u8; 16]).unwrap();
            sock.flush().unwrap();
            thread::sleep(Duration::from_secs(2));
        });
        let e = client.call(ControlRequest::Ping).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
        assert!(!client.is_connected());
    }

    #[test]
    fn control_v26_host_procs_wire_roundtrips() {
        use crate::daemon::protocol::{
            EndProcessOutcome, EndProcessState, HostProcEntry, HostProcs, ProcIdentity,
        };

        assert_eq!(feature::HOST_PROCS, "host-procs-v1");

        let reqs = vec![
            ControlRequest::HostProcs,
            ControlRequest::HostEndProcess {
                target: ProcIdentity {
                    pid: 4242,
                    started: Some(12345),
                },
            },
        ];
        for req in reqs {
            let raw = serde_json::to_string(&req).unwrap();
            let decoded: ControlRequest = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded, req);
        }

        let replies = vec![
            ReplyOk::HostProcs(HostProcs {
                procs: vec![HostProcEntry {
                    pid: 4242,
                    name: "python3".into(),
                    cpu_percent: 84.5,
                    rss: 1024 * 1024 * 512,
                    started: Some(12345),
                }],
            }),
            ReplyOk::HostEndProcess(EndProcessOutcome {
                pid: 4242,
                name: "python3".into(),
                state: EndProcessState::Ended,
            }),
        ];
        for reply in replies {
            let raw = serde_json::to_string(&reply).unwrap();
            let decoded: ReplyOk = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded, reply);
        }
    }

    #[test]
    fn control_v25_lsp_process_wire_roundtrips() {
        use std::collections::BTreeMap;

        assert_eq!(feature::LSP_PROCESS_V1, "lsp-process-v1");

        let mut env = BTreeMap::new();
        env.insert("RUST_LOG".into(), "info".into());
        let spawn = ControlRequest::StdioSpawn {
            id: 42,
            program: "rust-analyzer".into(),
            args: vec!["--stdio".into()],
            cwd: Some("/workspace".into()),
            env,
        };
        let write_req = ControlRequest::StdioWrite { id: 42 };
        assert!(write_req.takes_blob());
        assert!(!spawn.takes_blob());

        let requests = vec![
            ControlRequest::ResolveExecutable {
                program: "rust-analyzer".into(),
            },
            spawn,
            ControlRequest::StdioCloseStdin { id: 42 },
            ControlRequest::StdioCredit {
                id: 42,
                bytes: STDIO_WINDOW_REFILL_THRESHOLD,
            },
            ControlRequest::StdioClose { id: 42 },
        ];
        for (idx, req) in requests.into_iter().enumerate() {
            let msg = ControlClientMsg::Request {
                req_id: idx as u64 + 1,
                req: req.clone(),
            };
            let mut wire = Vec::new();
            msg.encode(&mut wire).unwrap();
            let decoded = ControlClientMsg::read(&mut &wire[..]).unwrap();
            assert_eq!(decoded, msg);
        }

        let blob_msg = ControlClientMsg::RequestBlob {
            req_id: 99,
            req: write_req,
            blob: b"\x00hello\xff".to_vec(),
        };
        let mut wire = Vec::new();
        blob_msg.encode(&mut wire).unwrap();
        assert_eq!(ControlClientMsg::read(&mut &wire[..]).unwrap(), blob_msg);

        let replies = vec![
            ControlServerMsg::Response {
                req_id: 1,
                reply: ControlReply::Ok(ReplyOk::OptPath(Some("/usr/bin/rust-analyzer".into()))),
            },
            ControlServerMsg::Response {
                req_id: 2,
                reply: ControlReply::Ok(ReplyOk::StdioSpawned {
                    id: 42,
                    pid: Some(12345),
                }),
            },
            ControlServerMsg::Event(ControlEvent::StdioOutput {
                id: 42,
                stream: crate::host::StdioStream::Stdout,
                bytes: b"\x00\x01stdout\xff".to_vec(),
            }),
            ControlServerMsg::Event(ControlEvent::StdioOutput {
                id: 42,
                stream: crate::host::StdioStream::Stderr,
                bytes: b"stderr line\n".to_vec(),
            }),
            ControlServerMsg::Event(ControlEvent::StdioExited {
                id: 42,
                code: Some(0),
            }),
        ];
        for msg in replies {
            let mut wire = Vec::new();
            msg.encode(&mut wire).unwrap();
            let decoded = ControlServerMsg::read(&mut &wire[..]).unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn browser_open_request_reply_and_event_round_trip() {
        assert_eq!(feature::BROWSER_HANDOFF, "browser-handoff-v1");
        assert!(ControlHello::gui("t", "h").browser_handoff);
        assert!(
            ControlHello::host_rpc("t", "h")
                .with_preview()
                .browser_handoff
        );
        assert!(
            ControlHello::host_rpc("t", "h")
                .with_browser_handoff()
                .browser_handoff
        );
        assert!(!ControlHello::host_rpc("t", "h").browser_handoff);

        let req = ControlClientMsg::Request {
            req_id: 7,
            req: ControlRequest::BrowserOpen {
                pane: 5,
                url:
                    "https://auth.example.com/oauth?redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcb"
                        .into(),
                client: Some("macbook".into()),
            },
        };
        let mut wire = Vec::new();
        req.encode(&mut wire).unwrap();
        assert_eq!(ControlClientMsg::read(&mut &wire[..]).unwrap(), req);

        let outcomes = [
            BrowserOpenOutcome::Delivered {
                client: BrowserClientInfo {
                    token: "tok-1".into(),
                    hostname: "macbook".into(),
                },
            },
            BrowserOpenOutcome::Ambiguous {
                clients: vec![
                    BrowserClientInfo {
                        token: "tok-1".into(),
                        hostname: "macbook".into(),
                    },
                    BrowserClientInfo {
                        token: "tok-2".into(),
                        hostname: "thinkpad".into(),
                    },
                ],
            },
            BrowserOpenOutcome::NoClient,
        ];
        for (i, outcome) in outcomes.into_iter().enumerate() {
            let msg = ControlServerMsg::Response {
                req_id: i as u64 + 1,
                reply: ControlReply::Ok(ReplyOk::BrowserOpen(outcome)),
            };
            let mut buf = Vec::new();
            msg.encode(&mut buf).unwrap();
            assert_eq!(ControlServerMsg::read(&mut &buf[..]).unwrap(), msg);
        }

        let ev = ControlServerMsg::Event(ControlEvent::BrowserOpen {
            workspace: WorkspaceId::new().to_string(),
            pane: 5,
            url: "http://localhost:3000/app".into(),
        });
        let mut buf = Vec::new();
        ev.encode(&mut buf).unwrap();
        assert_eq!(ControlServerMsg::read(&mut &buf[..]).unwrap(), ev);
    }
}

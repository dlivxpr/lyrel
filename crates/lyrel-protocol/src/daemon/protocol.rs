use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// Per-pane graphics byte budgets this build grants a pane session at
/// negotiation (`ClientMsg::GraphicsCapacity`). The authoritative pane-side
/// graphics state consumes the same two numbers, so the allowance a client
/// announces and the ceiling the renderer enforces can never drift apart:
/// they are one constant read from both sides of the wire.
pub const MAX_PANE_ENCODED_BYTES: usize = 512 << 20;
pub const MAX_PANE_DECODED_BYTES: usize = 512 << 20;

pub const MAX_DAEMON_GRAPHICS_QUEUE_BYTES: usize = 1280 << 20;
/// Conservative 64-bit resource/placement ownership, including map/Arc headers.
pub const GRAPHICS_METADATA_ENTRY_BYTES: usize = 512;
pub const MAX_PANE_GRAPHICS_METADATA_BYTES: usize = 4 << 20;
pub const MAX_AGGREGATE_GRAPHICS_METADATA_BYTES: usize = 16 << 20;
static GRAPHICS_QUEUE_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(any(test, feature = "test-support"))]
static GRAPHICS_QUEUE_LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// Pin the daemon-wide graphics queue budget below its production ceiling.
/// Test-only: enabled by this crate's `test-support` feature so the core's
/// retention tests (which run against `lyrel-protocol` as a dependency) can
/// force the eviction paths without allocating gigabytes.
#[cfg(any(test, feature = "test-support"))]
pub fn inject_graphics_queue_limit(bytes: usize) {
    assert!(GRAPHICS_QUEUE_LIMIT.set(bytes).is_ok());
}

/// How many bytes the daemon-wide graphics queue currently accounts. Paired
/// with [`inject_graphics_queue_limit`] for the same tests.
#[cfg(any(test, feature = "test-support"))]
pub fn graphics_queue_usage() -> usize {
    GRAPHICS_QUEUE_BYTES.load(std::sync::atomic::Ordering::Acquire)
}

fn graphics_queue_limit() -> usize {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(&bytes) = GRAPHICS_QUEUE_LIMIT.get() {
        return bytes;
    }
    MAX_DAEMON_GRAPHICS_QUEUE_BYTES
}

#[derive(Debug)]
struct GraphicsQueueReservation(usize);

impl Drop for GraphicsQueueReservation {
    fn drop(&mut self) {
        GRAPHICS_QUEUE_BYTES.fetch_sub(self.0, std::sync::atomic::Ordering::AcqRel);
    }
}

#[derive(Debug)]
struct GraphicsPacketInner {
    bytes: Vec<u8>,
    _reservation: Option<GraphicsQueueReservation>,
}

/// One encoded graphics mutation shared by the authority and all queued
/// consumers. Daemon reservations survive eviction until the last writer drops
/// the packet; receiving clients account their own source leases separately.
#[derive(Clone, Debug)]
pub struct GraphicsPacket(std::sync::Arc<GraphicsPacketInner>);

impl GraphicsPacket {
    /// Encode one mutation against the daemon-wide queue budget, or return
    /// `None` when the budget cannot take `bytes`. Cross-package seam: the
    /// graphics authority lives in `lyrel-core`, the budget it encodes
    /// against lives here with the wire values.
    pub fn try_encode(bytes: usize, encode: impl FnOnce() -> Vec<u8>) -> Option<Self> {
        use std::sync::atomic::Ordering;
        GRAPHICS_QUEUE_BYTES
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|next| *next <= graphics_queue_limit())
            })
            .ok()?;
        let reservation = GraphicsQueueReservation(bytes);
        let data = encode();
        assert!(
            data.capacity() <= bytes,
            "graphics packet exceeded its preallocation reservation"
        );
        Some(Self(std::sync::Arc::new(GraphicsPacketInner {
            bytes: data,
            _reservation: Some(reservation),
        })))
    }

    pub fn into_vec(self) -> Vec<u8> {
        match std::sync::Arc::try_unwrap(self.0) {
            Ok(inner) => inner.bytes,
            Err(inner) => inner.bytes.clone(),
        }
    }
}

impl From<Vec<u8>> for GraphicsPacket {
    fn from(bytes: Vec<u8>) -> Self {
        Self(std::sync::Arc::new(GraphicsPacketInner {
            bytes,
            _reservation: None,
        }))
    }
}

impl std::ops::Deref for GraphicsPacket {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0.bytes
    }
}

impl PartialEq for GraphicsPacket {
    fn eq(&self, other: &Self) -> bool {
        self.0.bytes == other.0.bytes
    }
}
impl Eq for GraphicsPacket {}

/// A frame is a little-endian `u32` length, a one-byte kind, then the payload.
const HEADER: usize = 5;

/// v10 requires mutual version negotiation before opening a pane session.
/// v11 distinguishes invisible virtual prototypes from direct placements.
/// v12 carries pixel-free eviction metadata and bounded desktop capacity.
/// v13 reports connection-local absolute viewports with layout epochs.
/// v14 carries each placement/prototype's own last-active live protection.
/// v15 completes each graphics pressure request on its requesting endpoint.
/// v16 carries immutable frames, atomic selection, relative-placement edges,
/// and signed coordinates.
/// v17 carries daemon-owned playback timelines, visibility pause metadata,
/// and immutable replacement content for frame one (stable root identity).
/// v18 adds the daemon-owned glyph glossary with its controller-bound
/// frontend coverage query (`DaemonMsg::GlyphQuery` /
/// `ClientMsg::GlyphQueryResult`), authoritative OSC 9;4 progress snapshots
/// and ordered updates, and the opt-in pane colour projection.
/// v19 adds exact iTerm2 destination pixels to each graphics placement. That
/// is additive JSON, but a v18 client would ignore the fields and silently
/// paint a different size, so mixed builds are rejected instead: the daemon
/// answers its version and closes, and the client reports the update.
/// v20 assigns explicit OSC notices an occurrence ID in the owning daemon.
/// v21 carries the predecessor on native SSH spawns to resume a tab reopen.
pub const PROTOCOL_VERSION: u32 = 21;

pub const FEATURE_PANE_OWNER: &str = "pane-owner";
/// Spawn remains provisional until its requester attaches on the same connection.
pub const FEATURE_SPAWN_CLAIM: &str = "spawn-claim";
/// Explicit execution results and client-local OpenCode presence snapshots.
pub const FEATURE_AGENT_RESULTS: &str = "agent-results";
/// Request identities and independently resolved concurrent human-input waits.
pub const FEATURE_AGENT_REQUESTS: &str = "agent-requests";
/// Optional daemon-clock timestamp in the existing AgentStatus JSON payload.
pub const FEATURE_AGENT_STATE_AGE: &str = "agent-state-age";

/// The daemon echoes a `DaemonMsg::Size` to the controlling subscriber, in
/// stream order, when it applies a `ClientMsg::Resize`. A client that sees
/// this feature defers its local grid reflow to that echo so the reflow lands
/// at the stream position where the PTY actually changed geometry; against an
/// older daemon it must keep reflowing locally at request time.
pub const FEATURE_RESIZE_ECHO: &str = "resize-echo";

/// Bounded XTGETTCAP is consumed and answered exactly once by the live daemon,
/// never by a desktop/CLI parser or snapshot replay.
pub const FEATURE_XTGETTCAP_OWNER: &str = "xtgettcap-owner";

/// The daemon admits static inline Sixel into the existing bounded graphics
/// authority: the DCS is extracted before the text ring, pixels and placements
/// replay to a fresh consumer without the producer resending, and refusals
/// leave accepted resources and later text coherent. A client that does not see
/// this feature must not advertise Sixel in its DA1 answer, because a routed
/// remote endpoint that lacks it would silently drop the image.
pub const FEATURE_STATIC_SIXEL: &str = "static-sixel";

/// The daemon can seed a new pane with the screen a dead one left behind, named
/// by `ClientMsg::Spawn`'s `restore` field. A client that does not see this
/// feature leaves the field out: an older daemon would ignore it and spawn a
/// blank pane, which is the same outcome, but sending it would make the wire
/// claim a restore that never happened.
pub const FEATURE_RESTORE_SCROLLBACK: &str = "restore-scrollback";

/// The daemon opens panes inside Windows ConPTY (conhost). Advertised only on
/// Windows daemons (`lyrel-server` and local daemon) so any desktop client —
/// including macOS connecting to a remote Windows `lyrel-server` — selects
/// ConPTY cursor, reflow, and input handling instead of `PtySource::Raw` (#537).
pub const FEATURE_CONPTY: &str = "conpty";

/// The daemon can replace its own binary without stopping, keeping every pty
/// and everything running on one — `ClientMsg::Handoff`. Advertised only where
/// it can actually be done, which is where `execve` exists, so a client can use
/// it to choose between offering an upgrade that costs the user nothing and one
/// that costs them every running command.
pub const FEATURE_HANDOFF: &str = "handoff";

/// The daemon's router understands `RouteAction::UpdateServer`: put this
/// build's server on a remote host even when one speaking our dialect is
/// already there. A daemon without it cannot decode a header asking for that
/// and drops the route unanswered, so the client checks first and says why.
pub const FEATURE_UPDATE_SERVER: &str = "update-server";

/// The daemon owns the Glyph Protocol glossary: it validates and retains
/// accepted definitions, strips rejected ones, and asks the pane's render-
/// opted controller for actual font coverage when answering `q`. A client
/// that does not see this feature must not derive or claim any glyph from
/// producer bytes; a client that does sees only daemon-accepted bodies.
pub const FEATURE_GLYPH_REGISTRY: &str = "glyph-registry";

/// The daemon retains the accepted glyph glossary outside the text replay
/// ring and projects it after the ring to a consumer that opts in with
/// `ClientMsg::SubscribeGlyphState`. The opt-in is a decode/transport
/// credential only: it keeps the pane's snapshots ordered and recoverable
/// for non-rendering clients, but it does not make the consumer the
/// frontend-bound `GlyphQuery` answerer — that requires the render opt-in
/// below. A client that does not see this feature leaves the opt-in unsent,
/// and a controller that never opted in is not sent projection frames
/// either, because a peer that predates the projection cannot decode the
/// kind. The pane protocol version is unchanged: both messages are additive
/// and gated on this feature.
pub const FEATURE_GLYPH_STATE: &str = "glyph-state";

/// The render opt-in is the pane's coverage credential: only a controller
/// that declared it is handed the frontend-bound `GlyphQuery`, and only such
/// a pane can answer the `s` probe with `fmt=glyf`. The renderer has to keep
/// the whole monochrome v1.12 contract the advertisement promises, so a
/// client that merely decodes the projection — or a build that predates it —
/// is asked neither and must never be described as supported. A client that
/// does not see this feature leaves the opt-in unsent; `q` and `s` on such a
/// pane stay silent, the truthful "unsupported" answer. The pane protocol
/// version is unchanged: the message is additive and gated on this feature.
pub const FEATURE_GLYPH_SUPPORT: &str = "glyph-support";

/// The daemon keeps an authoritative, bounded pane-local colour override layer
/// and projects it to a consumer that opts in with
/// `ClientMsg::SubscribePaneColors`. Without this feature a client leaves the
/// opt-in unsent and refuses OSC colour changes rather than applying a
/// ring-only copy that a trim would silently lose.
pub const FEATURE_PANE_COLORS: &str = "pane-colors";

/// The daemon validates OSC 7501 program-status reports with the pinned Rio VT
/// parser, retains the resulting record hierarchy outside the text ring, and
/// projects it to a consumer that opts in with
/// `ClientMsg::SubscribeProgramStatus`. Only the live daemon answers the
/// feature-detection query and publishes `ProgramStatus` frames; a client that
/// does not see this feature leaves its decoder alone instead of pretending
/// the endpoint owns the records. The pane protocol version is unchanged:
/// the opt-in and the frame are additive and mutually gated on this feature.
pub const FEATURE_PROGRAM_STATUS: &str = "program-status";

/// The daemon keeps pane title facts under the validated-title contract the
/// pinned Rio VT parser gives the window: OSC 0/2 at most 255 UTF-8 bytes,
/// strict UTF-8, no trimming, empty payload reset, and a rejected report that
/// leaves the standing title and its lifetime untouched. A client that does
/// not see this name must not claim daemon/window title parity: the older
/// endpoint's facts were produced under its own rules, and the client keeps
/// using the session while telling the user that endpoint needs updating.
pub const FEATURE_VALIDATED_TITLES: &str = "validated-titles";

/// A client may request text observation with an explicit initial replay boundary.
/// Older clients keep using `Observe`, which retains image delivery and has no boundary.
pub const FEATURE_OBSERVER_REPLAY_END: &str = "observer-replay-end";

/// The daemon can deliver an interactive viewport checkpoint first on attach or
/// reconnect, stream live output with monotonic sequence numbers (`OutputSeq`),
/// and serve bounded history pages newest-first on demand (`HistoryPageRequest`
/// / `HistoryPage`). Both messages and frames are additive and gated on
/// `ClientMsg::SubscribeViewportAttach`; older peers fall back to full-ring
/// `Size`/`Snapshot`/`Output` replay.
pub const FEATURE_VIEWPORT_ATTACH: &str = "viewport-attach";

/// The daemon reports structured port forward lifecycle states (`ForwardState`:
/// active, waiting to reconnect, port conflict, disabled, ended), distinguishes
/// saved vs temporary rules across unexpected drops and deliberate disconnects,
/// and probes listening ports for native SSH panes (#549).
pub const FEATURE_FORWARD_STATE: &str = "forward-state";

/// The daemon supports multi-client read-only observation (`ObserveSince`),
/// bounded sequence catch-up (`CatchUp` with full `ViewportCheckpoint` fallback),
/// explicit control takeover (`TakeControl`), and live control-role notifications
/// (`ControlRole`). All messages and frames are additive and gated on
/// `ClientMsg::SubscribeMultiClient`.
pub const FEATURE_MULTI_CLIENT: &str = "multi-client-observe";

/// The daemon supports the OSC 7577 program resume protocol with per-pane
/// token/MAC authentication, declarative TOML trust rules, and one-shot
/// restore execution with shell fallback (#548).
pub const FEATURE_PROGRAM_RESUME: &str = "program-resume";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonVersion {
    pub protocol: u32,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub instance: String,
}

impl DaemonVersion {
    pub fn current() -> DaemonVersion {
        let mut features = vec![
            FEATURE_PANE_OWNER.to_string(),
            FEATURE_SPAWN_CLAIM.to_string(),
            FEATURE_RESIZE_ECHO.to_string(),
            FEATURE_RESTORE_SCROLLBACK.to_string(),
            FEATURE_UPDATE_SERVER.to_string(),
            FEATURE_AGENT_RESULTS.to_string(),
            FEATURE_AGENT_REQUESTS.to_string(),
            FEATURE_AGENT_STATE_AGE.to_string(),
            FEATURE_GLYPH_REGISTRY.to_string(),
            FEATURE_GLYPH_STATE.to_string(),
            FEATURE_GLYPH_SUPPORT.to_string(),
            FEATURE_PANE_COLORS.to_string(),
            FEATURE_PROGRAM_STATUS.to_string(),
            FEATURE_XTGETTCAP_OWNER.to_string(),
            FEATURE_STATIC_SIXEL.to_string(),
            FEATURE_VALIDATED_TITLES.to_string(),
            FEATURE_OBSERVER_REPLAY_END.to_string(),
            FEATURE_VIEWPORT_ATTACH.to_string(),
            FEATURE_FORWARD_STATE.to_string(),
            FEATURE_MULTI_CLIENT.to_string(),
            FEATURE_PROGRAM_RESUME.to_string(),
        ];
        if cfg!(unix) {
            features.push(FEATURE_HANDOFF.to_string());
        }
        if cfg!(windows) {
            features.push(FEATURE_CONPTY.to_string());
        }
        DaemonVersion {
            protocol: PROTOCOL_VERSION,
            build: env!("CARGO_PKG_VERSION").to_string(),
            features,
            instance: process_instance().to_string(),
        }
    }

    pub fn has_feature(&self, name: &str) -> bool {
        self.features.iter().any(|f| f == name)
    }
}

/// Negotiate on a fresh pane stream, after any routing prefix and before opening
/// a session. The caller supplies its read deadline. Diagnostic Version probes
/// remain separate; an older server can answer this probe and be refused before
/// it is sent a Spawn/Attach request. Non-rendering streams (CLI, observer,
/// diagnostics) use this; they never claim they can paint `fmt=glyf`.
pub fn negotiate_pane<S: Read + Write>(stream: &mut S) -> io::Result<DaemonVersion> {
    negotiate_pane_rendering(stream, false)
}

/// Negotiate as a controller that renders the complete monochrome v1.12
/// contract. Only a rendering GUI consumer calls this variant with
/// `renders_glyphs`; a CLI or observational stream keeps `negotiate_pane` and
/// never claims it can paint `fmt=glyf`, so the daemon never advertises `s`
/// support it cannot honour.
pub fn negotiate_pane_rendering<S: Read + Write>(
    stream: &mut S,
    renders_glyphs: bool,
) -> io::Result<DaemonVersion> {
    ClientMsg::Negotiate {
        protocol: PROTOCOL_VERSION,
    }
    .encode(stream)?;
    stream.flush()?;
    match DaemonMsg::read(stream)? {
        DaemonMsg::Version(version) if version.protocol == PROTOCOL_VERSION => {
            if !version.has_feature(FEATURE_XTGETTCAP_OWNER) {
                return Err(io::Error::other(format!(
                    "pane peer (build {}) lacks {}; update lyrel or lyrel-server explicitly; no daemon restart was attempted",
                    version.build, FEATURE_XTGETTCAP_OWNER
                )));
            }
            // Opt in only after the peer says it can project the authoritative
            // layer. An older daemon never advertises the feature and never
            // sees this message; an older client never sends it, so the daemon
            // never sends it a frame kind it cannot decode.
            if version.has_feature(FEATURE_PANE_COLORS) {
                ClientMsg::SubscribePaneColors.encode(stream)?;
                stream.flush()?;
            }
            // Same rule for the retained glossary: only a daemon that owns the
            // projection is told this client can decode it, and an old client
            // could never send this message or receive the frame kind.
            if version.has_feature(FEATURE_GLYPH_STATE) {
                ClientMsg::SubscribeGlyphState.encode(stream)?;
                stream.flush()?;
            }
            // Only ask for the retained record projection when the peer owns
            // it: an older daemon never advertises the feature, never sees the
            // opt-in, and therefore never sends a kind this decoder lacks.
            if version.has_feature(FEATURE_PROGRAM_STATUS) {
                ClientMsg::SubscribeProgramStatus.encode(stream)?;
                stream.flush()?;
            }
            // A rendering controller additionally asserts the complete
            // monochrome-render contract so the pane may answer `s` with
            // `fmt=glyf`. `renders_glyphs` is a caller credential, not a
            // default: `negotiate_pane` leaves it false, and a daemon that
            // never advertises the feature is never sent this message.
            if renders_glyphs && version.has_feature(FEATURE_GLYPH_SUPPORT) {
                ClientMsg::SubscribeGlyphRender.encode(stream)?;
                stream.flush()?;
            }
            // Every session consumer, including CLI and routed clients, starts
            // with a finite source allowance. Rendering consumers additionally
            // grant each resource from their shared process-wide byte budget.
            ClientMsg::GraphicsCapacity {
                encoded_bytes: MAX_PANE_ENCODED_BYTES as u64,
                decoded_bytes: MAX_PANE_DECODED_BYTES as u64,
                offers: false,
            }
            .encode(stream)?;
            stream.flush()?;
            Ok(version)
        }
        DaemonMsg::Version(version) => Err(io::Error::other(format!(
            "pane peer (build {}) speaks protocol v{}, this build speaks v{}; update lyrel or lyrel-server",
            version.build, version.protocol, PROTOCOL_VERSION
        ))),
        DaemonMsg::Error(message) => Err(io::Error::other(message)),
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected pane protocol negotiation, got {other:?}"),
        )),
    }
}

pub fn process_instance() -> &'static str {
    static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INSTANCE.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_w: u16,
    pub cell_h: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellSpec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub args_are_lyrel_defaults: bool,
}

pub fn ssh_option_takes_value(flag: char) -> bool {
    matches!(
        flag,
        'B' | 'b'
            | 'c'
            | 'D'
            | 'E'
            | 'e'
            | 'F'
            | 'I'
            | 'i'
            | 'J'
            | 'L'
            | 'l'
            | 'm'
            | 'O'
            | 'o'
            | 'p'
            | 'Q'
            | 'R'
            | 'S'
            | 'W'
            | 'w'
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub pane_id: u64,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub title: String,
    /// See [`crate::core::machine::PaneRecord::osc_title`] — the terminal's own
    /// title, not the foreground process name `title` carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_title: Option<String>,
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteContext {
    pub kind: RemoteKind,
    pub argv: Vec<String>,
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteKind {
    Ssh,
    NativeSsh,
    Wsl,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackForwardRequest {
    pub pane_id: u64,
    pub remote_host: String,
    pub remote_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRequest {
    pub workspace: crate::core::session::WorkspaceId,
    pub spec: Box<NativeSshSpec>,
    pub view_pane: u64,
    pub op: WorkspaceOp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceOp {
    EnsureLoopback {
        remote_host: String,
        remote_port: u16,
    },
    AddForward {
        rule: SshForwardRule,
    },
    RemoveForward {
        forward_id: u64,
    },
    SetForwardEnabled {
        forward_id: u64,
        enabled: bool,
    },
    ListForwards,
    TeardownForwards,
    SftpList {
        path: String,
    },
    SftpOp {
        op: SftpOp,
    },
    SftpTransferStart {
        spec: SftpTransferSpec,
    },
    SftpTransferList,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackForward {
    pub local_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SshAuthMode {
    #[default]
    Auto,
    Gssapi,
    Password,
    PublicKey,
    Agent,
    KeyboardInteractive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SshProxy {
    #[default]
    None,
    Command(String),
    Socks {
        host: String,
        port: u16,
    },
    Http {
        host: String,
        port: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SshAlgorithms {
    #[serde(default)]
    pub kex: Vec<String>,
    #[serde(default)]
    pub cipher: Vec<String>,
    #[serde(default)]
    pub mac: Vec<String>,
    #[serde(default)]
    pub host_key: Vec<String>,
    #[serde(default)]
    pub compression: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SshForwardKind {
    Local,
    Remote,
    Dynamic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshForwardRule {
    pub kind: SshForwardKind,
    pub bind_host: String,
    pub bind_port: u16,
    #[serde(default)]
    pub target_host: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default)]
    pub description: Option<String>,
    /// A switched-off rule is registered but binds nothing. Defaults to on,
    /// and is not a `PROTOCOL_VERSION` bump: a peer that predates it never
    /// sends it and every rule it knows is live, while one that receives it
    /// ignores it — the worst case is an older far end opening a rule the
    /// user switched off, which is what it always did.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether this rule is an explicitly saved host profile rule (`true`) or a
    /// temporary session forward (`false`). Saved and enabled rules auto-start on
    /// subsequent connections; temporary forwards recover across unexpected drops
    /// and end on manual close or deliberate disconnect.
    #[serde(default)]
    pub saved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SftpEntryKind {
    File,
    Dir,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SftpEntry {
    pub name: String,
    pub kind: SftpEntryKind,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: u64,
    #[serde(default)]
    pub permissions: u32,
    #[serde(default)]
    pub target_is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SftpOp {
    Stat {
        path: String,
    },
    Mkdir {
        path: String,
    },
    CreateFile {
        path: String,
    },
    RemoveFile {
        path: String,
    },
    RemoveDir {
        path: String,
    },
    Rename {
        from: String,
        to: String,
    },
    Chmod {
        path: String,
        mode: u32,
    },
    Readlink {
        path: String,
    },
    Realpath {
        path: String,
    },
    /// Whole-file read, for the built-in editor. `max_bytes` is the reader's
    /// own ceiling; a file larger than it answers with an error instead of a
    /// truncated body that would later be saved back short.
    ReadFile {
        path: String,
        max_bytes: u64,
    },
    /// Whole-file write, in place (truncate + write, no temp-and-rename): the
    /// editor saves over a file the user already has open, and replacing the
    /// inode would silently drop its mode and ownership.
    WriteFile {
        path: String,
        #[serde(with = "crate::host::b64")]
        bytes: Vec<u8>,
    },
    WriteDocument {
        path: String,
        #[serde(with = "crate::host::b64")]
        bytes: Vec<u8>,
        baseline: crate::host::WriteBaseline,
    },
    /// Run a non-interactive `git` command in `cwd` over an SSH exec channel
    /// on the pane's native-SSH connection, powering the SCM panel without a
    /// full remote workspace server.
    Git {
        cwd: String,
        args: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SftpOpResult {
    Done,
    Stat(SftpEntry),
    Link(String),
    DocumentWrite(crate::host::DocumentWrite),
    DocumentSaveUnavailable(String),
    Error(String),
    /// Reply to [`SftpOp::ReadFile`]: the bytes, plus the stat they were
    /// actually read under. The stat costs nothing — the size check before
    /// the read has it in hand either way — and it is the only description of
    /// the body that cannot disagree with it, which a separate `Stat` round
    /// trip either side of the read can.
    File {
        entry: SftpEntry,
        #[serde(with = "crate::host::b64")]
        bytes: Vec<u8>,
    },
    /// Reply to [`SftpOp::Git`]: process exit code and raw stdout/stderr.
    Git {
        status: i32,
        #[serde(with = "crate::host::b64")]
        stdout: Vec<u8>,
        #[serde(with = "crate::host::b64")]
        stderr: Vec<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SftpTransferKind {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SftpTransferSpec {
    pub pane_id: u64,
    pub kind: SftpTransferKind,
    pub local: PathBuf,
    pub remote: String,
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SftpJobState {
    Running,
    Done,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SftpJobProgress {
    pub job_id: u64,
    pub pane_id: u64,
    pub kind: SftpTransferKind,
    pub state: SftpJobState,
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub bytes_done: u64,
    #[serde(default)]
    pub bytes_total: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub local: String,
    #[serde(default)]
    pub remote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForwardStatus {
    Listening,
    Error(String),
}

/// Real lifecycle state of a managed port forward, separated from the legacy
/// two-variant [`ForwardStatus`] so older peers still decode frames cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForwardState {
    /// Listening and backed by a live SSH carrier.
    #[default]
    Active,
    /// Carrier dropped unexpectedly; waiting to recover on reconnect to the same host.
    WaitingToReconnect,
    /// Recovery after reconnect could not bind the original port because it is occupied;
    /// the user should choose a new port.
    PortConflict {
        requested_port: u16,
        #[serde(default)]
        reason: String,
    },
    /// Manually disabled: the rule is kept in the list, nothing is bound.
    Disabled,
    /// Permanently ended (manual close, deliberate disconnect, or unrecoverable bind failure).
    Ended {
        #[serde(default)]
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedForward {
    pub id: u64,
    pub pane_id: u64,
    pub kind: SshForwardKind,
    pub bind_host: String,
    pub bind_port: u16,
    #[serde(default)]
    pub target_host: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default)]
    pub description: Option<String>,
    pub status: ForwardStatus,
    /// Whether the forward is switched on. A field rather than a
    /// `ForwardStatus` variant for the reason `loop_exit_status` gives: an
    /// older peer fails the whole frame on a variant it has never heard of,
    /// but skips a field it does not know. A switched-off forward's status is
    /// an `Error` saying so, which is what such a peer then draws.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Structured lifecycle state. Additive field so older peers skip it while
    /// current peers distinguish active, waiting to reconnect, port conflict,
    /// disabled, and ended states without conflating them with bind errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ForwardState>,
    /// Whether this forward originated from a saved host profile rule (`true`)
    /// or was created temporarily (`false`).
    #[serde(default)]
    pub saved: bool,
}

impl ManagedForward {
    /// The real lifecycle state, falling back to `enabled` / `status` when
    /// decoded from an older daemon that did not send `state`.
    pub fn effective_state(&self) -> ForwardState {
        if let Some(state) = &self.state {
            return state.clone();
        }
        if !self.enabled {
            return ForwardState::Disabled;
        }
        match &self.status {
            ForwardStatus::Listening => ForwardState::Active,
            ForwardStatus::Error(reason) => ForwardState::Ended {
                reason: reason.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcEntry {
    pub pid: u32,
    pub name: String,
    pub depth: u8,
    #[serde(default)]
    pub foreground: bool,
    /// Resident memory in bytes, total CPU time (user + system) in ns, and an
    /// opaque start stamp that tells a reused pid from the process it replaced.
    /// `None` from a daemon that predates them or could not read them; not a
    /// `PROTOCOL_VERSION` bump, since either side skips what it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rss: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortEntry {
    pub port: u16,
    pub pid: u32,
    pub name: String,
    /// The address the socket is bound to, as `lsof` spells it — `*`,
    /// `0.0.0.0`, `127.0.0.1`, `[::1]`, or a specific interface.
    ///
    /// `serde(default)` because a daemon from before this field existed
    /// answers `QueryProcs` without it, and an empty address is read the same
    /// way that daemon's callers read every address: as localhost.
    #[serde(default)]
    pub addr: String,
}

impl PortEntry {
    /// Whether a bound address can be reached on this machine's loopback —
    /// true for the wildcards and the loopback addresses themselves, false for
    /// a socket pinned to one specific non-loopback interface.
    pub fn reaches_loopback(addr: &str) -> bool {
        matches!(
            addr,
            "" | "*" | "0.0.0.0" | "::" | "[::]" | "127.0.0.1" | "::1" | "[::1]" | "localhost"
        )
    }

    /// What to copy, and what to open in a browser: `host:port`.
    ///
    /// Loopback and wildcard binds are spelled `localhost`, which is what
    /// anyone typing the address by hand would write. A socket bound to one
    /// specific interface keeps that interface — the panel presents this as
    /// the address of the pane's server, and `localhost` would not be it.
    pub fn authority(&self) -> String {
        match Self::reaches_loopback(&self.addr) {
            true => format!("localhost:{}", self.port),
            false => format!("{}:{}", self.addr, self.port),
        }
    }
}

/// Whether the answer in `PaneProcs::ports` can be believed.
///
/// An empty port list used to mean two very different things at once: nothing
/// in this pane is listening, or the thing that looks for listeners never got
/// to say. On unix that look is an `lsof` subprocess, and every way it can go
/// wrong — absent from the daemon's `PATH`, killed, hung on a wedged mount,
/// pointed at sockets it has no permission to read — arrived as the same empty
/// vector as a genuinely quiet pane. Whoever reads the list gets to know which
/// one it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum PortProbe {
    /// The probe ran and the list is its whole answer.
    #[default]
    Ok,
    /// The probe ran, but at least one process in this pane belongs to another
    /// user — `sudo go run`, a root-owned server on a low port — and a probe
    /// running as this user cannot see that process's sockets. The list holds
    /// what could be seen, which may be nothing.
    Restricted,
    /// The probe could not be run at all. The string is for a log line or for
    /// `lyrel procs`, not for the panel: it names the tool and what went wrong.
    Unavailable(String),
}

impl PortProbe {
    pub fn is_ok(&self) -> bool {
        matches!(self, PortProbe::Ok)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostProcEntry {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub rss: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostProcs {
    pub procs: Vec<HostProcEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneProcs {
    pub procs: Vec<ProcEntry>,
    pub ports: Vec<PortEntry>,
    /// `serde(default)` because a daemon from before this field existed
    /// answers `QueryProcs` without it, and its silence is read the way that
    /// daemon's callers read every answer it gives: as a complete one.
    #[serde(default)]
    pub probe: PortProbe,
    /// What the pane can say about itself that the process list cannot — see
    /// [`PaneContext`]. `None` from a daemon built before the field existed,
    /// which reads as "this daemon cannot say", never as a set of falses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<PaneContext>,
}

/// Where a pane's session actually lives, and what its shell says about itself.
///
/// The process list beside it is always *this* machine's: it starts at the
/// pty's own child and walks down. For a pane that is only the near end of a
/// connection — an `ssh` the shell is running, a native-SSH pane whose pty is
/// on another host — that list describes the tunnel, not the work. This is the
/// part of the answer that can still speak for the far side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneContext {
    /// The host the pane is pointed at, when it is not this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteContext>,
    /// Whether this machine holds the pane's pty at all. `false` for a
    /// native-SSH pane, whose `procs` is empty because there is nothing here
    /// to walk — not because the walk failed.
    pub local_pty: bool,
    /// What the pane's shell integration last said, `None` until it emits its
    /// first OSC 133 mark.
    ///
    /// This is the mark's own reading, taken before the suppression that keeps
    /// a foreground program's prompt marks from engaging the local line editor.
    /// That suppression is right for the editor and wrong here: on a pane
    /// running `ssh` the marks are the *far* shell's, and they are the only
    /// thing on this side that knows whether the far shell is busy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_prompt: Option<bool>,
    /// Whether a prompt mark has arrived while the pane was pointed at
    /// `remote`. Only the far shell can be at a prompt while the near one is
    /// occupied by the connection, so this is the proof that the far side's
    /// shell integration is loaded and reporting. Without it, "not at a
    /// prompt" on a remote pane means nothing: the newest mark is then the
    /// near shell's own "I started `ssh`", and it will never be replaced.
    pub remote_prompt_seen: bool,
    /// Whether the pane's output has switched bracketed paste (mode 2004) on,
    /// from the same fold the replay restores modes from. `None` from a daemon
    /// built before the field existed — "cannot say", not "off".
    ///
    /// It is here so a client with no terminal of its own — `lyrel send
    /// --paste` — can frame a paste the way the GUI does, by asking the pane
    /// rather than assuming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bracketed_paste: Option<bool>,
}

fn default_term() -> String {
    "xterm-256color".to_string()
}

/// The confirmed identity of one process for a verified End Process action:
/// the pid plus the birth stamp the owning daemon reported when it planned
/// the scope. The pair is what the execute step re-checks — a bare pid can
/// have been reused by an unrelated process between the two round trips, and
/// signaling a reused number would end whatever innocuous process inherited
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcIdentity {
    pub pid: u32,
    /// The daemon-reported birth stamp (`ProcEntry::started`) at plan time.
    /// `None` is never actionable: without a birth stamp a pid names whatever
    /// process the kernel most recently assigned the number to.
    pub started: Option<u64>,
}

impl ProcIdentity {
    /// Only an identity carrying its birth stamp can be re-verified against
    /// the live process; a bare pid is refused before any signal.
    pub fn verifiable(&self) -> bool {
        self.started.is_some()
    }
}

/// One row of the scope an End Process action was confirmed against: what the
/// owning daemon's complete walk found under the target, with the identity
/// each row carried at plan time. Never built from the client's capped
/// snapshot — the panel shows at most `MAX_PROCS` rows, and a scope trimmed
/// to what fits on screen is exactly the silent truncation a confirmation
/// dialog must not be built from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndProcessTarget {
    pub pid: u32,
    pub name: String,
    /// The birth stamp at plan time; `None` where the daemon could not read
    /// one, in which case this row can be shown but never confirmed.
    pub started: Option<u64>,
}

/// The owning daemon's answer to an End Process scope request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndProcessPlan {
    /// Every process the confirmed action would cover, deepest first so a
    /// parent is never signaled before its children. The list always names
    /// the requested target process itself, even when `complete` is `false`:
    /// an incomplete scope cannot be confirmed as a whole, but the caller
    /// must still be able to fall back to ending the target alone.
    pub targets: Vec<EndProcessTarget>,
    /// `false` when the walk that produced `targets` hit its pathological-tree
    /// cap and the list is not known to be the whole subtree. A scope that is
    /// not known complete must not be confirmed or executed.
    pub complete: bool,
}

/// What became of one confirmed target when the owning daemon acted on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndProcessState {
    /// Terminated and observed gone.
    Ended,
    /// Already gone when the daemon went to check — nothing to signal. The
    /// outcome the user asked for is what they got; this is not an error.
    Exited,
    /// The live process's birth stamp no longer matches the confirmed one:
    /// the pid was reused or the confirmed snapshot was stale. Refused —
    /// never signaled.
    Stale,
    /// The process no longer belongs to the pane's tree. Refused — never
    /// signaled.
    NotOwned,
    /// The daemon could not read a trustworthy identity for the live process.
    /// Refused — fail closed rather than signal an unverifiable target.
    Unverifiable,
    /// Signaled, but still alive at the batch's deadline.
    Failed,
}

/// The per-target result of a verified End Process action: which of the
/// confirmed identities ended, and which were refused — with why — so a
/// partial termination is reported as itself, never flattened into success
/// or failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndProcessOutcome {
    pub pid: u32,
    pub name: String,
    pub state: EndProcessState,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeSshSpec {
    pub host: String,
    pub port: u16,
    pub user: String,

    pub auth_mode: SshAuthMode,
    #[serde(default)]
    pub identity_files: Vec<String>,
    #[serde(default)]
    pub agent_forward: bool,

    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_passphrases: Option<std::collections::HashMap<String, String>>,

    #[serde(default)]
    pub proxy: SshProxy,
    #[serde(default)]
    pub jump: Option<Box<NativeSshSpec>>,

    #[serde(default)]
    pub forwards: Vec<SshForwardRule>,

    #[serde(default)]
    pub keepalive_interval_s: Option<u32>,
    #[serde(default)]
    pub keepalive_count_max: Option<u32>,
    #[serde(default)]
    pub connect_timeout_s: Option<u32>,

    #[serde(default)]
    pub algorithms: SshAlgorithms,
    #[serde(default)]
    pub x11: bool,

    #[serde(default = "default_term")]
    pub term: String,
    #[serde(default = "default_true")]
    pub verify_host_keys: bool,
    #[serde(default)]
    pub skip_banner: bool,
    #[serde(default = "default_true")]
    pub shell_integration: bool,
    #[serde(default)]
    pub remote_clipboard_write: bool,
    #[serde(default)]
    pub login_script: Vec<String>,

    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
}

/// What a connection test found. The daemon reports the outcome, never the
/// wording: the sentence a user reads is localized, and the daemon has no
/// locale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshTestReport {
    /// Transport, host key and authentication all went through. The connection
    /// was dropped immediately afterwards.
    Authenticated { elapsed_ms: u32 },
    /// The server answered and the handshake got as far as needing something
    /// only a person can supply. Reaching this point already proves the address,
    /// the port, the proxy chain and the jump host.
    NeedsInput { need: SshTestNeed, elapsed_ms: u32 },
    /// Never got that far. The reason is the connect path's own message, which
    /// is what the pane would have printed.
    Failed { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshTestNeed {
    Password,
    KeyPassphrase,
    KeyboardInteractive,
    /// The server's host key is one nobody here has accepted yet.
    HostKeyDecision,
    /// The server presented a *different* key than the one on file. Kept apart
    /// from `HostKeyDecision` because "not accepted yet" and "not the key it
    /// gave last time" are not the same news.
    HostKeyChanged,
}

impl NativeSshSpec {
    /// Stable identity of the destination, proxy, and jump chain.
    pub fn connection_key(&self) -> String {
        use std::fmt::Write as _;

        let mut hop = self;
        let mut key = String::new();
        loop {
            write!(key, "{}@{}:{}", hop.user, hop.host, hop.port).unwrap();
            match &hop.proxy {
                SshProxy::None => {}
                SshProxy::Command(command) => write!(key, "|cmd:{command}").unwrap(),
                SshProxy::Socks { host, port } => write!(key, "|socks:{host}:{port}").unwrap(),
                SshProxy::Http { host, port } => write!(key, "|http:{host}:{port}").unwrap(),
            }
            let Some(jump) = &hop.jump else { return key };
            key.push_str("|jump:");
            hop = jump;
        }
    }

    pub fn without_secrets(&self) -> NativeSshSpec {
        NativeSshSpec {
            password: None,
            key_passphrases: None,
            jump: self.jump.as_ref().map(|j| Box::new(j.without_secrets())),
            ..self.clone()
        }
    }
}

impl std::fmt::Debug for NativeSshSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeSshSpec")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("auth_mode", &self.auth_mode)
            .field("identity_files", &self.identity_files)
            .field("agent_forward", &self.agent_forward)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field(
                "key_passphrases",
                &self.key_passphrases.as_ref().map(|m| m.len()),
            )
            .field("proxy", &self.proxy)
            .field("jump", &self.jump)
            .field("forwards", &self.forwards)
            .field("keepalive_interval_s", &self.keepalive_interval_s)
            .field("keepalive_count_max", &self.keepalive_count_max)
            .field("connect_timeout_s", &self.connect_timeout_s)
            .field("algorithms", &self.algorithms)
            .field("x11", &self.x11)
            .field("term", &self.term)
            .field("verify_host_keys", &self.verify_host_keys)
            .field("skip_banner", &self.skip_banner)
            .field("shell_integration", &self.shell_integration)
            .field("remote_clipboard_write", &self.remote_clipboard_write)
            .field("login_script", &self.login_script)
            .field("display_name", &self.display_name)
            .field("profile_id", &self.profile_id)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostEntry {
    pub host: String,
    #[serde(default)]
    pub marker: Option<String>,
    pub key_type: String,
    pub fingerprint_sha256: String,
    pub id: KnownHostId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostId {
    pub host: String,
    pub key_type: String,
    pub keyblob: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KiPrompt {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthPromptKind {
    Password {
        user: String,
        host: String,
    },
    KeyPassphrase {
        key_path: String,
        comment: String,
        /// The connection already had a passphrase for this key and the key
        /// would not decrypt with it, so the one the user is about to type
        /// replaces a stored secret rather than adding a first one. Only the
        /// daemon can know this — the client sees a passphrase prompt and
        /// cannot tell a first ask from a second — and without it a wrong
        /// "remember" bricks the key for every later connection.
        ///
        /// `#[serde(default)]`, and deliberately not a `PROTOCOL_VERSION`
        /// bump: an older peer on either side of this field simply never sets
        /// it, and serde ignores fields it does not know, so the flag is
        /// compatible in both directions across daemon↔GUI and GUI↔remote
        /// `lyrel-server`.
        #[serde(default)]
        rejected: bool,
    },
    KeyboardInteractive {
        name: String,
        instructions: String,
        prompts: Vec<KiPrompt>,
        /// The round that just failed was answered with the stored password
        /// rather than by the user, so this prompt exists to replace it. Same
        /// compatibility reasoning as `KeyPassphrase::rejected` above.
        #[serde(default)]
        stored_rejected: bool,
    },
    HostKeyUnknown {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint_sha256: String,
        /// The algorithm this host is already on file under, when the key is
        /// new only because its algorithm is.
        ///
        /// A field rather than a variant of its own on purpose. This enum is
        /// externally tagged and travels both to the GUI and to the remote
        /// `lyrel-server`, either of which may be an older build; an unknown
        /// variant fails the whole decode, while an unknown field is ignored
        /// and a missing one defaults. So an old peer shows the plain
        /// unknown-host confirmation, which is the right prompt either way.
        #[serde(default)]
        previously_known_as: Option<String>,
    },
    HostKeyChanged {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint_sha256: String,
        old_fingerprint_sha256: String,
    },
    Banner {
        text: String,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthResponse {
    Secret(String),
    Secrets(Vec<String>),
    HostKeyDecision { accept: bool, remember: bool },
    Cancelled,
}

impl std::fmt::Debug for AuthResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthResponse::Secret(_) => f.write_str("Secret(<redacted>)"),
            AuthResponse::Secrets(v) => write!(f, "Secrets(<{} redacted>)", v.len()),
            AuthResponse::HostKeyDecision { accept, remember } => f
                .debug_struct("HostKeyDecision")
                .field("accept", accept)
                .field("remember", remember)
                .finish(),
            AuthResponse::Cancelled => f.write_str("Cancelled"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshPhase {
    Connecting,
    Authenticating,
    Connected,
    Failed { reason: String },
}

/// A window fact, not a second graphics resource model. `top = None` follows
/// the live screen; a historical top is absolute and cannot drift on output.
/// Zero rows withdraws this connection's visible viewport (hidden pane).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsViewport {
    pub screen: u64,
    pub epoch: u64,
    pub top: Option<i64>,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMsg {
    /// Assert the client's dialect before a session is opened on this stream.
    Negotiate {
        protocol: u32,
    },
    /// Opt in to authoritative pane colour frames. Sent only after the peer's
    /// version advertised `FEATURE_PANE_COLORS`, before Spawn/Attach/Observe.
    SubscribePaneColors,
    /// Opt in to the retained glyph glossary projection — a decode and
    /// transport credential only. Sent only after the peer advertised
    /// `FEATURE_GLYPH_STATE`, before Spawn/Attach/Observe. It does not make
    /// this client the `q` answerer: `GlyphQuery` requires the render opt-in
    /// below. A peer that never sends this keeps its old stream: it is not
    /// sent a kind its decoder cannot read.
    SubscribeGlyphState,
    /// Assert that this client is a rendering controller for the complete
    /// monochrome v1.12 contract: it decodes the retained projection (which
    /// still requires `SubscribeGlyphState`), applies the accepted `r`/`c`
    /// bodies the daemon re-emits, and answers `q` from its real font stack.
    /// Sent only after the peer advertised `FEATURE_GLYPH_SUPPORT`, before
    /// Spawn/Attach/Observe. It is the pane's coverage credential: the
    /// daemon routes `GlyphQuery` only to a controller that sent it, and it
    /// binds at attach — an observer or a later replacement controller that
    /// never sent it does not turn the pane's `s` answer on. A peer that
    /// never sends this keeps its old stream, is never asked for coverage,
    /// and never sees `fmt=glyf` advertised for the pane it controls.
    SubscribeGlyphRender,
    /// Opt in to the daemon-owned OSC 7501 program-status projection. Sent
    /// only after the peer advertised `FEATURE_PROGRAM_STATUS`, before
    /// Spawn/Attach/Observe. The daemon then replays one ordered baseline and
    /// every later live delta to this consumer; a peer that never sends it is
    /// never sent a frame kind its decoder cannot read.
    SubscribeProgramStatus,
    /// Opt in to viewport-first attach checkpoints, sequenced live output
    /// (`DaemonMsg::OutputSeq`), and on-demand newest-first history paging
    /// (`HistoryPageRequest` / `DaemonMsg::HistoryPage`). Sent only after the
    /// peer advertised `FEATURE_VIEWPORT_ATTACH`, before Spawn/Attach/Observe.
    SubscribeViewportAttach,
    /// Opt in to multi-client read-only observation, live control-role updates
    /// (`DaemonMsg::ControlRole`), live demotion on explicit takeover, and
    /// sequence catch-up (`DaemonMsg::CatchUp`). Sent only after the peer
    /// advertised `FEATURE_MULTI_CLIENT`, before Spawn/Attach/Observe/ObserveSince.
    SubscribeMultiClient,
    /// Attach as a read-only observer, optionally presenting a batched attach
    /// ticket and requesting bounded sequence catch-up from `since_seq`.
    /// When `since_seq` is still inside the daemon's replay ring, the daemon
    /// replies with `DaemonMsg::CatchUp`; otherwise it falls back to a full
    /// `DaemonMsg::ViewportCheckpoint`. Requires `FEATURE_MULTI_CLIENT`.
    ObserveSince {
        pane_id: u64,
        size: WinSize,
        since_seq: Option<u64>,
        ticket: Option<String>,
    },
    /// Explicit user takeover verb: promote this read-only observer connection
    /// to the pane's sole controller, demoting any previous multi-client
    /// controller to a read-only observer. Requires `FEATURE_MULTI_CLIENT`.
    TakeControl {
        allow_remote_clipboard_write: bool,
    },
    /// Request one newest-first history page ending at `before_seq` (exclusive),
    /// bounded by `max_bytes`. Only valid after `SubscribeViewportAttach`.
    HistoryPageRequest {
        before_seq: u64,
        max_bytes: u32,
    },
    /// Finite authority-side allowance, with optional per-resource grants from
    /// a rendering consumer's shared source and decoded-memory budgets.
    GraphicsCapacity {
        encoded_bytes: u64,
        decoded_bytes: u64,
        offers: bool,
    },
    GraphicsGrant {
        token: u64,
        accepted: bool,
    },
    /// Ask the authority to reclaim an eligible historical/unreferenced
    /// resource for shared desktop pressure. Protected content is never removed
    /// solely because a consumer requested it.
    GraphicsPressure {
        key: u64,
    },
    GraphicsViewport(GraphicsViewport),
    /// The controller's answer to `DaemonMsg::GlyphQuery`: whether the pane's
    /// actual font fallback renders `cp`. The daemon combines it with the
    /// registry bit it captured at the request's stream position and writes
    /// the single `q` reply. Duplicate or stale tokens are ignored.
    GlyphQueryResult {
        token: u64,
        cp: u32,
        system: bool,
    },
    Spawn {
        cwd: Option<PathBuf>,
        size: WinSize,
        shell: Option<ShellSpec>,
        owner: Option<String>,
        workspace: Option<String>,
        restore: Option<RestoreFrom>,
        allow_remote_clipboard_write: bool,
        await_claim: bool,
    },
    Attach {
        pane_id: u64,
        size: WinSize,
        allow_remote_clipboard_write: bool,
    },
    Observe {
        pane_id: u64,
        size: WinSize,
    },
    /// A text observer that receives no image frames and whose initial replay ends
    /// with `DaemonMsg::ReplayEnd`. Requires `FEATURE_OBSERVER_REPLAY_END`.
    ObserveWithReplayEnd {
        pane_id: u64,
    },
    Input(Vec<u8>),
    /// Clear the controlling pane's presentation in the ordered output stream.
    ClearPresentation {
        history: bool,
    },
    SendInput {
        pane_id: u64,
        bytes: Vec<u8>,
    },
    /// An agent hook's report about the pane it runs in — the JSON body of
    /// the `lyrel://cli-agent` OSC 777 sequence — handed straight to the
    /// daemon rather than written to the pane's tty, where the agent's own
    /// output can cut into it. `pid` is the hook's process, which has to be
    /// running under the pane for the report to count. Answered with
    /// `InputAck` when applied and `Error` when not, so the hook knows to
    /// fall back to the tty.
    AgentEvent {
        pane_id: u64,
        pid: u32,
        event: String,
    },
    Resize(WinSize),
    Detach,
    Kill {
        pane_id: u64,
    },
    List,
    Shutdown,
    /// Become `exe` without stopping: the daemon rewrites itself in place and
    /// keeps every pty, shell and pane id it is holding. The connection dies in
    /// the process — the new image has never heard of it — so this is the last
    /// thing a client can say on it, and the reply is the socket closing.
    ///
    /// Unix only. Elsewhere the daemon answers with an error and the caller
    /// falls back to stopping and starting it.
    Handoff {
        exe: PathBuf,
    },
    EnsureLoopbackForward(LoopbackForwardRequest),
    SpawnNativeSsh {
        /// The directory *on the remote host* for the shell to start in —
        /// where a pane being dialled again (restore, Reconnect, a split, ⌘T)
        /// last reported it was. Never a path on this machine: it is not
        /// checked or canonicalized here, only handed to the far shell, and a
        /// fresh connection from a saved host sends `None`.
        ///
        /// Honoured only when the session gets a shell-integration bootstrap
        /// to carry it; a relative path is ignored, and one that no longer
        /// exists leaves the shell in the login directory.
        cwd: Option<PathBuf>,
        size: WinSize,
        spec: Box<NativeSshSpec>,
        restore: Option<RestoreFrom>,
        /// A lost reply may only be retried if the daemon has an accepted
        /// reopen for this predecessor.
        reopen_retry: bool,
    },
    AuthResponse {
        request_id: u64,
        response: AuthResponse,
    },
    ListKnownHosts,
    DeleteKnownHost(KnownHostId),
    /// Open this connection, report what happened, and drop it. Answered with
    /// exactly one [`DaemonMsg::SshTestResult`].
    TestSsh {
        spec: Box<NativeSshSpec>,
    },
    SftpList {
        pane_id: u64,
        path: String,
    },
    SftpOp {
        pane_id: u64,
        op: SftpOp,
    },
    SftpTransferStart(SftpTransferSpec),
    SftpTransferCancel {
        job_id: u64,
    },
    SftpTransferList {
        pane_id: u64,
    },
    AddForward {
        pane_id: u64,
        rule: SshForwardRule,
    },
    RemoveForward {
        pane_id: u64,
        forward_id: u64,
    },
    SetForwardEnabled {
        pane_id: u64,
        forward_id: u64,
        enabled: bool,
    },
    ListForwards {
        pane_id: u64,
    },
    QueryProcs {
        pane_id: u64,
    },
    OnWorkspace(Box<WorkspaceRequest>),
    Version,
}

/// Current pane progress, independent of retained terminal text. Never persisted
/// into a replacement shell; only a live-session handoff carries this state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PaneProgress {
    pub kind: ProgressKind,
    pub percent: Option<u8>,
}

impl PaneProgress {
    pub fn new(kind: ProgressKind, percent: Option<u8>) -> Self {
        assert!(percent.is_none_or(|value| value <= 100));
        Self { kind, percent }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgressKind {
    Running,
    Indeterminate,
    Paused,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramNote {
    pub id: uuid::Uuid,
    pub title: Option<String>,
    pub body: String,
}

/// One geometry-tagged byte slice inside a [`ViewportCheckpoint`] or [`HistoryPage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySegment {
    pub size: WinSize,
    pub bytes: Vec<u8>,
}

/// Initial interactive viewport checkpoint delivered to a consumer that opted
/// into `FEATURE_VIEWPORT_ATTACH`. Covers `[viewport_start_seq, checkpoint_seq)`
/// while older scrollback in `[oldest_seq, viewport_start_seq)` is filled
/// newest-first in the background via [`ClientMsg::HistoryPageRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportCheckpoint {
    pub checkpoint_seq: u64,
    pub viewport_start_seq: u64,
    pub oldest_seq: u64,
    pub size: WinSize,
    pub prelude: Option<Vec<u8>>,
    pub segments: Vec<HistorySegment>,
    pub has_history: bool,
}

impl ViewportCheckpoint {
    pub fn byte_len(&self) -> usize {
        self.prelude.as_ref().map_or(0, Vec::len)
            + self
                .segments
                .iter()
                .map(|seg| seg.bytes.len())
                .sum::<usize>()
    }

    fn encode_payload(&self) -> io::Result<Vec<u8>> {
        let cap = 37
            + self.prelude.as_ref().map_or(0, |p| 4 + p.len())
            + self
                .segments
                .iter()
                .map(|s| 12 + s.bytes.len())
                .sum::<usize>();
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(&self.checkpoint_seq.to_be_bytes());
        out.extend_from_slice(&self.viewport_start_seq.to_be_bytes());
        out.extend_from_slice(&self.oldest_seq.to_be_bytes());
        encode_win_size(&mut out, self.size);
        let flags = u8::from(self.has_history) | (u8::from(self.prelude.is_some()) << 1);
        out.push(flags);
        if let Some(prelude) = &self.prelude {
            encode_bytes(&mut out, prelude)?;
        }
        encode_segments(&mut out, &self.segments)?;
        Ok(out)
    }

    fn decode_payload(mut input: &[u8]) -> io::Result<Self> {
        let checkpoint_seq = take_u64(&mut input)?;
        let viewport_start_seq = take_u64(&mut input)?;
        let oldest_seq = take_u64(&mut input)?;
        let size = take_win_size(&mut input)?;
        let flags = take_u8(&mut input)?;
        if flags & !0b11 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown ViewportCheckpoint flags {flags:#x}"),
            ));
        }
        let has_history = (flags & 0b01) != 0;
        let prelude = if (flags & 0b10) != 0 {
            Some(take_bytes(&mut input)?)
        } else {
            None
        };
        let segments = take_segments(&mut input)?;
        if !input.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes in ViewportCheckpoint payload",
            ));
        }
        Ok(Self {
            checkpoint_seq,
            viewport_start_seq,
            oldest_seq,
            size,
            prelude,
            segments,
            has_history,
        })
    }
}

/// One newest-first scrollback history page covering `[start_seq, end_seq)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPage {
    pub start_seq: u64,
    pub end_seq: u64,
    pub oldest_seq: u64,
    pub segments: Vec<HistorySegment>,
    pub prelude: Option<Vec<u8>>,
    pub has_more: bool,
}

impl HistoryPage {
    pub fn byte_len(&self) -> usize {
        self.prelude.as_ref().map_or(0, Vec::len)
            + self
                .segments
                .iter()
                .map(|seg| seg.bytes.len())
                .sum::<usize>()
    }

    fn encode_payload(&self) -> io::Result<Vec<u8>> {
        let cap = 29
            + self.prelude.as_ref().map_or(0, |p| 4 + p.len())
            + self
                .segments
                .iter()
                .map(|s| 12 + s.bytes.len())
                .sum::<usize>();
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(&self.start_seq.to_be_bytes());
        out.extend_from_slice(&self.end_seq.to_be_bytes());
        out.extend_from_slice(&self.oldest_seq.to_be_bytes());
        let flags = u8::from(self.has_more) | (u8::from(self.prelude.is_some()) << 1);
        out.push(flags);
        if let Some(prelude) = &self.prelude {
            encode_bytes(&mut out, prelude)?;
        }
        encode_segments(&mut out, &self.segments)?;
        Ok(out)
    }

    fn decode_payload(mut input: &[u8]) -> io::Result<Self> {
        let start_seq = take_u64(&mut input)?;
        let end_seq = take_u64(&mut input)?;
        let oldest_seq = take_u64(&mut input)?;
        let flags = take_u8(&mut input)?;
        if flags & !0b11 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown HistoryPage flags {flags:#x}"),
            ));
        }
        let has_more = (flags & 0b01) != 0;
        let prelude = if (flags & 0b10) != 0 {
            Some(take_bytes(&mut input)?)
        } else {
            None
        };
        let segments = take_segments(&mut input)?;
        if !input.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes in HistoryPage payload",
            ));
        }
        Ok(Self {
            start_seq,
            end_seq,
            oldest_seq,
            segments,
            prelude,
            has_more,
        })
    }
}

/// Incremental sequence catch-up frame delivered to an `ObserveSince` consumer
/// when `since_seq` is still within the daemon's bounded replay ring. Covers
/// `[from_seq, to_seq)` in exact stream order without duplicating or skipping
/// bytes; live `OutputSeq` frames resume immediately at `seq > to_seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUpPayload {
    pub from_seq: u64,
    pub to_seq: u64,
    pub size: WinSize,
    pub segments: Vec<HistorySegment>,
}

impl CatchUpPayload {
    pub fn byte_len(&self) -> usize {
        self.segments.iter().map(|seg| seg.bytes.len()).sum()
    }

    fn encode_payload(&self) -> io::Result<Vec<u8>> {
        let cap = 28
            + self
                .segments
                .iter()
                .map(|s| 12 + s.bytes.len())
                .sum::<usize>();
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(&self.from_seq.to_be_bytes());
        out.extend_from_slice(&self.to_seq.to_be_bytes());
        encode_win_size(&mut out, self.size);
        encode_segments(&mut out, &self.segments)?;
        Ok(out)
    }

    fn decode_payload(mut input: &[u8]) -> io::Result<Self> {
        let from_seq = take_u64(&mut input)?;
        let to_seq = take_u64(&mut input)?;
        let size = take_win_size(&mut input)?;
        let segments = take_segments(&mut input)?;
        if !input.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes in CatchUpPayload",
            ));
        }
        Ok(Self {
            from_seq,
            to_seq,
            size,
            segments,
        })
    }
}

fn encode_win_size(out: &mut Vec<u8>, size: WinSize) {
    out.extend_from_slice(&size.cols.to_be_bytes());
    out.extend_from_slice(&size.rows.to_be_bytes());
    out.extend_from_slice(&size.cell_w.to_be_bytes());
    out.extend_from_slice(&size.cell_h.to_be_bytes());
}

fn encode_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "payload slice exceeds u32"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn encode_segments(out: &mut Vec<u8>, segments: &[HistorySegment]) -> io::Result<()> {
    let count = u32::try_from(segments.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "segment count exceeds u32"))?;
    out.extend_from_slice(&count.to_be_bytes());
    for seg in segments {
        encode_win_size(out, seg.size);
        encode_bytes(out, &seg.bytes)?;
    }
    Ok(())
}

fn take_u8(input: &mut &[u8]) -> io::Result<u8> {
    let (&first, rest) = input
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u8"))?;
    *input = rest;
    Ok(first)
}

fn take_u16(input: &mut &[u8]) -> io::Result<u16> {
    let (head, rest) = input
        .split_at_checked(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u16"))?;
    *input = rest;
    Ok(u16::from_be_bytes([head[0], head[1]]))
}

fn take_u32(input: &mut &[u8]) -> io::Result<u32> {
    let (head, rest) = input
        .split_at_checked(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u32"))?;
    *input = rest;
    Ok(u32::from_be_bytes([head[0], head[1], head[2], head[3]]))
}

fn take_u64(input: &mut &[u8]) -> io::Result<u64> {
    let (head, rest) = input
        .split_at_checked(8)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u64"))?;
    *input = rest;
    Ok(u64::from_be_bytes([
        head[0], head[1], head[2], head[3], head[4], head[5], head[6], head[7],
    ]))
}

fn take_win_size(input: &mut &[u8]) -> io::Result<WinSize> {
    Ok(WinSize {
        cols: take_u16(input)?,
        rows: take_u16(input)?,
        cell_w: take_u16(input)?,
        cell_h: take_u16(input)?,
    })
}

fn take_bytes(input: &mut &[u8]) -> io::Result<Vec<u8>> {
    let len = take_u32(input)? as usize;
    let (head, rest) = input
        .split_at_checked(len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated byte slice"))?;
    *input = rest;
    Ok(head.to_vec())
}

fn take_segments(input: &mut &[u8]) -> io::Result<Vec<HistorySegment>> {
    let count = take_u32(input)? as usize;
    // Each segment needs at least 12 bytes (8 WinSize + 4 len).
    if count > input.len() / 12 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "segment count exceeds payload length",
        ));
    }
    let mut segments = Vec::with_capacity(count);
    for _ in 0..count {
        let size = take_win_size(input)?;
        let bytes = take_bytes(input)?;
        segments.push(HistorySegment { size, bytes });
    }
    Ok(segments)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonMsg {
    Spawned {
        pane_id: u64,
    },
    Size(WinSize),
    Snapshot(Vec<u8>),
    /// Interactive viewport checkpoint for `FEATURE_VIEWPORT_ATTACH` consumers.
    ViewportCheckpoint(ViewportCheckpoint),
    /// One background history page requested via `ClientMsg::HistoryPageRequest`.
    HistoryPage(HistoryPage),
    /// Sequenced live output chunk covering `[seq - bytes.len(), seq)`.
    /// Sent to consumers that opted into `FEATURE_VIEWPORT_ATTACH`.
    OutputSeq {
        seq: u64,
        bytes: Vec<u8>,
    },
    /// Bounded sequence catch-up covering `[from_seq, to_seq)` when an
    /// `ObserveSince` reconnect lands within the daemon's replay ring.
    CatchUp(CatchUpPayload),
    /// Control-role notification sent to `SubscribeMultiClient` consumers on
    /// attach/observe, explicit takeover (`controlling: true`), or demotion
    /// when another client explicitly takes control (`controlling: false`).
    ControlRole {
        controlling: bool,
        epoch: u64,
    },
    /// Queued after initial text and session state, including prompt or exit state,
    /// before any live messages. Only sent to `ObserveWithReplayEnd` clients.
    ReplayEnd,
    Output(Vec<u8>),
    /// An authoritative pane-local graphics resource/placement update.
    /// [`crate::core::kitty_graphics::GraphicsUpdate`] carries compact metadata
    /// and unexpanded resource bytes outside terminal output and replay.
    Graphics(GraphicsPacket),
    /// Ordered pane colour projection: a full snapshot for a fresh consumer or
    /// the deltas produced since the last frame. Sent only to a consumer that
    /// opted in with [`ClientMsg::SubscribePaneColors`].
    Colors(Vec<u8>),
    /// A resource has not been accepted until every rendering consumer grants
    /// its actual source/decode/GPU reservation. No pixel payload is sent here.
    GraphicsOffer {
        token: u64,
        key: u64,
        width: u32,
        height: u32,
        encoded_bytes: u64,
        /// Zero-pixel offers reserve only this retained owner allocation.
        metadata_bytes: u64,
    },
    GraphicsCancel {
        token: u64,
    },
    /// Sent only to the requesting connection, after authoritative eviction
    /// effects. `false` also completes requests for protected or absent pixels.
    GraphicsPressureResult {
        key: u64,
        reclaimed: bool,
    },
    /// A completed OSC 5522 clipboard write. The daemon strips the control
    /// sequence from replay; the GUI decides whether it may touch the clipboard.
    ClipboardWrite(Vec<u8>),
    /// A frontend-bound `q`: only the pane's current controller receives it,
    /// and only when that controller declared the monochrome-render opt-in —
    /// the credential that says a real font stack stands behind its coverage
    /// answer. Only the daemon writes the reply. `token` correlates the
    /// answer with the request; `cp` is the queried codepoint.
    GlyphQuery {
        token: u64,
        cp: u32,
    },
    /// A full authoritative glossary snapshot (`GlyphFrame` encoding), sent
    /// after the replayed text to a consumer that opted in with
    /// [`ClientMsg::SubscribeGlyphState`]. The generation distinguishes stale
    /// snapshots; the daemon is the only owner of the registry.
    GlyphState(Vec<u8>),
    /// The daemon-owned OSC 7501 record projection. A fresh opted-in consumer
    /// receives exactly one `Baseline` after the replayed text, before live
    /// output; later frames are `Update` deltas in the same ordered stream.
    /// Sent only to consumers that opted in with
    /// [`ClientMsg::SubscribeProgramStatus`].
    ProgramStatus(crate::core::program_status::ProgramStatusFrame),
    /// A live OSC notice. The daemon never sends it during attach replay.
    ProgramNote(ProgramNote),
    Progress(Option<PaneProgress>),
    Cwd(PathBuf),
    Prompt {
        active: bool,
        at_prompt: bool,
        last_exit: Option<i32>,
    },
    Exited {
        code: Option<i32>,
    },
    PaneList(Vec<PaneInfo>),
    InputAck {
        pane_id: u64,
    },
    RemoteContext(Option<RemoteContext>),
    Agent(Option<crate::core::cli_agent::CLIAgent>),
    /// Boxed: an `AgentSessionState` dominates every other variant; the wire
    /// encoding is unchanged.
    AgentStatus(Option<Box<crate::core::cli_agent::AgentSessionState>>),
    LoopbackForward(LoopbackForward),
    AuthPrompt {
        request_id: u64,
        prompt: AuthPromptKind,
    },
    SshStatus {
        phase: SshPhase,
    },
    KnownHostsList(Vec<KnownHostEntry>),
    SshTestResult(SshTestReport),
    SftpEntries(Vec<SftpEntry>),
    SftpOpResult(SftpOpResult),
    SftpTransferStarted {
        job_id: u64,
    },
    SftpTransferProgress(Vec<SftpJobProgress>),
    ForwardList(Vec<ManagedForward>),
    Procs(PaneProcs),
    Version(DaemonVersion),
    Error(String),
}

mod kind {
    pub const SPAWN: u8 = 1;
    pub const ATTACH: u8 = 2;
    pub const INPUT: u8 = 3;
    pub const RESIZE: u8 = 4;
    pub const CLEAR_PRESENTATION: u8 = 63;
    pub const GRAPHICS_CAPACITY: u8 = 64;
    pub const GRAPHICS_GRANT: u8 = 65;
    pub const GRAPHICS_OFFER: u8 = 66;
    pub const GRAPHICS_CANCEL: u8 = 67;
    pub const GRAPHICS_PRESSURE: u8 = 68;
    pub const GRAPHICS_VIEWPORT: u8 = 69;
    pub const GRAPHICS_PRESSURE_RESULT: u8 = 70;
    /// Client -> daemon: the controller's font-coverage answer for one query.
    pub const GLYPH_QUERY_RESULT: u8 = 71;
    /// Client -> daemon: opt in to the retained glossary projection. The kind
    /// spaces are direction-scoped, so 72 is reserved for this client message
    /// and for the daemon's `GlyphQuery` above.
    pub const SUBSCRIBE_GLYPH_STATE: u8 = 72;
    /// Daemon -> render-opted controller: a frontend-bound `q` awaiting that
    /// controller's coverage answer.
    pub const GLYPH_QUERY: u8 = 72;
    /// Daemon -> opted-in consumer: a bounded full glossary snapshot after the
    /// replayed text. Never sent to a peer that did not opt in.
    pub const GLYPH_STATE: u8 = 73;
    /// Client -> daemon: the controller's full monochrome-render opt-in; the
    /// only credential that lets the pane answer `s` with `fmt=glyf`.
    pub const SUBSCRIBE_GLYPH_RENDER: u8 = 74;
    /// Client -> daemon: opt in to the daemon-owned program-status projection.
    /// The kind spaces are direction-scoped, so 75 is also the daemon frame.
    pub const SUBSCRIBE_PROGRAM_STATUS: u8 = 75;
    pub const OBSERVE_WITH_REPLAY_END: u8 = 77;
    pub const SUBSCRIBE_VIEWPORT_ATTACH: u8 = 78;
    pub const HISTORY_PAGE_REQUEST: u8 = 79;
    pub const SUBSCRIBE_MULTI_CLIENT: u8 = 81;
    pub const OBSERVE_SINCE: u8 = 82;
    pub const TAKE_CONTROL: u8 = 83;
    pub const DETACH: u8 = 5;
    pub const KILL: u8 = 6;
    pub const LIST: u8 = 7;
    pub const SHUTDOWN: u8 = 8;
    pub const SPAWN_SHELL: u8 = 9;
    pub const ENSURE_LOOPBACK_FORWARD: u8 = 10;
    pub const SPAWN_NATIVE_SSH: u8 = 14;
    pub const AUTH_RESPONSE: u8 = 15;
    pub const LIST_KNOWN_HOSTS: u8 = 16;
    pub const DELETE_KNOWN_HOST: u8 = 17;
    pub const TEST_SSH: u8 = 18;
    pub const SFTP_LIST: u8 = 30;
    pub const SFTP_OP: u8 = 31;
    pub const SFTP_TRANSFER_START: u8 = 32;
    pub const SFTP_TRANSFER_CANCEL: u8 = 33;
    pub const SFTP_TRANSFER_LIST: u8 = 34;
    pub const ADD_FORWARD: u8 = 20;
    pub const REMOVE_FORWARD: u8 = 21;
    pub const LIST_FORWARDS: u8 = 22;
    pub const SET_FORWARD_ENABLED: u8 = 23;
    pub const VERSION: u8 = 40;
    pub const QUERY_PROCS: u8 = 50;
    pub const ON_WORKSPACE: u8 = 52;
    pub const SPAWN_OWNED: u8 = 53;
    pub const OBSERVE: u8 = 54;
    pub const SEND_INPUT: u8 = 55;
    pub const HANDOFF: u8 = 56;
    pub const AGENT_EVENT: u8 = 58;
    /// Opt in to authoritative pane colour frames, after the peer advertises
    /// `FEATURE_PANE_COLORS`. A peer that predates the feature never sees it.
    pub const SUBSCRIBE_PANE_COLORS: u8 = 59;

    pub const SPAWNED: u8 = 1;
    pub const SNAPSHOT: u8 = 2;
    pub const OUTPUT: u8 = 3;
    pub const CWD: u8 = 4;
    pub const PROMPT: u8 = 5;
    pub const EXITED: u8 = 6;
    pub const PANE_LIST: u8 = 7;
    pub const ERROR: u8 = 8;
    pub const SIZE: u8 = 9;
    pub const REMOTE_CONTEXT: u8 = 10;
    pub const LOOPBACK_FORWARD: u8 = 11;
    pub const AUTH_PROMPT: u8 = 13;
    pub const SSH_STATUS: u8 = 14;
    pub const KNOWN_HOSTS_LIST: u8 = 15;
    pub const SSH_TEST_RESULT: u8 = 16;
    pub const SFTP_ENTRIES: u8 = 30;
    pub const SFTP_OP_RESULT: u8 = 31;
    pub const SFTP_TRANSFER_STARTED: u8 = 32;
    pub const SFTP_TRANSFER_PROGRESS: u8 = 33;
    pub const FORWARD_LIST: u8 = 20;
    pub const AGENT: u8 = 21;
    pub const AGENT_STATUS: u8 = 22;
    pub const VERSION_REPLY: u8 = 40;
    pub const PROCS: u8 = 50;
    pub const INPUT_ACK: u8 = 51;
    /// Authoritative graphics updates, encoded outside the JSON message arms.
    pub const GRAPHICS: u8 = 60;
    /// Ordered pane colour projection, encoded as a bounded `ColorFrame`.
    pub const COLORS: u8 = 61;
    pub const CLIPBOARD_WRITE: u8 = 62;
    pub const PROGRESS: u8 = 71;
    /// Daemon -> opted-in consumer: baseline or live program-status frame.
    pub const PROGRAM_STATUS: u8 = 75;
    pub const PROGRAM_NOTE: u8 = 76;
    pub const REPLAY_END: u8 = 77;
    pub const VIEWPORT_CHECKPOINT: u8 = 78;
    pub const HISTORY_PAGE: u8 = 79;
    pub const OUTPUT_SEQ: u8 = 80;
    pub const CATCH_UP: u8 = 81;
    pub const CONTROL_ROLE: u8 = 82;
}

pub fn write_frame<W: Write>(w: &mut W, kind: u8, payload: &[u8]) -> io::Result<()> {
    let len = payload.len();
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame payload exceeds MAX_FRAME",
        ));
    }
    // One write, not three. The pane socket is a loopback `TcpStream` with
    // `TCP_NODELAY` set, so three `write_all`s put the length, the kind and the
    // payload on the wire as three separate segments, and the reader on the far
    // side wakes from `read()` three times for one frame. Under a PTY flood the
    // daemon frames every ConPTY read, so that is two extra syscalls on each
    // side per frame, tens of thousands a second (issue #713).
    let mut header = [0u8; HEADER];
    header[..4].copy_from_slice(&(len as u32).to_le_bytes());
    header[4] = kind;
    let mut bufs = [io::IoSlice::new(&header), io::IoSlice::new(payload)];
    let mut rest: &mut [io::IoSlice<'_>] = &mut bufs;
    while !rest.is_empty() {
        match w.write_vectored(rest) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "the frame could not be written in full",
                ));
            }
            // A writer that does not implement `write_vectored` natively falls
            // back to writing the first non-empty slice, so this loop still
            // terminates — it just costs the two writes it used to cost.
            Ok(n) => io::IoSlice::advance_slices(&mut rest, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn read_frame<R: Read>(r: &mut R) -> io::Result<(u8, Vec<u8>)> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame payload exceeds MAX_FRAME",
        ));
    }
    let mut kind = [0u8; 1];
    r.read_exact(&mut kind)?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((kind[0], payload))
}

pub fn peek_frame_kind(buf: &[u8]) -> Option<u8> {
    (buf.len() >= 5).then(|| buf[4])
}

pub fn is_error_kind(kind: u8) -> bool {
    kind == kind::ERROR
}

pub fn is_graphics_admission_kind(kind: u8) -> bool {
    kind == kind::GRAPHICS_OFFER || kind == kind::GRAPHICS_CANCEL
}

pub fn take_frame(buf: &mut Vec<u8>) -> io::Result<Option<(u8, Vec<u8>)>> {
    if buf.len() < HEADER {
        return Ok(None);
    }
    let len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame payload exceeds MAX_FRAME",
        ));
    }
    if buf.len() < HEADER + len {
        return Ok(None);
    }
    let kind = buf[4];
    if kind == kind::GRAPHICS
        && len >= 64 << 10
        && buf.capacity() <= len.saturating_mul(2).saturating_add(256 << 10)
    {
        // Transfer only this offer's bounded allocation, never a preceding
        // snapshot's high-water capacity. The slow path copies an oversized
        // receive buffer into the already reserved resource-sized allocation.
        let mut payload = std::mem::take(buf);
        *buf = payload.split_off(HEADER + len);
        payload.drain(..HEADER);
        return Ok(Some((kind, payload)));
    }
    let payload = buf[HEADER..HEADER + len].to_vec();
    buf.drain(..HEADER + len);
    if buf.capacity() > buf.len().saturating_add(256 << 10) {
        buf.shrink_to_fit();
    }
    Ok(Some((kind, payload)))
}

fn to_json<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn from_json<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OwnedSpawn {
    #[serde(default)]
    cwd: Option<PathBuf>,
    size: WinSize,
    #[serde(default)]
    shell: Option<ShellSpec>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    restore: Option<RestoreFrom>,
    #[serde(default)]
    allow_remote_clipboard_write: bool,
    #[serde(default)]
    await_claim: bool,
}

/// "This pane replaces one that died with the daemon."
///
/// Carried on a spawn rather than an attach because there is nothing to attach
/// to: the process is gone. The daemon looks up what pane `pane_id` last had on
/// its screen and seeds the new pane's ring with it, so the window shows the
/// output it lost under a shell that is plainly new.
///
/// `banner` is the line drawn between the two, and it comes from the client
/// because the daemon has no locale — it serves a GUI that might be running in
/// any language, and a CLI whose output is always English. A client that has
/// nothing to say can leave it out; the reset sequence is emitted either way.
///
/// Old daemons decode this frame without the field and simply spawn a blank
/// pane, which is what they did before it existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreFrom {
    pub pane_id: u64,
    #[serde(default)]
    pub banner: Option<String>,
}

impl ClientMsg {
    pub fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        match self {
            ClientMsg::Negotiate { protocol } => write_frame(w, kind::VERSION, &to_json(protocol)?),
            ClientMsg::SubscribePaneColors => write_frame(w, kind::SUBSCRIBE_PANE_COLORS, &[]),
            ClientMsg::SubscribeGlyphState => write_frame(w, kind::SUBSCRIBE_GLYPH_STATE, &[]),
            ClientMsg::SubscribeGlyphRender => write_frame(w, kind::SUBSCRIBE_GLYPH_RENDER, &[]),
            ClientMsg::SubscribeProgramStatus => {
                write_frame(w, kind::SUBSCRIBE_PROGRAM_STATUS, &[])
            }
            ClientMsg::SubscribeViewportAttach => {
                write_frame(w, kind::SUBSCRIBE_VIEWPORT_ATTACH, &[])
            }
            ClientMsg::SubscribeMultiClient => write_frame(w, kind::SUBSCRIBE_MULTI_CLIENT, &[]),
            ClientMsg::ObserveSince {
                pane_id,
                size,
                since_seq,
                ticket,
            } => write_frame(
                w,
                kind::OBSERVE_SINCE,
                &to_json(&(pane_id, size, since_seq, ticket))?,
            ),
            ClientMsg::TakeControl {
                allow_remote_clipboard_write,
            } => write_frame(
                w,
                kind::TAKE_CONTROL,
                &[u8::from(*allow_remote_clipboard_write)],
            ),
            ClientMsg::HistoryPageRequest {
                before_seq,
                max_bytes,
            } => {
                let mut payload = [0u8; 12];
                payload[..8].copy_from_slice(&before_seq.to_be_bytes());
                payload[8..12].copy_from_slice(&max_bytes.to_be_bytes());
                write_frame(w, kind::HISTORY_PAGE_REQUEST, &payload)
            }
            ClientMsg::Spawn {
                cwd,
                size,
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            } => write_frame(w, kind::SPAWN, &to_json(&(cwd, size))?),
            ClientMsg::Spawn {
                cwd,
                size,
                shell: shell @ Some(_),
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            } => write_frame(w, kind::SPAWN_SHELL, &to_json(&(cwd, size, shell))?),
            ClientMsg::Spawn {
                cwd,
                size,
                shell,
                owner,
                workspace,
                restore,
                allow_remote_clipboard_write,
                await_claim,
            } => write_frame(
                w,
                kind::SPAWN_OWNED,
                &to_json(&OwnedSpawn {
                    cwd: cwd.clone(),
                    size: *size,
                    shell: shell.clone(),
                    owner: owner.clone(),
                    workspace: workspace.clone(),
                    restore: restore.clone(),
                    allow_remote_clipboard_write: *allow_remote_clipboard_write,
                    await_claim: *await_claim,
                })?,
            ),
            ClientMsg::Attach {
                pane_id,
                size,
                allow_remote_clipboard_write,
            } => write_frame(
                w,
                kind::ATTACH,
                &to_json(&(pane_id, size, allow_remote_clipboard_write))?,
            ),
            ClientMsg::Observe { pane_id, size } => {
                write_frame(w, kind::OBSERVE, &to_json(&(pane_id, size))?)
            }
            ClientMsg::ObserveWithReplayEnd { pane_id } => {
                write_frame(w, kind::OBSERVE_WITH_REPLAY_END, &to_json(pane_id)?)
            }
            ClientMsg::GraphicsCapacity {
                encoded_bytes,
                decoded_bytes,
                offers,
            } => write_frame(
                w,
                kind::GRAPHICS_CAPACITY,
                &to_json(&(encoded_bytes, decoded_bytes, offers))?,
            ),
            ClientMsg::GraphicsGrant { token, accepted } => {
                write_frame(w, kind::GRAPHICS_GRANT, &to_json(&(token, accepted))?)
            }
            ClientMsg::GraphicsPressure { key } => {
                write_frame(w, kind::GRAPHICS_PRESSURE, &to_json(key)?)
            }
            ClientMsg::GraphicsViewport(viewport) => {
                write_frame(w, kind::GRAPHICS_VIEWPORT, &to_json(viewport)?)
            }
            ClientMsg::GlyphQueryResult { token, cp, system } => {
                write_frame(w, kind::GLYPH_QUERY_RESULT, &to_json(&(token, cp, system))?)
            }
            ClientMsg::Input(bytes) => write_frame(w, kind::INPUT, bytes),
            ClientMsg::ClearPresentation { history } => {
                write_frame(w, kind::CLEAR_PRESENTATION, &to_json(history)?)
            }
            ClientMsg::SendInput { pane_id, bytes } => {
                write_frame(w, kind::SEND_INPUT, &to_json(&(pane_id, bytes))?)
            }
            ClientMsg::AgentEvent {
                pane_id,
                pid,
                event,
            } => write_frame(w, kind::AGENT_EVENT, &to_json(&(pane_id, pid, event))?),
            ClientMsg::Resize(size) => write_frame(w, kind::RESIZE, &to_json(size)?),
            ClientMsg::Detach => write_frame(w, kind::DETACH, &[]),
            ClientMsg::Kill { pane_id } => write_frame(w, kind::KILL, &to_json(pane_id)?),
            ClientMsg::List => write_frame(w, kind::LIST, &[]),
            ClientMsg::Shutdown => write_frame(w, kind::SHUTDOWN, &[]),
            ClientMsg::Handoff { exe } => write_frame(w, kind::HANDOFF, &to_json(exe)?),
            ClientMsg::EnsureLoopbackForward(req) => {
                write_frame(w, kind::ENSURE_LOOPBACK_FORWARD, &to_json(req)?)
            }
            ClientMsg::SpawnNativeSsh {
                cwd,
                size,
                spec,
                restore,
                reopen_retry,
            } => write_frame(
                w,
                kind::SPAWN_NATIVE_SSH,
                &to_json(&(cwd, size, spec, restore, reopen_retry))?,
            ),
            ClientMsg::AuthResponse {
                request_id,
                response,
            } => write_frame(w, kind::AUTH_RESPONSE, &to_json(&(request_id, response))?),
            ClientMsg::ListKnownHosts => write_frame(w, kind::LIST_KNOWN_HOSTS, &[]),
            ClientMsg::DeleteKnownHost(id) => {
                write_frame(w, kind::DELETE_KNOWN_HOST, &to_json(id)?)
            }
            ClientMsg::TestSsh { spec } => write_frame(w, kind::TEST_SSH, &to_json(spec)?),
            ClientMsg::SftpList { pane_id, path } => {
                write_frame(w, kind::SFTP_LIST, &to_json(&(pane_id, path))?)
            }
            ClientMsg::SftpOp { pane_id, op } => {
                write_frame(w, kind::SFTP_OP, &to_json(&(pane_id, op))?)
            }
            ClientMsg::SftpTransferStart(spec) => {
                write_frame(w, kind::SFTP_TRANSFER_START, &to_json(spec)?)
            }
            ClientMsg::SftpTransferCancel { job_id } => {
                write_frame(w, kind::SFTP_TRANSFER_CANCEL, &to_json(job_id)?)
            }
            ClientMsg::SftpTransferList { pane_id } => {
                write_frame(w, kind::SFTP_TRANSFER_LIST, &to_json(pane_id)?)
            }
            ClientMsg::AddForward { pane_id, rule } => {
                write_frame(w, kind::ADD_FORWARD, &to_json(&(pane_id, rule))?)
            }
            ClientMsg::RemoveForward {
                pane_id,
                forward_id,
            } => write_frame(w, kind::REMOVE_FORWARD, &to_json(&(pane_id, forward_id))?),
            ClientMsg::SetForwardEnabled {
                pane_id,
                forward_id,
                enabled,
            } => write_frame(
                w,
                kind::SET_FORWARD_ENABLED,
                &to_json(&(pane_id, forward_id, enabled))?,
            ),
            ClientMsg::QueryProcs { pane_id } => {
                write_frame(w, kind::QUERY_PROCS, &to_json(pane_id)?)
            }
            ClientMsg::ListForwards { pane_id } => {
                write_frame(w, kind::LIST_FORWARDS, &to_json(pane_id)?)
            }
            ClientMsg::OnWorkspace(req) => write_frame(w, kind::ON_WORKSPACE, &to_json(req)?),
            ClientMsg::Version => write_frame(w, kind::VERSION, &[]),
        }
    }

    pub fn from_frame(k: u8, payload: Vec<u8>) -> io::Result<Self> {
        Ok(match k {
            kind::VERSION if !payload.is_empty() => ClientMsg::Negotiate {
                protocol: from_json(&payload)?,
            },
            kind::SUBSCRIBE_PANE_COLORS => ClientMsg::SubscribePaneColors,
            kind::SUBSCRIBE_GLYPH_STATE => ClientMsg::SubscribeGlyphState,
            kind::SUBSCRIBE_GLYPH_RENDER => ClientMsg::SubscribeGlyphRender,
            kind::SUBSCRIBE_PROGRAM_STATUS => ClientMsg::SubscribeProgramStatus,
            kind::SUBSCRIBE_VIEWPORT_ATTACH => ClientMsg::SubscribeViewportAttach,
            kind::HISTORY_PAGE_REQUEST => {
                let mut input = payload.as_slice();
                let before_seq = take_u64(&mut input)?;
                let max_bytes = take_u32(&mut input)?;
                if !input.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "trailing bytes in HistoryPageRequest payload",
                    ));
                }
                ClientMsg::HistoryPageRequest {
                    before_seq,
                    max_bytes,
                }
            }
            kind::SPAWN => {
                let (cwd, size) = from_json(&payload)?;
                ClientMsg::Spawn {
                    cwd,
                    size,
                    shell: None,
                    owner: None,
                    workspace: None,
                    restore: None,
                    allow_remote_clipboard_write: false,
                    await_claim: false,
                }
            }
            kind::SPAWN_SHELL => {
                let (cwd, size, shell) = from_json(&payload)?;
                ClientMsg::Spawn {
                    cwd,
                    size,
                    shell,
                    owner: None,
                    workspace: None,
                    restore: None,
                    allow_remote_clipboard_write: false,
                    await_claim: false,
                }
            }
            kind::SPAWN_OWNED => {
                let OwnedSpawn {
                    cwd,
                    size,
                    shell,
                    owner,
                    workspace,
                    restore,
                    allow_remote_clipboard_write,
                    await_claim,
                } = from_json(&payload)?;
                ClientMsg::Spawn {
                    cwd,
                    size,
                    shell,
                    owner,
                    workspace,
                    restore,
                    allow_remote_clipboard_write,
                    await_claim,
                }
            }
            kind::ATTACH => {
                let (pane_id, size, allow_remote_clipboard_write) = from_json(&payload)?;
                ClientMsg::Attach {
                    pane_id,
                    size,
                    allow_remote_clipboard_write,
                }
            }
            kind::OBSERVE => {
                let (pane_id, size) = from_json(&payload)?;
                ClientMsg::Observe { pane_id, size }
            }
            kind::SUBSCRIBE_MULTI_CLIENT if payload.is_empty() => ClientMsg::SubscribeMultiClient,
            kind::OBSERVE_SINCE => {
                let (pane_id, size, since_seq, ticket) = from_json(&payload)?;
                ClientMsg::ObserveSince {
                    pane_id,
                    size,
                    since_seq,
                    ticket,
                }
            }
            kind::TAKE_CONTROL => {
                if payload.len() != 1 || payload[0] > 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid TakeControl payload",
                    ));
                }
                ClientMsg::TakeControl {
                    allow_remote_clipboard_write: payload[0] != 0,
                }
            }
            kind::OBSERVE_WITH_REPLAY_END => ClientMsg::ObserveWithReplayEnd {
                pane_id: from_json(&payload)?,
            },
            kind::GRAPHICS_CAPACITY => {
                let (encoded_bytes, decoded_bytes, offers) = from_json(&payload)?;
                ClientMsg::GraphicsCapacity {
                    encoded_bytes,
                    decoded_bytes,
                    offers,
                }
            }
            kind::GRAPHICS_GRANT => {
                let (token, accepted) = from_json(&payload)?;
                ClientMsg::GraphicsGrant { token, accepted }
            }
            kind::GRAPHICS_PRESSURE => ClientMsg::GraphicsPressure {
                key: from_json(&payload)?,
            },
            kind::GRAPHICS_VIEWPORT => ClientMsg::GraphicsViewport(from_json(&payload)?),
            kind::GLYPH_QUERY_RESULT => {
                let (token, cp, system) = from_json(&payload)?;
                ClientMsg::GlyphQueryResult { token, cp, system }
            }
            kind::INPUT => ClientMsg::Input(payload),
            kind::CLEAR_PRESENTATION => ClientMsg::ClearPresentation {
                history: from_json(&payload)?,
            },
            kind::SEND_INPUT => {
                let (pane_id, bytes) = from_json(&payload)?;
                ClientMsg::SendInput { pane_id, bytes }
            }
            kind::AGENT_EVENT => {
                let (pane_id, pid, event) = from_json(&payload)?;
                ClientMsg::AgentEvent {
                    pane_id,
                    pid,
                    event,
                }
            }
            kind::RESIZE => ClientMsg::Resize(from_json(&payload)?),
            kind::DETACH => ClientMsg::Detach,
            kind::KILL => ClientMsg::Kill {
                pane_id: from_json(&payload)?,
            },
            kind::LIST => ClientMsg::List,
            kind::SHUTDOWN => ClientMsg::Shutdown,
            kind::HANDOFF => ClientMsg::Handoff {
                exe: from_json(&payload)?,
            },
            kind::ENSURE_LOOPBACK_FORWARD => ClientMsg::EnsureLoopbackForward(from_json(&payload)?),
            kind::SPAWN_NATIVE_SSH => {
                let (cwd, size, spec, restore, reopen_retry) = from_json(&payload)?;
                ClientMsg::SpawnNativeSsh {
                    cwd,
                    size,
                    spec,
                    restore,
                    reopen_retry,
                }
            }
            kind::AUTH_RESPONSE => {
                let (request_id, response) = from_json(&payload)?;
                ClientMsg::AuthResponse {
                    request_id,
                    response,
                }
            }
            kind::LIST_KNOWN_HOSTS => ClientMsg::ListKnownHosts,
            kind::DELETE_KNOWN_HOST => ClientMsg::DeleteKnownHost(from_json(&payload)?),
            kind::TEST_SSH => ClientMsg::TestSsh {
                spec: from_json(&payload)?,
            },
            kind::SFTP_LIST => {
                let (pane_id, path) = from_json(&payload)?;
                ClientMsg::SftpList { pane_id, path }
            }
            kind::SFTP_OP => {
                let (pane_id, op) = from_json(&payload)?;
                ClientMsg::SftpOp { pane_id, op }
            }
            kind::SFTP_TRANSFER_START => ClientMsg::SftpTransferStart(from_json(&payload)?),
            kind::SFTP_TRANSFER_CANCEL => ClientMsg::SftpTransferCancel {
                job_id: from_json(&payload)?,
            },
            kind::SFTP_TRANSFER_LIST => ClientMsg::SftpTransferList {
                pane_id: from_json(&payload)?,
            },
            kind::QUERY_PROCS => ClientMsg::QueryProcs {
                pane_id: from_json(&payload)?,
            },
            kind::ADD_FORWARD => {
                let (pane_id, rule) = from_json(&payload)?;
                ClientMsg::AddForward { pane_id, rule }
            }
            kind::REMOVE_FORWARD => {
                let (pane_id, forward_id) = from_json(&payload)?;
                ClientMsg::RemoveForward {
                    pane_id,
                    forward_id,
                }
            }
            kind::SET_FORWARD_ENABLED => {
                let (pane_id, forward_id, enabled) = from_json(&payload)?;
                ClientMsg::SetForwardEnabled {
                    pane_id,
                    forward_id,
                    enabled,
                }
            }
            kind::LIST_FORWARDS => ClientMsg::ListForwards {
                pane_id: from_json(&payload)?,
            },
            kind::ON_WORKSPACE => ClientMsg::OnWorkspace(from_json(&payload)?),
            kind::VERSION => ClientMsg::Version,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown ClientMsg kind {other}"),
                ));
            }
        })
    }

    pub fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        let (k, payload) = read_frame(r)?;
        Self::from_frame(k, payload)
    }
}

impl DaemonMsg {
    pub fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        match self {
            DaemonMsg::Spawned { pane_id } => write_frame(w, kind::SPAWNED, &to_json(pane_id)?),
            DaemonMsg::Size(size) => write_frame(w, kind::SIZE, &to_json(size)?),
            DaemonMsg::Snapshot(bytes) => write_frame(w, kind::SNAPSHOT, bytes),
            DaemonMsg::ViewportCheckpoint(cp) => {
                write_frame(w, kind::VIEWPORT_CHECKPOINT, &cp.encode_payload()?)
            }
            DaemonMsg::HistoryPage(page) => {
                write_frame(w, kind::HISTORY_PAGE, &page.encode_payload()?)
            }
            DaemonMsg::OutputSeq { seq, bytes } => {
                let mut payload = Vec::with_capacity(8 + bytes.len());
                payload.extend_from_slice(&seq.to_be_bytes());
                payload.extend_from_slice(bytes);
                write_frame(w, kind::OUTPUT_SEQ, &payload)
            }
            DaemonMsg::CatchUp(cu) => write_frame(w, kind::CATCH_UP, &cu.encode_payload()?),
            DaemonMsg::ControlRole { controlling, epoch } => {
                let mut payload = [0u8; 9];
                payload[0] = u8::from(*controlling);
                payload[1..9].copy_from_slice(&epoch.to_be_bytes());
                write_frame(w, kind::CONTROL_ROLE, &payload)
            }
            DaemonMsg::ReplayEnd => write_frame(w, kind::REPLAY_END, &[]),
            DaemonMsg::Output(bytes) => write_frame(w, kind::OUTPUT, bytes),
            DaemonMsg::ProgramNote(note) => write_frame(w, kind::PROGRAM_NOTE, &to_json(note)?),
            DaemonMsg::Graphics(frame) => write_frame(w, kind::GRAPHICS, frame),
            DaemonMsg::Colors(frame) => write_frame(w, kind::COLORS, frame),
            DaemonMsg::GraphicsOffer {
                token,
                key,
                width,
                height,
                encoded_bytes,
                metadata_bytes,
            } => write_frame(
                w,
                kind::GRAPHICS_OFFER,
                &to_json(&(token, key, width, height, encoded_bytes, metadata_bytes))?,
            ),
            DaemonMsg::GraphicsCancel { token } => {
                write_frame(w, kind::GRAPHICS_CANCEL, &to_json(token)?)
            }
            DaemonMsg::GraphicsPressureResult { key, reclaimed } => write_frame(
                w,
                kind::GRAPHICS_PRESSURE_RESULT,
                &to_json(&(key, reclaimed))?,
            ),
            DaemonMsg::ClipboardWrite(frame) => write_frame(w, kind::CLIPBOARD_WRITE, frame),
            DaemonMsg::GlyphQuery { token, cp } => {
                write_frame(w, kind::GLYPH_QUERY, &to_json(&(token, cp))?)
            }
            DaemonMsg::GlyphState(frame) => write_frame(w, kind::GLYPH_STATE, frame),
            DaemonMsg::ProgramStatus(frame) => {
                write_frame(w, kind::PROGRAM_STATUS, &to_json(frame)?)
            }
            DaemonMsg::Progress(state) => write_frame(w, kind::PROGRESS, &to_json(state)?),
            DaemonMsg::Cwd(path) => write_frame(w, kind::CWD, &to_json(path)?),
            DaemonMsg::Prompt {
                active,
                at_prompt,
                last_exit,
            } => write_frame(w, kind::PROMPT, &to_json(&(active, at_prompt, last_exit))?),
            DaemonMsg::Exited { code } => write_frame(w, kind::EXITED, &to_json(code)?),
            DaemonMsg::PaneList(list) => write_frame(w, kind::PANE_LIST, &to_json(list)?),
            DaemonMsg::InputAck { pane_id } => write_frame(w, kind::INPUT_ACK, &to_json(pane_id)?),
            DaemonMsg::RemoteContext(remote) => {
                write_frame(w, kind::REMOTE_CONTEXT, &to_json(remote)?)
            }
            DaemonMsg::Agent(agent) => write_frame(w, kind::AGENT, &to_json(agent)?),
            DaemonMsg::AgentStatus(state) => write_frame(w, kind::AGENT_STATUS, &to_json(state)?),
            DaemonMsg::LoopbackForward(forward) => {
                write_frame(w, kind::LOOPBACK_FORWARD, &to_json(forward)?)
            }
            DaemonMsg::AuthPrompt { request_id, prompt } => {
                write_frame(w, kind::AUTH_PROMPT, &to_json(&(request_id, prompt))?)
            }
            DaemonMsg::SshStatus { phase } => write_frame(w, kind::SSH_STATUS, &to_json(phase)?),
            DaemonMsg::KnownHostsList(list) => {
                write_frame(w, kind::KNOWN_HOSTS_LIST, &to_json(list)?)
            }
            DaemonMsg::SshTestResult(report) => {
                write_frame(w, kind::SSH_TEST_RESULT, &to_json(report)?)
            }
            DaemonMsg::SftpEntries(entries) => {
                write_frame(w, kind::SFTP_ENTRIES, &to_json(entries)?)
            }
            DaemonMsg::SftpOpResult(result) => {
                write_frame(w, kind::SFTP_OP_RESULT, &to_json(result)?)
            }
            DaemonMsg::SftpTransferStarted { job_id } => {
                write_frame(w, kind::SFTP_TRANSFER_STARTED, &to_json(job_id)?)
            }
            DaemonMsg::SftpTransferProgress(jobs) => {
                write_frame(w, kind::SFTP_TRANSFER_PROGRESS, &to_json(jobs)?)
            }
            DaemonMsg::ForwardList(list) => write_frame(w, kind::FORWARD_LIST, &to_json(list)?),
            DaemonMsg::Procs(procs) => write_frame(w, kind::PROCS, &to_json(procs)?),
            DaemonMsg::Version(version) => write_frame(w, kind::VERSION_REPLY, &to_json(version)?),
            DaemonMsg::Error(msg) => write_frame(w, kind::ERROR, &to_json(msg)?),
        }
    }

    pub fn from_frame(k: u8, payload: Vec<u8>) -> io::Result<Self> {
        Ok(match k {
            kind::SPAWNED => DaemonMsg::Spawned {
                pane_id: from_json(&payload)?,
            },
            kind::SIZE => DaemonMsg::Size(from_json(&payload)?),
            kind::SNAPSHOT => DaemonMsg::Snapshot(payload),
            kind::VIEWPORT_CHECKPOINT => {
                DaemonMsg::ViewportCheckpoint(ViewportCheckpoint::decode_payload(&payload)?)
            }
            kind::HISTORY_PAGE => DaemonMsg::HistoryPage(HistoryPage::decode_payload(&payload)?),
            kind::OUTPUT_SEQ => {
                let mut input = payload.as_slice();
                let seq = take_u64(&mut input)?;
                DaemonMsg::OutputSeq {
                    seq,
                    bytes: input.to_vec(),
                }
            }
            kind::CATCH_UP => DaemonMsg::CatchUp(CatchUpPayload::decode_payload(&payload)?),
            kind::CONTROL_ROLE => {
                if payload.len() != 9 || payload[0] > 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid ControlRole payload",
                    ));
                }
                let mut input = &payload[1..];
                let epoch = take_u64(&mut input)?;
                DaemonMsg::ControlRole {
                    controlling: payload[0] != 0,
                    epoch,
                }
            }
            kind::REPLAY_END if payload.is_empty() => DaemonMsg::ReplayEnd,
            kind::OUTPUT => DaemonMsg::Output(payload),
            kind::PROGRAM_NOTE => DaemonMsg::ProgramNote(from_json(&payload)?),
            kind::GRAPHICS => DaemonMsg::Graphics(payload.into()),
            kind::COLORS => DaemonMsg::Colors(payload),
            kind::GRAPHICS_OFFER => {
                let (token, key, width, height, encoded_bytes, metadata_bytes) =
                    from_json(&payload)?;
                DaemonMsg::GraphicsOffer {
                    token,
                    key,
                    width,
                    height,
                    encoded_bytes,
                    metadata_bytes,
                }
            }
            kind::GRAPHICS_CANCEL => DaemonMsg::GraphicsCancel {
                token: from_json(&payload)?,
            },
            kind::GRAPHICS_PRESSURE_RESULT => {
                let (key, reclaimed) = from_json(&payload)?;
                DaemonMsg::GraphicsPressureResult { key, reclaimed }
            }
            kind::CLIPBOARD_WRITE => DaemonMsg::ClipboardWrite(payload),
            kind::GLYPH_QUERY => {
                let (token, cp) = from_json(&payload)?;
                DaemonMsg::GlyphQuery { token, cp }
            }
            kind::GLYPH_STATE => DaemonMsg::GlyphState(payload),
            kind::PROGRAM_STATUS => DaemonMsg::ProgramStatus(from_json(&payload)?),
            kind::PROGRESS => DaemonMsg::Progress(from_json(&payload)?),
            kind::CWD => DaemonMsg::Cwd(from_json(&payload)?),
            kind::PROMPT => {
                let (active, at_prompt, last_exit) = from_json(&payload)?;
                DaemonMsg::Prompt {
                    active,
                    at_prompt,
                    last_exit,
                }
            }
            kind::EXITED => DaemonMsg::Exited {
                code: from_json(&payload)?,
            },
            kind::PANE_LIST => DaemonMsg::PaneList(from_json(&payload)?),
            kind::INPUT_ACK => DaemonMsg::InputAck {
                pane_id: from_json(&payload)?,
            },
            kind::REMOTE_CONTEXT => DaemonMsg::RemoteContext(from_json(&payload)?),
            kind::AGENT => {
                let mut decoder = serde_json::Deserializer::from_slice(&payload);
                let agent = crate::core::cli_agent::deserialize_optional_agent(&mut decoder)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                decoder
                    .end()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                DaemonMsg::Agent(agent)
            }
            kind::AGENT_STATUS => DaemonMsg::AgentStatus(from_json(&payload)?),
            kind::LOOPBACK_FORWARD => DaemonMsg::LoopbackForward(from_json(&payload)?),
            kind::AUTH_PROMPT => {
                let (request_id, prompt) = from_json(&payload)?;
                DaemonMsg::AuthPrompt { request_id, prompt }
            }
            kind::SSH_STATUS => DaemonMsg::SshStatus {
                phase: from_json(&payload)?,
            },
            kind::KNOWN_HOSTS_LIST => DaemonMsg::KnownHostsList(from_json(&payload)?),
            kind::SSH_TEST_RESULT => DaemonMsg::SshTestResult(from_json(&payload)?),
            kind::SFTP_ENTRIES => DaemonMsg::SftpEntries(from_json(&payload)?),
            kind::SFTP_OP_RESULT => DaemonMsg::SftpOpResult(from_json(&payload)?),
            kind::SFTP_TRANSFER_STARTED => DaemonMsg::SftpTransferStarted {
                job_id: from_json(&payload)?,
            },
            kind::SFTP_TRANSFER_PROGRESS => DaemonMsg::SftpTransferProgress(from_json(&payload)?),
            kind::FORWARD_LIST => DaemonMsg::ForwardList(from_json(&payload)?),
            kind::PROCS => DaemonMsg::Procs(from_json(&payload)?),
            kind::VERSION_REPLY => DaemonMsg::Version(from_json(&payload)?),
            kind::ERROR => DaemonMsg::Error(from_json(&payload)?),
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown DaemonMsg kind {other}"),
                ));
            }
        })
    }

    pub fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        let (k, payload) = read_frame(r)?;
        Self::from_frame(k, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: WinSize = WinSize {
        cols: 80,
        rows: 24,
        cell_w: 8,
        cell_h: 17,
    };

    #[test]
    fn progress_wire_round_trips_clear_and_all_optional_percent_states() {
        for kind in [
            ProgressKind::Running,
            ProgressKind::Indeterminate,
            ProgressKind::Paused,
            ProgressKind::Error,
        ] {
            for percent in [None, Some(0), Some(42), Some(100)] {
                let message = DaemonMsg::Progress(Some(PaneProgress::new(kind, percent)));
                let mut wire = Vec::new();
                message.encode(&mut wire).unwrap();
                assert_eq!(DaemonMsg::read(&mut wire.as_slice()).unwrap(), message);
            }
        }
        let mut wire = Vec::new();
        DaemonMsg::Progress(None).encode(&mut wire).unwrap();
        assert_eq!(
            DaemonMsg::read(&mut wire.as_slice()).unwrap(),
            DaemonMsg::Progress(None)
        );
    }

    #[test]
    fn end_process_payloads_round_trip_and_a_plan_row_may_carry_no_identity() {
        // The confirmed identities travel as part of the control request's
        // JSON body; the payload shapes must survive the wire exactly.
        let plan = EndProcessPlan {
            targets: vec![
                EndProcessTarget {
                    pid: 4242,
                    name: "cc".into(),
                    started: Some(1_700_000_000_000_000),
                },
                EndProcessTarget {
                    pid: 4243,
                    name: "make".into(),
                    started: Some(1_700_000_000_000_001),
                },
            ],
            complete: true,
        };
        let json = serde_json::to_vec(&plan).unwrap();
        assert_eq!(
            serde_json::from_slice::<EndProcessPlan>(&json).unwrap(),
            plan
        );

        // A row the daemon could not stamp still serializes — it is shown,
        // but the `started: None` is what keeps it out of any confirmation.
        let unstamped: EndProcessPlan = serde_json::from_str(
            r#"{"targets":[{"pid":9,"name":"sudo","started":null}],"complete":true}"#,
        )
        .unwrap();
        assert_eq!(unstamped.targets[0].started, None);

        let report = vec![
            EndProcessOutcome {
                pid: 4242,
                name: "cc".into(),
                state: EndProcessState::Ended,
            },
            EndProcessOutcome {
                pid: 4243,
                name: "make".into(),
                state: EndProcessState::Stale,
            },
        ];
        let json = serde_json::to_vec(&report).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<EndProcessOutcome>>(&json).unwrap(),
            report
        );
    }

    #[test]
    fn progress_requires_actual_endpoint_v18_before_any_session_request() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let peer = std::thread::spawn(move || {
            server
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            assert!(matches!(
                ClientMsg::read(&mut server).unwrap(),
                ClientMsg::Negotiate {
                    protocol: PROTOCOL_VERSION
                }
            ));
            let mut old = DaemonVersion::current();
            old.protocol = 17;
            DaemonMsg::Version(old).encode(&mut server).unwrap();
            let mut byte = [0];
            assert_eq!(
                server.read(&mut byte).unwrap(),
                0,
                "refusal must not send Spawn, Attach, Handoff or restart"
            );
        });
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let error = negotiate_pane(&mut client).unwrap_err().to_string();
        assert!(
            error.contains("v17") && error.contains("update lyrel"),
            "{error}"
        );
        drop(client);
        peer.join().unwrap();
    }

    #[test]
    fn graphics_packet_shares_one_charge_until_last_owner_drops() {
        let before = graphics_queue_usage();
        let first = GraphicsPacket::try_encode(128, || vec![7; 128]).unwrap();
        assert_eq!(graphics_queue_usage(), before + 128);
        let second = first.clone();
        drop(first);
        assert_eq!(graphics_queue_usage(), before + 128);
        drop(second);
        assert_eq!(graphics_queue_usage(), before);
    }

    #[test]
    fn full_session_round_trips_over_a_real_duplex_stream() {
        use std::io::Write;
        use std::net::{TcpListener, TcpStream};
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let client_msgs = vec![
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/work")),
                size: SIZE,
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            },
            ClientMsg::Resize(SIZE),
            ClientMsg::Input(vec![b'l', b's', b'\r']),
            ClientMsg::Detach,
        ];
        let daemon_msgs = vec![
            DaemonMsg::Spawned { pane_id: 9 },
            DaemonMsg::Snapshot(vec![0x1b, b'[', b'2', b'J']),
            DaemonMsg::Output(b"hello\r\n".to_vec()),
            DaemonMsg::ClipboardWrite(vec![1, 2, 3, 4]),
            DaemonMsg::Prompt {
                active: true,
                at_prompt: true,
                last_exit: Some(0),
            },
            DaemonMsg::Exited { code: Some(0) },
        ];

        let expect_from_client = client_msgs.clone();
        let reply_with = daemon_msgs.clone();
        let daemon = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let got: Vec<ClientMsg> = (0..expect_from_client.len())
                .map(|_| ClientMsg::read(&mut sock).unwrap())
                .collect();
            for m in &reply_with {
                m.encode(&mut sock).unwrap();
            }
            sock.flush().unwrap();
            got
        });

        let mut sock = TcpStream::connect(addr).unwrap();
        for m in &client_msgs {
            m.encode(&mut sock).unwrap();
        }
        sock.flush().unwrap();
        let got_from_daemon: Vec<DaemonMsg> = (0..daemon_msgs.len())
            .map(|_| DaemonMsg::read(&mut sock).unwrap())
            .collect();

        let got_from_client = daemon.join().unwrap();
        assert_eq!(got_from_client, client_msgs, "daemon decoded client stream");
        assert_eq!(got_from_daemon, daemon_msgs, "client decoded daemon stream");
    }

    #[test]
    fn client_roundtrip() {
        let msgs = vec![
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/tmp/x")),
                size: SIZE,
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            },
            ClientMsg::Spawn {
                cwd: None,
                size: SIZE,
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            },
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/tmp/x")),
                size: SIZE,
                shell: Some(ShellSpec {
                    program: "wsl.exe".into(),
                    args: vec!["--distribution".into(), "Ubuntu".into()],
                    args_are_lyrel_defaults: true,
                }),
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            },
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/tmp/x")),
                size: SIZE,
                shell: None,
                owner: Some("bda10e44-02de-44a0-8412-ec1cda2b5f5b".into()),
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            },
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/tmp/x")),
                size: SIZE,
                shell: None,
                owner: None,
                workspace: Some("ws-main".into()),
                restore: None,
                allow_remote_clipboard_write: true,
                await_claim: false,
            },
            ClientMsg::Observe {
                pane_id: 42,
                size: SIZE,
            },
            ClientMsg::Attach {
                pane_id: 42,
                size: SIZE,
                allow_remote_clipboard_write: true,
            },
            ClientMsg::Input(vec![0x1b, b'[', b'A', 0, 255]),
            ClientMsg::SendInput {
                pane_id: 42,
                bytes: vec![b'l', b's', b'\r', 0, 255],
            },
            ClientMsg::SendInput {
                pane_id: 7,
                bytes: Vec::new(),
            },
            ClientMsg::AgentEvent {
                pane_id: 7,
                pid: 4242,
                event: r#"{"v":1,"agent":"omp","event":"stop"}"#.into(),
            },
            ClientMsg::Resize(SIZE),
            ClientMsg::Detach,
            ClientMsg::Kill { pane_id: 7 },
            ClientMsg::List,
            ClientMsg::Shutdown,
            ClientMsg::EnsureLoopbackForward(LoopbackForwardRequest {
                pane_id: 7,
                remote_host: "127.0.0.1".into(),
                remote_port: 3000,
            }),
            ClientMsg::ListKnownHosts,
            ClientMsg::DeleteKnownHost(KnownHostId {
                host: "example.com".into(),
                key_type: "ssh-ed25519".into(),
                keyblob: "AAAAC3Nz".into(),
            }),
            ClientMsg::SftpList {
                pane_id: 4,
                path: "/home/deploy/项目".into(),
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Mkdir {
                    path: "/tmp/new dir".into(),
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Rename {
                    from: "/a".into(),
                    to: "/b".into(),
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Chmod {
                    path: "/x".into(),
                    mode: 0o755,
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Readlink {
                    path: "/link".into(),
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Realpath { path: ".".into() },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::ReadFile {
                    path: "/etc/nginx/nginx.conf".into(),
                    max_bytes: 4 * 1024 * 1024,
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::WriteFile {
                    path: "/home/deploy/笔记.md".into(),
                    bytes: vec![0x00, 0xff, b'h', b'i'],
                },
            },
            ClientMsg::SftpOp {
                pane_id: 4,
                op: SftpOp::Git {
                    cwd: "/home/xyz/pycode/intenter-api".into(),
                    args: vec!["status".into(), "--porcelain=v2".into()],
                },
            },
            ClientMsg::SftpTransferStart(SftpTransferSpec {
                pane_id: 4,
                kind: SftpTransferKind::Upload,
                local: PathBuf::from("/local/f"),
                remote: "/remote/f".into(),
                recursive: true,
            }),
            ClientMsg::SftpTransferCancel { job_id: 9 },
            ClientMsg::SftpTransferList { pane_id: 4 },
            ClientMsg::AddForward {
                pane_id: 7,
                rule: SshForwardRule {
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 8080,
                    target_host: "10.0.0.5".into(),
                    target_port: 80,
                    description: Some("web".into()),
                    enabled: true,
                    saved: false,
                },
            },
            ClientMsg::AddForward {
                pane_id: 7,
                rule: SshForwardRule {
                    kind: SshForwardKind::Dynamic,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 1080,
                    target_host: String::new(),
                    target_port: 0,
                    description: None,
                    enabled: false,
                    saved: true,
                },
            },
            ClientMsg::RemoveForward {
                pane_id: 7,
                forward_id: 3,
            },
            ClientMsg::SetForwardEnabled {
                pane_id: 7,
                forward_id: 3,
                enabled: false,
            },
            ClientMsg::ListForwards { pane_id: 7 },
            ClientMsg::Version,
        ];
        let mut buf = Vec::new();
        for m in &msgs {
            m.encode(&mut buf).unwrap();
        }
        let mut cursor = std::io::Cursor::new(buf);
        for m in &msgs {
            assert_eq!(*m, ClientMsg::read(&mut cursor).unwrap());
        }
    }

    #[test]
    fn daemon_roundtrip() {
        let msgs = vec![
            DaemonMsg::Spawned { pane_id: 1 },
            DaemonMsg::Size(SIZE),
            DaemonMsg::Snapshot(vec![1, 2, 3, 0, 255]),
            DaemonMsg::Output((0u8..=255).collect()),
            DaemonMsg::GraphicsPressureResult {
                key: u64::MAX,
                reclaimed: false,
            },
            DaemonMsg::GraphicsPressureResult {
                key: 42,
                reclaimed: true,
            },
            DaemonMsg::Cwd(PathBuf::from("/home/u/dev")),
            DaemonMsg::Prompt {
                active: true,
                at_prompt: false,
                last_exit: Some(130),
            },
            DaemonMsg::Exited { code: Some(0) },
            DaemonMsg::Exited { code: None },
            DaemonMsg::PaneList(vec![
                PaneInfo {
                    pane_id: 3,
                    cwd: Some(PathBuf::from("/x")),
                    title: "zsh".into(),
                    osc_title: Some("user@host:~/x".into()),
                    alive: true,
                    owner: None,
                },
                PaneInfo {
                    pane_id: 4,
                    cwd: None,
                    title: String::new(),
                    osc_title: None,
                    alive: true,
                    owner: Some("ffe038d0-9ad6-40c0-815d-1fcc43c17ec0".into()),
                },
            ]),
            DaemonMsg::InputAck { pane_id: 42 },
            DaemonMsg::RemoteContext(Some(RemoteContext {
                kind: RemoteKind::Ssh,
                argv: vec!["ssh".into(), "-p".into(), "2222".into(), "dev".into()],
                target: "dev".into(),
            })),
            DaemonMsg::RemoteContext(Some(RemoteContext {
                kind: RemoteKind::Wsl,
                argv: Vec::new(),
                target: "Ubuntu-24.04".into(),
            })),
            DaemonMsg::RemoteContext(None),
            DaemonMsg::Agent(Some(crate::core::cli_agent::CLIAgent::OhMyPi)),
            DaemonMsg::Agent(Some(crate::core::cli_agent::CLIAgent::Pi)),
            DaemonMsg::Agent(None),
            DaemonMsg::AgentStatus(Some(Box::new(crate::core::cli_agent::AgentSessionState {
                status: crate::core::cli_agent::AgentStatus::Waiting,
                message: Some("OhMyPi needs your permission to use Bash".into()),
                session_id: Some("abc-123".into()),
                launch_argv: Some(vec!["omp".into(), "--dangerously-skip-permissions".into()]),
                rich: true,
                cwd: Some("/repo/.omp/worktrees/fix-x".into()),
                activity: 12,
                turns: 4,
                pending_requests: Vec::new(),
                request_resume_status: Default::default(),
                pending_stop: false,
                readout: Default::default(),
                since_ms: Some(1_760_000_000_000),
            }))),
            DaemonMsg::AgentStatus(None),
            DaemonMsg::LoopbackForward(LoopbackForward { local_port: 49152 }),
            DaemonMsg::KnownHostsList(vec![KnownHostEntry {
                host: "example.com".into(),
                marker: Some("@revoked".into()),
                key_type: "ssh-ed25519".into(),
                fingerprint_sha256: "SHA256:abc".into(),
                id: KnownHostId {
                    host: "example.com".into(),
                    key_type: "ssh-ed25519".into(),
                    keyblob: "AAAAC3Nz".into(),
                },
            }]),
            DaemonMsg::SshTestResult(SshTestReport::Authenticated { elapsed_ms: 640 }),
            DaemonMsg::SshTestResult(SshTestReport::NeedsInput {
                need: SshTestNeed::HostKeyDecision,
                elapsed_ms: 91,
            }),
            DaemonMsg::SshTestResult(SshTestReport::Failed {
                reason: "connect to 10.0.0.5:2222 failed: Connection refused".into(),
            }),
            DaemonMsg::SftpEntries(vec![
                SftpEntry {
                    name: "src".into(),
                    kind: SftpEntryKind::Dir,
                    size: 4096,
                    mtime: 1_700_000_000,
                    permissions: 0o40755,
                    target_is_dir: false,
                },
                SftpEntry {
                    name: "链接".into(),
                    kind: SftpEntryKind::Symlink,
                    size: 0,
                    mtime: 0,
                    permissions: 0o120777,
                    target_is_dir: true,
                },
            ]),
            DaemonMsg::SftpOpResult(SftpOpResult::Done),
            DaemonMsg::SftpOpResult(SftpOpResult::Link("/target/path".into())),
            DaemonMsg::SftpOpResult(SftpOpResult::Error("permission denied".into())),
            DaemonMsg::SftpOpResult(SftpOpResult::Stat(SftpEntry {
                name: "file".into(),
                kind: SftpEntryKind::File,
                size: 12,
                mtime: 5,
                permissions: 0o100644,
                target_is_dir: false,
            })),
            DaemonMsg::SftpOpResult(SftpOpResult::File {
                entry: SftpEntry {
                    name: "nginx.conf".into(),
                    kind: SftpEntryKind::File,
                    size: 4,
                    mtime: 1_700_000_000,
                    permissions: 0o100644,
                    target_is_dir: false,
                },
                bytes: vec![0x00, 0xff, 0x80, b'!'],
            }),
            DaemonMsg::SftpOpResult(SftpOpResult::Git {
                status: 0,
                stdout: b"# branch.head main\n".to_vec(),
                stderr: Vec::new(),
            }),
            DaemonMsg::SftpTransferStarted { job_id: 3 },
            DaemonMsg::SftpTransferProgress(vec![SftpJobProgress {
                job_id: 3,
                pane_id: 4,
                kind: SftpTransferKind::Download,
                state: SftpJobState::Running,
                current: "big.iso".into(),
                bytes_done: 1024,
                bytes_total: 4096,
                error: None,
                local: "/local".into(),
                remote: "/remote".into(),
            }]),
            DaemonMsg::ForwardList(vec![
                ManagedForward {
                    id: 1,
                    pane_id: 7,
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 8080,
                    target_host: "10.0.0.5".into(),
                    target_port: 80,
                    description: Some("web".into()),
                    status: ForwardStatus::Listening,
                    enabled: true,
                    state: Some(ForwardState::Active),
                    saved: false,
                },
                ManagedForward {
                    id: 2,
                    pane_id: 7,
                    kind: SshForwardKind::Remote,
                    bind_host: "0.0.0.0".into(),
                    bind_port: 9000,
                    target_host: "127.0.0.1".into(),
                    target_port: 3000,
                    description: None,
                    status: ForwardStatus::Error("bind refused".into()),
                    enabled: false,
                    state: Some(ForwardState::Disabled),
                    saved: true,
                },
            ]),
            DaemonMsg::Version(DaemonVersion {
                protocol: PROTOCOL_VERSION,
                build: "0.15.0".into(),
                features: vec!["control".into(), "host-rpc".into()],
                instance: "inst-a".into(),
            }),
            DaemonMsg::Version(DaemonVersion {
                protocol: PROTOCOL_VERSION,
                build: "0.15.0".into(),
                features: Vec::new(),
                instance: String::new(),
            }),
            DaemonMsg::Error("nope".into()),
        ];
        let mut buf = Vec::new();
        for m in &msgs {
            m.encode(&mut buf).unwrap();
        }
        let mut cursor = std::io::Cursor::new(buf);
        for m in &msgs {
            assert_eq!(*m, DaemonMsg::read(&mut cursor).unwrap());
        }
    }

    #[test]
    fn default_spawn_stays_wire_compatible_with_old_daemons() {
        let msg = ClientMsg::Spawn {
            cwd: Some(PathBuf::from("/work")),
            size: SIZE,
            shell: None,
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: false,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, payload) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(k, kind::SPAWN, "default spawn must use the legacy kind");
        let (cwd, size): (Option<PathBuf>, WinSize) = serde_json::from_slice(&payload).unwrap();
        assert_eq!(cwd, Some(PathBuf::from("/work")));
        assert_eq!(size, SIZE);

        let legacy = serde_json::to_vec(&(Some(PathBuf::from("/old")), SIZE)).unwrap();
        let decoded = ClientMsg::from_frame(kind::SPAWN, legacy).unwrap();
        assert_eq!(
            decoded,
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/old")),
                size: SIZE,
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            }
        );
    }

    #[test]
    fn explicit_shell_spawn_uses_shell_kind() {
        let shell = ShellSpec {
            program: "fish".to_string(),
            args: vec!["-l".to_string()],
            args_are_lyrel_defaults: true,
        };
        let msg = ClientMsg::Spawn {
            cwd: Some(PathBuf::from("/work")),
            size: SIZE,
            shell: Some(shell.clone()),
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: false,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, payload) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(k, kind::SPAWN_SHELL);
        let decoded = ClientMsg::from_frame(k, payload).unwrap();
        assert_eq!(
            decoded,
            ClientMsg::Spawn {
                cwd: Some(PathBuf::from("/work")),
                size: SIZE,
                shell: Some(shell),
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            }
        );
    }

    #[test]
    fn owned_spawn_uses_the_owned_kind_and_round_trips() {
        let msg = ClientMsg::Spawn {
            cwd: Some(PathBuf::from("/work")),
            size: SIZE,
            shell: Some(ShellSpec {
                program: "fish".into(),
                args: vec!["-l".into()],
                args_are_lyrel_defaults: false,
            }),
            owner: Some("bda10e44-02de-44a0-8412-ec1cda2b5f5b".into()),
            workspace: Some("ws-7".into()),
            restore: None,
            allow_remote_clipboard_write: true,
            await_claim: false,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, payload) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(k, kind::SPAWN_OWNED);
        assert_eq!(ClientMsg::from_frame(k, payload).unwrap(), msg);
    }

    #[test]
    fn owned_spawn_payload_tolerates_unknown_and_missing_fields() {
        let payload = serde_json::to_vec(&serde_json::json!({
            "size": {"cols": 80, "rows": 24, "cell_w": 8, "cell_h": 17},
            "some_future_field": true,
        }))
        .unwrap();
        let decoded = ClientMsg::from_frame(kind::SPAWN_OWNED, payload).unwrap();
        assert_eq!(
            decoded,
            ClientMsg::Spawn {
                cwd: None,
                size: WinSize {
                    cols: 80,
                    rows: 24,
                    cell_w: 8,
                    cell_h: 17
                },
                shell: None,
                owner: None,
                workspace: None,
                restore: None,
                allow_remote_clipboard_write: false,
                await_claim: false,
            }
        );
    }

    #[test]
    fn a_workspace_spawn_uses_the_owned_kind_and_round_trips() {
        let msg = ClientMsg::Spawn {
            cwd: None,
            size: SIZE,
            shell: None,
            owner: None,
            workspace: Some("ws-main".into()),
            restore: None,
            allow_remote_clipboard_write: true,
            await_claim: false,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, payload) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(
            k,
            kind::SPAWN_OWNED,
            "a workspace-tagged spawn must not ride the legacy kinds, which drop the field"
        );
        assert_eq!(ClientMsg::from_frame(k, payload).unwrap(), msg);
    }

    #[test]
    fn a_claimed_spawn_uses_the_owned_payload_even_without_owner_metadata() {
        let msg = ClientMsg::Spawn {
            cwd: None,
            size: SIZE,
            shell: None,
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: true,
        };
        let mut bytes = Vec::new();
        msg.encode(&mut bytes).unwrap();
        let (kind, payload) = read_frame(&mut std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(kind, kind::SPAWN_OWNED);
        assert_eq!(ClientMsg::from_frame(kind, payload).unwrap(), msg);
        assert!(DaemonVersion::current().has_feature(FEATURE_SPAWN_CLAIM));
    }

    #[test]
    fn observe_uses_its_own_kind_and_round_trips() {
        let msg = ClientMsg::Observe {
            pane_id: 42,
            size: SIZE,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, payload) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(k, kind::OBSERVE);
        assert_ne!(k, kind::ATTACH, "observing must never preempt an attach");
        assert_eq!(ClientMsg::from_frame(k, payload).unwrap(), msg);
    }

    #[test]
    fn observe_replay_end_is_an_explicit_wire_opt_in() {
        let request = ClientMsg::ObserveWithReplayEnd { pane_id: 42 };
        let mut wire = Vec::new();
        request.encode(&mut wire).unwrap();
        let (kind, payload) = read_frame(&mut wire.as_slice()).unwrap();
        assert_ne!(kind, kind::OBSERVE);
        assert_eq!(ClientMsg::from_frame(kind, payload).unwrap(), request);

        wire.clear();
        DaemonMsg::ReplayEnd.encode(&mut wire).unwrap();
        assert_eq!(
            DaemonMsg::read(&mut wire.as_slice()).unwrap(),
            DaemonMsg::ReplayEnd
        );
        assert!(DaemonVersion::current().has_feature(FEATURE_OBSERVER_REPLAY_END));
    }

    #[test]
    fn pane_info_owner_defaults_for_old_daemons() {
        let old = serde_json::json!({"pane_id": 3, "title": "zsh", "alive": true});
        let info: PaneInfo = serde_json::from_value(old).unwrap();
        assert_eq!(info.owner, None);
        assert!(info.alive);
    }

    #[test]
    fn frame_edges() {
        let mut buf = Vec::new();
        write_frame(&mut buf, 3, &[]).unwrap();
        let mut cursor = std::io::Cursor::new(&buf);
        assert_eq!(read_frame(&mut cursor).unwrap(), (3, vec![]));

        let mut bad = Vec::new();
        bad.extend_from_slice(&(u32::MAX).to_le_bytes());
        bad.push(3);
        let mut cursor = std::io::Cursor::new(&bad);
        assert!(read_frame(&mut cursor).is_err());
    }

    #[test]
    fn write_frame_rejects_oversize_payload() {
        let oversize = vec![0u8; MAX_FRAME + 1];
        let mut buf = Vec::new();
        assert!(write_frame(&mut buf, 3, &oversize).is_err());
        assert!(buf.is_empty());
    }

    /// The pane socket has `TCP_NODELAY` set, so a write is a segment and a
    /// segment is a wakeup on the far side. A frame must therefore cost one
    /// write, not one for the length, one for the kind and one for the payload
    /// (issue #713) — at flood rates that difference is tens of thousands of
    /// syscalls a second on each end.
    #[test]
    fn a_frame_is_one_write_on_a_vectored_writer() {
        #[derive(Default)]
        struct Counting {
            writes: usize,
            bytes: Vec<u8>,
        }
        impl Write for Counting {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
                self.writes += 1;
                let mut n = 0;
                for b in bufs {
                    self.bytes.extend_from_slice(b);
                    n += b.len();
                }
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut w = Counting::default();
        write_frame(&mut w, kind::OUTPUT, b"a chunk of pty output").expect("write the frame");
        assert_eq!(w.writes, 1, "one frame must cost one write");

        // An empty payload is a frame too — the header still has to land, and
        // the empty second slice must not spin the loop.
        let mut empty = Counting::default();
        write_frame(&mut empty, kind::DETACH, &[]).expect("write the empty frame");
        assert_eq!(empty.writes, 1);

        // Whatever the write count, the bytes on the wire are unchanged: a
        // `read_frame` over them gives back exactly what went in.
        let mut cursor = io::Cursor::new(w.bytes);
        assert_eq!(
            read_frame(&mut cursor).expect("read it back"),
            (kind::OUTPUT, b"a chunk of pty output".to_vec())
        );
    }

    #[test]
    fn from_frame_rejects_unknown_kind() {
        assert!(ClientMsg::from_frame(99, vec![]).is_err());
        assert!(DaemonMsg::from_frame(99, vec![]).is_err());
    }

    #[test]
    fn take_frame_is_resumable_and_mirrors_read_frame() {
        let mut wire = Vec::new();
        write_frame(&mut wire, 3, b"hello").unwrap();
        write_frame(&mut wire, 9, &[]).unwrap();

        let mut buf = Vec::new();
        let mut got = Vec::new();
        for &b in &wire {
            buf.push(b);
            while let Some(frame) = take_frame(&mut buf).unwrap() {
                got.push(frame);
            }
        }
        assert_eq!(got, vec![(3, b"hello".to_vec()), (9, vec![])]);
        assert!(buf.is_empty(), "nothing left over after both frames");

        let mut buf = Vec::new();
        write_frame(&mut buf, 3, b"done").unwrap();
        buf.extend_from_slice(&10u32.to_le_bytes());
        assert_eq!(take_frame(&mut buf).unwrap(), Some((3, b"done".to_vec())));
        assert_eq!(take_frame(&mut buf).unwrap(), None);
        assert_eq!(buf, 10u32.to_le_bytes());

        let mut bad = (u32::MAX).to_le_bytes().to_vec();
        bad.push(3);
        assert!(take_frame(&mut bad).is_err());
    }

    #[test]
    fn read_frame_on_truncated_frame_is_an_error() {
        let mut cut = std::io::Cursor::new(5u32.to_le_bytes().to_vec());
        assert_eq!(
            read_frame(&mut cut).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );

        let mut buf = Vec::new();
        buf.extend_from_slice(&10u32.to_le_bytes());
        buf.push(3);
        buf.extend_from_slice(b"only4");
        let mut cut = std::io::Cursor::new(buf);
        assert_eq!(
            read_frame(&mut cut).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn from_frame_rejects_malformed_json_payloads() {
        assert!(ClientMsg::from_frame(kind::SPAWN, b"not json".to_vec()).is_err());
        assert!(DaemonMsg::from_frame(kind::PANE_LIST, b"{oops".to_vec()).is_err());
    }

    #[test]
    fn read_frame_on_empty_input_is_eof() {
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        let err = read_frame(&mut empty).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        let mut empty2 = std::io::Cursor::new(Vec::<u8>::new());
        assert!(ClientMsg::read(&mut empty2).is_err());
    }

    /// The port probe's verdict travels over the same wire as the ports, and
    /// the two ends of that wire are regularly different builds: a remote
    /// workspace's panes are answered for by whatever `lyrel-server` is
    /// installed on the peer. An older one says nothing about the probe, and
    /// its silence has to read as "this list is the whole answer" rather than
    /// failing the frame or, worse, arriving as a doubt the panel then shows.
    #[test]
    fn a_procs_answer_without_a_probe_verdict_is_a_complete_one() {
        let old = r#"{"procs":[],"ports":[{"port":3000,"pid":7,"name":"node"}]}"#;
        let procs: PaneProcs = serde_json::from_str(old).unwrap();
        assert_eq!(procs.probe, PortProbe::Ok);
        assert!(procs.probe.is_ok());
        assert_eq!(procs.ports[0].addr, "");

        for probe in [
            PortProbe::Ok,
            PortProbe::Restricted,
            PortProbe::Unavailable("lsof: not found".into()),
        ] {
            let wire = serde_json::to_string(&PaneProcs {
                probe: probe.clone(),
                ..Default::default()
            })
            .unwrap();
            let back: PaneProcs = serde_json::from_str(&wire).unwrap();
            assert_eq!(back.probe, probe, "round trip through {wire}");
        }
    }

    #[test]
    fn pane_info_deserializes_with_defaults() {
        let info: PaneInfo = serde_json::from_str(r#"{"pane_id": 5, "alive": true}"#).unwrap();
        assert_eq!(info.pane_id, 5);
        assert!(info.alive);
        assert_eq!(info.cwd, None);
        assert_eq!(info.title, "");
    }

    /// The reason `previously_known_as` is a field and not a variant: this
    /// prompt is decoded by whatever GUI or `lyrel-server` is at the other end,
    /// and one of them is regularly older than the build that sent it. A
    /// missing field defaults; an unknown variant would fail the whole frame.
    #[test]
    fn an_unknown_host_prompt_from_an_older_peer_still_decodes() {
        let prompt: AuthPromptKind = serde_json::from_str(
            r#"{"HostKeyUnknown":{"host":"h","port":22,"algorithm":"ssh-ed25519","fingerprint_sha256":"SHA256:x"}}"#,
        )
        .unwrap();
        assert_eq!(
            prompt,
            AuthPromptKind::HostKeyUnknown {
                host: "h".into(),
                port: 22,
                algorithm: "ssh-ed25519".into(),
                fingerprint_sha256: "SHA256:x".into(),
                previously_known_as: None,
            }
        );
    }

    fn sample_native_spec() -> NativeSshSpec {
        let mut passphrases = std::collections::HashMap::new();
        passphrases.insert("~/.ssh/id_ed25519".to_string(), "topsecret".to_string());
        NativeSshSpec {
            host: "example.com".into(),
            port: 2222,
            user: "deploy".into(),
            auth_mode: SshAuthMode::Auto,
            identity_files: vec!["~/.ssh/id_ed25519".into()],
            agent_forward: true,
            password: Some("hunter2".into()),
            key_passphrases: Some(passphrases),
            proxy: SshProxy::Socks {
                host: "127.0.0.1".into(),
                port: 1080,
            },
            jump: Some(Box::new(NativeSshSpec {
                host: "bastion".into(),
                port: 22,
                user: "jump".into(),
                auth_mode: SshAuthMode::Agent,
                identity_files: vec![],
                agent_forward: false,
                password: Some("jumppass".into()),
                key_passphrases: None,
                proxy: SshProxy::None,
                jump: None,
                forwards: vec![],
                keepalive_interval_s: None,
                keepalive_count_max: None,
                connect_timeout_s: None,
                algorithms: SshAlgorithms::default(),
                x11: false,
                term: "xterm-256color".into(),
                verify_host_keys: true,
                skip_banner: false,
                shell_integration: true,
                remote_clipboard_write: false,
                login_script: vec![],
                display_name: None,
                profile_id: None,
            })),
            forwards: vec![SshForwardRule {
                kind: SshForwardKind::Local,
                bind_host: "127.0.0.1".into(),
                bind_port: 8000,
                target_host: "127.0.0.1".into(),
                target_port: 80,
                description: Some("web".into()),
                enabled: true,
                saved: true,
            }],
            keepalive_interval_s: Some(30),
            keepalive_count_max: Some(3),
            connect_timeout_s: Some(20),
            algorithms: SshAlgorithms {
                cipher: vec!["aes256-ctr".into()],
                ..Default::default()
            },
            x11: true,
            term: "xterm-256color".into(),
            verify_host_keys: true,
            skip_banner: false,
            shell_integration: true,
            remote_clipboard_write: true,
            login_script: vec!["tmux attach".into()],
            display_name: Some("prod-web".into()),
            profile_id: Some("uuid-1".into()),
        }
    }

    #[test]
    fn native_ssh_spec_serde_round_trips() {
        let spec = sample_native_spec();
        let json = serde_json::to_string(&spec).unwrap();
        let back: NativeSshSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, back);
    }

    #[test]
    fn native_ssh_spec_tolerates_minimal_json() {
        let spec: NativeSshSpec =
            serde_json::from_str(r#"{"host":"h","port":22,"user":"u","auth_mode":"auto"}"#)
                .unwrap();
        assert_eq!(spec.term, "xterm-256color");
        assert!(spec.verify_host_keys);
        assert!(spec.shell_integration);
        assert_eq!(spec.password, None);
        assert!(spec.jump.is_none());
    }

    #[test]
    fn secrets_are_redacted_in_debug_output() {
        let spec = sample_native_spec();
        let dbg = format!("{spec:?}");
        assert!(!dbg.contains("hunter2"), "password leaked: {dbg}");
        assert!(!dbg.contains("topsecret"), "passphrase leaked: {dbg}");
        assert!(!dbg.contains("jumppass"), "jump password leaked: {dbg}");
        assert!(dbg.contains("<redacted>"));

        assert_eq!(
            format!("{:?}", AuthResponse::Secret("pw".into())),
            "Secret(<redacted>)"
        );
        assert_eq!(
            format!("{:?}", AuthResponse::Secrets(vec!["a".into(), "b".into()])),
            "Secrets(<2 redacted>)"
        );
    }

    #[test]
    fn without_secrets_strips_password_and_passphrases_recursively() {
        let clean = sample_native_spec().without_secrets();
        assert_eq!(clean.password, None);
        assert!(clean.key_passphrases.is_none());
        assert_eq!(clean.jump.as_ref().unwrap().password, None);
        assert_eq!(clean.host, "example.com");
        assert_eq!(clean.login_script, vec!["tmux attach".to_string()]);
    }

    #[test]
    fn on_workspace_roundtrip() {
        let ws = crate::core::session::WorkspaceId::new();
        let spec = Box::new(sample_native_spec().without_secrets());
        let ops = vec![
            WorkspaceOp::EnsureLoopback {
                remote_host: "127.0.0.1".into(),
                remote_port: 3000,
            },
            WorkspaceOp::AddForward {
                rule: SshForwardRule {
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 0,
                    target_host: "127.0.0.1".into(),
                    target_port: 5432,
                    description: Some("db".into()),
                    enabled: true,
                    saved: false,
                },
            },
            WorkspaceOp::RemoveForward { forward_id: 4 },
            WorkspaceOp::SetForwardEnabled {
                forward_id: 4,
                enabled: true,
            },
            WorkspaceOp::ListForwards,
            WorkspaceOp::TeardownForwards,
            WorkspaceOp::SftpList {
                path: "/home/me".into(),
            },
            WorkspaceOp::SftpOp {
                op: SftpOp::Realpath { path: ".".into() },
            },
            WorkspaceOp::SftpTransferStart {
                spec: SftpTransferSpec {
                    pane_id: 0,
                    kind: SftpTransferKind::Download,
                    local: PathBuf::from("/local/f"),
                    remote: "/remote/f".into(),
                    recursive: false,
                },
            },
            WorkspaceOp::SftpTransferList,
        ];
        let msgs: Vec<ClientMsg> = ops
            .into_iter()
            .map(|op| {
                ClientMsg::OnWorkspace(Box::new(WorkspaceRequest {
                    workspace: ws,
                    spec: spec.clone(),
                    view_pane: 12,
                    op,
                }))
            })
            .collect();
        let mut buf = Vec::new();
        for m in &msgs {
            m.encode(&mut buf).unwrap();
        }
        let mut cursor = std::io::Cursor::new(buf);
        for m in &msgs {
            assert_eq!(*m, ClientMsg::read(&mut cursor).unwrap());
        }
    }

    #[test]
    fn native_ssh_messages_round_trip() {
        let client_msgs = vec![
            ClientMsg::SpawnNativeSsh {
                cwd: Some(PathBuf::from("/work")),
                size: SIZE,
                spec: Box::new(sample_native_spec()),
                restore: Some(RestoreFrom {
                    pane_id: 19,
                    banner: Some("new remote shell".into()),
                }),
                reopen_retry: true,
            },
            ClientMsg::AuthResponse {
                request_id: 7,
                response: AuthResponse::Secret("pw".into()),
            },
            ClientMsg::AuthResponse {
                request_id: 8,
                response: AuthResponse::HostKeyDecision {
                    accept: true,
                    remember: true,
                },
            },
            ClientMsg::TestSsh {
                spec: Box::new(sample_native_spec()),
            },
        ];
        let mut buf = Vec::new();
        for m in &client_msgs {
            m.encode(&mut buf).unwrap();
        }
        let mut cur = std::io::Cursor::new(buf);
        for m in &client_msgs {
            assert_eq!(*m, ClientMsg::read(&mut cur).unwrap());
        }

        let daemon_msgs = vec![
            DaemonMsg::AuthPrompt {
                request_id: 1,
                prompt: AuthPromptKind::HostKeyChanged {
                    host: "h".into(),
                    port: 22,
                    algorithm: "ssh-ed25519".into(),
                    fingerprint_sha256: "SHA256:new".into(),
                    old_fingerprint_sha256: "SHA256:old".into(),
                },
            },
            DaemonMsg::AuthPrompt {
                request_id: 2,
                prompt: AuthPromptKind::KeyboardInteractive {
                    name: "2FA".into(),
                    instructions: "enter code".into(),
                    prompts: vec![KiPrompt {
                        text: "Code:".into(),
                        echo: true,
                    }],
                    stored_rejected: true,
                },
            },
            DaemonMsg::AuthPrompt {
                request_id: 3,
                prompt: AuthPromptKind::KeyPassphrase {
                    key_path: "~/.ssh/id_ed25519".into(),
                    comment: String::new(),
                    rejected: true,
                },
            },
            DaemonMsg::SshStatus {
                phase: SshPhase::Failed {
                    reason: "nope".into(),
                },
            },
        ];
        let mut buf = Vec::new();
        for m in &daemon_msgs {
            m.encode(&mut buf).unwrap();
        }
        let mut cur = std::io::Cursor::new(buf);
        for m in &daemon_msgs {
            assert_eq!(*m, DaemonMsg::read(&mut cur).unwrap());
        }
    }

    /// `rejected` rides on a struct variant of an externally tagged enum that
    /// crosses both daemon↔GUI and GUI↔remote `lyrel-server`, so it has to
    /// survive a peer that predates it in *either* direction. That is why
    /// `PROTOCOL_VERSION` did not move for it: the remote handshake gates on
    /// it, and bumping would turn every older server away over a field it can
    /// safely ignore.
    #[test]
    fn a_rejected_passphrase_flag_decodes_from_a_peer_that_never_sends_it() {
        let old = r#"{"KeyPassphrase":{"key_path":"~/.ssh/id_ed25519","comment":""}}"#;
        assert_eq!(
            serde_json::from_str::<AuthPromptKind>(old).unwrap(),
            AuthPromptKind::KeyPassphrase {
                key_path: "~/.ssh/id_ed25519".into(),
                comment: String::new(),
                rejected: false,
            }
        );

        // The other direction: a peer that predates the flag is handed one
        // set, and must read the prompt rather than reject the frame.
        let new = serde_json::to_string(&AuthPromptKind::KeyPassphrase {
            key_path: "/k".into(),
            comment: "work laptop".into(),
            rejected: true,
        })
        .unwrap();
        #[derive(Deserialize)]
        enum LegacyPromptKind {
            KeyPassphrase { key_path: String, comment: String },
        }
        let LegacyPromptKind::KeyPassphrase { key_path, comment } =
            serde_json::from_str::<LegacyPromptKind>(&new).unwrap();
        assert_eq!(key_path, "/k");
        assert_eq!(comment, "work laptop");
    }

    /// `stored_rejected` gets the same treatment as `rejected` above, for the
    /// same reason and with the same `PROTOCOL_VERSION` left alone.
    #[test]
    fn a_stored_rejected_flag_decodes_from_a_peer_that_never_sends_it() {
        let old = r#"{"KeyboardInteractive":{"name":"2FA","instructions":"","prompts":[]}}"#;
        assert_eq!(
            serde_json::from_str::<AuthPromptKind>(old).unwrap(),
            AuthPromptKind::KeyboardInteractive {
                name: "2FA".into(),
                instructions: String::new(),
                prompts: vec![],
                stored_rejected: false,
            }
        );

        let new = serde_json::to_string(&AuthPromptKind::KeyboardInteractive {
            name: "2FA".into(),
            instructions: "code".into(),
            prompts: vec![],
            stored_rejected: true,
        })
        .unwrap();
        #[derive(Deserialize)]
        enum LegacyPromptKind {
            KeyboardInteractive { name: String, instructions: String },
        }
        let LegacyPromptKind::KeyboardInteractive { name, instructions } =
            serde_json::from_str::<LegacyPromptKind>(&new).unwrap();
        assert_eq!(name, "2FA");
        assert_eq!(instructions, "code");
    }

    #[test]
    fn native_ssh_spawn_uses_new_kind_byte() {
        let msg = ClientMsg::SpawnNativeSsh {
            cwd: None,
            size: SIZE,
            spec: Box::new(sample_native_spec()),
            restore: None,
            reopen_retry: false,
        };
        let mut buf = Vec::new();
        msg.encode(&mut buf).unwrap();
        let (k, _) = read_frame(&mut std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(k, kind::SPAWN_NATIVE_SSH);
    }

    #[test]
    fn a_version_reply_without_features_still_decodes() {
        let legacy = br#"{"protocol":2,"build":"26.7.4"}"#;
        let v: DaemonVersion = serde_json::from_slice(legacy).unwrap();
        assert_eq!(v.protocol, 2);
        assert_eq!(v.build, "26.7.4");
        assert!(v.features.is_empty());
        assert!(!v.has_feature(crate::daemon::control::feature::CONTROL));
    }

    #[test]
    fn a_version_reply_with_unknown_fields_still_decodes() {
        let future = br#"{"protocol":4,"build":"99.0.0","features":["control"],
                          "something_new":{"a":1}}"#;
        let v: DaemonVersion = serde_json::from_slice(future).unwrap();
        assert_eq!(v.protocol, 4);
        assert!(v.has_feature(crate::daemon::control::feature::CONTROL));
    }

    #[test]
    fn the_local_daemon_does_not_claim_the_control_dialect() {
        let v = DaemonVersion::current();
        assert!(
            !v.has_feature(crate::daemon::control::feature::CONTROL),
            "the session daemon must not advertise a dialect it cannot serve"
        );
    }

    /// A peer speaking the same pane dialect may omit validated titles.
    /// Only a peer that advertises it can be trusted for daemon/window parity.
    #[test]
    fn validated_titles_are_an_additive_endpoint_capability() {
        assert!(
            DaemonVersion::current().has_feature(FEATURE_VALIDATED_TITLES),
            "this build applies the validated title rule to daemon facts"
        );
        let peer: DaemonVersion = serde_json::from_value(serde_json::json!({
            "protocol": PROTOCOL_VERSION,
            "build": "fixture",
            "features": [],
        }))
        .unwrap();
        assert!(!peer.has_feature(FEATURE_VALIDATED_TITLES));
    }

    /// `enabled` crosses the same peers as `rejected` above and gets the same
    /// treatment: a rule or a forward from a peer that predates the switch is
    /// a live one, and a peer that predates it reads a frame carrying it.
    #[test]
    fn a_forward_enabled_flag_decodes_from_a_peer_that_never_sends_it() {
        let rule: SshForwardRule = serde_json::from_str(
            r#"{"kind":"local","bind_host":"127.0.0.1","bind_port":8080,
                "target_host":"srv","target_port":80}"#,
        )
        .unwrap();
        assert!(rule.enabled);

        let managed: ManagedForward = serde_json::from_str(
            r#"{"id":1,"pane_id":7,"kind":"local","bind_host":"127.0.0.1",
                "bind_port":8080,"status":"listening"}"#,
        )
        .unwrap();
        assert!(managed.enabled);

        #[derive(Deserialize)]
        struct LegacyManagedForward {
            id: u64,
            status: ForwardStatus,
        }
        let off = serde_json::to_string(&ManagedForward {
            enabled: false,
            status: ForwardStatus::Error("disabled".into()),
            ..managed
        })
        .unwrap();
        let legacy: LegacyManagedForward = serde_json::from_str(&off).unwrap();
        assert_eq!(legacy.id, 1);
        assert_eq!(legacy.status, ForwardStatus::Error("disabled".into()));
    }

    #[test]
    fn forward_state_and_saved_flag_round_trip_and_preserve_legacy_fallback() {
        assert!(DaemonVersion::current().has_feature(FEATURE_FORWARD_STATE));

        // Legacy JSON without `state` or `saved` still decodes cleanly.
        let legacy_listening: ManagedForward = serde_json::from_str(
            r#"{"id":1,"pane_id":7,"kind":"local","bind_host":"127.0.0.1",
                "bind_port":8080,"status":"listening"}"#,
        )
        .unwrap();
        assert!(!legacy_listening.saved);
        assert_eq!(legacy_listening.state, None);
        assert_eq!(legacy_listening.effective_state(), ForwardState::Active);

        let legacy_disabled: ManagedForward = serde_json::from_str(
            r#"{"id":2,"pane_id":7,"kind":"local","bind_host":"127.0.0.1",
                "bind_port":8080,"status":{"error":"disabled"},"enabled":false}"#,
        )
        .unwrap();
        assert_eq!(legacy_disabled.effective_state(), ForwardState::Disabled);

        let legacy_error: ManagedForward = serde_json::from_str(
            r#"{"id":3,"pane_id":7,"kind":"local","bind_host":"127.0.0.1",
                "bind_port":8080,"status":{"error":"bind failed"}}"#,
        )
        .unwrap();
        assert_eq!(
            legacy_error.effective_state(),
            ForwardState::Ended {
                reason: "bind failed".into()
            }
        );

        // Structured states round-trip cleanly.
        for state in [
            ForwardState::Active,
            ForwardState::WaitingToReconnect,
            ForwardState::PortConflict {
                requested_port: 3000,
                reason: "address in use".into(),
            },
            ForwardState::Disabled,
            ForwardState::Ended {
                reason: "closed".into(),
            },
        ] {
            let fwd = ManagedForward {
                state: Some(state.clone()),
                saved: true,
                ..legacy_listening.clone()
            };
            let json = serde_json::to_string(&fwd).unwrap();
            let back: ManagedForward = serde_json::from_str(&json).unwrap();
            assert_eq!(back.effective_state(), state);
            assert!(back.saved);
        }
    }
    #[test]
    fn unknown_agent_frames_do_not_break_the_terminal_stream() {
        for identity in ["Claude", "FutureAgent"] {
            let frame = serde_json::to_vec(identity).unwrap();
            assert_eq!(
                DaemonMsg::from_frame(kind::AGENT, frame).unwrap(),
                DaemonMsg::Agent(None)
            );
        }
        assert_eq!(
            DaemonMsg::from_frame(kind::AGENT, br#""Pi""#.to_vec()).unwrap(),
            DaemonMsg::Agent(Some(crate::core::cli_agent::CLIAgent::Pi))
        );
        assert!(DaemonMsg::from_frame(kind::AGENT, b"42".to_vec()).is_err());
    }

    /// The colour opt-in and projection are additive: both peers only use the
    /// new kinds after the feature is advertised, and neither number collides
    /// with the Progress kind reserved by the parallel stage.
    #[test]
    fn pane_colour_messages_round_trip_on_their_own_kinds() {
        use crate::core::pane_colors::{ColorFrame, PaneColors};

        assert_ne!(kind::COLORS, 71, "Progress owns DaemonMsg kind 71");
        assert_ne!(kind::COLORS, kind::GRAPHICS);
        assert_ne!(kind::COLORS, kind::CLIPBOARD_WRITE);
        assert_ne!(kind::SUBSCRIBE_PANE_COLORS, kind::VERSION);

        let mut colors = PaneColors::default();
        colors.set(1, [0x11, 0x22, 0x33]);
        let frame = ColorFrame::snapshot(&colors).encode();
        let msg = DaemonMsg::Colors(frame);
        let mut wire = Vec::new();
        msg.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::COLORS);
        assert_eq!(
            DaemonMsg::from_frame(wire[4], wire[5..].to_vec()).unwrap(),
            msg
        );

        let mut wire = Vec::new();
        ClientMsg::SubscribePaneColors.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::SUBSCRIBE_PANE_COLORS);
        assert!(wire[5..].is_empty());
        assert_eq!(
            ClientMsg::from_frame(wire[4], wire[5..].to_vec()).unwrap(),
            ClientMsg::SubscribePaneColors
        );
        assert!(DaemonVersion::current().has_feature(FEATURE_PANE_COLORS));
    }

    #[test]
    fn viewport_attach_messages_round_trip_and_reject_malformed_payloads() {
        assert!(DaemonVersion::current().has_feature(FEATURE_VIEWPORT_ATTACH));

        let sub = ClientMsg::SubscribeViewportAttach;
        let mut wire = Vec::new();
        sub.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::SUBSCRIBE_VIEWPORT_ATTACH);
        assert_eq!(ClientMsg::read(&mut &wire[..]).unwrap(), sub);

        let req = ClientMsg::HistoryPageRequest {
            before_seq: 968_000,
            max_bytes: 65_536,
        };
        let mut wire = Vec::new();
        req.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::HISTORY_PAGE_REQUEST);
        assert_eq!(wire.len(), HEADER + 12);
        assert_eq!(ClientMsg::read(&mut &wire[..]).unwrap(), req);
        assert!(ClientMsg::from_frame(kind::HISTORY_PAGE_REQUEST, vec![0; 11]).is_err());
        assert!(ClientMsg::from_frame(kind::HISTORY_PAGE_REQUEST, vec![0; 13]).is_err());

        let cp = DaemonMsg::ViewportCheckpoint(ViewportCheckpoint {
            checkpoint_seq: 1_000_000,
            viewport_start_seq: 968_000,
            oldest_seq: 12_345,
            size: SIZE,
            prelude: Some(b"\x1b[?2004h".to_vec()),
            segments: vec![
                HistorySegment {
                    size: SIZE,
                    bytes: b"viewport line 1\r\n".to_vec(),
                },
                HistorySegment {
                    size: WinSize {
                        cols: 120,
                        rows: 40,
                        cell_w: 8,
                        cell_h: 16,
                    },
                    bytes: b"viewport line 2\r\n".to_vec(),
                },
            ],
            has_history: true,
        });
        let mut wire = Vec::new();
        cp.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::VIEWPORT_CHECKPOINT);
        assert_eq!(DaemonMsg::read(&mut &wire[..]).unwrap(), cp);
        assert!(DaemonMsg::from_frame(kind::VIEWPORT_CHECKPOINT, vec![0; 10]).is_err());

        let page = DaemonMsg::HistoryPage(HistoryPage {
            start_seq: 902_464,
            end_seq: 968_000,
            oldest_seq: 12_345,
            segments: vec![HistorySegment {
                size: SIZE,
                bytes: b"older history\r\n".to_vec(),
            }],
            prelude: None,
            has_more: true,
        });
        let mut wire = Vec::new();
        page.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::HISTORY_PAGE);
        assert_eq!(DaemonMsg::read(&mut &wire[..]).unwrap(), page);
        assert!(DaemonMsg::from_frame(kind::HISTORY_PAGE, vec![0; 10]).is_err());

        let out = DaemonMsg::OutputSeq {
            seq: 1_000_005,
            bytes: b"hello".to_vec(),
        };
        let mut wire = Vec::new();
        out.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::OUTPUT_SEQ);
        assert_eq!(wire.len(), HEADER + 8 + 5);
        assert_eq!(DaemonMsg::read(&mut &wire[..]).unwrap(), out);
        assert!(DaemonMsg::from_frame(kind::OUTPUT_SEQ, vec![0; 7]).is_err());
    }

    #[test]
    fn multi_client_messages_round_trip_and_reject_malformed_payloads() {
        assert!(DaemonVersion::current().has_feature(FEATURE_MULTI_CLIENT));

        let sub = ClientMsg::SubscribeMultiClient;
        let mut wire = Vec::new();
        sub.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::SUBSCRIBE_MULTI_CLIENT);
        assert_eq!(ClientMsg::read(&mut &wire[..]).unwrap(), sub);

        let obs = ClientMsg::ObserveSince {
            pane_id: 42,
            size: SIZE,
            since_seq: Some(1234),
            ticket: Some("tkt-abc".into()),
        };
        let mut wire = Vec::new();
        obs.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::OBSERVE_SINCE);
        assert_eq!(ClientMsg::read(&mut &wire[..]).unwrap(), obs);

        for allow_clip in [false, true] {
            let take = ClientMsg::TakeControl {
                allow_remote_clipboard_write: allow_clip,
            };
            let mut wire = Vec::new();
            take.encode(&mut wire).unwrap();
            assert_eq!(wire[4], kind::TAKE_CONTROL);
            assert_eq!(wire.len(), HEADER + 1);
            assert_eq!(ClientMsg::read(&mut &wire[..]).unwrap(), take);
        }
        assert!(ClientMsg::from_frame(kind::TAKE_CONTROL, vec![]).is_err());
        assert!(ClientMsg::from_frame(kind::TAKE_CONTROL, vec![2]).is_err());

        let cu = DaemonMsg::CatchUp(CatchUpPayload {
            from_seq: 100,
            to_seq: 112,
            size: SIZE,
            segments: vec![HistorySegment {
                size: SIZE,
                bytes: b"missed bytes".to_vec(),
            }],
        });
        let mut wire = Vec::new();
        cu.encode(&mut wire).unwrap();
        assert_eq!(wire[4], kind::CATCH_UP);
        assert_eq!(DaemonMsg::read(&mut &wire[..]).unwrap(), cu);
        assert!(DaemonMsg::from_frame(kind::CATCH_UP, vec![0; 10]).is_err());

        for (controlling, epoch) in [(false, 3), (true, 9)] {
            let role = DaemonMsg::ControlRole { controlling, epoch };
            let mut wire = Vec::new();
            role.encode(&mut wire).unwrap();
            assert_eq!(wire[4], kind::CONTROL_ROLE);
            assert_eq!(wire.len(), HEADER + 9);
            assert_eq!(DaemonMsg::read(&mut &wire[..]).unwrap(), role);
        }
        assert!(DaemonMsg::from_frame(kind::CONTROL_ROLE, vec![0; 8]).is_err());
        assert!(
            DaemonMsg::from_frame(kind::CONTROL_ROLE, vec![2, 0, 0, 0, 0, 0, 0, 0, 1]).is_err()
        );
    }
}

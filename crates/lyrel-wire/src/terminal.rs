//! Next terminal protocol. The public and Holder conversations negotiate separately.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CLIENT_VERSION: u16 = 1;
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
    /// Optional transient passphrase unlocked via OS Keychain or interactive GUI prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// Optional transient password unlocked via OS Keychain or interactive GUI prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedSsh {
    pub host: SshHost,
    pub runtime: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Process {
    Running {
        pid: u32,
    },
    Exited {
        pid: u32,
        code: u32,
    },
    HolderLost {
        last_pid: u32,
    },
    /// An SSH channel has no trustworthy process ID in the SSH protocol.
    SshConnected,
    SshDisconnected {
        exit_code: Option<u32>,
    },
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
pub enum RecoveryReason {
    MissingOutput,
    MissingResize,
    MissingGraphic,
    MissingSurface,
    MissingBlob,
    CheckpointQuota,
    PinnedQuota,
    TimedOut,
    ProcessUnavailable,
    HolderUnavailable,
}

impl RecoveryReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingOutput => "terminal output no longer reaches a usable baseline",
            Self::MissingResize => "an applied terminal resize is missing",
            Self::MissingGraphic => "terminal graphic data is unavailable",
            Self::MissingSurface => "terminal surface data is unavailable",
            Self::MissingBlob => "a terminal blob resource is unavailable",
            Self::CheckpointQuota => "the complete checkpoint exceeds its memory allowance",
            Self::PinnedQuota => "the pinned terminal event allowance is exhausted",
            Self::TimedOut => "terminal output did not settle before the preparation deadline",
            Self::ProcessUnavailable => "the original foreground process cannot be handed over",
            Self::HolderUnavailable => "the terminal Holder is unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryIssue {
    pub terminal: Terminal,
    pub reason: RecoveryReason,
    pub missing: Option<std::ops::Range<u64>>,
    pub retained: Option<HistoryRange>,
    pub can_continue: bool,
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
pub struct Hyperlink {
    pub id: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleRun {
    pub column: u16,
    pub style: Style,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hyperlink: Option<Hyperlink>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalProgressState {
    Normal,
    Error,
    Indeterminate,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalProgress {
    pub state: TerminalProgressState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalNotification {
    pub seq: u64,
    pub title: String,
    pub body: String,
}

/// Version 1 terminal modes. These bit positions are part of the numeric wire format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalModes(u64);

impl TerminalModes {
    pub const SHOW_CURSOR: Self = Self(1 << 0);
    pub const APP_CURSOR: Self = Self(1 << 1);
    pub const APP_KEYPAD: Self = Self(1 << 2);
    pub const MOUSE_REPORT_CLICK: Self = Self(1 << 3);
    pub const BRACKETED_PASTE: Self = Self(1 << 4);
    pub const SGR_MOUSE: Self = Self(1 << 5);
    pub const MOUSE_MOTION: Self = Self(1 << 6);
    pub const LINE_WRAP: Self = Self(1 << 7);
    pub const LINE_FEED_NEW_LINE: Self = Self(1 << 8);
    pub const ORIGIN: Self = Self(1 << 9);
    pub const INSERT: Self = Self(1 << 10);
    pub const FOCUS_IN_OUT: Self = Self(1 << 11);
    pub const ALT_SCREEN: Self = Self(1 << 12);
    pub const MOUSE_DRAG: Self = Self(1 << 13);
    pub const UTF8_MOUSE: Self = Self(1 << 14);
    pub const ALTERNATE_SCROLL: Self = Self(1 << 15);
    pub const VI: Self = Self(1 << 16);
    pub const URGENCY_HINTS: Self = Self(1 << 17);
    pub const DISAMBIGUATE_ESC_CODES: Self = Self(1 << 18);
    pub const REPORT_EVENT_TYPES: Self = Self(1 << 19);
    pub const REPORT_ALTERNATE_KEYS: Self = Self(1 << 20);
    pub const REPORT_ALL_KEYS_AS_ESC: Self = Self(1 << 21);
    pub const REPORT_ASSOCIATED_TEXT: Self = Self(1 << 22);
    pub const MOUSE_REPORT_X10: Self = Self(1 << 23);
    pub const GRAPHEME_CLUSTER: Self = Self(1 << 24);
    pub const SYNC_UPDATE: Self = Self(1 << 25);
    pub const SIXEL_DISPLAY: Self = Self(1 << 28);
    pub const SIXEL_PRIV_PALETTE: Self = Self(1 << 29);
    pub const SIXEL_CURSOR_TO_THE_RIGHT: Self = Self(1 << 31);

    pub const fn contains(self, mode: Self) -> bool {
        self.0 & mode.0 == mode.0
    }

    pub fn insert(&mut self, mode: Self) {
        self.0 |= mode.0;
    }

    pub fn remove(&mut self, mode: Self) {
        self.0 &= !mode.0;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub terminal: Terminal,
    pub process: Process,
    pub precision: Precision,
    pub history: HistoryRange,
    /// Byte offsets from the Holder, independent of the visible scrollback.
    #[serde(default)]
    pub retained_output: Option<HistoryRange>,
    #[serde(default)]
    pub holder_memory_lost: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hibernated: bool,
    pub controlling: bool,
    pub rev: u64,
    pub geometry_rev: u64,
    pub size: Size,
    pub viewport: Size,
    pub cursor: Cursor,
    pub modes: TerminalModes,
    pub resume_verified: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<TerminalProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_notification: Option<TerminalNotification>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_anchors: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub screen: Screen,
    /// None is a complete viewport and resets a mismatching baseline.
    pub base_rev: Option<u64>,
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ViewportResources>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ResourceId {
    Kitty(u32),
    Atlas(u64),
    Glyph(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub graphic: ResourceId,
    pub id: u32,
    pub row: i64,
    pub column: usize,
    pub columns: u32,
    pub rows: u32,
    pub source: [u32; 4],
    pub pixel_offset: [u32; 2],
    pub z: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ImageRef {
    pub resource: ResourceId,
    pub generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportResources {
    /// Connection-local content revision. Older Runtimes omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub placements: Vec<Placement>,
    /// Unicode codepoints with application-supplied glyph data.
    pub glyphs: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceContent {
    Pixels {
        width: usize,
        height: usize,
        channels: u8,
        bytes: Vec<u8>,
    },
    Glyph {
        units_per_em: u16,
        width: u8,
        layout: GlyphLayout,
        outlines: Vec<Vec<u8>>,
        colors: Option<GlyphColors>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphLayout {
    pub advance: Option<u16>,
    pub height: Option<u16>,
    pub ymin: Option<i16>,
    pub size: u8,
    pub align_horizontal: u8,
    pub align_vertical: u8,
    pub padding: [u32; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphColors {
    pub version: u8,
    pub colr: Vec<u8>,
    pub cpal: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientRequest {
    List,
    Open(Launch),
    OpenWithDiskHistory(Launch),
    Attach {
        terminal: Terminal,
        viewport: Size,
    },
    Update {
        base_rev: u64,
    },
    History {
        before: u64,
        limit: u16,
    },
    ReadResource {
        resource: ResourceId,
        screen_rev: u64,
    },
    TakeControl,
    Resize(Size),
    Input(Vec<u8>),
    /// Structured pixel/mouse pointer input bound to a `Screen::geometry_rev`.
    /// Runtimes silently drop packets carrying a stale `geometry_rev` without blocking keyboard input.
    PointerInput {
        geometry_rev: u64,
        bytes: Vec<u8>,
    },
    Interrupt,
    Close,
    Hibernate(Launch),
    Wake {
        terminal: Terminal,
    },
    Handover,
    HandoverWithExceptions {
        accept: Vec<RecoveryIssue>,
    },
    CancelHandover,
    Shutdown,
    OpenSsh {
        host: SshHost,
        launch: Launch,
    },
    DrainingTerminals,
    DisconnectDraining {
        terminals: Vec<Terminal>,
    },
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
    Resource(ResourceContent),
    Written(WriteOutcome),
    Done,
    Transferred {
        target: Uuid,
    },
    UpdateBlocked {
        terminals: Vec<Terminal>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        connections: Vec<DrainingConnection>,
    },
    File(crate::file::Reply),
    HandoverBlocked {
        blockers: Vec<RecoveryIssue>,
    },
    Error {
        code: String,
        message: String,
    },
}

/// A display name for a connection whose original Runtime is still draining.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainingConnection {
    pub terminal: Terminal,
    pub destination: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteOutcome {
    Applied,
    OutcomeUnknown,
    Sealed,
}

#[cfg(test)]
mod mode_tests {
    use super::TerminalModes;

    #[test]
    fn existing_version_one_numbers_decode_and_round_trip() {
        // DECCKM, bracketed paste, Kitty event types, Sixel cursor-to-right,
        // plus an unfamiliar future bit an older client should preserve.
        let json = "6442975250";
        let modes: TerminalModes = serde_json::from_str(json).unwrap();
        assert!(modes.contains(TerminalModes::APP_CURSOR));
        assert!(modes.contains(TerminalModes::BRACKETED_PASTE));
        assert!(modes.contains(TerminalModes::REPORT_EVENT_TYPES));
        assert!(modes.contains(TerminalModes::SIXEL_CURSOR_TO_THE_RIGHT));
        assert!(!modes.contains(TerminalModes::APP_KEYPAD));
        assert_eq!(serde_json::to_string(&modes).unwrap(), json);
    }
}

#[cfg(test)]
mod style_run_tests {
    use super::{Hyperlink, StyleRun};

    #[test]
    fn version_one_runs_decode_with_or_without_hyperlinks() {
        let legacy = serde_json::json!({
            "column": 5,
            "style": { "fg": { "Named": 1 }, "bg": { "Indexed": 2 }, "flags": 0 },
            "cells": [" ", "中", ""],
        });
        let mut run: StyleRun = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(run.cells, [" ", "中", ""]);
        assert!(run.hyperlink.is_none());
        assert_eq!(serde_json::to_value(&run).unwrap(), legacy);
        run.hyperlink = Some(Hyperlink {
            id: "doc".into(),
            uri: "https://example.test/guide".into(),
        });
        let mut projection = serde_json::to_value(&run).unwrap();
        assert_eq!(
            serde_json::from_value::<StyleRun>(projection.clone()).unwrap(),
            run
        );
        projection.as_object_mut().unwrap().remove("hyperlink");
        assert_eq!(projection, legacy);
    }
}

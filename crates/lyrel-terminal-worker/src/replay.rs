//! `64 KiB` chunked replay framing (`0x06` ReplayBegin -> `0x07` ReplayData -> `0x08` ReplayEnd)
//! with legacy single-frame `Restore (0x05)` fallback when `terminal_chunked_replay` is absent.

use serde::{Deserialize, Serialize};

use crate::framing::{FrameKind, ReplayBinaryFrame};
use crate::vt::VtReplaySnapshot;

/// Maximum payload bytes per `ReplayData (0x07)` chunk (`64 KiB`).
pub const REPLAY_CHUNK_BYTES: usize = 64 * 1024;

/// Capability token advertised by clients supporting `0x06`–`0x08` chunked replay.
pub const CAP_TERMINAL_CHUNKED_REPLAY: &str = "terminal_chunked_replay";

/// JSON metadata carried inside `ReplayBegin (0x06)`, wire-identical to
/// `lyrel_protocol::binary::terminal::TerminalReplayMetadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayBeginMetadata {
    /// Terminal viewport rows (`>= 1`).
    pub rows: u32,
    /// Terminal viewport columns (`>= 1`).
    pub cols: u32,
    /// Number of retained scrollback lines preceding the visible viewport.
    pub retained_history_lines: u64,
}

/// Builds the ordered sequence of binary replay frames for one snapshot.
///
/// - When `chunked == true`: emits `ReplayBegin (0x06)` -> zero or more `ReplayData (0x07)`
///   chunks each strictly `<= 64 KiB` -> `ReplayEnd (0x08)`.
/// - When `chunked == false`: emits a single legacy `Restore (0x05)` frame carrying the entire
///   ANSI restore payload.
pub fn build_replay_frames(
    terminal_slot: u32,
    replay_revision: u64,
    snapshot: &VtReplaySnapshot,
    chunked: bool,
) -> Vec<ReplayBinaryFrame> {
    if !chunked {
        return vec![ReplayBinaryFrame {
            kind: FrameKind::Restore,
            terminal_slot,
            revision: replay_revision,
            data: snapshot.payload.clone(),
        }];
    }

    let meta = ReplayBeginMetadata {
        rows: snapshot.rows.max(1),
        cols: snapshot.cols.max(1),
        retained_history_lines: snapshot.retained_history_lines,
    };
    let meta_bytes = serde_json::to_vec(&meta).unwrap_or_else(|_| b"{}".to_vec());

    let chunk_count = snapshot.payload.len().div_ceil(REPLAY_CHUNK_BYTES);
    let mut frames = Vec::with_capacity(2 + chunk_count);

    frames.push(ReplayBinaryFrame {
        kind: FrameKind::ReplayBegin,
        terminal_slot,
        revision: replay_revision,
        data: meta_bytes,
    });

    for chunk in snapshot.payload.chunks(REPLAY_CHUNK_BYTES) {
        frames.push(ReplayBinaryFrame {
            kind: FrameKind::ReplayData,
            terminal_slot,
            revision: replay_revision,
            data: chunk.to_vec(),
        });
    }

    frames.push(ReplayBinaryFrame {
        kind: FrameKind::ReplayEnd,
        terminal_slot,
        revision: replay_revision,
        data: Vec::new(),
    });

    frames
}

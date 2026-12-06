use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Position;
use crate::terminal::Terminal;

/// Persisted logical checkpoint, independent of the Holder protocol version.
pub const LOGICAL_CHECKPOINT_VERSION: u16 = 3;
pub const LOGICAL_STATE_BYTES: usize = 3 * 1024 * 1024;
pub const MEMORY_STATE_VERSION: u16 = 1;
/// Default per-terminal memory handover budget for `disk_history = false` (72 MiB:
/// covers up to 64 MiB in-memory TSP surfaces + 4 MiB Agent Inbox + grid/overhead).
pub const MEMORY_HANDOVER_BUDGET_BYTES: usize = 72 * 1024 * 1024;
/// Raw byte size per chunked Holder memory-state transfer RPC (1 MiB raw -> ~1.33 MiB Base64).
pub const MEMORY_HANDOVER_CHUNK_BYTES: usize = 1024 * 1024;
pub const COLD_INDEX_VERSION: u16 = 1;
pub const COLD_PAGE_VERSION: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStateMeta {
    pub version: u16,
    pub terminal: Terminal,
    pub through: Position,
    pub total_bytes: usize,
    pub sha256: String,
}
const MAX_PAGES: usize = 2048;
const MAX_PAGE_BYTES: u32 = 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct LogicalCheckpoint {
    pub version: u16,
    pub terminal: Terminal,
    pub through: Position,
    /// A complete Runtime state at a parser-safe cut, opaque to the Holder.
    pub state: Box<str>,
}

impl LogicalCheckpoint {
    pub fn valid_for(&self, terminal: Terminal) -> bool {
        self.version == LOGICAL_CHECKPOINT_VERSION
            && self.terminal == terminal
            && !self.state.is_empty()
            && self.state.len() <= LOGICAL_STATE_BYTES
            // The Holder JSON envelope must fit even if state requires escaping.
            && self.state.as_bytes().iter().all(|byte| *byte >= b' ')
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct RecoveryMaterial {
    pub checkpoint: Option<LogicalCheckpoint>,
    /// Retrieved only through an authenticated, writer-fenced Holder session.
    pub cold: Option<ColdIndex>,
}

/// A point in a persisted cold page or loss range, scoped by its cold index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub anchor: u64,
    pub grapheme: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ColdIndex {
    pub version: u16,
    pub terminal: Terminal,
    /// Successive atomic commits start at 1. Zero means no index was committed.
    pub generation: u64,
    /// Ordered, nonoverlapping half-open ranges. Gaps need not be adjacent.
    pub pages: Vec<ColdPage>,
    /// Old committed keys are for reads only. A writer must reserve a fresh
    /// generation before generating a key and encrypting any page.
    pub keys: Vec<ColdKey>,
    /// Quota losses known when this generation was committed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evicted: Vec<HistorySpan>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySpan {
    pub first: HistoryPoint,
    pub end: HistoryPoint,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColdKey {
    pub generation: u64,
    pub key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColdPage {
    pub id: Uuid,
    pub version: u16,
    pub first: HistoryPoint,
    pub end: HistoryPoint,
    pub rows: u16,
    pub key_generation: u64,
    /// AES-256-GCM: a nonce may be used for exactly one encryption per key.
    pub nonce: [u8; 12],
    /// Length of the immutable file including the 16-byte authentication tag.
    pub ciphertext_len: u32,
}

impl ColdPage {
    pub fn file_name(&self) -> String {
        format!("terminal-cold-{}-v{}.page", self.id.simple(), self.version)
    }

    pub fn aad(&self, terminal: Terminal) -> [u8; 116] {
        let mut bytes = [0; 116];
        bytes[..8].copy_from_slice(b"LYRELC\0\x01");
        bytes[8..24].copy_from_slice(terminal.id.as_bytes());
        bytes[24..40].copy_from_slice(terminal.generation.as_bytes());
        bytes[40..56].copy_from_slice(self.id.as_bytes());
        bytes[56..58].copy_from_slice(&self.version.to_le_bytes());
        bytes[58..66].copy_from_slice(&self.first.anchor.to_le_bytes());
        bytes[66..74].copy_from_slice(&self.first.grapheme.to_le_bytes());
        bytes[74..82].copy_from_slice(&self.end.anchor.to_le_bytes());
        bytes[82..90].copy_from_slice(&self.end.grapheme.to_le_bytes());
        bytes[90..98].copy_from_slice(&self.key_generation.to_le_bytes());
        bytes[98..110].copy_from_slice(&self.nonce);
        bytes[110..114].copy_from_slice(&self.ciphertext_len.to_le_bytes());
        bytes[114..].copy_from_slice(&self.rows.to_le_bytes());
        bytes
    }
}

impl ColdIndex {
    pub fn valid_for(&self, terminal: Terminal) -> bool {
        if self.version != COLD_INDEX_VERSION
            || self.terminal != terminal
            || self.generation == 0
            || self.pages.len() > MAX_PAGES
            || self.evicted.len() > MAX_PAGES
            || self
                .evicted
                .windows(2)
                .any(|pair| pair[0].end > pair[1].first)
            || self.evicted.iter().any(|span| {
                span.first >= span.end
                    || self
                        .pages
                        .iter()
                        .any(|page| span.first < page.end && page.first < span.end)
            })
            || self.keys.len() > self.pages.len()
            || self
                .keys
                .windows(2)
                .any(|pair| pair[0].generation >= pair[1].generation)
        {
            return false;
        }
        let mut ids = BTreeSet::new();
        let mut nonces = BTreeSet::new();
        let mut last = None;
        self.pages.iter().all(|page| {
            let ordered = last.is_none_or(|end| end <= page.first);
            last = Some(page.end);
            ordered
                && page.first < page.end
                && page.version == COLD_PAGE_VERSION
                && (1..=8192).contains(&page.rows)
                && (17..=MAX_PAGE_BYTES).contains(&page.ciphertext_len)
                && page.key_generation != 0
                && self.key(page.key_generation).is_some()
                && ids.insert(page.id)
                && nonces.insert((page.key_generation, page.nonce))
        })
    }

    pub fn key(&self, generation: u64) -> Option<&[u8; 32]> {
        let index = self
            .keys
            .binary_search_by_key(&generation, |key| key.generation)
            .ok()?;
        Some(&self.keys[index].key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_page_keeps_v1_metadata_and_authenticated_bytes() {
        let json = br#"{"id":"00000000-0000-0000-0000-000000000003","version":1,"first":{"anchor":31,"grapheme":73},"end":{"anchor":39,"grapheme":0},"rows":8,"key_generation":4,"nonce":[5,0,0,0,0,0,0,0,0,0,0,0],"ciphertext_len":67}"#;
        let page = serde_json::from_slice::<ColdPage>(json).unwrap();
        let terminal = Terminal {
            id: Uuid::from_u128(1),
            generation: Uuid::from_u128(2),
        };
        assert_eq!(serde_json::to_vec(&page).unwrap(), json);
        assert_eq!(
            &page.aad(terminal),
            b"LYRELC\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\
              \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x02\
              \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x03\
              \x01\0\x1f\0\0\0\0\0\0\0I\0\0\0\0\0\0\0\
              '\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
              \x04\0\0\0\0\0\0\0\x05\0\0\0\0\0\0\0\0\0\0\0C\0\0\0\x08\0",
        );
    }
}

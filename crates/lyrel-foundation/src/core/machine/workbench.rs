//! Versioned, opaque document layout carried independently of terminal panes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Axis, PaneNode};

pub type BlockId = Uuid;

pub const LAYOUT_RECEIPT_LIMIT: usize = 1024;
pub const LAYOUT_RECEIPT_TTL_SECONDS: u64 = 24 * 60 * 60;
pub const LAYOUT_REVISION_CONSTRAINT: &str = "layout-revision-v1";

/// The kind is open-ended. A reader need not decode the payload to write an
/// unrelated edit, and its exact bytes survive the wire and the durable file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchBlock {
    kind: String,
    raw_payload: String,
}

impl WorkbenchBlock {
    pub fn new(kind: String, raw_payload: String) -> Self {
        Self { kind, raw_payload }
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn raw_payload(&self) -> &str {
        &self.raw_payload
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchLayout {
    pub revision: u64,
    pub root: Option<PaneNode<BlockId>>,
    pub blocks: BTreeMap<BlockId, WorkbenchBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum WorkbenchLayoutOp {
    Split {
        /// Unset only when adding the first leaf.
        anchor: Option<BlockId>,
        id: BlockId,
        block: WorkbenchBlock,
        axis: Axis,
        first: bool,
    },
    Move {
        id: BlockId,
        anchor: BlockId,
        axis: Axis,
        first: bool,
    },
    Close {
        id: BlockId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchLayoutChange {
    pub op_id: Uuid,
    pub expected_layout_rev: u64,
    pub operation: WorkbenchLayoutOp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mandatory: Vec<String>,
}

/// Version 1 receipts deliberately use only a result and revision. New result
/// metadata belongs in optional envelope fields without changing these values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchResult {
    Applied,
    Stale,
    Invalid,
    IdentifierReused,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchReceipt {
    pub result: WorkbenchResult,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchLayoutSnapshot {
    pub layout: WorkbenchLayout,
    pub receipt_limit: usize,
    pub receipt_ttl_seconds: u64,
}

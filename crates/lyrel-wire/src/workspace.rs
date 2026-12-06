//! Host-owned workspace and Block layout types for Next v3 (ADR-0009).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::terminal::Terminal;

pub type WorkspaceId = Uuid;
pub type BlockId = Uuid;
pub type HostId = String;

pub const DEFAULT_SPLIT_RATIO_BPS: u16 = 5000;
pub const WORKSPACE_RECEIPT_LIMIT: usize = 1024;
pub const WORKSPACE_RECEIPT_TTL_SECONDS: u64 = 24 * 60 * 60;
pub const WORKSPACE_MAX_BLOCKS: usize = 128;

/// Cross-host block reference used when a local mixed workspace mounts a block
/// owned by a remote host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTarget {
    pub host_id: HostId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    pub block_id: BlockId,
}

/// Forward-compatible opaque block payload whose exact bytes survive unrelated
/// layout edits, wire transport, and persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownBlock {
    pub kind: String,
    pub raw_payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Terminal {
        terminal: Terminal,
    },
    Remote {
        host_id: HostId,
        target: RemoteTarget,
    },
    Unknown(UnknownBlock),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum LayoutNode {
    Leaf {
        block_id: BlockId,
    },
    Split {
        axis: Axis,
        ratio_bps: u16,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

impl LayoutNode {
    pub fn contains(&self, target: BlockId) -> bool {
        match self {
            Self::Leaf { block_id } => *block_id == target,
            Self::Split { first, second, .. } => first.contains(target) || second.contains(target),
        }
    }

    pub fn block_ids(&self) -> Vec<BlockId> {
        let mut out = Vec::new();
        self.collect_ids(&mut out);
        out
    }

    fn collect_ids(&self, out: &mut Vec<BlockId>) {
        match self {
            Self::Leaf { block_id } => out.push(*block_id),
            Self::Split { first, second, .. } => {
                first.collect_ids(out);
                second.collect_ids(out);
            }
        }
    }

    pub fn split_leaf(
        &mut self,
        anchor: BlockId,
        new_block_id: BlockId,
        axis: Axis,
        ratio_bps: u16,
        insert_first: bool,
    ) -> bool {
        match self {
            Self::Leaf { block_id } if *block_id == anchor => {
                let existing = Box::new(Self::Leaf {
                    block_id: *block_id,
                });
                let inserted = Box::new(Self::Leaf {
                    block_id: new_block_id,
                });
                let (first, second) = if insert_first {
                    (inserted, existing)
                } else {
                    (existing, inserted)
                };
                *self = Self::Split {
                    axis,
                    ratio_bps,
                    first,
                    second,
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_leaf(anchor, new_block_id, axis, ratio_bps, insert_first)
                    || second.split_leaf(anchor, new_block_id, axis, ratio_bps, insert_first)
            }
        }
    }

    /// Removes `target` from the tree.
    /// Returns `None` if `self` itself was the sole matching leaf,
    /// `Some(true)` if removed from a child split (collapsing the split),
    /// or `Some(false)` if `target` was not found.
    pub fn remove_leaf(&mut self, target: BlockId) -> Option<bool> {
        match self {
            Self::Leaf { block_id } if *block_id == target => None,
            Self::Leaf { .. } => Some(false),
            Self::Split { first, second, .. } => {
                match first.remove_leaf(target) {
                    None => {
                        let promoted = std::mem::replace(
                            second.as_mut(),
                            Self::Leaf {
                                block_id: Uuid::nil(),
                            },
                        );
                        *self = promoted;
                        return Some(true);
                    }
                    Some(true) => return Some(true),
                    Some(false) => {}
                }
                match second.remove_leaf(target) {
                    None => {
                        let promoted = std::mem::replace(
                            first.as_mut(),
                            Self::Leaf {
                                block_id: Uuid::nil(),
                            },
                        );
                        *self = promoted;
                        Some(true)
                    }
                    Some(removed) => Some(removed),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLayout {
    pub workspace_id: WorkspaceId,
    pub owner_host: HostId,
    pub layout_rev: u64,
    pub root: Option<LayoutNode>,
    pub blocks: BTreeMap<BlockId, Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub workspace_id: WorkspaceId,
    pub owner_host: HostId,
    pub layout_rev: u64,
    pub block_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkspaceOp {
    SplitBlock {
        /// `None` only when inserting the first root Block into an empty workspace.
        anchor: Option<BlockId>,
        new_block_id: BlockId,
        block: Block,
        axis: Axis,
        first: bool,
    },
    MoveBlock {
        block_id: BlockId,
        anchor: BlockId,
        axis: Axis,
        first: bool,
    },
    CloseBlockLeaf {
        block_id: BlockId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMutation {
    pub workspace_id: WorkspaceId,
    pub op_id: Uuid,
    pub expected_layout_rev: u64,
    pub operation: WorkspaceOp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReceiptOutcome {
    Applied,
    Conflict { current_layout_rev: u64 },
    Invalid { reason: String },
    OpIdReused,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpReceipt {
    pub op_id: Uuid,
    pub workspace_id: WorkspaceId,
    pub outcome: ReceiptOutcome,
    pub layout_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WorkspaceRequest {
    List,
    Snapshot {
        workspace_id: WorkspaceId,
    },
    Mutate {
        mutation: WorkspaceMutation,
    },
    GetReceipt {
        workspace_id: WorkspaceId,
        op_id: Uuid,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceResponse {
    Listed { workspaces: Vec<WorkspaceSummary> },
    Snapshot { layout: WorkspaceLayout },
    Receipt { receipt: OpReceipt },
    ReceiptLookup { receipt: Option<OpReceipt> },
}

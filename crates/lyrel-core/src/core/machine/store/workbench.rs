use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::MachineStore;
use crate::core::machine::workbench::{
    LAYOUT_RECEIPT_LIMIT, LAYOUT_RECEIPT_TTL_SECONDS, LAYOUT_REVISION_CONSTRAINT, WorkbenchLayout,
    WorkbenchLayoutChange, WorkbenchLayoutOp, WorkbenchLayoutSnapshot, WorkbenchReceipt,
    WorkbenchResult,
};
use crate::core::machine::{LayoutDelta, PaneNode, SubscriberId, unix_now};
use crate::core::session::WorkspaceId;

const FORMAT_V1: u32 = 1;
const FORMAT_V2: u32 = 2;

#[derive(Deserialize, Serialize)]
struct StoredLayout {
    format: u32,
    /// Revision 2 binds the layout and its receipt ledger to this workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<WorkspaceId>,
    layout: WorkbenchLayout,
    receipts: VecDeque<StoredReceipt>,
    /// A tombstone contains no result. Retaining the operation binding keeps a
    /// retry from becoming a fresh mutation when the receipt has expired.
    seen: BTreeMap<String, [u8; 32]>,
}

impl Default for StoredLayout {
    fn default() -> Self {
        Self {
            format: FORMAT_V1,
            workspace: None,
            layout: WorkbenchLayout::default(),
            receipts: VecDeque::new(),
            seen: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct StoredReceipt {
    key: String,
    at: u64,
    receipt: WorkbenchReceipt,
}

impl MachineStore {
    fn workbench_path(&self, workspace: WorkspaceId) -> PathBuf {
        self.path
            .with_file_name(format!("workbench-{workspace}.json"))
    }

    fn read_workbench(&self, workspace: WorkspaceId) -> io::Result<StoredLayout> {
        self.workspace(workspace)?;
        let path = self.workbench_path(workspace);
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(StoredLayout::default());
            }
            Err(error) => return Err(error),
        };
        let stored: StoredLayout = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        match (stored.format, stored.workspace) {
            (FORMAT_V1, None) => (),
            (FORMAT_V2, Some(id)) if id == workspace => (),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "unsupported workbench layout format or mismatching workspace identity",
                ));
            }
        }
        Ok(stored)
    }

    pub fn workbench_layout(&self, workspace: WorkspaceId) -> io::Result<WorkbenchLayoutSnapshot> {
        Ok(WorkbenchLayoutSnapshot {
            layout: self.read_workbench(workspace)?.layout,
            receipt_limit: LAYOUT_RECEIPT_LIMIT,
            receipt_ttl_seconds: LAYOUT_RECEIPT_TTL_SECONDS,
        })
    }

    pub fn change_workbench_layout(
        &self,
        workspace: WorkspaceId,
        client_token: &str,
        change: WorkbenchLayoutChange,
        origin: Option<SubscriberId>,
    ) -> io::Result<WorkbenchReceipt> {
        self.change_workbench_layout_at(workspace, client_token, change, origin, unix_now())
    }

    fn change_workbench_layout_at(
        &self,
        workspace: WorkspaceId,
        client_token: &str,
        change: WorkbenchLayoutChange,
        origin: Option<SubscriberId>,
        now: u64,
    ) -> io::Result<WorkbenchReceipt> {
        if client_token.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "workbench layout edits require a stable client identity",
            ));
        }
        let key = receipt_key(client_token, change.op_id);
        let binding = Sha256::digest(serde_json::to_vec(&change).map_err(io::Error::other)?).into();
        let _order = self.notify_order.lock().unwrap_or_else(|e| e.into_inner());
        let mut stored = self.read_workbench(workspace)?;
        stored
            .receipts
            .retain(|entry| now.saturating_sub(entry.at) < LAYOUT_RECEIPT_TTL_SECONDS);
        if let Some(previous) = stored.seen.get(&key) {
            if previous != &binding {
                return Ok(WorkbenchReceipt {
                    result: WorkbenchResult::IdentifierReused,
                    revision: stored.layout.revision,
                });
            }
            return Ok(stored
                .receipts
                .iter()
                .find(|entry| entry.key == key)
                .map_or(
                    WorkbenchReceipt {
                        result: WorkbenchResult::Unknown,
                        revision: stored.layout.revision,
                    },
                    |entry| entry.receipt,
                ));
        }
        if let Some(constraint) = change
            .mandatory
            .iter()
            .find(|c| c.as_str() != LAYOUT_REVISION_CONSTRAINT)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported mandatory workbench write constraint: {constraint}"),
            ));
        }
        let result = if change.expected_layout_rev != stored.layout.revision {
            WorkbenchResult::Stale
        } else if apply(&mut stored.layout, change.operation) {
            stored.layout.revision = stored
                .layout
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("workbench layout revision exhausted"))?;
            WorkbenchResult::Applied
        } else {
            WorkbenchResult::Invalid
        };
        let receipt = WorkbenchReceipt {
            result,
            revision: stored.layout.revision,
        };
        stored.seen.insert(key.clone(), binding);
        stored.receipts.push_back(StoredReceipt {
            key,
            at: now,
            receipt,
        });
        while stored.receipts.len() > LAYOUT_RECEIPT_LIMIT {
            stored.receipts.pop_front();
        }
        (stored.format, stored.workspace) = if cfg!(feature = "next-format-v2") {
            (FORMAT_V2, Some(workspace))
        } else {
            (FORMAT_V1, None)
        };
        let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
        crate::core::config::write_atomic_private(&self.workbench_path(workspace), &bytes)?;
        if result == WorkbenchResult::Applied {
            self.notify_all(&[(workspace, LayoutDelta::WorkbenchChanged)], origin);
        }
        Ok(receipt)
    }
}

fn receipt_key(client_token: &str, operation: Uuid) -> String {
    let mut digest = Sha256::new();
    digest.update(operation.as_bytes());
    digest.update(client_token.as_bytes());
    use std::fmt::Write as _;
    let mut key = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(&mut key, "{byte:02x}").expect("writing to String cannot fail");
    }
    key
}

fn apply(layout: &mut WorkbenchLayout, operation: WorkbenchLayoutOp) -> bool {
    match operation {
        WorkbenchLayoutOp::Split {
            anchor,
            id,
            block,
            axis,
            first,
        } => {
            if layout.blocks.contains_key(&id) || layout.blocks.len() >= 128 {
                return false;
            }
            match (anchor, &mut layout.root) {
                (None, None) => layout.root = Some(PaneNode::Leaf { pane: id }),
                (Some(anchor), Some(root)) => {
                    if !root.split_leaf(anchor, id, axis, 0.5, first) {
                        return false;
                    }
                }
                _ => return false,
            }
            layout.blocks.insert(id, block);
        }
        WorkbenchLayoutOp::Move {
            id,
            anchor,
            axis,
            first,
        } => {
            let Some(root) = &mut layout.root else {
                return false;
            };
            if id == anchor || !root.contains(id) || !root.contains(anchor) {
                return false;
            }
            root.remove_leaf(id);
            root.split_leaf(anchor, id, axis, 0.5, first);
        }
        WorkbenchLayoutOp::Close { id } => {
            let Some(root) = &mut layout.root else {
                return false;
            };
            match root.remove_leaf(id) {
                Some(false) => return false,
                Some(true) => {}
                None => layout.root = None,
            }
            layout.blocks.remove(&id);
        }
    }
    true
}

#[cfg(test)]
mod tests;

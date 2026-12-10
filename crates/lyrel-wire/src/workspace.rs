//! Host-owned workspace and Block layout types for Lyrel runtime (ADR-0009).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::terminal::Terminal;

pub type WorkspaceId = Uuid;
pub type BlockId = Uuid;
pub type HostId = String;

pub const DEFAULT_SPLIT_RATIO_BPS: u16 = 5000;
pub const WORKSPACE_RECEIPT_LIMIT: usize = 1024;
pub const WORKSPACE_RECEIPT_TTL_SECONDS: u64 = 24 * 60 * 60;
pub const WORKSPACE_MAX_BLOCKS: usize = 128;
/// Recently closed Block ids kept as a bounded replay guard so retired ids can
/// eventually be recycled without allowing immediate resurrection (#652).
pub const WORKSPACE_CLOSED_TOMBSTONE_LIMIT: usize = 1024;

pub const BLOCK_KIND_DIFF: &str = "core.diff";
pub const BLOCK_KIND_CODE: &str = "core.code";
pub const BLOCK_KIND_MARKDOWN: &str = "core.markdown";
pub const BLOCK_KIND_DOCUMENT: &str = "core.document";
pub const BLOCK_KIND_WEBVIEW: &str = "core.webview";
pub const BLOCK_KIND_PLUGIN: &str = "plugin";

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

/// Typed `core.diff` multimodal block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub staged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_oid: Option<String>,
    #[serde(default)]
    pub block_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_text: Option<String>,
}

impl DiffBlock {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            host_id: None,
            path: path.into(),
            title: None,
            staged: false,
            base_oid: None,
            block_rev: 0,
            original_text: None,
            modified_text: None,
        }
    }

    pub fn set_path(&mut self, path: impl Into<String>) {
        self.path = path.into();
    }

    pub fn set_staged(&mut self, staged: bool) {
        self.staged = staged;
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

/// Typed `core.code` multimodal block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub block_rev: u64,
}

impl CodeBlock {
    pub fn new(path: Option<String>) -> Self {
        Self {
            host_id: None,
            path,
            title: None,
            language: None,
            read_only: false,
            block_rev: 0,
        }
    }

    pub fn set_path(&mut self, path: Option<String>) {
        self.path = path;
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

/// Typed `core.markdown` multimodal block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub block_rev: u64,
}

impl MarkdownBlock {
    pub fn new(path: Option<String>) -> Self {
        Self {
            host_id: None,
            path,
            title: None,
            content: None,
            read_only: false,
            block_rev: 0,
        }
    }

    pub fn set_path(&mut self, path: Option<String>) {
        self.path = path;
    }

    pub fn set_content(&mut self, content: Option<String>) {
        self.content = content;
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

/// Typed `core.document` multimodal block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default)]
    pub block_rev: u64,
}

impl DocumentBlock {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            host_id: None,
            path: path.into(),
            title: None,
            mime: None,
            block_rev: 0,
        }
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

/// Typed `core.webview` multimodal block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebviewBlock {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    #[serde(default)]
    pub block_rev: u64,
}

impl WebviewBlock {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            title: None,
            host_id: None,
            block_rev: 0,
        }
    }

    pub fn set_url(&mut self, url: impl Into<String>) {
        self.url = url.into();
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

/// Typed programmable `plugin` block emitted by `host.luau` and rendered via
/// `SAFE_KINDS`-constrained TSP node trees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBlock {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub block_rev: u64,
    #[serde(default)]
    pub tsp_nodes: Vec<serde_json::Value>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl PluginBlock {
    pub fn new(
        plugin_id: impl Into<String>,
        plugin_kind: impl Into<String>,
        title: impl Into<String>,
        tsp_nodes: Vec<serde_json::Value>,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            plugin_kind: plugin_kind.into(),
            title: title.into(),
            block_rev: 0,
            tsp_nodes,
            payload,
        }
    }

    pub fn set_tsp_nodes(&mut self, nodes: Vec<serde_json::Value>) {
        self.tsp_nodes = nodes;
    }

    pub fn set_payload(&mut self, payload: serde_json::Value) {
        self.payload = payload;
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        self.block_rev = rev;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Terminal {
        terminal: Terminal,
    },
    Remote {
        host_id: HostId,
        target: RemoteTarget,
    },
    Diff(DiffBlock),
    Code(CodeBlock),
    Markdown(MarkdownBlock),
    Document(DocumentBlock),
    Webview(WebviewBlock),
    Plugin(PluginBlock),
    Unknown(UnknownBlock),
}

impl Block {
    pub fn kind_name(&self) -> &str {
        match self {
            Self::Terminal { .. } => "terminal",
            Self::Remote { .. } => "remote",
            Self::Diff(_) => BLOCK_KIND_DIFF,
            Self::Code(_) => BLOCK_KIND_CODE,
            Self::Markdown(_) => BLOCK_KIND_MARKDOWN,
            Self::Document(_) => BLOCK_KIND_DOCUMENT,
            Self::Webview(_) => BLOCK_KIND_WEBVIEW,
            Self::Plugin(_) => BLOCK_KIND_PLUGIN,
            Self::Unknown(u) => u.kind.as_str(),
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal { .. })
    }

    pub fn block_rev(&self) -> u64 {
        match self {
            Self::Terminal { .. } | Self::Remote { .. } | Self::Unknown(_) => 0,
            Self::Diff(b) => b.block_rev,
            Self::Code(b) => b.block_rev,
            Self::Markdown(b) => b.block_rev,
            Self::Document(b) => b.block_rev,
            Self::Webview(b) => b.block_rev,
            Self::Plugin(b) => b.block_rev,
        }
    }

    pub fn set_block_rev(&mut self, rev: u64) {
        match self {
            Self::Diff(b) => b.set_block_rev(rev),
            Self::Code(b) => b.set_block_rev(rev),
            Self::Markdown(b) => b.set_block_rev(rev),
            Self::Document(b) => b.set_block_rev(rev),
            Self::Webview(b) => b.set_block_rev(rev),
            Self::Plugin(b) => b.set_block_rev(rev),
            Self::Terminal { .. } | Self::Remote { .. } | Self::Unknown(_) => {}
        }
    }
}

impl<'de> Deserialize<'de> for Block {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(tag) = value.get("type").and_then(serde_json::Value::as_str) else {
            return Err(serde::de::Error::missing_field("type"));
        };
        match tag {
            "terminal" => {
                #[derive(Deserialize)]
                struct Helper {
                    terminal: Terminal,
                }
                let helper: Helper =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::Terminal {
                    terminal: helper.terminal,
                })
            }
            "remote" => {
                #[derive(Deserialize)]
                struct Helper {
                    host_id: HostId,
                    target: RemoteTarget,
                }
                let helper: Helper =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::Remote {
                    host_id: helper.host_id,
                    target: helper.target,
                })
            }
            "diff" => serde_json::from_value(value)
                .map(Self::Diff)
                .map_err(serde::de::Error::custom),
            "code" => serde_json::from_value(value)
                .map(Self::Code)
                .map_err(serde::de::Error::custom),
            "markdown" => serde_json::from_value(value)
                .map(Self::Markdown)
                .map_err(serde::de::Error::custom),
            "document" => serde_json::from_value(value)
                .map(Self::Document)
                .map_err(serde::de::Error::custom),
            "webview" => serde_json::from_value(value)
                .map(Self::Webview)
                .map_err(serde::de::Error::custom),
            "plugin" => serde_json::from_value(value)
                .map(Self::Plugin)
                .map_err(serde::de::Error::custom),
            "unknown" => serde_json::from_value(value)
                .map(Self::Unknown)
                .map_err(serde::de::Error::custom),
            other => {
                let kind = other.to_owned();
                let raw_payload =
                    serde_json::to_string(&value).map_err(serde::de::Error::custom)?;
                Ok(Self::Unknown(UnknownBlock { kind, raw_payload }))
            }
        }
    }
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

    /// Updates `ratio_bps` on the `Split` node addressed by `path` (`false` = `first`,
    /// `true` = `second`). Returns `false` if the path does not reach a `Split`.
    pub fn set_split_ratio(&mut self, path: &[bool], ratio_bps: u16) -> bool {
        match (self, path.split_first()) {
            (Self::Split { ratio_bps: cur, .. }, None) => {
                *cur = ratio_bps.clamp(1500, 8500);
                true
            }
            (Self::Split { first, second, .. }, Some((&go_second, rest))) => {
                if go_second {
                    second.set_split_ratio(rest, ratio_bps)
                } else {
                    first.set_split_ratio(rest, ratio_bps)
                }
            }
            _ => false,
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
    /// Optimistically update a non-terminal Block's payload/state (`Code`, `Diff`,
    /// `Markdown`, `Document`, `Webview`, `Plugin`) with optional `expected_block_rev`
    /// CAS guard for multi-client roaming concurrency (ADR-0013).
    UpdateBlock {
        block_id: BlockId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_block_rev: Option<u64>,
        block: Block,
    },
    /// Update the split ratio (`1500..=8500` basis points) of the `LayoutNode::Split`
    /// addressed by `path` (`false` = `first`, `true` = `second`).
    ResizeSplit {
        path: Vec<bool>,
        ratio_bps: u16,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multimodal_and_plugin_blocks_serialize_as_flat_tagged_enum() {
        let cases: Vec<(Block, &str, &str)> = vec![
            (
                Block::Diff(DiffBlock::new("src/lib.rs")),
                "diff",
                BLOCK_KIND_DIFF,
            ),
            (
                Block::Code(CodeBlock::new(Some("src/main.rs".into()))),
                "code",
                BLOCK_KIND_CODE,
            ),
            (
                Block::Markdown(MarkdownBlock::new(Some("README.md".into()))),
                "markdown",
                BLOCK_KIND_MARKDOWN,
            ),
            (
                Block::Document(DocumentBlock::new("docs/arch.pdf")),
                "document",
                BLOCK_KIND_DOCUMENT,
            ),
            (
                Block::Webview(WebviewBlock::new("https://example.com")),
                "webview",
                BLOCK_KIND_WEBVIEW,
            ),
            (
                Block::Plugin(PluginBlock::new(
                    "demo-plugin",
                    "status_card",
                    "Status",
                    vec![json!({"id": "t1", "k": "text", "p": {"text": "ok"}})],
                    json!({"count": 1}),
                )),
                "plugin",
                BLOCK_KIND_PLUGIN,
            ),
        ];

        for (block, expected_tag, expected_kind) in cases {
            let encoded = serde_json::to_value(&block).expect("serialize block");
            assert_eq!(encoded["type"], expected_tag);
            assert!(
                encoded.get("raw_payload").is_none(),
                "flat block must not carry double-escaped raw_payload: {encoded}"
            );

            let roundtripped: Block = serde_json::from_value(encoded).expect("deserialize block");
            assert_eq!(roundtripped, block);
            assert_eq!(roundtripped.kind_name(), expected_kind);
        }
    }

    #[test]
    fn mutating_flat_block_fields_roundtrips_cleanly() {
        let mut diff = DiffBlock::new("src/lib.rs");
        diff.staged = true;
        let block = Block::Diff(diff);
        let encoded = serde_json::to_value(&block).expect("encode diff block");
        assert_eq!(encoded["type"], "diff");
        assert_eq!(encoded["path"], "src/lib.rs");
        assert_eq!(encoded["staged"], true);

        let mut mutated = block;
        if let Block::Diff(d) = &mut mutated {
            d.set_path("src/other.rs");
            d.set_staged(false);
        }
        let mutated_json = serde_json::to_value(&mutated).expect("re-encode mutated diff");
        assert_eq!(mutated_json["type"], "diff");
        assert_eq!(mutated_json["path"], "src/other.rs");
        assert_eq!(mutated_json["staged"], false);

        let reparsed: Block = serde_json::from_value(mutated_json).expect("reparse mutated block");
        assert_eq!(reparsed, mutated);
    }

    #[test]
    fn catch_all_deserialize_preserves_unknown_and_future_types() {
        // 1. Explicit `type: "unknown"` block round-trips without data loss.
        let future_kind = json!({
            "type": "unknown",
            "kind": "future.canvas",
            "raw_payload": "{\"nodes\":[1,2]}",
        });
        let decoded: Block =
            serde_json::from_value(future_kind.clone()).expect("decode future kind");
        assert_eq!(
            decoded,
            Block::Unknown(UnknownBlock {
                kind: "future.canvas".into(),
                raw_payload: "{\"nodes\":[1,2]}".into(),
            })
        );
        assert_eq!(serde_json::to_value(&decoded).unwrap(), future_kind);

        // 2. Future top-level `type` tag falls back to Block::Unknown without failing.
        let future_tag = json!({
            "type": "future_v2_block",
            "custom": "value",
        });
        let decoded_tag: Block =
            serde_json::from_value(future_tag).expect("decode future type tag");
        match decoded_tag {
            Block::Unknown(u) => {
                assert_eq!(u.kind, "future_v2_block");
                assert!(u.raw_payload.contains("future_v2_block"));
                assert!(u.raw_payload.contains("value"));
            }
            other => panic!("expected Block::Unknown fallback, got {other:?}"),
        }
    }

    #[test]
    fn untitled_code_block_omits_path_and_roundtrips_after_save() {
        let mut code = CodeBlock::new(None);
        code.title = Some("Untitled-1".into());
        let untitled = Block::Code(code);
        let encoded = serde_json::to_value(&untitled).expect("encode untitled code block");
        assert_eq!(encoded["type"], "code");
        assert!(
            encoded.get("path").is_none(),
            "untitled CodeBlock must omit path in wire JSON: {encoded}"
        );
        let decoded: Block = serde_json::from_value(encoded).expect("decode untitled code block");
        assert_eq!(decoded, untitled);

        let mut saved = decoded;
        if let Block::Code(ref mut c) = saved {
            c.set_path(Some("src/new_file.rs".into()));
            c.set_block_rev(1);
        }
        let saved_json = serde_json::to_value(&saved).expect("encode saved code block");
        assert_eq!(saved_json["path"], "src/new_file.rs");
        assert_eq!(
            serde_json::from_value::<Block>(saved_json).expect("decode saved code block"),
            saved
        );
    }
}

use serde::{Deserialize, Serialize};

/// Version of the structured text diff wire format.
pub const STRUCTURED_DIFF_VERSION: u32 = 1;

/// Controls painting only. Matching and change magnitude are preset-independent.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaintingPreset {
    #[default]
    Minimal,
    Full,
}

/// Half-open byte interval in one of the decoded UTF-8 inputs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ByteRange {
    pub start: usize,
    pub end: usize,
}

/// File-level classification, calculated independently of painting.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeMagnitude {
    Unchanged,
    LineEndingOnly,
    WhitespaceOnly,
    CommentOnly,
    FormattingOnly,
    MoveOnly,
    Edited,
}

/// The same shape is used on both sides, so a Move can be followed in either direction.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DiffSide {
    pub range: ByteRange,
    /// The nearest declaration's header in this version, if there is one.
    pub declaration: Option<ByteRange>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiffOperation {
    Insert { new: DiffSide },
    Delete { old: DiffSide },
    Update { old: DiffSide, new: DiffSide },
    Move { old: DiffSide, new: DiffSide },
}

/// Structured comparison of two versions of one decoded text file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StructuredDiff {
    pub version: u32,
    pub language: String,
    /// Original encoding labels in old/new order, when compared from bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<[String; 2]>,
    pub preset: PaintingPreset,
    pub magnitude: ChangeMagnitude,
    /// Work exceeded the structural or residual budgets and used bounded alignment.
    pub large_residual: bool,
    /// New-side operations in byte order, followed by old-only deletions in byte order.
    /// Move ranges describe entire relocated nodes and can contain paintable edits.
    pub operations: Vec<DiffOperation>,
}

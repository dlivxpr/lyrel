//! Versioned, recursive content comparison for desktop consumers.

mod archive;
mod font;
mod pdf;

use serde::{Deserialize, Serialize};

use crate::StructuredDiff;
use crate::picture::animation::{Animation, compare_animations};
use crate::picture::{Picture, PictureError, PictureMagnitude, compare_rasters};

pub const CONTENT_CONTAINER_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "comparison", rename_all = "snake_case")]
pub enum ContentDiff {
    Code(Box<ContentCode>),
    Picture(Box<Picture>),
    Animation(Box<Animation>),
    Container(Box<ContentContainer>),
    Binary(MemberSizes),
    Notice(ContentNotice),
}

/// The decoded text and its operation ranges travel together so a nested
/// member can be inspected without retaining or reopening the outer archive.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ContentCode {
    pub before: String,
    pub after: String,
    pub diff: StructuredDiff,
    pub minimal: StructuredDiff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg_failure: Option<crate::svg::SvgVisualFailure>,
    /// The rendered half of a dual SVG member: markup and pixels together,
    /// exactly like a top-level SVG comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg_visual: Option<Box<crate::picture::Picture>>,
}

impl ContentCode {
    pub fn new(
        before: String,
        after: String,
        minimal: StructuredDiff,
        diff: StructuredDiff,
    ) -> Self {
        Self {
            before,
            after,
            minimal,
            diff,
            svg_failure: None,
            svg_visual: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct MemberSizes {
    pub before: Option<usize>,
    pub after: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentNotice {
    UnknownBinary,
    OverBudget,
    DecodeFailed,
    IncompatibleSides,
    PdfLocked,
    PdfInvalid,
    PdfPageLimit,
    PdfRenderLimit,
    PdfPageUnavailable,
    ArchiveInvalid,
    ArchiveUnsafePath,
    ArchiveUnsupportedEntry,
    ArchiveDuplicatePath,
    ArchiveMemberLimit,
    ArchiveCountLimit,
    ArchiveBytesLimit,
    ArchiveDepthLimit,
    ArchivePreviewLimit,
    FontInvalid,
    FontGlyphLimit,
    FontGlyphUnavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    Added,
    Deleted,
    Modified,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "magnitude", rename_all = "snake_case")]
pub enum MemberMagnitude {
    Code(crate::ChangeMagnitude),
    Picture(PictureMagnitude),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ContentMember {
    /// Stable member identity within this container (for example a full path).
    pub id: String,
    pub status: MemberStatus,
    pub magnitude: Option<MemberMagnitude>,
    pub content: ContentDiff,
}

impl ContentMember {
    pub fn new(id: String, status: MemberStatus, content: ContentDiff) -> Self {
        let magnitude = match &content {
            ContentDiff::Picture(picture) => Some(MemberMagnitude::Picture(picture.magnitude())),
            ContentDiff::Animation(animation) => {
                Some(MemberMagnitude::Picture(animation.magnitude()))
            }
            ContentDiff::Code(code) => Some(MemberMagnitude::Code(code.diff.magnitude)),
            ContentDiff::Container(container) => container.magnitude,
            ContentDiff::Binary(_) => Some(MemberMagnitude::Code(crate::ChangeMagnitude::Edited)),
            ContentDiff::Notice(_) => None,
        };
        Self {
            id,
            status,
            magnitude,
            content,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    #[default]
    Members,
    Pdf,
    Archive,
    Font,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ContentContainer {
    pub version: u32,
    #[serde(default)]
    pub kind: ContainerKind,
    /// Added, deleted or modified members only.
    pub members: Vec<ContentMember>,
    pub unchanged: usize,
    pub magnitude: Option<MemberMagnitude>,
    /// A bounded comparison may report how its inventory was incomplete.
    pub notices: Vec<ContentNotice>,
}

impl ContentContainer {
    pub fn new(members: Vec<ContentMember>, unchanged: usize) -> Self {
        Self {
            version: CONTENT_CONTAINER_VERSION,
            kind: ContainerKind::default(),
            members,
            unchanged,
            magnitude: None,
            notices: Vec::new(),
        }
    }

    pub fn with_kind(mut self, kind: ContainerKind) -> Self {
        self.kind = kind;
        self
    }
}

/// Routes signature-identified non-text pairs before any text decoder runs.
/// `None` hands bytes back to the caller for its normal text/binary detection.
pub fn compare_non_text(before: &[u8], after: &[u8]) -> Option<ContentDiff> {
    if let Some(container) = archive::compare(before, after) {
        return Some(ContentDiff::Container(Box::new(container)));
    }
    if pdf::is_pdf(before) || pdf::is_pdf(after) {
        return Some(ContentDiff::Container(Box::new(pdf::compare(
            before, after,
        ))));
    }
    if font::is_font(before) || font::is_font(after) {
        return Some(ContentDiff::Container(Box::new(font::compare(
            before, after,
        ))));
    }
    compare_pictures(before, after)
}

/// Magic-byte check without decoding: would these bytes route to a non-text
/// comparison? Lets a caller that read with a text budget decide whether a
/// larger non-text read is warranted.
pub fn routes_non_text(bytes: &[u8]) -> bool {
    archive::detect(bytes).is_some()
        || pdf::is_pdf(bytes)
        || font::is_font(bytes)
        || crate::picture::raster_format(bytes).is_some()
}

fn compare_pictures(before: &[u8], after: &[u8]) -> Option<ContentDiff> {
    let result = compare_animations(before, after).and_then(|animation| match animation {
        Some(animation) => Ok(Some(ContentDiff::Animation(Box::new(animation)))),
        None => compare_rasters(before, after)
            .map(|picture| picture.map(|picture| ContentDiff::Picture(Box::new(picture)))),
    });
    result.unwrap_or_else(|error| {
        Some(ContentDiff::Notice(match error {
            PictureError::OverBudget => ContentNotice::OverBudget,
            PictureError::DecodeFailed | PictureError::MissingSides => ContentNotice::DecodeFailed,
            PictureError::IncompatibleSides => ContentNotice::IncompatibleSides,
        }))
    })
}

/// Like [compare_non_text], transferring the underlying buffers to the PDF
/// parser when needed. A text fallback keeps both buffers.
pub fn compare_non_text_owned(before: &mut Vec<u8>, after: &mut Vec<u8>) -> Option<ContentDiff> {
    if pdf::is_pdf(before) || pdf::is_pdf(after) {
        return Some(ContentDiff::Container(Box::new(pdf::compare(
            std::mem::take(before),
            std::mem::take(after),
        ))));
    }
    compare_non_text(before, after)
}

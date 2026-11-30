//! Versioned, recursive content comparison for desktop consumers.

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
}

impl ContentCode {
    pub fn new(before: String, after: String, diff: StructuredDiff) -> Self {
        Self {
            before,
            after,
            diff,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentNotice {
    UnknownBinary,
    OverBudget,
    DecodeFailed,
    IncompatibleSides,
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ContentContainer {
    pub version: u32,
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
            members,
            unchanged,
            magnitude: None,
            notices: Vec::new(),
        }
    }
}

/// Routes signature-identified non-text pairs before any text decoder runs.
/// `None` hands bytes back to the caller for its normal text/binary detection.
pub fn compare_non_text(before: &[u8], after: &[u8]) -> Option<ContentDiff> {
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

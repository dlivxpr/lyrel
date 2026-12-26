//! Wire decoding error taxonomy and list-level unknown-variant pruning.
//!
//! Core domain enums stay closed so downstream `match` blocks remain exhaustive.
//! List fields use [`SkipUnknownVec`] to drop unrecognized variant elements while
//! rejecting malformed known variants and missing discriminator tags.

use std::fmt;
use std::ops::Deref;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// One segment of a JSON wire path reported with decode errors or skipped elements.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WirePathSegment {
    /// Object property key.
    Field(String),
    /// Array element index.
    Index(usize),
}

/// Ordered path locating a skipped element or decoding error inside a wire payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WirePath(Vec<WirePathSegment>);

impl WirePath {
    /// Creates an empty root path.
    pub const fn root() -> Self {
        Self(Vec::new())
    }

    /// Creates a path pointing at a single array index.
    pub fn from_index(index: usize) -> Self {
        Self(vec![WirePathSegment::Index(index)])
    }

    /// Returns a new path with an appended segment.
    pub fn join(&self, segment: WirePathSegment) -> Self {
        let mut segments = self.0.clone();
        segments.push(segment);
        Self(segments)
    }

    /// Returns the path segments in outer-to-inner order.
    pub fn segments(&self) -> &[WirePathSegment] {
        &self.0
    }
}

impl fmt::Display for WirePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("$");
        }
        for segment in &self.0 {
            match segment {
                WirePathSegment::Field(name) => write!(f, ".{name}")?,
                WirePathSegment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// Wire decoding error distinguishing forward-compatible unknown tags from structural corruption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireDecodeError {
    /// The discriminator tag or enum value is valid in shape but unknown to this reader.
    UnknownVariant {
        /// The unrecognized tag value sent by a newer peer.
        tag: String,
        /// Optional path where the unknown variant occurred.
        path: Option<WirePath>,
    },
    /// Invalid JSON, missing/invalid discriminator tag, or a known variant failing validation.
    Malformed {
        /// Human-readable reason explaining why decoding failed.
        message: String,
        /// Optional path where the malformed data occurred.
        path: Option<WirePath>,
    },
}

impl WireDecodeError {
    /// Constructs an [`WireDecodeError::UnknownVariant`] without a path.
    pub fn unknown_variant(tag: impl Into<String>) -> Self {
        Self::UnknownVariant {
            tag: tag.into(),
            path: None,
        }
    }

    /// Constructs a [`WireDecodeError::Malformed`] without a path.
    pub fn malformed(message: impl Into<String>) -> Self {
        Self::Malformed {
            message: message.into(),
            path: None,
        }
    }

    /// Attaches a path if one is not already present.
    pub fn with_path(mut self, target_path: WirePath) -> Self {
        match &mut self {
            Self::UnknownVariant { path, .. } | Self::Malformed { path, .. } => {
                if path.is_none() {
                    *path = Some(target_path);
                }
            }
        }
        self
    }

    /// Returns `true` when this error represents an unrecognized newer variant.
    pub const fn is_unknown_variant(&self) -> bool {
        matches!(self, Self::UnknownVariant { .. })
    }

    /// Returns `true` when this error represents structurally invalid or corrupt input.
    pub const fn is_malformed(&self) -> bool {
        matches!(self, Self::Malformed { .. })
    }
}

impl fmt::Display for WireDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownVariant { tag, path: Some(p) } => {
                write!(f, "unknown wire variant '{tag}' at {p}")
            }
            Self::UnknownVariant { tag, path: None } => {
                write!(f, "unknown wire variant '{tag}'")
            }
            Self::Malformed {
                message,
                path: Some(p),
            } => write!(f, "malformed wire payload at {p}: {message}"),
            Self::Malformed {
                message,
                path: None,
            } => write!(f, "malformed wire payload: {message}"),
        }
    }
}

impl std::error::Error for WireDecodeError {}

/// Wire-aware decoder able to distinguish unknown variants from malformed payloads.
pub trait WireDeserialize: Sized {
    /// Decodes a JSON value, returning [`WireDecodeError::UnknownVariant`] for unrecognized tags
    /// and [`WireDecodeError::Malformed`] for structural errors.
    fn deserialize_wire(value: Value) -> Result<Self, WireDecodeError>;
}

/// Decodes a JSON text frame using [`WireDeserialize`].
pub fn decode_wire_json<T: WireDeserialize>(raw_json: &str) -> Result<T, WireDecodeError> {
    let value: Value = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    T::deserialize_wire(value)
}

/// Metadata recorded for each list element skipped by [`SkipUnknownVec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedItem {
    /// Zero-based index of the skipped element in the original wire array.
    pub index: usize,
    /// Unrecognized variant tag, if present.
    pub tag: Option<String>,
    /// Path relative to the enclosing list.
    pub path: WirePath,
}

/// A list wrapper that skips unrecognized variant elements during deserialization
/// while failing the entire decode if any known variant is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipUnknownVec<T> {
    items: Vec<T>,
    skipped: Vec<SkippedItem>,
}

impl<T> Default for SkipUnknownVec<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            skipped: Vec::new(),
        }
    }
}

impl<T> SkipUnknownVec<T> {
    /// Wraps already-decoded items with no skipped entries.
    pub fn from_items(items: Vec<T>) -> Self {
        Self {
            items,
            skipped: Vec::new(),
        }
    }

    /// Returns the successfully decoded items in original order.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Consumes the wrapper and returns the kept items.
    pub fn into_items(self) -> Vec<T> {
        self.items
    }

    /// Returns metadata for all elements skipped due to unknown variant tags.
    pub fn skipped(&self) -> &[SkippedItem] {
        &self.skipped
    }
}

impl<T> From<Vec<T>> for SkipUnknownVec<T> {
    fn from(items: Vec<T>) -> Self {
        Self::from_items(items)
    }
}

impl<T> Deref for SkipUnknownVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl<T: Serialize> Serialize for SkipUnknownVec<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.items.serialize(serializer)
    }
}

impl<'de, T: WireDeserialize> Deserialize<'de> for SkipUnknownVec<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw_items = Vec::<Value>::deserialize(deserializer)?;
        let mut items = Vec::with_capacity(raw_items.len());
        let mut skipped = Vec::new();

        for (index, element) in raw_items.into_iter().enumerate() {
            match T::deserialize_wire(element) {
                Ok(item) => items.push(item),
                Err(WireDecodeError::UnknownVariant { tag, path }) => {
                    skipped.push(SkippedItem {
                        index,
                        tag: Some(tag),
                        path: path.unwrap_or_else(|| WirePath::from_index(index)),
                    });
                }
                Err(err @ WireDecodeError::Malformed { .. }) => {
                    return Err(serde::de::Error::custom(
                        err.with_path(WirePath::from_index(index)),
                    ));
                }
            }
        }

        Ok(Self { items, skipped })
    }
}

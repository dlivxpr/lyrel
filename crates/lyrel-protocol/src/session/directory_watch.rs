//! Lyrel-owned `lyrel.fs.directory.*` extension Session RPC contracts (`2` inbound / `3` outbound).
//!
//! These tags are intentionally **excluded** from [`super::ALL_INBOUND_TAGS`] and
//! [`super::ALL_OUTBOUND_TAGS`] so exact Paseo `v0.22.4` parity (`288` / `322`) remains
//! unchanged. Every tag uses dotted `lyrel.` naming validated by
//! [`crate::extension_tags::validate_lyrel_extension_tag`].

use serde::{Deserialize, Serialize};

use crate::validation::WireDecodeError;

/// Lyrel extension inbound wire tags owned by [`DirectoryWatchInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "lyrel.fs.directory.subscribe.request",
    "lyrel.fs.directory.unsubscribe.request",
];

/// Lyrel extension outbound wire tags owned by [`DirectoryWatchOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "lyrel.fs.directory.subscribe.response",
    "lyrel.fs.directory.unsubscribe.response",
    "lyrel.fs.directory.update",
];

/// Request payload for `lyrel.fs.directory.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySubscribeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Workspace or repository root directory.
    pub cwd: String,
    /// Normalized POSIX relative subdirectory path (`""` for workspace root).
    #[serde(default)]
    pub path: String,
    /// Optional client-supplied subscription identifier (legacy mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Request payload for `lyrel.fs.directory.unsubscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryUnsubscribeRequest {
    /// Correlating request identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Active subscription identifier to release.
    pub subscription_id: String,
}

/// Payload for `lyrel.fs.directory.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySubscribeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Server-assigned (or legacy-echoed) subscription identifier.
    pub subscription_id: String,
    /// Watched root directory.
    pub cwd: String,
    /// Normalized POSIX relative subdirectory path (`""` for root).
    pub path: String,
}

/// Payload for `lyrel.fs.directory.unsubscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryUnsubscribeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Released subscription identifier.
    pub subscription_id: String,
    /// Whether an active subscription was released.
    pub unsubscribed: bool,
}

/// Payload for `lyrel.fs.directory.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryUpdatePayload {
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// Watched root directory.
    pub cwd: String,
    /// Normalized POSIX relative subdirectory path (`""` for root).
    pub path: String,
    /// Debounced POSIX-normalized relative paths that changed under `cwd`.
    pub changed_paths: Vec<String>,
}

/// Inbound `lyrel.fs.directory.*` extension Session RPC messages (`2` variants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DirectoryWatchInbound {
    /// `lyrel.fs.directory.subscribe.request`
    #[serde(rename = "lyrel.fs.directory.subscribe.request")]
    SubscribeRequest(DirectorySubscribeRequest),
    /// `lyrel.fs.directory.unsubscribe.request`
    #[serde(rename = "lyrel.fs.directory.unsubscribe.request")]
    UnsubscribeRequest(DirectoryUnsubscribeRequest),
}

impl DirectoryWatchInbound {
    /// Returns the exact dotted `lyrel.fs.directory.*` wire tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::SubscribeRequest(_) => "lyrel.fs.directory.subscribe.request",
            Self::UnsubscribeRequest(_) => "lyrel.fs.directory.unsubscribe.request",
        }
    }
}

/// Outbound `lyrel.fs.directory.*` extension Session RPC messages (`3` variants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DirectoryWatchOutbound {
    /// `lyrel.fs.directory.subscribe.response`
    #[serde(rename = "lyrel.fs.directory.subscribe.response")]
    SubscribeResponse {
        /// Response payload.
        payload: DirectorySubscribeResponsePayload,
    },
    /// `lyrel.fs.directory.unsubscribe.response`
    #[serde(rename = "lyrel.fs.directory.unsubscribe.response")]
    UnsubscribeResponse {
        /// Response payload.
        payload: DirectoryUnsubscribeResponsePayload,
    },
    /// `lyrel.fs.directory.update`
    #[serde(rename = "lyrel.fs.directory.update")]
    Update {
        /// Event payload.
        payload: DirectoryUpdatePayload,
    },
}

impl DirectoryWatchOutbound {
    /// Returns the exact dotted `lyrel.fs.directory.*` wire tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::SubscribeResponse { .. } => "lyrel.fs.directory.subscribe.response",
            Self::UnsubscribeResponse { .. } => "lyrel.fs.directory.unsubscribe.response",
            Self::Update { .. } => "lyrel.fs.directory.update",
        }
    }
}

/// Decodes a `lyrel.fs.directory.*` inbound message, returning `Ok(None)` for unrelated tags.
pub fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<DirectoryWatchInbound>, WireDecodeError> {
    if !INBOUND_TAGS.contains(&tag) {
        return Ok(None);
    }
    let msg: DirectoryWatchInbound = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    Ok(Some(msg))
}

/// Decodes a `lyrel.fs.directory.*` outbound message, returning `Ok(None)` for unrelated tags.
pub fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<DirectoryWatchOutbound>, WireDecodeError> {
    if !OUTBOUND_TAGS.contains(&tag) {
        return Ok(None);
    }
    let msg: DirectoryWatchOutbound = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    Ok(Some(msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension_tags::validate_lyrel_extension_tag;
    use crate::session::{ALL_INBOUND_TAGS, ALL_OUTBOUND_TAGS};

    #[test]
    fn extension_tags_are_valid_and_excluded_from_paseo_parity_sets() {
        for tag in INBOUND_TAGS {
            assert!(validate_lyrel_extension_tag(tag).is_ok(), "bad tag: {tag}");
            assert!(!ALL_INBOUND_TAGS.contains(tag));
        }
        for tag in OUTBOUND_TAGS {
            assert!(validate_lyrel_extension_tag(tag).is_ok(), "bad tag: {tag}");
            assert!(!ALL_OUTBOUND_TAGS.contains(tag));
        }
    }

    #[test]
    fn roundtrips_directory_watch_inbound_and_outbound() {
        let sub = DirectoryWatchInbound::SubscribeRequest(DirectorySubscribeRequest {
            request_id: "req_1".to_owned(),
            cwd: "C:/repo".to_owned(),
            path: "src".to_owned(),
            subscription_id: None,
        });
        let raw_sub = serde_json::to_string(&sub).unwrap();
        assert_eq!(
            decode_inbound("lyrel.fs.directory.subscribe.request", &raw_sub).unwrap(),
            Some(sub)
        );

        let unsub = DirectoryWatchInbound::UnsubscribeRequest(DirectoryUnsubscribeRequest {
            request_id: Some("req_2".to_owned()),
            subscription_id: "sub_1".to_owned(),
        });
        let raw_unsub = serde_json::to_string(&unsub).unwrap();
        assert_eq!(
            decode_inbound("lyrel.fs.directory.unsubscribe.request", &raw_unsub).unwrap(),
            Some(unsub)
        );

        let upd = DirectoryWatchOutbound::Update {
            payload: DirectoryUpdatePayload {
                subscription_id: "sub_1".to_owned(),
                cwd: "C:/repo".to_owned(),
                path: "src".to_owned(),
                changed_paths: vec!["src/main.rs".to_owned()],
            },
        };
        let raw_upd = serde_json::to_string(&upd).unwrap();
        assert_eq!(
            decode_outbound("lyrel.fs.directory.update", &raw_upd).unwrap(),
            Some(upd)
        );

        assert_eq!(
            decode_inbound(
                "file_explorer_request",
                r#"{"type":"file_explorer_request"}"#
            )
            .unwrap(),
            None
        );
    }
}

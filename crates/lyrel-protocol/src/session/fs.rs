//! Files & FS Session RPC domain (`10` inbound / `11` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`FsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "file_explorer_request",
    "fs.file.subscribe.request",
    "fs.file.unsubscribe.request",
    "fs.file.write.request",
    "fs.entry.create.request",
    "fs.entry.rename.request",
    "fs.entry.duplicate.request",
    "fs.entry.delete.request",
    "file_download_token_request",
    "file.upload.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`FsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "file_explorer_response",
    "fs.file.subscribe.response",
    "fs.file.unsubscribe.response",
    "fs.file.write.response",
    "fs.entry.create.response",
    "fs.entry.rename.response",
    "fs.entry.duplicate.response",
    "fs.entry.delete.response",
    "fs.file.update",
    "file_download_token_response",
    "file.upload.response",
];

/// Request payload for `file_explorer_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileExplorerRequest {
    /// Working directory root.
    pub cwd: String,
    /// Optional relative path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `"list"` or `"file"`.
    pub mode: String,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional binary acceptance flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_binary: Option<bool>,
    /// Optional max bytes cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// Optional conditional revision token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_revision: Option<String>,
}

/// Request payload for `fs.file.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSubscribeRequest {
    /// Working directory root.
    pub cwd: String,
    /// Target file path.
    pub path: String,
    /// Optional client-supplied subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `fs.file.unsubscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUnsubscribeRequest {
    /// Active subscription identifier.
    pub subscription_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `fs.file.write.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWriteRequest {
    /// Working directory root.
    pub cwd: String,
    /// Target file path.
    pub path: String,
    /// File contents.
    pub content: String,
    /// Optional encoding (`"utf-8"` or `"base64"`).
    // COMPAT(fileByteWrites): added in v0.13.0, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_encoding: Option<String>,
    /// Expected previous modification timestamp.
    pub expected_modified_at: String,
    /// Optional expected revision hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `fs.entry.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryCreateRequest {
    /// Working directory root.
    pub cwd: String,
    /// Parent directory path.
    pub parent_path: String,
    /// New entry name.
    pub name: String,
    /// `"file"` or `"directory"`.
    pub kind: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `fs.entry.rename.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryRenameRequest {
    /// Working directory root.
    pub cwd: String,
    /// Existing path.
    pub path: String,
    /// New entry name.
    pub name: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for path-scoped FS operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePathRequest {
    /// Working directory root.
    pub cwd: String,
    /// Target path.
    pub path: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `file.upload.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUploadRequest {
    /// Uploaded file name.
    pub file_name: String,
    /// MIME type.
    pub mime_type: String,
    /// Total byte length.
    pub size: u64,
    /// Last modification timestamp.
    pub modified_at: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Inbound Session RPC variants for the `Fs` domain (`10` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum FsInbound {
    /// `file_explorer_request`
    #[serde(rename = "file_explorer_request")]
    FileExplorerRequest(FileExplorerRequest),
    /// `fs.file.subscribe.request`
    #[serde(rename = "fs.file.subscribe.request")]
    FileSubscribeRequest(FileSubscribeRequest),
    /// `fs.file.unsubscribe.request`
    #[serde(rename = "fs.file.unsubscribe.request")]
    FileUnsubscribeRequest(FileUnsubscribeRequest),
    /// `fs.file.write.request`
    #[serde(rename = "fs.file.write.request")]
    FileWriteRequest(FileWriteRequest),
    /// `fs.entry.create.request`
    #[serde(rename = "fs.entry.create.request")]
    FileEntryCreateRequest(FileEntryCreateRequest),
    /// `fs.entry.rename.request`
    #[serde(rename = "fs.entry.rename.request")]
    FileEntryRenameRequest(FileEntryRenameRequest),
    /// `fs.entry.duplicate.request`
    #[serde(rename = "fs.entry.duplicate.request")]
    FileEntryDuplicateRequest(FilePathRequest),
    /// `fs.entry.delete.request`
    #[serde(rename = "fs.entry.delete.request")]
    FileEntryDeleteRequest(FilePathRequest),
    /// `file_download_token_request`
    #[serde(rename = "file_download_token_request")]
    FileDownloadTokenRequest(FilePathRequest),
    /// `file.upload.request`
    #[serde(rename = "file.upload.request")]
    FileUploadRequest(FileUploadRequest),
}

impl FsInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::FileExplorerRequest(_) => "file_explorer_request",
            Self::FileSubscribeRequest(_) => "fs.file.subscribe.request",
            Self::FileUnsubscribeRequest(_) => "fs.file.unsubscribe.request",
            Self::FileWriteRequest(_) => "fs.file.write.request",
            Self::FileEntryCreateRequest(_) => "fs.entry.create.request",
            Self::FileEntryRenameRequest(_) => "fs.entry.rename.request",
            Self::FileEntryDuplicateRequest(_) => "fs.entry.duplicate.request",
            Self::FileEntryDeleteRequest(_) => "fs.entry.delete.request",
            Self::FileDownloadTokenRequest(_) => "file_download_token_request",
            Self::FileUploadRequest(_) => "file.upload.request",
        }
    }
}

/// Outbound Session RPC variants for the `Fs` domain (`11` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum FsOutbound {
    /// `file_explorer_response`
    #[serde(rename = "file_explorer_response")]
    FileExplorerResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.file.subscribe.response`
    #[serde(rename = "fs.file.subscribe.response")]
    FileSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.file.unsubscribe.response`
    #[serde(rename = "fs.file.unsubscribe.response")]
    FileUnsubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.file.write.response`
    #[serde(rename = "fs.file.write.response")]
    FileWriteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.entry.create.response`
    #[serde(rename = "fs.entry.create.response")]
    FileEntryCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.entry.rename.response`
    #[serde(rename = "fs.entry.rename.response")]
    FileEntryRenameResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.entry.duplicate.response`
    #[serde(rename = "fs.entry.duplicate.response")]
    FileEntryDuplicateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.entry.delete.response`
    #[serde(rename = "fs.entry.delete.response")]
    FileEntryDeleteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fs.file.update`
    #[serde(rename = "fs.file.update")]
    FileUpdate {
        /// Update event payload.
        payload: Value,
    },
    /// `file_download_token_response`
    #[serde(rename = "file_download_token_response")]
    FileDownloadTokenResponse {
        /// Response payload.
        payload: Value,
    },
    /// `file.upload.response`
    #[serde(rename = "file.upload.response")]
    FileUploadResponse {
        /// Response payload.
        payload: Value,
    },
}

impl FsOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::FileExplorerResponse { .. } => "file_explorer_response",
            Self::FileSubscribeResponse { .. } => "fs.file.subscribe.response",
            Self::FileUnsubscribeResponse { .. } => "fs.file.unsubscribe.response",
            Self::FileWriteResponse { .. } => "fs.file.write.response",
            Self::FileEntryCreateResponse { .. } => "fs.entry.create.response",
            Self::FileEntryRenameResponse { .. } => "fs.entry.rename.response",
            Self::FileEntryDuplicateResponse { .. } => "fs.entry.duplicate.response",
            Self::FileEntryDeleteResponse { .. } => "fs.entry.delete.response",
            Self::FileUpdate { .. } => "fs.file.update",
            Self::FileDownloadTokenResponse { .. } => "file_download_token_response",
            Self::FileUploadResponse { .. } => "file.upload.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<FsInbound>, WireDecodeError> {
    let msg = match tag {
        "file_explorer_request" => FsInbound::FileExplorerRequest(parse(raw_json)?),
        "fs.file.subscribe.request" => FsInbound::FileSubscribeRequest(parse(raw_json)?),
        "fs.file.unsubscribe.request" => FsInbound::FileUnsubscribeRequest(parse(raw_json)?),
        "fs.file.write.request" => FsInbound::FileWriteRequest(parse(raw_json)?),
        "fs.entry.create.request" => FsInbound::FileEntryCreateRequest(parse(raw_json)?),
        "fs.entry.rename.request" => FsInbound::FileEntryRenameRequest(parse(raw_json)?),
        "fs.entry.duplicate.request" => FsInbound::FileEntryDuplicateRequest(parse(raw_json)?),
        "fs.entry.delete.request" => FsInbound::FileEntryDeleteRequest(parse(raw_json)?),
        "file_download_token_request" => FsInbound::FileDownloadTokenRequest(parse(raw_json)?),
        "file.upload.request" => FsInbound::FileUploadRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<FsOutbound>, WireDecodeError> {
    let msg = match tag {
        "file_explorer_response" => FsOutbound::FileExplorerResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.file.subscribe.response" => FsOutbound::FileSubscribeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.file.unsubscribe.response" => FsOutbound::FileUnsubscribeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.file.write.response" => FsOutbound::FileWriteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.entry.create.response" => FsOutbound::FileEntryCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.entry.rename.response" => FsOutbound::FileEntryRenameResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.entry.duplicate.response" => FsOutbound::FileEntryDuplicateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.entry.delete.response" => FsOutbound::FileEntryDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fs.file.update" => FsOutbound::FileUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "file_download_token_response" => FsOutbound::FileDownloadTokenResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "file.upload.response" => FsOutbound::FileUploadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

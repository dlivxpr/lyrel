//! Projects Session RPC domain (`13` inbound / `14` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::project_config::{ProjectConfigRevision, ProjectConfigRpcError, ProjectConfigWire};
use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`ProjectsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "project.list.request",
    "project.suggestions.request",
    "project.rename.request",
    "project.icon.set.request",
    "project.remove.request",
    "read_project_config_request",
    "write_project_config_request",
    "open_project_request",
    "project.add.request",
    "project.create_directory.request",
    "project.github.clone.request",
    "project_icon_request",
    "project.icon.get.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`ProjectsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "project.update",
    "project.list.response",
    "project.suggestions.response",
    "project.add.response",
    "project.create_directory.response",
    "open_project_response",
    "project.github.clone.response",
    "read_project_config_response",
    "write_project_config_response",
    "project.rename.response",
    "project.icon.set.response",
    "project.remove.response",
    "project_icon_response",
    "project.icon.get.response",
];

/// Request payload for `project.list.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional directory sync request metadata.
    // COMPAT(directorySync): added in v0.3.x, remove optional after 2027-02-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<Value>,
}

/// Request payload for `project.suggestions.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSuggestionsRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional provider filter list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<String>>,
    /// Optional ISO timestamp lower bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Optional result cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// Request payload for `project.rename.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRenameRequest {
    /// Target project identifier.
    pub project_id: String,
    /// New custom display name, or `null` to revert.
    pub custom_name: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `project.icon.set.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconSetRequest {
    /// Target project identifier.
    pub project_id: String,
    /// Icon source payload.
    pub source: Value,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `project.remove.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRemoveRequest {
    /// Target project identifier.
    pub project_id: String,
    /// Optional force flag overriding archive warnings.
    // COMPAT(workspaceArchiveWarnings): added in v0.22.0, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `read_project_config_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadProjectConfigRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Repository root path.
    pub repo_root: String,
}

/// Request payload for `write_project_config_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteProjectConfigRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Repository root path.
    pub repo_root: String,
    /// Lossless raw project config payload (`lyrel.json` / `paseo.json`).
    pub config: ProjectConfigWire,
    /// Optimistic concurrency revision, or `null` for create.
    pub expected_revision: Option<ProjectConfigRevision>,
}

/// Request payload for `open_project_request` / `project.add.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCwdRequest {
    /// Working directory path.
    pub cwd: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `project.create_directory.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateDirectoryRequest {
    /// Parent directory path.
    pub parent_path: String,
    /// New directory name.
    pub name: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `project.github.clone.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGithubCloneRequest {
    /// Repository slug (`owner/repo`).
    pub repo: String,
    /// Optional clone protocol preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_protocol: Option<String>,
    /// Destination directory path.
    pub target_directory: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `project.icon.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGetRequest {
    /// Target project identifier.
    pub project_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Response payload for `read_project_config_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReadProjectConfigPayload {
    /// Successful read response.
    #[serde(rename_all = "camelCase")]
    Ok {
        /// Correlating request identifier.
        request_id: String,
        /// Repository root path.
        repo_root: String,
        /// Success marker (`true`).
        ok: bool,
        /// Raw config payload when present.
        config: Box<Option<ProjectConfigWire>>,
        /// File revision token when present.
        revision: Option<ProjectConfigRevision>,
        /// Optional flag indicating uncommitted setup changes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_uncommitted_worktree_setup_changes: Option<bool>,
    },
    /// Failed read response.
    #[serde(rename_all = "camelCase")]
    Err {
        /// Correlating request identifier.
        request_id: String,
        /// Repository root path.
        repo_root: String,
        /// Failure marker (`false`).
        ok: bool,
        /// Structured RPC error.
        error: ProjectConfigRpcError,
    },
}

/// Response payload for `write_project_config_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WriteProjectConfigPayload {
    /// Successful write response.
    #[serde(rename_all = "camelCase")]
    Ok {
        /// Correlating request identifier.
        request_id: String,
        /// Repository root path.
        repo_root: String,
        /// Success marker (`true`).
        ok: bool,
        /// Saved raw config payload.
        config: Box<ProjectConfigWire>,
        /// New file revision token.
        revision: ProjectConfigRevision,
        /// Optional flag indicating uncommitted setup changes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_uncommitted_worktree_setup_changes: Option<bool>,
    },
    /// Failed write response.
    #[serde(rename_all = "camelCase")]
    Err {
        /// Correlating request identifier.
        request_id: String,
        /// Repository root path.
        repo_root: String,
        /// Failure marker (`false`).
        ok: bool,
        /// Structured RPC error.
        error: ProjectConfigRpcError,
    },
}

/// Inbound Session RPC variants for the `Projects` domain (`13` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProjectsInbound {
    /// `project.list.request`
    #[serde(rename = "project.list.request")]
    ProjectListRequest(ProjectListRequest),
    /// `project.suggestions.request`
    #[serde(rename = "project.suggestions.request")]
    ProjectSuggestionsRequest(ProjectSuggestionsRequest),
    /// `project.rename.request`
    #[serde(rename = "project.rename.request")]
    ProjectRenameRequest(ProjectRenameRequest),
    /// `project.icon.set.request`
    #[serde(rename = "project.icon.set.request")]
    ProjectIconSetRequest(ProjectIconSetRequest),
    /// `project.remove.request`
    #[serde(rename = "project.remove.request")]
    ProjectRemoveRequest(ProjectRemoveRequest),
    /// `read_project_config_request`
    #[serde(rename = "read_project_config_request")]
    ReadProjectConfigRequest(ReadProjectConfigRequest),
    /// `write_project_config_request`
    #[serde(rename = "write_project_config_request")]
    WriteProjectConfigRequest(Box<WriteProjectConfigRequest>),
    /// `open_project_request`
    #[serde(rename = "open_project_request")]
    OpenProjectRequest(ProjectCwdRequest),
    /// `project.add.request`
    #[serde(rename = "project.add.request")]
    ProjectAddRequest(ProjectCwdRequest),
    /// `project.create_directory.request`
    #[serde(rename = "project.create_directory.request")]
    ProjectCreateDirectoryRequest(ProjectCreateDirectoryRequest),
    /// `project.github.clone.request`
    #[serde(rename = "project.github.clone.request")]
    ProjectGithubCloneRequest(ProjectGithubCloneRequest),
    /// `project_icon_request`
    #[serde(rename = "project_icon_request")]
    ProjectIconRequest(ProjectCwdRequest),
    /// `project.icon.get.request`
    #[serde(rename = "project.icon.get.request")]
    ProjectIconGetRequest(ProjectIconGetRequest),
}

impl ProjectsInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ProjectListRequest(_) => "project.list.request",
            Self::ProjectSuggestionsRequest(_) => "project.suggestions.request",
            Self::ProjectRenameRequest(_) => "project.rename.request",
            Self::ProjectIconSetRequest(_) => "project.icon.set.request",
            Self::ProjectRemoveRequest(_) => "project.remove.request",
            Self::ReadProjectConfigRequest(_) => "read_project_config_request",
            Self::WriteProjectConfigRequest(_) => "write_project_config_request",
            Self::OpenProjectRequest(_) => "open_project_request",
            Self::ProjectAddRequest(_) => "project.add.request",
            Self::ProjectCreateDirectoryRequest(_) => "project.create_directory.request",
            Self::ProjectGithubCloneRequest(_) => "project.github.clone.request",
            Self::ProjectIconRequest(_) => "project_icon_request",
            Self::ProjectIconGetRequest(_) => "project.icon.get.request",
        }
    }
}

/// Outbound Session RPC variants for the `Projects` domain (`14` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProjectsOutbound {
    /// `project.update`
    #[serde(rename = "project.update")]
    ProjectUpdate {
        /// Project upsert/remove payload.
        payload: Value,
    },
    /// `project.list.response`
    #[serde(rename = "project.list.response")]
    ProjectListResponse {
        /// Project list payload.
        payload: Value,
    },
    /// `project.suggestions.response`
    #[serde(rename = "project.suggestions.response")]
    ProjectSuggestionsResponse {
        /// Suggestions payload.
        payload: Value,
    },
    /// `project.add.response`
    #[serde(rename = "project.add.response")]
    ProjectAddResponse {
        /// Add response payload.
        payload: Value,
    },
    /// `project.create_directory.response`
    #[serde(rename = "project.create_directory.response")]
    ProjectCreateDirectoryResponse {
        /// Create directory response payload.
        payload: Value,
    },
    /// `open_project_response`
    #[serde(rename = "open_project_response")]
    OpenProjectResponse {
        /// Open project response payload.
        payload: Value,
    },
    /// `project.github.clone.response`
    #[serde(rename = "project.github.clone.response")]
    ProjectGithubCloneResponse {
        /// Clone response payload.
        payload: Value,
    },
    /// `read_project_config_response`
    #[serde(rename = "read_project_config_response")]
    ReadProjectConfigResponse {
        /// Read config result payload.
        payload: ReadProjectConfigPayload,
    },
    /// `write_project_config_response`
    #[serde(rename = "write_project_config_response")]
    WriteProjectConfigResponse {
        /// Write config result payload.
        payload: WriteProjectConfigPayload,
    },
    /// `project.rename.response`
    #[serde(rename = "project.rename.response")]
    ProjectRenameResponse {
        /// Rename response payload.
        payload: Value,
    },
    /// `project.icon.set.response`
    #[serde(rename = "project.icon.set.response")]
    ProjectIconSetResponse {
        /// Set icon response payload.
        payload: Value,
    },
    /// `project.remove.response`
    #[serde(rename = "project.remove.response")]
    ProjectRemoveResponse {
        /// Remove response payload.
        payload: Value,
    },
    /// `project_icon_response`
    #[serde(rename = "project_icon_response")]
    ProjectIconResponse {
        /// Icon response payload.
        payload: Value,
    },
    /// `project.icon.get.response`
    #[serde(rename = "project.icon.get.response")]
    ProjectIconGetResponse {
        /// Icon get response payload.
        payload: Value,
    },
}

impl ProjectsOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ProjectUpdate { .. } => "project.update",
            Self::ProjectListResponse { .. } => "project.list.response",
            Self::ProjectSuggestionsResponse { .. } => "project.suggestions.response",
            Self::ProjectAddResponse { .. } => "project.add.response",
            Self::ProjectCreateDirectoryResponse { .. } => "project.create_directory.response",
            Self::OpenProjectResponse { .. } => "open_project_response",
            Self::ProjectGithubCloneResponse { .. } => "project.github.clone.response",
            Self::ReadProjectConfigResponse { .. } => "read_project_config_response",
            Self::WriteProjectConfigResponse { .. } => "write_project_config_response",
            Self::ProjectRenameResponse { .. } => "project.rename.response",
            Self::ProjectIconSetResponse { .. } => "project.icon.set.response",
            Self::ProjectRemoveResponse { .. } => "project.remove.response",
            Self::ProjectIconResponse { .. } => "project_icon_response",
            Self::ProjectIconGetResponse { .. } => "project.icon.get.response",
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
) -> Result<Option<ProjectsInbound>, WireDecodeError> {
    let msg = match tag {
        "project.list.request" => ProjectsInbound::ProjectListRequest(parse(raw_json)?),
        "project.suggestions.request" => {
            ProjectsInbound::ProjectSuggestionsRequest(parse(raw_json)?)
        }
        "project.rename.request" => ProjectsInbound::ProjectRenameRequest(parse(raw_json)?),
        "project.icon.set.request" => ProjectsInbound::ProjectIconSetRequest(parse(raw_json)?),
        "project.remove.request" => ProjectsInbound::ProjectRemoveRequest(parse(raw_json)?),
        "read_project_config_request" => {
            ProjectsInbound::ReadProjectConfigRequest(parse(raw_json)?)
        }
        "write_project_config_request" => {
            ProjectsInbound::WriteProjectConfigRequest(Box::new(parse(raw_json)?))
        }
        "open_project_request" => ProjectsInbound::OpenProjectRequest(parse(raw_json)?),
        "project.add.request" => ProjectsInbound::ProjectAddRequest(parse(raw_json)?),
        "project.create_directory.request" => {
            ProjectsInbound::ProjectCreateDirectoryRequest(parse(raw_json)?)
        }
        "project.github.clone.request" => {
            ProjectsInbound::ProjectGithubCloneRequest(parse(raw_json)?)
        }
        "project_icon_request" => ProjectsInbound::ProjectIconRequest(parse(raw_json)?),
        "project.icon.get.request" => ProjectsInbound::ProjectIconGetRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<ProjectsOutbound>, WireDecodeError> {
    let msg = match tag {
        "project.update" => ProjectsOutbound::ProjectUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.list.response" => ProjectsOutbound::ProjectListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.suggestions.response" => ProjectsOutbound::ProjectSuggestionsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.add.response" => ProjectsOutbound::ProjectAddResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.create_directory.response" => ProjectsOutbound::ProjectCreateDirectoryResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "open_project_response" => ProjectsOutbound::OpenProjectResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.github.clone.response" => ProjectsOutbound::ProjectGithubCloneResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "read_project_config_response" => ProjectsOutbound::ReadProjectConfigResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "write_project_config_response" => ProjectsOutbound::WriteProjectConfigResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.rename.response" => ProjectsOutbound::ProjectRenameResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.icon.set.response" => ProjectsOutbound::ProjectIconSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.remove.response" => ProjectsOutbound::ProjectRemoveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project_icon_response" => ProjectsOutbound::ProjectIconResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "project.icon.get.response" => ProjectsOutbound::ProjectIconGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

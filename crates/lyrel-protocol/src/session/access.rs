//! Access governance Session RPC domain (`14` inbound / `15` outbound).
//!
//! Covers daemon access policies, accounts, avatars, credentials, invitations, and sessions.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`AccessInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "access.status.get.request",
    "access.policy.set.request",
    "access.accounts.list.request",
    "access.account.update.request",
    "access.account.avatar.set.request",
    "access.account.avatar.get.request",
    "access.account.revoke.request",
    "access.account.upsert_external.request",
    "access.credential.revoke.request",
    "access.invitation.create.request",
    "access.invitation.list.request",
    "access.invitation.revoke.request",
    "access.session.evict.request",
    "access.session.set_scope.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`AccessOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "access.status.get.response",
    "access.policy.set.response",
    "access.accounts.list.response",
    "access.accounts.changed",
    "access.account.update.response",
    "access.account.avatar.set.response",
    "access.account.avatar.get.response",
    "access.account.revoke.response",
    "access.account.upsert_external.response",
    "access.credential.revoke.response",
    "access.invitation.create.response",
    "access.invitation.list.response",
    "access.invitation.revoke.response",
    "access.session.evict.response",
    "access.session.set_scope.response",
];

/// Request payload for `access.status.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessStatusGetRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `access.policy.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessPolicySetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional policy mode (`"open"` or `"protected"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Optional flag requiring auth through relays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_requires_auth: Option<bool>,
}

/// Request payload for `access.accounts.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional flag to subscribe for account changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// Request payload for `access.account.update.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountUpdateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional target account identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// Optional updated display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional updated permission list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
    /// Optional metadata patch object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// Request payload for `access.account.avatar.set.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountAvatarSetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional target account identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// Avatar source descriptor (`default` or `upload`).
    pub source: Value,
}

/// Request payload for `access.account.avatar.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountAvatarGetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target account identifier.
    pub account_id: String,
}

/// Request payload for `access.account.revoke.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountRevokeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target account identifier.
    pub account_id: String,
}

/// Request payload for `access.account.upsert_external.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAccountUpsertExternalRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// External identity provider name.
    pub provider: String,
    /// External subject identifier.
    pub subject: String,
    /// Account display label.
    pub label: String,
    /// Whether this represents a service account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<bool>,
    /// Granted daemon permissions.
    pub permissions: Vec<String>,
    /// Optional entity metadata map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// Optional flag allowing reactivation of a revoked account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_reactivate: Option<bool>,
}

/// Request payload for `access.credential.revoke.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessCredentialRevokeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target credential identifier.
    pub credential_id: String,
}

/// Request payload for `access.invitation.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInvitationCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Invitation target kind (`"existing_account"` or `"new_account"`).
    pub target_kind: String,
    /// Optional existing target account identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_account_id: Option<String>,
    /// Optional label for a newly created account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    /// Optional permissions granted to a new account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_permissions: Option<Vec<String>>,
    /// Optional expiration window in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
}

/// Request payload for `access.invitation.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInvitationListRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `access.invitation.revoke.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInvitationRevokeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target invitation identifier.
    pub invitation_id: String,
}

/// Request payload for `access.session.evict.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessSessionEvictRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional target session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional target account identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// Request payload for `access.session.set_scope.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessSessionSetScopeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target session identifier.
    pub session_id: String,
    /// Updated scope value or `null` to clear.
    pub scope: Option<Value>,
}

/// Inbound Session RPC variants for the `Access` domain (`14` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AccessInbound {
    /// `access.status.get.request`
    #[serde(rename = "access.status.get.request")]
    StatusGetRequest(AccessStatusGetRequest),
    /// `access.policy.set.request`
    #[serde(rename = "access.policy.set.request")]
    PolicySetRequest(AccessPolicySetRequest),
    /// `access.accounts.list.request`
    #[serde(rename = "access.accounts.list.request")]
    AccountsListRequest(AccessAccountsListRequest),
    /// `access.account.update.request`
    #[serde(rename = "access.account.update.request")]
    AccountUpdateRequest(AccessAccountUpdateRequest),
    /// `access.account.avatar.set.request`
    #[serde(rename = "access.account.avatar.set.request")]
    AccountAvatarSetRequest(AccessAccountAvatarSetRequest),
    /// `access.account.avatar.get.request`
    #[serde(rename = "access.account.avatar.get.request")]
    AccountAvatarGetRequest(AccessAccountAvatarGetRequest),
    /// `access.account.revoke.request`
    #[serde(rename = "access.account.revoke.request")]
    AccountRevokeRequest(AccessAccountRevokeRequest),
    /// `access.account.upsert_external.request`
    #[serde(rename = "access.account.upsert_external.request")]
    AccountUpsertExternalRequest(AccessAccountUpsertExternalRequest),
    /// `access.credential.revoke.request`
    #[serde(rename = "access.credential.revoke.request")]
    CredentialRevokeRequest(AccessCredentialRevokeRequest),
    /// `access.invitation.create.request`
    #[serde(rename = "access.invitation.create.request")]
    InvitationCreateRequest(AccessInvitationCreateRequest),
    /// `access.invitation.list.request`
    #[serde(rename = "access.invitation.list.request")]
    InvitationListRequest(AccessInvitationListRequest),
    /// `access.invitation.revoke.request`
    #[serde(rename = "access.invitation.revoke.request")]
    InvitationRevokeRequest(AccessInvitationRevokeRequest),
    /// `access.session.evict.request`
    #[serde(rename = "access.session.evict.request")]
    SessionEvictRequest(AccessSessionEvictRequest),
    /// `access.session.set_scope.request`
    #[serde(rename = "access.session.set_scope.request")]
    SessionSetScopeRequest(AccessSessionSetScopeRequest),
}

impl AccessInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::StatusGetRequest(_) => "access.status.get.request",
            Self::PolicySetRequest(_) => "access.policy.set.request",
            Self::AccountsListRequest(_) => "access.accounts.list.request",
            Self::AccountUpdateRequest(_) => "access.account.update.request",
            Self::AccountAvatarSetRequest(_) => "access.account.avatar.set.request",
            Self::AccountAvatarGetRequest(_) => "access.account.avatar.get.request",
            Self::AccountRevokeRequest(_) => "access.account.revoke.request",
            Self::AccountUpsertExternalRequest(_) => "access.account.upsert_external.request",
            Self::CredentialRevokeRequest(_) => "access.credential.revoke.request",
            Self::InvitationCreateRequest(_) => "access.invitation.create.request",
            Self::InvitationListRequest(_) => "access.invitation.list.request",
            Self::InvitationRevokeRequest(_) => "access.invitation.revoke.request",
            Self::SessionEvictRequest(_) => "access.session.evict.request",
            Self::SessionSetScopeRequest(_) => "access.session.set_scope.request",
        }
    }
}

/// Outbound Session RPC variants for the `Access` domain (`15` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AccessOutbound {
    /// `access.status.get.response`
    #[serde(rename = "access.status.get.response")]
    StatusGetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.policy.set.response`
    #[serde(rename = "access.policy.set.response")]
    PolicySetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.accounts.list.response`
    #[serde(rename = "access.accounts.list.response")]
    AccountsListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.accounts.changed`
    #[serde(rename = "access.accounts.changed")]
    AccountsChanged {
        /// Event payload.
        payload: Value,
    },
    /// `access.account.update.response`
    #[serde(rename = "access.account.update.response")]
    AccountUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.account.avatar.set.response`
    #[serde(rename = "access.account.avatar.set.response")]
    AccountAvatarSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.account.avatar.get.response`
    #[serde(rename = "access.account.avatar.get.response")]
    AccountAvatarGetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.account.revoke.response`
    #[serde(rename = "access.account.revoke.response")]
    AccountRevokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.account.upsert_external.response`
    #[serde(rename = "access.account.upsert_external.response")]
    AccountUpsertExternalResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.credential.revoke.response`
    #[serde(rename = "access.credential.revoke.response")]
    CredentialRevokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.invitation.create.response`
    #[serde(rename = "access.invitation.create.response")]
    InvitationCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.invitation.list.response`
    #[serde(rename = "access.invitation.list.response")]
    InvitationListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.invitation.revoke.response`
    #[serde(rename = "access.invitation.revoke.response")]
    InvitationRevokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.session.evict.response`
    #[serde(rename = "access.session.evict.response")]
    SessionEvictResponse {
        /// Response payload.
        payload: Value,
    },
    /// `access.session.set_scope.response`
    #[serde(rename = "access.session.set_scope.response")]
    SessionSetScopeResponse {
        /// Response payload.
        payload: Value,
    },
}

impl AccessOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::StatusGetResponse { .. } => "access.status.get.response",
            Self::PolicySetResponse { .. } => "access.policy.set.response",
            Self::AccountsListResponse { .. } => "access.accounts.list.response",
            Self::AccountsChanged { .. } => "access.accounts.changed",
            Self::AccountUpdateResponse { .. } => "access.account.update.response",
            Self::AccountAvatarSetResponse { .. } => "access.account.avatar.set.response",
            Self::AccountAvatarGetResponse { .. } => "access.account.avatar.get.response",
            Self::AccountRevokeResponse { .. } => "access.account.revoke.response",
            Self::AccountUpsertExternalResponse { .. } => "access.account.upsert_external.response",
            Self::CredentialRevokeResponse { .. } => "access.credential.revoke.response",
            Self::InvitationCreateResponse { .. } => "access.invitation.create.response",
            Self::InvitationListResponse { .. } => "access.invitation.list.response",
            Self::InvitationRevokeResponse { .. } => "access.invitation.revoke.response",
            Self::SessionEvictResponse { .. } => "access.session.evict.response",
            Self::SessionSetScopeResponse { .. } => "access.session.set_scope.response",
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
) -> Result<Option<AccessInbound>, WireDecodeError> {
    let msg = match tag {
        "access.status.get.request" => AccessInbound::StatusGetRequest(parse(raw_json)?),
        "access.policy.set.request" => AccessInbound::PolicySetRequest(parse(raw_json)?),
        "access.accounts.list.request" => AccessInbound::AccountsListRequest(parse(raw_json)?),
        "access.account.update.request" => AccessInbound::AccountUpdateRequest(parse(raw_json)?),
        "access.account.avatar.set.request" => {
            AccessInbound::AccountAvatarSetRequest(parse(raw_json)?)
        }
        "access.account.avatar.get.request" => {
            AccessInbound::AccountAvatarGetRequest(parse(raw_json)?)
        }
        "access.account.revoke.request" => AccessInbound::AccountRevokeRequest(parse(raw_json)?),
        "access.account.upsert_external.request" => {
            AccessInbound::AccountUpsertExternalRequest(parse(raw_json)?)
        }
        "access.credential.revoke.request" => {
            AccessInbound::CredentialRevokeRequest(parse(raw_json)?)
        }
        "access.invitation.create.request" => {
            AccessInbound::InvitationCreateRequest(parse(raw_json)?)
        }
        "access.invitation.list.request" => AccessInbound::InvitationListRequest(parse(raw_json)?),
        "access.invitation.revoke.request" => {
            AccessInbound::InvitationRevokeRequest(parse(raw_json)?)
        }
        "access.session.evict.request" => AccessInbound::SessionEvictRequest(parse(raw_json)?),
        "access.session.set_scope.request" => {
            AccessInbound::SessionSetScopeRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<AccessOutbound>, WireDecodeError> {
    let msg = match tag {
        "access.status.get.response" => AccessOutbound::StatusGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.policy.set.response" => AccessOutbound::PolicySetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.accounts.list.response" => AccessOutbound::AccountsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.accounts.changed" => AccessOutbound::AccountsChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.account.update.response" => AccessOutbound::AccountUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.account.avatar.set.response" => AccessOutbound::AccountAvatarSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.account.avatar.get.response" => AccessOutbound::AccountAvatarGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.account.revoke.response" => AccessOutbound::AccountRevokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.account.upsert_external.response" => {
            AccessOutbound::AccountUpsertExternalResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "access.credential.revoke.response" => AccessOutbound::CredentialRevokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.invitation.create.response" => AccessOutbound::InvitationCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.invitation.list.response" => AccessOutbound::InvitationListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.invitation.revoke.response" => AccessOutbound::InvitationRevokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.session.evict.response" => AccessOutbound::SessionEvictResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "access.session.set_scope.response" => AccessOutbound::SessionSetScopeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

//! Typed DTOs and pure JSON parsers for external MCP server configuration, OAuth approvals, and built-in tunnels.

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::dto::{opt_bool, opt_str, opt_u16, payload_of, req_str, str_vec};
use crate::error::{CODE_INVALID_ARGUMENT, CODE_RPC_ERROR, coded_error};

// External MCP Server DTOs
// -----------------------------------------------------------------------------

/// Tunnel lifecycle status embedded inside [`McpServerStatusDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTunnelStatusDto {
    /// Configured tunnel provider identifier (e.g. `"cloudflared"`, `"tailscale-funnel"`).
    pub provider_id: String,
    /// Current lifecycle state (`"connecting"`, `"ready"`, `"reconnecting"`, `"error"`, `"closed"`).
    pub state: String,
    /// Assigned public tunnel URL, if available.
    pub url: Option<String>,
    /// URL stability classification (`"ephemeral"` or `"stable"`), if known.
    pub stability: Option<String>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state == "error"`.
    pub error: Option<String>,
}

/// Effective authentication settings reported in [`McpServerStatusDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAuthSettingsDto {
    /// Whether static `pmcp_` bearer tokens are accepted.
    pub bearer_tokens: bool,
    /// Whether OAuth 2.1 + PKCE authentication is enabled.
    pub oauth: bool,
    /// Explicit additive permissions granted only when both auth toggles are disabled.
    pub default_permissions: Vec<String>,
}

/// External MCP server status snapshot returned by `mcpServerGetStatus` and `mcpServerConfigure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatusDto {
    /// Whether external `/mcp` HTTP serving is enabled.
    pub enabled: bool,
    /// Active tunnel status, or `null` when no tunnel is configured.
    pub tunnel: Option<McpServerTunnelStatusDto>,
    /// Configured custom public URL override, or `null`.
    pub public_url: Option<String>,
    /// Reachable `/mcp` endpoint URLs for external clients.
    pub mcp_urls: Vec<String>,
    /// Effective authentication policy.
    pub auth: McpServerAuthSettingsDto,
    /// Subscription identifier when `observe: true` was requested.
    pub subscription_id: Option<String>,
}

/// Patch object for `auth` inside [`McpServerConfigureInputDto`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAuthPatchDto {
    /// Optional toggle for static `pmcp_` bearer tokens.
    pub bearer_tokens: Option<bool>,
    /// Optional toggle for OAuth 2.1 + PKCE authentication.
    pub oauth: Option<bool>,
    /// Optional replacement default permissions when both auth toggles are disabled.
    pub default_permissions: Option<Vec<String>>,
}

/// Input payload for `HostApi.mcpServerConfigure`.
///
/// Nullable fields (`tunnel_provider_id`, `public_url`) use explicit clear flags to preserve
/// wire tri-state semantics over nshm bindings:
/// - omitted (`None` and `clear_*` not `true`): leave unchanged
/// - `clear_* == Some(true)`: send explicit JSON `null` to clear the field
/// - `Some(value)` (and `clear_*` not `true`): set to `value`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfigureInputDto {
    /// Optional enable/disable toggle for external `/mcp` HTTP serving.
    pub enabled: Option<bool>,
    /// Optional tunnel provider identifier to set (ignored when `clear_tunnel_provider_id` is `true`).
    pub tunnel_provider_id: Option<String>,
    /// When `true`, sends JSON `null` for `tunnelProviderId` to clear the active tunnel.
    pub clear_tunnel_provider_id: Option<bool>,
    /// Optional custom `publicUrl` override to set (ignored when `clear_public_url` is `true`).
    pub public_url: Option<String>,
    /// When `true`, sends JSON `null` for `publicUrl` to clear the custom public URL.
    pub clear_public_url: Option<bool>,
    /// Optional authentication policy patch object.
    pub auth: Option<McpServerAuthPatchDto>,
}

/// Saved external MCP credential summary (`pmcp_` secret is never stored or re-returned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCredentialDto {
    /// Credential identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Authentication kind (`"token"` or `"oauth"`), if reported by the daemon.
    pub auth_kind: Option<String>,
    /// OAuth callback redirect host, if applicable.
    pub redirect_host: Option<String>,
    /// Explicit additive daemon permissions granted to this credential.
    pub permissions: Vec<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last-used timestamp (throttled to at most once per minute), or `null`.
    pub last_used_at: Option<String>,
    /// ISO-8601 expiry timestamp, or `null` for non-expiring credentials.
    pub expires_at: Option<String>,
}

/// Pending OAuth 2.1 browser authorization request awaiting owner decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalDto {
    /// Pending approval identifier.
    pub id: String,
    /// Dynamically registered OAuth client name.
    pub client_name: String,
    /// Callback redirect host.
    pub redirect_host: String,
    /// Six-digit verification code (`ddd-ddd`) shown in the browser waiting page.
    pub verification_code: String,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 expiry timestamp.
    pub expires_at: String,
}

/// Snapshot of saved credentials and pending OAuth approvals (`mcpServerListAccess`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAccessSnapshotDto {
    /// Saved static token and OAuth credentials.
    pub credentials: Vec<McpServerCredentialDto>,
    /// Pending OAuth 2.1 approval requests.
    pub approvals: Vec<McpServerApprovalDto>,
    /// Subscription identifier when `observe: true` was requested.
    pub subscription_id: Option<String>,
}

/// Input payload for `HostApi.mcpServerCreateToken`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTokenCreateInputDto {
    /// Human-readable token label (`1..=100` bytes trimmed; no NUL bytes).
    pub label: String,
    /// Explicit additive permissions (`1..=32` items).
    pub permissions: Vec<String>,
    /// Optional ISO-8601 expiry timestamp.
    pub expires_at: Option<String>,
}

/// Result of `HostApi.mcpServerCreateToken`.
///
/// The plaintext `token` (`pmcp_...`) is returned **exactly once** and is never logged or cached.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTokenCreateResultDto {
    /// Metadata for the newly created credential.
    pub credential: McpServerCredentialDto,
    /// Plaintext `pmcp_` bearer token returned once at creation time.
    pub token: String,
}

impl std::fmt::Debug for McpServerTokenCreateResultDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerTokenCreateResultDto")
            .field("credential", &self.credential)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// Result of `HostApi.mcpServerRevokeCredential`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCredentialRevokeResultDto {
    /// Target credential identifier.
    pub credential_id: String,
    /// Whether a matching credential existed and was revoked.
    pub revoked: bool,
}

/// Input payload for `HostApi.mcpServerDecideApproval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalDecideInputDto {
    /// Pending approval identifier.
    pub approval_id: String,
    /// Decision string: `"approve"` or `"deny"`.
    pub decision: String,
    /// Explicit permissions granted when `decision == "approve"` (required for approval).
    pub permissions: Option<Vec<String>>,
}

/// Result of `HostApi.mcpServerDecideApproval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalDecideResultDto {
    /// Decided approval identifier.
    pub approval_id: String,
}

/// Result of `HostApi.mcpServerCreateApprovalCode`.
///
/// The one-time `code` (`XXXXX-XXXXX`) is redacted in `Debug` output and never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalCodeCreateResultDto {
    /// One-time Crockford base32 approval code (`XXXXX-XXXXX`).
    pub code: String,
    /// ISO-8601 expiry timestamp.
    pub expires_at: String,
}

impl std::fmt::Debug for McpServerApprovalCodeCreateResultDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerApprovalCodeCreateResultDto")
            .field("code", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// -----------------------------------------------------------------------------
// Tunnels DTOs
// -----------------------------------------------------------------------------

/// Availability check result for a built-in tunnel provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProviderAvailabilityDto {
    /// Availability discriminator (`"available"` or `"unavailable"`).
    pub status: String,
    /// Diagnostic detail when `status == "available"` (e.g. CLI version).
    pub detail: Option<String>,
    /// Human-readable reason when `status == "unavailable"`.
    pub reason: Option<String>,
    /// Optional installation URL when `status == "unavailable"`.
    pub install_url: Option<String>,
    /// Optional actionable fix hint when `status == "unavailable"`.
    pub fix_hint: Option<String>,
}

/// Descriptor for a registered tunnel provider (e.g. `cloudflared`, `tailscale-funnel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProviderInfoDto {
    /// Stable provider identifier (`"cloudflared"`, `"tailscale-funnel"`).
    pub id: String,
    /// Owning built-in or plugin module identifier.
    pub plugin_id: String,
    /// Human-readable provider display label.
    pub label: String,
    /// Optional provider description.
    pub description: Option<String>,
    /// Optional documentation URL.
    pub docs_url: Option<String>,
    /// Current availability check result.
    pub availability: TunnelProviderAvailabilityDto,
}

/// Local network target exposed through a tunnel provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureTargetDto {
    /// Local target hostname or IP address.
    pub host: String,
    /// Local target TCP port (`1..=65535`).
    pub port: u16,
    /// Optional human-readable label.
    pub label: Option<String>,
    /// Optional exposure slug hint.
    pub slug: Option<String>,
}

/// Runtime state record for an active or recently closed tunnel exposure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureDto {
    /// Unique exposure identifier.
    pub id: String,
    /// Owning tunnel provider identifier.
    pub provider_id: String,
    /// Local target forwarded by this tunnel.
    pub target: TunnelExposureTargetDto,
    /// Lifecycle state (`"connecting"`, `"ready"`, `"reconnecting"`, `"error"`, `"closed"`).
    pub state: String,
    /// Assigned public URL once ready, or `null`.
    pub url: Option<String>,
    /// URL stability classification (`"ephemeral"` or `"stable"`), if known.
    pub stability: Option<String>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state == "error"`.
    pub error: Option<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last-update timestamp.
    pub updated_at: String,
}

// -----------------------------------------------------------------------------
// External MCP request builders & response parsers
// -----------------------------------------------------------------------------

/// Builds the wire JSON request for `mcp_server.configure.request` preserving tri-state clear
/// semantics (`None` = omit, `clear_* == Some(true)` = explicit JSON `null`, `Some(v)` = set).
pub fn build_mcp_server_configure_request(
    input: &McpServerConfigureInputDto,
) -> Result<Value, String> {
    let mut msg = json!({ "type": "mcp_server.configure.request" });
    if let Some(enabled) = input.enabled {
        msg["enabled"] = Value::Bool(enabled);
    }
    if input.clear_tunnel_provider_id == Some(true) {
        msg["tunnelProviderId"] = Value::Null;
    } else if let Some(ref provider_id) = input.tunnel_provider_id {
        msg["tunnelProviderId"] = Value::String(provider_id.clone());
    }
    if input.clear_public_url == Some(true) {
        msg["publicUrl"] = Value::Null;
    } else if let Some(ref public_url) = input.public_url {
        msg["publicUrl"] = Value::String(public_url.clone());
    }
    if let Some(ref auth) = input.auth {
        let mut patch = serde_json::Map::new();
        if let Some(bt) = auth.bearer_tokens {
            patch.insert("bearerTokens".to_owned(), Value::Bool(bt));
        }
        if let Some(oa) = auth.oauth {
            patch.insert("oauth".to_owned(), Value::Bool(oa));
        }
        if let Some(ref perms) = auth.default_permissions {
            patch.insert("defaultPermissions".to_owned(), json!(perms));
        }
        msg["auth"] = Value::Object(patch);
    }
    Ok(msg)
}

/// Validates and builds the wire JSON request for `mcp_server.approvals.decide.request`.
pub fn build_mcp_server_approval_decide_request(
    input: &McpServerApprovalDecideInputDto,
) -> Result<Value, String> {
    let decision = input.decision.as_str();
    if decision != "approve" && decision != "deny" {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid approval decision '{decision}': expected 'approve' or 'deny'"),
            false,
        ));
    }
    if decision == "approve"
        && input
            .permissions
            .as_ref()
            .is_none_or(|perms| perms.is_empty())
    {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "permissions must be non-empty when approving an OAuth request",
            false,
        ));
    }
    let mut msg = json!({
        "type": "mcp_server.approvals.decide.request",
        "approvalId": input.approval_id,
        "decision": decision,
    });
    if let Some(ref perms) = input.permissions {
        msg["permissions"] = json!(perms);
    }
    Ok(msg)
}

fn parse_mcp_tunnel_status(v: &Value) -> Result<McpServerTunnelStatusDto, String> {
    Ok(McpServerTunnelStatusDto {
        provider_id: req_str(v, "providerId")?,
        state: req_str(v, "state")?,
        url: opt_str(v, "url"),
        stability: opt_str(v, "stability"),
        detail: opt_str(v, "detail"),
        error: opt_str(v, "error"),
    })
}

/// Parses an `McpServerStatus` JSON object (either directly or wrapped in response `payload.status`).
pub fn parse_mcp_server_status(v: &Value) -> Result<McpServerStatusDto, String> {
    let payload = payload_of(v);
    let s = payload.get("status").unwrap_or(payload);
    let tunnel = match s.get("tunnel") {
        Some(t) if !t.is_null() => Some(parse_mcp_tunnel_status(t)?),
        _ => None,
    };
    let auth_val = s
        .get("auth")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing auth in MCP server status", false))?;
    Ok(McpServerStatusDto {
        enabled: opt_bool(s, "enabled").unwrap_or(false),
        tunnel,
        public_url: opt_str(s, "publicUrl"),
        mcp_urls: str_vec(s, "mcpUrls"),
        auth: McpServerAuthSettingsDto {
            bearer_tokens: opt_bool(auth_val, "bearerTokens").unwrap_or(false),
            oauth: opt_bool(auth_val, "oauth").unwrap_or(false),
            default_permissions: str_vec(auth_val, "defaultPermissions"),
        },
        subscription_id: opt_str(payload, "subscriptionId"),
    })
}

/// Parses an `McpServerCredential` JSON object.
pub fn parse_mcp_server_credential(v: &Value) -> Result<McpServerCredentialDto, String> {
    Ok(McpServerCredentialDto {
        id: req_str(v, "id")?,
        label: req_str(v, "label")?,
        auth_kind: opt_str(v, "authKind"),
        redirect_host: opt_str(v, "redirectHost"),
        permissions: str_vec(v, "permissions"),
        created_at: opt_str(v, "createdAt").unwrap_or_default(),
        last_used_at: opt_str(v, "lastUsedAt"),
        expires_at: opt_str(v, "expiresAt"),
    })
}

/// Parses an `McpServerApproval` JSON object.
pub fn parse_mcp_server_approval(v: &Value) -> Result<McpServerApprovalDto, String> {
    Ok(McpServerApprovalDto {
        id: req_str(v, "id")?,
        client_name: req_str(v, "clientName")?,
        redirect_host: req_str(v, "redirectHost")?,
        verification_code: req_str(v, "verificationCode")?,
        created_at: opt_str(v, "createdAt").unwrap_or_default(),
        expires_at: opt_str(v, "expiresAt").unwrap_or_default(),
    })
}

/// Parses `mcp_server.access.list.response` or `mcp_server.access.changed`.
pub fn parse_mcp_server_access_snapshot(v: &Value) -> Result<McpServerAccessSnapshotDto, String> {
    let payload = payload_of(v);
    let credentials = payload
        .get("credentials")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing credentials array", false))?
        .iter()
        .map(parse_mcp_server_credential)
        .collect::<Result<Vec<_>, _>>()?;
    let approvals = match payload.get("approvals").and_then(Value::as_array) {
        Some(arr) => arr
            .iter()
            .map(parse_mcp_server_approval)
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    Ok(McpServerAccessSnapshotDto {
        credentials,
        approvals,
        subscription_id: opt_str(payload, "subscriptionId"),
    })
}

/// Parses `mcp_server.tokens.create.response` (plaintext `token` is returned once).
pub fn parse_mcp_server_token_create_response(
    v: &Value,
) -> Result<McpServerTokenCreateResultDto, String> {
    let payload = payload_of(v);
    let cred_val = payload.get("credential").ok_or_else(|| {
        coded_error(
            CODE_RPC_ERROR,
            "missing credential in token create response",
            false,
        )
    })?;
    Ok(McpServerTokenCreateResultDto {
        credential: parse_mcp_server_credential(cred_val)?,
        token: req_str(payload, "token")?,
    })
}

/// Parses `mcp_server.credentials.revoke.response`.
pub fn parse_mcp_server_credential_revoke_response(
    v: &Value,
) -> Result<McpServerCredentialRevokeResultDto, String> {
    let payload = payload_of(v);
    Ok(McpServerCredentialRevokeResultDto {
        credential_id: req_str(payload, "credentialId")?,
        revoked: opt_bool(payload, "revoked").unwrap_or(false),
    })
}

/// Parses `mcp_server.approvals.decide.response`.
pub fn parse_mcp_server_approval_decide_response(
    v: &Value,
) -> Result<McpServerApprovalDecideResultDto, String> {
    let payload = payload_of(v);
    Ok(McpServerApprovalDecideResultDto {
        approval_id: req_str(payload, "approvalId")?,
    })
}

/// Parses `mcp_server.approval_codes.create.response`.
pub fn parse_mcp_server_approval_code_create_response(
    v: &Value,
) -> Result<McpServerApprovalCodeCreateResultDto, String> {
    let payload = payload_of(v);
    Ok(McpServerApprovalCodeCreateResultDto {
        code: req_str(payload, "code")?,
        expires_at: req_str(payload, "expiresAt")?,
    })
}

// -----------------------------------------------------------------------------
// Tunnels parsers
// -----------------------------------------------------------------------------

fn parse_tunnel_provider_availability(v: &Value) -> Result<TunnelProviderAvailabilityDto, String> {
    Ok(TunnelProviderAvailabilityDto {
        status: req_str(v, "status")?,
        detail: opt_str(v, "detail"),
        reason: opt_str(v, "reason"),
        install_url: opt_str(v, "installUrl"),
        fix_hint: opt_str(v, "fixHint"),
    })
}

/// Parses a single `TunnelProviderInfo` JSON object.
pub fn parse_tunnel_provider_info(v: &Value) -> Result<TunnelProviderInfoDto, String> {
    let avail = v.get("availability").ok_or_else(|| {
        coded_error(
            CODE_RPC_ERROR,
            "missing availability in tunnel provider",
            false,
        )
    })?;
    Ok(TunnelProviderInfoDto {
        id: req_str(v, "id")?,
        plugin_id: opt_str(v, "pluginId").unwrap_or_default(),
        label: req_str(v, "label")?,
        description: opt_str(v, "description"),
        docs_url: opt_str(v, "docsUrl"),
        availability: parse_tunnel_provider_availability(avail)?,
    })
}

/// Parses `tunnel.providers.list.response`.
pub fn parse_tunnel_providers_list_response(
    v: &Value,
) -> Result<Vec<TunnelProviderInfoDto>, String> {
    let payload = payload_of(v);
    payload
        .get("providers")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing providers array", false))?
        .iter()
        .map(parse_tunnel_provider_info)
        .collect()
}

/// Parses a single `TunnelExposure` JSON object (or wrapped `payload.exposure`).
pub fn parse_tunnel_exposure(v: &Value) -> Result<TunnelExposureDto, String> {
    let payload = payload_of(v);
    let e = payload.get("exposure").unwrap_or(payload);
    let target_val = e
        .get("target")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing target in tunnel exposure", false))?;
    let port = opt_u16(target_val, "port").ok_or_else(|| {
        coded_error(
            CODE_RPC_ERROR,
            "missing or invalid target.port in tunnel exposure",
            false,
        )
    })?;
    Ok(TunnelExposureDto {
        id: req_str(e, "id")?,
        provider_id: req_str(e, "providerId")?,
        target: TunnelExposureTargetDto {
            host: req_str(target_val, "host")?,
            port,
            label: opt_str(target_val, "label"),
            slug: opt_str(target_val, "slug"),
        },
        state: req_str(e, "state")?,
        url: opt_str(e, "url"),
        stability: opt_str(e, "stability"),
        detail: opt_str(e, "detail"),
        error: opt_str(e, "error"),
        created_at: opt_str(e, "createdAt").unwrap_or_default(),
        updated_at: opt_str(e, "updatedAt").unwrap_or_default(),
    })
}

/// Parses `tunnel.exposures.list.response`.
pub fn parse_tunnel_exposures_list_response(v: &Value) -> Result<Vec<TunnelExposureDto>, String> {
    let payload = payload_of(v);
    payload
        .get("exposures")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing exposures array", false))?
        .iter()
        .map(parse_tunnel_exposure)
        .collect()
}

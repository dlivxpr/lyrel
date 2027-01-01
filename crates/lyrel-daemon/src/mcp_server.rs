//! External MCP HTTP server, `daemon.mcpServer` configuration, `pmcp_` SHA-256 credential store,
//! dual-toggle (`bearerTokens` x `oauth`) auth policy, ephemeral `127.0.0.1:0` tunnel listener
//! isolation, and extension hooks for Ticket 05 (OAuth 2.1 + PKCE approvals).
//!
//! Security invariants:
//! - External `/mcp` and `COMPAT(legacyExternalMcpPath)` `/mcp/agents` refuse ANY `Origin` header
//!   with `403`, return JSON `404` when disabled (never SPA HTML), and enforce `405 Allow: POST`
//!   for non-`POST` methods when enabled.
//! - When `enabled && tunnelProviderId.is_some()`, a dedicated `127.0.0.1:0` listener mounts
//!   **only** `/mcp` (plus Ticket 05 OAuth routes) — never `/mcp/agents`, `/ws`, `/api/*`,
//!   `/_internal/*`, or static Web UI assets.
//! - Static `pmcp_` tokens return plaintext exactly once; SQLite stores only lowercase hex
//!   SHA-256 digests verified in constant time. Plaintext tokens and hashes are never logged.
//! - Combined `token` + `oauth` credential cap (`200`) is enforced inside one write transaction.
//! - Corrupt permission JSON or unknown permission strings never authorize, never list, and are
//!   never automatically rewritten or deleted.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::header::{ALLOW, AUTHORIZATION, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::mcp_server::{
    MAX_MCP_SERVER_CREDENTIAL_ID_LEN, MAX_MCP_SERVER_PERMISSIONS_LEN,
    MAX_MCP_SERVER_PUBLIC_URL_LEN, MAX_MCP_SERVER_TOKEN_LABEL_LEN,
    MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN, McpServerApproval, McpServerApprovalDecision,
    McpServerAuthKind, McpServerAuthSettings, McpServerConfigureRequest, McpServerCredential,
    McpServerStatus, McpServerTunnelStatus,
};
use lyrel_protocol::session::tunnels::{TunnelExposure, TunnelExposureState, TunnelExposureTarget};
use rusqlite::params;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::daemon_config::{DaemonConfigError, DaemonConfigStore};
use crate::database::{DaemonDatabase, DatabaseError};
use crate::tool_catalog::{
    ExternalMcpCaller, LyrelToolCatalog, McpHttpReply, handle_external_mcp_json_rpc_async,
};
use crate::tunnels::{BoxFuture, TunnelManager};

/// Canonical external MCP HTTP endpoint path.
pub const EXTERNAL_MCP_PATH: &str = "/mcp";
/// COMPAT(legacyExternalMcpPath): legacy `/mcp/agents` HTTP endpoint on the main listener;
/// remove after `2027-06-14`. Never mounted on the isolated ephemeral tunnel listener.
pub const LEGACY_EXTERNAL_MCP_PATH: &str = "/mcp/agents";

/// Maximum accepted external MCP JSON-RPC request body size (`4 MiB`).
pub const MCP_BODY_LIMIT: usize = 4 * 1024 * 1024;
/// Combined cap across both static `token` and `oauth` credentials inside `mcp_server_credentials`.
pub const MAX_MCP_SERVER_CREDENTIALS: usize = 200;
/// Minimum interval between persisted `last_used_at` writes per credential ID (`60_000ms`).
pub const LAST_USED_WRITE_INTERVAL_MS: i64 = 60_000;

/// Tunnel exposure ID used when exposing external MCP through [`TunnelManager`].
pub const MCP_SERVER_EXPOSURE_ID: &str = "mcp-server";
/// Tunnel exposure slug passed to [`TunnelExposureTarget`].
pub const MCP_SERVER_EXPOSURE_SLUG: &str = "paseo-mcp";
/// Human-readable label passed to [`TunnelExposureTarget`].
pub const MCP_SERVER_EXPOSURE_LABEL: &str = "MCP Server";

const TOKEN_PREFIX: &str = "pmcp_";
const TOKEN_ID_BYTES: usize = 8; // 16 lowercase hex chars
const TOKEN_ID_HEX_LEN: usize = 16;
const TOKEN_SECRET_BYTES: usize = 32; // 43 base64url chars (no pad)
const TOKEN_SECRET_B64_LEN: usize = 43;
const TOTAL_TOKEN_LEN: usize = TOKEN_PREFIX.len() + TOKEN_ID_HEX_LEN + 1 + TOKEN_SECRET_B64_LEN;

const EVENT_CHANNEL_CAPACITY: usize = 64;

/// Structured errors returned by [`McpServerService`] and [`McpServerCredentialStore`].
#[derive(Debug, Error)]
pub enum McpServerError {
    /// Invalid configuration, URL, label, expiry, or tunnel guard violation.
    #[error("{0}")]
    InvalidConfig(String),
    /// Caller lacks required `tunnel.manage`, `access.manage`, or granted permission subset.
    #[error("{0}")]
    PermissionDenied(String),
    /// Combined credential limit (`200`) reached.
    #[error("maximum external MCP credential limit ({MAX_MCP_SERVER_CREDENTIALS}) reached")]
    CredentialLimit,
    /// Unconsumed pre-authorized approval code limit (`10`) reached.
    #[error("{0}")]
    ApprovalCodeLimit(String),
    /// OAuth extension hook not yet installed.
    #[error("{0}")]
    NotImplemented(String),
    /// Persisted daemon config I/O error.
    #[error(transparent)]
    ConfigIo(#[from] DaemonConfigError),
    /// Underlying SQLite error.
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// OS CSPRNG error.
    #[error("failed to generate secure random credential material")]
    RandomFailure,
    /// Requested item was not found.
    #[error("{0}")]
    NotFound(String),
}

impl McpServerError {
    /// Stable snake_case error code surfaced in Session RPC errors.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::PermissionDenied(_) => "permission_denied",
            Self::CredentialLimit => "credential_limit_reached",
            Self::ApprovalCodeLimit(_) => "approval_code_limit_reached",
            Self::NotImplemented(_) => "not_implemented",
            Self::ConfigIo(err) => err.code(),
            Self::Database(_) => "database_error",
            Self::RandomFailure => "internal_error",
            Self::NotFound(_) => "not_found",
        }
    }
}

/// Persisted `daemon.mcpServer.auth` policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerAuthConfig {
    /// Accept static `pmcp_` bearer tokens (`auth_kind = "token"`). Defaults to `true`.
    pub bearer_tokens: bool,
    /// Accept OAuth 2.1 tokens (`auth_kind = "oauth"`). Defaults to `false`.
    pub oauth: bool,
    /// Permissions granted ONLY when both `bearer_tokens` and `oauth` are `false`.
    pub default_permissions: Vec<DaemonPermission>,
}

impl Default for McpServerAuthConfig {
    fn default() -> Self {
        Self {
            bearer_tokens: true,
            oauth: false,
            default_permissions: Vec::new(),
        }
    }
}

/// Persisted `daemon.mcpServer` configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpServerConfig {
    /// Whether external `/mcp` HTTP serving is enabled. Defaults to `false`.
    pub enabled: bool,
    /// Optional tunnel provider ID used to expose the isolated `127.0.0.1:0` listener.
    pub tunnel_provider_id: Option<String>,
    /// Optional custom public origin override (`https`, or loopback `http`).
    pub public_url: Option<String>,
    /// Authentication toggle matrix and fallback permissions.
    pub auth: McpServerAuthConfig,
}

/// Snapshot emitted to `mcp_server.access.list.response` and `mcp_server.access.changed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerAccessSnapshot {
    /// Valid, readable credentials currently stored in SQLite.
    pub credentials: Vec<McpServerCredential>,
    /// Pending OAuth browser approval requests (supplied by Ticket 05 hook).
    pub approvals: Vec<McpServerApproval>,
}

/// Verified credential metadata returned by [`McpServerCredentialStore::verify_token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedMcpCredential {
    /// Credential ID (16 lowercase hex chars for `pmcp_` tokens).
    pub id: String,
    /// Authentication kind (`token` or `oauth`).
    pub auth_kind: McpServerAuthKind,
    /// Explicit granted additive permissions.
    pub permissions: Vec<DaemonPermission>,
    /// `true` when `last_used_at` crossed the `60_000ms` throttle and was persisted.
    pub last_used_updated: bool,
}

/// Rejection returned when an external `/mcp` HTTP request fails authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAuthRejection {
    /// Formatted `WWW-Authenticate` header value.
    pub www_authenticate: String,
    /// Short, secret-free error description.
    pub description: &'static str,
}

/// Extension hook allowing Ticket 05 to plug OAuth 2.1 + PKCE HTTP routes, approval queues,
/// and approval codes into [`McpServerService`] without modifying Ticket 04 routing or stores.
pub trait McpServerOAuthHook: Send + Sync {
    /// Handles an incoming HTTP request targeting `/oauth/*` or `/.well-known/oauth-*`.
    ///
    /// Returns `Some(response)` if handled, or `None` to fall back to JSON `404`.
    fn handle_http<'a>(
        &'a self,
        req: Request,
        origin_override: Option<String>,
        is_tunnel: bool,
    ) -> BoxFuture<'a, Option<Response>>;

    /// Returns currently pending OAuth approval requests for `mcp_server.access.*`.
    fn pending_approvals(&self) -> Vec<McpServerApproval> {
        Vec::new()
    }

    /// Decides a pending OAuth approval (`mcp_server.approvals.decide.request`).
    fn decide_approval(
        &self,
        _approval_id: &str,
        _decision: McpServerApprovalDecision,
        _permissions: Option<Vec<DaemonPermission>>,
        _caller_permissions: &[DaemonPermission],
    ) -> Result<(), McpServerError> {
        Err(McpServerError::NotImplemented(
            "OAuth approvals are not enabled".to_owned(),
        ))
    }

    /// Mints a one-time pre-authorized approval code (`mcp_server.approval_codes.create.request`).
    fn create_approval_code(
        &self,
        _permissions: Vec<DaemonPermission>,
        _caller_permissions: &[DaemonPermission],
    ) -> Result<(String, String), McpServerError> {
        Err(McpServerError::NotImplemented(
            "OAuth approval codes are not enabled".to_owned(),
        ))
    }

    /// Returns the `resource_metadata` URL appended to `401 WWW-Authenticate` when `auth.oauth`
    /// is enabled.
    fn resource_metadata_url(&self, origin: &str) -> Option<String> {
        let trimmed = origin.trim_end_matches('/');
        if trimmed.is_empty() {
            None
        } else {
            Some(format!("{trimmed}/.well-known/oauth-protected-resource"))
        }
    }

    /// Advances the OAuth hook's internal clock for deterministic TTL testing.
    fn advance_clock_ms(&self, _delta_ms: i64) {}
}

/// Validates a custom external MCP `publicUrl`.
///
/// Rules:
/// - Must be an `https` origin (no path, query, hash, or userinfo), OR
/// - `http` ONLY for loopback hosts (`127.0.0.1`, `localhost`, `[::1]`).
/// - Accepts at most a single bare trailing `/` and strips it when normalizing.
pub fn validate_public_url(raw: &str) -> Result<String, McpServerError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MCP_SERVER_PUBLIC_URL_LEN {
        return Err(McpServerError::InvalidConfig(format!(
            "publicUrl length must be 1..={MAX_MCP_SERVER_PUBLIC_URL_LEN} bytes"
        )));
    }
    let Some((scheme_part, after_scheme)) = trimmed.split_once("://") else {
        return Err(McpServerError::InvalidConfig(
            "publicUrl must be a valid https origin (or http loopback origin)".to_owned(),
        ));
    };
    let scheme_lower = scheme_part.to_ascii_lowercase();
    if scheme_lower != "https" && scheme_lower != "http" {
        return Err(McpServerError::InvalidConfig(
            "publicUrl scheme must be https (or http for loopback hosts)".to_owned(),
        ));
    }
    // Allow a single bare trailing `/` (matching TSX `validatePublicUrl`), while rejecting any
    // path segment, double slash `//`, query (`?`), fragment (`#`), userinfo (`@`), or `\`.
    let authority = after_scheme.strip_suffix('/').unwrap_or(after_scheme);
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('@')
        || authority.contains('\\')
    {
        return Err(McpServerError::InvalidConfig(
            "publicUrl must be an origin without path, query, fragment, or userinfo".to_owned(),
        ));
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| {
        McpServerError::InvalidConfig("publicUrl is not a valid origin URL".to_owned())
    })?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return Err(McpServerError::InvalidConfig(
            "publicUrl must be an origin without path, query, fragment, or userinfo".to_owned(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(McpServerError::InvalidConfig(
            "publicUrl must include a host".to_owned(),
        ));
    };
    let host_lower = host.to_ascii_lowercase();
    let is_loopback = matches!(
        host_lower.as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    );
    if scheme_lower == "http" && !is_loopback {
        return Err(McpServerError::InvalidConfig(
            "publicUrl must use https for non-loopback hosts".to_owned(),
        ));
    }
    Ok(parsed.origin().ascii_serialization())
}

/// Validates and trims a credential label (non-empty after trim, no NUL bytes, `<= 100` bytes).
pub fn validate_credential_label(raw: &str) -> Result<String, McpServerError> {
    if raw.contains('\0') {
        return Err(McpServerError::InvalidConfig(
            "credential label must not contain NUL bytes".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MCP_SERVER_TOKEN_LABEL_LEN {
        return Err(McpServerError::InvalidConfig(format!(
            "credential label length must be 1..={MAX_MCP_SERVER_TOKEN_LABEL_LEN} bytes"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Parses a `pmcp_<16 lowercase hex>_<43 base64url chars>` bearer token strictly.
pub fn parse_pmcp_token(candidate: &str) -> Option<(&str, &str)> {
    if candidate.len() != TOTAL_TOKEN_LEN {
        return None;
    }
    let rest = candidate.strip_prefix(TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    if id.len() != TOKEN_ID_HEX_LEN || secret.len() != TOKEN_SECRET_B64_LEN {
        return None;
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    if !secret
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some((id, secret))
}

/// Computes lowercase hex SHA-256 of `input` (64 hex chars).
pub fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

const fn hex_nibble(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        10..=15 => (b'a' + (v - 10)) as char,
        _ => '0',
    }
}

/// Constant-time byte-slice equality check (never short-circuits on content mismatch).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn dedupe_permissions(perms: &[DaemonPermission]) -> Vec<DaemonPermission> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(perms.len());
    for &p in perms {
        if seen.insert(p) {
            out.push(p);
        }
    }
    out
}

fn permissions_subset(granted: &[DaemonPermission], requested: &[DaemonPermission]) -> bool {
    let held: HashSet<DaemonPermission> = granted.iter().copied().collect();
    requested.iter().all(|p| held.contains(p))
}

fn parse_auth_kind(raw: &str) -> Option<McpServerAuthKind> {
    match raw {
        "token" => Some(McpServerAuthKind::Token),
        "oauth" => Some(McpServerAuthKind::Oauth),
        _ => None,
    }
}

fn auth_kind_str(kind: McpServerAuthKind) -> &'static str {
    match kind {
        McpServerAuthKind::Token => "token",
        McpServerAuthKind::Oauth => "oauth",
    }
}

fn parse_permissions_json_strict(raw: &str) -> Option<Vec<DaemonPermission>> {
    serde_json::from_str::<Vec<DaemonPermission>>(raw).ok()
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn format_ms_iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// SQLite-backed credential store for `mcp_server_credentials` (`token` + `oauth`).
///
/// Enforces:
/// - `pmcp_<16 lowercase hex>_<43 base64url>` token format
/// - SHA-256 hex digest storage & constant-time comparison
/// - Combined cap of [`MAX_MCP_SERVER_CREDENTIALS`] (`200`) in one write transaction
/// - `60_000ms` per-credential `last_used_at` write throttling
/// - Strict read skipping for corrupt/unknown-permission rows (never rewritten/deleted)
pub struct McpServerCredentialStore {
    database: Arc<DaemonDatabase>,
    last_used_written_ms: Mutex<HashMap<String, i64>>,
    clock_offset_ms: AtomicI64,
}

impl std::fmt::Debug for McpServerCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerCredentialStore").finish()
    }
}

impl McpServerCredentialStore {
    /// Wraps the existing `mcp_server_credentials` table in `database` without altering DDL.
    pub fn new(database: Arc<DaemonDatabase>) -> Self {
        Self {
            database,
            last_used_written_ms: Mutex::new(HashMap::new()),
            clock_offset_ms: AtomicI64::new(0),
        }
    }

    /// Advances the internal clock used for `last_used_at` throttling & expiry checks (tests).
    pub fn advance_clock_ms(&self, delta_ms: i64) {
        self.clock_offset_ms.fetch_add(delta_ms, Ordering::AcqRel);
    }

    fn current_ms(&self) -> i64 {
        now_ms().saturating_add(self.clock_offset_ms.load(Ordering::Acquire))
    }

    /// Creates a static `pmcp_` bearer token (`auth_kind = "token"`).
    ///
    /// Returns `(credential_metadata, plaintext_token)`. The plaintext token is never persisted
    /// or returned again.
    pub fn create_token(
        &self,
        label: &str,
        permissions: Vec<DaemonPermission>,
        expires_at: Option<String>,
    ) -> Result<(McpServerCredential, String), McpServerError> {
        self.insert_credential(
            McpServerAuthKind::Token,
            label,
            None,
            permissions,
            expires_at,
        )
    }

    /// Creates an OAuth 2.1 `pmcp_` credential (`auth_kind = "oauth"`) for Ticket 05.
    ///
    /// Shares the combined [`MAX_MCP_SERVER_CREDENTIALS`] (`200`) cap in a single write
    /// transaction with static tokens.
    pub fn create_oauth_credential(
        &self,
        label: &str,
        redirect_host: Option<String>,
        permissions: Vec<DaemonPermission>,
        expires_at: Option<String>,
    ) -> Result<(McpServerCredential, String), McpServerError> {
        let clean_host = redirect_host
            .map(|h| h.trim().to_owned())
            .filter(|h| !h.is_empty());
        self.insert_credential(
            McpServerAuthKind::Oauth,
            label,
            clean_host,
            permissions,
            expires_at,
        )
    }

    fn insert_credential(
        &self,
        auth_kind: McpServerAuthKind,
        label: &str,
        redirect_host: Option<String>,
        permissions: Vec<DaemonPermission>,
        expires_at: Option<String>,
    ) -> Result<(McpServerCredential, String), McpServerError> {
        let clean_label = validate_credential_label(label)?;
        let deduped = dedupe_permissions(&permissions);
        if deduped.is_empty() || deduped.len() > MAX_MCP_SERVER_PERMISSIONS_LEN {
            return Err(McpServerError::InvalidConfig(format!(
                "permissions count must be 1..={MAX_MCP_SERVER_PERMISSIONS_LEN}"
            )));
        }
        let normalized_expires = match expires_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let parsed = DateTime::parse_from_rfc3339(raw).map_err(|_| {
                    McpServerError::InvalidConfig(
                        "expiresAt must be a valid RFC 3339 timestamp".to_owned(),
                    )
                })?;
                Some(
                    parsed
                        .with_timezone(&Utc)
                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                )
            }
            None => None,
        };

        let mut id_bytes = [0u8; TOKEN_ID_BYTES];
        let mut secret_bytes = [0u8; TOKEN_SECRET_BYTES];
        getrandom::fill(&mut id_bytes).map_err(|_| McpServerError::RandomFailure)?;
        getrandom::fill(&mut secret_bytes).map_err(|_| McpServerError::RandomFailure)?;

        let id = hex_encode(&id_bytes);
        let secret = URL_SAFE_NO_PAD.encode(secret_bytes);
        let plaintext = format!("{TOKEN_PREFIX}{id}_{secret}");
        let secret_hash = sha256_hex(secret.as_bytes());
        let perms_json = serde_json::to_string(&deduped)
            .map_err(|err| McpServerError::InvalidConfig(err.to_string()))?;
        let created_at = format_ms_iso(self.current_ms());
        let kind_db = auth_kind_str(auth_kind).to_owned();

        let id_db = id.clone();
        let label_db = clean_label.clone();
        let hash_db = secret_hash;
        let perms_db = perms_json;
        let created_db = created_at.clone();
        let expires_db = normalized_expires.clone();
        let redirect_db = redirect_host.clone();

        let outcome = self.database.write(move |tx| {
            let total: i64 =
                tx.query_row("SELECT COUNT(*) FROM mcp_server_credentials", [], |r| {
                    r.get(0)
                })?;
            if total >= MAX_MCP_SERVER_CREDENTIALS as i64 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO mcp_server_credentials
                    (id, label, secret_hash, permissions_json, created_at, last_used_at, expires_at, auth_kind, redirect_host)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8)",
                params![
                    id_db,
                    label_db,
                    hash_db,
                    perms_db,
                    created_db,
                    expires_db,
                    kind_db,
                    redirect_db
                ],
            )?;
            Ok(true)
        })?;

        if !outcome {
            return Err(McpServerError::CredentialLimit);
        }

        let credential = McpServerCredential {
            id,
            label: clean_label,
            auth_kind: Some(auth_kind),
            redirect_host,
            permissions: deduped,
            created_at,
            last_used_at: None,
            expires_at: normalized_expires,
        };
        Ok((credential, plaintext))
    }

    /// Lists all valid, readable credentials.
    ///
    /// Rows with corrupt JSON permissions, unknown permission strings, or unknown `auth_kind`
    /// are silently omitted and NEVER rewritten or deleted.
    pub fn list_credentials(&self) -> Result<Vec<McpServerCredential>, McpServerError> {
        let rows = self.database.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, label, permissions_json, created_at, last_used_at, expires_at, auth_kind, redirect_host
                 FROM mcp_server_credentials
                 ORDER BY created_at DESC, id ASC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                ))
            })?;
            let mut out = Vec::new();
            for item in mapped {
                let (
                    id,
                    label,
                    permissions_json,
                    created_at,
                    last_used_at,
                    expires_at,
                    auth_kind_raw,
                    redirect_host,
                ) = item?;
                let Some(auth_kind) = parse_auth_kind(&auth_kind_raw) else {
                    continue;
                };
                let Some(permissions) = parse_permissions_json_strict(&permissions_json) else {
                    continue;
                };
                out.push(McpServerCredential {
                    id,
                    label,
                    auth_kind: Some(auth_kind),
                    redirect_host,
                    permissions,
                    created_at,
                    last_used_at,
                    expires_at,
                });
            }
            Ok(out)
        })?;
        Ok(rows)
    }

    /// Revokes a credential by ID. Returns `true` if a row existed and was deleted.
    pub fn revoke_credential(&self, credential_id: &str) -> Result<bool, McpServerError> {
        let trimmed = credential_id.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_MCP_SERVER_CREDENTIAL_ID_LEN {
            return Err(McpServerError::InvalidConfig(format!(
                "credentialId length must be 1..={MAX_MCP_SERVER_CREDENTIAL_ID_LEN} bytes"
            )));
        }
        let id_owned = trimmed.to_owned();
        let deleted = self.database.write(move |tx| {
            let count = tx.execute(
                "DELETE FROM mcp_server_credentials WHERE id = ?1",
                params![id_owned],
            )?;
            Ok(count > 0)
        })?;
        if deleted {
            self.last_used_written_ms
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(trimmed);
        }
        Ok(deleted)
    }

    /// Verifies a presented `pmcp_` token against SQLite using constant-time SHA-256 comparison.
    ///
    /// Enforces `allow_bearer` (`auth_kind = "token"`) and `allow_oauth` (`auth_kind = "oauth"`),
    /// rejects expired tokens, skips corrupt/unknown-permission rows without rewriting them, and
    /// throttles `last_used_at` writes to at most once per `60_000ms` per credential ID.
    pub fn verify_token(
        &self,
        candidate: &str,
        allow_bearer: bool,
        allow_oauth: bool,
    ) -> Option<VerifiedMcpCredential> {
        let (id, secret) = parse_pmcp_token(candidate)?;
        let candidate_hash = sha256_hex(secret.as_bytes());
        let id_owned = id.to_owned();

        let row = self
            .database
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT secret_hash, permissions_json, auth_kind, expires_at, last_used_at
                     FROM mcp_server_credentials
                     WHERE id = ?1",
                )?;
                let mut rows = stmt.query(params![id_owned])?;
                if let Some(r) = rows.next()? {
                    Ok(Some((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    )))
                } else {
                    Ok(None)
                }
            })
            .ok()??;

        let (stored_hash, permissions_json, auth_kind_raw, expires_at, stored_last_used) = row;
        if !constant_time_eq(stored_hash.as_bytes(), candidate_hash.as_bytes()) {
            return None;
        }
        let auth_kind = parse_auth_kind(&auth_kind_raw)?;
        let allowed = match auth_kind {
            McpServerAuthKind::Token => allow_bearer,
            McpServerAuthKind::Oauth => allow_oauth,
        };
        if !allowed {
            return None;
        }
        let permissions = parse_permissions_json_strict(&permissions_json)?;
        let now = self.current_ms();
        if let Some(exp_raw) = expires_at.as_deref() {
            let exp_ms = parse_rfc3339_ms(exp_raw)?;
            if exp_ms <= now {
                return None;
            }
        }

        let last_used_updated = self.maybe_record_last_used(id, stored_last_used.as_deref(), now);
        Some(VerifiedMcpCredential {
            id: id.to_owned(),
            auth_kind,
            permissions,
            last_used_updated,
        })
    }

    fn maybe_record_last_used(&self, id: &str, stored_last_used: Option<&str>, now: i64) -> bool {
        let should_write = {
            let mut guard = self
                .last_used_written_ms
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = guard
                .get(id)
                .copied()
                .or_else(|| stored_last_used.and_then(parse_rfc3339_ms));
            if let Some(prev_ms) = prev
                && now.saturating_sub(prev_ms) < LAST_USED_WRITE_INTERVAL_MS
            {
                guard.entry(id.to_owned()).or_insert(prev_ms);
                false
            } else {
                guard.insert(id.to_owned(), now);
                true
            }
        };
        if !should_write {
            return false;
        }
        let id_db = id.to_owned();
        let ts_db = format_ms_iso(now);
        match self.database.write(move |tx| {
            tx.execute(
                "UPDATE mcp_server_credentials SET last_used_at = ?1 WHERE id = ?2",
                params![ts_db, id_db],
            )?;
            Ok(true)
        }) {
            Ok(true) => true,
            _ => {
                // Roll back in-memory mark on write failure so a later request retries.
                self.last_used_written_ms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id);
                false
            }
        }
    }
}

struct EphemeralTunnelListener {
    addr: SocketAddr,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl EphemeralTunnelListener {
    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

struct RuntimeState {
    config: McpServerConfig,
    ephemeral: Option<EphemeralTunnelListener>,
    tunnel_observer: Option<JoinHandle<()>>,
    startup_task: Option<JoinHandle<()>>,
    tunnel_status_override: Option<McpServerTunnelStatus>,
}

/// Coordinates persisted `daemon.mcpServer` policy, `pmcp_` credentials, dual-toggle HTTP auth,
/// isolated `127.0.0.1:0` tunnel listener lifecycle, and Ticket 05 OAuth hooks.
pub struct McpServerService {
    daemon_config: Arc<DaemonConfigStore>,
    credentials: Arc<McpServerCredentialStore>,
    tunnels: Arc<TunnelManager>,
    tool_catalog: Arc<LyrelToolCatalog>,
    state: Mutex<RuntimeState>,
    reconcile_lock: AsyncMutex<()>,
    main_port: AtomicU16,
    bound_addr: Mutex<Option<SocketAddr>>,
    oauth_hook: Mutex<Option<Arc<dyn McpServerOAuthHook>>>,
    status_tx: broadcast::Sender<McpServerStatus>,
    access_tx: broadcast::Sender<McpServerAccessSnapshot>,
}

impl McpServerService {
    /// Initializes the service from `$LYREL_HOME/lyrel.json` (`daemon.mcpServer`), ignoring any
    /// invalid persisted `publicUrl` with a warning instead of failing startup.
    pub fn new(
        database: Arc<DaemonDatabase>,
        daemon_config: Arc<DaemonConfigStore>,
        tunnels: Arc<TunnelManager>,
        tool_catalog: Arc<LyrelToolCatalog>,
    ) -> Self {
        let loaded = load_mcp_server_config(&daemon_config.get());
        let (status_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (access_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            daemon_config,
            credentials: Arc::new(McpServerCredentialStore::new(database)),
            tunnels,
            tool_catalog,
            state: Mutex::new(RuntimeState {
                config: loaded,
                ephemeral: None,
                tunnel_observer: None,
                startup_task: None,
                tunnel_status_override: None,
            }),
            reconcile_lock: AsyncMutex::new(()),
            main_port: AtomicU16::new(0),
            bound_addr: Mutex::new(None),
            oauth_hook: Mutex::new(None),
            status_tx,
            access_tx,
        }
    }

    /// Returns the underlying SQLite credential store.
    pub fn credentials(&self) -> &Arc<McpServerCredentialStore> {
        &self.credentials
    }

    /// Returns the shared tool catalog projected for external `/mcp` callers.
    pub fn tool_catalog(&self) -> &Arc<LyrelToolCatalog> {
        &self.tool_catalog
    }

    /// Installs the Ticket 05 OAuth 2.1 + PKCE extension hook.
    pub fn set_oauth_hook(&self, hook: Arc<dyn McpServerOAuthHook>) {
        *self.oauth_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    /// Installs the default [`crate::mcp_oauth::McpServerOAuthService`] hook bound weakly to
    /// `self` and backed by `database`.
    pub fn install_default_oauth_hook(self: &Arc<Self>, database: Arc<DaemonDatabase>) {
        let oauth = Arc::new(crate::mcp_oauth::McpServerOAuthService::new(
            database,
            Arc::downgrade(self),
        ));
        self.set_oauth_hook(oauth);
    }

    /// Advances the installed OAuth hook's clock for deterministic TTL testing.
    pub fn advance_oauth_clock_ms(&self, delta_ms: i64) {
        if let Some(hook) = self
            .oauth_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            hook.advance_clock_ms(delta_ms);
        }
    }

    /// Returns the bound main HTTP listener address if recorded via [`Self::start_on_addr`].
    pub fn bound_addr(&self) -> Option<SocketAddr> {
        *self.bound_addr.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the bound main HTTP listener address and reconciles persisted tunnel state.
    pub fn start_on_addr(self: &Arc<Self>, addr: SocketAddr) {
        *self.bound_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
        self.start_on_port(addr.port());
    }

    /// Records the bound main HTTP listener port and reconciles persisted tunnel state if enabled.
    pub fn start_on_port(self: &Arc<Self>, port: u16) {
        self.main_port.store(port, Ordering::Release);
        let should_open = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.enabled && guard.config.tunnel_provider_id.is_some()
        };
        if should_open {
            let svc = Arc::clone(self);
            let task = tokio::spawn(async move {
                let _lock = svc.reconcile_lock.lock().await;
                let (enabled, provider_id) = {
                    let guard = svc.state.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        guard.config.enabled,
                        guard.config.tunnel_provider_id.clone(),
                    )
                };
                if enabled && let Some(pid) = provider_id {
                    svc.ensure_tunnel_observer();
                    svc.open_ephemeral_and_tunnel(&pid).await;
                    svc.notify_status_changed();
                }
            });
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.startup_task = Some(task);
        }
    }

    /// Returns the current ephemeral `127.0.0.1:0` listener address (internal/test use only;
    /// never exposed via protocol or UI).
    pub fn ephemeral_listener_addr(&self) -> Option<SocketAddr> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.ephemeral.as_ref().map(|e| e.addr)
    }

    /// Returns a cloned snapshot of the active [`McpServerConfig`].
    pub fn config(&self) -> McpServerConfig {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .clone()
    }

    /// Returns whether external `/mcp` HTTP serving is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .enabled
    }

    /// Computes the current [`McpServerStatus`] snapshot.
    pub fn status(&self) -> McpServerStatus {
        let (config, status_override) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.config.clone(), guard.tunnel_status_override.clone())
        };
        let tunnel = self.resolve_tunnel_status(&config, status_override);
        let mcp_urls = build_mcp_urls(
            &config,
            self.main_port.load(Ordering::Acquire),
            tunnel.as_ref(),
        );
        McpServerStatus {
            enabled: config.enabled,
            tunnel,
            public_url: config.public_url,
            mcp_urls,
            auth: McpServerAuthSettings {
                bearer_tokens: config.auth.bearer_tokens,
                oauth: Some(config.auth.oauth),
                default_permissions: config.auth.default_permissions,
            },
        }
    }

    /// Builds the current [`McpServerAccessSnapshot`] (credentials + pending OAuth approvals).
    pub fn access_snapshot(&self) -> Result<McpServerAccessSnapshot, McpServerError> {
        let credentials = self.credentials.list_credentials()?;
        let approvals = self
            .oauth_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|h| h.pending_approvals())
            .unwrap_or_default();
        Ok(McpServerAccessSnapshot {
            credentials,
            approvals,
        })
    }

    /// Subscribes to [`McpServerStatus`] change notifications.
    pub fn subscribe_status(&self) -> broadcast::Receiver<McpServerStatus> {
        self.status_tx.subscribe()
    }

    /// Subscribes to [`McpServerAccessSnapshot`] change notifications.
    pub fn subscribe_access(&self) -> broadcast::Receiver<McpServerAccessSnapshot> {
        self.access_tx.subscribe()
    }

    /// Broadcasts the latest [`McpServerStatus`] to all subscribers.
    pub fn notify_status_changed(&self) {
        let _ = self.status_tx.send(self.status());
    }

    /// Broadcasts the latest [`McpServerAccessSnapshot`] to all subscribers.
    pub fn notify_access_changed(&self) {
        if let Ok(snapshot) = self.access_snapshot() {
            let _ = self.access_tx.send(snapshot);
        }
    }

    /// Creates a static `pmcp_` token after enforcing `access.manage` and subset grant checks.
    pub fn create_token(
        &self,
        label: &str,
        permissions: Vec<DaemonPermission>,
        expires_at: Option<String>,
        caller_permissions: &[DaemonPermission],
    ) -> Result<(McpServerCredential, String), McpServerError> {
        if !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(McpServerError::PermissionDenied(
                "access.manage permission is required to create MCP tokens".to_owned(),
            ));
        }
        if !permissions_subset(caller_permissions, &permissions) {
            return Err(McpServerError::PermissionDenied(
                "cannot grant permissions the caller does not hold".to_owned(),
            ));
        }
        let created = self
            .credentials
            .create_token(label, permissions, expires_at)?;
        self.notify_access_changed();
        Ok(created)
    }

    /// Revokes a credential by ID after enforcing `access.manage` and notifies observers.
    pub fn revoke_credential(
        &self,
        credential_id: &str,
        caller_permissions: &[DaemonPermission],
    ) -> Result<bool, McpServerError> {
        if !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(McpServerError::PermissionDenied(
                "access.manage permission is required to revoke MCP credentials".to_owned(),
            ));
        }
        let revoked = self.credentials.revoke_credential(credential_id)?;
        if revoked {
            self.notify_access_changed();
        }
        Ok(revoked)
    }

    /// Delegates `mcp_server.approvals.decide.request` to the Ticket 05 OAuth hook.
    pub fn decide_approval(
        &self,
        approval_id: &str,
        decision: McpServerApprovalDecision,
        permissions: Option<Vec<DaemonPermission>>,
        caller_permissions: &[DaemonPermission],
    ) -> Result<(), McpServerError> {
        let hook = self
            .oauth_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match hook {
            Some(h) => h.decide_approval(approval_id, decision, permissions, caller_permissions),
            None => Err(McpServerError::NotImplemented(
                "OAuth approvals are not enabled".to_owned(),
            )),
        }
    }

    /// Delegates `mcp_server.approval_codes.create.request` to the Ticket 05 OAuth hook.
    pub fn create_approval_code(
        &self,
        permissions: Vec<DaemonPermission>,
        caller_permissions: &[DaemonPermission],
    ) -> Result<(String, String), McpServerError> {
        let hook = self
            .oauth_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match hook {
            Some(h) => h.create_approval_code(permissions, caller_permissions),
            None => Err(McpServerError::NotImplemented(
                "OAuth approval codes are not enabled".to_owned(),
            )),
        }
    }

    /// Dispatches an OAuth / metadata HTTP request to the Ticket 05 hook (JSON `404` when absent).
    pub async fn handle_oauth_http(
        &self,
        req: Request,
        origin_override: Option<String>,
        is_tunnel: bool,
    ) -> Response {
        let hook = self
            .oauth_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(h) = hook
            && let Some(resp) = h.handle_http(req, origin_override, is_tunnel).await
        {
            return resp;
        }
        (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "not_found",
                "message": "OAuth endpoint is not enabled",
            })),
        )
            .into_response()
    }

    /// Applies a tri-state `mcp_server.configure.request` patch atomically with strict guards:
    /// - Enforces field-level `tunnel.manage` / `access.manage` / `defaultPermissions` subset checks.
    /// - Rejects configuring a tunnel while both `bearerTokens` and `oauth` are `false`.
    /// - When removing/changing a tunnel AND changing auth settings, **waits for the old tunnel
    ///   exposure and ephemeral listener to fully close BEFORE applying the new auth policy**.
    pub async fn configure(
        self: &Arc<Self>,
        req: &McpServerConfigureRequest,
        caller_permissions: &[DaemonPermission],
    ) -> Result<McpServerStatus, McpServerError> {
        req.validate()
            .map_err(|err| McpServerError::InvalidConfig(err.to_string()))?;

        let _lock = self.reconcile_lock.lock().await;
        let prev = self.config();
        let mut next = prev.clone();

        if let Some(enabled) = req.enabled {
            next.enabled = enabled;
        }
        match &req.tunnel_provider_id {
            None => {}
            Some(None) => next.tunnel_provider_id = None,
            Some(Some(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN {
                    return Err(McpServerError::InvalidConfig(format!(
                        "tunnelProviderId length must be 1..={MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN} bytes"
                    )));
                }
                next.tunnel_provider_id = Some(trimmed.to_owned());
            }
        }
        match &req.public_url {
            None => {}
            Some(None) => next.public_url = None,
            Some(Some(raw)) => {
                next.public_url = Some(validate_public_url(raw)?);
            }
        }
        if let Some(ref auth_patch) = req.auth {
            if let Some(bearer) = auth_patch.bearer_tokens {
                next.auth.bearer_tokens = bearer;
            }
            if let Some(oauth) = auth_patch.oauth {
                next.auth.oauth = oauth;
            }
            if let Some(ref perms) = auth_patch.default_permissions {
                next.auth.default_permissions = dedupe_permissions(perms);
            }
        }

        // Field-level permission enforcement.
        let network_changed = next.enabled != prev.enabled
            || next.tunnel_provider_id != prev.tunnel_provider_id
            || next.public_url != prev.public_url;
        let auth_changed = next.auth != prev.auth;
        let default_perms_changed = next.auth.default_permissions != prev.auth.default_permissions;

        if network_changed && !caller_permissions.contains(&DaemonPermission::TunnelManage) {
            return Err(McpServerError::PermissionDenied(
                "tunnel.manage permission is required to modify enabled, tunnelProviderId, or publicUrl"
                    .to_owned(),
            ));
        }
        if auth_changed && !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(McpServerError::PermissionDenied(
                "access.manage permission is required to modify external MCP authentication"
                    .to_owned(),
            ));
        }

        // Tunnel guard: never allow a configured tunnel while both auth switches are off.
        let next_open_no_auth = !next.auth.bearer_tokens && !next.auth.oauth;
        let prev_open_no_auth = !prev.auth.bearer_tokens && !prev.auth.oauth;
        if next.tunnel_provider_id.is_some() && next_open_no_auth {
            return Err(McpServerError::InvalidConfig(
                "Cannot configure a tunnel while both bearerTokens and oauth are disabled"
                    .to_owned(),
            ));
        }

        // Subset / privilege-escalation checks for defaultPermissions and disabling all auth.
        if default_perms_changed
            && !permissions_subset(caller_permissions, &next.auth.default_permissions)
        {
            return Err(McpServerError::PermissionDenied(
                "cannot set defaultPermissions containing permissions the caller does not hold"
                    .to_owned(),
            ));
        }
        let turning_both_off = !prev_open_no_auth && next_open_no_auth;
        let adding_endpoint_while_open = next_open_no_auth
            && ((next.enabled && !prev.enabled)
                || next.tunnel_provider_id != prev.tunnel_provider_id
                || next.public_url != prev.public_url);
        if turning_both_off || adding_endpoint_while_open {
            if !caller_permissions.contains(&DaemonPermission::AccessManage) {
                return Err(McpServerError::PermissionDenied(
                    "access.manage permission is required to expose MCP without authentication"
                        .to_owned(),
                ));
            }
            if !permissions_subset(caller_permissions, &next.auth.default_permissions) {
                return Err(McpServerError::PermissionDenied(
                    "caller must hold every permission in defaultPermissions when disabling authentication or adding an unauthenticated endpoint"
                        .to_owned(),
                ));
            }
        }

        // Step 1 (CRITICAL ORDERING): If the old tunnel or ephemeral listener must be torn down,
        // wait for BOTH to fully close BEFORE applying the new auth policy!
        let want_tunnel = next.enabled && next.tunnel_provider_id.is_some();
        let had_tunnel_state = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.ephemeral.is_some()
                || guard.tunnel_status_override.is_some()
                || prev.tunnel_provider_id.is_some()
        };
        let tunnel_needs_teardown = had_tunnel_state
            && (!want_tunnel || next.tunnel_provider_id != prev.tunnel_provider_id);
        if tunnel_needs_teardown {
            self.teardown_tunnel_and_ephemeral().await;
        }

        // Step 2: Persist updated `daemon.mcpServer` (preserving unknown sibling keys) and apply
        // the new config & auth policy in memory.
        let patch = build_config_patch(&next);
        self.daemon_config.apply_patch(&patch)?;
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config = next.clone();
            if !want_tunnel {
                guard.tunnel_status_override = None;
            }
        }

        // Step 3: Start isolated ephemeral listener and tunnel exposure if enabled with a provider.
        if let (true, Some(provider_id)) = (next.enabled, next.tunnel_provider_id.as_deref()) {
            let already_running_same = {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.ephemeral.is_some() && prev.tunnel_provider_id.as_deref() == Some(provider_id)
            };
            if !already_running_same {
                self.ensure_tunnel_observer();
                self.open_ephemeral_and_tunnel(provider_id).await;
            }
        }

        let status = self.status();
        let _ = self.status_tx.send(status.clone());
        Ok(status)
    }

    /// Authenticates an external `/mcp` HTTP request using the `bearerTokens` x `oauth` matrix.
    pub fn authenticate_http(
        &self,
        headers: &HeaderMap,
        request_origin: Option<&str>,
    ) -> Result<ExternalMcpCaller, McpAuthRejection> {
        let auth = self.config().auth;
        let presented = extract_bearer_token(headers);

        // (false, false): ignore presented token and grant defaultPermissions (default []).
        if !auth.bearer_tokens && !auth.oauth {
            return Ok(ExternalMcpCaller {
                credential_id: None,
                auth_kind: None,
                permissions: auth.default_permissions,
            });
        }

        // At least one auth toggle is enabled — NEVER fall back to defaultPermissions!
        if let Some(token) = presented
            && let Some(verified) =
                self.credentials
                    .verify_token(token, auth.bearer_tokens, auth.oauth)
        {
            if verified.last_used_updated {
                self.notify_access_changed();
            }
            return Ok(ExternalMcpCaller {
                credential_id: Some(verified.id),
                auth_kind: Some(verified.auth_kind),
                permissions: verified.permissions,
            });
        }

        let www_authenticate =
            self.build_www_authenticate(presented.is_some(), auth.oauth, request_origin);
        Err(McpAuthRejection {
            www_authenticate,
            description: if presented.is_some() {
                "Invalid or revoked bearer token."
            } else {
                "Bearer token required."
            },
        })
    }

    /// Gracefully stops any startup task, tunnel exposure, ephemeral listener, and observer.
    pub async fn shutdown(&self) {
        let startup = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .startup_task
            .take();
        if let Some(task) = startup {
            let _ = task.await;
        }
        let _lock = self.reconcile_lock.lock().await;
        self.teardown_tunnel_and_ephemeral().await;
        let observer = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tunnel_observer
            .take();
        if let Some(task) = observer {
            task.abort();
            let _ = task.await;
        }
    }

    fn build_www_authenticate(
        &self,
        had_bearer_token: bool,
        oauth_enabled: bool,
        request_origin: Option<&str>,
    ) -> String {
        let mut params = Vec::new();
        if had_bearer_token {
            params.push("error=\"invalid_token\"".to_owned());
        }
        if oauth_enabled && let Some(origin) = self.resolve_metadata_origin(request_origin) {
            let meta_url = self
                .oauth_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|h| h.resource_metadata_url(&origin))
                .unwrap_or_else(|| format!("{origin}/.well-known/oauth-protected-resource"));
            params.push(format!("resource_metadata=\"{meta_url}\""));
        }
        if params.is_empty() {
            "Bearer".to_owned()
        } else {
            format!("Bearer {}", params.join(", "))
        }
    }

    fn resolve_metadata_origin(&self, request_origin: Option<&str>) -> Option<String> {
        if let Some(orig) = request_origin.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(orig.trim_end_matches('/').to_owned());
        }
        let config = self.config();
        if let Some(url) = config.public_url.as_deref() {
            return Some(url.trim_end_matches('/').to_owned());
        }
        if let Some(exp) = self.tunnels.get_exposure(MCP_SERVER_EXPOSURE_ID)
            && let Some(url) = exp.url
        {
            return Some(url.trim_end_matches('/').to_owned());
        }
        let port = self.main_port.load(Ordering::Acquire);
        if port > 0 {
            Some(format!("http://127.0.0.1:{port}"))
        } else {
            None
        }
    }

    fn resolve_tunnel_status(
        &self,
        config: &McpServerConfig,
        status_override: Option<McpServerTunnelStatus>,
    ) -> Option<McpServerTunnelStatus> {
        let provider_id = config.tunnel_provider_id.as_deref()?;
        if let Some(exp) = self.tunnels.get_exposure(MCP_SERVER_EXPOSURE_ID)
            && exp.provider_id == provider_id
        {
            return Some(exposure_to_tunnel_status(exp));
        }
        status_override.filter(|s| s.provider_id == provider_id)
    }

    fn ensure_tunnel_observer(self: &Arc<Self>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.tunnel_observer.is_some() {
            return;
        }
        let mut rx = self.tunnels.subscribe_exposures();
        let svc = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(exp) => {
                        if exp.id == MCP_SERVER_EXPOSURE_ID
                            && let Some(strong) = svc.upgrade()
                        {
                            strong.notify_status_changed();
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        guard.tunnel_observer = Some(task);
    }

    async fn open_ephemeral_and_tunnel(self: &Arc<Self>, provider_id: &str) {
        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => {
                eprintln!("[mcp_server] failed to bind ephemeral tunnel listener: {err}");
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.tunnel_status_override = Some(McpServerTunnelStatus {
                    provider_id: provider_id.to_owned(),
                    state: TunnelExposureState::Error,
                    url: None,
                    stability: None,
                    detail: None,
                    error: Some(format!("Failed to bind ephemeral tunnel listener: {err}")),
                });
                return;
            }
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => {
                eprintln!("[mcp_server] failed to inspect ephemeral listener address: {err}");
                return;
            }
        };
        let shutdown = CancellationToken::new();
        let serve_shutdown = shutdown.clone();
        let app = build_ephemeral_tunnel_router(Arc::clone(self));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    serve_shutdown.cancelled().await;
                })
                .await;
        });
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.ephemeral = Some(EphemeralTunnelListener {
                addr,
                shutdown,
                task,
            });
            guard.tunnel_status_override = None;
        }

        let target = TunnelExposureTarget {
            host: "127.0.0.1".to_owned(),
            port: addr.port(),
            label: Some(MCP_SERVER_EXPOSURE_LABEL.to_owned()),
            slug: Some(MCP_SERVER_EXPOSURE_SLUG.to_owned()),
        };
        if let Err(err) = self
            .tunnels
            .open_exposure(Some(MCP_SERVER_EXPOSURE_ID.to_owned()), provider_id, target)
            .await
        {
            eprintln!("[mcp_server] failed to open tunnel exposure: {err}");
            // Cleanly stop the ephemeral listener if opening the tunnel failed.
            let ephemeral = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ephemeral
                .take();
            if let Some(eph) = ephemeral {
                eph.stop().await;
            }
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.tunnel_status_override = Some(McpServerTunnelStatus {
                provider_id: provider_id.to_owned(),
                state: TunnelExposureState::Error,
                url: None,
                stability: None,
                detail: None,
                error: Some(err.to_string()),
            });
        }
    }

    async fn teardown_tunnel_and_ephemeral(&self) {
        // Close the tunnel exposure first so no external traffic arrives while stopping the socket.
        let _ = self.tunnels.close_exposure(MCP_SERVER_EXPOSURE_ID).await;
        let ephemeral = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ephemeral
            .take();
        if let Some(eph) = ephemeral {
            eph.stop().await;
        }
    }
}

/// Builds the isolated ephemeral `127.0.0.1:0` tunnel listener router.
///
/// Mounts **only** `/mcp` (plus Ticket 05 `/oauth/*` and `/.well-known/oauth-*` hooks).
/// Explicitly refuses `/mcp/agents`, `/ws`, `/api/*`, `/_internal/*`, and all other paths with
/// JSON `404`.
fn build_ephemeral_tunnel_router(service: Arc<McpServerService>) -> Router {
    Router::new()
        .route(EXTERNAL_MCP_PATH, any(tunnel_external_mcp_handler))
        .route("/mcp/{*rest}", any(tunnel_external_mcp_subpath_handler))
        .route(
            "/.well-known/oauth-protected-resource",
            get(tunnel_oauth_handler),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(tunnel_oauth_handler),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(tunnel_oauth_handler),
        )
        .route("/oauth/{*rest}", any(tunnel_oauth_handler))
        .fallback(any(tunnel_not_found_handler))
        .with_state(service)
}

async fn tunnel_external_mcp_subpath_handler(headers: HeaderMap) -> Response {
    if headers.contains_key(ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "forbidden",
                "error_description": "Browser requests are refused.",
            })),
        )
            .into_response();
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": "not_found",
            "message": "MCP endpoint not found",
        })),
    )
        .into_response()
}

async fn tunnel_external_mcp_handler(
    State(service): State<Arc<McpServerService>>,
    req: Request,
) -> Response {
    let tunnel_origin = service
        .tunnels
        .get_exposure(MCP_SERVER_EXPOSURE_ID)
        .and_then(|e| e.url)
        .map(|u| u.trim_end_matches('/').to_owned());
    handle_external_mcp_http_request(&service, req, tunnel_origin.as_deref()).await
}

async fn tunnel_oauth_handler(
    State(service): State<Arc<McpServerService>>,
    req: Request,
) -> Response {
    let tunnel_origin = service
        .tunnels
        .get_exposure(MCP_SERVER_EXPOSURE_ID)
        .and_then(|e| e.url)
        .map(|u| u.trim_end_matches('/').to_owned());
    service.handle_oauth_http(req, tunnel_origin, true).await
}

async fn tunnel_not_found_handler() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": "not_found",
            "message": "Not found",
        })),
    )
        .into_response()
}

/// Shared HTTP handler enforcing all external MCP route guards for both main and tunnel listeners:
/// 1. ANY `Origin` header -> `403` (even when disabled or both auth toggles are off)
/// 2. Disabled -> JSON `404` (never SPA HTML)
/// 3. Non-`POST` method -> `405` with `Allow: POST`
/// 4. Dual-toggle authentication -> `401` with `WWW-Authenticate` on failure
/// 5. Body size limit `MCP_BODY_LIMIT` (`4 MiB`) -> `413`
/// 6. JSON-RPC 2.0 dispatch through [`handle_external_mcp_json_rpc_async`]
pub async fn handle_external_mcp_http_request(
    service: &McpServerService,
    req: Request,
    request_origin: Option<&str>,
) -> Response {
    let headers = req.headers().clone();
    // Hard-reject ANY Origin header (even when disabled or both auth switches are off).
    if headers.contains_key(ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "forbidden",
                "error_description": "Browser requests are refused.",
            })),
        )
            .into_response();
    }

    if !service.is_enabled() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "not_found",
            })),
        )
            .into_response();
    }

    if req.method() != Method::POST {
        let mut resp = (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({
                "error": "method_not_allowed",
                "message": "Only POST is supported on MCP endpoints",
            })),
        )
            .into_response();
        resp.headers_mut()
            .insert(ALLOW, HeaderValue::from_static("POST"));
        return resp;
    }

    let caller = match service.authenticate_http(&headers, request_origin) {
        Ok(c) => c,
        Err(rejection) => {
            let mut resp = (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": "unauthorized",
                    "error_description": rejection.description,
                })),
            )
                .into_response();
            if let Ok(val) = HeaderValue::from_str(&rejection.www_authenticate) {
                resp.headers_mut().insert(WWW_AUTHENTICATE, val);
            }
            return resp;
        }
    };

    let body = match to_bytes(req.into_body(), MCP_BODY_LIMIT).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({
                    "error": "payload_too_large",
                    "message": "MCP request body exceeds 4 MiB limit",
                })),
            )
                .into_response();
        }
    };

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            )
                .into_response();
        }
    };

    match handle_external_mcp_json_rpc_async(service.tool_catalog(), &caller, &payload).await {
        McpHttpReply::Accepted => StatusCode::ACCEPTED.into_response(),
        McpHttpReply::Json(val) => (StatusCode::OK, Json(val)).into_response(),
    }
}

fn load_mcp_server_config(root: &Value) -> McpServerConfig {
    let mut cfg = McpServerConfig::default();
    let Some(node) = root
        .get("daemon")
        .and_then(|d| d.get("mcpServer"))
        .and_then(Value::as_object)
    else {
        return cfg;
    };

    if let Some(enabled) = node.get("enabled").and_then(Value::as_bool) {
        cfg.enabled = enabled;
    }
    if let Some(pid_val) = node.get("tunnelProviderId")
        && let Some(raw) = pid_val.as_str()
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed.len() <= MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN {
            cfg.tunnel_provider_id = Some(trimmed.to_owned());
        } else {
            eprintln!("[mcp_server] ignoring invalid persisted daemon.mcpServer.tunnelProviderId");
        }
    }
    if let Some(url_val) = node.get("publicUrl")
        && let Some(raw) = url_val.as_str()
    {
        match validate_public_url(raw) {
            Ok(normalized) => cfg.public_url = Some(normalized),
            Err(err) => {
                eprintln!(
                    "[mcp_server] ignoring invalid persisted daemon.mcpServer.publicUrl: {err}"
                );
            }
        }
    }
    if let Some(auth_obj) = node.get("auth").and_then(Value::as_object) {
        if let Some(bearer) = auth_obj.get("bearerTokens").and_then(Value::as_bool) {
            cfg.auth.bearer_tokens = bearer;
        }
        if let Some(oauth) = auth_obj.get("oauth").and_then(Value::as_bool) {
            cfg.auth.oauth = oauth;
        }
        if let Some(perms_val) = auth_obj.get("defaultPermissions") {
            match serde_json::from_value::<Vec<DaemonPermission>>(perms_val.clone()) {
                Ok(perms) => cfg.auth.default_permissions = dedupe_permissions(&perms),
                Err(_) => {
                    eprintln!(
                        "[mcp_server] ignoring invalid persisted daemon.mcpServer.auth.defaultPermissions"
                    );
                }
            }
        }
    }
    if cfg.tunnel_provider_id.is_some() && !cfg.auth.bearer_tokens && !cfg.auth.oauth {
        eprintln!(
            "[mcp_server] ignoring persisted daemon.mcpServer.tunnelProviderId because both bearerTokens and oauth are disabled"
        );
        cfg.tunnel_provider_id = None;
    }
    cfg
}

fn build_config_patch(cfg: &McpServerConfig) -> Value {
    json!({
        "daemon": {
            "mcpServer": {
                "enabled": cfg.enabled,
                "tunnelProviderId": cfg.tunnel_provider_id,
                "publicUrl": cfg.public_url,
                "auth": {
                    "bearerTokens": cfg.auth.bearer_tokens,
                    "oauth": cfg.auth.oauth,
                    "defaultPermissions": cfg.auth.default_permissions,
                }
            }
        }
    })
}

fn exposure_to_tunnel_status(exp: TunnelExposure) -> McpServerTunnelStatus {
    McpServerTunnelStatus {
        provider_id: exp.provider_id,
        state: exp.state,
        url: exp.url,
        stability: exp.stability,
        detail: exp.detail,
        error: exp.error,
    }
}

fn build_mcp_urls(
    config: &McpServerConfig,
    main_port: u16,
    tunnel: Option<&McpServerTunnelStatus>,
) -> Vec<String> {
    if !config.enabled {
        return Vec::new();
    }
    let mut urls = Vec::new();
    if let Some(public_url) = config.public_url.as_deref() {
        push_unique(
            &mut urls,
            format!("{}{EXTERNAL_MCP_PATH}", public_url.trim_end_matches('/')),
        );
    }
    if let Some(t) = tunnel
        && t.state == TunnelExposureState::Ready
        && let Some(ref url) = t.url
    {
        push_unique(
            &mut urls,
            format!("{}{EXTERNAL_MCP_PATH}", url.trim_end_matches('/')),
        );
    }
    if main_port > 0 {
        push_unique(
            &mut urls,
            format!("http://127.0.0.1:{main_port}{EXTERNAL_MCP_PATH}"),
        );
    }
    urls
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

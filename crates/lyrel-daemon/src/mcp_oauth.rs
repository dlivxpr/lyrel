//! OAuth 2.1 + PKCE (`S256`) authorization server for external MCP clients.
//!
//! Security invariants:
//! - Dynamic client registration (`POST /oauth/register`) is stateless: `client_id` is an
//!   HMAC-SHA256 signed payload (`<base64url(JSON)>.<base64url(HMAC)>`).
//! - The 32-byte HMAC signing key lives in the existing single-row SQLite table
//!   `mcp_server_oauth_keys (id = 1)`. If that row is corrupt (invalid base64url or length != 32),
//!   ALL OAuth discovery/register/authorize/pending/code/token routes return `503 SigningKeyError`
//!   without EVER overwriting the corrupt row, while existing `pmcp_` tokens keep working on `/mcp`.
//! - Browser OAuth routes allow `Origin` headers (unlike `/mcp` which hard-rejects `Origin -> 403`).
//! - On the main listener, `X-Forwarded-Host` (respecting `X-Forwarded-Proto`) and `Host` are
//!   validated against known origins; unknown hosts return `421 Misdirected Request`. On the
//!   isolated ephemeral tunnel listener, the active tunnel public URL is always used.
//! - Redirect URIs are restricted to exact `https` or RFC 8252 loopback `http` (port ignored
//!   during matching), with `#` fragments and userinfo rejected.
//! - PKCE `S256` is mandatory. Authorization codes live only in memory (TTL `60s`, cap `100`,
//!   evict oldest, single-use even on verification failure). Token exchange issues long-lived
//!   revocable `pmcp_` credentials with NO refresh tokens and `Cache-Control: no-store`.
//! - Pending `ddd-ddd` approvals (TTL `3min`, cap `20`, deduped by `clientId\ncodeChallenge`) fall
//!   back to the `XXXXX-XXXXX` Crockford base32 approval-code entry form when the queue is full.
//! - Approval codes store only SHA-256 digests in memory (TTL `10min`, cap `10`, one-time use).
//! - All HTML rendered from client-supplied values is strictly escaped with CSP headers.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use axum::Json;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, LOCATION, PRAGMA, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::mcp_server::{
    MAX_MCP_SERVER_PERMISSIONS_LEN, McpServerApproval, McpServerApprovalDecision,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::database::DaemonDatabase;
use crate::mcp_server::{
    McpServerError, McpServerOAuthHook, McpServerService, constant_time_eq, sha256_hex,
};
use crate::tunnels::BoxFuture;

/// Maximum accepted form/JSON body size on OAuth endpoints (`16 KiB`).
pub const FORM_BODY_LIMIT: usize = 16 * 1024;
/// Maximum UTF-8 byte length of a dynamically registered `client_name`.
pub const MAX_CLIENT_NAME_LENGTH: usize = 100;
/// Maximum number of `redirect_uris` accepted during dynamic client registration.
pub const MAX_REDIRECT_URIS: usize = 10;
/// Maximum UTF-8 byte length of a single `redirect_uri`.
pub const MAX_REDIRECT_URI_LENGTH: usize = 512;
/// Maximum total length of a signed stateless `client_id`.
pub const MAX_CLIENT_ID_LENGTH: usize = 8192;

/// TTL of a pending `ddd-ddd` browser approval request (`3min`).
pub const PENDING_APPROVAL_TTL_MS: i64 = 3 * 60_000;
/// Maximum concurrent waiting approvals in the `ddd-ddd` queue.
pub const MAX_PENDING_APPROVALS: usize = 20;

/// TTL of an in-memory authorization code (`60s`).
pub const AUTHORIZATION_CODE_TTL_MS: i64 = 60_000;
/// Maximum outstanding authorization codes in memory (oldest evicted on overflow).
pub const MAX_OUTSTANDING_CODES: usize = 100;

/// TTL of a one-time pre-authorized `XXXXX-XXXXX` approval code (`10min`).
pub const APPROVAL_CODE_TTL_MS: i64 = 10 * 60_000;
/// Maximum unconsumed pre-authorized approval codes held in memory.
pub const MAX_APPROVAL_CODES: usize = 10;

/// Crockford base32 alphabet (32 characters; excludes `I`, `L`, `O`, `U`).
const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const APPROVAL_CODE_LEN: usize = 10;

const SIGNING_KEY_LEN: usize = 32;
const CLIENT_ID_SIG_PREFIX: &str = "client-id.";
const APPROVAL_REQ_SIG_PREFIX: &str = "approval-req.";

const HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'";

#[derive(Debug)]
struct SigningKeyError;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientIdPayload {
    v: u8,
    n: String,
    r: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingReqPayload {
    v: u8,
    c: String,
    r: String,
    ch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<String>,
    iss: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    b: Option<String>,
    exp: i64,
}

#[derive(Debug, Clone)]
struct PendingApprovalEntry {
    id: String,
    browser_key: String,
    dedupe_key: String,
    client_id: String,
    client_name: String,
    redirect_uri: String,
    redirect_host: String,
    code_challenge: String,
    state: Option<String>,
    issuer: String,
    verification_code: String,
    created_at_ms: i64,
    expires_at_ms: i64,
}

#[derive(Debug, Clone)]
enum DecidedOutcome {
    Approved { code: String },
    Denied,
}

#[derive(Debug, Clone)]
struct DecidedApprovalEntry {
    redirect_uri: String,
    state: Option<String>,
    issuer: String,
    outcome: DecidedOutcome,
    expires_at_ms: i64,
}

#[derive(Debug, Clone)]
struct AuthCodeEntry {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    redirect_host: String,
    code_challenge: String,
    permissions: Vec<DaemonPermission>,
    expires_at_ms: i64,
    created_seq: u64,
}

struct NewAuthCode {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    redirect_host: String,
    code_challenge: String,
    permissions: Vec<DaemonPermission>,
}

#[derive(Debug, Clone)]
struct ApprovalCodeEntry {
    code_hash: String,
    permissions: Vec<DaemonPermission>,
    expires_at_ms: i64,
}

#[derive(Default)]
struct OAuthMemoryState {
    pending_approvals: Vec<PendingApprovalEntry>,
    decided_approvals: HashMap<String, DecidedApprovalEntry>,
    auth_codes: HashMap<String, AuthCodeEntry>,
    approval_codes: Vec<ApprovalCodeEntry>,
}

/// Stateful OAuth 2.1 + PKCE (`S256`) implementation of [`McpServerOAuthHook`].
pub struct McpServerOAuthService {
    database: Arc<DaemonDatabase>,
    mcp_server: Weak<McpServerService>,
    memory: Mutex<OAuthMemoryState>,
    seq: AtomicU64,
    clock_offset_ms: AtomicI64,
}

impl std::fmt::Debug for McpServerOAuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerOAuthService").finish()
    }
}

impl McpServerOAuthService {
    /// Creates a new OAuth service bound weakly to `mcp_server` (avoiding `Arc` cycles).
    pub fn new(database: Arc<DaemonDatabase>, mcp_server: Weak<McpServerService>) -> Self {
        Self {
            database,
            mcp_server,
            memory: Mutex::new(OAuthMemoryState::default()),
            seq: AtomicU64::new(1),
            clock_offset_ms: AtomicI64::new(0),
        }
    }

    fn current_ms(&self) -> i64 {
        Utc::now()
            .timestamp_millis()
            .saturating_add(self.clock_offset_ms.load(Ordering::Acquire))
    }

    fn mcp_service(&self) -> Option<Arc<McpServerService>> {
        self.mcp_server.upgrade()
    }

    fn notify_access_changed(&self) {
        if let Some(svc) = self.mcp_service() {
            svc.notify_access_changed();
        }
    }

    fn check_existing_signing_key(&self) -> Result<(), SigningKeyError> {
        let row = self
            .database
            .read(|conn| {
                let mut stmt =
                    conn.prepare("SELECT signing_key FROM mcp_server_oauth_keys WHERE id = 1")?;
                let mut rows = stmt.query([])?;
                if let Some(r) = rows.next()? {
                    Ok(Some(r.get::<_, String>(0)?))
                } else {
                    Ok(None)
                }
            })
            .map_err(|_| SigningKeyError)?;

        if let Some(raw) = row {
            let _ = parse_signing_key(&raw)?;
        }
        Ok(())
    }

    fn load_or_create_signing_key(&self) -> Result<[u8; SIGNING_KEY_LEN], SigningKeyError> {
        let existing = self
            .database
            .read(|conn| {
                let mut stmt =
                    conn.prepare("SELECT signing_key FROM mcp_server_oauth_keys WHERE id = 1")?;
                let mut rows = stmt.query([])?;
                if let Some(r) = rows.next()? {
                    Ok(Some(r.get::<_, String>(0)?))
                } else {
                    Ok(None)
                }
            })
            .map_err(|_| SigningKeyError)?;

        if let Some(raw) = existing {
            return parse_signing_key(&raw);
        }

        let mut fresh = [0u8; SIGNING_KEY_LEN];
        getrandom::fill(&mut fresh).map_err(|_| SigningKeyError)?;
        let fresh_b64 = URL_SAFE_NO_PAD.encode(fresh);
        let created_at = format_ms_iso(self.current_ms());

        let outcome = self
            .database
            .write(move |tx| {
                let mut stmt =
                    tx.prepare("SELECT signing_key FROM mcp_server_oauth_keys WHERE id = 1")?;
                let mut rows = stmt.query([])?;
                if let Some(r) = rows.next()? {
                    return Ok(Some(r.get::<_, String>(0)?));
                }
                drop(rows);
                drop(stmt);
                tx.execute(
                    "INSERT INTO mcp_server_oauth_keys (id, signing_key, created_at)
                     VALUES (1, ?1, ?2)",
                    params![fresh_b64, created_at],
                )?;
                Ok(None)
            })
            .map_err(|_| SigningKeyError)?;

        match outcome {
            Some(race_raw) => parse_signing_key(&race_raw),
            None => Ok(fresh),
        }
    }

    fn resolve_issuer(
        &self,
        svc: &McpServerService,
        headers: &HeaderMap,
        origin_override: Option<String>,
        is_tunnel: bool,
    ) -> Result<String, Response> {
        if is_tunnel {
            return match origin_override
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
            {
                Some(origin) => Ok(origin),
                None => Err(json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "tunnel_unavailable",
                    "Active tunnel public URL is not available.",
                )),
            };
        }

        let raw_host_header = headers
            .get("x-forwarded-host")
            .or_else(|| headers.get(HOST))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(raw_host) = raw_host_header else {
            return Err(misdirected_response(None));
        };
        let Some(safe_host) = sanitize_host_header(raw_host) else {
            return Err(misdirected_response(None));
        };

        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|s| s.eq_ignore_ascii_case("https"))
            .map(|_| "https")
            .unwrap_or("http");

        let candidate_url = format!("{proto}://{safe_host}");
        let Ok(parsed) = url::Url::parse(&candidate_url) else {
            return Err(misdirected_response(Some(&safe_host)));
        };
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || parsed.path() != "/"
        {
            return Err(misdirected_response(Some(&safe_host)));
        }
        let candidate_origin = parsed.origin().ascii_serialization();
        let known = build_known_origins(svc.config().public_url.as_deref(), svc.bound_addr());
        if known.contains(&candidate_origin) {
            Ok(candidate_origin)
        } else {
            Err(misdirected_response(Some(&safe_host)))
        }
    }

    fn prune_expired_locked(&self, st: &mut OAuthMemoryState, now: i64) -> bool {
        let before = st.pending_approvals.len();
        st.pending_approvals.retain(|p| p.expires_at_ms > now);
        let removed_pending = st.pending_approvals.len() != before;
        st.decided_approvals.retain(|_, d| d.expires_at_ms > now);
        st.auth_codes.retain(|_, c| c.expires_at_ms > now);
        st.approval_codes.retain(|c| c.expires_at_ms > now);
        removed_pending
    }

    fn issue_auth_code_locked(
        &self,
        st: &mut OAuthMemoryState,
        req: NewAuthCode,
        now: i64,
    ) -> Result<String, ()> {
        st.auth_codes.retain(|_, c| c.expires_at_ms > now);
        while st.auth_codes.len() >= MAX_OUTSTANDING_CODES {
            let oldest_key = st
                .auth_codes
                .iter()
                .min_by_key(|(_, v)| v.created_seq)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                st.auth_codes.remove(&k);
            } else {
                break;
            }
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|_| ())?;
        let code = URL_SAFE_NO_PAD.encode(raw);
        let seq = self.seq.fetch_add(1, Ordering::AcqRel);
        st.auth_codes.insert(
            code.clone(),
            AuthCodeEntry {
                client_id: req.client_id,
                client_name: req.client_name,
                redirect_uri: req.redirect_uri,
                redirect_host: req.redirect_host,
                code_challenge: req.code_challenge,
                permissions: req.permissions,
                expires_at_ms: now.saturating_add(AUTHORIZATION_CODE_TTL_MS),
                created_seq: seq,
            },
        );
        Ok(code)
    }

    async fn handle_protected_resource_metadata(&self, issuer: &str) -> Response {
        if self.check_existing_signing_key().is_err() {
            return signing_key_error_response();
        }
        (
            StatusCode::OK,
            Json(json!({
                "resource": format!("{issuer}/mcp"),
                "authorization_servers": [issuer],
                "bearer_methods_supported": ["header"],
                "resource_name": "Lyrel",
            })),
        )
            .into_response()
    }

    async fn handle_authorization_server_metadata(&self, issuer: &str) -> Response {
        if self.check_existing_signing_key().is_err() {
            return signing_key_error_response();
        }
        (
            StatusCode::OK,
            Json(json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/oauth/authorize"),
                "token_endpoint": format!("{issuer}/oauth/token"),
                "registration_endpoint": format!("{issuer}/oauth/register"),
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
                "authorization_response_iss_parameter_supported": true,
            })),
        )
            .into_response()
    }

    async fn handle_register(&self, req: Request) -> Response {
        if req.method() != Method::POST {
            return json_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Only POST is supported on /oauth/register",
            );
        }
        let Ok(signing_key) = self.load_or_create_signing_key() else {
            return signing_key_error_response();
        };
        let Ok(body) = to_bytes(req.into_body(), FORM_BODY_LIMIT).await else {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Registration body exceeds 16 KiB limit",
            );
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Invalid JSON body",
            );
        };
        let Some(raw_name) = payload.get("client_name").and_then(Value::as_str) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "client_name is required",
            );
        };
        let Some(client_name) = validate_client_name(raw_name) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "client_name must be 1..=100 bytes without NUL characters",
            );
        };
        let Some(raw_uris) = payload.get("redirect_uris").and_then(Value::as_array) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect_uris must be a non-empty array",
            );
        };
        if raw_uris.is_empty() || raw_uris.len() > MAX_REDIRECT_URIS {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect_uris must contain 1..=10 URIs",
            );
        }
        let mut redirect_uris = Vec::with_capacity(raw_uris.len());
        for entry in raw_uris {
            let Some(uri) = entry.as_str() else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_redirect_uri",
                    "redirect_uris entries must be strings",
                );
            };
            if !validate_redirect_uri(uri) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_redirect_uri",
                    "Redirect URI must use https or loopback http (127.0.0.1, localhost, [::1]) without fragments or userinfo",
                );
            }
            redirect_uris.push(uri.to_owned());
        }

        let Some(client_id) = sign_client_id(&signing_key, &client_name, &redirect_uris) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Registered client metadata exceeds maximum client_id length",
            );
        };

        (
            StatusCode::CREATED,
            Json(json!({
                "client_id": client_id,
                "client_name": client_name,
                "redirect_uris": redirect_uris,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code"],
                "response_types": ["code"],
            })),
        )
            .into_response()
    }

    async fn handle_authorize(&self, req: Request, issuer: &str) -> Response {
        if req.method() != Method::GET {
            return json_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Only GET is supported on /oauth/authorize",
            );
        }
        let Ok(signing_key) = self.load_or_create_signing_key() else {
            return signing_key_error_response();
        };

        let query = req.uri().query().unwrap_or("");
        let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();

        let Some(client_id) = params.get("client_id").map(String::as_str) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client",
                "Missing client_id",
            );
        };
        let Some(client_payload) = verify_client_id(client_id, &signing_key) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client",
                "Invalid or unrecognized client_id",
            );
        };

        let Some(redirect_uri) = params.get("redirect_uri").map(String::as_str) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "Missing redirect_uri",
            );
        };
        if !validate_redirect_uri(redirect_uri)
            || !client_payload
                .r
                .iter()
                .any(|reg| redirect_uri_matches(reg, redirect_uri))
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect_uri does not match registered client redirect URIs",
            );
        }

        if params.get("response_type").map(String::as_str) != Some("code") {
            return json_error(
                StatusCode::BAD_REQUEST,
                "unsupported_response_type",
                "Only response_type=code is supported",
            );
        }
        if params.get("code_challenge_method").map(String::as_str) != Some("S256") {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "PKCE code_challenge_method=S256 is required",
            );
        }
        let Some(code_challenge) = params.get("code_challenge").map(String::as_str) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "PKCE code_challenge is required",
            );
        };
        if !is_valid_code_challenge(code_challenge) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "PKCE code_challenge must be 43 base64url characters",
            );
        }

        let state = params.get("state").filter(|s| !s.is_empty()).cloned();
        let redirect_host = extract_redirect_host(redirect_uri);
        let dedupe_key = format!("{client_id}\n{code_challenge}");
        let now = self.current_ms();

        let (result, changed) = {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let mut changed = self.prune_expired_locked(&mut st, now);

            if let Some(existing) = st
                .pending_approvals
                .iter()
                .find(|p| p.dedupe_key == dedupe_key)
            {
                (Ok(existing.browser_key.clone()), changed)
            } else if st.pending_approvals.len() >= MAX_PENDING_APPROVALS {
                (Err(()), changed)
            } else {
                let mut id_bytes = [0u8; 8];
                let mut key_bytes = [0u8; 32];
                let Ok(()) = getrandom::fill(&mut id_bytes) else {
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "Failed to generate approval identifier",
                    );
                };
                let Ok(()) = getrandom::fill(&mut key_bytes) else {
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "Failed to generate browser key",
                    );
                };
                let Ok(verification_code) = generate_ddd_ddd() else {
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "Failed to generate verification code",
                    );
                };
                let browser_key = URL_SAFE_NO_PAD.encode(key_bytes);
                let entry = PendingApprovalEntry {
                    id: hex_encode(&id_bytes),
                    browser_key: browser_key.clone(),
                    dedupe_key,
                    client_id: client_id.to_owned(),
                    client_name: client_payload.n.clone(),
                    redirect_uri: redirect_uri.to_owned(),
                    redirect_host: redirect_host.clone(),
                    code_challenge: code_challenge.to_owned(),
                    state: state.clone(),
                    issuer: issuer.to_owned(),
                    verification_code,
                    created_at_ms: now,
                    expires_at_ms: now.saturating_add(PENDING_APPROVAL_TTL_MS),
                };
                st.pending_approvals.push(entry);
                changed = true;
                (Ok(browser_key), changed)
            }
        };

        if changed {
            self.notify_access_changed();
        }

        match result {
            Ok(browser_key) => redirect_303(&format!("/oauth/authorize/pending/{browser_key}")),
            Err(()) => {
                let signed_req = sign_pending_req(
                    &signing_key,
                    &PendingReqPayload {
                        v: 1,
                        c: client_id.to_owned(),
                        r: redirect_uri.to_owned(),
                        ch: code_challenge.to_owned(),
                        s: state,
                        iss: issuer.to_owned(),
                        b: None,
                        exp: now.saturating_add(PENDING_APPROVAL_TTL_MS),
                    },
                );
                let html = render_approval_code_page(
                    &client_payload.n,
                    &redirect_host,
                    signed_req.as_deref(),
                    Some(
                        "The live approval queue is full. Enter a one-time approval code to continue.",
                    ),
                );
                html_response(StatusCode::OK, html)
            }
        }
    }

    async fn handle_authorize_pending(&self, req: Request, browser_key: &str) -> Response {
        if req.method() != Method::GET {
            return json_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Only GET is supported on /oauth/authorize/pending",
            );
        }
        let Ok(signing_key) = self.load_or_create_signing_key() else {
            return signing_key_error_response();
        };

        let now = self.current_ms();
        let (snapshot, changed) = {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let changed = self.prune_expired_locked(&mut st, now);

            if let Some(decided) = st.decided_approvals.remove(browser_key) {
                (PendingPollResult::Decided(decided), changed)
            } else if let Some(pending) = st
                .pending_approvals
                .iter()
                .find(|p| p.browser_key == browser_key)
                .cloned()
            {
                (PendingPollResult::Waiting(pending), changed)
            } else {
                (PendingPollResult::Gone, changed)
            }
        };

        if changed {
            self.notify_access_changed();
        }

        match snapshot {
            PendingPollResult::Waiting(entry) => {
                let signed_req = sign_pending_req(
                    &signing_key,
                    &PendingReqPayload {
                        v: 1,
                        c: entry.client_id,
                        r: entry.redirect_uri,
                        ch: entry.code_challenge,
                        s: entry.state,
                        iss: entry.issuer,
                        b: Some(entry.browser_key),
                        exp: entry.expires_at_ms,
                    },
                );
                let html = render_waiting_page(
                    &entry.client_name,
                    &entry.redirect_host,
                    &entry.verification_code,
                    signed_req.as_deref(),
                );
                html_response(StatusCode::OK, html)
            }
            PendingPollResult::Decided(decided) => {
                let mut query_pairs = Vec::new();
                match decided.outcome {
                    DecidedOutcome::Approved { code } => query_pairs.push(("code", code)),
                    DecidedOutcome::Denied => {
                        query_pairs.push(("error", "access_denied".to_owned()))
                    }
                }
                if let Some(state) = decided.state {
                    query_pairs.push(("state", state));
                }
                query_pairs.push(("iss", decided.issuer));
                let target = build_callback_url(&decided.redirect_uri, &query_pairs);
                redirect_303(&target)
            }
            PendingPollResult::Gone => html_response(
                StatusCode::GONE,
                render_message_page(
                    "Authorization Expired",
                    "This authorization request has expired or was already completed. Please restart sign-in from your MCP client.",
                ),
            ),
        }
    }

    async fn handle_authorize_code(&self, req: Request, issuer: &str) -> Response {
        match *req.method() {
            Method::GET => {
                if self.check_existing_signing_key().is_err() {
                    return signing_key_error_response();
                }
                let query = req.uri().query().unwrap_or("");
                let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect();
                let signed_req = params.get("req").map(String::as_str);
                let html = render_approval_code_page("MCP Client", "", signed_req, None);
                html_response(StatusCode::OK, html)
            }
            Method::POST => self.handle_authorize_code_submit(req, issuer).await,
            _ => json_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Only GET and POST are supported on /oauth/authorize/code",
            ),
        }
    }

    async fn handle_authorize_code_submit(&self, req: Request, issuer: &str) -> Response {
        let Ok(signing_key) = self.load_or_create_signing_key() else {
            return signing_key_error_response();
        };
        let Ok(body) = to_bytes(req.into_body(), FORM_BODY_LIMIT).await else {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Form body exceeds 16 KiB limit",
            );
        };
        let form: HashMap<String, String> =
            url::form_urlencoded::parse(&body).into_owned().collect();

        let raw_code = form.get("code").map(String::as_str).unwrap_or("");
        let normalized_code = normalize_approval_code(raw_code);

        let now = self.current_ms();
        let req_token = form
            .get("req")
            .map(String::as_str)
            .filter(|s| !s.is_empty());

        let (client_id, redirect_uri, code_challenge, state, req_issuer, browser_key) =
            if let Some(tok) = req_token {
                let Some(payload) = verify_pending_req(tok, &signing_key, now) else {
                    return html_response(
                        StatusCode::BAD_REQUEST,
                        render_message_page(
                            "Invalid Authorization Request",
                            "This authorization request has expired or is invalid. Please restart sign-in from your MCP client.",
                        ),
                    );
                };
                (
                    payload.c,
                    payload.r,
                    payload.ch,
                    payload.s,
                    payload.iss,
                    payload.b,
                )
            } else {
                let Some(cid) = form.get("client_id").filter(|s| !s.is_empty()).cloned() else {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "Missing authorization request parameters",
                    );
                };
                let Some(ruri) = form.get("redirect_uri").filter(|s| !s.is_empty()).cloned() else {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "Missing redirect_uri",
                    );
                };
                if form.get("code_challenge_method").map(String::as_str) != Some("S256") {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "PKCE code_challenge_method=S256 is required",
                    );
                }
                let Some(chal) = form
                    .get("code_challenge")
                    .filter(|s| !s.is_empty())
                    .cloned()
                else {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "Missing code_challenge",
                    );
                };
                let st = form.get("state").filter(|s| !s.is_empty()).cloned();
                (cid, ruri, chal, st, issuer.to_owned(), None)
            };

        let Some(client_payload) = verify_client_id(&client_id, &signing_key) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_client",
                "Invalid or unrecognized client_id",
            );
        };
        if !validate_redirect_uri(&redirect_uri)
            || !client_payload
                .r
                .iter()
                .any(|reg| redirect_uri_matches(reg, &redirect_uri))
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect_uri does not match registered client redirect URIs",
            );
        }
        if !is_valid_code_challenge(&code_challenge) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Invalid PKCE code_challenge",
            );
        }

        let redirect_host = extract_redirect_host(&redirect_uri);
        if normalized_code.len() != APPROVAL_CODE_LEN {
            let html = render_approval_code_page(
                &client_payload.n,
                &redirect_host,
                req_token,
                Some("Invalid approval code format."),
            );
            return html_response(StatusCode::BAD_REQUEST, html);
        }

        let candidate_hash = sha256_hex(normalized_code.as_bytes());
        let (issued_code, access_changed) = {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let mut changed = self.prune_expired_locked(&mut st, now);

            let mut matched_idx = None;
            for (idx, entry) in st.approval_codes.iter().enumerate() {
                if constant_time_eq(entry.code_hash.as_bytes(), candidate_hash.as_bytes()) {
                    matched_idx = Some(idx);
                }
            }

            if let Some(idx) = matched_idx {
                let consumed = st.approval_codes.remove(idx);
                if let Some(ref bkey) = browser_key {
                    let prev_len = st.pending_approvals.len();
                    st.pending_approvals.retain(|p| p.browser_key != *bkey);
                    if st.pending_approvals.len() != prev_len {
                        changed = true;
                    }
                }
                let code = match self.issue_auth_code_locked(
                    &mut st,
                    NewAuthCode {
                        client_id,
                        client_name: client_payload.n.clone(),
                        redirect_uri: redirect_uri.clone(),
                        redirect_host: redirect_host.clone(),
                        code_challenge,
                        permissions: consumed.permissions,
                    },
                    now,
                ) {
                    Ok(c) => c,
                    Err(()) => {
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "server_error",
                            "Failed to issue authorization code",
                        );
                    }
                };
                (Some(code), changed)
            } else {
                (None, changed)
            }
        };

        if access_changed {
            self.notify_access_changed();
        }

        match issued_code {
            Some(code) => {
                let mut pairs = vec![("code", code)];
                if let Some(s) = state {
                    pairs.push(("state", s));
                }
                pairs.push(("iss", req_issuer));
                redirect_303(&build_callback_url(&redirect_uri, &pairs))
            }
            None => {
                let html = render_approval_code_page(
                    &client_payload.n,
                    &redirect_host,
                    req_token,
                    Some("Invalid or expired approval code."),
                );
                html_response(StatusCode::BAD_REQUEST, html)
            }
        }
    }

    async fn handle_token(&self, svc: &McpServerService, req: Request) -> Response {
        if req.method() != Method::POST {
            return token_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid_request",
                "Only POST is supported on /oauth/token",
            );
        }
        let Ok(signing_key) = self.load_or_create_signing_key() else {
            return with_no_store(signing_key_error_response());
        };
        let Ok(body) = to_bytes(req.into_body(), FORM_BODY_LIMIT).await else {
            return token_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "Token request body exceeds 16 KiB limit",
            );
        };
        let form: HashMap<String, String> =
            url::form_urlencoded::parse(&body).into_owned().collect();

        if form.get("grant_type").map(String::as_str) != Some("authorization_code") {
            return token_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "Only grant_type=authorization_code is supported",
            );
        }
        let Some(code) = form
            .get("code")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        else {
            return token_error(StatusCode::BAD_REQUEST, "invalid_request", "Missing code");
        };
        let Some(client_id) = form
            .get("client_id")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        else {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Missing client_id",
            );
        };
        let Some(redirect_uri) = form
            .get("redirect_uri")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        else {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Missing redirect_uri",
            );
        };
        let Some(code_verifier) = form
            .get("code_verifier")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        else {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Missing code_verifier",
            );
        };

        let now = self.current_ms();
        // Single-use: delete the authorization code IMMEDIATELY, even if subsequent checks fail.
        let stored = {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let removed = st.auth_codes.remove(code);
            st.auth_codes.retain(|_, c| c.expires_at_ms > now);
            removed
        };

        let Some(entry) = stored else {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Invalid or expired authorization code",
            );
        };
        if entry.expires_at_ms <= now {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Authorization code expired",
            );
        }
        if !constant_time_eq(entry.client_id.as_bytes(), client_id.as_bytes()) {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "client_id mismatch",
            );
        }
        if verify_client_id(client_id, &signing_key).is_none() {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_client",
                "Invalid client_id signature",
            );
        }
        if !constant_time_eq(entry.redirect_uri.as_bytes(), redirect_uri.as_bytes()) {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "redirect_uri mismatch",
            );
        }
        if !is_valid_code_verifier(code_verifier) {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Invalid PKCE code_verifier format",
            );
        }
        let derived_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
        if !constant_time_eq(
            derived_challenge.as_bytes(),
            entry.code_challenge.as_bytes(),
        ) {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "PKCE code_verifier mismatch",
            );
        }

        let (_cred, plaintext_token) = match svc.credentials().create_oauth_credential(
            &entry.client_name,
            Some(entry.redirect_host),
            entry.permissions,
            None,
        ) {
            Ok(pair) => pair,
            Err(McpServerError::CredentialLimit) => {
                return token_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "temporarily_unavailable",
                    "Maximum external MCP credential limit reached",
                );
            }
            Err(_) => {
                return token_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "Failed to issue access token",
                );
            }
        };

        svc.notify_access_changed();

        with_no_store(
            (
                StatusCode::OK,
                Json(json!({
                    "access_token": plaintext_token,
                    "token_type": "Bearer",
                })),
            )
                .into_response(),
        )
    }
}

enum PendingPollResult {
    Waiting(PendingApprovalEntry),
    Decided(DecidedApprovalEntry),
    Gone,
}

impl McpServerOAuthHook for McpServerOAuthService {
    fn handle_http<'a>(
        &'a self,
        req: Request,
        origin_override: Option<String>,
        is_tunnel: bool,
    ) -> BoxFuture<'a, Option<Response>> {
        Box::pin(async move {
            let svc = self.mcp_service()?;
            let cfg = svc.config();
            if !cfg.enabled || !cfg.auth.oauth {
                return Some(json_error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "OAuth endpoint is not enabled",
                ));
            }

            let path = req.uri().path().to_owned();
            let issuer = match self.resolve_issuer(&svc, req.headers(), origin_override, is_tunnel)
            {
                Ok(iss) => iss,
                Err(resp) => return Some(resp),
            };

            let resp = if path == "/.well-known/oauth-protected-resource"
                || path == "/.well-known/oauth-protected-resource/mcp"
            {
                self.handle_protected_resource_metadata(&issuer).await
            } else if path == "/.well-known/oauth-authorization-server" {
                self.handle_authorization_server_metadata(&issuer).await
            } else if path == "/oauth/register" {
                self.handle_register(req).await
            } else if path == "/oauth/authorize" {
                self.handle_authorize(req, &issuer).await
            } else if let Some(browser_key) = path.strip_prefix("/oauth/authorize/pending/") {
                if browser_key.is_empty() || browser_key.contains('/') {
                    json_error(StatusCode::NOT_FOUND, "not_found", "Unknown pending key")
                } else {
                    self.handle_authorize_pending(req, browser_key).await
                }
            } else if path == "/oauth/authorize/code" {
                self.handle_authorize_code(req, &issuer).await
            } else if path == "/oauth/token" {
                self.handle_token(&svc, req).await
            } else {
                json_error(StatusCode::NOT_FOUND, "not_found", "Unknown OAuth endpoint")
            };
            Some(resp)
        })
    }

    fn pending_approvals(&self) -> Vec<McpServerApproval> {
        let now = self.current_ms();
        let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.prune_expired_locked(&mut st, now);
        st.pending_approvals
            .iter()
            .map(|p| McpServerApproval {
                id: p.id.clone(),
                client_name: p.client_name.clone(),
                redirect_host: p.redirect_host.clone(),
                verification_code: p.verification_code.clone(),
                created_at: format_ms_iso(p.created_at_ms),
                expires_at: format_ms_iso(p.expires_at_ms),
            })
            .collect()
    }

    fn decide_approval(
        &self,
        approval_id: &str,
        decision: McpServerApprovalDecision,
        permissions: Option<Vec<DaemonPermission>>,
        caller_permissions: &[DaemonPermission],
    ) -> Result<(), McpServerError> {
        if !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(McpServerError::PermissionDenied(
                "access.manage permission is required to decide OAuth approvals".to_owned(),
            ));
        }

        let granted_perms = match decision {
            McpServerApprovalDecision::Approve => {
                let raw = permissions.ok_or_else(|| {
                    McpServerError::InvalidConfig(
                        "permissions are required when approving an OAuth request".to_owned(),
                    )
                })?;
                let deduped = dedupe_permissions(&raw);
                if deduped.is_empty() || deduped.len() > MAX_MCP_SERVER_PERMISSIONS_LEN {
                    return Err(McpServerError::InvalidConfig(format!(
                        "permissions count must be 1..={MAX_MCP_SERVER_PERMISSIONS_LEN}"
                    )));
                }
                if !permissions_subset(caller_permissions, &deduped) {
                    return Err(McpServerError::PermissionDenied(
                        "cannot grant permissions the caller does not hold".to_owned(),
                    ));
                }
                Some(deduped)
            }
            McpServerApprovalDecision::Deny => None,
        };

        let now = self.current_ms();
        let (outcome_result, changed) = {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let pruned = self.prune_expired_locked(&mut st, now);

            let Some(pos) = st
                .pending_approvals
                .iter()
                .position(|p| p.id == approval_id)
            else {
                drop(st);
                if pruned {
                    self.notify_access_changed();
                }
                return Err(McpServerError::NotFound(
                    "Pending OAuth approval not found or expired".to_owned(),
                ));
            };
            let pending = st.pending_approvals.remove(pos);

            let decided_outcome = match (decision, granted_perms) {
                (McpServerApprovalDecision::Approve, Some(perms)) => {
                    let code = self
                        .issue_auth_code_locked(
                            &mut st,
                            NewAuthCode {
                                client_id: pending.client_id,
                                client_name: pending.client_name,
                                redirect_uri: pending.redirect_uri.clone(),
                                redirect_host: pending.redirect_host,
                                code_challenge: pending.code_challenge,
                                permissions: perms,
                            },
                            now,
                        )
                        .map_err(|()| McpServerError::RandomFailure)?;
                    DecidedOutcome::Approved { code }
                }
                _ => DecidedOutcome::Denied,
            };

            let keep_until = pending
                .expires_at_ms
                .max(now.saturating_add(AUTHORIZATION_CODE_TTL_MS));
            st.decided_approvals.insert(
                pending.browser_key,
                DecidedApprovalEntry {
                    redirect_uri: pending.redirect_uri,
                    state: pending.state,
                    issuer: pending.issuer,
                    outcome: decided_outcome,
                    expires_at_ms: keep_until,
                },
            );
            (Ok(()), true)
        };

        if changed {
            self.notify_access_changed();
        }
        outcome_result
    }

    fn create_approval_code(
        &self,
        permissions: Vec<DaemonPermission>,
        caller_permissions: &[DaemonPermission],
    ) -> Result<(String, String), McpServerError> {
        if !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(McpServerError::PermissionDenied(
                "access.manage permission is required to create OAuth approval codes".to_owned(),
            ));
        }
        let deduped = dedupe_permissions(&permissions);
        if deduped.is_empty() || deduped.len() > MAX_MCP_SERVER_PERMISSIONS_LEN {
            return Err(McpServerError::InvalidConfig(format!(
                "permissions count must be 1..={MAX_MCP_SERVER_PERMISSIONS_LEN}"
            )));
        }
        if !permissions_subset(caller_permissions, &deduped) {
            return Err(McpServerError::PermissionDenied(
                "cannot grant permissions the caller does not hold".to_owned(),
            ));
        }

        let code = generate_approval_code().map_err(|()| McpServerError::RandomFailure)?;
        let normalized = normalize_approval_code(&code);
        let code_hash = sha256_hex(normalized.as_bytes());
        let now = self.current_ms();
        let expires_at_ms = now.saturating_add(APPROVAL_CODE_TTL_MS);

        {
            let mut st = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.prune_expired_locked(&mut st, now);
            if st.approval_codes.len() >= MAX_APPROVAL_CODES {
                return Err(McpServerError::ApprovalCodeLimit(format!(
                    "maximum unconsumed approval codes ({MAX_APPROVAL_CODES}) reached"
                )));
            }
            st.approval_codes.push(ApprovalCodeEntry {
                code_hash,
                permissions: deduped,
                expires_at_ms,
            });
        }

        Ok((code, format_ms_iso(expires_at_ms)))
    }

    fn advance_clock_ms(&self, delta_ms: i64) {
        self.clock_offset_ms.fetch_add(delta_ms, Ordering::AcqRel);
    }
}

/// Computes RFC 2104 HMAC-SHA256 using only `sha2::Sha256`.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let outer_digest = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_digest);
    out
}

fn parse_signing_key(raw: &str) -> Result<[u8; SIGNING_KEY_LEN], SigningKeyError> {
    let decoded = URL_SAFE_NO_PAD
        .decode(raw.as_bytes())
        .map_err(|_| SigningKeyError)?;
    if decoded.len() != SIGNING_KEY_LEN {
        return Err(SigningKeyError);
    }
    if URL_SAFE_NO_PAD.encode(&decoded) != raw {
        return Err(SigningKeyError);
    }
    let mut key = [0u8; SIGNING_KEY_LEN];
    key.copy_from_slice(&decoded);
    Ok(key)
}

fn sign_client_id(
    key: &[u8; SIGNING_KEY_LEN],
    client_name: &str,
    redirect_uris: &[String],
) -> Option<String> {
    let payload = ClientIdPayload {
        v: 1,
        n: client_name.to_owned(),
        r: redirect_uris.to_vec(),
    };
    let json = serde_json::to_vec(&payload).ok()?;
    let body64 = URL_SAFE_NO_PAD.encode(json);
    let sig_input = format!("{CLIENT_ID_SIG_PREFIX}{body64}");
    let sig64 = URL_SAFE_NO_PAD.encode(hmac_sha256(key, sig_input.as_bytes()));
    let client_id = format!("{body64}.{sig64}");
    if client_id.len() <= MAX_CLIENT_ID_LENGTH {
        Some(client_id)
    } else {
        None
    }
}

fn verify_client_id(client_id: &str, key: &[u8; SIGNING_KEY_LEN]) -> Option<ClientIdPayload> {
    if client_id.is_empty() || client_id.len() > MAX_CLIENT_ID_LENGTH {
        return None;
    }
    let (body64, sig64) = client_id.split_once('.')?;
    if sig64.contains('.') || body64.is_empty() || sig64.is_empty() {
        return None;
    }
    let sig_input = format!("{CLIENT_ID_SIG_PREFIX}{body64}");
    let expected_sig64 = URL_SAFE_NO_PAD.encode(hmac_sha256(key, sig_input.as_bytes()));
    if !constant_time_eq(sig64.as_bytes(), expected_sig64.as_bytes()) {
        return None;
    }
    let json = URL_SAFE_NO_PAD.decode(body64.as_bytes()).ok()?;
    let payload: ClientIdPayload = serde_json::from_slice(&json).ok()?;
    if payload.v != 1 {
        return None;
    }
    let _ = validate_client_name(&payload.n)?;
    if payload.r.is_empty() || payload.r.len() > MAX_REDIRECT_URIS {
        return None;
    }
    if !payload.r.iter().all(|u| validate_redirect_uri(u)) {
        return None;
    }
    Some(payload)
}

fn sign_pending_req(key: &[u8; SIGNING_KEY_LEN], payload: &PendingReqPayload) -> Option<String> {
    let json = serde_json::to_vec(payload).ok()?;
    let body64 = URL_SAFE_NO_PAD.encode(json);
    let sig_input = format!("{APPROVAL_REQ_SIG_PREFIX}{body64}");
    let sig64 = URL_SAFE_NO_PAD.encode(hmac_sha256(key, sig_input.as_bytes()));
    Some(format!("{body64}.{sig64}"))
}

fn verify_pending_req(
    token: &str,
    key: &[u8; SIGNING_KEY_LEN],
    now: i64,
) -> Option<PendingReqPayload> {
    if token.len() > MAX_CLIENT_ID_LENGTH * 2 {
        return None;
    }
    let (body64, sig64) = token.split_once('.')?;
    if sig64.contains('.') {
        return None;
    }
    let sig_input = format!("{APPROVAL_REQ_SIG_PREFIX}{body64}");
    let expected_sig64 = URL_SAFE_NO_PAD.encode(hmac_sha256(key, sig_input.as_bytes()));
    if !constant_time_eq(sig64.as_bytes(), expected_sig64.as_bytes()) {
        return None;
    }
    let json = URL_SAFE_NO_PAD.decode(body64.as_bytes()).ok()?;
    let payload: PendingReqPayload = serde_json::from_slice(&json).ok()?;
    if payload.v != 1 || payload.exp <= now {
        return None;
    }
    Some(payload)
}

fn validate_client_name(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CLIENT_NAME_LENGTH {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    )
}

/// Validates an OAuth redirect URI: `https` OR RFC 8252 loopback `http`, no fragment, no userinfo.
pub fn validate_redirect_uri(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_REDIRECT_URI_LENGTH {
        return false;
    }
    if raw.contains('#') || raw.contains('\\') || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Some((scheme_part, after_scheme)) = raw.split_once("://") else {
        return false;
    };
    let authority = after_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or(after_scheme);
    if authority.contains('@') {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let scheme_lower = scheme_part.to_ascii_lowercase();
    if scheme_lower == "https" {
        !host.is_empty()
    } else if scheme_lower == "http" {
        is_loopback_host(host)
    } else {
        false
    }
}

/// Matches a requested `redirect_uri` against a registered one.
///
/// `https` URIs require exact equality; RFC 8252 loopback `http` URIs ignore the port.
fn redirect_uri_matches(registered: &str, candidate: &str) -> bool {
    if !validate_redirect_uri(registered) || !validate_redirect_uri(candidate) {
        return false;
    }
    let (Ok(reg), Ok(cand)) = (url::Url::parse(registered), url::Url::parse(candidate)) else {
        return false;
    };
    if reg.scheme() == "https" {
        return registered == candidate;
    }
    if reg.scheme() == "http" && cand.scheme() == "http" {
        let Some(rh) = reg.host_str() else {
            return false;
        };
        let Some(ch) = cand.host_str() else {
            return false;
        };
        return is_loopback_host(rh)
            && is_loopback_host(ch)
            && rh.eq_ignore_ascii_case(ch)
            && reg.path() == cand.path()
            && reg.query() == cand.query();
    }
    false
}

fn extract_redirect_host(redirect_uri: &str) -> String {
    url::Url::parse(redirect_uri)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn is_valid_code_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_valid_code_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn generate_ddd_ddd() -> Result<String, ()> {
    // Rejection sample to eliminate modulo bias across [0, 1_000_000).
    let limit = (u32::MAX / 1_000_000) * 1_000_000;
    loop {
        let mut buf = [0u8; 4];
        getrandom::fill(&mut buf).map_err(|_| ())?;
        let n = u32::from_be_bytes(buf);
        if n < limit {
            let v = n % 1_000_000;
            return Ok(format!("{:03}-{:03}", v / 1000, v % 1000));
        }
    }
}

fn generate_approval_code() -> Result<String, ()> {
    let mut bytes = [0u8; APPROVAL_CODE_LEN];
    getrandom::fill(&mut bytes).map_err(|_| ())?;
    let mut out = String::with_capacity(APPROVAL_CODE_LEN + 1);
    for (i, &b) in bytes.iter().enumerate() {
        if i == 5 {
            out.push('-');
        }
        out.push(CROCKFORD_ALPHABET[(b & 0x1f) as usize] as char);
    }
    Ok(out)
}

/// Normalizes a user-supplied Crockford base32 approval code:
/// uppercase, strip spaces and hyphens, map `I`/`L` -> `1`, `O` -> `0`.
pub fn normalize_approval_code(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_whitespace() || ch == '-' {
            continue;
        }
        let upper = ch.to_ascii_uppercase();
        let mapped = match upper {
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        };
        out.push(mapped);
    }
    out
}

fn build_known_origins(
    public_url: Option<&str>,
    bound_addr: Option<SocketAddr>,
) -> HashSet<String> {
    let mut origins = HashSet::new();
    if let Some(pub_url) = public_url
        && let Ok(parsed) = url::Url::parse(pub_url)
    {
        origins.insert(parsed.origin().ascii_serialization());
    }
    if let Some(addr) = bound_addr {
        let port = addr.port();
        if port > 0 {
            for candidate in [
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
                format!("http://[::1]:{port}"),
            ] {
                if let Ok(u) = url::Url::parse(&candidate) {
                    origins.insert(u.origin().ascii_serialization());
                }
            }
            let ip = addr.ip();
            if ip.is_unspecified() {
                // Discover local primary interface IP offline (UDP `connect` emits zero packets).
                let probe_targets: &[(&str, &str)] = match ip {
                    std::net::IpAddr::V4(_) => &[("0.0.0.0:0", "192.0.2.1:80")],
                    std::net::IpAddr::V6(_) => &[
                        ("[::]:0", "[2001:db8::1]:80"),
                        ("0.0.0.0:0", "192.0.2.1:80"),
                    ],
                };
                for (bind_addr, remote_addr) in probe_targets {
                    if let Ok(sock) = std::net::UdpSocket::bind(bind_addr)
                        && sock.connect(remote_addr).is_ok()
                        && let Ok(local) = sock.local_addr()
                    {
                        let local_ip = local.ip();
                        if !local_ip.is_unspecified() {
                            let formatted = match local_ip {
                                std::net::IpAddr::V4(v4) => format!("http://{v4}:{port}"),
                                std::net::IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
                            };
                            if let Ok(u) = url::Url::parse(&formatted) {
                                origins.insert(u.origin().ascii_serialization());
                            }
                        }
                    }
                }
            } else {
                let formatted = match ip {
                    std::net::IpAddr::V4(v4) => format!("http://{v4}:{port}"),
                    std::net::IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
                };
                if let Ok(u) = url::Url::parse(&formatted) {
                    origins.insert(u.origin().ascii_serialization());
                }
            }
        }
    }
    origins
}

fn sanitize_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return None;
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn build_callback_url(redirect_uri: &str, params: &[(&str, String)]) -> String {
    if let Ok(mut parsed) = url::Url::parse(redirect_uri) {
        {
            let mut pairs = parsed.query_pairs_mut();
            for (k, v) in params {
                pairs.append_pair(k, v);
            }
        }
        parsed.into()
    } else {
        redirect_uri.to_owned()
    }
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_waiting_page(
    client_name: &str,
    redirect_host: &str,
    verification_code: &str,
    signed_req: Option<&str>,
) -> String {
    let name_esc = escape_html(client_name);
    let host_esc = escape_html(redirect_host);
    let code_esc = escape_html(verification_code);
    let alt_link = match signed_req {
        Some(req) => format!(
            "<p class=\"hint\"><a href=\"/oauth/authorize/code?req={}\">Use a one-time approval code instead</a></p>",
            escape_html(req)
        ),
        None => String::new(),
    };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta http-equiv=\"refresh\" content=\"2\">\
<title>Lyrel MCP Authorization</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:440px;margin:64px auto;padding:24px;color:#111;background:#fafafa}}\
.card{{background:#fff;border:1px solid #e5e7eb;border-radius:12px;padding:24px;text-align:center}}\
.code{{font-family:ui-monospace,monospace;font-size:32px;letter-spacing:0.12em;margin:20px 0;font-weight:700}}\
.hint{{font-size:13px;color:#52525b;margin-top:16px}}</style></head>\
<body><div class=\"card\"><h1>Approve MCP Access</h1>\
<p><strong>{name_esc}</strong> ({host_esc}) is requesting access to your Lyrel daemon.</p>\
<p>Confirm this verification code in Lyrel:</p>\
<div class=\"code\">{code_esc}</div>\
<p class=\"hint\">Waiting for approval… This page refreshes automatically.</p>{alt_link}</div></body></html>"
    )
}

fn render_approval_code_page(
    client_name: &str,
    redirect_host: &str,
    signed_req: Option<&str>,
    error_message: Option<&str>,
) -> String {
    let name_esc = escape_html(client_name);
    let host_part = if redirect_host.is_empty() {
        String::new()
    } else {
        format!(" ({})", escape_html(redirect_host))
    };
    let hidden_req = match signed_req {
        Some(req) => format!(
            "<input type=\"hidden\" name=\"req\" value=\"{}\">",
            escape_html(req)
        ),
        None => String::new(),
    };
    let err_html = match error_message {
        Some(msg) => format!("<p class=\"error\">{}</p>", escape_html(msg)),
        None => String::new(),
    };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Enter Approval Code</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:440px;margin:64px auto;padding:24px;color:#111;background:#fafafa}}\
.card{{background:#fff;border:1px solid #e5e7eb;border-radius:12px;padding:24px}}\
input[type=text]{{width:100%;box-sizing:border-box;font-family:ui-monospace,monospace;font-size:20px;padding:10px;border:1px solid #d4d4d8;border-radius:8px;letter-spacing:0.1em;text-transform:uppercase}}\
button{{margin-top:12px;width:100%;padding:10px;border:0;border-radius:8px;background:#111;color:#fff;font-size:15px;cursor:pointer}}\
.error{{color:#b91c1c;font-size:14px}}</style></head>\
<body><div class=\"card\"><h1>Enter Approval Code</h1>\
<p>Authorize <strong>{name_esc}</strong>{host_part} with a one-time <code>XXXXX-XXXXX</code> code generated in Lyrel Settings.</p>\
{err_html}<form method=\"post\" action=\"/oauth/authorize/code\">{hidden_req}\
<input type=\"text\" name=\"code\" placeholder=\"XXXXX-XXXXX\" autocomplete=\"one-time-code\" required>\
<button type=\"submit\">Authorize</button></form></div></body></html>"
    )
}

fn render_message_page(title: &str, message: &str) -> String {
    let title_esc = escape_html(title);
    let msg_esc = escape_html(message);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{title_esc}</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:440px;margin:64px auto;padding:24px;color:#111;background:#fafafa}}\
.card{{background:#fff;border:1px solid #e5e7eb;border-radius:12px;padding:24px}}</style></head>\
<body><div class=\"card\"><h1>{title_esc}</h1><p>{msg_esc}</p></div></body></html>"
    )
}

fn html_response(status: StatusCode, html: String) -> Response {
    let mut resp = (status, html).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(HTML_CSP));
    resp.headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp.headers_mut()
        .insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

fn redirect_303(location: &str) -> Response {
    let mut resp = StatusCode::SEE_OTHER.into_response();
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(LOCATION, val);
    }
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn with_no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

fn token_error(status: StatusCode, code: &str, description: &str) -> Response {
    with_no_store(json_error(status, code, description))
}

fn signing_key_error_response() -> Response {
    json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "SigningKeyError",
        "OAuth signing key is damaged or unreadable; existing tokens remain valid.",
    )
}

fn misdirected_response(host: Option<&str>) -> Response {
    let msg = match host {
        Some(h) => format!(
            "Unknown host '{h}'. Add this origin as a custom publicUrl in external MCP Server settings."
        ),
        None => "Unknown or missing Host header. Add this origin as a custom publicUrl in external MCP Server settings.".to_owned(),
    };
    json_error(StatusCode::MISDIRECTED_REQUEST, "misdirected_request", &msg)
}

fn json_error(status: StatusCode, code: &str, description: &str) -> Response {
    (
        status,
        Json(json!({
            "error": code,
            "error_description": description,
        })),
    )
        .into_response()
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

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn format_ms_iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_known_origins_handles_unspecified_bind_without_opening_wildcard() {
        let addr: SocketAddr = "0.0.0.0:6789".parse().unwrap();
        let origins = build_known_origins(None, Some(addr));
        assert!(origins.contains("http://127.0.0.1:6789"));
        assert!(origins.contains("http://localhost:6789"));
        assert!(origins.contains("http://[::1]:6789"));
        assert!(!origins.contains("http://evil.example:6789"));
    }
}

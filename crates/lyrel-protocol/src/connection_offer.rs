//! Connection offer wire codec (Paseo `v0.22.4` `v: 2` / `v: 3`) with mandatory `protected` security.
//!
//! Pure Rust, zero external URL/base64 dependencies, and `wasm32-unknown-unknown` clean.
//! Offers that omit `minimumSecurityMode` or attempt to downgrade to any value other than
//! `"protected"` are rejected unconditionally.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical prefix for self-proving relay preimage route IDs.
pub const RELAY_ROUTE_ID_PREFIX: &str = "rt-";
/// Exact character length of a valid `v: 3` relay route ID (`"rt-"` + 52 base32lower chars).
pub const RELAY_ROUTE_ID_LEN: usize = 55;
/// Exact URL fragment prefix carrying a base64url-encoded connection offer.
pub const OFFER_FRAGMENT_PREFIX: &str = "#offer=";
/// Exact URL fragment prefix carrying a percent-encoded `relay://` connection URI.
pub const CONNECT_FRAGMENT_PREFIX: &str = "#connect=";
/// Canonical required security mode string on the wire.
pub const REQUIRED_SECURITY_MODE: &str = "protected";
/// Default hosted relay endpoint matching Paseo `v0.22.4`.
pub const DEFAULT_RELAY_ENDPOINT: &str = "relay.paseo.sh:443";
/// Current relay wire protocol version string.
pub const CURRENT_RELAY_PROTOCOL_VERSION: &str = "2";

/// Stable machine-readable error codes for connection offer and pairing link validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionOfferErrorCode {
    /// Input JSON or structure was malformed.
    InvalidPayload,
    /// Offer version was neither `2` nor `3`.
    UnsupportedVersion,
    /// A required field or query parameter was missing or empty.
    MissingField,
    /// A field or query parameter had an invalid type or value.
    InvalidField,
    /// `minimumSecurityMode` / `security` was missing or not `"protected"`.
    ProtectedSecurityRequired,
    /// `relay.routeId` / `route` did not match `^rt-[a-z2-7]{52}$`.
    InvalidRouteId,
    /// Offer fragment was not valid unpadded base64url.
    InvalidBase64Url,
    /// Decoded bytes were not valid strict UTF-8.
    InvalidUtf8,
    /// Pairing or connection URI syntax was invalid.
    InvalidUrl,
    /// URI scheme is not permitted for pairing or connection links.
    UnsupportedScheme,
    /// URI path or identifier contained traversal segments or forbidden separators.
    PathTraversal,
    /// A single-valued query parameter appeared more than once.
    DuplicateParameter,
    /// Endpoint `host:port` or `[ipv6]:port` was malformed.
    InvalidHostPort,
    /// Invitation token was empty or contained control characters.
    InvalidInviteToken,
    /// Relay endpoint was invalid.
    InvalidEndpoint,
}

impl ConnectionOfferErrorCode {
    /// Returns the stable snake_case wire error code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidPayload => "invalid_payload",
            Self::UnsupportedVersion => "unsupported_version",
            Self::MissingField => "missing_field",
            Self::InvalidField => "invalid_field",
            Self::ProtectedSecurityRequired => "protected_security_required",
            Self::InvalidRouteId => "invalid_route_id",
            Self::InvalidBase64Url => "invalid_base64url",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::InvalidUrl => "invalid_url",
            Self::UnsupportedScheme => "unsupported_scheme",
            Self::PathTraversal => "path_traversal",
            Self::DuplicateParameter => "duplicate_parameter",
            Self::InvalidHostPort => "invalid_host_port",
            Self::InvalidInviteToken => "invalid_invite_token",
            Self::InvalidEndpoint => "invalid_endpoint",
        }
    }
}

/// Error returned when constructing, encoding, or parsing offers and pairing links.
///
/// Error messages never echo credentials, invite tokens, passwords, or private keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionOfferError {
    /// Stable programmatic error code.
    pub code: ConnectionOfferErrorCode,
    /// Redacted human-readable diagnostic message.
    pub message: String,
}

impl ConnectionOfferError {
    /// Constructs a new error without echoing sensitive input values.
    pub fn new(code: ConnectionOfferErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ConnectionOfferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ConnectionOfferError {}

/// Mandatory security mode carried in Lyrel connection offers.
///
/// Only `Protected` (`"protected"`) exists; legacy/unprotected modes are intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MinimumSecurityMode {
    /// Noise `NK` end-to-end protected security (`"protected"`).
    Protected,
}

impl MinimumSecurityMode {
    /// Returns `"protected"`.
    pub const fn as_str(self) -> &'static str {
        REQUIRED_SECURITY_MODE
    }
}

/// Relay descriptor inside a `v: 2` connection offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionOfferRelayV2 {
    /// Relay `host:port` (IPv6 hosts bracketed).
    pub endpoint: String,
    /// Optional explicit TLS flag for reaching the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_tls: Option<bool>,
}

/// Relay descriptor inside a `v: 3` connection offer carrying a rotatable `rt-*` route ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionOfferRelayV3 {
    /// Relay `host:port` (IPv6 hosts bracketed).
    pub endpoint: String,
    /// Optional explicit TLS flag for reaching the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_tls: Option<bool>,
    /// Self-proving relay route ID matching `^rt-[a-z2-7]{52}$`.
    pub route_id: String,
}

/// Relay-only pairing offer (`v: 2`), always enforcing `minimumSecurityMode: "protected"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionOfferV2 {
    /// Wire schema version (always `2`).
    pub v: u8,
    /// Stable daemon server identifier.
    pub server_id: String,
    /// Base64-encoded daemon Noise static public key.
    pub daemon_public_key_b64: String,
    /// Relay rendezvous endpoint configuration.
    pub relay: ConnectionOfferRelayV2,
    /// Mandatory minimum security mode (always `"protected"`).
    pub minimum_security_mode: MinimumSecurityMode,
    /// Optional single-use pairing invitation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
}

/// Relay-only pairing offer (`v: 3`) with rotatable `relay.routeId`, always enforcing `"protected"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionOfferV3 {
    /// Wire schema version (always `3`).
    pub v: u8,
    /// Stable daemon server identifier.
    pub server_id: String,
    /// Base64-encoded daemon Noise static public key.
    pub daemon_public_key_b64: String,
    /// Relay rendezvous endpoint and route ID configuration.
    pub relay: ConnectionOfferRelayV3,
    /// Mandatory minimum security mode (always `"protected"`).
    pub minimum_security_mode: MinimumSecurityMode,
    /// Optional single-use pairing invitation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
}

/// Validated Paseo `v0.22.4` connection offer (`v: 2` or `v: 3`) requiring `security=protected`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionOffer {
    /// Version 2 offer using `serverId` as the relay rendezvous slot.
    V2(ConnectionOfferV2),
    /// Version 3 offer using a rotatable `rt-*` route ID as the relay rendezvous slot.
    V3(ConnectionOfferV3),
}

impl Serialize for ConnectionOffer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::V2(offer) => offer.serialize(serializer),
            Self::V3(offer) => offer.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ConnectionOffer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        parse_connection_offer(&value).map_err(serde::de::Error::custom)
    }
}

impl ConnectionOffer {
    /// Constructs a validated `v: 2` offer enforcing `minimumSecurityMode: "protected"`.
    pub fn new_v2(
        server_id: &str,
        daemon_public_key_b64: &str,
        endpoint: &str,
        use_tls: Option<bool>,
        invite: Option<String>,
    ) -> Result<Self, ConnectionOfferError> {
        validate_non_empty_id(server_id, "serverId")?;
        validate_non_empty_field(daemon_public_key_b64, "daemonPublicKeyB64")?;
        let endpoint = normalize_offer_endpoint(endpoint)?;
        let invite = normalize_optional_invite(invite)?;
        Ok(Self::V2(ConnectionOfferV2 {
            v: 2,
            server_id: server_id.to_owned(),
            daemon_public_key_b64: daemon_public_key_b64.to_owned(),
            relay: ConnectionOfferRelayV2 { endpoint, use_tls },
            minimum_security_mode: MinimumSecurityMode::Protected,
            invite,
        }))
    }

    /// Constructs a validated `v: 3` offer enforcing `minimumSecurityMode: "protected"` and `rt-*` route ID.
    pub fn new_v3(
        server_id: &str,
        daemon_public_key_b64: &str,
        endpoint: &str,
        use_tls: Option<bool>,
        route_id: &str,
        invite: Option<String>,
    ) -> Result<Self, ConnectionOfferError> {
        validate_non_empty_id(server_id, "serverId")?;
        validate_non_empty_field(daemon_public_key_b64, "daemonPublicKeyB64")?;
        let endpoint = normalize_offer_endpoint(endpoint)?;
        if !is_relay_preimage_route_id(route_id) {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidRouteId,
                "relay routeId must match ^rt-[a-z2-7]{52}$",
            ));
        }
        let invite = normalize_optional_invite(invite)?;
        Ok(Self::V3(ConnectionOfferV3 {
            v: 3,
            server_id: server_id.to_owned(),
            daemon_public_key_b64: daemon_public_key_b64.to_owned(),
            relay: ConnectionOfferRelayV3 {
                endpoint,
                use_tls,
                route_id: route_id.to_owned(),
            },
            minimum_security_mode: MinimumSecurityMode::Protected,
            invite,
        }))
    }

    /// Returns a clone of this offer with `invite` set after validating the token.
    pub fn with_invite(&self, token: &str) -> Result<Self, ConnectionOfferError> {
        validate_invite_token(token)?;
        let mut next = self.clone();
        match &mut next {
            Self::V2(o) => o.invite = Some(token.to_owned()),
            Self::V3(o) => o.invite = Some(token.to_owned()),
        }
        Ok(next)
    }

    /// Wire version (`2` or `3`).
    pub const fn version(&self) -> u8 {
        match self {
            Self::V2(_) => 2,
            Self::V3(_) => 3,
        }
    }

    /// Daemon `serverId`.
    pub fn server_id(&self) -> &str {
        match self {
            Self::V2(o) => &o.server_id,
            Self::V3(o) => &o.server_id,
        }
    }

    /// Base64-encoded daemon public key.
    pub fn daemon_public_key_b64(&self) -> &str {
        match self {
            Self::V2(o) => &o.daemon_public_key_b64,
            Self::V3(o) => &o.daemon_public_key_b64,
        }
    }

    /// Relay `host:port` endpoint.
    pub fn endpoint(&self) -> &str {
        match self {
            Self::V2(o) => &o.relay.endpoint,
            Self::V3(o) => &o.relay.endpoint,
        }
    }

    /// Optional explicit relay TLS preference.
    pub const fn use_tls(&self) -> Option<bool> {
        match self {
            Self::V2(o) => o.relay.use_tls,
            Self::V3(o) => o.relay.use_tls,
        }
    }

    /// Optional `v: 3` rotatable route ID.
    pub fn route_id(&self) -> Option<&str> {
        match self {
            Self::V2(_) => None,
            Self::V3(o) => Some(&o.relay.route_id),
        }
    }

    /// Always [`MinimumSecurityMode::Protected`].
    pub const fn minimum_security_mode(&self) -> MinimumSecurityMode {
        match self {
            Self::V2(o) => o.minimum_security_mode,
            Self::V3(o) => o.minimum_security_mode,
        }
    }

    /// Optional single-use pairing invitation token.
    pub fn invite(&self) -> Option<&str> {
        match self {
            Self::V2(o) => o.invite.as_deref(),
            Self::V3(o) => o.invite.as_deref(),
        }
    }
}

/// Returns `true` if `value` starts with the reserved `rt-` prefix (case-insensitive).
pub fn is_reserved_relay_route_id(value: &str) -> bool {
    value.len() >= 3 && value[..3].eq_ignore_ascii_case(RELAY_ROUTE_ID_PREFIX)
}

/// Returns `true` if `value` strictly matches `^rt-[a-z2-7]{52}$`.
pub fn is_relay_preimage_route_id(value: &str) -> bool {
    if value.len() != RELAY_ROUTE_ID_LEN || !value.starts_with(RELAY_ROUTE_ID_PREFIX) {
        return false;
    }
    value[RELAY_ROUTE_ID_PREFIX.len()..]
        .bytes()
        .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// Validates and parses a JSON value into a [`ConnectionOffer`].
///
/// Rejects any offer missing `minimumSecurityMode` or declaring a value other than `"protected"`.
/// Unknown extra fields on the offer or `relay` object are ignored for forward compatibility.
pub fn parse_connection_offer(payload: &Value) -> Result<ConnectionOffer, ConnectionOfferError> {
    let obj = payload.as_object().ok_or_else(|| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidPayload,
            "connection offer payload must be a JSON object",
        )
    })?;

    let version = match obj.get("v") {
        Some(Value::Number(n)) if n.as_u64() == Some(2) => 2u8,
        Some(Value::Number(n)) if n.as_u64() == Some(3) => 3u8,
        _ => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::UnsupportedVersion,
                "connection offer version must be 2 or 3",
            ));
        }
    };

    let server_id = read_required_str(obj, "serverId")?;
    let daemon_public_key_b64 = read_required_str(obj, "daemonPublicKeyB64")?;

    match obj.get("minimumSecurityMode").and_then(Value::as_str) {
        Some(REQUIRED_SECURITY_MODE) => {}
        _ => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::ProtectedSecurityRequired,
                "connection offer must declare minimumSecurityMode: \"protected\"",
            ));
        }
    }

    let invite = match obj.get("invite") {
        None => None,
        Some(Value::String(s)) => {
            validate_invite_token(s)?;
            Some(s.clone())
        }
        Some(_) => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidInviteToken,
                "connection offer invite must be a non-empty string",
            ));
        }
    };

    let relay = obj.get("relay").and_then(Value::as_object).ok_or_else(|| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidField,
            "connection offer relay must be a JSON object",
        )
    })?;

    let endpoint = read_required_str(relay, "endpoint")?;
    let use_tls = match relay.get("useTls") {
        None => None,
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidField,
                "connection offer relay.useTls must be a boolean",
            ));
        }
    };

    if version == 3 {
        let route_id = relay
            .get("routeId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidRouteId,
                    "v3 connection offer requires relay.routeId",
                )
            })?;
        ConnectionOffer::new_v3(
            server_id,
            daemon_public_key_b64,
            endpoint,
            use_tls,
            route_id,
            invite,
        )
    } else {
        ConnectionOffer::new_v2(server_id, daemon_public_key_b64, endpoint, use_tls, invite)
    }
}

/// Validates and encodes a [`ConnectionOffer`] as unpadded base64url JSON.
pub fn encode_connection_offer(offer: &ConnectionOffer) -> Result<String, ConnectionOfferError> {
    // Re-validate invariant fields before encoding.
    let value = serde_json::to_value(offer).map_err(|err| {
        ConnectionOfferError::new(ConnectionOfferErrorCode::InvalidPayload, err.to_string())
    })?;
    let normalized = parse_connection_offer(&value)?;
    let json = serde_json::to_string(&normalized).map_err(|err| {
        ConnectionOfferError::new(ConnectionOfferErrorCode::InvalidPayload, err.to_string())
    })?;
    Ok(base64url_encode(json.as_bytes()))
}

/// Strictly decodes an unpadded base64url UTF-8 JSON offer fragment payload.
pub fn decode_offer_fragment_payload(encoded: &str) -> Result<Value, ConnectionOfferError> {
    let bytes = base64url_decode(encoded)?;
    let json = std::str::from_utf8(&bytes).map_err(|_| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUtf8,
            "offer fragment payload is not valid UTF-8",
        )
    })?;
    serde_json::from_str(json).map_err(|_| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidPayload,
            "offer fragment payload is not valid JSON",
        )
    })
}

/// Parses a pairing URL containing `#offer=<base64url>`.
///
/// Returns `Ok(None)` when the input has no `#offer=` fragment.
/// Rejects unsupported schemes, path traversal, malformed fragments, or downgraded offers.
pub fn parse_connection_offer_from_url(
    input: &str,
) -> Result<Option<ConnectionOffer>, ConnectionOfferError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(fragment_idx) = trimmed.find(OFFER_FRAGMENT_PREFIX) else {
        return Ok(None);
    };
    let base = &trimmed[..fragment_idx];
    validate_offer_base_url(base)?;

    let encoded = trimmed[fragment_idx + OFFER_FRAGMENT_PREFIX.len()..].trim();
    if encoded.is_empty() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::MissingField,
            "offer fragment is empty",
        ));
    }
    if encoded.contains('#') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "offer fragment must not contain additional '#'",
        ));
    }
    let payload = decode_offer_fragment_payload(encoded)?;
    parse_connection_offer(&payload).map(Some)
}

/// Validates the base URL (everything before `#offer=` or `#connect=`) for scheme and traversal safety.
pub(crate) fn validate_offer_base_url(base: &str) -> Result<String, ConnectionOfferError> {
    if has_ascii_control(base) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "URL contains control characters",
        ));
    }
    let Some(colon_idx) = base.find(':') else {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "pairing URL must include an explicit scheme",
        ));
    };
    let scheme = base[..colon_idx].to_ascii_lowercase();
    let rest = &base[colon_idx + 1..];
    let after_slashes = rest.strip_prefix("//").ok_or_else(|| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "pairing URL must use '://' authority syntax",
        )
    })?;

    let (authority, path_and_query) = match after_slashes.find(['/', '?']) {
        Some(idx) => (&after_slashes[..idx], &after_slashes[idx..]),
        None => (after_slashes, ""),
    };

    if authority.is_empty() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "pairing URL host is required",
        ));
    }
    if authority.contains('@') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "pairing URL userinfo is not permitted",
        ));
    }

    let path = match path_and_query.find('?') {
        Some(idx) => &path_and_query[..idx],
        None => path_and_query,
    };
    validate_no_path_traversal(path)?;

    match scheme.as_str() {
        "https" => {}
        "http" => {
            let host = extract_authority_host(authority)?;
            if !is_loopback_host(host) {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::UnsupportedScheme,
                    "insecure http:// pairing URLs are only permitted on loopback hosts",
                ));
            }
        }
        "lyrel" | "paseo" => {
            if !authority.eq_ignore_ascii_case("pair") {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidUrl,
                    "deep-link pairing URLs must target the 'pair' host",
                ));
            }
            if !path.is_empty() && path != "/" {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::PathTraversal,
                    "deep-link pairing URLs must not include subpaths",
                ));
            }
        }
        _ => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::UnsupportedScheme,
                "unsupported pairing URL scheme",
            ));
        }
    }

    Ok(scheme)
}

/// Checks whether a URL path contains traversal sequences, backslashes, or encoded separators.
pub(crate) fn validate_no_path_traversal(path: &str) -> Result<(), ConnectionOfferError> {
    if path.contains('\\') || has_ascii_control(path) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::PathTraversal,
            "path contains forbidden characters",
        ));
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") || lower.contains("%00") {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::PathTraversal,
            "path contains forbidden percent-encoded separators",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        let decoded = percent_decode_component(segment)?;
        if decoded == "."
            || decoded == ".."
            || decoded.contains('/')
            || decoded.contains('\\')
            || decoded.contains('\0')
        {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::PathTraversal,
                "path contains traversal segment",
            ));
        }
    }
    Ok(())
}

/// Returns `true` if `host` is a loopback hostname or IP (IPv4, IPv6, or IPv4-mapped IPv6).
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if trimmed == "localhost" || trimmed.ends_with(".localhost") {
        return true;
    }
    if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
        return v4.is_loopback();
    }
    if let Ok(v6) = trimmed.parse::<Ipv6Addr>() {
        if v6.is_loopback() {
            return true;
        }
        if let Some(mapped) = v6.to_ipv4_mapped() {
            return mapped.is_loopback();
        }
    }
    false
}

pub(crate) fn extract_authority_host(authority: &str) -> Result<&str, ConnectionOfferError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidHostPort,
                "unterminated IPv6 host literal",
            )
        })?;
        return Ok(&rest[..end]);
    }
    Ok(authority.split(':').next().unwrap_or(authority))
}

pub(crate) fn has_ascii_control(input: &str) -> bool {
    input.bytes().any(|b| b < 0x20 || b == 0x7f)
}

pub(crate) fn validate_non_empty_field(
    value: &str,
    name: &str,
) -> Result<(), ConnectionOfferError> {
    if value.is_empty() || has_ascii_control(value) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::MissingField,
            format!("{name} must be a non-empty string without control characters"),
        ));
    }
    Ok(())
}

pub(crate) fn validate_non_empty_id(value: &str, name: &str) -> Result<(), ConnectionOfferError> {
    validate_non_empty_field(value, name)?;
    if value == "." || value == ".." || value.contains('/') || value.contains('\\') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::PathTraversal,
            format!("{name} must not contain path separators or traversal segments"),
        ));
    }
    Ok(())
}

pub(crate) fn validate_invite_token(token: &str) -> Result<(), ConnectionOfferError> {
    if token.is_empty() || has_ascii_control(token) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidInviteToken,
            "invite token must be non-empty and free of control characters",
        ));
    }
    Ok(())
}

fn normalize_optional_invite(
    invite: Option<String>,
) -> Result<Option<String>, ConnectionOfferError> {
    match invite {
        None => Ok(None),
        Some(token) => {
            validate_invite_token(&token)?;
            Ok(Some(token))
        }
    }
}

fn normalize_offer_endpoint(endpoint: &str) -> Result<String, ConnectionOfferError> {
    let parts = crate::invite_links::parse_host_port(endpoint).map_err(|_| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidEndpoint,
            "relay endpoint must be valid host:port or [ipv6]:port",
        )
    })?;
    Ok(if parts.is_ipv6 {
        format!("[{}]:{}", parts.host, parts.port)
    } else {
        format!("{}:{}", parts.host, parts.port)
    })
}

fn read_required_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, ConnectionOfferError> {
    match obj.get(key).and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Ok(s),
        _ => Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::MissingField,
            format!("missing or invalid string field '{key}'"),
        )),
    }
}

/// Encodes bytes as RFC 4648 unpadded base64url.
pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let (chunks, remainder) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match remainder {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        _ => {}
    }
    out
}

/// Strictly decodes RFC 4648 unpadded base64url (rejects padding, non-URL chars, and non-zero trailing bits).
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, ConnectionOfferError> {
    if input.is_empty() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidBase64Url,
            "empty base64url input",
        ));
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidBase64Url,
            "invalid base64url length",
        ));
    }
    let mut vals = Vec::with_capacity(bytes.len());
    for &b in bytes {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidBase64Url,
                    "invalid character in base64url payload",
                ));
            }
        };
        vals.push(v);
    }

    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let (chunks, remainder) = vals.as_chunks::<4>();
    for c in chunks {
        out.push((c[0] << 2) | (c[1] >> 4));
        out.push((c[1] << 4) | (c[2] >> 2));
        out.push((c[2] << 6) | c[3]);
    }
    match remainder {
        [a, b] => {
            if (b & 0x0f) != 0 {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidBase64Url,
                    "non-zero trailing bits in base64url payload",
                ));
            }
            out.push((a << 2) | (b >> 4));
        }
        [a, b, c] => {
            if (c & 0x03) != 0 {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidBase64Url,
                    "non-zero trailing bits in base64url payload",
                ));
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => {}
    }
    Ok(out)
}

/// Percent-encodes a UTF-8 component using RFC 3986 unreserved characters (`A-Za-z0-9-_.~`).
pub fn percent_encode_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Strictly percent-decodes a UTF-8 component (rejects truncated/invalid `%XX` escapes and invalid UTF-8).
pub fn percent_decode_component(input: &str) -> Result<String, ConnectionOfferError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidUrl,
                    "truncated percent-escape sequence",
                ));
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or_else(|| {
                ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidUrl,
                    "invalid hex digit in percent-escape sequence",
                )
            })?;
            let lo = hex_nibble(bytes[i + 2]).ok_or_else(|| {
                ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidUrl,
                    "invalid hex digit in percent-escape sequence",
                )
            })?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUtf8,
            "percent-decoded component is not valid UTF-8",
        )
    })
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

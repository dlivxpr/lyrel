//! **Pairing invitation** link composition, deep-link parsing, and relay/direct endpoint helpers.
//!
//! Pure Rust, zero external URL dependencies, and `wasm32-unknown-unknown` clean.
//! Matches Paseo `v0.22.4` `invite-links.ts` / `daemon-endpoints.ts` wire conventions while
//! mandating `security=protected` on all relay offers and URIs, rejecting illegal schemes and
//! path traversal, and omitting unreachable loopback / unspecified `direct` endpoints.

use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use crate::connection_offer::{
    CONNECT_FRAGMENT_PREFIX, CURRENT_RELAY_PROTOCOL_VERSION, ConnectionOffer, ConnectionOfferError,
    ConnectionOfferErrorCode, OFFER_FRAGMENT_PREFIX, REQUIRED_SECURITY_MODE,
    decode_offer_fragment_payload, encode_connection_offer, has_ascii_control,
    is_relay_preimage_route_id, parse_connection_offer, percent_decode_component,
    percent_encode_component, validate_invite_token, validate_no_path_traversal,
    validate_non_empty_id, validate_offer_base_url,
};

/// Parsed `host:port` or `[ipv6]:port` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPortParts {
    /// Hostname or IP literal (without surrounding IPv6 brackets).
    pub host: String,
    /// TCP port (`1..=65535`).
    pub port: u16,
    /// Whether `host` was originally bracketed as an IPv6 literal.
    pub is_ipv6: bool,
}

/// Role parameter passed on relay WebSocket URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelayRole {
    /// Daemon server side.
    Server,
    /// Connecting client side.
    Client,
}

impl RelayRole {
    /// Returns the wire query value (`"server"` or `"client"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
        }
    }
}

/// Direct daemon endpoint advertised inside an invitation bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectEndpoint {
    /// `host:port`, with IPv6 hosts bracketed (e.g. `[2001:db8::7]:6789`).
    pub host_port: String,
    /// Whether the daemon expects TLS on this direct endpoint.
    pub use_tls: bool,
}

/// Composed **Pairing invitation** links matching Paseo `v0.22.4` `InviteLinks`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteLinks {
    /// App pairing link carrying `#offer=` with `minimumSecurityMode: "protected"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Relay CLI/SDK pairing URI carrying `security=protected` and `invite=...`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// Direct TCP pairing URI for reachable non-loopback, non-unspecified addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<String>,
}

/// Parsed `relay://` connection URI (always enforcing `security=protected`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConnectionUri {
    /// Validated `v: 2` or `v: 3` connection offer (with `invite` when present).
    pub offer: ConnectionOffer,
    /// Optional daemon password query parameter.
    pub password: Option<String>,
}

/// Parsed `tcp://` direct connection URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectConnectionUri {
    /// Hostname or IP literal (without surrounding IPv6 brackets).
    pub host: String,
    /// TCP port (`1..=65535`).
    pub port: u16,
    /// Whether the host is an IPv6 literal.
    pub is_ipv6: bool,
    /// Whether `ssl=true` was specified.
    pub use_tls: bool,
    /// Optional daemon password query parameter.
    pub password: Option<String>,
    /// Optional single-use pairing invitation token.
    pub invite: Option<String>,
}

/// Result of parsing any supported **Pairing invitation** link or deep link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPairingLink {
    /// App or deep-link URL carrying `#offer=<base64url>` (`lyrel://pair`, `paseo://pair`, `https://`, loopback `http://`).
    Offer {
        /// Normalized lowercase URI scheme (e.g. `"lyrel"`, `"paseo"`, `"https"`).
        scheme: String,
        /// Validated protected connection offer.
        offer: ConnectionOffer,
    },
    /// `relay://` URI or `#connect=` deep link carrying a protected offer.
    Relay {
        /// Validated protected connection offer.
        offer: ConnectionOffer,
        /// Optional daemon password.
        password: Option<String>,
    },
    /// Direct `tcp://` pairing URI.
    Direct(DirectConnectionUri),
    /// Short invitation deep link (`lyrel://pair?invite=...`, `lyrel://pair/<code>`, `paseo://invite/<code>`).
    InviteCode {
        /// Normalized lowercase URI scheme.
        scheme: String,
        /// Validated opaque invitation code.
        invite: String,
    },
}

/// Parses `host:port` or `[ipv6]:port`, rejecting unbracketed IPv6, control chars, and invalid ports.
pub fn parse_host_port(input: &str) -> Result<HostPortParts, ConnectionOfferError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || has_ascii_control(trimmed) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "host:port is required",
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('@') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "host:port must not contain slashes, backslashes, or userinfo",
        ));
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some(close_idx) = rest.find(']') else {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidHostPort,
                "unterminated IPv6 literal",
            ));
        };
        let host = rest[..close_idx].trim();
        let after = &rest[close_idx + 1..];
        let Some(port_str) = after.strip_prefix(':') else {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidHostPort,
                "IPv6 endpoint must include ':port'",
            ));
        };
        if host.is_empty() || host.parse::<Ipv6Addr>().is_err() {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidHostPort,
                "invalid IPv6 address literal",
            ));
        }
        let port = parse_port(port_str)?;
        return Ok(HostPortParts {
            host: host.to_owned(),
            port,
            is_ipv6: true,
        });
    }

    let Some(colon_idx) = trimmed.rfind(':') else {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "endpoint must be host:port",
        ));
    };
    let host = trimmed[..colon_idx].trim();
    let port_str = &trimmed[colon_idx + 1..];
    // Reject unbracketed IPv6 literals such as "2001:db8::7:6789".
    if host.is_empty() || host.contains(':') || host.contains('[') || host.contains(']') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "IPv6 hosts must be bracketed",
        ));
    }
    if host.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "host must not contain whitespace",
        ));
    }
    let port = parse_port(port_str)?;
    Ok(HostPortParts {
        host: host.to_owned(),
        port,
        is_ipv6: false,
    })
}

/// Normalizes a `host:port` endpoint string.
pub fn normalize_host_port(input: &str) -> Result<String, ConnectionOfferError> {
    let parts = parse_host_port(input)?;
    Ok(format_host_port(&parts.host, parts.port, parts.is_ipv6))
}

fn format_host_port(host: &str, port: u16, is_ipv6: bool) -> String {
    if is_ipv6 {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Returns `true` for loopback hostnames (`localhost`, `*.localhost`) and loopback IPs
/// (`127.0.0.0/8`, `::1`, `::ffff:127.0.0.0/8`).
pub fn is_loopback_host(host: &str) -> bool {
    crate::connection_offer::is_loopback_host(host)
}

/// Returns `true` for unspecified wildcard addresses (`0.0.0.0`, `::`, `0:0:0:0:0:0:0:0`,
/// `::ffff:0.0.0.0`, `::ffff:0:0`).
pub fn is_unspecified_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
        return v4.is_unspecified();
    }
    if let Ok(v6) = trimmed.parse::<Ipv6Addr>() {
        if v6.is_unspecified() {
            return true;
        }
        if let Some(mapped) = v6.to_ipv4_mapped() {
            return mapped.is_unspecified();
        }
    }
    false
}

/// Returns `true` when a direct address cannot be reached by a remote teammate.
pub fn is_unreachable_direct_host(host: &str) -> bool {
    is_unspecified_host(host) || is_loopback_host(host)
}

/// Composes `app`, `relay`, and `direct` **Pairing invitation** links for an invite token.
///
/// - `app` and `relay` carry `minimumSecurityMode: "protected"` / `security=protected`.
/// - `direct` is omitted for loopback, unspecified (`0.0.0.0`, `::`, `::ffff:0:0`), or
///   unparseable endpoints (such as Unix socket paths or unbracketed IPv6).
/// - If `relay_pairing_url` is provided and carries a downgraded or malformed `#offer=`,
///   this returns an error rather than emitting insecure links.
pub fn compose_invite_links(
    token: &str,
    relay_pairing_url: Option<&str>,
    direct_endpoint: Option<&DirectEndpoint>,
) -> Result<InviteLinks, ConnectionOfferError> {
    validate_invite_token(token)?;

    let (app, relay) = match relay_pairing_url {
        None => (None, None),
        Some(pairing_url) => compose_relay_links(token, pairing_url)?,
    };
    let direct = match direct_endpoint {
        None => None,
        Some(endpoint) => compose_direct_link(token, endpoint),
    };

    Ok(InviteLinks { app, relay, direct })
}

fn compose_relay_links(
    token: &str,
    pairing_url: &str,
) -> Result<(Option<String>, Option<String>), ConnectionOfferError> {
    let trimmed = pairing_url.trim();
    let Some(fragment_idx) = trimmed.find(OFFER_FRAGMENT_PREFIX) else {
        return Ok((None, None));
    };
    let base = &trimmed[..fragment_idx];
    validate_offer_base_url(base)?;
    let encoded_fragment = trimmed[fragment_idx + OFFER_FRAGMENT_PREFIX.len()..].trim();
    let payload = decode_offer_fragment_payload(encoded_fragment)?;
    let offer = parse_connection_offer(&payload)?;
    let invited = offer.with_invite(token)?;
    let encoded = encode_connection_offer(&invited)?;
    let app = format!("{base}{OFFER_FRAGMENT_PREFIX}{encoded}");
    let relay = serialize_relay_connection_uri(&RelayConnectionUri {
        offer: invited,
        password: None,
    })?;
    Ok((Some(app), Some(relay)))
}

fn compose_direct_link(token: &str, endpoint: &DirectEndpoint) -> Option<String> {
    let parts = parse_host_port(&endpoint.host_port).ok()?;
    if is_unreachable_direct_host(&parts.host) {
        return None;
    }
    Some(serialize_direct_connection_uri(&DirectConnectionUri {
        host: parts.host,
        port: parts.port,
        is_ipv6: parts.is_ipv6,
        use_tls: endpoint.use_tls,
        password: None,
        invite: Some(token.to_owned()),
    }))
}

/// Serializes a `relay://` URI, always emitting `security=protected`.
pub fn serialize_relay_connection_uri(
    parts: &RelayConnectionUri,
) -> Result<String, ConnectionOfferError> {
    let mut params: Vec<(&'static str, String)> = Vec::with_capacity(6);
    params.push((
        "key",
        percent_encode_component(parts.offer.daemon_public_key_b64()),
    ));
    let mut use_tls = parts.offer.use_tls();
    if let Some(route_id) = parts.offer.route_id() {
        if !is_relay_preimage_route_id(route_id) {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::InvalidRouteId,
                "relay routeId must match ^rt-[a-z2-7]{52}$",
            ));
        }
        params.push(("route", percent_encode_component(route_id)));
        if use_tls.is_none() {
            use_tls = Some(should_use_tls_for_default_hosted_relay(
                parts.offer.endpoint(),
            ));
        }
    }
    if use_tls == Some(true) {
        params.push(("ssl", "true".to_owned()));
    }
    params.push(("security", REQUIRED_SECURITY_MODE.to_owned()));
    if let Some(password) = parts.password.as_deref()
        && !password.is_empty()
    {
        params.push(("password", percent_encode_component(password)));
    }
    if let Some(invite) = parts.offer.invite() {
        validate_invite_token(invite)?;
        params.push(("invite", percent_encode_component(invite)));
    }
    let query = params
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let server_id = percent_encode_component(parts.offer.server_id());
    Ok(format!(
        "relay://{}/{server_id}?{query}",
        parts.offer.endpoint()
    ))
}

/// Serializes a direct `tcp://` pairing URI.
pub fn serialize_direct_connection_uri(parts: &DirectConnectionUri) -> String {
    let host_port = format_host_port(&parts.host, parts.port, parts.is_ipv6);
    let mut params: Vec<(&'static str, String)> = Vec::with_capacity(3);
    if parts.use_tls {
        params.push(("ssl", "true".to_owned()));
    }
    if let Some(password) = parts.password.as_deref()
        && !password.is_empty()
    {
        params.push(("password", percent_encode_component(password)));
    }
    if let Some(invite) = parts.invite.as_deref()
        && !invite.is_empty()
    {
        params.push(("invite", percent_encode_component(invite)));
    }
    if params.is_empty() {
        format!("tcp://{host_port}/")
    } else {
        let query = params
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        format!("tcp://{host_port}?{query}")
    }
}

/// Parses a `relay://` URI (or `#connect=<encoded relay://...>` deep link).
///
/// Rejects missing or non-`"protected"` `security`, duplicate single-valued query params,
/// userinfo, illegal schemes, and path traversal inside `serverId`.
pub fn parse_relay_connection_uri(input: &str) -> Result<RelayConnectionUri, ConnectionOfferError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || has_ascii_control(trimmed) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "relay connection URI is required",
        ));
    }

    let uri_owned: String;
    let uri = if let Some(connect_idx) = trimmed.find(CONNECT_FRAGMENT_PREFIX) {
        let base = &trimmed[..connect_idx];
        validate_offer_base_url(base)?;
        let encoded = trimmed[connect_idx + CONNECT_FRAGMENT_PREFIX.len()..].trim();
        if encoded.is_empty() {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::MissingField,
                "connect fragment is empty",
            ));
        }
        uri_owned = percent_decode_component(encoded)?;
        &uri_owned
    } else {
        trimmed
    };

    let (scheme, authority, path, query, fragment) = split_uri_parts(uri)?;
    if scheme != "relay" {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "relay connection URI scheme must be relay:",
        ));
    }
    if fragment.is_some() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "relay connection URI must not contain a fragment",
        ));
    }
    if authority.contains('@') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "relay connection URI userinfo is not permitted",
        ));
    }
    let endpoint = normalize_host_port(authority)?;
    let raw_server_id = path.strip_prefix('/').unwrap_or(path);
    if raw_server_id.is_empty() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::MissingField,
            "relay connection URI requires a serverId",
        ));
    }
    validate_no_path_traversal(path)?;
    let server_id = percent_decode_component(raw_server_id)?;
    validate_non_empty_id(&server_id, "serverId")?;

    let params = parse_query_params(query.unwrap_or(""))?;
    let security = read_single_param(&params, "security")?;
    if security.as_deref() != Some(REQUIRED_SECURITY_MODE) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::ProtectedSecurityRequired,
            "relay connection URI must specify security=protected",
        ));
    }
    let key = read_single_param(&params, "key")?.ok_or_else(|| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::MissingField,
            "relay connection URI requires key parameter",
        )
    })?;
    let route_id = read_single_param(&params, "route")?;
    let password = read_single_param(&params, "password")?.filter(|p| !p.is_empty());
    let invite = read_single_param(&params, "invite")?.filter(|i| !i.is_empty());
    let use_tls = read_single_param(&params, "ssl")?.as_deref() == Some("true");

    let offer = match route_id.as_deref() {
        Some(route) => {
            ConnectionOffer::new_v3(&server_id, &key, &endpoint, Some(use_tls), route, invite)?
        }
        None => ConnectionOffer::new_v2(&server_id, &key, &endpoint, Some(use_tls), invite)?,
    };

    Ok(RelayConnectionUri { offer, password })
}

/// Parses a `tcp://` direct connection URI.
pub fn parse_direct_connection_uri(
    input: &str,
) -> Result<DirectConnectionUri, ConnectionOfferError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || has_ascii_control(trimmed) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "direct connection URI is required",
        ));
    }
    let (scheme, authority, path, query, fragment) = split_uri_parts(trimmed)?;
    if scheme != "tcp" {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "direct connection URI scheme must be tcp:",
        ));
    }
    if fragment.is_some() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "direct connection URI must not contain a fragment",
        ));
    }
    if authority.contains('@') {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "direct connection URI userinfo is not permitted",
        ));
    }
    validate_no_path_traversal(path)?;
    if !path.is_empty() && path != "/" {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::PathTraversal,
            "direct connection URI must not include a path",
        ));
    }
    let parts = parse_host_port(authority)?;
    let params = parse_query_params(query.unwrap_or(""))?;
    let use_tls = read_single_param(&params, "ssl")?.as_deref() == Some("true");
    let password = read_single_param(&params, "password")?.filter(|p| !p.is_empty());
    let invite = read_single_param(&params, "invite")?.filter(|i| !i.is_empty());
    if let Some(ref token) = invite {
        validate_invite_token(token)?;
    }

    Ok(DirectConnectionUri {
        host: parts.host,
        port: parts.port,
        is_ipv6: parts.is_ipv6,
        use_tls,
        password,
        invite,
    })
}

/// Unified parser for **Pairing invitation** links and `lyrel://` / `paseo://` deep links.
///
/// Accepts:
/// - `lyrel://pair#offer=<base64url>` and `paseo://pair#offer=<base64url>`
/// - `https://...#offer=<base64url>` (and loopback `http://...#offer=<base64url>`)
/// - `lyrel://pair#connect=<encoded relay://...>`, `paseo://pair#connect=...`, `https://...#connect=...`
/// - `relay://...` (requiring `security=protected`)
/// - `tcp://...`
///
/// Rejects illegal schemes, userinfo, duplicate params, path traversal, and downgraded offers.
pub fn parse_pairing_link(input: &str) -> Result<ParsedPairingLink, ConnectionOfferError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || has_ascii_control(trimmed) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "pairing link is required",
        ));
    }
    let Some(colon_idx) = trimmed.find(':') else {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "pairing link must include an explicit scheme",
        ));
    };
    let scheme = trimmed[..colon_idx].to_ascii_lowercase();
    match scheme.as_str() {
        "relay" => {
            let parsed = parse_relay_connection_uri(trimmed)?;
            Ok(ParsedPairingLink::Relay {
                offer: parsed.offer,
                password: parsed.password,
            })
        }
        "tcp" => Ok(ParsedPairingLink::Direct(parse_direct_connection_uri(
            trimmed,
        )?)),
        "lyrel" | "paseo" | "https" | "http" => {
            if let Some(offer_idx) = trimmed.find(OFFER_FRAGMENT_PREFIX) {
                let base = &trimmed[..offer_idx];
                let validated_scheme = validate_offer_base_url(base)?;
                let encoded = trimmed[offer_idx + OFFER_FRAGMENT_PREFIX.len()..].trim();
                if encoded.is_empty() || encoded.contains('#') {
                    return Err(ConnectionOfferError::new(
                        ConnectionOfferErrorCode::InvalidUrl,
                        "invalid offer fragment",
                    ));
                }
                let payload = decode_offer_fragment_payload(encoded)?;
                let offer = parse_connection_offer(&payload)?;
                return Ok(ParsedPairingLink::Offer {
                    scheme: validated_scheme,
                    offer,
                });
            }
            if trimmed.contains(CONNECT_FRAGMENT_PREFIX) {
                let parsed = parse_relay_connection_uri(trimmed)?;
                return Ok(ParsedPairingLink::Relay {
                    offer: parsed.offer,
                    password: parsed.password,
                });
            }
            if let Some((validated_scheme, invite)) = parse_invite_code_deep_link(trimmed)? {
                return Ok(ParsedPairingLink::InviteCode {
                    scheme: validated_scheme,
                    invite,
                });
            }
            Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::MissingField,
                "pairing URL must contain #offer=, #connect=, or an invite token",
            ))
        }
        _ => Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::UnsupportedScheme,
            "unsupported pairing link scheme",
        )),
    }
}

/// Builds a relay WebSocket URL matching Paseo `v0.22.4` `buildRelayWebSocketUrl`.
pub fn build_relay_websocket_url(
    endpoint: &str,
    use_tls: bool,
    server_id: &str,
    route_id: Option<&str>,
    role: RelayRole,
    connection_id: Option<&str>,
    version: Option<&str>,
) -> Result<String, ConnectionOfferError> {
    let parts = parse_host_port(endpoint)?;
    let protocol = if use_tls { "wss" } else { "ws" };
    let host_port = format_host_port(&parts.host, parts.port, parts.is_ipv6);
    let slot = match route_id {
        Some(r) => {
            if !is_relay_preimage_route_id(r) {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::InvalidRouteId,
                    "relay routeId must match ^rt-[a-z2-7]{52}$",
                ));
            }
            r
        }
        None => {
            validate_non_empty_id(server_id, "serverId")?;
            server_id
        }
    };
    let ver = match version.map(str::trim).filter(|v| !v.is_empty()) {
        None => CURRENT_RELAY_PROTOCOL_VERSION,
        Some("1") => "1",
        Some("2") => "2",
        Some(_) => {
            return Err(ConnectionOfferError::new(
                ConnectionOfferErrorCode::UnsupportedVersion,
                "relay protocol version must be \"1\" or \"2\"",
            ));
        }
    };

    let mut url = format!(
        "{protocol}://{host_port}/ws?serverId={}&role={}&v={ver}",
        percent_encode_component(slot),
        role.as_str()
    );
    if let Some(conn_id) = connection_id.filter(|c| !c.is_empty()) {
        url.push_str("&connectionId=");
        url.push_str(&percent_encode_component(conn_id));
    }
    Ok(url)
}

/// Default TLS heuristic for hosted relay endpoints when `useTls` is omitted on a `v: 3` offer.
pub fn should_use_tls_for_default_hosted_relay(endpoint: &str) -> bool {
    parse_host_port(endpoint)
        .map(|parts| parts.port == 443)
        .unwrap_or(false)
}

fn parse_port(port_str: &str) -> Result<u16, ConnectionOfferError> {
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "port must be numeric between 1 and 65535",
        ));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "port must be between 1 and 65535",
        )
    })?;
    if port == 0 {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidHostPort,
            "port must be between 1 and 65535",
        ));
    }
    Ok(port)
}

type UriParts<'a> = (String, &'a str, &'a str, Option<&'a str>, Option<&'a str>);

fn split_uri_parts(input: &str) -> Result<UriParts<'_>, ConnectionOfferError> {
    let Some(colon_idx) = input.find(':') else {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "URI is missing scheme separator",
        ));
    };
    let scheme = input[..colon_idx].to_ascii_lowercase();
    let rest = input[colon_idx + 1..].strip_prefix("//").ok_or_else(|| {
        ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "URI must use '://' authority syntax",
        )
    })?;
    let (without_frag, fragment) = match rest.find('#') {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };
    let (without_query, query) = match without_frag.find('?') {
        Some(idx) => (&without_frag[..idx], Some(&without_frag[idx + 1..])),
        None => (without_frag, None),
    };
    let (authority, path) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, ""),
    };
    if authority.is_empty() {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "URI authority is required",
        ));
    }
    Ok((scheme, authority, path, query, fragment))
}

/// Parses short invitation deep links:
/// - `lyrel://pair?invite=<code>` / `paseo://pair?invite=<code>` / `https://.../pair?invite=<code>`
/// - `lyrel://pair/<code>` / `paseo://invite/<code>` / `lyrel://invite/<code>`
fn parse_invite_code_deep_link(
    input: &str,
) -> Result<Option<(String, String)>, ConnectionOfferError> {
    let (scheme, authority, path, query, fragment) = split_uri_parts(input)?;
    if fragment.is_some() || authority.contains('@') {
        return Ok(None);
    }
    if scheme == "http" && !is_loopback_authority(authority) {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "http:// pairing links are only permitted on loopback hosts",
        ));
    }
    let auth_lower = authority.to_ascii_lowercase();
    let is_custom_scheme = scheme == "lyrel" || scheme == "paseo";
    let mut candidate: Option<String> = None;

    if let Some(q) = query {
        let params = parse_query_params(q)?;
        if let Some(inv) = read_single_param(&params, "invite")? {
            let trimmed = inv.trim();
            if !trimmed.is_empty() {
                candidate = Some(trimmed.to_owned());
            }
        }
    }

    if candidate.is_none() && is_custom_scheme && (auth_lower == "invite" || auth_lower == "pair") {
        let trimmed_path = path.trim_matches('/');
        if !trimmed_path.is_empty() && !trimmed_path.contains('/') {
            candidate = Some(percent_decode_component(trimmed_path)?);
        }
    }

    let Some(code) = candidate else {
        return Ok(None);
    };
    let valid_token = !code.is_empty()
        && code.len() <= 256
        && !code.contains("..")
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_token {
        return Err(ConnectionOfferError::new(
            ConnectionOfferErrorCode::InvalidUrl,
            "invalid pairing invite token",
        ));
    }
    Ok(Some((scheme, code)))
}

fn is_loopback_authority(authority: &str) -> bool {
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1")
}

fn parse_query_params(query: &str) -> Result<Vec<(String, String)>, ConnectionOfferError> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match pair.find('=') {
            Some(idx) => (&pair[..idx], &pair[idx + 1..]),
            None => (pair, ""),
        };
        let key = percent_decode_component(raw_key)?;
        let val = percent_decode_component(raw_val)?;
        out.push((key, val));
    }
    Ok(out)
}

fn read_single_param(
    params: &[(String, String)],
    name: &str,
) -> Result<Option<String>, ConnectionOfferError> {
    let mut found: Option<String> = None;
    for (k, v) in params {
        if k == name {
            if found.is_some() {
                return Err(ConnectionOfferError::new(
                    ConnectionOfferErrorCode::DuplicateParameter,
                    format!("duplicate query parameter '{name}'"),
                ));
            }
            found = Some(v.clone());
        }
    }
    Ok(found)
}

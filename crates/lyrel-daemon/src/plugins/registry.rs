//! Open Registry HTTP client with origin-bound auth headers, manual redirect stripping,
//! SSRF blocking, outbound proxy reuse, and strict overview Markdown sanitization.
//!
//! Security guarantees:
//! - Reads `pluginRegistries` from `lyrel.json` (never leaks header/token values in Debug or RPCs).
//! - Production defaults strictly block plaintext `http://`, loopback, private/RFC-1918, CGNAT,
//!   unspecified, link-local, unique-local IPv6, and cloud metadata (IMDSv2) targets.
//! - Uses a manual redirect loop (no automatic header forwarding, max 5 hops). Sensitive headers
//!   (`Authorization`, `Proxy-Authorization`, `Cookie`, and every configured custom registry auth
//!   header) are attached ONLY when the hop origin `(scheme, host, effective_port)` EXACTLY
//!   matches the configured registry origin and NO prior hop left that origin.
//! - Sanitizes every returned `overviewMarkdown` via [`super::markdown::sanitize_overview_markdown`].

use std::collections::BTreeMap;
#[cfg(debug_assertions)]
use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use lyrel_protocol::session::plugins::{
    PluginRegistryDetail, PluginRegistryItem, PluginRegistrySummary,
};
use rustls::pki_types::ServerName;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::daemon_config::DaemonConfigStore;
use crate::network_tunnel::{is_blocked_ip, is_blocked_metadata_hostname, normalize_tunnel_host};
use crate::plugins::markdown::sanitize_overview_markdown;
use crate::plugins::{PluginRuntimeError, PluginRuntimeErrorCode};
use crate::proxy::{ProxyConfig, resolve_proxy_from_current_env};

/// Maximum redirect hops followed when querying an Open Registry.
pub const MAX_REGISTRY_REDIRECTS: usize = 5;

/// Maximum accepted Open Registry response body size (4 MiB).
pub const MAX_REGISTRY_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Maximum accepted HTTP response header section size (64 KiB).
const MAX_REGISTRY_HEADERS_BYTES: usize = 64 * 1024;

/// Timeout per Open Registry HTTP hop.
pub const REGISTRY_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Default Open Registry identifier used when `pluginRegistries` is not explicitly configured.
pub const DEFAULT_PLUGIN_REGISTRY_ID: &str = "paseo";

/// Default Paseo Open Registry index URL used when `pluginRegistries` is not explicitly configured.
pub const DEFAULT_PLUGIN_REGISTRY_URL: &str = "https://plugins.paseo.sh/index.json";

/// Sensitive standard headers always stripped on cross-origin redirects.
#[cfg(debug_assertions)]
const STANDARD_SENSITIVE_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie"];

/// Security policy controlling outbound Open Registry connections.
///
/// Defaults strictly to production mode (`allow_loopback: false`).
#[derive(Debug, Clone, Default)]
pub struct RegistryPolicy {
    /// Explicit opt-in allowing loopback `http://` / `https://` mock registries in offline tests.
    ///
    /// Never enabled automatically by `lyrel.json`.
    pub allow_loopback: bool,
}

impl RegistryPolicy {
    /// Production policy blocking loopback, private networks, metadata IPs, and plaintext HTTP.
    pub const fn production() -> Self {
        Self {
            allow_loopback: false,
        }
    }

    /// Explicit offline test policy permitting loopback (`127.0.0.1` / `::1` / `localhost`) mocks.
    pub const fn allow_loopback_for_tests() -> Self {
        Self {
            allow_loopback: true,
        }
    }
}

/// Configured Open Registry entry parsed from `lyrel.json` (`pluginRegistries`).
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfiguredPluginRegistry {
    /// Stable registry identifier.
    pub id: String,
    /// Registry base/index URL.
    pub url: String,
    /// Optional human-readable label.
    #[serde(default)]
    pub label: Option<String>,
    /// Optional bearer token mapped to `Authorization: Bearer <token>` on matching origin only.
    #[serde(default)]
    pub token: Option<String>,
    /// Optional origin-bound custom HTTP headers (redacted from logs and stripped on redirect).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

impl fmt::Debug for ConfiguredPluginRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        f.debug_struct("ConfiguredPluginRegistry")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("label", &self.label)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("headerNames", &header_names)
            .finish()
    }
}

impl ConfiguredPluginRegistry {
    /// Returns whether any sensitive auth header or token is configured for this registry.
    pub fn is_authenticated(&self) -> bool {
        self.token.as_deref().is_some_and(|t| !t.trim().is_empty()) || !self.headers.is_empty()
    }

    fn effective_auth_headers(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut has_auth = false;
        for (name, value) in &self.headers {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty()
                || trimmed_name.contains('\r')
                || trimmed_name.contains('\n')
                || value.contains('\r')
                || value.contains('\n')
            {
                continue;
            }
            if trimmed_name.eq_ignore_ascii_case("authorization") {
                has_auth = true;
            }
            out.push((trimmed_name.to_owned(), value.clone()));
        }
        if !has_auth
            && let Some(token) = self.token.as_deref().map(str::trim)
            && !token.is_empty()
            && !token.contains('\r')
            && !token.contains('\n')
        {
            out.push(("Authorization".to_owned(), format!("Bearer {token}")));
        }
        out
    }
}

/// Canonical `(scheme, normalized_host, effective_port)` origin tuple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalOrigin {
    scheme: String,
    host: String,
    port: u16,
}

impl CanonicalOrigin {
    /// Extracts the canonical origin tuple from `url`.
    pub fn from_url(url: &Url) -> Option<Self> {
        let scheme = url.scheme().to_ascii_lowercase();
        let host = normalize_tunnel_host(url.host_str()?)?;
        let port = url.port_or_known_default()?;
        Some(Self { scheme, host, port })
    }
}

fn normalize_registry_index_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.ends_with(".json") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/index.json")
    }
}

fn default_registry_from_env(env_override: Option<&str>) -> ConfiguredPluginRegistry {
    let raw_url = env_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PLUGIN_REGISTRY_URL);
    ConfiguredPluginRegistry {
        id: DEFAULT_PLUGIN_REGISTRY_ID.to_owned(),
        url: normalize_registry_index_url(raw_url),
        label: Some("Paseo".to_owned()),
        token: None,
        headers: BTreeMap::new(),
    }
}

/// Reads configured `pluginRegistries` from `lyrel.json` (or `daemon.pluginRegistries`).
///
/// When `pluginRegistries` is absent from config, falls back to `LYREL_PLUGIN_REGISTRY` /
/// `PASEO_PLUGIN_REGISTRY` or [`DEFAULT_PLUGIN_REGISTRY_URL`]. An explicit `"pluginRegistries": []`
/// opts out cleanly and returns an empty list.
pub fn load_configured_registries(
    config_store: &DaemonConfigStore,
) -> Vec<ConfiguredPluginRegistry> {
    let env_override = std::env::var("LYREL_PLUGIN_REGISTRY")
        .ok()
        .or_else(|| std::env::var("PASEO_PLUGIN_REGISTRY").ok());
    load_configured_registries_with_env(config_store, env_override.as_deref())
}

/// Inner helper enabling deterministic unit tests without mutating process env vars.
fn load_configured_registries_with_env(
    config_store: &DaemonConfigStore,
    env_override: Option<&str>,
) -> Vec<ConfiguredPluginRegistry> {
    let snapshot = config_store.get();
    let raw = snapshot.get("pluginRegistries").or_else(|| {
        snapshot
            .get("daemon")
            .and_then(|d| d.get("pluginRegistries"))
    });
    let Some(raw_val) = raw else {
        return vec![default_registry_from_env(env_override)];
    };
    let Some(items) = raw_val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        match serde_json::from_value::<ConfiguredPluginRegistry>(item.clone()) {
            Ok(reg) if !reg.id.trim().is_empty() && !reg.url.trim().is_empty() => {
                out.push(reg);
            }
            Ok(_) => {
                eprintln!("warn: ignoring pluginRegistries[{idx}] with empty id or url");
            }
            Err(err) => {
                eprintln!("warn: ignoring malformed pluginRegistries[{idx}] entry: {err}");
            }
        }
    }
    out
}

/// Lists configured Open Registries without exposing credentials or secrets.
pub fn list_registries(config_store: &DaemonConfigStore) -> Vec<PluginRegistrySummary> {
    load_configured_registries(config_store)
        .into_iter()
        .map(|reg| PluginRegistrySummary {
            id: reg.id.clone(),
            url: reg.url.clone(),
            label: reg.label.clone(),
            authenticated: reg.is_authenticated(),
            reachable: None,
            error: None,
        })
        .collect()
}

/// Fetches a single configured Open Registry by `id`, enforces origin-bound auth headers & SSRF
/// rules across all redirects, and sanitizes every item's `overviewMarkdown`.
pub async fn get_registry(
    config_store: &DaemonConfigStore,
    policy: &RegistryPolicy,
    registry_id: &str,
) -> Result<PluginRegistryDetail, PluginRuntimeError> {
    let reg = load_configured_registries(config_store)
        .into_iter()
        .find(|r| r.id == registry_id)
        .ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("plugin registry '{registry_id}' is not configured"),
            )
        })?;

    let proxy = resolve_proxy_from_current_env().config;
    let body = fetch_registry_json(&reg, policy, &proxy).await?;
    parse_registry_detail(&reg, &body)
}

/// Fetches registry JSON with strict origin-bound auth headers and manual redirect stripping.
pub async fn fetch_registry_json(
    reg: &ConfiguredPluginRegistry,
    policy: &RegistryPolicy,
    proxy: &ProxyConfig,
) -> Result<Vec<u8>, PluginRuntimeError> {
    let initial_url = Url::parse(reg.url.trim()).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            format!("invalid registry URL: {e}"),
        )
    })?;
    let registry_origin = CanonicalOrigin::from_url(&initial_url).ok_or_else(|| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry URL is missing scheme, host, or port",
        )
    })?;

    let auth_headers = reg.effective_auth_headers();
    #[cfg(debug_assertions)]
    let sensitive_names: HashSet<String> = STANDARD_SENSITIVE_HEADERS
        .iter()
        .map(|s| (*s).to_owned())
        .chain(auth_headers.iter().map(|(k, _)| k.to_ascii_lowercase()))
        .collect();

    let mut current_url = initial_url;
    let mut crossed_origin = false;

    for hop in 0..=MAX_REGISTRY_REDIRECTS {
        let current_origin = CanonicalOrigin::from_url(&current_url).ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "redirect URL is missing scheme, host, or port",
            )
        })?;
        if current_origin != registry_origin {
            crossed_origin = true;
        }

        let validated_addrs = validate_and_resolve_url(&current_url, policy).await?;
        let attach_auth = !crossed_origin && current_origin == registry_origin;
        let hop_headers: Vec<(String, String)> = if attach_auth {
            auth_headers.clone()
        } else {
            // Double-defense: ensure zero sensitive headers ever leave on cross-origin hops.
            Vec::new()
        };
        #[cfg(debug_assertions)]
        debug_assert!(
            attach_auth
                || hop_headers
                    .iter()
                    .all(|(k, _)| !sensitive_names.contains(&k.to_ascii_lowercase()))
        );

        let resp =
            send_single_http_get(&current_url, &validated_addrs, &hop_headers, proxy).await?;

        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_REGISTRY_REDIRECTS {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("registry exceeded maximum redirect limit ({MAX_REGISTRY_REDIRECTS})"),
                ));
            }
            let location = resp.header("location").ok_or_else(|| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("registry redirect {} missing Location header", resp.status),
                )
            })?;
            let next_url = current_url.join(location).map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("invalid redirect Location URL: {e}"),
                )
            })?;
            let next_origin = CanonicalOrigin::from_url(&next_url).ok_or_else(|| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    "redirect target URL is missing scheme, host, or port",
                )
            })?;
            if next_origin != registry_origin {
                crossed_origin = true;
            }
            current_url = next_url;
            continue;
        }

        if !(200..300).contains(&resp.status) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("registry '{}' returned HTTP {}", reg.id, resp.status),
            ));
        }

        return Ok(resp.body);
    }

    Err(PluginRuntimeError::new(
        PluginRuntimeErrorCode::RegistryError,
        "registry redirect loop terminated unexpectedly",
    ))
}

fn parse_registry_detail(
    reg: &ConfiguredPluginRegistry,
    body: &[u8],
) -> Result<PluginRegistryDetail, PluginRuntimeError> {
    let parsed: Value = serde_json::from_slice(body).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            format!("invalid registry JSON response: {e}"),
        )
    })?;

    let items_val = if let Some(arr) = parsed.as_array() {
        arr.clone()
    } else if let Some(arr) = parsed.get("plugins").and_then(Value::as_array) {
        arr.clone()
    } else {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry response must be an array or an object with a 'plugins' array",
        ));
    };

    let mut plugins = Vec::with_capacity(items_val.len());
    for entry in items_val {
        let fallback_summary = entry
            .get("summary")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut item: PluginRegistryItem = serde_json::from_value(entry).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("invalid registry plugin entry: {e}"),
            )
        })?;
        if item.description.is_none() {
            item.description = fallback_summary;
        }
        // Always strictly sanitize untrusted overview Markdown before returning to clients.
        if let Some(overview) = item.overview_markdown.take() {
            item.overview_markdown = Some(sanitize_overview_markdown(&overview));
        }
        plugins.push(item);
    }

    let label = reg.label.clone().or_else(|| {
        parsed
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });

    Ok(PluginRegistryDetail {
        id: reg.id.clone(),
        url: reg.url.clone(),
        label,
        plugins,
    })
}

/// Checks whether an IP is disallowed for outbound Open Registry fetches.
fn is_ssrf_blocked_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    if is_blocked_ip(ip) {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => is_ssrf_blocked_ipv4(v4, allow_loopback),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_ssrf_blocked_ipv4(mapped, allow_loopback);
            }
            if v6.is_unspecified() {
                return true;
            }
            if v6.is_loopback() {
                return !allow_loopback;
            }
            // fc00::/7 (IPv6 Unique Local Addresses)
            let seg0 = v6.segments()[0];
            (seg0 & 0xfe00) == 0xfc00
        }
    }
}

fn is_ssrf_blocked_ipv4(ip: Ipv4Addr, allow_loopback: bool) -> bool {
    let o = ip.octets();
    // 0.0.0.0/8 ("this network" / unspecified)
    if o[0] == 0 {
        return true;
    }
    // 127.0.0.0/8 (loopback)
    if o[0] == 127 {
        return !allow_loopback;
    }
    // 10.0.0.0/8 (RFC 1918)
    if o[0] == 10 {
        return true;
    }
    // 172.16.0.0/12 (RFC 1918)
    if o[0] == 172 && (16..=31).contains(&o[1]) {
        return true;
    }
    // 192.168.0.0/16 (RFC 1918)
    if o[0] == 192 && o[1] == 168 {
        return true;
    }
    // 100.64.0.0/10 (CGNAT / RFC 6598)
    if o[0] == 100 && (64..=127).contains(&o[1]) {
        return true;
    }
    false
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback()),
    }
}

async fn validate_and_resolve_url(
    url: &Url,
    policy: &RegistryPolicy,
) -> Result<Vec<SocketAddr>, PluginRuntimeError> {
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "https" && !(policy.allow_loopback && scheme == "http") {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::SsrfBlocked,
            format!("registry URL scheme '{scheme}' is not permitted (https required)"),
        ));
    }
    let raw_host = url.host_str().ok_or_else(|| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry URL is missing host",
        )
    })?;
    let host = normalize_tunnel_host(raw_host).ok_or_else(|| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::SsrfBlocked,
            "registry host failed normalization",
        )
    })?;
    if is_blocked_metadata_hostname(&host) {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::SsrfBlocked,
            "registry metadata hostname is blocked by SSRF policy",
        ));
    }
    if host.contains('%') {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::SsrfBlocked,
            "zone-scoped IP literals are blocked by SSRF policy",
        ));
    }
    let port = url.port_or_known_default().ok_or_else(|| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry URL is missing port",
        )
    })?;

    let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::time::timeout(
            REGISTRY_HTTP_TIMEOUT,
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        .map_err(|_| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "registry DNS resolution timed out",
            )
        })?
        .map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("registry DNS resolution failed: {e}"),
            )
        })?
        .collect()
    };

    if addrs.is_empty() {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry DNS resolution returned no addresses",
        ));
    }

    for addr in &addrs {
        let ip = addr.ip();
        if is_ssrf_blocked_ip(ip, policy.allow_loopback) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::SsrfBlocked,
                format!("registry target IP '{ip}' is blocked by SSRF policy"),
            ));
        }
        if scheme == "http" && !is_loopback_ip(ip) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::SsrfBlocked,
                "plaintext http:// registry requests are only allowed on loopback test targets",
            ));
        }
    }

    Ok(addrs)
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn send_single_http_get(
    url: &Url,
    validated_addrs: &[SocketAddr],
    extra_headers: &[(String, String)],
    proxy: &ProxyConfig,
) -> Result<HttpResponse, PluginRuntimeError> {
    let scheme = url.scheme().to_ascii_lowercase();
    let host_raw = url.host_str().unwrap_or("");
    let port = url.port_or_known_default().unwrap_or(80);
    let host_header = if url.port().is_some() {
        format!("{host_raw}:{port}")
    } else {
        host_raw.to_owned()
    };
    let origin_path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let proxy_url = proxy.proxy_for_url(url.as_str());

    if let Some(proxy_raw) = proxy_url {
        let parsed_proxy = Url::parse(proxy_raw).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("invalid proxy URL: {e}"),
            )
        })?;
        let proxy_host = parsed_proxy.host_str().ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "proxy URL missing host",
            )
        })?;
        let proxy_port = parsed_proxy.port_or_known_default().unwrap_or(80);
        let mut tcp = tokio::time::timeout(
            REGISTRY_HTTP_TIMEOUT,
            TcpStream::connect((proxy_host, proxy_port)),
        )
        .await
        .map_err(|_| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "outbound proxy connection timed out",
            )
        })?
        .map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("outbound proxy connection failed: {e}"),
            )
        })?;

        if scheme == "https" {
            let connect_req =
                format!("CONNECT {host_raw}:{port} HTTP/1.1\r\nHost: {host_raw}:{port}\r\n\r\n");
            tcp.write_all(connect_req.as_bytes()).await.map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("proxy CONNECT write failed: {e}"),
                )
            })?;
            let connect_head = read_header_block(&mut tcp).await?;
            let status_code = parse_status_code(&connect_head.0)?;
            if !(200..300).contains(&status_code) {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("proxy CONNECT failed with HTTP {status_code}"),
                ));
            }
            let tls = upgrade_tls(tcp, host_raw).await?;
            execute_http_get(tls, &origin_path, &host_header, extra_headers).await
        } else {
            execute_http_get(tcp, url.as_str(), &host_header, extra_headers).await
        }
    } else {
        // Connect directly to the pre-validated SocketAddr (prevents DNS rebinding).
        let mut last_err = None;
        let mut connected = None;
        for addr in validated_addrs {
            match tokio::time::timeout(REGISTRY_HTTP_TIMEOUT, TcpStream::connect(*addr)).await {
                Ok(Ok(stream)) => {
                    connected = Some(stream);
                    break;
                }
                Ok(Err(e)) => last_err = Some(e.to_string()),
                Err(_) => last_err = Some("connect timed out".to_owned()),
            }
        }
        let tcp = connected.ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!(
                    "failed to connect to registry: {}",
                    last_err.unwrap_or_else(|| "no reachable address".to_owned())
                ),
            )
        })?;
        if scheme == "https" {
            let tls = upgrade_tls(tcp, host_raw).await?;
            execute_http_get(tls, &origin_path, &host_header, extra_headers).await
        } else {
            execute_http_get(tcp, &origin_path, &host_header, extra_headers).await
        }
    }
}

fn shared_tls_client_config() -> Result<Arc<rustls::ClientConfig>, PluginRuntimeError> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    static ROOT_STORE: OnceLock<rustls::RootCertStore> = OnceLock::new();

    CONFIG
        .get_or_init(|| {
            let root_store = ROOT_STORE
                .get_or_init(|| {
                    let mut store = rustls::RootCertStore::empty();
                    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                    store
                })
                .clone();
            // Workspace pins `ring` without pulling `aws-lc-sys`/`cmake` for offline builds.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let tls_config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| format!("failed to initialize TLS protocol versions: {e}"))?
                .with_root_certificates(root_store)
                .with_no_client_auth();
            Ok(Arc::new(tls_config))
        })
        .clone()
        .map_err(|msg| PluginRuntimeError::new(PluginRuntimeErrorCode::RegistryError, msg))
}

async fn upgrade_tls(
    tcp: TcpStream,
    host: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, PluginRuntimeError> {
    let tls_config = shared_tls_client_config()?;
    let connector = TlsConnector::from(tls_config);
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let server_name = ServerName::try_from(unbracketed.to_owned()).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            format!("invalid TLS server name: {e}"),
        )
    })?;
    tokio::time::timeout(REGISTRY_HTTP_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .map_err(|_| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "registry TLS handshake timed out",
            )
        })?
        .map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("registry TLS handshake failed: {e}"),
            )
        })
}

async fn execute_http_get<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    target: &str,
    host_header: &str,
    extra_headers: &[(String, String)],
) -> Result<HttpResponse, PluginRuntimeError> {
    let mut req = String::with_capacity(256);
    req.push_str(&format!("GET {target} HTTP/1.1\r\n"));
    req.push_str(&format!("Host: {host_header}\r\n"));
    req.push_str("Accept: application/json\r\n");
    req.push_str(&format!(
        "User-Agent: lyrel-daemon/{}\r\n",
        env!("CARGO_PKG_VERSION")
    ));
    req.push_str("Connection: close\r\n");
    for (name, value) in extra_headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");

    let io_fut = async {
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;
        let mut raw = Vec::new();
        let cap = (MAX_REGISTRY_HEADERS_BYTES + MAX_REGISTRY_BODY_BYTES + 16 * 1024) as u64;
        stream.take(cap).read_to_end(&mut raw).await?;
        Ok::<Vec<u8>, std::io::Error>(raw)
    };

    let raw = tokio::time::timeout(REGISTRY_HTTP_TIMEOUT, io_fut)
        .await
        .map_err(|_| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "registry HTTP request timed out",
            )
        })?
        .map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                format!("registry HTTP I/O failed: {e}"),
            )
        })?;

    parse_http_response(&raw)
}

async fn read_header_block<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<(String, Vec<u8>), PluginRuntimeError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 512];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(buf[..pos].to_vec()).map_err(|_| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    "invalid UTF-8 in HTTP headers",
                )
            })?;
            let tail = buf[pos + 4..].to_vec();
            return Ok((head, tail));
        }
        if buf.len() >= MAX_REGISTRY_HEADERS_BYTES {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "HTTP response headers exceeded maximum size",
            ));
        }
        let n = tokio::time::timeout(REGISTRY_HTTP_TIMEOUT, stream.read(&mut tmp))
            .await
            .map_err(|_| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    "timed out reading proxy CONNECT response",
                )
            })?
            .map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    format!("failed reading proxy CONNECT response: {e}"),
                )
            })?;
        if n == 0 {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "unexpected EOF reading proxy CONNECT response",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn parse_status_code(head: &str) -> Result<u16, PluginRuntimeError> {
    let status_line = head.split("\r\n").next().unwrap_or("");
    status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "invalid HTTP status line from registry",
            )
        })
}

fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, PluginRuntimeError> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "malformed HTTP response from registry",
            )
        })?;
    if header_end > MAX_REGISTRY_HEADERS_BYTES {
        return Err(PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "registry HTTP response headers exceeded size limit",
        ));
    }
    let head = std::str::from_utf8(&raw[..header_end]).map_err(|_| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::RegistryError,
            "invalid UTF-8 in registry HTTP headers",
        )
    })?;
    let status = parse_status_code(head)?;
    let mut headers = Vec::new();
    let mut is_chunked = false;
    for line in head.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_owned();
            let val = v.trim().to_owned();
            if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
            headers.push((key, val));
        }
    }
    let rest = &raw[header_end + 4..];
    let body = if is_chunked {
        decode_chunked_body(rest)?
    } else {
        if rest.len() > MAX_REGISTRY_BODY_BYTES {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "registry HTTP response body exceeded size limit",
            ));
        }
        rest.to_vec()
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn decode_chunked_body(mut input: &[u8]) -> Result<Vec<u8>, PluginRuntimeError> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "malformed chunked response from registry",
            ));
        };
        let size_line = std::str::from_utf8(&input[..crlf])
            .map_err(|_| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::RegistryError,
                    "invalid chunk size encoding",
                )
            })?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_line, 16).map_err(|_| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "invalid chunk size hex",
            )
        })?;
        input = &input[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if input.len() < chunk_len + 2 {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "truncated chunked response body",
            ));
        }
        if out.len().saturating_add(chunk_len) > MAX_REGISTRY_BODY_BYTES {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::RegistryError,
                "registry chunked body exceeded size limit",
            ));
        }
        out.extend_from_slice(&input[..chunk_len]);
        input = &input[chunk_len + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn ssrf_blocks_private_metadata_and_production_loopback() {
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            false
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(172, 16, 5, 4)),
            false
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
            false
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            false
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            true
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            false
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
            true
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
            true
        ));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            false
        ));
        assert!(!is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            true
        ));
        assert!(is_ssrf_blocked_ip(IpAddr::V6(Ipv6Addr::LOCALHOST), false));
        assert!(!is_ssrf_blocked_ip(IpAddr::V6(Ipv6Addr::LOCALHOST), true));
        assert!(is_ssrf_blocked_ip(
            IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1)),
            true
        ));
        assert!(!is_ssrf_blocked_ip(
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            false
        ));
    }

    #[test]
    fn canonical_origin_normalizes_default_ports() {
        let a = CanonicalOrigin::from_url(&Url::parse("https://Example.COM/index.json").unwrap())
            .unwrap();
        let b = CanonicalOrigin::from_url(&Url::parse("https://example.com:443/other").unwrap())
            .unwrap();
        let c =
            CanonicalOrigin::from_url(&Url::parse("https://example.com:8443/index.json").unwrap())
                .unwrap();
        let d = CanonicalOrigin::from_url(&Url::parse("http://example.com/index.json").unwrap())
            .unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    #[test]
    fn debug_redacts_registry_secrets() {
        let mut headers = BTreeMap::new();
        headers.insert("X-Registry-Key".to_owned(), "super-secret-key".to_owned());
        let reg = ConfiguredPluginRegistry {
            id: "corp".to_owned(),
            url: "https://registry.example.com/index.json".to_owned(),
            label: Some("Corp".to_owned()),
            token: Some("tok_super_secret".to_owned()),
            headers,
        };
        let rendered = format!("{reg:?}");
        assert!(!rendered.contains("super-secret-key"));
        assert!(!rendered.contains("tok_super_secret"));
        assert!(rendered.contains("X-Registry-Key"));
    }

    #[test]
    fn unconfigured_registry_defaults_to_paseo_and_explicit_empty_opts_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = DaemonConfigStore::open(dir.path());

        let defaults = load_configured_registries_with_env(&store, None);
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0].id, DEFAULT_PLUGIN_REGISTRY_ID);
        assert_eq!(defaults[0].url, DEFAULT_PLUGIN_REGISTRY_URL);
        assert_eq!(defaults[0].label.as_deref(), Some("Paseo"));

        let env_custom =
            load_configured_registries_with_env(&store, Some("https://plugins.example.test/"));
        assert_eq!(env_custom[0].url, "https://plugins.example.test/index.json");

        // Explicit empty array opts out completely.
        store
            .apply_patch(&serde_json::json!({ "pluginRegistries": [] }))
            .unwrap();
        assert!(load_configured_registries_with_env(&store, None).is_empty());

        // Explicit configured registry preserves exact order without prepending defaults.
        store
            .apply_patch(&serde_json::json!({
                "pluginRegistries": [{
                    "id": "mock-reg",
                    "url": "https://mock.example.test/registry.json",
                    "label": "Mock"
                }]
            }))
            .unwrap();
        let explicit = load_configured_registries_with_env(&store, None);
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].id, "mock-reg");
    }

    #[test]
    fn parse_registry_detail_maps_summary_and_sanitizes_overview_markdown() {
        let reg = ConfiguredPluginRegistry {
            id: "paseo".to_owned(),
            url: DEFAULT_PLUGIN_REGISTRY_URL.to_owned(),
            label: Some("Paseo".to_owned()),
            token: None,
            headers: BTreeMap::new(),
        };
        let body = serde_json::json!({
            "plugins": [{
                "id": "demo",
                "name": "Demo Plugin",
                "version": "1.2.3",
                "summary": "Short Paseo summary",
                "overviewMarkdown": "# Hello\n\n<script>alert(1)</script>\n\nSafe body."
            }]
        });
        let detail = parse_registry_detail(&reg, &serde_json::to_vec(&body).unwrap()).unwrap();
        assert_eq!(detail.plugins.len(), 1);
        assert_eq!(
            detail.plugins[0].description.as_deref(),
            Some("Short Paseo summary")
        );
        let overview = detail.plugins[0].overview_markdown.as_deref().unwrap();
        assert!(overview.contains("Safe body."));
        assert!(!overview.contains("<script"));
    }
}

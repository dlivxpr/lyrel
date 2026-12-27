//! Safe, proxy-routed HTTP/1.1 client for read-only **Usage sources**.
//!
//! Security invariants:
//! - Every outbound request honors [`ProxyConfig::proxy_for_url`] (absolute-URI for plain `http://`
//!   proxying, HTTP `CONNECT` tunnel + TLS for `https://` proxying).
//! - Redirects (`301`, `302`, `303`, `307`, `308`) are NEVER followed automatically, preventing
//!   `Authorization` / `Cookie` header leakage across origins.
//! - Response bodies are strictly capped (`DEFAULT_MAX_RESPONSE_BYTES` = 2 MiB).
//! - Errors never contain raw credentials, tokens, proxy passwords, or response body contents.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::proxy::ProxyConfig;

/// Default request timeout for usage source probes (`15s`).
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum response body size accepted from any usage endpoint (`2 MiB`).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;
const MAX_PROXY_HEADER_BYTES: usize = 16 * 1024;

/// HTTP method supported by [`UsageHttpClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageHttpMethod {
    /// HTTP `GET`.
    Get,
    /// HTTP `POST`.
    Post,
}

impl UsageHttpMethod {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Outbound HTTP request description for a **Usage source**.
#[derive(Clone)]
pub struct UsageHttpRequest {
    /// Request method.
    pub method: UsageHttpMethod,
    /// Target URL (`http://` or `https://`).
    pub url: String,
    /// Request headers (header names are sent as provided; values are redacted in `Debug`).
    pub headers: Vec<(String, String)>,
    /// Optional request body bytes.
    pub body: Option<Vec<u8>>,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Maximum response body bytes to accept.
    pub max_response_bytes: usize,
}

impl fmt::Debug for UsageHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("UsageHttpRequest")
            .field("method", &self.method)
            .field("url", &sanitize_url_for_log(&self.url))
            .field("header_names", &header_names)
            .field("body_len", &self.body.as_ref().map(Vec::len))
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl UsageHttpRequest {
    /// Constructs a `GET` request with default timeout and body cap.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: UsageHttpMethod::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            timeout: DEFAULT_HTTP_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    /// Constructs a `POST` request with a JSON body and default timeout and body cap.
    pub fn post_json(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            method: UsageHttpMethod::Post,
            url: url.into(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: Some(body.into()),
            timeout: DEFAULT_HTTP_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    /// Appends a request header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Overrides the per-request timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Completed HTTP response returned by [`UsageHttpClient`].
#[derive(Clone)]
pub struct UsageHttpResponse {
    /// Numeric HTTP status code.
    pub status: u16,
    /// Lowercased response headers.
    pub headers: BTreeMap<String, String>,
    /// Bounded raw response body bytes.
    pub body: Vec<u8>,
}

impl UsageHttpResponse {
    /// Looks up a response header case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Parses the response body as JSON.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, UsageHttpError> {
        serde_json::from_slice(&self.body)
            .map_err(|_| UsageHttpError::InvalidResponse("invalid JSON response".to_owned()))
    }
}

impl fmt::Debug for UsageHttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageHttpResponse")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Sanitized error type returned by [`UsageHttpClient`].
#[derive(Debug, Error)]
pub enum UsageHttpError {
    /// Invalid request URL or unsupported scheme.
    #[error("invalid usage request URL")]
    InvalidUrl,
    /// Header name or value contained invalid control characters.
    #[error("invalid HTTP header")]
    InvalidHeader,
    /// Redirect refused to prevent credential leakage across origins.
    #[error("redirect refused (HTTP {status})")]
    RedirectRefused {
        /// Redirect HTTP status code (301/302/303/307/308).
        status: u16,
    },
    /// Request exceeded its configured timeout.
    #[error("request timed out")]
    Timeout,
    /// Proxy connection or `CONNECT` handshake failed.
    #[error("proxy request failed: {0}")]
    Proxy(String),
    /// Network, TLS, or socket I/O error (sanitized).
    #[error("network request failed: {0}")]
    Transport(String),
    /// Malformed or oversized HTTP response.
    #[error("{0}")]
    InvalidResponse(String),
}

impl UsageHttpError {
    /// Returns a concise, secret-free description suitable for client UI error surfaces.
    pub fn sanitized_message(&self) -> String {
        self.to_string()
    }
}

/// Reusable async HTTP/1.1 client strictly honoring daemon [`ProxyConfig`].
#[derive(Clone)]
pub struct UsageHttpClient {
    proxy: ProxyConfig,
    tls_connector: Arc<TlsConnector>,
}

impl UsageHttpClient {
    /// Creates a client bound to the provided [`ProxyConfig`].
    pub fn new(proxy: ProxyConfig) -> Self {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Workspace pins `ring` without pulling `aws-lc-sys`/`cmake` for offline builds.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls default TLS protocol versions are valid")
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Self {
            proxy,
            tls_connector: Arc::new(TlsConnector::from(Arc::new(tls_config))),
        }
    }

    /// Returns the daemon proxy configuration bound to this client.
    pub fn proxy_config(&self) -> &ProxyConfig {
        &self.proxy
    }

    /// Executes `req`, honoring proxy routing, body caps, timeouts, and strict redirect refusal.
    pub async fn send(&self, req: UsageHttpRequest) -> Result<UsageHttpResponse, UsageHttpError> {
        let timeout = req.timeout;
        tokio::time::timeout(timeout, self.send_inner(req))
            .await
            .map_err(|_| UsageHttpError::Timeout)?
    }

    async fn send_inner(&self, req: UsageHttpRequest) -> Result<UsageHttpResponse, UsageHttpError> {
        let target_url = Url::parse(&req.url).map_err(|_| UsageHttpError::InvalidUrl)?;
        let scheme = target_url.scheme();
        if !matches!(scheme, "http" | "https") {
            return Err(UsageHttpError::InvalidUrl);
        }
        let target_host = target_url
            .host_str()
            .filter(|s| !s.is_empty())
            .ok_or(UsageHttpError::InvalidUrl)?;
        let target_port = target_url
            .port_or_known_default()
            .ok_or(UsageHttpError::InvalidUrl)?;

        validate_headers(&req.headers)?;

        let proxy_url_opt = self.proxy.proxy_for_url(&req.url).map(ToOwned::to_owned);

        let response = match (scheme, proxy_url_opt) {
            ("http", Some(proxy_raw)) => {
                self.send_http_via_proxy(&req, &target_url, &proxy_raw)
                    .await?
            }
            ("http", None) => {
                let mut stream = TcpStream::connect((target_host, target_port))
                    .await
                    .map_err(|_| UsageHttpError::Transport("TCP connect failed".to_owned()))?;
                let request_target = origin_form_target(&target_url);
                let host_header = format_host_header(target_host, target_port, false);
                write_http_request(&mut stream, &req, &request_target, &host_header, None).await?;
                read_http_response(&mut stream, req.max_response_bytes).await?
            }
            ("https", Some(proxy_raw)) => {
                let tcp =
                    connect_via_http_connect_proxy(&proxy_raw, target_host, target_port).await?;
                let server_name = parse_server_name(target_host)?;
                let mut tls = self
                    .tls_connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|_| UsageHttpError::Transport("TLS handshake failed".to_owned()))?;
                let request_target = origin_form_target(&target_url);
                let host_header = format_host_header(target_host, target_port, true);
                write_http_request(&mut tls, &req, &request_target, &host_header, None).await?;
                read_http_response(&mut tls, req.max_response_bytes).await?
            }
            ("https", None) => {
                let tcp = TcpStream::connect((target_host, target_port))
                    .await
                    .map_err(|_| UsageHttpError::Transport("TCP connect failed".to_owned()))?;
                let server_name = parse_server_name(target_host)?;
                let mut tls = self
                    .tls_connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|_| UsageHttpError::Transport("TLS handshake failed".to_owned()))?;
                let request_target = origin_form_target(&target_url);
                let host_header = format_host_header(target_host, target_port, true);
                write_http_request(&mut tls, &req, &request_target, &host_header, None).await?;
                read_http_response(&mut tls, req.max_response_bytes).await?
            }
            _ => return Err(UsageHttpError::InvalidUrl),
        };

        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Err(UsageHttpError::RedirectRefused {
                status: response.status,
            });
        }

        Ok(response)
    }

    async fn send_http_via_proxy(
        &self,
        req: &UsageHttpRequest,
        target_url: &Url,
        proxy_raw: &str,
    ) -> Result<UsageHttpResponse, UsageHttpError> {
        let proxy_url = Url::parse(proxy_raw)
            .map_err(|_| UsageHttpError::Proxy("malformed proxy URL".to_owned()))?;
        let proxy_scheme = proxy_url.scheme();
        if !matches!(proxy_scheme, "http" | "https") {
            return Err(UsageHttpError::Proxy(
                "unsupported proxy protocol".to_owned(),
            ));
        }
        let proxy_host = proxy_url
            .host_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| UsageHttpError::Proxy("proxy URL missing host".to_owned()))?;
        let proxy_port = proxy_url
            .port_or_known_default()
            .ok_or_else(|| UsageHttpError::Proxy("proxy URL missing port".to_owned()))?;

        let proxy_auth = build_proxy_auth_header(&proxy_url);
        let request_target = target_url.to_string();
        let target_host = target_url.host_str().unwrap_or("");
        let target_port = target_url.port_or_known_default().unwrap_or(80);
        let host_header = format_host_header(target_host, target_port, false);

        if proxy_scheme == "https" {
            let tcp = TcpStream::connect((proxy_host, proxy_port))
                .await
                .map_err(|_| UsageHttpError::Proxy("proxy TCP connect failed".to_owned()))?;
            let server_name = parse_server_name(proxy_host)?;
            let mut tls = self
                .tls_connector
                .connect(server_name, tcp)
                .await
                .map_err(|_| UsageHttpError::Proxy("proxy TLS handshake failed".to_owned()))?;
            write_http_request(
                &mut tls,
                req,
                &request_target,
                &host_header,
                proxy_auth.as_deref(),
            )
            .await?;
            read_http_response(&mut tls, req.max_response_bytes).await
        } else {
            let mut stream = TcpStream::connect((proxy_host, proxy_port))
                .await
                .map_err(|_| UsageHttpError::Proxy("proxy TCP connect failed".to_owned()))?;
            write_http_request(
                &mut stream,
                req,
                &request_target,
                &host_header,
                proxy_auth.as_deref(),
            )
            .await?;
            read_http_response(&mut stream, req.max_response_bytes).await
        }
    }
}

async fn connect_via_http_connect_proxy(
    proxy_raw: &str,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, UsageHttpError> {
    let proxy_url = Url::parse(proxy_raw)
        .map_err(|_| UsageHttpError::Proxy("malformed proxy URL".to_owned()))?;
    if proxy_url.scheme() != "http" {
        return Err(UsageHttpError::Proxy(
            "only http:// CONNECT proxies are supported for HTTPS".to_owned(),
        ));
    }
    let proxy_host = proxy_url
        .host_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| UsageHttpError::Proxy("proxy URL missing host".to_owned()))?;
    let proxy_port = proxy_url.port_or_known_default().unwrap_or(80);

    let mut stream = TcpStream::connect((proxy_host, proxy_port))
        .await
        .map_err(|_| UsageHttpError::Proxy("proxy TCP connect failed".to_owned()))?;

    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let mut connect_req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(proxy_auth) = build_proxy_auth_header(&proxy_url) {
        connect_req.push_str(&format!("Proxy-Authorization: {proxy_auth}\r\n"));
    }
    connect_req.push_str("\r\n");

    stream
        .write_all(connect_req.as_bytes())
        .await
        .map_err(|_| UsageHttpError::Proxy("failed writing CONNECT request".to_owned()))?;
    stream
        .flush()
        .await
        .map_err(|_| UsageHttpError::Proxy("failed flushing CONNECT request".to_owned()))?;

    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 256];
    loop {
        if buf.len() >= MAX_PROXY_HEADER_BYTES {
            return Err(UsageHttpError::Proxy(
                "proxy response headers exceeded limit".to_owned(),
            ));
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|_| UsageHttpError::Proxy("failed reading proxy response".to_owned()))?;
        if n == 0 {
            return Err(UsageHttpError::Proxy(
                "proxy closed connection before CONNECT completed".to_owned(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = find_header_end(&buf) {
            let status = parse_status_code(&buf[..end])
                .ok_or_else(|| UsageHttpError::Proxy("malformed proxy status line".to_owned()))?;
            if !(200..300).contains(&status) {
                return Err(UsageHttpError::Proxy(format!(
                    "proxy CONNECT rejected (HTTP {status})"
                )));
            }
            return Ok(stream);
        }
    }
}

fn build_proxy_auth_header(proxy_url: &Url) -> Option<String> {
    if proxy_url.username().is_empty() && proxy_url.password().is_none() {
        return None;
    }
    let user = proxy_url.username();
    let pass = proxy_url.password().unwrap_or("");
    let encoded = STANDARD.encode(format!("{user}:{pass}"));
    Some(format!("Basic {encoded}"))
}

fn parse_server_name(host: &str) -> Result<ServerName<'static>, UsageHttpError> {
    let trimmed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    ServerName::try_from(trimmed.to_owned()).map_err(|_| UsageHttpError::InvalidUrl)
}

fn origin_form_target(url: &Url) -> String {
    let mut target = url.path().to_owned();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    target
}

fn format_host_header(host: &str, port: u16, is_https: bool) -> String {
    let formatted_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let default_port = if is_https { 443 } else { 80 };
    if port == default_port {
        formatted_host
    } else {
        format!("{formatted_host}:{port}")
    }
}

fn validate_headers(headers: &[(String, String)]) -> Result<(), UsageHttpError> {
    for (name, value) in headers {
        if name.is_empty()
            || name
                .bytes()
                .any(|b| b <= 0x20 || b == 0x7f || b == b':' || b == b'\r' || b == b'\n')
        {
            return Err(UsageHttpError::InvalidHeader);
        }
        if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(UsageHttpError::InvalidHeader);
        }
    }
    Ok(())
}

async fn write_http_request<S: AsyncWrite + Unpin>(
    stream: &mut S,
    req: &UsageHttpRequest,
    request_target: &str,
    host_header: &str,
    proxy_auth: Option<&str>,
) -> Result<(), UsageHttpError> {
    let mut out = String::with_capacity(256);
    out.push_str(req.method.as_str());
    out.push(' ');
    out.push_str(request_target);
    out.push_str(" HTTP/1.1\r\n");

    let has_host = req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));
    if !has_host {
        out.push_str("Host: ");
        out.push_str(host_header);
        out.push_str("\r\n");
    }

    let has_conn = req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("connection"));
    if !has_conn {
        out.push_str("Connection: close\r\n");
    }

    if let Some(auth) = proxy_auth {
        out.push_str("Proxy-Authorization: ");
        out.push_str(auth);
        out.push_str("\r\n");
    }

    let has_content_len = req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
    for (name, value) in &req.headers {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    if let Some(body) = &req.body
        && !has_content_len
    {
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    out.push_str("\r\n");

    stream
        .write_all(out.as_bytes())
        .await
        .map_err(|_| UsageHttpError::Transport("failed writing HTTP request".to_owned()))?;
    if let Some(body) = &req.body {
        stream
            .write_all(body)
            .await
            .map_err(|_| UsageHttpError::Transport("failed writing HTTP body".to_owned()))?;
    }
    stream
        .flush()
        .await
        .map_err(|_| UsageHttpError::Transport("failed flushing HTTP request".to_owned()))?;
    Ok(())
}

async fn read_http_response<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_body_bytes: usize,
) -> Result<UsageHttpResponse, UsageHttpError> {
    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];

    let header_end = loop {
        if raw.len() >= MAX_RESPONSE_HEADER_BYTES {
            return Err(UsageHttpError::InvalidResponse(
                "response headers exceeded limit".to_owned(),
            ));
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|_| UsageHttpError::Transport("failed reading HTTP response".to_owned()))?;
        if n == 0 {
            return Err(UsageHttpError::InvalidResponse(
                "unexpected EOF before response headers".to_owned(),
            ));
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(end) = find_header_end(&raw) {
            break end;
        }
    };

    let header_bytes = &raw[..header_end];
    let body_start = header_end + 4;
    let status = parse_status_code(header_bytes)
        .ok_or_else(|| UsageHttpError::InvalidResponse("malformed HTTP status line".to_owned()))?;
    let headers = parse_headers(header_bytes)?;

    let mut body_buf = raw[body_start..].to_vec();
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok());

    let body =
        if is_chunked {
            read_chunked_body(stream, &mut body_buf, max_body_bytes).await?
        } else if let Some(expected) = content_length {
            if expected > max_body_bytes {
                return Err(UsageHttpError::InvalidResponse(
                    "response body exceeded limit".to_owned(),
                ));
            }
            while body_buf.len() < expected {
                let remaining = expected - body_buf.len();
                let to_read = remaining.min(tmp.len());
                let n = stream.read(&mut tmp[..to_read]).await.map_err(|_| {
                    UsageHttpError::Transport("failed reading HTTP body".to_owned())
                })?;
                if n == 0 {
                    return Err(UsageHttpError::InvalidResponse(
                        "unexpected EOF reading HTTP body".to_owned(),
                    ));
                }
                body_buf.extend_from_slice(&tmp[..n]);
            }
            body_buf.truncate(expected);
            body_buf
        } else if status == 204 || status == 304 {
            Vec::new()
        } else {
            loop {
                if body_buf.len() > max_body_bytes {
                    return Err(UsageHttpError::InvalidResponse(
                        "response body exceeded limit".to_owned(),
                    ));
                }
                let n = stream.read(&mut tmp).await.map_err(|_| {
                    UsageHttpError::Transport("failed reading HTTP body".to_owned())
                })?;
                if n == 0 {
                    break;
                }
                if body_buf.len().saturating_add(n) > max_body_bytes {
                    return Err(UsageHttpError::InvalidResponse(
                        "response body exceeded limit".to_owned(),
                    ));
                }
                body_buf.extend_from_slice(&tmp[..n]);
            }
            body_buf
        };

    Ok(UsageHttpResponse {
        status,
        headers,
        body,
    })
}

async fn read_chunked_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<Vec<u8>, UsageHttpError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut tmp = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(rel) = find_crlf(&buf[pos..]) {
                break pos + rel;
            }
            if buf.len() - pos > 1024 {
                return Err(UsageHttpError::InvalidResponse(
                    "malformed chunk header".to_owned(),
                ));
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|_| UsageHttpError::Transport("failed reading chunked body".to_owned()))?;
            if n == 0 {
                return Err(UsageHttpError::InvalidResponse(
                    "unexpected EOF in chunked body".to_owned(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let size_line = std::str::from_utf8(&buf[pos..line_end])
            .map_err(|_| UsageHttpError::InvalidResponse("invalid chunk size".to_owned()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| UsageHttpError::InvalidResponse("invalid chunk size".to_owned()))?;
        pos = line_end + 2;

        if chunk_size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_size) > max_body_bytes {
            return Err(UsageHttpError::InvalidResponse(
                "response body exceeded limit".to_owned(),
            ));
        }

        let needed = pos
            .checked_add(chunk_size)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| UsageHttpError::InvalidResponse("chunk overflow".to_owned()))?;
        while buf.len() < needed {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|_| UsageHttpError::Transport("failed reading chunk data".to_owned()))?;
            if n == 0 {
                return Err(UsageHttpError::InvalidResponse(
                    "unexpected EOF in chunk data".to_owned(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        }

        out.extend_from_slice(&buf[pos..pos + chunk_size]);
        pos += chunk_size + 2;

        if pos > 16 * 1024 {
            buf.drain(..pos);
            pos = 0;
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

fn parse_status_code(header_bytes: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(header_bytes).ok()?;
    let line = text.lines().next()?;
    let code = line.split_whitespace().nth(1)?;
    code.parse::<u16>().ok()
}

fn parse_headers(header_bytes: &[u8]) -> Result<BTreeMap<String, String>, UsageHttpError> {
    let text = std::str::from_utf8(header_bytes)
        .map_err(|_| UsageHttpError::InvalidResponse("non-UTF-8 response headers".to_owned()))?;
    let mut map = BTreeMap::new();
    for line in text.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let val = value.trim().to_owned();
            map.insert(key, val);
        }
    }
    Ok(map)
}

fn sanitize_url_for_log(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw) else {
        return "<invalid-url>".to_owned();
    };
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("***");
        let _ = url.set_password(Some("***"));
    }
    url.set_query(None);
    url.to_string()
}

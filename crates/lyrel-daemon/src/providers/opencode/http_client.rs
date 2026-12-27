//! Minimal pure-Rust HTTP/1.1 + SSE client over `tokio::net::TcpStream` (no extra crates).
//! Supports `Content-Length`, `Transfer-Encoding: chunked`, EOF bodies, per-call timeouts,
//! cancellation tokens, and streaming SSE event decoding.

use std::net::IpAddr;
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Maximum buffered body size for non-streaming JSON HTTP responses (`16 MiB`).
pub const MAX_HTTP_JSON_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Maximum buffered size for a single SSE event payload (`8 MiB`).
pub const MAX_SSE_EVENT_BYTES: usize = 8 * 1024 * 1024;

/// Errors raised by the lightweight OpenCode HTTP/SSE client.
#[derive(Debug, Error)]
pub enum HttpClientError {
    #[error("invalid URL '{0}': {1}")]
    InvalidUrl(String, String),
    #[error("unsupported URL scheme '{0}' (expected http)")]
    UnsupportedScheme(String),
    #[error("connection or I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP request timed out")]
    Timeout,
    #[error("HTTP request cancelled")]
    Cancelled,
    #[error("malformed HTTP response: {0}")]
    Protocol(String),
    #[error("HTTP response body exceeded {0} bytes")]
    BodyTooLarge(usize),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Completed non-streaming HTTP response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Returns `true` when HTTP status is in `200..=299`.
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// Case-insensitive lookup for the first matching response header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Parses the response body as UTF-8 JSON.
    pub fn json(&self) -> Result<Value, HttpClientError> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    /// Returns the response body decoded lossily as UTF-8.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Decoded Server-Sent Event frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
}

/// Normalizes a base HTTP URL by stripping trailing slashes.
pub fn normalize_base_url(raw: &str) -> Result<String, HttpClientError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed)
        .map_err(|e| HttpClientError::InvalidUrl(raw.to_owned(), e.to_string()))?;
    if parsed.scheme() != "http" {
        return Err(HttpClientError::UnsupportedScheme(
            parsed.scheme().to_owned(),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(HttpClientError::InvalidUrl(
            raw.to_owned(),
            "missing host".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Returns `true` when `raw` is a valid HTTP URL targeting loopback (`127.0.0.1`, `::1`, `localhost`).
pub fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if unbracketed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    unbracketed
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Joins a base URL and relative path cleanly without duplicate slashes.
pub fn join_url(base_url: &str, path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

/// Sends a single HTTP/1.1 request and buffers its response body up to [`MAX_HTTP_JSON_BODY_BYTES`].
pub async fn send_http_request(
    method: &str,
    url_str: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<HttpResponse, HttpClientError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(HttpClientError::Cancelled),
        res = tokio::time::timeout(timeout, send_http_request_inner(method, url_str, headers, body)) => {
            match res {
                Ok(inner) => inner,
                Err(_) => Err(HttpClientError::Timeout),
            }
        }
    }
}

/// Convenience helper sending a JSON POST request.
pub async fn post_json(
    url_str: &str,
    payload: &Value,
    extra_headers: &[(&str, &str)],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<HttpResponse, HttpClientError> {
    let encoded = serde_json::to_vec(payload)?;
    let mut headers = Vec::with_capacity(extra_headers.len() + 1);
    headers.push(("Content-Type", "application/json"));
    headers.extend_from_slice(extra_headers);
    send_http_request("POST", url_str, &headers, Some(&encoded), timeout, cancel).await
}

/// Convenience helper sending a GET request.
pub async fn get_http(
    url_str: &str,
    extra_headers: &[(&str, &str)],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<HttpResponse, HttpClientError> {
    send_http_request("GET", url_str, extra_headers, None, timeout, cancel).await
}

struct ParsedEndpoint {
    host_addr: String,
    host_header: String,
    request_target: String,
}

fn parse_endpoint(url_str: &str) -> Result<ParsedEndpoint, HttpClientError> {
    let parsed = Url::parse(url_str)
        .map_err(|e| HttpClientError::InvalidUrl(url_str.to_owned(), e.to_string()))?;
    if parsed.scheme() != "http" {
        return Err(HttpClientError::UnsupportedScheme(
            parsed.scheme().to_owned(),
        ));
    }
    let host = parsed.host_str().ok_or_else(|| {
        HttpClientError::InvalidUrl(url_str.to_owned(), "missing host".to_owned())
    })?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    let host_addr = if host.starts_with('[') {
        format!("{host}:{port}")
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let host_header = if port == 80 {
        host.to_owned()
    } else {
        host_addr.clone()
    };
    let mut target = parsed.path().to_owned();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(q) = parsed.query() {
        target.push('?');
        target.push_str(q);
    }
    Ok(ParsedEndpoint {
        host_addr,
        host_header,
        request_target: target,
    })
}

async fn write_request(
    stream: &mut TcpStream,
    method: &str,
    endpoint: &ParsedEndpoint,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    connection_close: bool,
) -> Result<(), HttpClientError> {
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let mut req = format!("{method} {} HTTP/1.1\r\n", endpoint.request_target);
    if !has_host {
        req.push_str(&format!("Host: {}\r\n", endpoint.host_header));
    }
    let mut has_connection = false;
    let mut has_content_length = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("connection") {
            has_connection = true;
        }
        if k.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    if !has_connection {
        req.push_str(if connection_close {
            "Connection: close\r\n"
        } else {
            "Connection: keep-alive\r\n"
        });
    }
    if let Some(bytes) = body
        && !has_content_length
    {
        req.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    if let Some(bytes) = body {
        stream.write_all(bytes).await?;
    }
    stream.flush().await?;
    Ok(())
}

async fn read_response_head(
    reader: &mut BufReader<TcpStream>,
) -> Result<(u16, Vec<(String, String)>), HttpClientError> {
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).await?;
    if n == 0 {
        return Err(HttpClientError::Protocol("empty HTTP response".to_owned()));
    }
    let mut parts = status_line.split_whitespace();
    let _http_ver = parts
        .next()
        .ok_or_else(|| HttpClientError::Protocol("missing HTTP version".to_owned()))?;
    let status_str = parts
        .next()
        .ok_or_else(|| HttpClientError::Protocol("missing HTTP status code".to_owned()))?;
    let status = status_str
        .parse::<u16>()
        .map_err(|_| HttpClientError::Protocol(format!("invalid status code '{status_str}'")))?;

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).await?;
        if bytes == 0 {
            return Err(HttpClientError::Protocol(
                "unexpected EOF in HTTP headers".to_owned(),
            ));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        let (k, v) = trimmed
            .split_once(':')
            .ok_or_else(|| HttpClientError::Protocol(format!("malformed header '{trimmed}'")))?;
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    Ok((status, headers))
}

fn is_chunked(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding")
            && v.split(',')
                .any(|p| p.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn content_length(headers: &[(String, String)]) -> Option<usize> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
}

async fn send_http_request_inner(
    method: &str,
    url_str: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResponse, HttpClientError> {
    let endpoint = parse_endpoint(url_str)?;
    let mut stream = TcpStream::connect(&endpoint.host_addr).await?;
    write_request(&mut stream, method, &endpoint, headers, body, true).await?;
    let mut reader = BufReader::new(stream);
    let (status, resp_headers) = read_response_head(&mut reader).await?;

    let resp_body = if status == 204 || status == 304 || method.eq_ignore_ascii_case("HEAD") {
        Vec::new()
    } else if is_chunked(&resp_headers) {
        read_chunked_body(&mut reader, MAX_HTTP_JSON_BODY_BYTES).await?
    } else if let Some(len) = content_length(&resp_headers) {
        if len > MAX_HTTP_JSON_BODY_BYTES {
            return Err(HttpClientError::BodyTooLarge(MAX_HTTP_JSON_BODY_BYTES));
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await?;
        buf
    } else {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = reader.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len() + n > MAX_HTTP_JSON_BODY_BYTES {
                return Err(HttpClientError::BodyTooLarge(MAX_HTTP_JSON_BODY_BYTES));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        buf
    };

    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: resp_body,
    })
}

async fn read_chunked_body(
    reader: &mut BufReader<TcpStream>,
    limit: usize,
) -> Result<Vec<u8>, HttpClientError> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader.read_line(&mut size_line).await?;
        if n == 0 {
            return Err(HttpClientError::Protocol(
                "unexpected EOF in chunk size".to_owned(),
            ));
        }
        let size_hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| HttpClientError::Protocol(format!("invalid chunk size '{size_hex}'")))?;
        if chunk_len == 0 {
            // Drain trailing CRLF/trailers.
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer).await;
            break;
        }
        if out.len() + chunk_len > limit {
            return Err(HttpClientError::BodyTooLarge(limit));
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        reader.read_exact(&mut out[start..]).await?;
        // Consume CRLF after chunk payload.
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).await?;
    }
    Ok(out)
}

/// Active streaming HTTP/1.1 Server-Sent Events connection.
pub struct SseStream {
    reader: BufReader<TcpStream>,
    chunked: bool,
    chunk_remaining: usize,
    eof: bool,
    raw_buf: Vec<u8>,
    event_name: Option<String>,
    event_id: Option<String>,
    data_lines: Vec<String>,
}

impl SseStream {
    /// Connects to an SSE endpoint and validates the HTTP status and response headers.
    pub async fn connect(
        url_str: &str,
        extra_headers: &[(&str, &str)],
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Self, HttpClientError> {
        let connect_fut = async {
            let endpoint = parse_endpoint(url_str)?;
            let mut stream = TcpStream::connect(&endpoint.host_addr).await?;
            let mut headers = Vec::with_capacity(extra_headers.len() + 2);
            headers.push(("Accept", "text/event-stream"));
            headers.push(("Cache-Control", "no-cache"));
            headers.extend_from_slice(extra_headers);
            write_request(&mut stream, "GET", &endpoint, &headers, None, true).await?;
            let mut reader = BufReader::new(stream);
            let (status, resp_headers) = read_response_head(&mut reader).await?;
            if !(200..300).contains(&status) {
                return Err(HttpClientError::Protocol(format!(
                    "SSE endpoint returned HTTP {status}"
                )));
            }
            let chunked = is_chunked(&resp_headers);
            Ok(Self {
                reader,
                chunked,
                chunk_remaining: 0,
                eof: false,
                raw_buf: Vec::new(),
                event_name: None,
                event_id: None,
                data_lines: Vec::new(),
            })
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(HttpClientError::Cancelled),
            res = tokio::time::timeout(timeout, connect_fut) => match res {
                Ok(inner) => inner,
                Err(_) => Err(HttpClientError::Timeout),
            }
        }
    }

    /// Reads the next complete SSE event, returning `Ok(None)` cleanly on EOF.
    pub async fn next_event(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<SseEvent>, HttpClientError> {
        loop {
            let Some(line) = self.read_line_decoded(cancel).await? else {
                // Flush pending event if stream closed without trailing blank line.
                if !self.data_lines.is_empty() {
                    return Ok(Some(self.take_event()));
                }
                return Ok(None);
            };
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                if !self.data_lines.is_empty() {
                    return Ok(Some(self.take_event()));
                }
                self.event_name = None;
                self.event_id = None;
                continue;
            }
            if trimmed.starts_with(':') {
                continue;
            }
            let (field, raw_val) = match trimmed.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (trimmed, ""),
            };
            match field {
                "event" => self.event_name = Some(raw_val.to_owned()),
                "id" => self.event_id = Some(raw_val.to_owned()),
                "data" => {
                    let total: usize =
                        self.data_lines.iter().map(String::len).sum::<usize>() + raw_val.len();
                    if total > MAX_SSE_EVENT_BYTES {
                        return Err(HttpClientError::BodyTooLarge(MAX_SSE_EVENT_BYTES));
                    }
                    self.data_lines.push(raw_val.to_owned());
                }
                _ => {}
            }
        }
    }

    fn take_event(&mut self) -> SseEvent {
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        SseEvent {
            event: self.event_name.take(),
            data,
            id: self.event_id.take(),
        }
    }

    async fn read_line_decoded(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, HttpClientError> {
        loop {
            if let Some(pos) = self.raw_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = self.raw_buf.drain(..=pos).collect();
                return Ok(Some(String::from_utf8_lossy(&line_bytes).into_owned()));
            }
            if self.eof {
                if self.raw_buf.is_empty() {
                    return Ok(None);
                }
                let rem = std::mem::take(&mut self.raw_buf);
                return Ok(Some(String::from_utf8_lossy(&rem).into_owned()));
            }
            let n = self.fill_decoded_bytes(cancel).await?;
            if n == 0 {
                self.eof = true;
            }
        }
    }

    async fn fill_decoded_bytes(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<usize, HttpClientError> {
        if !self.chunked {
            let mut tmp = [0u8; 4096];
            let n = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(HttpClientError::Cancelled),
                res = self.reader.read(&mut tmp) => res?,
            };
            self.raw_buf.extend_from_slice(&tmp[..n]);
            return Ok(n);
        }

        if self.chunk_remaining == 0 {
            let mut size_line = String::new();
            let n = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(HttpClientError::Cancelled),
                res = self.reader.read_line(&mut size_line) => res?,
            };
            if n == 0 {
                return Ok(0);
            }
            let size_hex = size_line.trim().split(';').next().unwrap_or("").trim();
            let chunk_len = usize::from_str_radix(size_hex, 16).map_err(|_| {
                HttpClientError::Protocol(format!("invalid SSE chunk size '{size_hex}'"))
            })?;
            if chunk_len == 0 {
                let mut trailer = String::new();
                let _ = self.reader.read_line(&mut trailer).await;
                return Ok(0);
            }
            self.chunk_remaining = chunk_len;
        }

        let to_read = self.chunk_remaining.min(4096);
        let mut tmp = vec![0u8; to_read];
        let n = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HttpClientError::Cancelled),
            res = self.reader.read(&mut tmp) => res?,
        };
        if n == 0 {
            return Err(HttpClientError::Protocol(
                "unexpected EOF inside SSE chunk".to_owned(),
            ));
        }
        self.raw_buf.extend_from_slice(&tmp[..n]);
        self.chunk_remaining -= n;
        if self.chunk_remaining == 0 {
            let mut crlf = [0u8; 2];
            let _ = self.reader.read_exact(&mut crlf).await;
        }
        Ok(n)
    }
}

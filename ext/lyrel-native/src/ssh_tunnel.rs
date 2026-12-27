//! Managed local SSH port-forwarding tunnel (`TransportKind::SshTunnel`).
//!
//! Security & lifecycle invariants:
//! - Launches `ssh` strictly with `shell: false` (explicit argv array; zero shell string concatenation).
//! - Rejects leading `-` option injection in `user`, `host`, and `identity`, and forbids embedded
//!   passwords inside `ssh://` URIs.
//! - Passes `--` end-of-options separator before the destination target.
//! - Binds local ephemeral loopback port `127.0.0.1:<free_port>` forwarding to remote daemon port.
//! - Redacts passwords, tokens, bearer headers, and private key blocks from captured stderr.
//! - Tracks and cleanly terminates + reaps the child SSH process on `shutdown()` or `Drop` (zero orphans).
//! - Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on `wasm32`.

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::process::Stdio;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

fn has_ascii_control(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn percent_decode_component(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = (bytes[i + 1] as char).to_digit(16).ok_or(())?;
            let lo = (bytes[i + 2] as char).to_digit(16).ok_or(())?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// Default remote Daemon port forwarded over SSH when `remotePort` is omitted.
pub const DEFAULT_REMOTE_DAEMON_PORT: u16 = 6789;

/// Maximum captured SSH stderr bytes retained for redacted diagnostics.
#[cfg(not(target_arch = "wasm32"))]
const MAX_STDERR_BYTES: usize = 16 * 1024;

/// Parsed, validated `ssh://` tunnel specification (never carries passwords).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTunnelSpec {
    /// Optional SSH username (validated against leading `-` option injection).
    pub user: Option<String>,
    /// Remote SSH host (validated against leading `-` option injection).
    pub host: String,
    /// Optional remote SSH port (`1..=65535`).
    pub ssh_port: Option<u16>,
    /// Remote loopback port where the target Daemon is already running (`1..=65535`).
    pub remote_port: u16,
    /// Optional identity file path (validated against leading `-` option injection).
    pub identity_file: Option<String>,
}

impl SshTunnelSpec {
    /// Parses `ssh://[user@]host[:port][?remotePort=6789&identity=/path]`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || has_ascii_control(trimmed) {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "ssh:// URL must not be empty or contain control characters",
                false,
            ));
        }
        let Some(rest) = trimmed.strip_prefix("ssh://") else {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "SSH tunnel URL must start with ssh://",
                false,
            ));
        };
        if rest.contains('#') {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "ssh:// URL must not contain fragments",
                false,
            ));
        }

        let (without_query, query) = match rest.find('?') {
            Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
            None => (rest, None),
        };
        let (authority, path) = match without_query.find('/') {
            Some(idx) => (&without_query[..idx], &without_query[idx..]),
            None => (without_query, ""),
        };
        if !path.is_empty() && path != "/" {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "ssh:// URL must not include a remote path",
                false,
            ));
        }

        let (user, host_port) = match authority.rsplit_once('@') {
            Some((u, hp)) => {
                if u.contains(':') {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "embedded passwords in ssh:// URLs are forbidden",
                        false,
                    ));
                }
                let decoded_user = percent_decode_component(u).map_err(|_| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        "invalid SSH username encoding",
                        false,
                    )
                })?;
                validate_ssh_arg_token("user", &decoded_user)?;
                (Some(decoded_user), hp)
            }
            None => (None, authority),
        };

        let (host, ssh_port) = parse_ssh_host_port(host_port)?;
        validate_ssh_arg_token("host", &host)?;

        let mut remote_port = DEFAULT_REMOTE_DAEMON_PORT;
        let mut identity_file: Option<String> = None;

        if let Some(q) = query {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
                let key = percent_decode_component(raw_k).map_err(|_| {
                    coded_error(CODE_INVALID_ARGUMENT, "invalid ssh query key", false)
                })?;
                let val = percent_decode_component(raw_v).map_err(|_| {
                    coded_error(CODE_INVALID_ARGUMENT, "invalid ssh query value", false)
                })?;
                match key.as_str() {
                    "remotePort" => {
                        remote_port = parse_nonzero_port(&val, "remotePort")?;
                    }
                    "identity" => {
                        validate_ssh_identity(&val)?;
                        identity_file = Some(val);
                    }
                    "password" => {
                        return Err(coded_error(
                            CODE_INVALID_ARGUMENT,
                            "password query parameter is forbidden on ssh:// URLs",
                            false,
                        ));
                    }
                    _ => {}
                }
            }
        }

        Ok(Self {
            user,
            host,
            ssh_port,
            remote_port,
            identity_file,
        })
    }

    /// Formats the SSH destination (`user@host` or `host`) placed strictly after `--`.
    pub fn destination(&self) -> String {
        match &self.user {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        }
    }
}

fn validate_ssh_arg_token(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("SSH {field} must not be empty"),
            false,
        ));
    }
    if value.starts_with('-') {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("SSH {field} must not start with '-' (option injection blocked)"),
            false,
        ));
    }
    if has_ascii_control(value) || value.chars().any(char::is_whitespace) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("SSH {field} must not contain whitespace or control characters"),
            false,
        ));
    }
    Ok(())
}

fn validate_ssh_identity(path: &str) -> Result<(), String> {
    if path.is_empty() || path.starts_with('-') || has_ascii_control(path) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "SSH identity path is invalid or starts with '-'",
            false,
        ));
    }
    Ok(())
}

fn parse_ssh_host_port(input: &str) -> Result<(String, Option<u16>), String> {
    if input.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "SSH host is required",
            false,
        ));
    }
    if let Some(rest) = input.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "unterminated IPv6 literal in ssh:// URL",
                false,
            ));
        };
        if after.is_empty() {
            return Ok((host.to_owned(), None));
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "invalid IPv6 port syntax in ssh:// URL",
                false,
            ));
        };
        return Ok((host.to_owned(), Some(parse_nonzero_port(port_str, "port")?)));
    }
    if let Some((host, port_str)) = input.rsplit_once(':') {
        if host.contains(':') {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "IPv6 SSH hosts must be bracketed",
                false,
            ));
        }
        return Ok((host.to_owned(), Some(parse_nonzero_port(port_str, "port")?)));
    }
    Ok((input.to_owned(), None))
}

fn parse_nonzero_port(raw: &str, name: &str) -> Result<u16, String> {
    let port: u16 = raw.parse().map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid {name}: must be 1..=65535"),
            false,
        )
    })?;
    if port == 0 {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("invalid {name}: port 0 is not permitted"),
            false,
        ));
    }
    Ok(port)
}

/// Redacts passwords, passphrases, tokens, authorization headers, and private key blocks
/// from SSH stderr diagnostics before surfacing them upward.
pub fn redact_ssh_stderr(raw: &str) -> String {
    let mut out = Vec::new();
    let mut in_private_key = false;
    for line in raw.lines() {
        let upper = line.to_ascii_uppercase();
        if upper.contains("-----BEGIN ") && upper.contains("PRIVATE KEY-----") {
            in_private_key = true;
            out.push("[REDACTED PRIVATE KEY BLOCK]".to_owned());
            continue;
        }
        if in_private_key {
            if upper.contains("-----END ") && upper.contains("PRIVATE KEY-----") {
                in_private_key = false;
            }
            continue;
        }

        let lower = line.to_ascii_lowercase();
        if lower.contains("authorization:") {
            out.push("Authorization: [REDACTED]".to_owned());
            continue;
        }
        out.push(redact_sensitive_kv(line));
    }
    out.join("\n")
}

fn redact_sensitive_kv(line: &str) -> String {
    let mut result = line.to_owned();
    for key in ["password=", "passphrase=", "token=", "invite=", "secret="] {
        let lower = result.to_ascii_lowercase();
        if let Some(pos) = lower.find(key) {
            let val_start = pos + key.len();
            let val_end = result[val_start..]
                .find(|c: char| c.is_whitespace() || c == '&' || c == ';')
                .map(|rel| val_start + rel)
                .unwrap_or(result.len());
            result.replace_range(val_start..val_end, "[REDACTED]");
        }
    }
    result
}

/// Exponential backoff configuration for transient SSH tunnel startup retries.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct SshBackoffConfig {
    /// Maximum startup attempts before failing.
    pub max_attempts: u32,
    /// Initial delay after the first failed attempt.
    pub initial_delay: Duration,
    /// Maximum delay between retries.
    pub max_delay: Duration,
    /// Per-attempt readiness timeout.
    pub attempt_timeout: Duration,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for SshBackoffConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            initial_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(5),
            attempt_timeout: Duration::from_secs(10),
        }
    }
}

/// Live handle to a managed local SSH port-forwarding subprocess.
///
/// Guarantees child termination and reaping on both [`Self::shutdown`] and `Drop`.
#[cfg(not(target_arch = "wasm32"))]
pub struct SshTunnelHandle {
    local_port: u16,
    pid: u32,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    stderr_buf: Arc<Mutex<String>>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SshTunnelHandle {
    /// Local ephemeral loopback port bound by this tunnel (`127.0.0.1:<port>`).
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// WebSocket URL pointing at the local forwarded Daemon port.
    pub fn local_ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}/ws", self.local_port)
    }

    /// OS process ID of the managed SSH child process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns the redacted stderr diagnostics collected so far.
    pub fn redacted_stderr(&self) -> String {
        let raw = self
            .stderr_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        redact_ssh_stderr(&raw)
    }

    /// Gracefully terminates and reaps the child SSH process.
    pub async fn shutdown(mut self) {
        let maybe_child = self.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = maybe_child {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for SshTunnelHandle {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.start_kill();
            // Best-effort synchronous reap so no zombie/orphan remains.
            for _ in 0..20 {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn reserve_ephemeral_local_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|err| format!("failed to allocate local ephemeral SSH forward port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("failed to read local ephemeral SSH forward port: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Starts a managed local SSH tunnel using the system `ssh` binary (`shell: false`).
#[cfg(not(target_arch = "wasm32"))]
pub async fn start_ssh_tunnel(
    spec: &SshTunnelSpec,
    timeout: Duration,
) -> Result<SshTunnelHandle, String> {
    start_ssh_tunnel_with_program(Path::new("ssh"), spec, timeout).await
}

/// Starts a managed local SSH tunnel using an explicit executable path (`shell: false`).
#[cfg(not(target_arch = "wasm32"))]
pub async fn start_ssh_tunnel_with_program(
    program: &Path,
    spec: &SshTunnelSpec,
    timeout: Duration,
) -> Result<SshTunnelHandle, String> {
    use tokio::io::AsyncReadExt;

    let local_port = reserve_ephemeral_local_port()?;
    let forward = format!("127.0.0.1:{local_port}:127.0.0.1:{}", spec.remote_port);

    let mut cmd = tokio::process::Command::new(program);
    cmd.arg("-N")
        .arg("-T")
        .arg("-o")
        .arg("ExitOnForwardFailure=yes")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ServerAliveInterval=15")
        .arg("-o")
        .arg("ServerAliveCountMax=3")
        .arg("-L")
        .arg(&forward);

    if let Some(port) = spec.ssh_port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(ref identity) = spec.identity_file {
        cmd.arg("-i").arg(identity);
    }
    // End-of-options separator ensures destination can never be parsed as an SSH flag.
    cmd.arg("--").arg(spec.destination());

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn SSH tunnel process: {err}"))?;
    let pid = child.id().unwrap_or(0);

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let mut stderr_task = child.stderr.take().map(|mut stderr| {
        let buf = Arc::clone(&stderr_buf);
        tokio::spawn(async move {
            let mut chunk = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&chunk[..n]);
                let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
                guard.push_str(&text);
                if guard.len() > MAX_STDERR_BYTES {
                    let excess = guard.len() - MAX_STDERR_BYTES;
                    let mut drain_to = excess;
                    while drain_to < guard.len() && !guard.is_char_boundary(drain_to) {
                        drain_to += 1;
                    }
                    guard.drain(..drain_to);
                }
            }
        })
    });

    let deadline = tokio::time::Instant::now() + timeout;
    let connect_addr = format!("127.0.0.1:{local_port}");
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            // Give stderr task a brief moment to flush final lines.
            if let Some(task) = stderr_task.take() {
                let _ = tokio::time::sleep(Duration::from_millis(25)).await;
                task.abort();
            }
            let raw = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let diag = redact_ssh_stderr(&raw);
            return Err(coded_error(
                "SSH_TUNNEL_FAILED",
                if diag.is_empty() {
                    format!("SSH tunnel exited early ({status})")
                } else {
                    format!("SSH tunnel exited early ({status}): {diag}")
                },
                true,
            ));
        }
        if tokio::net::TcpStream::connect(&connect_addr).await.is_ok() {
            return Ok(SshTunnelHandle {
                local_port,
                pid,
                child: Arc::new(Mutex::new(Some(child))),
                stderr_buf,
                stderr_task,
            });
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(task) = stderr_task.take() {
                task.abort();
            }
            let raw = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let diag = redact_ssh_stderr(&raw);
            return Err(coded_error(
                "SSH_TUNNEL_TIMEOUT",
                if diag.is_empty() {
                    format!("SSH tunnel timed out after {}ms", timeout.as_millis())
                } else {
                    format!(
                        "SSH tunnel timed out after {}ms: {diag}",
                        timeout.as_millis()
                    )
                },
                true,
            ));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Starts a managed local SSH tunnel with exponential backoff retry on transient failures.
#[cfg(not(target_arch = "wasm32"))]
pub async fn start_ssh_tunnel_with_backoff(
    program: &Path,
    spec: &SshTunnelSpec,
    backoff: SshBackoffConfig,
) -> Result<SshTunnelHandle, String> {
    let attempts = backoff.max_attempts.max(1);
    let mut delay = backoff.initial_delay;
    let mut last_err = String::new();
    for attempt in 1..=attempts {
        match start_ssh_tunnel_with_program(program, spec, backoff.attempt_timeout).await {
            Ok(handle) => return Ok(handle),
            Err(err) => {
                last_err = err;
                if attempt < attempts {
                    tokio::time::sleep(delay.min(backoff.max_delay)).await;
                    delay = delay.saturating_mul(2).min(backoff.max_delay);
                }
            }
        }
    }
    Err(last_err)
}

/// Stub returning `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub fn start_ssh_tunnel_unavailable() -> Result<(), String> {
    Err(feature_unavailable_error(
        "Transport.SshTunnel",
        "SSH tunnel subprocesses are unavailable on web",
    ))
}

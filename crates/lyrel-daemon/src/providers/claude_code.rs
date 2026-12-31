//! Zero Node.js pure-Rust **Claude Code** provider adapter (`claude` CLI `stream-json` stdio).
//!
//! Key contracts (Slice 2 Ticket 02 / ADR-0003):
//! - Spawns `claude` with `shell: false` (Windows-safe) and optional [`LaunchWrap`].
//! - Clears stale `CLAUDE_CODE_ENTRYPOINT` while explicitly preserving `CLAUDE_AGENT_SDK_VERSION`
//!   so `ai-title` auto-titling remains active.
//! - Probes the CLI version to choose stdin control `initialize` MCP injection versus
//!   `--mcp-config <json>` CLI argument injection.
//! - Supports `fast_mode` and `ultracode` live apply and accurate `can_stop_runtime()` vetoing.
//! - Runs `model-discovery` inside an isolated temporary directory with a `10s` handshake timeout;
//!   on completion (or timeout) closes stdin ONLY and waits up to `60s` for clean self-exit —
//!   **NEVER** sends `SIGKILL` / `TerminateProcess` (protects OAuth refresh tokens).
//! - Advertises `perTaskStopAffordance: true`; allows `interrupt` ONLY during a main turn
//!   (`system/init` ↔ `result`) and retracts queued unread **Steer** messages before interrupting.
//! - Routes background wakeup messages via `command_lifecycle`.
//! - Imports `~/.claude/projects/` JSONL files in strict `1 MiB` chunks; for subagent JSONL files,
//!   records token usage from the **last assistant message's `usage`** rather than summing.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, McpSessionEndpoint,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, QuestionOption, QuestionPromptStep, RewindResult,
    RewindScope, SteerOptions, SteerResult, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::omp::merge_session_custom_env_and_args;

/// Canonical provider identifier for Claude Code.
pub const CLAUDE_PROVIDER_ID: &str = "claude";
/// Environment variable cleared on spawn to avoid inheriting stale host entrypoints.
pub const CLAUDE_CODE_ENTRYPOINT_ENV: &str = "CLAUDE_CODE_ENTRYPOINT";
/// Environment variable explicitly preserved/set so `ai-title` auto-titling stays enabled.
pub const CLAUDE_AGENT_SDK_VERSION_ENV: &str = "CLAUDE_AGENT_SDK_VERSION";
/// Default SDK version injected when the host environment does not already define one.
pub const DEFAULT_CLAUDE_AGENT_SDK_VERSION: &str = "0.2.98";
/// Minimum Claude CLI version supporting MCP server injection via stdin control `initialize`.
pub const CLAUDE_CONTROL_INIT_MCP_MIN_VERSION: ClaudeVersion = ClaudeVersion::new(1, 0, 50);
/// Default handshake timeout for `model-discovery` (`10s`).
pub const CLAUDE_MODEL_DISCOVERY_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default graceful self-exit wait for `model-discovery` after closing stdin (`60s`).
pub const CLAUDE_MODEL_DISCOVERY_EXIT_WAIT: Duration = Duration::from_secs(60);
/// Default timeout for `--version` probe (`5s`).
pub const CLAUDE_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Strict chunk size used when importing `~/.claude/projects/` JSONL history (`1 MiB`).
pub const CLAUDE_IMPORT_CHUNK_BYTES: usize = 1024 * 1024;
/// Default graceful wait when closing a live interactive session after closing stdin (`2s`).
pub const CLAUDE_SESSION_EXIT_WAIT: Duration = Duration::from_secs(2);

/// Parsed semantic version of the `claude` CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClaudeVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ClaudeVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// Strategy used to pass MCP server config to the `claude` CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeMcpInjectionMode {
    /// Pass `mcpServers` inside the stdin `control_request` (`subtype: "initialize"`) payload.
    ControlInitialize,
    /// Pass `--mcp-config <json>` on the command line (`shell: false`).
    CliFlag,
}

/// Parses a semver triple (`major.minor.patch`) from `claude --version` output.
pub fn parse_claude_version(raw: &str) -> Option<ClaudeVersion> {
    let mut best: Option<ClaudeVersion> = None;
    for token in raw.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
        let trimmed = token.trim_matches('.');
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split('.');
        let (Some(maj), Some(min), Some(pat)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if let (Ok(major), Ok(minor), Ok(patch)) =
            (maj.parse::<u32>(), min.parse::<u32>(), pat.parse::<u32>())
        {
            best = Some(ClaudeVersion::new(major, minor, patch));
            break;
        }
    }
    best
}

/// Chooses MCP injection transport from the probed CLI version.
pub fn claude_mcp_injection_mode(version: Option<ClaudeVersion>) -> ClaudeMcpInjectionMode {
    match version {
        Some(v) if v >= CLAUDE_CONTROL_INIT_MCP_MIN_VERSION => {
            ClaudeMcpInjectionMode::ControlInitialize
        }
        _ => ClaudeMcpInjectionMode::CliFlag,
    }
}

/// Configuration for [`ClaudeCodeProvider`].
#[derive(Debug, Clone)]
pub struct ClaudeCodeConfig {
    /// Executable path or command name (defaults to `"claude"`).
    pub binary: String,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
    /// Extra environment variables merged after environment hygiene.
    pub env: BTreeMap<String, String>,
    /// Handshake timeout for `model-discovery` (default `10s`).
    pub discovery_handshake_timeout: Duration,
    /// Max wait after closing stdin during `model-discovery` — NEVER SIGKILL (default `60s`).
    pub discovery_exit_wait: Duration,
    /// Timeout for `--version` probe (default `5s`).
    pub version_probe_timeout: Duration,
    /// Graceful exit wait when closing an active session (default `2s`).
    pub session_exit_wait: Duration,
    /// Optional fallback SDK version when `CLAUDE_AGENT_SDK_VERSION` is absent from host env.
    pub default_sdk_version: String,
    /// Optional override for `~/.claude/projects/` root when importing history.
    pub projects_dir: Option<PathBuf>,
}

impl Default for ClaudeCodeConfig {
    fn default() -> Self {
        Self {
            binary: "claude".to_owned(),
            launch_wrap: None,
            env: BTreeMap::new(),
            discovery_handshake_timeout: CLAUDE_MODEL_DISCOVERY_HANDSHAKE_TIMEOUT,
            discovery_exit_wait: CLAUDE_MODEL_DISCOVERY_EXIT_WAIT,
            version_probe_timeout: CLAUDE_VERSION_PROBE_TIMEOUT,
            session_exit_wait: CLAUDE_SESSION_EXIT_WAIT,
            default_sdk_version: DEFAULT_CLAUDE_AGENT_SDK_VERSION.to_owned(),
            projects_dir: None,
        }
    }
}

/// RAII guard for an isolated temporary directory used during `model-discovery`.
struct DiscoveryTempDir {
    path: PathBuf,
}

impl DiscoveryTempDir {
    fn create() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("lyrel-claude-discovery-{}", Uuid::new_v4()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DiscoveryTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Builds sanitized child environment variables for `claude`:
/// - Removes stale `CLAUDE_CODE_ENTRYPOINT`.
/// - Explicitly preserves `CLAUDE_AGENT_SDK_VERSION` (keeping host value if set, else fallback).
/// - Injects `CLAUDE_CONFIG_DIR` when a **Provider instance** provides an isolated `credentials_dir`.
fn build_claude_env(
    config: &ClaudeCodeConfig,
    credentials_dir: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env = config.env.clone();
    // Always remove stale CLAUDE_CODE_ENTRYPOINT even if provided by config.env.
    env.remove(CLAUDE_CODE_ENTRYPOINT_ENV);
    // Explicitly preserve CLAUDE_AGENT_SDK_VERSION for ai-title auto-titling.
    if !env.contains_key(CLAUDE_AGENT_SDK_VERSION_ENV) {
        let preserved = std::env::var(CLAUDE_AGENT_SDK_VERSION_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| config.default_sdk_version.clone());
        env.insert(CLAUDE_AGENT_SDK_VERSION_ENV.to_owned(), preserved);
    }
    if let Some(dir) = credentials_dir.map(str::trim).filter(|s| !s.is_empty()) {
        env.insert("CLAUDE_CONFIG_DIR".to_owned(), dir.to_owned());
    }
    env
}

/// Applies `env` and optional `launch_wrap` onto a `shell: false` Tokio [`Command`].
fn build_claude_command(
    program: &str,
    args: &[String],
    config: &ClaudeCodeConfig,
    session_wrap: Option<&LaunchWrap>,
    credentials_dir: Option<&str>,
) -> Command {
    let base_env = build_claude_env(config, credentials_dir);
    let active_wrap = session_wrap.or(config.launch_wrap.as_ref());
    let (final_prog, final_args, mut final_env) = match active_wrap {
        Some(wrap) => wrap.wrap(program, args, &base_env),
        None => (program.to_owned(), args.to_vec(), base_env),
    };
    // Ensure a launch wrapper cannot re-inject a stale CLAUDE_CODE_ENTRYPOINT.
    final_env.remove(CLAUDE_CODE_ENTRYPOINT_ENV);
    let mut cmd = Command::new(&final_prog);
    cmd.args(&final_args);
    cmd.env_remove(CLAUDE_CODE_ENTRYPOINT_ENV);
    for (k, v) in final_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Pure-Rust **Claude Code** provider implementing [`ProviderClient`].
pub struct ClaudeCodeProvider {
    config: ClaudeCodeConfig,
    cached_version: Mutex<Option<(Option<BinaryFingerprint>, Option<ClaudeVersion>)>>,
}

impl Default for ClaudeCodeProvider {
    fn default() -> Self {
        Self::new(ClaudeCodeConfig::default())
    }
}

impl ClaudeCodeProvider {
    pub fn new(config: ClaudeCodeConfig) -> Self {
        Self {
            config,
            cached_version: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &ClaudeCodeConfig {
        &self.config
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        resolve_binary_on_path(&self.config.binary)
    }

    /// Probes `claude --version` with `shell: false`, caching by stat-only [`BinaryFingerprint`].
    pub async fn probe_version(&self, session_wrap: Option<&LaunchWrap>) -> Option<ClaudeVersion> {
        let fp = self.binary_fingerprint();
        if let Some((ref cached_fp, cached_ver)) = *self
            .cached_version
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            && cached_fp == &fp
        {
            return cached_ver;
        }
        let binary = self
            .resolve_binary()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.config.binary.clone());
        let args = vec!["--version".to_owned()];
        let mut cmd = build_claude_command(&binary, &args, &self.config, session_wrap, None);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return None,
        };
        let out = tokio::time::timeout(self.config.version_probe_timeout, child.wait_with_output())
            .await
            .ok()?
            .ok()?;
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed = parse_claude_version(&combined);
        *self
            .cached_version
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((fp, parsed));
        parsed
    }

    /// Runs `model-discovery` inside an isolated temp directory with a `10s` handshake timeout.
    ///
    /// **OAuth protection**: After reading the handshake response (or on timeout/error/cancel),
    /// closes `stdin` ONLY and waits up to `discovery_exit_wait` (default `60s`) for clean
    /// self-exit. **NEVER** calls `SIGKILL`, `TerminateProcess`, or `child.kill()`.
    pub async fn discover_catalog(
        &self,
        cancel: CancellationToken,
    ) -> Result<(ProviderCatalog, Option<ClaudeVersion>), AgentProviderError> {
        let Some(binary_path) = self.resolve_binary() else {
            return Err(AgentProviderError::Unavailable(
                CLAUDE_PROVIDER_ID.to_owned(),
            ));
        };
        let version = self.probe_version(None).await;
        let tmp_dir = DiscoveryTempDir::create().map_err(|e| AgentProviderError::Other {
            code: "claude_discovery_tmpdir_failed",
            message: e.to_string(),
        })?;
        let args = vec![
            "--print".to_owned(),
            "--input-format".to_owned(),
            "stream-json".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
            "--verbose".to_owned(),
        ];
        let prog = binary_path.to_string_lossy().into_owned();
        let mut cmd = build_claude_command(&prog, &args, &self.config, None, None);
        cmd.current_dir(tmp_dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // CRITICAL: Never auto-kill on drop so OAuth refresh tokens cannot be corrupted.
            .kill_on_drop(false);
        let mut child = cmd.spawn().map_err(|e| AgentProviderError::Other {
            code: "claude_spawn_failed",
            message: e.to_string(),
        })?;
        let mut stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentProviderError::Other {
                code: "claude_stdout_missing",
                message: "claude discovery child stdout was not piped".to_owned(),
            })?;

        let req_id = format!("init-{}", Uuid::new_v4().simple());
        let init_frame = json!({
            "type": "control_request",
            "request_id": req_id,
            "request": {
                "subtype": "initialize",
            }
        });
        if let Some(ref mut writer) = stdin {
            let line = format!("{init_frame}\n");
            let _ = writer.write_all(line.as_bytes()).await;
            let _ = writer.flush().await;
        }

        let mut reader = BufReader::new(stdout).lines();
        let handshake_result = tokio::time::timeout(self.config.discovery_handshake_timeout, async {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        return Err(AgentProviderError::Cancelled);
                    }
                    line_res = reader.next_line() => {
                        match line_res {
                            Ok(Some(line)) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                                    continue;
                                };
                                if val.get("type").and_then(Value::as_str) == Some("control_response") {
                                    let resp_id = val
                                        .pointer("/response/request_id")
                                        .or_else(|| val.get("request_id"))
                                        .and_then(Value::as_str);
                                    if resp_id.is_none() || resp_id == Some(req_id.as_str()) {
                                        return Ok(val);
                                    }
                                }
                            }
                            Ok(None) => {
                                return Err(AgentProviderError::Other {
                                    code: "claude_discovery_eof",
                                    message: "claude exited before returning initialize response".to_owned(),
                                });
                            }
                            Err(e) => {
                                return Err(AgentProviderError::Other {
                                    code: "claude_discovery_io",
                                    message: e.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        })
        .await;

        // Close stdin ONLY and wait up to `discovery_exit_wait` (default 60s) for clean exit.
        // NEVER send SIGKILL / TerminateProcess even on timeout!
        drop(stdin);
        let _ = reader;
        wait_clean_exit_no_kill(child, self.config.discovery_exit_wait).await;
        // Keep `tmp_dir` alive until after child exit attempt completes.
        drop(tmp_dir);

        let response = match handshake_result {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => return Err(err),
            Err(_) => {
                return Err(AgentProviderError::Other {
                    code: "claude_discovery_timeout",
                    message: format!(
                        "Claude model-discovery handshake timed out after {}ms",
                        self.config.discovery_handshake_timeout.as_millis()
                    ),
                });
            }
        };

        let catalog = parse_discovery_catalog(&response);
        Ok((catalog, version))
    }

    /// Imports history from all JSONL files under `projects_dir` (defaults to
    /// `$HOME/.claude/projects/`) using strict `1 MiB` chunked reads.
    pub fn import_history(
        &self,
        projects_dir_override: Option<&Path>,
    ) -> io::Result<Vec<ImportedClaudeSession>> {
        let dir = projects_dir_override
            .map(PathBuf::from)
            .or_else(|| self.config.projects_dir.clone())
            .or_else(default_claude_projects_dir)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "cannot determine ~/.claude/projects directory",
                )
            })?;
        import_claude_projects_dir(&dir)
    }

    async fn spawn_session(
        &self,
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        let Some(binary_path) = self.resolve_binary() else {
            return Err(AgentProviderError::Unavailable(
                CLAUDE_PROVIDER_ID.to_owned(),
            ));
        };
        let session_wrap = config.launch_wrap.as_ref();
        let version = self.probe_version(session_wrap).await;
        let mcp_mode = claude_mcp_injection_mode(version);
        let prog = binary_path.to_string_lossy().into_owned();
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let mut args = build_claude_session_args(&config, resume_handle.as_ref(), mcp_mode);
        args.extend(custom_args);

        let mut cmd = build_claude_command(
            &prog,
            &args,
            &self.config,
            session_wrap,
            config.credentials_dir.as_deref(),
        );
        for (k, v) in custom_env {
            if k != CLAUDE_CODE_ENTRYPOINT_ENV {
                cmd.env(k, v);
            }
        }
        cmd.current_dir(&config.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        let mut child = cmd.spawn().map_err(|e| AgentProviderError::Other {
            code: "claude_spawn_failed",
            message: e.to_string(),
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AgentProviderError::Other {
                code: "claude_stdin_missing",
                message: "claude stdin pipe unavailable".to_owned(),
            })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentProviderError::Other {
                code: "claude_stdout_missing",
                message: "claude stdout pipe unavailable".to_owned(),
            })?;
        // Drain stderr continuously in a bounded background task so a noisy CLI never deadlocks
        // on a full OS pipe buffer.
        if let Some(mut stderr) = child.stderr.take() {
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 4096];
                let mut total = 0usize;
                const MAX_DRAIN_LOG_BYTES: usize = 64 * 1024;
                let mut _captured = Vec::new();
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if total < MAX_DRAIN_LOG_BYTES {
                        let keep = n.min(MAX_DRAIN_LOG_BYTES - total);
                        _captured.extend_from_slice(&buf[..keep]);
                        total += keep;
                    }
                }
            });
        }

        let session = ClaudeCodeSession::start(
            config,
            resume_handle,
            mcp_mode,
            version,
            self.config.session_exit_wait,
            child,
            stdin,
            stdout,
        )
        .await?;
        Ok(session)
    }
}

/// Waits for `child` to exit cleanly up to `wait`. If it does not exit in time, detaches
/// (drops the handle without calling `kill()` / `TerminateProcess`) so OAuth refresh tokens
/// written by the CLI are never corrupted by `SIGKILL`.
async fn wait_clean_exit_no_kill(mut child: Child, wait: Duration) -> bool {
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(Ok(_status)) => true,
        _ => {
            // Intentionally drop without killing!
            drop(child);
            false
        }
    }
}

fn default_claude_projects_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".claude").join("projects"))
}

fn build_claude_mcp_servers_value(endpoint: &McpSessionEndpoint) -> Value {
    json!({
        "lyrel": {
            "type": "http",
            "url": endpoint.url,
            "headers": {
                "Authorization": format!("Bearer {}", endpoint.token),
            }
        }
    })
}

fn build_claude_session_args(
    config: &AgentSessionConfig,
    resume_handle: Option<&AgentPersistenceHandle>,
    mcp_mode: ClaudeMcpInjectionMode,
) -> Vec<String> {
    let mut args = vec![
        "--print".to_owned(),
        "--input-format".to_owned(),
        "stream-json".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
    ];
    if let Some(ref model) = config.model {
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    if let Some(ref mode) = config.mode {
        args.push("--permission-mode".to_owned());
        args.push(mode.clone());
    }
    if let Some(handle) = resume_handle {
        args.push("--resume".to_owned());
        args.push(handle.session_id.clone());
    }
    if mcp_mode == ClaudeMcpInjectionMode::CliFlag
        && let Some(ref endpoint) = config.mcp_endpoint
    {
        let mcp_json = json!({ "mcpServers": build_claude_mcp_servers_value(endpoint) });
        args.push("--mcp-config".to_owned());
        args.push(mcp_json.to_string());
    }
    args
}

fn parse_discovery_catalog(response: &Value) -> ProviderCatalog {
    let payload = response
        .pointer("/response/response")
        .or_else(|| response.get("response"))
        .unwrap_or(response);

    let mut models = Vec::new();
    if let Some(arr) = payload.get("models").and_then(Value::as_array) {
        for item in arr {
            let Some(id) = item
                .get("value")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let label = item
                .get("displayName")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let is_default = item.get("isDefault").and_then(Value::as_bool);
            models.push(AgentModelDefinition {
                provider: CLAUDE_PROVIDER_ID.to_owned(),
                id: id.to_owned(),
                aliases: Vec::new(),
                label: label.to_owned(),
                description,
                is_default,
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata: BTreeMap::new(),
            });
        }
    }

    let mut modes = Vec::new();
    if let Some(arr) = payload.get("modes").and_then(Value::as_array) {
        for item in arr {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let label = item.get("label").and_then(Value::as_str).unwrap_or(id);
            modes.push(AgentModeDefinition {
                id: id.to_owned(),
                label: label.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                ..Default::default()
            });
        }
    } else {
        modes = default_claude_modes();
    }

    let mut slash_commands = Vec::new();
    if let Some(arr) = payload.get("commands").and_then(Value::as_array) {
        for item in arr {
            if let Some(name) = item.as_str() {
                slash_commands.push(AgentSlashCommand {
                    name: name.to_owned(),
                    description: String::new(),
                    argument_hint: None,
                    kind: "builtin".to_owned(),
                });
            } else if let Some(name) = item.get("name").and_then(Value::as_str) {
                slash_commands.push(AgentSlashCommand {
                    name: name.to_owned(),
                    description: item
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    argument_hint: item
                        .get("argumentHint")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    kind: item
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("builtin")
                        .to_owned(),
                });
            }
        }
    }

    ProviderCatalog {
        provider: CLAUDE_PROVIDER_ID.to_owned(),
        available: true,
        capabilities: claude_capabilities(),
        models,
        modes,
        slash_commands,
        controls: Vec::new(),
    }
}

fn default_claude_modes() -> Vec<AgentModeDefinition> {
    vec![
        AgentModeDefinition {
            id: "default".to_owned(),
            label: "Default".to_owned(),
            description: Some("Ask for approval before edits or shell commands.".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "acceptEdits".to_owned(),
            label: "Accept edits".to_owned(),
            description: Some("Auto-approve file edits; ask for commands.".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "plan".to_owned(),
            label: "Plan".to_owned(),
            description: Some("Plan changes without modifying files.".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "bypassPermissions".to_owned(),
            label: "Bypass permissions".to_owned(),
            description: Some("Run tools without interactive permission prompts.".to_owned()),
            ..Default::default()
        },
    ]
}

fn claude_capabilities() -> AgentCapabilityFlags {
    AgentCapabilityFlags {
        supports_streaming: true,
        supports_session_persistence: true,
        supports_session_listing: true,
        supports_dynamic_modes: true,
        supports_mcp_servers: true,
        supports_reasoning_stream: true,
        supports_tool_invocations: true,
        supports_rewind_conversation: false,
        supports_rewind_files: false,
        supports_rewind_both: false,
        supports_steer: true,
        per_task_stop_affordance: true,
        supports_launch_wrap: true,
    }
}

impl ProviderClient for ClaudeCodeProvider {
    fn provider_id(&self) -> &str {
        CLAUDE_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "Claude Code"
    }

    fn description(&self) -> &str {
        "Anthropic Claude Code CLI agent"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://docs.anthropic.com/en/docs/claude-code")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("auto")
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let projects_dir_cfg = self.config.projects_dir.clone();
        let env_map = self.config.env.clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let root = projects_dir_cfg
                .or_else(|| {
                    env_map
                        .get("CLAUDE_CONFIG_DIR")
                        .map(|d| PathBuf::from(d).join("projects"))
                })
                .or_else(default_claude_projects_dir);
            let Some(root) = root.filter(|p| p.is_dir()) else {
                return Ok(Vec::new());
            };
            let imported = match import_claude_projects_dir(&root) {
                Ok(list) => list,
                Err(_) => return Ok(Vec::new()),
            };
            let mut entries: Vec<(ImportableProviderSession, u128)> = Vec::new();
            for sess in imported {
                if sess.is_subagent {
                    continue;
                }
                let sess_cwd = extract_claude_session_cwd(&sess.source_path).unwrap_or_default();
                if let Some(ref target_cwd) = cwd_filter
                    && !sess_cwd.is_empty()
                    && sess_cwd.trim_end_matches('/') != target_cwd.trim_end_matches('/')
                {
                    continue;
                }
                let user_msgs: Vec<&str> = sess
                    .messages
                    .iter()
                    .filter(|m| m.role == "user" && !m.text.trim().is_empty())
                    .map(|m| m.text.trim())
                    .collect();
                let first_prompt = user_msgs
                    .first()
                    .map(|s| s.chars().take(160).collect::<String>());
                let last_prompt = user_msgs
                    .last()
                    .map(|s| s.chars().take(160).collect::<String>());
                let title = sess.ai_title.clone().or_else(|| first_prompt.clone());
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        sess.session_id,
                        title.as_deref().unwrap_or_default(),
                        first_prompt.as_deref().unwrap_or_default(),
                        sess_cwd
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                let (last_activity_at, sort_ms) = file_mtime_iso_and_ms(&sess.source_path);
                entries.push((
                    ImportableProviderSession {
                        provider_handle_id: sess.session_id,
                        cwd: sess_cwd,
                        title,
                        first_prompt_preview: first_prompt,
                        last_prompt_preview: last_prompt,
                        last_activity_at,
                    },
                    sort_ms,
                ));
            }
            entries.sort_by_key(|a| std::cmp::Reverse(a.1));
            let mut out: Vec<_> = entries.into_iter().map(|(s, _)| s).collect();
            if limit > 0 && out.len() > limit {
                out.truncate(limit);
            }
            Ok(out)
        })
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        claude_capabilities()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        self.resolve_binary()
            .as_deref()
            .and_then(stat_binary_fingerprint)
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(CliProviderInstallationHooks {
            provider: CLAUDE_PROVIDER_ID.to_owned(),
            binary: self.config.binary.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let available = self.resolve_binary().is_some();
        Box::pin(async move { available })
    }

    fn fetch_catalog(
        &self,
        _cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        Box::pin(async move {
            let (catalog, _) = self.discover_catalog(cancel).await?;
            Ok(catalog)
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let resolved = self.resolve_binary();
        Box::pin(async move {
            match resolved {
                Some(path) => {
                    let version = self.probe_version(None).await;
                    let mode = claude_mcp_injection_mode(version);
                    format!(
                        "claude binary={} version={:?} mcpMode={mode:?} perTaskStopAffordance=true",
                        path.display(),
                        version
                    )
                }
                None => format!("claude binary '{}' not found on PATH", self.config.binary),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.spawn_session(config, None).await })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.spawn_session(config, Some(handle)).await })
    }
}

struct TurnWaiter {
    tx: oneshot::Sender<AgentRunResult>,
}

struct ClaudeSessionState {
    status: AgentStatus,
    session_id: String,
    active_turn_id: Option<String>,
    /// Strictly true only between `system/init` and `result`.
    in_main_turn: bool,
    /// Active background tasks / subagents tracked via `command_lifecycle`.
    active_background_tasks: BTreeSet<String>,
    /// Queued unread **Steer** texts retracted before interrupting.
    unread_steers: VecDeque<String>,
    /// Live-applied options (`fast_mode`, `ultracode`, etc.).
    options: BTreeMap<String, Value>,
    pending_permissions: HashMap<String, String>,
    pending_controls: HashMap<String, oneshot::Sender<Result<Value, String>>>,
    turn_waiter: Option<TurnWaiter>,
    ai_title: Option<String>,
    last_command_lifecycle: Option<String>,
}

/// Live pure-Rust session driving `claude` CLI over `stream-json` stdio.
pub struct ClaudeCodeSession {
    agent_id: String,
    stdin: Arc<AsyncMutex<Option<ChildStdin>>>,
    child: Arc<AsyncMutex<Option<Child>>>,
    state: Arc<Mutex<ClaudeSessionState>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    launch_wrap: Option<LaunchWrap>,
    mcp_mode: ClaudeMcpInjectionMode,
    version: Option<ClaudeVersion>,
    exit_wait: Duration,
    closed: AtomicBool,
    next_turn_seq: AtomicU64,
    session_nonce: String,
    closed_notify: Arc<Notify>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl ClaudeCodeSession {
    #[allow(clippy::too_many_arguments)]
    async fn start(
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
        mcp_mode: ClaudeMcpInjectionMode,
        version: Option<ClaudeVersion>,
        exit_wait: Duration,
        child: Child,
        stdin: ChildStdin,
        stdout: tokio::process::ChildStdout,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let initial_sid = resume_handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_default();
        let (events_tx, _) = broadcast::channel(1_024);
        let state = Arc::new(Mutex::new(ClaudeSessionState {
            status: AgentStatus::Idle,
            session_id: initial_sid,
            active_turn_id: None,
            in_main_turn: false,
            active_background_tasks: BTreeSet::new(),
            unread_steers: VecDeque::new(),
            options: config.provider_options.clone(),
            pending_permissions: HashMap::new(),
            pending_controls: HashMap::new(),
            turn_waiter: None,
            ai_title: None,
            last_command_lifecycle: None,
        }));
        let stdin_arc = Arc::new(AsyncMutex::new(Some(stdin)));
        let child_arc = Arc::new(AsyncMutex::new(Some(child)));
        let closed_notify = Arc::new(Notify::new());

        let reader_state = Arc::clone(&state);
        let reader_tx = events_tx.clone();
        let reader_agent_id = config.agent_id.clone();
        let reader_closed = Arc::clone(&closed_notify);
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                handle_claude_stdout_message(&reader_agent_id, &reader_state, &reader_tx, val);
            }
            // EOF: settle any pending waiters cleanly.
            let (waiter, controls) = {
                let mut st = reader_state.lock().unwrap_or_else(|e| e.into_inner());
                st.in_main_turn = false;
                st.active_turn_id = None;
                st.status = AgentStatus::Closed;
                let w = st.turn_waiter.take();
                let c: Vec<_> = st.pending_controls.drain().map(|(_, tx)| tx).collect();
                (w, c)
            };
            for tx in controls {
                let _ = tx.send(Err("claude process exited".to_owned()));
            }
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id: String::new(),
                    status: AgentStatus::Closed,
                    interrupted: false,
                    retracted_steer_texts: Vec::new(),
                    error: Some("claude process exited".to_owned()),
                });
            }
            let _ = reader_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
            reader_closed.notify_waiters();
        });

        let session = Arc::new(Self {
            agent_id: config.agent_id.clone(),
            stdin: stdin_arc,
            child: child_arc,
            state,
            events_tx,
            launch_wrap: config.launch_wrap.clone(),
            mcp_mode,
            version,
            exit_wait,
            closed: AtomicBool::new(false),
            next_turn_seq: AtomicU64::new(1),
            session_nonce: Uuid::new_v4().simple().to_string()[..8].to_owned(),
            closed_notify,
            _reader_task: reader_task,
        });

        // Send stdin control initialize (with MCP servers when supported by CLI version).
        let mut init_req = json!({ "subtype": "initialize" });
        if mcp_mode == ClaudeMcpInjectionMode::ControlInitialize
            && let Some(ref endpoint) = config.mcp_endpoint
        {
            init_req["mcpServers"] = build_claude_mcp_servers_value(endpoint);
        }
        let _ = session
            .send_control_request(init_req, Duration::from_secs(10))
            .await;

        Ok(session)
    }

    /// Returns the detected CLI version, if any.
    pub fn cli_version(&self) -> Option<ClaudeVersion> {
        self.version
    }

    /// Returns the chosen MCP injection transport.
    pub fn mcp_injection_mode(&self) -> ClaudeMcpInjectionMode {
        self.mcp_mode
    }

    /// Returns the latest auto-generated `ai-title`, if emitted.
    pub fn ai_title(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ai_title
            .clone()
    }

    /// Returns currently tracked live options (`fast_mode`, `ultracode`, etc.).
    pub fn live_options(&self) -> BTreeMap<String, Value> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .clone()
    }

    /// Returns true strictly while inside a main turn (`system/init` ↔ `result`).
    pub fn is_in_main_turn(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_main_turn
    }

    /// Returns active background task count observed via `command_lifecycle`.
    pub fn active_background_task_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_background_tasks
            .len()
    }

    async fn write_json_line(&self, value: &Value) -> Result<(), AgentProviderError> {
        let mut guard = self.stdin.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(AgentProviderError::Other {
                code: "claude_stdin_closed",
                message: "claude session stdin is closed".to_owned(),
            });
        };
        let encoded = format!("{value}\n");
        writer
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| AgentProviderError::Other {
                code: "claude_write_failed",
                message: e.to_string(),
            })?;
        writer.flush().await.map_err(|e| AgentProviderError::Other {
            code: "claude_flush_failed",
            message: e.to_string(),
        })
    }

    async fn send_control_request(
        &self,
        request: Value,
        timeout: Duration,
    ) -> Result<Value, AgentProviderError> {
        let request_id = format!("ctrl-{}", Uuid::new_v4().simple());
        let (tx, rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_controls
            .insert(request_id.clone(), tx);
        let frame = json!({
            "type": "control_request",
            "request_id": request_id,
            "request": request,
        });
        if let Err(err) = self.write_json_line(&frame).await {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_controls
                .remove(&request_id);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(msg))) => Err(AgentProviderError::Other {
                code: "claude_control_error",
                message: msg,
            }),
            Ok(Err(_)) => Err(AgentProviderError::Other {
                code: "claude_control_closed",
                message: "claude control response channel dropped".to_owned(),
            }),
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_controls
                    .remove(&request_id);
                Err(AgentProviderError::Other {
                    code: "claude_control_timeout",
                    message: format!(
                        "claude control request timed out after {}ms",
                        timeout.as_millis()
                    ),
                })
            }
        }
    }
}

fn handle_claude_stdout_message(
    agent_id: &str,
    state: &Arc<Mutex<ClaudeSessionState>>,
    tx: &broadcast::Sender<AgentStreamEvent>,
    val: Value,
) {
    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or_default();
    match msg_type {
        "system" => {
            let subtype = val
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype == "init" {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(sid) = val.get("session_id").and_then(Value::as_str) {
                    st.session_id = sid.to_owned();
                }
                st.in_main_turn = true;
                st.status = AgentStatus::Running;
                let turn_id = val
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_turn_id.clone())
                    .unwrap_or_else(|| format!("turn-{}", Uuid::new_v4().simple()));
                st.active_turn_id = Some(turn_id.clone());
                drop(st);
                let _ = tx.send(AgentStreamEvent::StatusChanged {
                    status: AgentStatus::Running,
                });
                let _ = tx.send(AgentStreamEvent::TurnStarted { turn_id });
            } else if subtype == "command_lifecycle"
                || val.get("command_lifecycle").is_some()
                || matches!(
                    subtype,
                    "task_started" | "task_progress" | "task_notification" | "task_completed"
                )
            {
                let task_id = val
                    .get("task_id")
                    .or_else(|| val.get("command_id"))
                    .or_else(|| val.pointer("/command_lifecycle/taskId"))
                    .or_else(|| val.pointer("/command_lifecycle/commandId"))
                    .and_then(Value::as_str)
                    .unwrap_or("background")
                    .to_owned();
                let lifecycle_state = val
                    .get("state")
                    .or_else(|| val.get("status"))
                    .or_else(|| val.pointer("/command_lifecycle/state"))
                    .and_then(Value::as_str)
                    .unwrap_or(subtype)
                    .to_owned();
                let is_terminal = matches!(
                    lifecycle_state.as_str(),
                    "completed" | "failed" | "stopped" | "cancelled" | "task_completed"
                );
                let is_wakeup = subtype == "command_lifecycle"
                    || val.get("wakeup").and_then(Value::as_bool) == Some(true)
                    || lifecycle_state == "wakeup"
                    || val.pointer("/command_lifecycle/wakeup").is_some();
                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.last_command_lifecycle = Some(lifecycle_state.clone());
                    if is_terminal {
                        st.active_background_tasks.remove(&task_id);
                    } else if matches!(
                        lifecycle_state.as_str(),
                        "started" | "running" | "task_started" | "task_progress"
                    ) {
                        st.active_background_tasks.insert(task_id.clone());
                    }
                }
                if let Some(summary) = val
                    .get("summary")
                    .or_else(|| val.get("message"))
                    .or_else(|| val.pointer("/command_lifecycle/message"))
                    .and_then(Value::as_str)
                {
                    let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                        subagent_id: task_id.clone(),
                        title: val
                            .get("description")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        item: json!({
                            "type": if is_wakeup { "background_wakeup" } else { "task_lifecycle" },
                            "taskId": task_id,
                            "state": lifecycle_state,
                            "commandLifecycle": val.get("command_lifecycle").cloned().unwrap_or_else(|| json!({ "state": lifecycle_state, "taskId": task_id })),
                            "text": summary,
                        }),
                        turn_id: None,
                        retired: is_terminal,
                    });
                }
            }
        }
        "ai-title" | "ai_title" => {
            if let Some(title) = val
                .get("aiTitle")
                .or_else(|| val.get("title"))
                .and_then(Value::as_str)
            {
                state.lock().unwrap_or_else(|e| e.into_inner()).ai_title = Some(title.to_owned());
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "ai_title", "title": title }),
                    turn_id: None,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "control_response" => {
            let req_id = val
                .pointer("/response/request_id")
                .or_else(|| val.get("request_id"))
                .and_then(Value::as_str);
            let Some(req_id) = req_id else {
                return;
            };
            let waiter = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_controls
                .remove(req_id);
            if let Some(waiter) = waiter {
                let is_err =
                    val.pointer("/response/subtype").and_then(Value::as_str) == Some("error");
                if is_err {
                    let msg = val
                        .pointer("/response/error")
                        .and_then(Value::as_str)
                        .unwrap_or("control request failed")
                        .to_owned();
                    let _ = waiter.send(Err(msg));
                } else {
                    let _ = waiter.send(Ok(val));
                }
            }
        }
        "control_request" => {
            let req_id = val
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let request = val.get("request").unwrap_or(&Value::Null);
            let subtype = request
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype == "can_use_tool" {
                let tool_name = request
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let input = request.get("input").cloned().unwrap_or(Value::Null);
                let is_question = tool_name == "AskUserQuestion";
                let questions = if is_question {
                    parse_claude_questions(&input)
                } else {
                    Vec::new()
                };
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions.insert(perm_id.clone(), req_id);
                    st.active_turn_id.clone()
                };
                let options = if is_question {
                    Vec::new()
                } else {
                    vec![
                        PermissionOption {
                            option_id: "allow".to_owned(),
                            label: "Allow".to_owned(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "allow_always".to_owned(),
                            label: "Always allow".to_owned(),
                            kind: PermissionOptionKind::AllowAlways,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "deny".to_owned(),
                            label: "Deny".to_owned(),
                            kind: PermissionOptionKind::RejectOnce,
                            description: None,
                        },
                    ]
                };
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name,
                        title: request
                            .get("description")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: None,
                        input,
                        options,
                        is_question,
                        questions,
                    },
                });
            }
        }
        "assistant" => {
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            let command_lifecycle = val.get("command_lifecycle").cloned();
            let is_wakeup = command_lifecycle.is_some()
                && val
                    .get("parent_tool_use_id")
                    .and_then(Value::as_str)
                    .is_some();
            if let Some(usage) = val.pointer("/message/usage") {
                let (inp, out) = extract_usage_tokens(usage);
                if inp > 0 || out > 0 {
                    let _ = tx.send(AgentStreamEvent::UsageUpdated {
                        input_tokens: inp,
                        output_tokens: out,
                    });
                }
            }
            if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) {
                for block in blocks {
                    let item = claude_block_to_timeline_item(block, command_lifecycle.as_ref());
                    if let Some(item) = item {
                        if is_wakeup
                            && let Some(sub_id) =
                                val.get("parent_tool_use_id").and_then(Value::as_str)
                        {
                            let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                                subagent_id: sub_id.to_owned(),
                                title: None,
                                item,
                                turn_id: turn_id.clone(),
                                retired: false,
                            });
                        } else {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item,
                                turn_id: turn_id.clone(),
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                }
            }
        }
        "user" => {
            // Route background wakeup user messages annotated with `command_lifecycle`.
            if let Some(lifecycle) = val.get("command_lifecycle") {
                let sub_id = lifecycle
                    .get("taskId")
                    .or_else(|| lifecycle.get("commandId"))
                    .or_else(|| val.get("parent_tool_use_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("background")
                    .to_owned();
                let text = val
                    .pointer("/message/content")
                    .and_then(|c| {
                        c.as_str().map(ToOwned::to_owned).or_else(|| {
                            c.as_array().and_then(|arr| {
                                arr.iter()
                                    .find_map(|b| b.get("text").and_then(Value::as_str))
                                    .map(ToOwned::to_owned)
                            })
                        })
                    })
                    .unwrap_or_default();
                let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                    subagent_id: sub_id.clone(),
                    title: None,
                    item: json!({
                        "type": "background_wakeup",
                        "commandLifecycle": lifecycle,
                        "text": text,
                    }),
                    turn_id: None,
                    retired: false,
                });
                return;
            }
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let _ = tx.send(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "tool_result",
                                "toolCallId": block.get("tool_use_id"),
                                "content": block.get("content"),
                                "isError": block.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                            }),
                            turn_id: turn_id.clone(),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
            }
        }
        "stream_event" => {
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if let Some(delta) = val.pointer("/event/delta") {
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item: json!({ "type": "assistant_delta", "text": text }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item: json!({ "type": "reasoning_delta", "text": text }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "result" => {
            if let Some(usage) = val.get("usage") {
                let (inp, out) = extract_usage_tokens(usage);
                if inp > 0 || out > 0 {
                    let _ = tx.send(AgentStreamEvent::UsageUpdated {
                        input_tokens: inp,
                        output_tokens: out,
                    });
                }
            }
            let is_error = val
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let subtype = val
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or("success");
            let interrupted = subtype == "interrupted";
            let err_msg = if is_error {
                val.get("result")
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            } else {
                None
            };
            let (turn_id, waiter, retracted) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(sid) = val.get("session_id").and_then(Value::as_str) {
                    st.session_id = sid.to_owned();
                }
                st.in_main_turn = false;
                let tid = st.active_turn_id.take().unwrap_or_default();
                let retracted: Vec<String> = st.unread_steers.drain(..).collect();
                st.status = if is_error && !interrupted {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                (tid, st.turn_waiter.take(), retracted)
            };
            let final_status = if is_error && !interrupted {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            let _ = tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: retracted.clone(),
                error: err_msg.clone(),
            });
            let _ = tx.send(AgentStreamEvent::StatusChanged {
                status: final_status,
            });
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id,
                    status: final_status,
                    interrupted,
                    retracted_steer_texts: retracted,
                    error: err_msg,
                });
            }
        }
        _ => {}
    }
}

fn claude_block_to_timeline_item(block: &Value, lifecycle: Option<&Value>) -> Option<Value> {
    let kind = block.get("type").and_then(Value::as_str)?;
    let mut item = match kind {
        "text" => json!({
            "type": "assistant_message",
            "text": block.get("text").and_then(Value::as_str).unwrap_or_default(),
        }),
        "thinking" => json!({
            "type": "reasoning",
            "text": block.get("thinking").and_then(Value::as_str).unwrap_or_default(),
        }),
        "tool_use" => json!({
            "type": "tool_call",
            "toolCallId": block.get("id"),
            "name": block.get("name"),
            "input": block.get("input"),
            "status": "running",
        }),
        _ => return None,
    };
    if let Some(lc) = lifecycle
        && let Some(obj) = item.as_object_mut()
    {
        obj.insert("commandLifecycle".to_owned(), lc.clone());
    }
    Some(item)
}

fn parse_claude_questions(input: &Value) -> Vec<QuestionPromptStep> {
    let Some(arr) = input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .enumerate()
        .map(|(idx, q)| {
            let options = q
                .get("options")
                .and_then(Value::as_array)
                .map(|opts| {
                    opts.iter()
                        .filter_map(|o| {
                            Some(QuestionOption {
                                label: o.get("label")?.as_str()?.to_owned(),
                                description: o
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            QuestionPromptStep {
                id: q
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("q_{idx}")),
                question: q
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                required: q.get("required").and_then(Value::as_bool).unwrap_or(true),
                multi_select: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                options,
            }
        })
        .collect()
}

fn extract_usage_tokens(usage: &Value) -> (u64, u64) {
    let input = usage
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        + usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
        + usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (input, output)
}

impl AgentSession for ClaudeCodeSession {
    fn session_id(&self) -> &str {
        &self.agent_id
    }

    fn status(&self) -> AgentStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn_id
            .clone()
    }

    fn try_handle_out_of_band(
        &self,
        _text: &str,
    ) -> BoxFuture<'_, Option<crate::agent_types::OutOfBandCommandResult>> {
        Box::pin(async move { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let turn_seq = self.next_turn_seq.fetch_add(1, Ordering::Relaxed);
            let pending_turn_id = format!("turn-{}-{turn_seq}", self.session_nonce);
            let (tx, rx) = oneshot::channel();
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_turn_id = Some(pending_turn_id.clone());
                st.status = AgentStatus::Running;
                st.turn_waiter = Some(TurnWaiter { tx });
            }
            let frame = json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": prompt.text,
                },
                "session_id": self.state.lock().unwrap_or_else(|e| e.into_inner()).session_id,
            });
            if let Err(err) = self.write_json_line(&frame).await {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.turn_waiter = None;
                st.status = AgentStatus::Error;
                return Err(err);
            }
            rx.await.map_err(|_| AgentProviderError::Other {
                code: "claude_turn_channel_closed",
                message: "claude turn completion channel closed".to_owned(),
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let (in_main_turn, turn_id, sid) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.in_main_turn {
                    return SteerResult::Unavailable {
                        reason: "Claude Code is not currently inside a main turn".to_owned(),
                    };
                }
                st.unread_steers.push_back(prompt.text.clone());
                (
                    st.in_main_turn,
                    st.active_turn_id.clone().unwrap_or_default(),
                    st.session_id.clone(),
                )
            };
            if !in_main_turn {
                return SteerResult::Unavailable {
                    reason: "No active main turn".to_owned(),
                };
            }
            let frame = json!({
                "type": "user",
                "message": { "role": "user", "content": prompt.text },
                "session_id": sid,
                "steer": true,
            });
            match self.write_json_line(&frame).await {
                Ok(()) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .unread_steers
                        .pop_back();
                    SteerResult::Failed {
                        reason: err.to_string(),
                    }
                }
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            // 1. Retract queued unread Steer texts BEFORE sending interrupt.
            let (retracted, should_send_interrupt) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let retracted: Vec<String> = st.unread_steers.drain(..).collect();
                // 2. Allow interrupt ONLY during main turn (`system/init` ↔ `result`).
                (retracted, st.in_main_turn)
            };
            if should_send_interrupt {
                let _ = self
                    .send_control_request(json!({ "subtype": "interrupt" }), Duration::from_secs(5))
                    .await;
            }
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
            }
            retracted
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let control_req_id = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let allow = !response.cancelled
                && (response
                    .option_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("allow"))
                    || !response.answers.is_empty());
            let mut inner = if allow {
                json!({ "behavior": "allow" })
            } else {
                json!({
                    "behavior": "deny",
                    "message": response.message.clone().unwrap_or_else(|| "Denied by user".to_owned()),
                })
            };
            if !response.answers.is_empty() {
                let mut map = serde_json::Map::new();
                for ans in &response.answers {
                    if !ans.skipped {
                        if let Some(ref v) = ans.value {
                            map.insert(ans.id.clone(), Value::String(v.clone()));
                        } else if !ans.values.is_empty() {
                            map.insert(ans.id.clone(), json!(ans.values));
                        }
                    }
                }
                inner["updatedInput"] = json!({ "answers": map });
            }
            let frame = json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": control_req_id,
                    "response": inner,
                }
            });
            self.write_json_line(&frame).await?;
            let _ = self.events_tx.send(AgentStreamEvent::PermissionResolved {
                permission_id: response.permission_id,
                option_id: response.option_id,
                cancelled: response.cancelled,
                auto_denied_for_steer: false,
                message: response.message,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let mut live_patch = serde_json::Map::new();
            for (k, v) in &options {
                if matches!(k.as_str(), "fast_mode" | "ultracode") {
                    live_patch.insert(k.clone(), v.clone());
                } else {
                    return Err(AgentProviderError::Other {
                        code: "option_not_live_applicable",
                        message: format!(
                            "Claude Code option '{k}' does not support live apply (only fast_mode and ultracode)"
                        ),
                    });
                }
            }
            if !live_patch.is_empty() {
                self.send_control_request(
                    json!({
                        "subtype": "apply_options",
                        "options": Value::Object(live_patch.clone()),
                    }),
                    Duration::from_secs(5),
                )
                .await?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for (k, v) in live_patch {
                    st.options.insert(k, v);
                }
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_model", "model": model }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_permission_mode", "mode": mode }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_thinking", "thinking": thinking }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            Ok(RewindResult::NotApplied {
                reason: "Claude Code stream-json adapter does not support native rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let sid = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone();
        if sid.is_empty() {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: CLAUDE_PROVIDER_ID.to_owned(),
            session_id: sid,
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        !st.in_main_turn
            && st.status != AgentStatus::Running
            && st.active_background_tasks.is_empty()
            && st.pending_permissions.is_empty()
            && st.unread_steers.is_empty()
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            // Close stdin first for graceful exit without SIGKILL.
            let _ = self.stdin.lock().await.take();
            if let Some(child) = self.child.lock().await.take() {
                let _ = wait_clean_exit_no_kill(child, self.exit_wait).await;
            }
            self.closed_notify.notify_waiters();
        })
    }
}

// ── ~/.claude/projects/ JSONL 1 MiB Chunked Importer ────────────────────────

/// One normalized message imported from a Claude Code JSONL transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedClaudeMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub is_sidechain: bool,
}

/// Imported Claude Code session record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedClaudeSession {
    pub session_id: String,
    pub source_path: PathBuf,
    pub is_subagent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_title: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub messages: Vec<ImportedClaudeMessage>,
    /// Number of `1 MiB` (or final partial) chunks read from disk.
    pub chunks_read: usize,
}

/// Imports a single `~/.claude/projects/<project>/<session>.jsonl` file in strict `1 MiB` chunks.
///
/// For subagent files (`subagents/` path, `isSidechain: true`, or `is_subagent == true`), token
/// counts are taken strictly from the **LAST assistant message's `usage`**, NOT the cumulative sum.
pub fn import_claude_project_jsonl(path: &Path) -> io::Result<ImportedClaudeSession> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CLAUDE_IMPORT_CHUNK_BYTES];
    let mut carry: Vec<u8> = Vec::new();
    let mut chunks_read = 0usize;

    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut is_subagent = path.components().any(|c| c.as_os_str() == "subagents");
    let mut ai_title: Option<String> = None;
    let mut messages = Vec::new();
    let mut sum_input = 0u64;
    let mut sum_output = 0u64;
    let mut last_assistant_input = 0u64;
    let mut last_assistant_output = 0u64;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        chunks_read += 1;
        carry.extend_from_slice(&buf[..n]);

        while let Some(pos) = carry.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = carry.drain(..=pos).collect();
            let trimmed = String::from_utf8_lossy(&line_bytes);
            process_import_line(
                trimmed.trim(),
                &mut session_id,
                &mut is_subagent,
                &mut ai_title,
                &mut messages,
                &mut sum_input,
                &mut sum_output,
                &mut last_assistant_input,
                &mut last_assistant_output,
            );
        }
    }

    if !carry.is_empty() {
        let trimmed = String::from_utf8_lossy(&carry);
        process_import_line(
            trimmed.trim(),
            &mut session_id,
            &mut is_subagent,
            &mut ai_title,
            &mut messages,
            &mut sum_input,
            &mut sum_output,
            &mut last_assistant_input,
            &mut last_assistant_output,
        );
    }

    let (input_tokens, output_tokens) = if is_subagent {
        // Subagent invariant: token count = LAST assistant usage, NOT cumulative sum.
        (last_assistant_input, last_assistant_output)
    } else {
        (sum_input, sum_output)
    };

    Ok(ImportedClaudeSession {
        session_id,
        source_path: path.to_path_buf(),
        is_subagent,
        ai_title,
        input_tokens,
        output_tokens,
        messages,
        chunks_read,
    })
}

#[allow(clippy::too_many_arguments)]
fn process_import_line(
    line: &str,
    session_id: &mut String,
    is_subagent: &mut bool,
    ai_title: &mut Option<String>,
    messages: &mut Vec<ImportedClaudeMessage>,
    sum_input: &mut u64,
    sum_output: &mut u64,
    last_assistant_input: &mut u64,
    last_assistant_output: &mut u64,
) {
    if line.is_empty() {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
        *session_id = sid.to_owned();
    }
    let sidechain = val
        .get("isSidechain")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if sidechain || val.get("agentId").is_some() {
        *is_subagent = true;
    }
    match val.get("type").and_then(Value::as_str) {
        Some("ai-title") | Some("ai_title") | Some("custom-title") | Some("custom_title") => {
            if let Some(title) = val
                .get("aiTitle")
                .or_else(|| val.get("customTitle"))
                .or_else(|| val.get("title"))
                .and_then(Value::as_str)
            {
                *ai_title = Some(title.to_owned());
            }
        }
        Some("user") => {
            let text = extract_message_text(val.pointer("/message/content"));
            let timestamp = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            messages.push(ImportedClaudeMessage {
                role: "user".to_owned(),
                text,
                timestamp,
                input_tokens: None,
                output_tokens: None,
                is_sidechain: sidechain,
            });
        }
        Some("assistant") => {
            let text = extract_message_text(val.pointer("/message/content"));
            let timestamp = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let (inp, out) = val
                .pointer("/message/usage")
                .map(extract_usage_tokens)
                .unwrap_or((0, 0));
            if val.pointer("/message/usage").is_some() {
                *sum_input += inp;
                *sum_output += out;
                *last_assistant_input = inp;
                *last_assistant_output = out;
            }
            messages.push(ImportedClaudeMessage {
                role: "assistant".to_owned(),
                text,
                timestamp,
                input_tokens: val.pointer("/message/usage").map(|_| inp),
                output_tokens: val.pointer("/message/usage").map(|_| out),
                is_sidechain: sidechain,
            });
        }
        _ => {}
    }
}

fn extract_message_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        for block in arr {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                parts.push(t);
            }
        }
        return parts.join("\n");
    }
    String::new()
}

/// Recursively imports every `*.jsonl` file under `projects_dir`.
pub fn import_claude_projects_dir(projects_dir: &Path) -> io::Result<Vec<ImportedClaudeSession>> {
    let mut files = Vec::new();
    collect_jsonl_files(projects_dir, &mut files)?;
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        out.push(import_claude_project_jsonl(&file)?);
    }
    Ok(out)
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    Ok(())
}

fn extract_claude_session_cwd(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut reader = io::BufReader::new(file);
    let mut line = String::new();
    for _ in 0..16 {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line.trim())
            && let Some(cwd) = val.get("cwd").and_then(Value::as_str)
            && !cwd.trim().is_empty()
        {
            return Some(cwd.to_owned());
        }
    }
    None
}

fn file_mtime_iso_and_ms(path: &Path) -> (String, u128) {
    if let Ok(meta) = fs::metadata(path)
        && let Ok(modified) = meta.modified()
    {
        let ms = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let dt: chrono::DateTime<Utc> = modified.into();
        return (dt.to_rfc3339_opts(SecondsFormat::Millis, true), ms);
    }
    (String::new(), 0)
}

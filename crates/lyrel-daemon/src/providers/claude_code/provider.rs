//! `ClaudeCodeProvider` version detection, discovery, spawn config, and `ProviderClient` impl.

use std::collections::BTreeMap;
use std::fs::{self};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::history_import::*;
use super::session::*;
use crate::agents::ImportedSessionHistory;
use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentProviderError, AgentSession, AgentSessionConfig, AgentSlashCommand, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, McpSessionEndpoint,
    ProviderCatalog, ProviderClient, ProviderInstallationHooks, resolve_binary_on_path,
    stat_binary_fingerprint,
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
pub(super) struct DiscoveryTempDir {
    pub(super) path: PathBuf,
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
pub(super) fn build_claude_env(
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
pub(super) fn build_claude_command(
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
    pub(super) config: ClaudeCodeConfig,
    pub(super) cached_version: Mutex<Option<(Option<BinaryFingerprint>, Option<ClaudeVersion>)>>,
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
pub(super) async fn wait_clean_exit_no_kill(mut child: Child, wait: Duration) -> bool {
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(Ok(_status)) => true,
        _ => {
            // Intentionally drop without killing!
            drop(child);
            false
        }
    }
}

pub(super) fn default_claude_projects_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".claude").join("projects"))
}

pub(super) fn build_claude_mcp_servers_value(endpoint: &McpSessionEndpoint) -> Value {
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

pub(super) fn build_claude_session_args(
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

pub(super) fn parse_discovery_catalog(response: &Value) -> ProviderCatalog {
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

pub(super) fn default_claude_modes() -> Vec<AgentModeDefinition> {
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

pub(super) fn claude_capabilities() -> AgentCapabilityFlags {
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

    fn import_session_history(
        &self,
        requested_handle: &str,
        canonical: Option<&AgentPersistenceHandle>,
        _credentials_dir: Option<&Path>,
    ) -> ImportedSessionHistory {
        import_claude_session_history(requested_handle, canonical)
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

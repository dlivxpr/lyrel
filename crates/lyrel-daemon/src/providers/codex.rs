//! Zero Node.js pure-Rust **Codex** provider adapter (`codex app-server` line-delimited JSON-RPC).
//!
//! Key contracts (Slice 2 Ticket 02 / ADR-0003):
//! - Spawns `codex app-server` with `shell: false` (Windows-safe) and optional [`LaunchWrap`].
//! - Registers the spawned long-lived child process immediately in [`ManagedProcessLedger`] and
//!   removes its entry on exit.
//! - Enforces a `128 MiB` single-line stdout buffer cap (configurable for tests). When an
//!   oversize line carries a matching JSON-RPC response `id`, fails **only** that single request
//!   without killing the reader loop or session.
//! - Graceful shutdown `2s`, force kill `1s`.
//! - Live `apply_options` allows **ONLY** `service_tier` and `plan_mode` (legacy `fast_mode` is
//!   normalized by `AgentManager`, including `extends: "codex"` instances).
//! - `turn/steer` carries exact `expectedTurnId`.
//! - Rewind uses `thread/fork` (adapts to Codex `0.156.0` removing `thread/rollback`).
//! - `describe_persistence()` returns `None` before the first turn starts/completes.
//! - Interrupt actively closes any dangling `contextCompaction` item.
//! - Custom OpenAI-compatible endpoints use the isolated prefix `lyrel:<provider-id>`.
//! - Supports Codex rollout JSONL history import.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader as StdBufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentStatus, AgentStreamEvent, AgentThinkingOption, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, OutOfBandCommandResult,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, QuestionOption, QuestionPromptStep, RewindResult,
    RewindScope, SteerOptions, SteerResult, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::omp::merge_session_custom_env_and_args;

/// Canonical provider identifier for Codex.
pub const CODEX_PROVIDER_ID: &str = "codex";
/// Hard single-line buffer limit for `codex app-server` JSON-RPC stdout (`128 MiB`).
pub const CODEX_MAX_LINE_BYTES: usize = 128 * 1024 * 1024;
/// Default graceful exit window when stopping `codex app-server` (`2s`).
pub const CODEX_GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
/// Default force kill wait after graceful shutdown expires (`1s`).
pub const CODEX_FORCE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
/// Default prefix isolating custom OpenAI-compatible Codex endpoints per provider ID.
pub const CODEX_MODEL_PROVIDER_PREFIX: &str = "lyrel:";
/// Bytes retained from the head of an oversized line solely to extract a JSON-RPC `"id"`.
const OVERSIZE_HEAD_CAPTURE_BYTES: usize = 4096;
/// Chunk size used by the bounded line reader.
const STDOUT_READ_CHUNK_BYTES: usize = 16 * 1024;

/// Builds the isolated Codex `model_provider` identifier (`lyrel:<provider-id>`).
pub fn codex_model_provider_id(provider_id: &str) -> String {
    let trimmed = provider_id.trim();
    if trimmed.starts_with(CODEX_MODEL_PROVIDER_PREFIX) {
        trimmed.to_owned()
    } else {
        format!("{CODEX_MODEL_PROVIDER_PREFIX}{trimmed}")
    }
}

/// Optional custom OpenAI-compatible endpoint configuration for Codex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexEndpointConfig {
    /// Custom OpenAI-compatible base URL (e.g. `https://example.invalid/v1`).
    pub base_url: String,
    /// Optional environment variable holding the endpoint API key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    /// Optional wire API identifier (defaults to `"responses"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_api: Option<String>,
}

/// Configuration for [`CodexProvider`].
#[derive(Debug, Clone)]
pub struct CodexConfig {
    /// Executable path or command name (defaults to `"codex"`).
    pub binary: String,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
    /// Extra environment variables passed to `codex app-server`.
    pub env: BTreeMap<String, String>,
    /// Single-line stdout buffer limit (default `128 MiB`; injectable for fast tests).
    pub max_line_bytes: usize,
    /// Graceful shutdown wait window (default `2s`).
    pub graceful_shutdown_timeout: Duration,
    /// Force kill wait window (default `1s`).
    pub force_shutdown_timeout: Duration,
    /// Optional RPC handshake/request timeout (default `15s`).
    pub request_timeout: Duration,
    /// Optional custom OpenAI-compatible endpoint override.
    pub custom_endpoint: Option<CodexEndpointConfig>,
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            binary: "codex".to_owned(),
            launch_wrap: None,
            env: BTreeMap::new(),
            max_line_bytes: CODEX_MAX_LINE_BYTES,
            graceful_shutdown_timeout: CODEX_GRACEFUL_SHUTDOWN_TIMEOUT,
            force_shutdown_timeout: CODEX_FORCE_SHUTDOWN_TIMEOUT,
            request_timeout: Duration::from_secs(15),
            custom_endpoint: None,
        }
    }
}

/// Pure-Rust **Codex** provider adapter implementing [`ProviderClient`].
pub struct CodexProvider {
    config: CodexConfig,
    ledger: Arc<ManagedProcessLedger>,
}

impl CodexProvider {
    pub fn new(config: CodexConfig, ledger: Arc<ManagedProcessLedger>) -> Self {
        Self { config, ledger }
    }

    pub fn config(&self) -> &CodexConfig {
        &self.config
    }

    pub fn ledger(&self) -> &Arc<ManagedProcessLedger> {
        &self.ledger
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        resolve_binary_on_path(&self.config.binary)
    }

    fn build_app_server_args(&self, config: &AgentSessionConfig) -> Vec<String> {
        let mut args = vec!["app-server".to_owned()];
        if let Some(ep) = extract_custom_endpoint(&self.config, config) {
            let provider_key = codex_model_provider_id(&config.provider);
            let wire_api = ep.wire_api.as_deref().unwrap_or("responses");
            args.push("-c".to_owned());
            args.push(format!("model_provider={}", toml_quote(&provider_key)));
            args.push("-c".to_owned());
            args.push(format!(
                "model_providers.{}.base_url={}",
                toml_quote(&provider_key),
                toml_quote(&ep.base_url)
            ));
            args.push("-c".to_owned());
            args.push(format!(
                "model_providers.{}.wire_api={}",
                toml_quote(&provider_key),
                toml_quote(wire_api)
            ));
            if let Some(env_key) = ep.env_key.as_deref().filter(|s| !s.trim().is_empty()) {
                args.push("-c".to_owned());
                args.push(format!(
                    "model_providers.{}.env_key={}",
                    toml_quote(&provider_key),
                    toml_quote(env_key)
                ));
            }
        }
        args
    }

    fn spawn_app_server(
        &self,
        program: &str,
        args: &[String],
        cwd: Option<&str>,
        session_wrap: Option<&LaunchWrap>,
        credentials_dir: Option<&str>,
        custom_env: &BTreeMap<String, String>,
    ) -> Result<(Child, ChildStdin, ChildStdout, Option<String>), AgentProviderError> {
        let mut env = self.config.env.clone();
        env.extend(custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Some(dir) = credentials_dir.map(str::trim).filter(|s| !s.is_empty()) {
            env.insert("CODEX_HOME".to_owned(), dir.to_owned());
        }
        let active_wrap = session_wrap.or(self.config.launch_wrap.as_ref());
        let (final_prog, final_args, final_env) = match active_wrap {
            Some(wrap) => wrap.wrap(program, args, &env),
            None => (program.to_owned(), args.to_vec(), env),
        };
        let mut cmd = Command::new(&final_prog);
        cmd.args(&final_args);
        for (k, v) in final_env {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| AgentProviderError::Other {
            code: "codex_spawn_failed",
            message: e.to_string(),
        })?;
        let pid = child.id();
        let ledger_id = if let Some(pid) = pid {
            self.ledger
                .register_helper(
                    CODEX_PROVIDER_ID,
                    "app_server",
                    pid,
                    &final_prog,
                    &final_args,
                )
                .ok()
                .map(|r| r.id)
        } else {
            None
        };
        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                let _ = child.start_kill();
                if let Some(ref id) = ledger_id {
                    let _ = self.ledger.remove(id);
                }
                return Err(AgentProviderError::Other {
                    code: "codex_stdin_missing",
                    message: "codex app-server stdin pipe unavailable".to_owned(),
                });
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = child.start_kill();
                if let Some(ref id) = ledger_id {
                    let _ = self.ledger.remove(id);
                }
                return Err(AgentProviderError::Other {
                    code: "codex_stdout_missing",
                    message: "codex app-server stdout pipe unavailable".to_owned(),
                });
            }
        };
        Ok((child, stdin, stdout, ledger_id))
    }

    /// Creates or resumes a typed [`CodexSession`] (used directly by `ProviderClient` and
    /// integration tests inspecting JSON-RPC request isolation).
    pub async fn create_codex_session(
        &self,
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<CodexSession>, AgentProviderError> {
        let Some(binary_path) = self.resolve_binary() else {
            return Err(AgentProviderError::Unavailable(
                CODEX_PROVIDER_ID.to_owned(),
            ));
        };
        let prog = binary_path.to_string_lossy().into_owned();
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let mut args = self.build_app_server_args(&config);
        args.extend(custom_args);
        let (child, stdin, stdout, ledger_id) = self.spawn_app_server(
            &prog,
            &args,
            Some(&config.cwd),
            config.launch_wrap.as_ref(),
            config.credentials_dir.as_deref(),
            &custom_env,
        )?;
        CodexSession::start(
            config,
            resume_handle,
            child,
            stdin,
            stdout,
            Arc::clone(&self.ledger),
            ledger_id,
            self.config.max_line_bytes,
            self.config.graceful_shutdown_timeout,
            self.config.force_shutdown_timeout,
            self.config.request_timeout,
        )
        .await
    }

    async fn create_or_resume(
        &self,
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        let session = self.create_codex_session(config, resume_handle).await?;
        Ok(session)
    }
}

fn extract_custom_endpoint(
    provider_cfg: &CodexConfig,
    session_cfg: &AgentSessionConfig,
) -> Option<CodexEndpointConfig> {
    let opt_base = session_cfg
        .provider_options
        .get("baseUrl")
        .or_else(|| session_cfg.provider_options.get("base_url"))
        .or_else(|| session_cfg.provider_options.get("openaiBaseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(base_url) = opt_base {
        return Some(CodexEndpointConfig {
            base_url: base_url.to_owned(),
            env_key: session_cfg
                .provider_options
                .get("envKey")
                .or_else(|| session_cfg.provider_options.get("env_key"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            wire_api: session_cfg
                .provider_options
                .get("wireApi")
                .or_else(|| session_cfg.provider_options.get("wire_api"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    provider_cfg.custom_endpoint.clone()
}

fn toml_quote(raw: &str) -> String {
    let escaped = raw.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn codex_capabilities() -> AgentCapabilityFlags {
    AgentCapabilityFlags {
        supports_streaming: true,
        supports_session_persistence: true,
        supports_session_listing: true,
        supports_dynamic_modes: true,
        supports_mcp_servers: true,
        supports_reasoning_stream: true,
        supports_tool_invocations: true,
        supports_rewind_conversation: true,
        supports_rewind_files: false,
        supports_rewind_both: false,
        supports_steer: true,
        per_task_stop_affordance: false,
        supports_launch_wrap: true,
    }
}

fn default_codex_modes() -> Vec<AgentModeDefinition> {
    vec![
        AgentModeDefinition {
            id: "read-only".to_owned(),
            label: "Read only".to_owned(),
            description: Some("Inspect files without editing or running writes.".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "workspace-write".to_owned(),
            label: "Workspace write".to_owned(),
            description: Some("Edit files inside the workspace with approval rules.".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "full-access".to_owned(),
            label: "Full access".to_owned(),
            description: Some("Unrestricted execution without approval prompts.".to_owned()),
            ..Default::default()
        },
    ]
}

impl ProviderClient for CodexProvider {
    fn provider_id(&self) -> &str {
        CODEX_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "Codex"
    }

    fn description(&self) -> &str {
        "OpenAI Codex CLI app-server coding agent"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://github.com/openai/codex")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("auto-review")
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let env_map = self.config.env.clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let roots = resolve_codex_sessions_roots(&env_map);
            let mut files = Vec::new();
            for root in roots {
                if root.is_dir() {
                    collect_codex_rollout_files(&root, &mut files);
                }
            }
            let mut entries: Vec<(ImportableProviderSession, u128)> = Vec::new();
            for file in files {
                let Ok(sess) = import_codex_rollout_jsonl(&file) else {
                    continue;
                };
                let sess_cwd = sess.cwd.unwrap_or_default();
                if let Some(ref target_cwd) = cwd_filter
                    && !sess_cwd.is_empty()
                    && sess_cwd.trim_end_matches('/') != target_cwd.trim_end_matches('/')
                {
                    continue;
                }
                let user_msgs: Vec<&str> = sess
                    .items
                    .iter()
                    .filter(|i| {
                        i.kind == "message"
                            && i.role.as_deref() == Some("user")
                            && !i.text.trim().is_empty()
                    })
                    .map(|i| i.text.trim())
                    .collect();
                let first_prompt = user_msgs
                    .first()
                    .map(|s| s.chars().take(160).collect::<String>());
                let last_prompt = user_msgs
                    .last()
                    .map(|s| s.chars().take(160).collect::<String>());
                let title = first_prompt.clone();
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {}",
                        sess.thread_id,
                        title.as_deref().unwrap_or_default(),
                        sess_cwd
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                let (last_activity_at, sort_ms) = codex_file_mtime_iso_and_ms(&file);
                entries.push((
                    ImportableProviderSession {
                        provider_handle_id: sess.thread_id,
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
        codex_capabilities()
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
            provider: CODEX_PROVIDER_ID.to_owned(),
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
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            let Some(binary_path) = self.resolve_binary() else {
                return Err(AgentProviderError::Unavailable(
                    CODEX_PROVIDER_ID.to_owned(),
                ));
            };
            let prog = binary_path.to_string_lossy().into_owned();
            let temp_cfg = AgentSessionConfig {
                agent_id: format!("catalog-{}", Uuid::new_v4().simple()),
                provider: CODEX_PROVIDER_ID.to_owned(),
                cwd: cwd_owned.unwrap_or_else(|| ".".to_owned()),
                background: true,
                internal: true,
                launch_wrap: self.config.launch_wrap.clone(),
                ..Default::default()
            };
            let empty_env = BTreeMap::new();
            let args = self.build_app_server_args(&temp_cfg);
            let (child, stdin, stdout, ledger_id) = self.spawn_app_server(
                &prog,
                &args,
                Some(&temp_cfg.cwd),
                temp_cfg.launch_wrap.as_ref(),
                temp_cfg.credentials_dir.as_deref(),
                &empty_env,
            )?;
            let session = CodexSession::start_raw(
                temp_cfg,
                child,
                stdin,
                stdout,
                Arc::clone(&self.ledger),
                ledger_id,
                self.config.max_line_bytes,
                self.config.graceful_shutdown_timeout,
                self.config.force_shutdown_timeout,
                self.config.request_timeout,
            )
            .await?;

            let list_res = tokio::select! {
                _ = cancel.cancelled() => Err(AgentProviderError::Cancelled),
                res = session.request("model/list", json!({})).await_or_err() => res,
            };
            session.close().await;

            let models = match list_res {
                Ok(val) => parse_codex_models(&val),
                Err(AgentProviderError::Cancelled) => return Err(AgentProviderError::Cancelled),
                Err(err) => return Err(err),
            };
            Ok(ProviderCatalog {
                provider: CODEX_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: codex_capabilities(),
                models,
                modes: default_codex_modes(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let resolved = self.resolve_binary();
        let max_line = self.config.max_line_bytes;
        Box::pin(async move {
            match resolved {
                Some(path) => format!(
                    "codex binary={} maxLineBytes={} gracefulExitMs={} forceKillMs={}",
                    path.display(),
                    max_line,
                    self.config.graceful_shutdown_timeout.as_millis(),
                    self.config.force_shutdown_timeout.as_millis()
                ),
                None => format!("codex binary '{}' not found on PATH", self.config.binary),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume(config, None).await })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume(config, Some(handle)).await })
    }
}

trait RequestHelperExt {
    async fn await_or_err(self) -> Result<Value, AgentProviderError>;
}

impl<F> RequestHelperExt for F
where
    F: std::future::Future<Output = Result<Value, AgentProviderError>>,
{
    async fn await_or_err(self) -> Result<Value, AgentProviderError> {
        self.await
    }
}

fn parse_codex_models(val: &Value) -> Vec<AgentModelDefinition> {
    let arr = val
        .get("data")
        .or_else(|| val.get("models"))
        .and_then(Value::as_array);
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str)?;
            let label = item
                .get("displayName")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            let thinking_options = item
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .map(|efforts| {
                    efforts
                        .iter()
                        .filter_map(|e| {
                            let eid = e
                                .get("reasoningEffort")
                                .or_else(|| e.get("id"))
                                .and_then(Value::as_str)
                                .or_else(|| e.as_str())?;
                            Some(AgentThinkingOption {
                                id: eid.to_owned(),
                                label: eid.to_owned(),
                                is_default: e.get("isDefault").and_then(Value::as_bool),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(AgentModelDefinition {
                provider: CODEX_PROVIDER_ID.to_owned(),
                id: id.to_owned(),
                aliases: Vec::new(),
                label: label.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options,
                default_thinking_option_id: item
                    .get("defaultReasoningEffort")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                metadata: BTreeMap::new(),
            })
        })
        .collect()
}

/// Outcome of reading a single bounded newline-delimited frame from stdout.
enum BoundedLineRead {
    Line(Vec<u8>),
    /// Line exceeded `max_bytes`. `head` contains up to `OVERSIZE_HEAD_CAPTURE_BYTES`.
    TooLarge {
        head: Vec<u8>,
        total_bytes: usize,
    },
    Eof,
}

/// Reads one `\n`-delimited line without allocating more than `max_bytes` (plus a single read
/// chunk). On overflow, drains until the next `\n` (or EOF) so the reader stays synchronized.
async fn read_bounded_line(
    stdout: &mut ChildStdout,
    pending: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLineRead> {
    let mut chunk = [0u8; STDOUT_READ_CHUNK_BYTES];
    let mut overflow = false;
    let mut head: Vec<u8> = Vec::new();
    let mut line_buf: Vec<u8> = Vec::new();
    let mut total_bytes: usize = 0;

    loop {
        if let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let segment: Vec<u8> = pending.drain(..=pos).collect();
            let content = &segment[..segment.len() - 1];
            total_bytes += content.len();
            if overflow {
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(content.len());
                    head.extend_from_slice(&content[..take]);
                }
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            if line_buf.len() + content.len() > max_bytes {
                head.extend_from_slice(
                    &line_buf[..line_buf.len().min(OVERSIZE_HEAD_CAPTURE_BYTES)],
                );
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(content.len());
                    head.extend_from_slice(&content[..take]);
                }
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            line_buf.extend_from_slice(content);
            return Ok(BoundedLineRead::Line(line_buf));
        }

        // No newline yet in `pending`: fold it into `line_buf` (or discard if overflowing).
        if !pending.is_empty() {
            total_bytes += pending.len();
            if overflow {
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(pending.len());
                    head.extend_from_slice(&pending[..take]);
                }
                pending.clear();
            } else if line_buf.len() + pending.len() > max_bytes {
                overflow = true;
                head.extend_from_slice(
                    &line_buf[..line_buf.len().min(OVERSIZE_HEAD_CAPTURE_BYTES)],
                );
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(pending.len());
                    head.extend_from_slice(&pending[..take]);
                }
                line_buf.clear();
                line_buf.shrink_to_fit();
                pending.clear();
            } else {
                line_buf.extend_from_slice(pending);
                pending.clear();
            }
        }

        let n = stdout.read(&mut chunk).await?;
        if n == 0 {
            if overflow {
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            if !line_buf.is_empty() {
                return Ok(BoundedLineRead::Line(line_buf));
            }
            return Ok(BoundedLineRead::Eof);
        }
        pending.extend_from_slice(&chunk[..n]);
    }
}

/// Extracts a JSON-RPC `"id"` (string or integer) from a truncated line prefix without requiring
/// valid complete JSON.
fn extract_json_rpc_id_from_prefix(prefix: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(prefix);
    let idx = text.find("\"id\"")?;
    let after = text[idx + 4..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_owned());
    }
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if num.is_empty() { None } else { Some(num) }
}

struct TurnWaiter {
    tx: oneshot::Sender<AgentRunResult>,
}

struct CodexSessionState {
    status: AgentStatus,
    thread_id: String,
    /// Strictly `false` until the first turn begins (or when resumed from an existing thread).
    has_started_turn: bool,
    active_turn_id: Option<String>,
    /// Tracks an active open `contextCompaction` item ID so `interrupt()` closes it cleanly.
    dangling_compaction_item_id: Option<String>,
    options: BTreeMap<String, Value>,
    model: Option<String>,
    mode: Option<String>,
    thinking: Option<String>,
    pending_requests: HashMap<String, oneshot::Sender<Result<Value, AgentProviderError>>>,
    pending_permissions: HashMap<String, (Value, String)>,
    turn_waiter: Option<TurnWaiter>,
    turn_history_ids: Vec<String>,
}

/// Live pure-Rust session driving `codex app-server` over line-delimited JSON-RPC stdio.
pub struct CodexSession {
    agent_id: String,
    stdin: Arc<AsyncMutex<Option<ChildStdin>>>,
    child: Arc<AsyncMutex<Option<Child>>>,
    ledger: Arc<ManagedProcessLedger>,
    ledger_id: Mutex<Option<String>>,
    state: Arc<Mutex<CodexSessionState>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    launch_wrap: Option<LaunchWrap>,
    graceful_timeout: Duration,
    force_timeout: Duration,
    request_timeout: Duration,
    next_rpc_id: AtomicU64,
    closed: AtomicBool,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl CodexSession {
    #[allow(clippy::too_many_arguments)]
    async fn start_raw(
        config: AgentSessionConfig,
        child: Child,
        stdin: ChildStdin,
        mut stdout: ChildStdout,
        ledger: Arc<ManagedProcessLedger>,
        ledger_id: Option<String>,
        max_line_bytes: usize,
        graceful_timeout: Duration,
        force_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let (events_tx, _) = broadcast::channel(1_024);
        let state = Arc::new(Mutex::new(CodexSessionState {
            status: AgentStatus::Idle,
            thread_id: String::new(),
            has_started_turn: false,
            active_turn_id: None,
            dangling_compaction_item_id: None,
            options: config.provider_options.clone(),
            model: config.model.clone(),
            mode: config.mode.clone(),
            thinking: config.thinking.clone(),
            pending_requests: HashMap::new(),
            pending_permissions: HashMap::new(),
            turn_waiter: None,
            turn_history_ids: Vec::new(),
        }));
        let stdin_arc = Arc::new(AsyncMutex::new(Some(stdin)));
        let child_arc = Arc::new(AsyncMutex::new(Some(child)));

        let reader_state = Arc::clone(&state);
        let reader_tx = events_tx.clone();
        let reader_agent_id = config.agent_id.clone();
        let reader_task = tokio::spawn(async move {
            let mut pending = Vec::new();
            loop {
                match read_bounded_line(&mut stdout, &mut pending, max_line_bytes).await {
                    Ok(BoundedLineRead::Line(bytes)) => {
                        let line = String::from_utf8_lossy(&bytes);
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        handle_codex_message(&reader_agent_id, &reader_state, &reader_tx, val);
                    }
                    Ok(BoundedLineRead::TooLarge { head, total_bytes }) => {
                        // Single-request fault isolation: fail ONLY the matching pending request
                        // and keep reading subsequent lines normally!
                        if let Some(id_key) = extract_json_rpc_id_from_prefix(&head) {
                            let waiter = reader_state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .pending_requests
                                .remove(&id_key);
                            if let Some(tx) = waiter {
                                let _ = tx.send(Err(AgentProviderError::Other {
                                    code: "line_too_large",
                                    message: format!(
                                        "Codex JSON-RPC line ({total_bytes} bytes) exceeded cap ({max_line_bytes} bytes)"
                                    ),
                                }));
                            }
                        }
                    }
                    Ok(BoundedLineRead::Eof) | Err(_) => break,
                }
            }
            // EOF: settle pending waiters cleanly.
            let (waiter, reqs) = {
                let mut st = reader_state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Closed;
                st.active_turn_id = None;
                let w = st.turn_waiter.take();
                let r: Vec<_> = st.pending_requests.drain().map(|(_, tx)| tx).collect();
                (w, r)
            };
            for tx in reqs {
                let _ = tx.send(Err(AgentProviderError::Other {
                    code: "codex_process_exited",
                    message: "codex app-server exited before replying".to_owned(),
                }));
            }
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id: String::new(),
                    status: AgentStatus::Closed,
                    interrupted: false,
                    retracted_steer_texts: Vec::new(),
                    error: Some("codex app-server exited".to_owned()),
                });
            }
            let _ = reader_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        });

        let session = Arc::new(Self {
            agent_id: config.agent_id.clone(),
            stdin: stdin_arc,
            child: child_arc,
            ledger,
            ledger_id: Mutex::new(ledger_id),
            state,
            events_tx,
            launch_wrap: config.launch_wrap.clone(),
            graceful_timeout,
            force_timeout,
            request_timeout,
            next_rpc_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            _reader_task: reader_task,
        });

        // JSON-RPC handshake: initialize -> initialized. Clean up child + ledger on failure.
        let handshake = async {
            session
                .request(
                    "initialize",
                    json!({
                        "clientInfo": {
                            "name": "lyrel",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "experimentalApi": true,
                        }
                    }),
                )
                .await?;
            session.notify("initialized", json!({})).await?;
            Ok::<(), AgentProviderError>(())
        }
        .await;
        if let Err(err) = handshake {
            session.close().await;
            return Err(err);
        }

        Ok(session)
    }

    #[allow(clippy::too_many_arguments)]
    async fn start(
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
        child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
        ledger: Arc<ManagedProcessLedger>,
        ledger_id: Option<String>,
        max_line_bytes: usize,
        graceful_timeout: Duration,
        force_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let cwd = config.cwd.clone();
        let model = config.model.clone();
        let mode = config.mode.clone();
        let session = Self::start_raw(
            config,
            child,
            stdin,
            stdout,
            ledger,
            ledger_id,
            max_line_bytes,
            graceful_timeout,
            force_timeout,
            request_timeout,
        )
        .await?;

        let thread_init = async {
            if let Some(handle) = resume_handle {
                let resp = session
                    .request(
                        "thread/resume",
                        json!({
                            "threadId": handle.session_id,
                            "cwd": cwd,
                        }),
                    )
                    .await?;
                let tid = resp
                    .pointer("/thread/id")
                    .or_else(|| resp.get("threadId"))
                    .and_then(Value::as_str)
                    .unwrap_or(&handle.session_id)
                    .to_owned();
                let mut st = session.state.lock().unwrap_or_else(|e| e.into_inner());
                st.thread_id = tid;
                // Resumed thread already has persisted history.
                st.has_started_turn = true;
            } else {
                let mut params = json!({ "cwd": cwd });
                if let Some(m) = model {
                    params["model"] = Value::String(m);
                }
                if let Some(md) = mode {
                    params["approvalPolicy"] = Value::String(md);
                }
                let resp = session.request("thread/start", params).await?;
                let tid = resp
                    .pointer("/thread/id")
                    .or_else(|| resp.get("threadId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let mut st = session.state.lock().unwrap_or_else(|e| e.into_inner());
                st.thread_id = tid;
                // CRITICAL: `describe_persistence()` MUST return `None` before the first turn!
                st.has_started_turn = false;
            }
            Ok::<(), AgentProviderError>(())
        }
        .await;
        if let Err(err) = thread_init {
            session.close().await;
            return Err(err);
        }
        Ok(session)
    }

    /// Returns the current Codex thread ID.
    pub fn thread_id(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .thread_id
            .clone()
    }

    /// Returns the managed process ledger record ID for this `app-server` process, if any.
    pub fn ledger_record_id(&self) -> Option<String> {
        self.ledger_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns currently tracked live options (`service_tier`, `plan_mode`, etc.).
    pub fn live_options(&self) -> BTreeMap<String, Value> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .clone()
    }

    /// Returns true if a `contextCompaction` item is currently open and uncompleted.
    pub fn has_dangling_compaction(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dangling_compaction_item_id
            .is_some()
    }

    /// Sends a JSON-RPC request and awaits its response (used by tests and internal methods).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, AgentProviderError> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let id_key = id.to_string();
        let (tx, rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_requests
            .insert(id_key.clone(), tx);
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.write_json_line(&frame).await {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_requests
                .remove(&id_key);
            return Err(err);
        }
        match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AgentProviderError::Other {
                code: "codex_rpc_dropped",
                message: format!("codex response channel dropped for '{method}'"),
            }),
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_requests
                    .remove(&id_key);
                Err(AgentProviderError::Other {
                    code: "codex_rpc_timeout",
                    message: format!(
                        "codex request '{method}' timed out after {}ms",
                        self.request_timeout.as_millis()
                    ),
                })
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), AgentProviderError> {
        let frame = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_json_line(&frame).await
    }

    async fn write_json_line(&self, frame: &Value) -> Result<(), AgentProviderError> {
        let mut guard = self.stdin.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(AgentProviderError::Other {
                code: "codex_stdin_closed",
                message: "codex app-server stdin is closed".to_owned(),
            });
        };
        let encoded = format!("{frame}\n");
        writer
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| AgentProviderError::Other {
                code: "codex_write_failed",
                message: e.to_string(),
            })?;
        writer.flush().await.map_err(|e| AgentProviderError::Other {
            code: "codex_flush_failed",
            message: e.to_string(),
        })
    }
}

fn json_rpc_id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn handle_codex_message(
    agent_id: &str,
    state: &Arc<Mutex<CodexSessionState>>,
    tx: &broadcast::Sender<AgentStreamEvent>,
    val: Value,
) {
    let method = val.get("method").and_then(Value::as_str);
    let has_id = val.get("id").is_some();

    // 1. Response to a client-initiated JSON-RPC request.
    if method.is_none() && has_id {
        let Some(id_key) = val.get("id").and_then(json_rpc_id_key) else {
            return;
        };
        let waiter = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_requests
            .remove(&id_key);
        if let Some(waiter) = waiter {
            if let Some(err) = val.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex RPC error")
                    .to_owned();
                let _ = waiter.send(Err(AgentProviderError::Other {
                    code: "codex_rpc_error",
                    message: msg,
                }));
            } else {
                let result = val.get("result").cloned().unwrap_or(Value::Null);
                let _ = waiter.send(Ok(result));
            }
        }
        return;
    }

    let Some(method) = method else {
        return;
    };
    let params = val.get("params").unwrap_or(&Value::Null);

    // 2. Server-initiated requests (approvals / questions).
    if has_id {
        let rpc_id = val.get("id").cloned().unwrap_or(Value::Null);
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions
                        .insert(perm_id.clone(), (rpc_id, method.to_owned()));
                    st.active_turn_id.clone()
                };
                let tool_name = if method.contains("commandExecution") {
                    "shell"
                } else {
                    "file_change"
                };
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name: tool_name.to_owned(),
                        title: params
                            .get("reason")
                            .or_else(|| params.get("command"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: None,
                        input: params.clone(),
                        options: vec![
                            PermissionOption {
                                option_id: "accept".to_owned(),
                                label: "Approve".to_owned(),
                                kind: PermissionOptionKind::AllowOnce,
                                description: None,
                            },
                            PermissionOption {
                                option_id: "acceptForSession".to_owned(),
                                label: "Approve for session".to_owned(),
                                kind: PermissionOptionKind::AllowAlways,
                                description: None,
                            },
                            PermissionOption {
                                option_id: "decline".to_owned(),
                                label: "Decline".to_owned(),
                                kind: PermissionOptionKind::RejectOnce,
                                description: None,
                            },
                        ],
                        is_question: false,
                        questions: Vec::new(),
                    },
                });
            }
            "item/tool/requestUserInput" => {
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions
                        .insert(perm_id.clone(), (rpc_id, method.to_owned()));
                    st.active_turn_id.clone()
                };
                let questions = parse_codex_questions(params);
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name: "requestUserInput".to_owned(),
                        title: None,
                        description: None,
                        input: params.clone(),
                        options: Vec::new(),
                        is_question: true,
                        questions,
                    },
                });
            }
            _ => {}
        }
        return;
    }

    // 3. Notifications.
    match method {
        "turn/started" => {
            let turn_id = params
                .pointer("/turn/id")
                .or_else(|| params.get("turnId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("turn-{}", Uuid::new_v4().simple()));
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.has_started_turn = true;
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                if !st.turn_history_ids.contains(&turn_id) {
                    st.turn_history_ids.push(turn_id.clone());
                }
            }
            let _ = tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = tx.send(AgentStreamEvent::TurnStarted { turn_id });
        }
        "item/started" => {
            let item = params.get("item").unwrap_or(&Value::Null);
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            let item_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if item_type == "contextCompaction" || item_type == "context_compaction" {
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .dangling_compaction_item_id = Some(item_id.clone());
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "running",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "commandExecution" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "tool_call",
                        "toolCallId": item_id,
                        "name": "shell",
                        "command": item.get("command"),
                        "status": "running",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
        }
        "item/completed" => {
            let item = params.get("item").unwrap_or(&Value::Null);
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            let item_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if item_type == "contextCompaction" || item_type == "context_compaction" {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.dangling_compaction_item_id.as_deref() == Some(item_id.as_str()) {
                    st.dangling_compaction_item_id = None;
                }
                drop(st);
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "completed",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "agentMessage" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "assistant_message",
                        "itemId": item_id,
                        "text": item.get("text").and_then(Value::as_str).unwrap_or_default(),
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "commandExecution" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "tool_result",
                        "toolCallId": item_id,
                        "output": item.get("aggregatedOutput"),
                        "exitCode": item.get("exitCode"),
                        "status": "completed",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
        }
        "item/agentMessage/delta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                let turn_id = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active_turn_id
                    .clone();
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "assistant_delta", "text": delta }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "item/reasoning/summaryTextDelta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                let turn_id = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active_turn_id
                    .clone();
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "reasoning_delta", "text": delta }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "thread/tokenUsage/updated" => {
            let inp = params
                .pointer("/tokenUsage/last/inputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let out = params
                .pointer("/tokenUsage/last/outputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = tx.send(AgentStreamEvent::UsageUpdated {
                input_tokens: inp,
                output_tokens: out,
            });
        }
        "turn/completed" => {
            let status_str = params
                .pointer("/turn/status")
                .or_else(|| params.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let interrupted = status_str == "interrupted";
            let is_failed = status_str == "failed";
            let err_msg = if is_failed {
                params
                    .pointer("/turn/error/message")
                    .or_else(|| params.get("error"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            } else {
                None
            };
            let (turn_id, waiter) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let tid = params
                    .pointer("/turn/id")
                    .or_else(|| params.get("turnId"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_turn_id.take())
                    .unwrap_or_default();
                st.active_turn_id = None;
                st.status = if is_failed {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                (tid, st.turn_waiter.take())
            };
            let final_status = if is_failed {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            let _ = tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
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
                    retracted_steer_texts: Vec::new(),
                    error: err_msg,
                });
            }
        }
        _ => {}
    }
}

fn parse_codex_questions(params: &Value) -> Vec<QuestionPromptStep> {
    let Some(arr) = params.get("questions").and_then(Value::as_array) else {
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

impl AgentSession for CodexSession {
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

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async move { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let (thread_id, model, thinking, rx) = {
                let (tx, rx) = oneshot::channel();
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.has_started_turn = true;
                st.status = AgentStatus::Running;
                st.turn_waiter = Some(TurnWaiter { tx });
                (
                    st.thread_id.clone(),
                    st.model.clone(),
                    st.thinking.clone(),
                    rx,
                )
            };
            let mut params = json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt.text }],
            });
            if let Some(m) = model {
                params["model"] = Value::String(m);
            }
            if let Some(t) = thinking {
                params["effort"] = Value::String(t);
            }
            match self.request("turn/start", params).await {
                Ok(resp) => {
                    if let Some(tid) = resp
                        .pointer("/turn/id")
                        .or_else(|| resp.get("turnId"))
                        .and_then(Value::as_str)
                    {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.active_turn_id = Some(tid.to_owned());
                        if !st.turn_history_ids.contains(&tid.to_owned()) {
                            st.turn_history_ids.push(tid.to_owned());
                        }
                    }
                }
                Err(err) => {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.turn_waiter = None;
                    st.status = AgentStatus::Error;
                    return Err(err);
                }
            }
            rx.await.map_err(|_| AgentProviderError::Other {
                code: "codex_turn_channel_closed",
                message: "codex turn completion channel closed".to_owned(),
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let (thread_id, expected_turn_id) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let expected = options
                    .expected_turn_id
                    .or_else(|| st.active_turn_id.clone());
                (st.thread_id.clone(), expected)
            };
            let Some(expected_turn_id) = expected_turn_id else {
                return SteerResult::Unavailable {
                    reason: "No active turn ID available for Codex turn/steer".to_owned(),
                };
            };
            let params = json!({
                "threadId": thread_id,
                "expectedTurnId": expected_turn_id,
                "input": [{ "type": "text", "text": prompt.text }],
            });
            match self.request("turn/steer", params).await {
                Ok(_) => SteerResult::Accepted {
                    turn_id: expected_turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let (thread_id, turn_id, dangling_compaction) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    st.thread_id.clone(),
                    st.active_turn_id.clone(),
                    st.dangling_compaction_item_id.take(),
                )
            };
            // Actively close any dangling `contextCompaction` item on interrupt.
            if let Some(item_id) = dangling_compaction {
                let _ = self.events_tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "cancelled",
                    }),
                    turn_id: turn_id.clone(),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
            if !thread_id.is_empty()
                && let Some(tid) = turn_id
            {
                let _ = self
                    .request(
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": tid }),
                    )
                    .await;
            }
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (rpc_id, method) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let result = if method == "item/tool/requestUserInput" {
                let mut answers = serde_json::Map::new();
                for ans in &response.answers {
                    if !ans.skipped {
                        let vals = if !ans.values.is_empty() {
                            ans.values.clone()
                        } else if let Some(ref v) = ans.value {
                            vec![v.clone()]
                        } else {
                            Vec::new()
                        };
                        answers.insert(ans.id.clone(), json!({ "answers": vals }));
                    }
                }
                json!({ "answers": answers })
            } else {
                let decision = if response.cancelled {
                    "decline"
                } else {
                    response.option_id.as_deref().unwrap_or("decline")
                };
                json!({ "decision": decision })
            };
            let frame = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": result,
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
            // ONLY `service_tier` and `plan_mode` support live apply on Codex.
            let mut patch = serde_json::Map::new();
            for (k, v) in &options {
                if matches!(k.as_str(), "service_tier" | "plan_mode") {
                    patch.insert(k.clone(), v.clone());
                } else {
                    return Err(AgentProviderError::Other {
                        code: "option_not_live_applicable",
                        message: format!(
                            "Codex option '{k}' does not support live apply (only service_tier and plan_mode)"
                        ),
                    });
                }
            }
            if !patch.is_empty() {
                let thread_id = self.thread_id();
                self.request(
                    "thread/updateConfig",
                    json!({
                        "threadId": thread_id,
                        "options": Value::Object(patch.clone()),
                    }),
                )
                .await?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for (k, v) in patch {
                    st.options.insert(k, v);
                }
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).mode = Some(mode);
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .thinking = thinking;
            Ok(())
        })
    }

    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            // Adapt to Codex `0.156.0` removing `thread/rollback`: use `thread/fork`.
            let (thread_id, target_turn_id) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let tid = target_seq
                    .checked_sub(1)
                    .and_then(|idx| st.turn_history_ids.get(idx as usize).cloned());
                (st.thread_id.clone(), tid)
            };
            if thread_id.is_empty() {
                return Ok(RewindResult::NotApplied {
                    reason: "No Codex thread active yet".to_owned(),
                });
            }
            let mut params = json!({
                "threadId": thread_id,
                "targetSeq": target_seq,
            });
            if let Some(turn_id) = target_turn_id {
                params["turnId"] = Value::String(turn_id);
            }
            match self.request("thread/fork", params).await {
                Ok(resp) => {
                    if let Some(new_tid) = resp
                        .pointer("/thread/id")
                        .or_else(|| resp.get("threadId"))
                        .and_then(Value::as_str)
                    {
                        self.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .thread_id = new_tid.to_owned();
                    }
                    Ok(RewindResult::AtTarget { target_seq, scope })
                }
                Err(err) => Ok(RewindResult::NotApplied {
                    reason: err.to_string(),
                }),
            }
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // CRITICAL: Must return `None` before the first turn starts/completes.
        if !st.has_started_turn || st.thread_id.is_empty() {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: CODEX_PROVIDER_ID.to_owned(),
            session_id: st.thread_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status != AgentStatus::Running
            && st.active_turn_id.is_none()
            && st.dangling_compaction_item_id.is_none()
            && st.pending_permissions.is_empty()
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
            // Close stdin first and wait up to `graceful_timeout` (2s).
            let _ = self.stdin.lock().await.take();
            if let Some(mut child) = self.child.lock().await.take() {
                match tokio::time::timeout(self.graceful_timeout, child.wait()).await {
                    Ok(Ok(_)) => {}
                    _ => {
                        // Escalate to force kill and wait up to `force_timeout` (1s).
                        let _ = child.start_kill();
                        let _ = tokio::time::timeout(self.force_timeout, child.wait()).await;
                    }
                }
            }
            if let Some(record_id) = self
                .ledger_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = self.ledger.remove(&record_id);
            }
        })
    }
}

// ── Rollout JSONL History Importer ──────────────────────────────────────────

/// One normalized item imported from a Codex rollout JSONL file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCodexItem {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub text: String,
}

/// Imported Codex rollout session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCodexSession {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    pub source_path: PathBuf,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub items: Vec<ImportedCodexItem>,
}

/// Imports a Codex rollout JSONL transcript (`session_meta`, `response_item`, `event_msg`).
pub fn import_codex_rollout_jsonl(path: &Path) -> io::Result<ImportedCodexSession> {
    let file = File::open(path)?;
    let reader = StdBufReader::new(file);
    let mut thread_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut cwd: Option<String> = None;
    let mut model_provider: Option<String> = None;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut items = Vec::new();

    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let payload = val.get("payload").unwrap_or(&Value::Null);
        match val.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    thread_id = id.to_owned();
                }
                if let Some(c) = payload.get("cwd").and_then(Value::as_str) {
                    cwd = Some(c.to_owned());
                }
                if let Some(mp) = payload.get("model_provider").and_then(Value::as_str) {
                    model_provider = Some(mp.to_owned());
                }
            }
            Some("response_item") => {
                let ptype = payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if ptype == "message" {
                    let role = payload
                        .get("role")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let text = payload
                        .get("content")
                        .and_then(|c| {
                            c.as_str().map(ToOwned::to_owned).or_else(|| {
                                c.as_array().map(|arr| {
                                    arr.iter()
                                        .filter_map(|b| b.get("text").and_then(Value::as_str))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                })
                            })
                        })
                        .unwrap_or_default();
                    items.push(ImportedCodexItem {
                        kind: "message".to_owned(),
                        role,
                        text,
                    });
                } else if ptype == "function_call" {
                    items.push(ImportedCodexItem {
                        kind: "tool_call".to_owned(),
                        role: Some("assistant".to_owned()),
                        text: payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    });
                }
            }
            Some("event_msg") => {
                let etype = payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if etype == "token_count"
                    && let Some(usage) = payload.pointer("/info/total_token_usage")
                {
                    if let Some(inp) = usage.get("input_tokens").and_then(Value::as_u64) {
                        input_tokens = inp;
                    }
                    if let Some(out) = usage.get("output_tokens").and_then(Value::as_u64) {
                        output_tokens = out;
                    }
                } else if etype == "turn_aborted" {
                    items.push(ImportedCodexItem {
                        kind: "turn_aborted".to_owned(),
                        role: None,
                        text: payload
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("aborted")
                            .to_owned(),
                    });
                }
            }
            _ => {}
        }
    }

    Ok(ImportedCodexSession {
        thread_id,
        cwd,
        model_provider,
        source_path: path.to_path_buf(),
        input_tokens,
        output_tokens,
        items,
    })
}

fn resolve_codex_sessions_roots(env_map: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let codex_home = env_map
        .get("CODEX_HOME")
        .cloned()
        .or_else(|| std::env::var("CODEX_HOME").ok());
    if let Some(dir) = codex_home
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir).join("sessions"));
    }
    if let Some(home) = env_map
        .get("HOME")
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .map(PathBuf::from)
    {
        roots.push(home.join(".codex").join("sessions"));
    }
    roots
}

fn collect_codex_rollout_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_codex_rollout_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

fn codex_file_mtime_iso_and_ms(path: &Path) -> (String, u128) {
    if let Ok(meta) = std::fs::metadata(path)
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

/// Locates and imports a Codex rollout JSONL transcript by `thread_id` (falling back across
/// `codex_home_override`, `$CODEX_HOME`, and `~/.codex/sessions`).
pub fn find_codex_rollout_by_thread_id(
    thread_id: &str,
    codex_home_override: Option<&Path>,
) -> Option<ImportedCodexSession> {
    let target = thread_id.trim();
    if target.is_empty() {
        return None;
    }
    let mut roots = Vec::new();
    if let Some(dir) = codex_home_override {
        roots.push(dir.join("sessions"));
        roots.push(dir.to_path_buf());
    }
    roots.extend(resolve_codex_sessions_roots(&BTreeMap::new()));
    let mut files = Vec::new();
    for root in roots {
        if root.is_dir() {
            collect_codex_rollout_files(&root, &mut files);
        }
    }
    for file in files {
        if let Ok(sess) = import_codex_rollout_jsonl(&file)
            && sess.thread_id == target
        {
            return Some(sess);
        }
    }
    None
}

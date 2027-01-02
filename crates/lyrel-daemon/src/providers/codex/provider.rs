//! `CodexProvider` configuration, endpoint generation, discovery, and `ProviderClient` impl.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::history_import::*;
use super::session::*;
use crate::agents::ImportedSessionHistory;
use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentProviderError, AgentSession, AgentSessionConfig, AgentThinkingOption, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, resolve_binary_on_path, stat_binary_fingerprint,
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
pub(super) const OVERSIZE_HEAD_CAPTURE_BYTES: usize = 4096;
/// Chunk size used by the bounded line reader.
pub(super) const STDOUT_READ_CHUNK_BYTES: usize = 16 * 1024;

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
    pub(super) config: CodexConfig,
    pub(super) ledger: Arc<ManagedProcessLedger>,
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

pub(super) fn extract_custom_endpoint(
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

pub(super) fn toml_quote(raw: &str) -> String {
    let escaped = raw.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub(super) fn codex_capabilities() -> AgentCapabilityFlags {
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

pub(super) fn default_codex_modes() -> Vec<AgentModeDefinition> {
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

    fn import_session_history(
        &self,
        requested_handle: &str,
        canonical: Option<&AgentPersistenceHandle>,
        credentials_dir: Option<&Path>,
    ) -> ImportedSessionHistory {
        import_codex_session_history(requested_handle, canonical, credentials_dir)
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

pub(super) trait RequestHelperExt {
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

pub(super) fn parse_codex_models(val: &Value) -> Vec<AgentModelDefinition> {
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

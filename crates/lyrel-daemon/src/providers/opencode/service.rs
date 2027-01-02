//! OpenCode service selection priority, managed `opencode serve` lifecycle with
//! `ManagedProcessLedger` integration, SSE readiness wait, and v2 `plugin.list` warmup.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader as TokioBufReader};
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agents::{AgentProviderError, LaunchWrap};
use crate::managed_processes::ManagedProcessLedger;
use crate::providers::opencode::http_client::{
    SseStream, get_http, is_loopback_http_url, join_url, normalize_base_url,
};
use crate::providers::opencode::version::{
    ERR_OPENCODE_VERSION_UNSUPPORTED, OpenCodeRuntimeKind, OpenCodeVersionPolicy,
    evaluate_opencode_version, parse_opencode_version,
};

/// Stable error code for transient HTTP/probe failures while waiting for OpenCode startup.
const ERR_OPENCODE_PROBE_TRANSIENT: &str = "opencode_probe_transient";

/// Idle grace window before stopping a Lyrel-managed `opencode serve` (`60s`).
pub const MANAGED_IDLE_GRACE: Duration = Duration::from_secs(60);

/// Startup health/version probe timeout for a Lyrel-managed `opencode serve` (`30s`).
pub const MANAGED_START_TIMEOUT: Duration = Duration::from_secs(30);

/// SSE stream readiness timeout for a Lyrel-managed `opencode serve` (`45s`).
pub const MANAGED_SSE_READY_TIMEOUT: Duration = Duration::from_secs(45);

/// Polling interval for v2 `plugin.list` warmup (`50ms`).
pub const PLUGIN_WARMUP_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Per-call timeout for each v2 `plugin.list` warmup probe (`5s`).
pub const PLUGIN_WARMUP_PER_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Total timeout budget for v2 `plugin.list` warmup (`30s`).
pub const PLUGIN_WARMUP_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Local registered external OpenCode service descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalOpenCodeServiceEntry {
    /// Loopback HTTP base URL of the running external OpenCode v2 service.
    pub url: String,
    /// Optional advertised semantic version hint (always re-probed live before selection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional PID metadata (never killed by Lyrel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Origin of the currently selected OpenCode service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenCodeServiceSource {
    /// Explicitly configured URL — NEVER registered in ledger, NEVER stopped.
    ExplicitUrl { url: String },
    /// Healthy local registered external v2 service — NEVER registered in ledger, NEVER stopped.
    ExternalLocalV2 {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// Managed `opencode serve` spawned by Lyrel (`shell: false`), recorded in ledger.
    Managed {
        url: String,
        pid: u32,
        ledger_record_id: String,
    },
}

impl OpenCodeServiceSource {
    /// Returns the active HTTP base URL.
    pub fn url(&self) -> &str {
        match self {
            Self::ExplicitUrl { url }
            | Self::ExternalLocalV2 { url, .. }
            | Self::Managed { url, .. } => url,
        }
    }

    /// Returns `true` only when Lyrel spawned and owns this process.
    pub const fn is_managed(&self) -> bool {
        matches!(self, Self::Managed { .. })
    }
}

/// Active resolved OpenCode service ready for session creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOpenCodeService {
    pub source: OpenCodeServiceSource,
    pub policy: OpenCodeVersionPolicy,
}

/// Configuration knobs governing OpenCode service resolution and lifecycle timers.
#[derive(Debug, Clone)]
pub struct OpenCodeServiceConfig {
    pub explicit_url: Option<String>,
    pub binary_path: Option<PathBuf>,
    pub extra_serve_args: Vec<String>,
    pub extra_env: BTreeMap<String, String>,
    pub launch_wrap: Option<LaunchWrap>,
    pub external_services: Vec<ExternalOpenCodeServiceEntry>,
    pub external_registry_path: Option<PathBuf>,
    pub idle_grace: Duration,
    pub start_timeout: Duration,
    pub sse_ready_timeout: Duration,
    pub plugin_poll_interval: Duration,
    pub plugin_per_call_timeout: Duration,
    pub plugin_total_timeout: Duration,
}

impl Default for OpenCodeServiceConfig {
    fn default() -> Self {
        Self {
            explicit_url: None,
            binary_path: None,
            extra_serve_args: Vec::new(),
            extra_env: BTreeMap::new(),
            launch_wrap: None,
            external_services: Vec::new(),
            external_registry_path: None,
            idle_grace: MANAGED_IDLE_GRACE,
            start_timeout: MANAGED_START_TIMEOUT,
            sse_ready_timeout: MANAGED_SSE_READY_TIMEOUT,
            plugin_poll_interval: PLUGIN_WARMUP_POLL_INTERVAL,
            plugin_per_call_timeout: PLUGIN_WARMUP_PER_CALL_TIMEOUT,
            plugin_total_timeout: PLUGIN_WARMUP_TOTAL_TIMEOUT,
        }
    }
}

struct ManagedRuntime {
    service: ResolvedOpenCodeService,
    child: Option<Child>,
    stdout_task: Option<JoinHandle<()>>,
    active_sessions: usize,
    idle_generation: u64,
    idle_task: Option<JoinHandle<()>>,
}

impl Drop for ManagedRuntime {
    fn drop(&mut self) {
        if let Some(task) = self.idle_task.take() {
            task.abort();
        }
        if let Some(task) = self.stdout_task.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.take() {
            if let Some(pid) = child.id() {
                kill_managed_process_tree(pid);
            }
            let _ = child.start_kill();
        }
    }
}

/// Coordinates strict priority selection, managed helper lifecycle, and idle grace shutdown.
pub struct OpenCodeServiceManager {
    config: OpenCodeServiceConfig,
    ledger: Arc<ManagedProcessLedger>,
    runtime: Arc<AsyncMutex<Option<ManagedRuntime>>>,
    auth_headers: Arc<Mutex<HashMap<String, String>>>,
    api_prefixes: Arc<Mutex<HashMap<String, String>>>,
}

impl OpenCodeServiceManager {
    pub fn new(config: OpenCodeServiceConfig, ledger: Arc<ManagedProcessLedger>) -> Self {
        Self {
            config,
            ledger,
            runtime: Arc::new(AsyncMutex::new(None)),
            auth_headers: Arc::new(Mutex::new(HashMap::new())),
            api_prefixes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns the cached HTTP `Authorization` header value for `base_url`, if any.
    pub fn auth_header_for(&self, base_url: &str) -> Option<String> {
        let key = base_url.trim_end_matches('/');
        self.auth_headers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    /// Returns the detected API route prefix for `base_url` (`""` or `"/api"`).
    pub fn api_prefix_for(&self, base_url: &str) -> String {
        let key = base_url.trim_end_matches('/');
        self.api_prefixes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn set_url_metadata(
        &self,
        base_url: &str,
        auth_header: Option<String>,
        api_prefix: Option<String>,
    ) {
        let key = base_url.trim_end_matches('/').to_owned();
        if let Some(auth) = auth_header {
            self.auth_headers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone(), auth);
        }
        if let Some(prefix) = api_prefix {
            self.api_prefixes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, prefix);
        }
    }

    /// Returns a snapshot of the currently active service source, if one is attached/running.
    pub async fn active_service(&self) -> Option<ResolvedOpenCodeService> {
        self.runtime
            .lock()
            .await
            .as_ref()
            .map(|r| r.service.clone())
    }

    /// Resolves and acquires a reference to an OpenCode service following the strict priority:
    /// 1. Explicit configured URL (never registered in ledger, never stopped)
    /// 2. Healthy local registered external v2 service (never registered in ledger, never stopped)
    /// 3. Managed `opencode serve` spawned with `shell: false` (immediately registered in ledger)
    pub async fn acquire_service(
        &self,
        bridge_env: Option<(&str, &str)>,
        cancel: &CancellationToken,
    ) -> Result<ResolvedOpenCodeService, AgentProviderError> {
        let empty_env = BTreeMap::new();
        self.acquire_service_with_custom(bridge_env, &empty_env, &[], None, cancel)
            .await
    }

    /// Resolves/acquires a service applying optional `custom_env`, `custom_args`, and `directory`
    /// scope (used for `wait_for_plugin_warmup` `?directory=<cwd>` on OpenCode `>= 2.7`).
    pub async fn acquire_service_with_custom(
        &self,
        bridge_env: Option<(&str, &str)>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
        directory: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<ResolvedOpenCodeService, AgentProviderError> {
        let mut guard = self.runtime.lock().await;
        if let Some(ref mut existing) = *guard {
            if let Some(task) = existing.idle_task.take() {
                task.abort();
            }
            existing.idle_generation += 1;
            existing.active_sessions += 1;
            return Ok(existing.service.clone());
        }

        let (service, child, stdout_task) = self
            .select_or_spawn_service_with_custom(
                bridge_env,
                custom_env,
                custom_args,
                directory,
                cancel,
            )
            .await?;
        *guard = Some(ManagedRuntime {
            service: service.clone(),
            child,
            stdout_task,
            active_sessions: 1,
            idle_generation: 0,
            idle_task: None,
        });
        Ok(service)
    }

    /// Releases one active session reference.
    ///
    /// - For [`OpenCodeServiceSource::ExplicitUrl`] and [`OpenCodeServiceSource::ExternalLocalV2`],
    ///   NEVER stops the service.
    /// - For [`OpenCodeServiceSource::Managed`], schedules shutdown after `idle_grace` (`60s`
    ///   default) once the active session count reaches zero.
    pub async fn release_service(&self) {
        let mut guard = self.runtime.lock().await;
        let Some(ref mut rt) = *guard else {
            return;
        };
        rt.active_sessions = rt.active_sessions.saturating_sub(1);
        if rt.active_sessions > 0 {
            return;
        }
        if !rt.service.source.is_managed() {
            // Reused explicit or external services must never be stopped by Lyrel.
            return;
        }

        rt.idle_generation += 1;
        let expected_gen = rt.idle_generation;
        let idle_grace = self.config.idle_grace;
        let runtime_arc = Arc::clone(&self.runtime);
        let ledger_arc = Arc::clone(&self.ledger);

        if let Some(prev) = rt.idle_task.take() {
            prev.abort();
        }
        rt.idle_task = Some(tokio::spawn(async move {
            tokio::time::sleep(idle_grace).await;
            let to_stop = {
                let mut inner = runtime_arc.lock().await;
                let should_stop = inner
                    .as_ref()
                    .is_some_and(|r| r.active_sessions == 0 && r.idle_generation == expected_gen);
                if should_stop { inner.take() } else { None }
            };
            if let Some(rt) = to_stop {
                stop_managed_runtime(rt, &ledger_arc).await;
            }
        }));
    }

    /// Probes an OpenCode service for version compatibility without acquiring a long-lived ref.
    pub async fn probe_candidate(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<ResolvedOpenCodeService>, AgentProviderError> {
        // Check already-attached service first.
        if let Some(existing) = self.active_service().await {
            return Ok(Some(existing));
        }
        if let Some(ref explicit) = self.config.explicit_url {
            let url = normalize_base_url(explicit).map_err(|err| AgentProviderError::Other {
                code: "opencode_invalid_url",
                message: err.to_string(),
            })?;
            let auth = self.auth_header_for(&url);
            let (policy, prefix) = probe_http_version_full(
                &url,
                auth.as_deref(),
                None,
                Duration::from_secs(5),
                cancel,
            )
            .await?;
            self.set_url_metadata(&url, None, Some(prefix));
            return Ok(Some(ResolvedOpenCodeService {
                source: OpenCodeServiceSource::ExplicitUrl { url },
                policy,
            }));
        }
        if let Some(found) = self.find_healthy_external_v2(cancel).await {
            return Ok(Some(found));
        }
        Ok(None)
    }

    /// Stops a Lyrel-managed `opencode serve` if one is running.
    ///
    /// Explicit and external services are NEVER stopped.
    pub async fn shutdown(&self) {
        let taken = self.runtime.lock().await.take();
        if let Some(mut rt) = taken {
            let url = rt.service.source.url().trim_end_matches('/').to_owned();
            if let Some(task) = rt.idle_task.take() {
                task.abort();
            }
            if rt.service.source.is_managed() {
                stop_managed_runtime(rt, &self.ledger).await;
                self.auth_headers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&url);
                self.api_prefixes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&url);
            }
        }
    }

    async fn select_or_spawn_service_with_custom(
        &self,
        bridge_env: Option<(&str, &str)>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
        directory: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<
        (
            ResolvedOpenCodeService,
            Option<Child>,
            Option<JoinHandle<()>>,
        ),
        AgentProviderError,
    > {
        // Priority 1: Explicit configured URL (never registered in ledger, never stopped).
        if let Some(ref explicit) = self.config.explicit_url {
            let url = normalize_base_url(explicit).map_err(|err| AgentProviderError::Other {
                code: "opencode_invalid_url",
                message: err.to_string(),
            })?;
            let auth = self.auth_header_for(&url);
            let (policy, prefix) = probe_http_version_full(
                &url,
                auth.as_deref(),
                None,
                self.config.start_timeout,
                cancel,
            )
            .await?;
            self.set_url_metadata(&url, None, Some(prefix.clone()));
            if policy.runtime_kind == OpenCodeRuntimeKind::V2 {
                wait_for_plugin_warmup_with_opts(
                    &url,
                    auth.as_deref(),
                    &prefix,
                    directory,
                    self.config.plugin_poll_interval,
                    self.config.plugin_per_call_timeout,
                    self.config.plugin_total_timeout,
                    cancel,
                )
                .await?;
            }
            return Ok((
                ResolvedOpenCodeService {
                    source: OpenCodeServiceSource::ExplicitUrl { url },
                    policy,
                },
                None,
                None,
            ));
        }

        // Priority 2: Healthy local registered external v2 service (never registered, never stopped).
        if let Some(ext) = self.find_healthy_external_v2(cancel).await {
            let auth = self.auth_header_for(ext.source.url());
            let prefix = self.api_prefix_for(ext.source.url());
            wait_for_plugin_warmup_with_opts(
                ext.source.url(),
                auth.as_deref(),
                &prefix,
                directory,
                self.config.plugin_poll_interval,
                self.config.plugin_per_call_timeout,
                self.config.plugin_total_timeout,
                cancel,
            )
            .await?;
            return Ok((ext, None, None));
        }

        // Priority 3: Spawn managed `opencode serve` with `shell: false` and register in ledger.
        self.spawn_managed_serve(bridge_env, custom_env, custom_args, directory, cancel)
            .await
    }

    async fn find_healthy_external_v2(
        &self,
        cancel: &CancellationToken,
    ) -> Option<ResolvedOpenCodeService> {
        let mut candidates = self.config.external_services.clone();
        if let Some(ref path) = self.config.external_registry_path {
            candidates.extend(read_external_service_registry(path));
        }
        for entry in candidates {
            if !is_loopback_http_url(&entry.url) {
                continue;
            }
            let Ok(url) = normalize_base_url(&entry.url) else {
                continue;
            };
            let auth = self.auth_header_for(&url);
            let Ok((policy, prefix)) = probe_http_version_full(
                &url,
                auth.as_deref(),
                None,
                Duration::from_secs(3),
                cancel,
            )
            .await
            else {
                continue;
            };
            if policy.runtime_kind != OpenCodeRuntimeKind::V2 {
                continue;
            }
            self.set_url_metadata(&url, None, Some(prefix));
            return Some(ResolvedOpenCodeService {
                source: OpenCodeServiceSource::ExternalLocalV2 {
                    url,
                    pid: entry.pid,
                },
                policy,
            });
        }
        None
    }

    async fn spawn_managed_serve(
        &self,
        bridge_env: Option<(&str, &str)>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
        directory: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<
        (
            ResolvedOpenCodeService,
            Option<Child>,
            Option<JoinHandle<()>>,
        ),
        AgentProviderError,
    > {
        if cancel.is_cancelled() || self.ledger.is_shutting_down() {
            return Err(AgentProviderError::Cancelled);
        }
        let binary = self.config.binary_path.clone().ok_or_else(|| {
            AgentProviderError::Unavailable("opencode binary not configured or found".to_owned())
        })?;
        let port = pick_ephemeral_loopback_port()?;
        let url = format!("http://127.0.0.1:{port}");

        let base_args = {
            let mut args = vec![
                "serve".to_owned(),
                "--hostname".to_owned(),
                "127.0.0.1".to_owned(),
                "--port".to_owned(),
                port.to_string(),
            ];
            args.extend(self.config.extra_serve_args.iter().cloned());
            args.extend(custom_args.iter().cloned());
            args
        };
        let mut env = self.config.extra_env.clone();
        env.extend(custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let binary_version_raw = if let Some(v) = env.get("LYREL_OPENCODE_VERSION") {
            Some(v.clone())
        } else {
            let probed = probe_binary_version(&binary).await;
            if let Some(ref ver) = probed {
                env.insert("LYREL_OPENCODE_VERSION".to_owned(), ver.clone());
            }
            probed
        };
        let binary_version = binary_version_raw
            .as_deref()
            .and_then(|s| parse_opencode_version(s).ok());
        if let Some(pw) = env
            .get("OPENCODE_SERVER_PASSWORD")
            .or_else(|| env.get("OPENCODE_PASSWORD"))
            .filter(|p| !p.trim().is_empty())
        {
            self.set_url_metadata(&url, Some(encode_basic_auth("opencode", pw)), None);
        }
        if let Some((bridge_url, bridge_token)) = bridge_env {
            env.insert(
                "LYREL_OPENCODE_BRIDGE_URL".to_owned(),
                bridge_url.to_owned(),
            );
            env.insert(
                "LYREL_OPENCODE_BRIDGE_TOKEN".to_owned(),
                bridge_token.to_owned(),
            );
        }

        let program_str = binary.to_string_lossy().into_owned();
        let (final_program, final_args, final_env) = match &self.config.launch_wrap {
            Some(wrap) => wrap.wrap(&program_str, &base_args, &env),
            None => (program_str, base_args, env),
        };

        if cancel.is_cancelled() || self.ledger.is_shutting_down() {
            return Err(AgentProviderError::Cancelled);
        }
        let mut cmd = TokioCommand::new(&final_program);
        cmd.args(&final_args)
            .envs(&final_env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(dir) = directory.map(Path::new).filter(|p| p.is_dir()) {
            cmd.current_dir(dir);
        } else if let Some(home_dir) = self.ledger.home_dir().filter(|p| p.is_dir()) {
            cmd.current_dir(home_dir);
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| AgentProviderError::Other {
            code: "opencode_spawn_failed",
            message: format!("Failed to spawn managed '{final_program}': {err}"),
        })?;
        let pid = child.id().unwrap_or(0);
        let stdout_task = child.stdout.take().map(|stdout| {
            let auth_map = Arc::clone(&self.auth_headers);
            let url_key = url.trim_end_matches('/').to_owned();
            tokio::spawn(async move {
                let mut reader = TokioBufReader::new(stdout).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if let Some(pw) = extract_opencode_server_password(&line) {
                        auth_map
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(url_key.clone(), encode_basic_auth("opencode", &pw));
                    }
                }
            })
        });

        // Immediately record Lyrel-spawned helper in ManagedProcessLedger.
        let record =
            match self
                .ledger
                .register_helper("opencode", "serve", pid, &final_program, &final_args)
            {
                Ok(rec) => rec,
                Err(err) => {
                    if pid > 0 {
                        kill_managed_process_tree(pid);
                    }
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(task) = stdout_task {
                        task.abort();
                    }
                    return Err(AgentProviderError::Other {
                        code: "opencode_ledger_failed",
                        message: format!(
                            "Failed to register managed OpenCode serve in ledger: {err}"
                        ),
                    });
                }
            };

        // RAII drop guard guarantees that even if an outer `tokio::time::timeout` drops this
        // future mid-startup, the spawned process + ledger entry + stdout task are cleaned up!
        let mut spawn_guard = ManagedSpawnDropGuard {
            child: Some(child),
            record_id: record.id.clone(),
            url_key: url.trim_end_matches('/').to_owned(),
            ledger: Arc::clone(&self.ledger),
            auth_headers: Arc::clone(&self.auth_headers),
            api_prefixes: Arc::clone(&self.api_prefixes),
            stdout_task,
        };

        let startup_res = async {
            let child_ref = spawn_guard.child.as_mut().expect("child present");
            let (policy, api_prefix) = wait_for_health_and_version_full(
                &url,
                &self.auth_headers,
                binary_version.as_ref(),
                self.config.start_timeout,
                cancel,
                child_ref,
            )
            .await?;
            self.set_url_metadata(&url, None, Some(api_prefix.clone()));
            let auth = self.auth_header_for(&url);
            let sse_path = if api_prefix == "/api" {
                "/api/event"
            } else if policy.runtime_kind == OpenCodeRuntimeKind::V2 {
                "/global/event"
            } else {
                "/event"
            };
            wait_for_sse_ready_with_auth(
                &url,
                auth.as_deref(),
                sse_path,
                self.config.sse_ready_timeout,
                cancel,
            )
            .await?;
            if policy.runtime_kind == OpenCodeRuntimeKind::V2 {
                wait_for_plugin_warmup_with_opts(
                    &url,
                    auth.as_deref(),
                    &api_prefix,
                    directory,
                    self.config.plugin_poll_interval,
                    self.config.plugin_per_call_timeout,
                    self.config.plugin_total_timeout,
                    cancel,
                )
                .await?;
            }
            Ok::<_, AgentProviderError>(policy)
        }
        .await;

        match startup_res {
            Ok(policy) => {
                let (child, stdout_task) = spawn_guard.disarm();
                Ok((
                    ResolvedOpenCodeService {
                        source: OpenCodeServiceSource::Managed {
                            url,
                            pid,
                            ledger_record_id: record.id,
                        },
                        policy,
                    },
                    child,
                    stdout_task,
                ))
            }
            Err(err) => {
                if let Some(mut c) = spawn_guard.child.take() {
                    if let Some(cpid) = c.id() {
                        kill_managed_process_tree(cpid);
                    }
                    let _ = c.kill().await;
                    let _ = c.wait().await;
                }
                drop(spawn_guard);
                Err(err)
            }
        }
    }
}

struct ManagedSpawnDropGuard {
    child: Option<Child>,
    record_id: String,
    url_key: String,
    ledger: Arc<ManagedProcessLedger>,
    auth_headers: Arc<Mutex<HashMap<String, String>>>,
    api_prefixes: Arc<Mutex<HashMap<String, String>>>,
    stdout_task: Option<JoinHandle<()>>,
}

impl ManagedSpawnDropGuard {
    fn disarm(mut self) -> (Option<Child>, Option<JoinHandle<()>>) {
        let task = self.stdout_task.take();
        let child = self.child.take();
        (child, task)
    }
}

impl Drop for ManagedSpawnDropGuard {
    fn drop(&mut self) {
        if let Some(task) = self.stdout_task.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.take() {
            let _ = self.ledger.remove(&self.record_id);
            if let Some(pid) = child.id() {
                kill_managed_process_tree(pid);
            }
            let _ = child.start_kill();
            self.auth_headers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.url_key);
            self.api_prefixes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.url_key);
        }
    }
}

fn kill_managed_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

async fn stop_managed_runtime(mut rt: ManagedRuntime, ledger: &ManagedProcessLedger) {
    if let Some(task) = rt.stdout_task.take() {
        task.abort();
    }
    if let OpenCodeServiceSource::Managed {
        ref ledger_record_id,
        ..
    } = rt.service.source
    {
        let _ = ledger.remove(ledger_record_id);
    }
    if let Some(mut child) = rt.child.take() {
        if let Some(pid) = child.id() {
            let _ = tokio::task::spawn_blocking(move || kill_managed_process_tree(pid)).await;
        }
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
}

/// Reads local registered external OpenCode service entries from a JSON file.
/// Accepts either a JSON array, `{ "services": [...] }`, or a single object.
pub fn read_external_service_registry(path: &Path) -> Vec<ExternalOpenCodeServiceEntry> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    if let Ok(list) = serde_json::from_value::<Vec<ExternalOpenCodeServiceEntry>>(value.clone()) {
        return list;
    }
    if let Some(arr) = value.get("services")
        && let Ok(list) = serde_json::from_value::<Vec<ExternalOpenCodeServiceEntry>>(arr.clone())
    {
        return list;
    }
    if let Ok(single) = serde_json::from_value::<ExternalOpenCodeServiceEntry>(value) {
        return vec![single];
    }
    Vec::new()
}

/// Probes an OpenCode HTTP server's version from `/global/health` (falling back to `/version`
/// and `/config`) and evaluates version compatibility (`v1` or `v2 >= 2.0.10`).
pub async fn probe_http_version(
    base_url: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<OpenCodeVersionPolicy, AgentProviderError> {
    let (policy, _) = probe_http_version_full(base_url, None, None, timeout, cancel).await?;
    Ok(policy)
}

async fn probe_http_version_full(
    base_url: &str,
    auth_header: Option<&str>,
    binary_version: Option<&crate::providers::opencode::version::OpenCodeVersion>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(OpenCodeVersionPolicy, String), AgentProviderError> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let mut last_err = String::new();
    for path in ["/global/health", "/version", "/config"] {
        let url = join_url(base_url, path);
        match get_http(&url, &headers, timeout, cancel).await {
            Ok(resp) if resp.is_success() => {
                if is_html_response(&resp) {
                    continue;
                }
                let version_str = resp
                    .json()
                    .ok()
                    .and_then(|v| {
                        v.get("version")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                v.get("data")
                                    .and_then(|d| d.get("version"))
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned)
                            })
                    })
                    .or_else(|| {
                        let text = resp.text();
                        (!text.trim().is_empty()).then_some(text)
                    });
                if let Some(raw) = version_str
                    && let Ok(parsed) = parse_opencode_version(&raw)
                {
                    return Ok((evaluate_opencode_version(&parsed)?, String::new()));
                }
            }
            Ok(resp) => {
                last_err = format!("{path} returned HTTP {}", resp.status);
            }
            Err(err) => {
                if matches!(
                    err,
                    crate::providers::opencode::http_client::HttpClientError::Cancelled
                ) {
                    return Err(AgentProviderError::Cancelled);
                }
                last_err = err.to_string();
            }
        }
    }

    // OpenCode >= 2.7 serves JSON APIs exclusively under `/api/*` and SPA HTML at `/global/health`.
    for path in ["/api/plugin", "/api/config"] {
        let url = join_url(base_url, path);
        match get_http(&url, &headers, timeout, cancel).await {
            Ok(resp) if resp.is_success() && !is_html_response(&resp) => {
                if let Ok(v) = resp.json()
                    && let Some(raw) = v
                        .get("version")
                        .and_then(Value::as_str)
                        .or_else(|| v.pointer("/data/version").and_then(Value::as_str))
                    && let Ok(parsed) = parse_opencode_version(raw)
                {
                    return Ok((evaluate_opencode_version(&parsed)?, "/api".to_owned()));
                }
                if let Some(bin_ver) = binary_version {
                    return Ok((evaluate_opencode_version(bin_ver)?, "/api".to_owned()));
                }
                let fallback_ver = parse_opencode_version("2.7.0")?;
                return Ok((evaluate_opencode_version(&fallback_ver)?, "/api".to_owned()));
            }
            Ok(resp) => {
                last_err = format!("{path} returned HTTP {}", resp.status);
            }
            Err(err) => {
                if matches!(
                    err,
                    crate::providers::opencode::http_client::HttpClientError::Cancelled
                ) {
                    return Err(AgentProviderError::Cancelled);
                }
                last_err = err.to_string();
            }
        }
    }

    Err(AgentProviderError::Other {
        code: ERR_OPENCODE_PROBE_TRANSIENT,
        message: format!("Failed to probe OpenCode version at '{base_url}': {last_err}"),
    })
}

fn is_html_response(resp: &crate::providers::opencode::http_client::HttpResponse) -> bool {
    if let Some(ct) = resp.header("content-type")
        && ct.to_ascii_lowercase().contains("text/html")
    {
        return true;
    }
    let trimmed = String::from_utf8_lossy(&resp.body);
    let t = trimmed.trim_start();
    t.starts_with("<!doctype html") || t.starts_with("<html")
}

fn encode_basic_auth(user: &str, password: &str) -> String {
    let encoded = BASE64_STANDARD.encode(format!("{user}:{password}"));
    format!("Basic {encoded}")
}

fn extract_opencode_server_password(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("server password ") {
        let pw = rest.trim();
        if !pw.is_empty() {
            return Some(pw.to_owned());
        }
    }
    None
}

async fn probe_binary_version(binary: &Path) -> Option<String> {
    let mut cmd = TokioCommand::new(binary);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().ok()?;
    let mut job = child
        .id()
        .and_then(crate::managed_processes::HelperJobObject::attach);
    let output = match tokio::time::timeout(Duration::from_secs(2), child.wait_with_output()).await
    {
        Ok(Ok(out)) => out,
        _ => {
            if let Some(j) = job.take() {
                j.terminate_and_close();
            }
            return None;
        }
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = parse_opencode_version(&combined).ok()?;
    Some(match parsed.prerelease {
        Some(ref pre) => format!("{}-{pre}", parsed.triplet()),
        None => parsed.triplet(),
    })
}

async fn wait_for_health_and_version_full(
    base_url: &str,
    auth_headers: &Arc<Mutex<HashMap<String, String>>>,
    binary_version: Option<&crate::providers::opencode::version::OpenCodeVersion>,
    start_timeout: Duration,
    cancel: &CancellationToken,
    child: &mut Child,
) -> Result<(OpenCodeVersionPolicy, String), AgentProviderError> {
    let deadline = Instant::now() + start_timeout;
    let url_key = base_url.trim_end_matches('/');
    let mut last_err = String::from("not yet ready");
    loop {
        if cancel.is_cancelled() {
            return Err(AgentProviderError::Cancelled);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(AgentProviderError::Other {
                code: "opencode_exited_early",
                message: format!("Managed opencode serve exited prematurely with status {status}"),
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AgentProviderError::Other {
                code: "opencode_start_timeout",
                message: format!(
                    "Managed opencode serve failed health/version probe within {}ms: {last_err}",
                    start_timeout.as_millis()
                ),
            });
        }
        let per_call = remaining.min(Duration::from_secs(2));
        let auth = auth_headers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url_key)
            .cloned();
        match probe_http_version_full(base_url, auth.as_deref(), binary_version, per_call, cancel)
            .await
        {
            Ok(res) => return Ok(res),
            Err(err) if err.code() == ERR_OPENCODE_VERSION_UNSUPPORTED => {
                return Err(err);
            }
            Err(err) if err.code() == ERR_OPENCODE_PROBE_TRANSIENT => {
                last_err = err.to_string();
            }
            Err(err) => {
                return Err(err);
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

#[cfg(test)]
async fn wait_for_health_and_version(
    base_url: &str,
    start_timeout: Duration,
    cancel: &CancellationToken,
    child: &mut Child,
) -> Result<OpenCodeVersionPolicy, AgentProviderError> {
    let empty_auth = Arc::new(Mutex::new(HashMap::new()));
    let (policy, _) =
        wait_for_health_and_version_full(base_url, &empty_auth, None, start_timeout, cancel, child)
            .await?;
    Ok(policy)
}

/// Waits for an OpenCode SSE stream endpoint (`/global/event`, `/api/event`, or `/event`) to accept
/// a streaming `2xx` connection within `timeout`.
pub async fn wait_for_sse_ready(
    base_url: &str,
    preferred_path: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, AgentProviderError> {
    wait_for_sse_ready_with_auth(base_url, None, preferred_path, timeout, cancel).await
}

async fn wait_for_sse_ready_with_auth(
    base_url: &str,
    auth_header: Option<&str>,
    preferred_path: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, AgentProviderError> {
    let deadline = Instant::now() + timeout;
    let mut paths = vec![preferred_path];
    for candidate in ["/api/event", "/global/event", "/event"] {
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let mut last_err = String::from("SSE not ready");
    loop {
        if cancel.is_cancelled() {
            return Err(AgentProviderError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AgentProviderError::Other {
                code: "opencode_sse_ready_timeout",
                message: format!(
                    "OpenCode SSE endpoint did not become ready within {}ms: {last_err}",
                    timeout.as_millis()
                ),
            });
        }
        let per_call = remaining.min(Duration::from_secs(5));
        for &path in &paths {
            let url = join_url(base_url, path);
            match SseStream::connect(&url, &headers, per_call, cancel).await {
                Ok(_stream) => return Ok(path.to_owned()),
                Err(crate::providers::opencode::http_client::HttpClientError::Cancelled) => {
                    return Err(AgentProviderError::Cancelled);
                }
                Err(err) => {
                    last_err = format!("{path}: {err}");
                }
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

/// Polls OpenCode v2 `plugin.list` (`GET /plugin`) until warmup completes.
///
/// Uses `poll_interval` (`50ms`), `per_call_timeout` (`5s`), and `total_timeout` (`30s`).
/// Returns the parsed plugin list once `2xx` is received and no plugin reports pending/warming state.
pub async fn wait_for_plugin_warmup(
    base_url: &str,
    poll_interval: Duration,
    per_call_timeout: Duration,
    total_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Value, AgentProviderError> {
    wait_for_plugin_warmup_with_opts(
        base_url,
        None,
        "",
        None,
        poll_interval,
        per_call_timeout,
        total_timeout,
        cancel,
    )
    .await
}

pub(crate) fn encode_directory_query(directory: Option<&str>) -> String {
    let Some(dir) = directory.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let encoded: String = url::form_urlencoded::byte_serialize(dir.as_bytes()).collect();
    format!("?directory={encoded}")
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_plugin_warmup_with_opts(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    directory: Option<&str>,
    poll_interval: Duration,
    per_call_timeout: Duration,
    total_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Value, AgentProviderError> {
    let deadline = Instant::now() + total_timeout;
    let query = if api_prefix == "/api" {
        encode_directory_query(directory)
    } else {
        String::new()
    };
    let url = join_url(base_url, &format!("{api_prefix}/plugin{query}"));
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let mut last_err = String::from("plugin warmup pending");

    loop {
        if cancel.is_cancelled() {
            return Err(AgentProviderError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AgentProviderError::Other {
                code: "opencode_plugin_warmup_timeout",
                message: format!(
                    "OpenCode v2 plugin.list warmup timed out after {}ms: {last_err}",
                    total_timeout.as_millis()
                ),
            });
        }
        let call_timeout = remaining.min(per_call_timeout);
        match get_http(&url, &headers, call_timeout, cancel).await {
            Ok(resp) if resp.is_success() => {
                let body = resp.json().unwrap_or(Value::Null);
                if is_plugin_list_ready(&body) {
                    return Ok(body);
                }
                last_err = "plugin list reports warmup still in progress".to_owned();
            }
            Ok(resp) if resp.status == 503 || resp.status == 425 => {
                last_err = format!("HTTP {} (warming up)", resp.status);
            }
            Ok(resp) => {
                last_err = format!("HTTP {}", resp.status);
            }
            Err(crate::providers::opencode::http_client::HttpClientError::Cancelled) => {
                return Err(AgentProviderError::Cancelled);
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
        let sleep_for = remaining.min(poll_interval);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(sleep_for) => {}
        }
    }
}

fn has_warming_plugin_status(list: &[Value]) -> bool {
    list.iter().any(|item| {
        item.get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| {
                matches!(
                    status.to_ascii_lowercase().as_str(),
                    "warming" | "loading" | "initializing" | "pending"
                )
            })
    })
}

fn is_plugin_list_ready(body: &Value) -> bool {
    if let Some(ready) = body.get("ready").and_then(Value::as_bool) {
        if !ready {
            return false;
        }
        let items = body
            .get("plugins")
            .and_then(Value::as_array)
            .or_else(|| body.get("data").and_then(Value::as_array));
        return !items.is_some_and(|list| has_warming_plugin_status(list));
    }
    if let Some(list) = body.get("data").and_then(Value::as_array) {
        return !list.is_empty() && !has_warming_plugin_status(list);
    }
    if let Some(list) = body.as_array() {
        return !list.is_empty() && !has_warming_plugin_status(list);
    }
    if let Some(list) = body.get("plugins").and_then(Value::as_array) {
        return !list.is_empty() && !has_warming_plugin_status(list);
    }
    true
}

fn pick_ephemeral_loopback_port() -> Result<u16, AgentProviderError> {
    let listener =
        StdTcpListener::bind("127.0.0.1:0").map_err(|err| AgentProviderError::Other {
            code: "opencode_port_alloc_failed",
            message: format!("Failed to allocate ephemeral loopback port: {err}"),
        })?;
    let port = listener
        .local_addr()
        .map_err(|err| AgentProviderError::Other {
            code: "opencode_port_alloc_failed",
            message: format!("Failed to inspect ephemeral loopback port: {err}"),
        })?
        .port();
    drop(listener);
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_dummy_child() -> Child {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = TokioCommand::new("cmd.exe");
            c.args(["/C", "ping -n 10 127.0.0.1 >nul"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = TokioCommand::new("sleep");
            c.arg("10");
            c
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy sleeper")
    }

    #[tokio::test]
    async fn wait_for_health_retries_transient_probe_and_fails_fast_on_unsupported() {
        // 1. Transient 503 on first call, valid v2.0.29 on second call -> retries and succeeds.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                let (status, body) = if n < 3 {
                    ("503 Service Unavailable", "{}")
                } else {
                    ("200 OK", r#"{"version":"2.0.29"}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                if n >= 3 {
                    break;
                }
            }
        });

        let mut child = spawn_dummy_child().await;
        let policy = wait_for_health_and_version(
            &format!("http://{addr}"),
            Duration::from_secs(5),
            &CancellationToken::new(),
            &mut child,
        )
        .await
        .expect("should retry transient probe errors and succeed");
        assert_eq!(policy.version.triplet(), "2.0.29");
        assert!(hits.load(Ordering::SeqCst) >= 4);
        let _ = child.kill().await;
        let _ = child.wait().await;
        let _ = srv.await;

        // 2. Genuine unsupported version (2.0.9) fails fast on first hit without retrying.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.expect("bind2");
        let addr2 = listener2.local_addr().expect("addr2");
        let hits2 = Arc::new(AtomicUsize::new(0));
        let hits2_srv = Arc::clone(&hits2);
        let srv2 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener2.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                hits2_srv.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"version":"2.0.9"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let mut child2 = spawn_dummy_child().await;
        let err = wait_for_health_and_version(
            &format!("http://{addr2}"),
            Duration::from_secs(5),
            &CancellationToken::new(),
            &mut child2,
        )
        .await
        .expect_err("unsupported version must fail fast");
        assert_eq!(err.code(), ERR_OPENCODE_VERSION_UNSUPPORTED);
        assert_eq!(hits2.load(Ordering::SeqCst), 1);
        let _ = child2.kill().await;
        let _ = child2.wait().await;
        let _ = srv2.await;
    }
}

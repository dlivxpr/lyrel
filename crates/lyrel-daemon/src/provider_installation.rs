//! CLI installation inspection, update checking, and mutually-exclusive update execution:
//! - `inspect`: `20s` timeout / `30s` cache
//! - `checkForUpdates`: `25s` timeout / `1h` cache
//! - `update`: per-provider mutex, `64 KiB` streaming output cap, cancelled ONLY on daemon stop,
//!   and `shell: false` on all platforms (including Windows).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_util::sync::CancellationToken;

use crate::agent_types::{
    AgentProviderError, BoxFuture, ProviderInstallationHooks, ProviderInstallationInfo,
    ProviderUpdateCheckResult, ProviderUpdateOutcome, ProviderUpdateOutputChunk,
};
use crate::provider_snapshots::ProviderSnapshotManager;

/// Timeout for `inspect` (`20s`).
pub const INSPECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Cache TTL for `inspect` (`30s`).
pub const INSPECT_CACHE_TTL: Duration = Duration::from_secs(30);
/// Timeout for `checkForUpdates` (`25s`).
pub const CHECK_UPDATES_TIMEOUT: Duration = Duration::from_secs(25);
/// Cache TTL for `checkForUpdates` (`1h`).
pub const CHECK_UPDATES_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
/// Hard cap on accumulated streaming update output (`64 KiB`).
pub const UPDATE_OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// Progress/clear event broadcast to `provider.installation.update.subscribe.request` listeners.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProviderUpdateEvent {
    #[serde(rename_all = "camelCase")]
    Progress {
        provider: String,
        stream: String,
        text: String,
        bytes_total: usize,
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Cleared {
        provider: String,
        outcome: ProviderUpdateOutcome,
    },
}

struct CachedValue<T> {
    value: T,
    cached_at: Instant,
}

/// Manages cached CLI lifecycle calls and mutually-exclusive updates across all providers.
pub struct ProviderInstallationService {
    snapshots: Arc<ProviderSnapshotManager>,
    inspect_timeout: Duration,
    inspect_cache_ttl: Duration,
    check_timeout: Duration,
    check_cache_ttl: Duration,
    inspect_cache: Mutex<HashMap<String, CachedValue<ProviderInstallationInfo>>>,
    check_cache: Mutex<HashMap<String, CachedValue<ProviderUpdateCheckResult>>>,
    update_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    daemon_shutdown: CancellationToken,
    events_tx: broadcast::Sender<ProviderUpdateEvent>,
}

impl ProviderInstallationService {
    pub fn new(
        snapshots: Arc<ProviderSnapshotManager>,
        daemon_shutdown: CancellationToken,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(1_024);
        Self {
            snapshots,
            inspect_timeout: INSPECT_TIMEOUT,
            inspect_cache_ttl: INSPECT_CACHE_TTL,
            check_timeout: CHECK_UPDATES_TIMEOUT,
            check_cache_ttl: CHECK_UPDATES_CACHE_TTL,
            inspect_cache: Mutex::new(HashMap::new()),
            check_cache: Mutex::new(HashMap::new()),
            update_locks: Mutex::new(HashMap::new()),
            daemon_shutdown,
            events_tx,
        }
    }

    /// Overrides timeouts/TTLs (intended for deterministic fast tests).
    pub fn with_timings(
        mut self,
        inspect_timeout: Duration,
        inspect_cache_ttl: Duration,
        check_timeout: Duration,
        check_cache_ttl: Duration,
    ) -> Self {
        self.inspect_timeout = inspect_timeout;
        self.inspect_cache_ttl = inspect_cache_ttl;
        self.check_timeout = check_timeout;
        self.check_cache_ttl = check_cache_ttl;
        self
    }

    /// Subscribes to live update progress and completion events.
    pub fn subscribe(&self) -> broadcast::Receiver<ProviderUpdateEvent> {
        self.events_tx.subscribe()
    }

    /// Inspects CLI installation status with `20s` timeout and `30s` cache.
    pub async fn inspect(
        &self,
        provider_id: &str,
        refresh: bool,
    ) -> Result<ProviderInstallationInfo, AgentProviderError> {
        if !refresh
            && let Some(cached) = self
                .inspect_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(provider_id)
                .filter(|c| c.cached_at.elapsed() < self.inspect_cache_ttl)
                .map(|c| c.value.clone())
        {
            return Ok(cached);
        }

        let hooks = self.resolve_hooks(provider_id)?;
        let cancel = self.daemon_shutdown.child_token();
        let res = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(self.inspect_timeout) => {
                cancel.cancel();
                Err(AgentProviderError::Other {
                    code: "provider_inspect_timeout",
                    message: format!("Provider '{provider_id}' inspect timed out"),
                })
            }
            out = hooks.inspect(cancel.clone()) => out,
        }?;

        self.inspect_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                provider_id.to_owned(),
                CachedValue {
                    value: res.clone(),
                    cached_at: Instant::now(),
                },
            );
        Ok(res)
    }

    /// Checks whether updates are available with `25s` timeout and `1h` cache.
    pub async fn check_for_updates(
        &self,
        provider_id: &str,
        refresh: bool,
    ) -> Result<ProviderUpdateCheckResult, AgentProviderError> {
        if !refresh
            && let Some(cached) = self
                .check_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(provider_id)
                .filter(|c| c.cached_at.elapsed() < self.check_cache_ttl)
                .map(|c| c.value.clone())
        {
            return Ok(cached);
        }

        let hooks = self.resolve_hooks(provider_id)?;
        let cancel = self.daemon_shutdown.child_token();
        let res = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(self.check_timeout) => {
                cancel.cancel();
                Err(AgentProviderError::Other {
                    code: "provider_check_updates_timeout",
                    message: format!("Provider '{provider_id}' update check timed out"),
                })
            }
            out = hooks.check_for_updates(cancel.clone()) => out,
        }?;

        self.check_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                provider_id.to_owned(),
                CachedValue {
                    value: res.clone(),
                    cached_at: Instant::now(),
                },
            );
        Ok(res)
    }

    /// Runs a mutually-exclusive provider CLI update with `64 KiB` output cap.
    ///
    /// Cancellation is bound strictly to `daemon_shutdown` — client WebSocket disconnects
    /// never abort an in-progress update.
    pub async fn update(
        &self,
        provider_id: &str,
    ) -> Result<ProviderUpdateOutcome, AgentProviderError> {
        let hooks = self.resolve_hooks(provider_id)?;
        let provider_lock = self.provider_update_lock(provider_id);
        let Ok(_guard) = provider_lock.try_lock() else {
            return Err(AgentProviderError::Other {
                code: "provider_update_in_progress",
                message: format!("An update for provider '{provider_id}' is already running"),
            });
        };

        let tx = self.events_tx.clone();
        let pid_owned = provider_id.to_owned();
        let cap_state = Arc::new(Mutex::new((0usize, false)));
        let cap_state_cb = Arc::clone(&cap_state);
        let on_output: Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync> =
            Arc::new(move |chunk| {
                let (bytes_total, truncated) = {
                    let mut guard = cap_state_cb.lock().unwrap_or_else(|e| e.into_inner());
                    guard.0 = chunk.bytes_total.min(UPDATE_OUTPUT_MAX_BYTES);
                    guard.1 = guard.1 || chunk.truncated;
                    *guard
                };
                let _ = tx.send(ProviderUpdateEvent::Progress {
                    provider: pid_owned.clone(),
                    stream: chunk.stream,
                    text: chunk.text,
                    bytes_total,
                    truncated,
                });
            });

        // Bound strictly to daemon shutdown token (never caller connection lifetime).
        let cancel = self.daemon_shutdown.child_token();
        let mut outcome = hooks.update(on_output, cancel).await?;
        if outcome.output.len() > UPDATE_OUTPUT_MAX_BYTES {
            let mut end = UPDATE_OUTPUT_MAX_BYTES;
            while end > 0 && !outcome.output.is_char_boundary(end) {
                end -= 1;
            }
            outcome.output.truncate(end);
            outcome.truncated = true;
        }

        // Invalidate inspect/check caches after an update completes.
        self.inspect_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id);
        self.check_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id);

        let _ = self.events_tx.send(ProviderUpdateEvent::Cleared {
            provider: provider_id.to_owned(),
            outcome: outcome.clone(),
        });
        Ok(outcome)
    }

    fn resolve_hooks(
        &self,
        provider_id: &str,
    ) -> Result<Arc<dyn ProviderInstallationHooks>, AgentProviderError> {
        let provider = self
            .snapshots
            .get_provider(provider_id)
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        provider
            .installation()
            .ok_or_else(|| AgentProviderError::Unsupported {
                provider: provider_id.to_owned(),
                message: "Provider does not expose CLI installation hooks".to_owned(),
            })
    }

    fn provider_update_lock(&self, provider_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.update_locks.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(provider_id.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }
}

/// Reusable `shell: false` CLI runner implementing [`ProviderInstallationHooks`].
pub struct CliProviderInstallationHooks {
    pub provider: String,
    pub binary: String,
    pub inspect_args: Vec<String>,
    pub check_updates_args: Vec<String>,
    pub update_args: Vec<String>,
    pub install_method: Option<String>,
}

impl CliProviderInstallationHooks {
    /// Spawns `self.binary` with `args` strictly using `shell: false`, capturing bounded output
    /// (`max_bytes`) and cancelling only when `cancel` fires.
    pub async fn run_command(
        &self,
        args: &[String],
        max_bytes: usize,
        on_output: Option<Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync>>,
        cancel: CancellationToken,
    ) -> Result<(Option<i32>, String, bool, bool, u64), AgentProviderError> {
        let started = Instant::now();
        let mut cmd = Command::new(&self.binary);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| AgentProviderError::Other {
            code: "provider_cli_spawn_failed",
            message: format!("Failed to spawn '{}': {err}", self.binary),
        })?;
        // Ensure child + any Windows Scoop/Node/Bun wrapper descendants are terminated
        // immediately on cancellation, timeout drop, or daemon exit.
        let mut helper_job = child
            .id()
            .and_then(crate::managed_processes::HelperJobObject::attach);

        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let mut buf = Vec::with_capacity(max_bytes.min(8192));
        let mut truncated = false;
        let mut out_chunk = [0u8; 4096];
        let mut err_chunk = [0u8; 4096];
        let mut stdout_done = stdout.is_none();
        let mut stderr_done = stderr.is_none();
        let mut cancelled = false;

        let exit_status = loop {
            if stdout_done && stderr_done {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        cancelled = true;
                        let _ = child.kill().await;
                        if let Some(job) = helper_job.take() {
                            job.terminate_and_close();
                        }
                        break child.wait().await.ok();
                    }
                    res = child.wait() => break res.ok(),
                }
            } else {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        cancelled = true;
                        let _ = child.kill().await;
                        if let Some(job) = helper_job.take() {
                            job.terminate_and_close();
                        }
                        break child.wait().await.ok();
                    }
                    res = async {
                        match stdout.as_mut() {
                            Some(s) => s.read(&mut out_chunk).await,
                            None => std::future::pending().await,
                        }
                    }, if !stdout_done => {
                        match res {
                            Ok(0) | Err(_) => stdout_done = true,
                            Ok(n) => {
                                append_capped(&mut buf, &mut truncated, &out_chunk[..n], max_bytes, "stdout", on_output.as_deref());
                            }
                        }
                    }
                    res = async {
                        match stderr.as_mut() {
                            Some(s) => s.read(&mut err_chunk).await,
                            None => std::future::pending().await,
                        }
                    }, if !stderr_done => {
                        match res {
                            Ok(0) | Err(_) => stderr_done = true,
                            Ok(n) => {
                                append_capped(&mut buf, &mut truncated, &err_chunk[..n], max_bytes, "stderr", on_output.as_deref());
                            }
                        }
                    }
                }
            }
        };

        let output = String::from_utf8_lossy(&buf).into_owned();
        let exit_code = exit_status.and_then(|s| s.code());
        let duration_ms = started.elapsed().as_millis() as u64;
        Ok((exit_code, output, truncated, cancelled, duration_ms))
    }
}

fn append_capped(
    buf: &mut Vec<u8>,
    truncated: &mut bool,
    incoming: &[u8],
    max_bytes: usize,
    stream: &str,
    on_output: Option<&(dyn Fn(ProviderUpdateOutputChunk) + Send + Sync)>,
) {
    let remaining = max_bytes.saturating_sub(buf.len());
    let take = remaining.min(incoming.len());
    if take > 0 {
        buf.extend_from_slice(&incoming[..take]);
    }
    if incoming.len() > take {
        *truncated = true;
    }
    if let Some(cb) = on_output
        && (take > 0 || *truncated)
    {
        cb(ProviderUpdateOutputChunk {
            stream: stream.to_owned(),
            text: String::from_utf8_lossy(&incoming[..take]).into_owned(),
            bytes_total: buf.len(),
            truncated: *truncated,
        });
    }
}

impl ProviderInstallationHooks for CliProviderInstallationHooks {
    fn inspect(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderInstallationInfo, AgentProviderError>> {
        let provider = self.provider.clone();
        let binary = self.binary.clone();
        let install_method = self.install_method.clone();
        let args = self.inspect_args.clone();
        Box::pin(async move {
            let binary_path = crate::agent_types::resolve_binary_on_path(&binary)
                .map(|p| p.to_string_lossy().into_owned());
            if binary_path.is_none() {
                return Ok(ProviderInstallationInfo {
                    provider,
                    installed: false,
                    binary_path: None,
                    version: None,
                    install_method,
                    latest_version: None,
                    details: Default::default(),
                });
            }
            let (code, output, _truncated, cancelled, _ms) = self
                .run_command(&args, UPDATE_OUTPUT_MAX_BYTES, None, cancel)
                .await?;
            if cancelled {
                return Err(AgentProviderError::Cancelled);
            }
            let version = output
                .lines()
                .next()
                .map(|l| l.trim().to_owned())
                .filter(|s| !s.is_empty());
            Ok(ProviderInstallationInfo {
                provider,
                installed: code == Some(0),
                binary_path,
                version,
                install_method,
                latest_version: None,
                details: Default::default(),
            })
        })
    }

    fn check_for_updates(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateCheckResult, AgentProviderError>> {
        let provider = self.provider.clone();
        let args = self.check_updates_args.clone();
        Box::pin(async move {
            let (code, output, _truncated, cancelled, _ms) = self
                .run_command(&args, UPDATE_OUTPUT_MAX_BYTES, None, cancel)
                .await?;
            if cancelled {
                return Err(AgentProviderError::Cancelled);
            }
            let latest = output
                .lines()
                .next()
                .map(|l| l.trim().to_owned())
                .filter(|s| !s.is_empty());
            Ok(ProviderUpdateCheckResult {
                provider,
                current_version: None,
                latest_version: latest.clone(),
                update_available: code == Some(0) && latest.is_some(),
                details: Default::default(),
            })
        })
    }

    fn update(
        &self,
        on_output: Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateOutcome, AgentProviderError>> {
        let provider = self.provider.clone();
        let args = self.update_args.clone();
        Box::pin(async move {
            let (exit_code, output, truncated, cancelled, duration_ms) = self
                .run_command(&args, UPDATE_OUTPUT_MAX_BYTES, Some(on_output), cancel)
                .await?;
            let success = !cancelled && exit_code == Some(0);
            let error = if cancelled {
                Some("Update cancelled because daemon is stopping".to_owned())
            } else if !success {
                Some(format!("Update exited with code {exit_code:?}"))
            } else {
                None
            };
            Ok(ProviderUpdateOutcome {
                provider,
                success,
                exit_code,
                output,
                truncated,
                cancelled,
                duration_ms,
                error,
            })
        })
    }
}

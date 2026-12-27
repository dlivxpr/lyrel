//! Built-in read-only provider-embedded **Usage source** for `muse`.
//!
//! Groups accounts by hashing the resolved `$XDG_CONFIG_HOME/muse` directory (default
//! `~/.config/muse`) since MSP does not expose a stable account ID. Uses an injectable
//! active-session reader when registered, otherwise spawns an ephemeral `<binary> serve`
//! process speaking read-only JSON-RPC `usage/read` with `shell: false`, strict timeout,
//! output cap, and clean kill on exit/timeout.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageDetail, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Default timeout for ephemeral `muse serve` MSP `usage/read` calls (`10s`).
pub const MUSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum stdout bytes read from an ephemeral `muse serve` process (`1 MiB`).
pub const MUSE_MAX_STDOUT_BYTES: usize = 1024 * 1024;

/// Optional active-session reader hook allowing callers to reuse a live MSP session
/// instead of spawning an ephemeral `muse serve` child process.
pub trait MuseSessionUsageReader: Send + Sync {
    /// Invokes read-only MSP `usage/read` and returns the raw JSON result object.
    fn read_usage<'a>(&'a self) -> UsageFuture<'a, Result<Value, String>>;
}

/// Read-only Muse usage adapter.
#[derive(Default)]
pub struct MuseUsageSource {
    reader: Option<Arc<dyn MuseSessionUsageReader>>,
}

impl MuseUsageSource {
    /// Creates a `MuseUsageSource` that spawns an ephemeral `muse serve` CLI for `usage/read`.
    pub fn new() -> Self {
        Self { reader: None }
    }

    /// Creates a `MuseUsageSource` backed by an injectable active-session reader.
    pub fn with_reader(reader: Arc<dyn MuseSessionUsageReader>) -> Self {
        Self {
            reader: Some(reader),
        }
    }
}

impl UsageSource for MuseUsageSource {
    fn id(&self) -> &'static str {
        "muse"
    }

    fn label(&self) -> &'static str {
        "Muse"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["muse", "muse-code"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let binary = resolve_muse_binary(scope);
        if self.reader.is_none() && binary.is_none() {
            return result;
        }

        let muse_dir = scope
            .config_home()
            .map(|c| c.join("muse"))
            .unwrap_or_else(|| PathBuf::from(".config/muse"));
        let account_hash = sha256_hex_prefix(muse_dir.to_string_lossy().as_bytes(), 8);
        let account_key = format!("muse:{account_hash}");

        let mut credentials = BTreeMap::new();
        if let Some(bin) = binary {
            credentials.insert(
                "binary".to_owned(),
                UsageSecret::new(bin.to_string_lossy().into_owned()),
            );
        }

        result.accounts.push(UsageAccountRef {
            account_key: account_key.clone(),
            label: Some("Muse".to_owned()),
            locator_key: account_key,
            credentials,
        });
        result
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        let reader = self.reader.clone();
        Box::pin(async move {
            let payload = if let Some(r) = reader {
                match r.read_usage().await {
                    Ok(v) => v,
                    Err(msg) => {
                        return UsageReport::Error {
                            error: redact_secrets(&msg, &[]),
                            retry_at: None,
                        };
                    }
                }
            } else {
                let binary = ctx
                    .cli_override("muse")
                    .map(PathBuf::from)
                    .or_else(|| account.secret("binary").map(PathBuf::from))
                    .unwrap_or_else(|| PathBuf::from("muse"));
                match run_muse_usage_read(&binary, MUSE_TIMEOUT, MUSE_MAX_STDOUT_BYTES).await {
                    Ok(v) => v,
                    Err(msg) => {
                        return UsageReport::Error {
                            error: redact_secrets(&msg, &[]),
                            retry_at: None,
                        };
                    }
                }
            };

            match parse_muse_usage(&payload, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Muse reported no active usage data.".to_owned(),
                    },
                },
            }
        })
    }
}

fn resolve_muse_binary(scope: &UsageDiscoveryScope) -> Option<PathBuf> {
    if let Some(bin) = scope.cli_override("muse") {
        return Some(bin.to_path_buf());
    }
    let path_var = scope.path_env.as_deref()?;
    let name = if cfg!(windows) { "muse.exe" } else { "muse" };
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Spawns ephemeral `<binary> serve`, sends JSON-RPC `usage/read`, and kills the child cleanly.
pub async fn run_muse_usage_read(
    binary: &Path,
    timeout: Duration,
    max_stdout: usize,
) -> Result<Value, String> {
    let mut cmd = Command::new(binary);
    cmd.arg("serve")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|_| "Failed to spawn Muse CLI.".to_owned())?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to open Muse stdin.".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture Muse stdout.".to_owned())?;

    let rpc_req = r#"{"jsonrpc":"2.0","id":1,"method":"usage/read","params":{}}"#.to_owned() + "\n";

    let exchange = async {
        stdin
            .write_all(rpc_req.as_bytes())
            .await
            .map_err(|_| "Failed writing Muse usage/read request.".to_owned())?;
        stdin
            .flush()
            .await
            .map_err(|_| "Failed flushing Muse usage/read request.".to_owned())?;
        // Keep `stdin` open until the response line arrives (or timeout/kill) so stdio
        // JSON-RPC servers do not treat early EOF as client disconnect.

        let mut reader = BufReader::new(stdout);
        let mut total_bytes = 0usize;
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|_| "Failed reading Muse stdout.".to_owned())?;
            if n == 0 {
                return Err("Muse closed stdout before responding to usage/read.".to_owned());
            }
            total_bytes = total_bytes.saturating_add(n);
            if total_bytes > max_stdout {
                return Err("Muse stdout exceeded 1 MiB limit.".to_owned());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if msg.get("id").and_then(Value::as_u64) != Some(1) {
                continue;
            }
            if let Some(err) = msg.get("error") {
                let text = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Muse usage/read returned an RPC error.");
                return Err(text.to_owned());
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    };

    let result = tokio::time::timeout(timeout, exchange).await;
    // Always terminate ephemeral child cleanly after the single read-only query.
    let _ = child.kill().await;
    let _ = child.wait().await;

    match result {
        Ok(res) => res,
        Err(_) => Err(format!(
            "Muse usage/read timed out after {}s.",
            timeout.as_secs()
        )),
    }
}

fn parse_muse_usage(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let usage = payload.get("usage")?.as_object()?;
    let plan_label = usage
        .get("tier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut windows = Vec::new();
    if let Some(win) = usage.get("window").and_then(Value::as_object)
        && let Some(pct) = win.get("usedPercent").and_then(Value::as_f64)
    {
        let used_pct = pct.clamp(0.0, 100.0);
        let duration_seconds = win
            .get("windowDurationMins")
            .and_then(Value::as_u64)
            .map(|m| m.saturating_mul(60));
        let resets_at = win
            .get("resetsAtMs")
            .and_then(Value::as_i64)
            .filter(|t| *t > 0)
            .map(format_iso_ms);
        windows.push(ProviderUsageWindow {
            id: "window".to_owned(),
            label: "Window".to_owned(),
            short_label: None,
            summary: Some(true),
            used_pct: Some(used_pct),
            remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
            resets_at,
            duration_seconds,
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(tone_for_used_pct(used_pct)),
        });
    }

    if let Some(weekly) = usage.get("weekly").and_then(Value::as_object)
        && let Some(pct) = weekly.get("usedPercent").and_then(Value::as_f64)
    {
        let used_pct = pct.clamp(0.0, 100.0);
        let resets_at = weekly
            .get("resetsAtMs")
            .and_then(Value::as_i64)
            .filter(|t| *t > 0)
            .map(format_iso_ms);
        windows.push(ProviderUsageWindow {
            id: "weekly".to_owned(),
            label: "Weekly".to_owned(),
            short_label: Some("wk".to_owned()),
            summary: Some(true),
            used_pct: Some(used_pct),
            remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
            resets_at,
            duration_seconds: Some(7 * 86_400),
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(tone_for_used_pct(used_pct)),
        });
    }

    if windows.is_empty() && plan_label.is_none() {
        return None;
    }

    let mut details = Vec::new();
    let observed_at = usage
        .get("observedAtMs")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .map(format_iso_ms);
    if let Some(obs) = &observed_at {
        details.push(ProviderUsageDetail {
            id: "observed".to_owned(),
            label: "Observed".to_owned(),
            value: obs.clone(),
            tone: None,
        });
    }

    Some(AvailableUsageReport {
        plan_label,
        observed_at: observed_at.or_else(|| Some(format_iso_ms(now_ms))),
        windows,
        balances: None,
        details: (!details.is_empty()).then_some(details),
    })
}

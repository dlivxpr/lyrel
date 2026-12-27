//! Built-in read-only **Usage source** for `omp` (subprocess `omp usage --json`).
//!
//! Enforces strict safety caps: `shell: false`, `NO_COLOR=1`, `10s` timeout,
//! `4 MiB` stdout cap, `256 KiB` stderr cap, and clean process termination on timeout or overflow.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageDetail, ProviderUsageUnit,
    ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSource, format_iso_ms, redact_secrets, tone_for_used_pct,
};

/// Subprocess execution timeout for `omp usage --json` (`10s`).
pub const OMP_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum stdout bytes accepted from `omp usage --json` (`4 MiB`).
pub const OMP_MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum stderr bytes accepted from `omp usage --json` (`256 KiB`).
pub const OMP_MAX_STDERR_BYTES: usize = 256 * 1024;

/// Read-only OMP CLI usage adapter.
pub struct OmpUsageSource;

impl UsageSource for OmpUsageSource {
    fn id(&self) -> &'static str {
        "omp"
    }

    fn label(&self) -> &'static str {
        "OMP"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["omp"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if let Some(bin) = resolve_omp_binary(scope) {
            result.accounts.push(UsageAccountRef::with_token(
                "omp-cli",
                Some("OMP CLI".to_owned()),
                "omp-cli",
                bin.to_string_lossy().into_owned(),
            ));
        }
        result
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            let binary = ctx
                .cli_override("omp")
                .map(PathBuf::from)
                .or_else(|| account.secret("token").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("omp"));

            match run_omp_usage(
                &binary,
                OMP_TIMEOUT,
                OMP_MAX_STDOUT_BYTES,
                OMP_MAX_STDERR_BYTES,
            )
            .await
            {
                Ok(json) => parse_omp_payload(&json, ctx.now_ms),
                Err(msg) => UsageReport::Error {
                    error: redact_secrets(&msg, &[]),
                    retry_at: None,
                },
            }
        })
    }
}

fn resolve_omp_binary(scope: &UsageDiscoveryScope) -> Option<PathBuf> {
    if let Some(override_bin) = scope.cli_override("omp") {
        return Some(override_bin.to_path_buf());
    }
    let path_var = scope.path_env.as_deref()?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(if cfg!(windows) { "omp.exe" } else { "omp" });
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .await
            .map_err(|_| "stream read failed")?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > cap {
            return Err("output exceeded limit");
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Runs `omp usage --json` with strict `shell: false`, timeout, and stdout/stderr caps.
pub async fn run_omp_usage(
    binary: &std::path::Path,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<Value, String> {
    let mut cmd = Command::new(binary);
    cmd.args(["usage", "--json"])
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|_| "Failed to spawn omp CLI.".to_owned())?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture omp stdout.".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture omp stderr.".to_owned())?;

    let out_fut = read_capped(stdout, max_stdout);
    let err_fut = read_capped(stderr, max_stderr);
    tokio::pin!(out_fut);
    tokio::pin!(err_fut);

    let run_fut = async {
        let mut out_bytes = None;
        let mut err_bytes = None;
        loop {
            tokio::select! {
                res = &mut out_fut, if out_bytes.is_none() => {
                    match res {
                        Ok(b) => out_bytes = Some(b),
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err("omp usage stdout exceeded 4 MiB limit.".to_owned());
                        }
                    }
                }
                res = &mut err_fut, if err_bytes.is_none() => {
                    match res {
                        Ok(b) => err_bytes = Some(b),
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err("omp usage stderr exceeded 256 KiB limit.".to_owned());
                        }
                    }
                }
                else => break,
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Failed waiting on omp CLI.".to_owned())?;
        Ok::<_, String>((
            status,
            out_bytes.unwrap_or_default(),
            err_bytes.unwrap_or_default(),
        ))
    };

    let (status, stdout_bytes, stderr_bytes) = match tokio::time::timeout(timeout, run_fut).await {
        Ok(res) => res?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(format!("omp usage timed out after {}s.", timeout.as_secs()));
        }
    };

    if !status.success() {
        let stderr_note = String::from_utf8_lossy(&stderr_bytes);
        let redacted = redact_secrets(stderr_note.trim(), &[]);
        let _ = redacted;
        return Err(format!(
            "omp usage exited with status {}.",
            status.code().unwrap_or(-1)
        ));
    }

    serde_json::from_slice(&stdout_bytes).map_err(|_| "omp usage returned invalid JSON.".to_owned())
}

fn parse_omp_payload(payload: &Value, now_ms: i64) -> UsageReport {
    let mut windows = Vec::new();
    let mut balances = Vec::new();
    let mut details = Vec::new();

    if let Some(reports) = payload.get("reports").and_then(Value::as_array) {
        for (r_idx, report) in reports.iter().enumerate() {
            let provider = report
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("omp");
            if let Some(limits) = report.get("limits").and_then(Value::as_array) {
                let any_shared = limits
                    .iter()
                    .any(|l| l.pointer("/scope/shared").and_then(Value::as_bool) == Some(true));
                for (l_idx, lim) in limits.iter().enumerate() {
                    let id = lim
                        .get("id")
                        .and_then(Value::as_str)
                        .map(|s| format!("{provider}_{s}"))
                        .unwrap_or_else(|| format!("{provider}_{r_idx}_{l_idx}"));
                    let label = lim.get("label").and_then(Value::as_str).unwrap_or(provider);
                    let shared = lim
                        .pointer("/scope/shared")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let summary = if any_shared {
                        shared
                    } else {
                        windows.len() < 2
                    };
                    let resets_at = lim
                        .pointer("/window/resetsAt")
                        .or_else(|| lim.get("resetsAt"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);

                    if let Some(amount) = lim.get("amount").and_then(Value::as_object) {
                        let used_pct = amount
                            .get("usedFraction")
                            .and_then(Value::as_f64)
                            .map(|f| (f * 100.0).clamp(0.0, 100.0))
                            .or_else(|| {
                                let used = amount.get("used").and_then(Value::as_f64)?;
                                let limit = amount.get("limit").and_then(Value::as_f64)?;
                                (limit > 0.0).then(|| (used / limit * 100.0).clamp(0.0, 100.0))
                            })
                            .or_else(|| {
                                amount
                                    .get("remainingFraction")
                                    .and_then(Value::as_f64)
                                    .map(|f| ((1.0 - f) * 100.0).clamp(0.0, 100.0))
                            });

                        if let Some(pct) = used_pct {
                            windows.push(ProviderUsageWindow {
                                id: id.clone(),
                                label: label.to_owned(),
                                short_label: lim
                                    .get("shortLabel")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                                summary: Some(summary),
                                used_pct: Some(pct),
                                remaining_pct: Some((100.0 - pct).clamp(0.0, 100.0)),
                                resets_at: resets_at.clone(),
                                duration_seconds: lim
                                    .pointer("/window/durationSeconds")
                                    .and_then(Value::as_u64),
                                runs_out_at: None,
                                shortfall_pct: None,
                                tone: Some(tone_for_used_pct(pct)),
                            });
                        }

                        if let Some(unit_str) = amount.get("unit").and_then(Value::as_str) {
                            let unit = match unit_str.to_ascii_lowercase().as_str() {
                                "usd" => Some(ProviderUsageUnit::Usd),
                                "credits" => Some(ProviderUsageUnit::Credits),
                                "requests" => Some(ProviderUsageUnit::Requests),
                                "tokens" => Some(ProviderUsageUnit::Tokens),
                                _ => None,
                            };
                            if let Some(u) = unit {
                                let used = amount.get("used").and_then(Value::as_f64);
                                let limit = amount.get("limit").and_then(Value::as_f64);
                                let remaining = amount.get("remaining").and_then(Value::as_f64);
                                if used.is_some() || limit.is_some() || remaining.is_some() {
                                    balances.push(ProviderUsageBalance {
                                        id,
                                        label: label.to_owned(),
                                        short_label: None,
                                        used,
                                        remaining,
                                        limit,
                                        unit: u,
                                        resets_at,
                                        tone: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(without) = payload
        .get("accountsWithoutUsage")
        .and_then(Value::as_array)
    {
        if windows.is_empty() && balances.is_empty() {
            if let Some(first) = without.first() {
                if let Some(status) = first.get("usageAuthRejected").and_then(Value::as_u64)
                    && matches!(status, 401 | 403)
                {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::Rejected {
                            status: status as u16,
                            refreshed_by: Some("omp".to_owned()),
                        },
                    };
                }
                if first.get("usageAuthRejected").and_then(Value::as_bool) == Some(true) {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::Rejected {
                            status: 401,
                            refreshed_by: Some("omp".to_owned()),
                        },
                    };
                }
                if let Some(exp_ms) = first.get("expires").and_then(Value::as_i64)
                    && exp_ms <= now_ms
                {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::Expired {
                            expires_at: format_iso_ms(exp_ms),
                            refreshed_by: Some("omp".to_owned()),
                        },
                    };
                }
            }
            return UsageReport::Unavailable {
                problem: UsageProblem::NoQuota {
                    detail: "OMP reported no accounts with usage data.".to_owned(),
                },
            };
        }
        details.push(ProviderUsageDetail {
            id: "accounts_without_usage".to_owned(),
            label: "Without usage".to_owned(),
            value: without.len().to_string(),
            tone: None,
        });
    }

    let observed_at = payload
        .get("generatedAt")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| Some(format_iso_ms(now_ms)));

    UsageReport::Available(AvailableUsageReport {
        plan_label: None,
        observed_at,
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: (!details.is_empty()).then_some(details),
    })
}

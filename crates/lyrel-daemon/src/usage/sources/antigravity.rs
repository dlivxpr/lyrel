//! Built-in read-only provider-embedded **Usage source** for `antigravity`.
//!
//! Strictly `UsageRefresh::Manual`: Google CLI maintainers prohibit background polling.
//! Subprocess execution enforces `shell: false`, `NO_COLOR=1`, `18s` timeout, `1 MiB` stdout cap,
//! `256 KiB` stderr cap, and clean process termination on timeout or overflow.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageWindow, UsageProblem, UsageRefresh, UsageReport,
};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Subprocess execution timeout for `<binary> -p /usage --output-format json` (`18s`).
pub const ANTIGRAVITY_TIMEOUT: Duration = Duration::from_secs(18);

/// Maximum stdout bytes accepted from Antigravity CLI (`1 MiB`).
pub const ANTIGRAVITY_MAX_STDOUT_BYTES: usize = 1024 * 1024;

/// Maximum stderr bytes accepted from Antigravity CLI (`256 KiB`).
pub const ANTIGRAVITY_MAX_STDERR_BYTES: usize = 256 * 1024;

/// Read-only Antigravity CLI usage adapter (strictly manual refresh).
pub struct AntigravityUsageSource;

impl UsageSource for AntigravityUsageSource {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn label(&self) -> &'static str {
        "Antigravity"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["antigravity", "agy"]
    }

    fn refresh_policy(&self) -> UsageRefresh {
        UsageRefresh::Manual
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let api_key_env = scope.env("GEMINI_API_KEY");
        let binary = resolve_antigravity_binary(scope);
        if binary.is_none() && api_key_env.is_none() {
            return result;
        }

        let resolved_home = scope
            .env("ANTIGRAVITY_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                scope
                    .home_dir
                    .as_ref()
                    .map(|h| h.join(".gemini").join("antigravity-cli"))
            })
            .unwrap_or_else(|| PathBuf::from(".gemini/antigravity-cli"));
        let account_hash = sha256_hex_prefix(resolved_home.to_string_lossy().as_bytes(), 8);
        let account_key = format!("antigravity:{account_hash}");

        let mut credentials = BTreeMap::new();
        if let Some(bin) = binary {
            credentials.insert(
                "binary".to_owned(),
                UsageSecret::new(bin.to_string_lossy().into_owned()),
            );
        }
        if let Some(key) = api_key_env {
            credentials.insert("api_key_mode".to_owned(), UsageSecret::new("true"));
            credentials.insert("api_key_secret".to_owned(), UsageSecret::new(key));
        }

        result.accounts.push(UsageAccountRef {
            account_key: account_key.clone(),
            label: Some("Antigravity".to_owned()),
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
        Box::pin(async move {
            if account.secret("api_key_mode") == Some("true") {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Antigravity quota is only available for Google sign-in, not API key mode.".to_owned(),
                    },
                };
            }

            let binary = ctx
                .cli_override("antigravity")
                .or_else(|| ctx.cli_override("agy"))
                .map(PathBuf::from)
                .or_else(|| account.secret("binary").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("agy"));
            let secrets = account.secret_values();

            match run_antigravity_usage(
                &binary,
                ANTIGRAVITY_TIMEOUT,
                ANTIGRAVITY_MAX_STDOUT_BYTES,
                ANTIGRAVITY_MAX_STDERR_BYTES,
            )
            .await
            {
                Ok(raw_stdout) => {
                    if let Ok(json) = serde_json::from_str::<Value>(&raw_stdout) {
                        parse_antigravity_payload(&json, &raw_stdout, ctx.now_ms)
                    } else if mentions_api_key(&raw_stdout) {
                        UsageReport::Unavailable {
                            problem: UsageProblem::NoQuota {
                                detail: "Antigravity quota is unavailable in API key mode."
                                    .to_owned(),
                            },
                        }
                    } else {
                        UsageReport::Error {
                            error: "Antigravity usage returned invalid JSON.".to_owned(),
                            retry_at: None,
                        }
                    }
                }
                Err(msg) => {
                    if mentions_api_key(&msg) {
                        UsageReport::Unavailable {
                            problem: UsageProblem::NoQuota {
                                detail: "Antigravity quota is unavailable in API key mode."
                                    .to_owned(),
                            },
                        }
                    } else {
                        UsageReport::Error {
                            error: redact_secrets(&msg, &secrets),
                            retry_at: None,
                        }
                    }
                }
            }
        })
    }
}

fn resolve_antigravity_binary(scope: &UsageDiscoveryScope) -> Option<PathBuf> {
    if let Some(bin) = scope
        .cli_override("antigravity")
        .or_else(|| scope.cli_override("agy"))
    {
        return Some(bin.to_path_buf());
    }
    let path_var = scope.path_env.as_deref()?;
    let names: &[&str] = if cfg!(windows) {
        &["agy.exe", "antigravity.exe"]
    } else {
        &["agy", "antigravity"]
    };
    for dir in std::env::split_paths(path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn mentions_api_key(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("gemini_api_key")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("api key")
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

/// Runs `<binary> -p /usage --output-format json` with strict `shell: false`, timeout, and caps.
pub async fn run_antigravity_usage(
    binary: &Path,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<String, String> {
    let mut cmd = Command::new(binary);
    cmd.args(["-p", "/usage", "--output-format", "json"])
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|_| "Failed to spawn Antigravity CLI.".to_owned())?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture Antigravity stdout.".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture Antigravity stderr.".to_owned())?;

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
                            return Err("Antigravity usage stdout exceeded 1 MiB limit.".to_owned());
                        }
                    }
                }
                res = &mut err_fut, if err_bytes.is_none() => {
                    match res {
                        Ok(b) => err_bytes = Some(b),
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err("Antigravity usage stderr exceeded 256 KiB limit.".to_owned());
                        }
                    }
                }
                else => break,
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Failed waiting on Antigravity CLI.".to_owned())?;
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
            return Err(format!(
                "Antigravity usage timed out after {}s.",
                timeout.as_secs()
            ));
        }
    };

    let stdout_str = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr_str = String::from_utf8_lossy(&stderr_bytes).into_owned();
    if !status.success() {
        if mentions_api_key(&stderr_str) || mentions_api_key(&stdout_str) {
            return Err("GEMINI_API_KEY mode does not expose usage quota.".to_owned());
        }
        return Err(format!(
            "Antigravity usage exited with status {}.",
            status.code().unwrap_or(-1)
        ));
    }

    Ok(stdout_str)
}

fn bucket_sort_rank(window_hint: &str) -> u64 {
    let lower = window_hint.trim().to_ascii_lowercase();
    if lower.contains("min") || lower.ends_with('m') {
        60
    } else if lower == "5h" || lower.contains("5-hour") || lower.contains("5 hour") {
        5 * 3_600
    } else if lower.contains("hour") || lower.ends_with('h') {
        let digits: String = lower.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u64>().unwrap_or(1) * 3_600
    } else if lower.contains("day") || lower.ends_with('d') {
        let digits: String = lower.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u64>().unwrap_or(1) * 86_400
    } else if lower.contains("week") || lower == "wk" {
        7 * 86_400
    } else if lower.contains("month") || lower == "mo" {
        30 * 86_400
    } else {
        u64::MAX
    }
}

fn parse_reset_time(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        if n <= 0 {
            return None;
        }
        let ms = if n < 1_000_000_000_000 {
            n.saturating_mul(1_000)
        } else {
            n
        };
        return Some(format_iso_ms(ms));
    }
    if let Some(f) = v.as_f64() {
        if !f.is_finite() || f <= 0.0 {
            return None;
        }
        let n = f as i64;
        let ms = if n < 1_000_000_000_000 {
            n.saturating_mul(1_000)
        } else {
            n
        };
        return Some(format_iso_ms(ms));
    }
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_antigravity_payload(payload: &Value, raw_stdout: &str, now_ms: i64) -> UsageReport {
    let mut ranked_windows: Vec<(u64, ProviderUsageWindow)> = Vec::new();
    if let Some(groups) = payload
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    {
        for group in groups {
            let group_name = group.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
                continue;
            };
            for bucket in buckets {
                if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(remaining_fraction) =
                    bucket.get("remaining_fraction").and_then(Value::as_f64)
                else {
                    continue;
                };
                let id = bucket
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("bucket")
                    .to_owned();
                let name = bucket
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if group_name.is_empty() {
                        "Quota"
                    } else {
                        group_name
                    })
                    .to_owned();
                let window_hint = bucket
                    .get("window")
                    .and_then(Value::as_str)
                    .unwrap_or(&name);
                let used_pct = ((1.0 - remaining_fraction).max(0.0) * 100.0).clamp(0.0, 100.0);
                let rank = bucket_sort_rank(window_hint);
                let duration_seconds = (rank != u64::MAX).then_some(rank);
                let short_label = match duration_seconds {
                    Some(18_000) => Some("5h".to_owned()),
                    Some(604_800) => Some("wk".to_owned()),
                    Some(2_592_000) => Some("mo".to_owned()),
                    _ => None,
                };
                let resets_at = parse_reset_time(bucket.get("reset_time"));
                ranked_windows.push((
                    rank,
                    ProviderUsageWindow {
                        id,
                        label: name,
                        short_label,
                        summary: Some(true),
                        used_pct: Some(used_pct),
                        remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
                        resets_at,
                        duration_seconds,
                        runs_out_at: None,
                        shortfall_pct: None,
                        tone: Some(tone_for_used_pct(used_pct)),
                    },
                ));
            }
        }
    }

    if ranked_windows.is_empty() {
        let detail = if mentions_api_key(raw_stdout) {
            "Antigravity quota is unavailable in API key mode."
        } else {
            "Antigravity returned no active quota buckets."
        };
        return UsageReport::Unavailable {
            problem: UsageProblem::NoQuota {
                detail: detail.to_owned(),
            },
        };
    }

    ranked_windows.sort_by_key(|(rank, w)| (*rank, w.id.clone()));
    let windows: Vec<ProviderUsageWindow> = ranked_windows.into_iter().map(|(_, w)| w).collect();

    UsageReport::Available(AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    })
}

//! Built-in read-only provider-embedded **Usage source** for `antigravity`.
//!
//! Strictly `UsageRefresh::Manual`: Google CLI maintainers prohibit background polling.
//! Aligned with Paseo `plugins/antigravity-provider/server/usage.ts`:
//! - Sets `AGY_CLI_DISABLE_AUTO_UPDATE=true` (when not explicitly overridden).
//! - Prefers `agy usage --output-format json`, falling back to
//!   `agy -p /usage --output-format json --print-timeout 20s` only when the CLI rejects `usage`.
//! - Rejects billed print turns (`num_turns > 0` or non-empty `conversation_id`).
//! - Labels windows as `"{group} · {window}"` (`Gemini · 5h`, `Gemini · Weekly`, etc.) and sorts
//!   shortest window first within each group.
//! - Subprocess execution enforces `shell: false`, `NO_COLOR=1`, `18s` timeout, `1 MiB` stdout cap,
//!   `256 KiB` stderr cap, and clean process termination on timeout or overflow.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageTone, ProviderUsageWindow, UsageProblem, UsageRefresh,
    UsageReport,
};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, resolve_cli_binary_with_fallbacks,
    sha256_hex_prefix, tone_for_used_pct,
};

/// Subprocess execution timeout for Antigravity usage queries (`18s`).
pub const ANTIGRAVITY_TIMEOUT: Duration = Duration::from_secs(18);

/// Maximum stdout bytes accepted from Antigravity CLI (`1 MiB`).
pub const ANTIGRAVITY_MAX_STDOUT_BYTES: usize = 1024 * 1024;

/// Maximum stderr bytes accepted from Antigravity CLI (`256 KiB`).
pub const ANTIGRAVITY_MAX_STDERR_BYTES: usize = 256 * 1024;

const PRINT_MODE_TURN_ERROR: &str =
    "agy -p /usage started a model turn instead of returning quota. Update Antigravity CLI.";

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
                Ok((raw_stdout, used_print_mode)) => {
                    let Some(json) = extract_usage_envelope(&raw_stdout) else {
                        return if mentions_api_key(&raw_stdout) {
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
                        };
                    };
                    if used_print_mode && did_run_model_turn(&json) {
                        return UsageReport::Error {
                            error: PRINT_MODE_TURN_ERROR.to_owned(),
                            retry_at: None,
                        };
                    }
                    parse_antigravity_payload(&json, &raw_stdout, ctx.now_ms)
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
    let names: &[&str] = if cfg!(windows) {
        &["agy.exe", "antigravity.exe"]
    } else {
        &["agy", "antigravity"]
    };
    resolve_cli_binary_with_fallbacks(scope, &["antigravity", "agy"], names)
}

fn mentions_api_key(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("gemini_api_key")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("api key")
}

fn is_unexpected_usage_arg(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("unexpected argument") && lower.contains("usage")
}

fn did_run_model_turn(payload: &Value) -> bool {
    let turns = payload
        .get("num_turns")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let conv_id = payload
        .get("conversation_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    turns > 0 || !conv_id.is_empty()
}

fn extract_usage_envelope(stdout: &str) -> Option<Value> {
    if let Ok(parsed) = serde_json::from_str::<Value>(stdout) {
        return Some(parsed);
    }
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
            && (parsed.get("status").is_some() || parsed.get("command").is_some())
        {
            return Some(parsed);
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

async fn run_agy_command(
    binary: &Path,
    args: &[&str],
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<(std::process::ExitStatus, String, String), String> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !std::env::vars().any(|(k, _)| k.eq_ignore_ascii_case("AGY_CLI_DISABLE_AUTO_UPDATE")) {
        cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    }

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
            String::from_utf8_lossy(&out_bytes.unwrap_or_default()).into_owned(),
            String::from_utf8_lossy(&err_bytes.unwrap_or_default()).into_owned(),
        ))
    };

    match tokio::time::timeout(timeout, run_fut).await {
        Ok(res) => res,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(format!(
                "Antigravity usage timed out after {}s.",
                timeout.as_secs()
            ))
        }
    }
}

/// Runs `agy usage --output-format json` first and falls back to
/// `agy -p /usage --output-format json --print-timeout 20s` only when `usage` is unsupported.
/// Returns `(raw_stdout, used_print_mode)`.
pub async fn run_antigravity_usage(
    binary: &Path,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<(String, bool), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let (status, stdout_str, stderr_str) = run_agy_command(
        binary,
        &["usage", "--output-format", "json"],
        timeout,
        max_stdout,
        max_stderr,
    )
    .await?;
    if status.success() {
        return Ok((stdout_str, false));
    }

    if is_unexpected_usage_arg(&stderr_str) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "Antigravity usage timed out after {}s.",
                timeout.as_secs()
            ));
        }
        let (fb_status, fb_stdout, fb_stderr) = run_agy_command(
            binary,
            &[
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--print-timeout",
                "20s",
            ],
            remaining,
            max_stdout,
            max_stderr,
        )
        .await?;
        if fb_status.success() {
            return Ok((fb_stdout, true));
        }
        if mentions_api_key(&fb_stderr) || mentions_api_key(&fb_stdout) {
            return Err("GEMINI_API_KEY mode does not expose usage quota.".to_owned());
        }
        return Err(format!(
            "Antigravity usage exited with status {}.",
            fb_status.code().unwrap_or(-1)
        ));
    }

    if mentions_api_key(&stderr_str) || mentions_api_key(&stdout_str) {
        return Err("GEMINI_API_KEY mode does not expose usage quota.".to_owned());
    }
    Err(format!(
        "Antigravity usage exited with status {}.",
        status.code().unwrap_or(-1)
    ))
}

fn format_group_label(name: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("models") {
        let prefix = trimmed[..pos].trim_end();
        if pos + "models".len() == lower.len() {
            return prefix.to_owned();
        }
    }
    trimmed.to_owned()
}

fn format_window_label(name: &str, window: Option<&str>) -> String {
    if window.is_some_and(|w| w.trim().eq_ignore_ascii_case("5h")) {
        return "5h".to_owned();
    }
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    for suffix in [" limit remaining", " remaining"] {
        if lower.ends_with(suffix) {
            let end = trimmed.len() - suffix.len();
            return trimmed[..end].trim_end().to_owned();
        }
    }
    trimmed.to_owned()
}

fn short_window(window: &str) -> String {
    let trimmed = window.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "weekly" => "wk".to_owned(),
        "monthly" => "mo".to_owned(),
        _ => trimmed.to_owned(),
    }
}

fn window_duration_seconds(window: Option<&str>) -> Option<u64> {
    match window?.trim().to_ascii_lowercase().as_str() {
        "5h" => Some(5 * 3_600),
        "weekly" => Some(7 * 86_400),
        _ => None,
    }
}

fn window_sort_key(window: Option<&str>) -> u64 {
    if let Some(secs) = window_duration_seconds(window) {
        return secs;
    }
    if window.is_some_and(|w| w.trim().eq_ignore_ascii_case("monthly")) {
        return 30 * 86_400;
    }
    u64::MAX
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
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s)
        && dt.timestamp_millis() <= 0
    {
        return None;
    }
    Some(s.to_owned())
}

fn parse_antigravity_payload(payload: &Value, raw_stdout: &str, now_ms: i64) -> UsageReport {
    let mut windows: Vec<ProviderUsageWindow> = Vec::new();
    if let Some(groups) = payload
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    {
        let include_group = groups.len() > 1;
        for group in groups {
            let group_name = group.get("name").and_then(Value::as_str).unwrap_or("");
            let group_label = format_group_label(group_name);
            let Some(raw_buckets) = group.get("buckets").and_then(Value::as_array) else {
                continue;
            };
            let mut buckets: Vec<&Value> = raw_buckets.iter().collect();
            buckets.sort_by_key(|b| window_sort_key(b.get("window").and_then(Value::as_str)));

            for bucket in buckets {
                let disabled = bucket.get("disabled").and_then(Value::as_bool) == Some(true);
                let remaining_fraction = bucket.get("remaining_fraction").and_then(Value::as_f64);
                if !disabled && remaining_fraction.is_none() {
                    continue;
                }
                let id = bucket
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("bucket")
                    .to_owned();
                let raw_name = bucket
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Quota");
                let window_raw = bucket.get("window").and_then(Value::as_str);
                let win_label = format_window_label(raw_name, window_raw);
                let mut label_parts = Vec::new();
                if !group_label.is_empty() {
                    label_parts.push(group_label.clone());
                }
                if !win_label.is_empty() {
                    label_parts.push(win_label);
                }
                if disabled {
                    label_parts.push("Disabled".to_owned());
                }
                let label = label_parts.join(" · ");

                let short_label = window_raw.map(|w| {
                    let period = short_window(w);
                    if include_group && !group_label.is_empty() {
                        format!("{group_label} {period}")
                    } else {
                        period
                    }
                });
                let duration_seconds = window_duration_seconds(window_raw);
                let (used_pct, remaining_pct, tone) = if disabled {
                    (None, None, ProviderUsageTone::Ok)
                } else {
                    let rem = remaining_fraction.unwrap_or(0.0);
                    let used = ((1.0 - rem).max(0.0) * 100.0).clamp(0.0, 100.0);
                    (
                        Some(used),
                        Some((100.0 - used).clamp(0.0, 100.0)),
                        tone_for_used_pct(used),
                    )
                };
                let summary =
                    !disabled && window_raw.is_some_and(|w| w.eq_ignore_ascii_case("weekly"));
                let resets_at = if disabled {
                    None
                } else {
                    parse_reset_time(bucket.get("reset_time"))
                };
                windows.push(ProviderUsageWindow {
                    id,
                    label,
                    short_label,
                    summary: Some(summary),
                    used_pct,
                    remaining_pct,
                    resets_at,
                    duration_seconds,
                    runs_out_at: None,
                    shortfall_pct: None,
                    tone: Some(tone),
                });
            }
        }
    }

    if windows.is_empty() {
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

    UsageReport::Available(AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_real_antigravity_groups_with_group_labels_and_shortest_first() {
        let payload = json!({
            "conversation_id": "",
            "status": "SUCCESS",
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.44,
                                    "reset_time": "2027-01-03T19:10:26Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.98,
                                    "reset_time": "2026-12-31T11:12:44Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 1.0
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 1.0,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });

        assert!(!did_run_model_turn(&payload));
        match parse_antigravity_payload(&payload, "", 1798700000000) {
            UsageReport::Available(avail) => {
                assert_eq!(avail.windows.len(), 4);
                assert_eq!(avail.windows[0].id, "gemini-5h");
                assert_eq!(avail.windows[0].label, "Gemini · 5h");
                assert_eq!(avail.windows[0].short_label.as_deref(), Some("Gemini 5h"));
                assert_eq!(avail.windows[0].summary, Some(false));

                assert_eq!(avail.windows[1].id, "gemini-weekly");
                assert_eq!(avail.windows[1].label, "Gemini · Weekly");
                assert_eq!(avail.windows[1].short_label.as_deref(), Some("Gemini wk"));
                assert_eq!(avail.windows[1].summary, Some(true));

                assert_eq!(avail.windows[2].id, "3p-5h");
                assert_eq!(avail.windows[2].label, "Claude and GPT · 5h");
                assert!(avail.windows[2].resets_at.is_none());

                assert_eq!(avail.windows[3].id, "3p-weekly");
                assert_eq!(avail.windows[3].label, "Claude and GPT · Weekly");
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }

    #[test]
    fn rejects_billed_print_turn_metadata() {
        let billed = json!({ "status": "SUCCESS", "conversation_id": "conv-123", "num_turns": 1 });
        assert!(did_run_model_turn(&billed));
    }
}

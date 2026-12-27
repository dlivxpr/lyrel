//! Built-in read-only **Usage source** for `opencode-go`
//! (primary `/console/api/go/status` with `3s` API-key probe timeout, fallback `/zen/go/v1/usage`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpError, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default OpenCode base URL.
pub const DEFAULT_OPENCODE_GO_BASE_URL: &str = "https://opencode.ai";

/// Short probe timeout (`3s`) for the primary Console status check when using an API key.
pub const OPENCODE_GO_KEY_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Read-only OpenCode Go usage adapter.
pub struct OpenCodeGoUsageSource;

impl UsageSource for OpenCodeGoUsageSource {
    fn id(&self) -> &'static str {
        "opencode-go"
    }

    fn label(&self) -> &'static str {
        "OpenCode Go"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["opencode-go", "opencode"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if let Some(data_home) = scope.data_home() {
            let auth_path = data_home.join("opencode").join("auth.json");
            if auth_path.exists()
                && let Some(acc) = read_opencode_go_auth(&auth_path)
            {
                result.accounts.push(acc);
            }
        }
        result
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            let Some(token) = account.secret("token") else {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Missing OpenCode Go credential.".to_owned(),
                    },
                };
            };
            let is_oauth = account.secret("kind") == Some("oauth");
            if is_oauth
                && let Some(exp_ms) = account
                    .secret("expires_at_ms")
                    .and_then(|s| s.parse::<i64>().ok())
                && exp_ms <= ctx.now_ms
            {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Expired {
                        expires_at: format_iso_ms(exp_ms),
                        refreshed_by: Some("opencode".to_owned()),
                    },
                };
            }

            let secrets = account.secret_values();
            let base = ctx.base_url("opencode-go", DEFAULT_OPENCODE_GO_BASE_URL);
            let console_url = format!("{base}/console/api/go/status");
            let probe_timeout = if is_oauth {
                DEFAULT_HTTP_TIMEOUT
            } else {
                OPENCODE_GO_KEY_PROBE_TIMEOUT
            };
            let mut primary_req = UsageHttpRequest::get(&console_url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .timeout(probe_timeout);
            if let Some(org_id) = account.secret("org_id") {
                primary_req = primary_req.header("x-org-id", org_id);
            }

            match ctx.http.send(primary_req).await {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    if let Ok(v) = resp.json::<Value>()
                        && let Some(report) = parse_console_status(&v, ctx.now_ms)
                    {
                        return UsageReport::Available(report);
                    }
                }
                Ok(resp) if resp.status == 403 && !is_oauth => {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::NoQuota {
                            detail: "Workspace key does not expose OpenCode Go quota.".to_owned(),
                        },
                    };
                }
                Ok(resp) if matches!(resp.status, 401 | 403) => {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::Rejected {
                            status: resp.status,
                            refreshed_by: Some("opencode".to_owned()),
                        },
                    };
                }
                Err(err @ UsageHttpError::RedirectRefused { .. }) => {
                    return UsageReport::Error {
                        error: err.sanitized_message(),
                        retry_at: None,
                    };
                }
                _ => {
                    // Fall through to Zen Go usage endpoint on transient/404 primary probe.
                }
            }

            // Fallback endpoint: /zen/go/v1/usage
            let fallback_url = format!("{base}/zen/go/v1/usage");
            let fallback_req = UsageHttpRequest::get(&fallback_url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .timeout(DEFAULT_HTTP_TIMEOUT);
            let resp = match ctx.http.send(fallback_req).await {
                Ok(r) => r,
                Err(err) => {
                    return UsageReport::Error {
                        error: redact_secrets(&err.sanitized_message(), &secrets),
                        retry_at: None,
                    };
                }
            };

            if matches!(resp.status, 401 | 403) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Rejected {
                        status: resp.status,
                        refreshed_by: Some("opencode".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("OpenCode Go usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }
            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "OpenCode Go usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };
            UsageReport::Available(parse_zen_usage(&payload, ctx.now_ms))
        })
    }
}

fn read_opencode_go_auth(path: &Path) -> Option<UsageAccountRef> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let entry = json.get("opencode-go")?;
    let mut credentials = BTreeMap::new();
    let token = if let Some(key) = entry
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("kind".to_owned(), UsageSecret::new("api_key"));
        key.to_owned()
    } else {
        let access = entry
            .get("access")
            .or_else(|| entry.get("accessToken"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        credentials.insert("kind".to_owned(), UsageSecret::new("oauth"));
        if let Some(exp) = entry.get("expires").and_then(Value::as_i64) {
            credentials.insert(
                "expires_at_ms".to_owned(),
                UsageSecret::new(exp.to_string()),
            );
        }
        access.to_owned()
    };

    if let Some(org_id) = entry
        .get("orgId")
        .or_else(|| entry.get("org_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("org_id".to_owned(), UsageSecret::new(org_id));
    }
    credentials.insert("token".to_owned(), UsageSecret::new(&token));

    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "opencode-go:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    Some(UsageAccountRef {
        account_key: locator.clone(),
        label: Some("OpenCode Go".to_owned()),
        locator_key: locator,
        credentials,
    })
}

fn parse_console_status(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let access = payload.get("access")?;
    let meters = access.get("meters")?.as_object()?;
    let mut windows = Vec::new();
    for (field, id, label, short_label, summary, dur) in [
        ("fiveHour", "five_hour", "5-hour", "5h", true, 5 * 3600),
        ("week", "week", "Weekly", "wk", true, 7 * 86400),
        ("month", "month", "Monthly", "mo", false, 30 * 86400),
    ] {
        let Some(meter) = meters.get(field).and_then(Value::as_object) else {
            continue;
        };
        let used_micro = meter.get("usedMicroCents").and_then(Value::as_f64);
        let limit_micro = meter.get("limitMicroCents").and_then(Value::as_f64);
        let used_pct = match (used_micro, limit_micro) {
            (Some(u), Some(l)) if l > 0.0 => (u / l * 100.0).clamp(0.0, 100.0),
            _ => continue,
        };
        windows.push(ProviderUsageWindow {
            id: id.to_owned(),
            label: label.to_owned(),
            short_label: Some(short_label.to_owned()),
            summary: Some(summary),
            used_pct: Some(used_pct),
            remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
            resets_at: meter
                .get("resetsAt")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            duration_seconds: Some(dur),
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(tone_for_used_pct(used_pct)),
        });
    }
    if windows.is_empty() {
        return None;
    }
    let plan_label = access
        .get("product")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(AvailableUsageReport {
        plan_label,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    })
}

fn parse_zen_usage(payload: &Value, now_ms: i64) -> AvailableUsageReport {
    let mut windows = Vec::new();
    let usage = payload.get("usage").unwrap_or(payload);
    for (field, id, label, short_label, summary) in [
        ("rolling", "rolling", "Rolling", "5h", true),
        ("weekly", "weekly", "Weekly", "wk", true),
        ("monthly", "monthly", "Monthly", "mo", false),
    ] {
        let Some(node) = usage.get(field).and_then(Value::as_object) else {
            continue;
        };
        let Some(pct) = node.get("percent").and_then(Value::as_f64) else {
            continue;
        };
        let used_pct = pct.clamp(0.0, 100.0);
        windows.push(ProviderUsageWindow {
            id: id.to_owned(),
            label: label.to_owned(),
            short_label: Some(short_label.to_owned()),
            summary: Some(summary),
            used_pct: Some(used_pct),
            remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
            resets_at: node
                .get("resetsAt")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            duration_seconds: None,
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(tone_for_used_pct(used_pct)),
        });
    }
    AvailableUsageReport {
        plan_label: payload
            .get("plan")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_console_status_returns_none_when_meters_empty() {
        let empty = json!({ "access": { "meters": {} } });
        assert!(parse_console_status(&empty, 1_700_000_000_000).is_none());
    }
}

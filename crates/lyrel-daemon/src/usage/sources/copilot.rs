//! Built-in read-only **Usage source** for `copilot` (GitHub Copilot `copilot_internal/user`).

use std::fs;
use std::path::Path;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default GitHub API base URL.
pub const DEFAULT_COPILOT_BASE_URL: &str = "https://api.github.com";

const TOKEN_ENV_VARS: [&str; 3] = ["COPILOT_TOKEN", "GITHUB_TOKEN", "GITHUB_PAT"];

/// Read-only GitHub Copilot usage adapter.
pub struct CopilotUsageSource;

impl UsageSource for CopilotUsageSource {
    fn id(&self) -> &'static str {
        "copilot"
    }

    fn label(&self) -> &'static str {
        "GitHub Copilot"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["copilot", "github-copilot"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        for env_key in TOKEN_ENV_VARS {
            if let Some(tok) = scope.env(env_key) {
                let locator = format!("copilot-env:{}", sha256_hex_prefix(tok.as_bytes(), 8));
                result.accounts.push(UsageAccountRef::with_token(
                    locator.clone(),
                    Some(format!("GitHub ({env_key})")),
                    locator,
                    tok,
                ));
                return result;
            }
        }

        // Fallback: %APPDATA%\GitHub CLI\hosts.yml or ~/.config/gh/hosts.yml
        let mut candidates = Vec::new();
        if let Some(appdata) = scope.app_data() {
            candidates.push(appdata.join("GitHub CLI").join("hosts.yml"));
        }
        if let Some(cfg) = scope.config_home() {
            candidates.push(cfg.join("gh").join("hosts.yml"));
        }
        for path in candidates {
            if path.exists()
                && let Some((user, token)) = parse_gh_hosts_yml(&path)
            {
                let locator = format!("copilot-gh:{}", sha256_hex_prefix(token.as_bytes(), 8));
                result.accounts.push(UsageAccountRef::with_token(
                    locator.clone(),
                    user,
                    locator,
                    token,
                ));
                break;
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
                        detail: "Missing GitHub Copilot token.".to_owned(),
                    },
                };
            };
            let secrets = account.secret_values();
            let base = ctx.base_url("copilot", DEFAULT_COPILOT_BASE_URL);
            let req = UsageHttpRequest::get(format!("{base}/copilot_internal/user"))
                .header("Authorization", format!("token {token}"))
                .header("Accept", "application/json")
                .header("Editor-Version", "vscode/1.96.2")
                .header("Editor-Plugin-Version", "copilot-chat/0.26.7")
                .header("User-Agent", "GitHubCopilotChat/0.26.7")
                .header("X-Github-Api-Version", "2025-04-01")
                .timeout(DEFAULT_HTTP_TIMEOUT);

            let resp = match ctx.http.send(req).await {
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
                        refreshed_by: Some("gh auth login".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Copilot usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Copilot usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            UsageReport::Available(parse_copilot_usage(&payload, ctx.now_ms))
        })
    }
}

fn parse_gh_hosts_yml(path: &Path) -> Option<(Option<String>, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let mut in_github = false;
    let mut user = None;
    let mut token = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_github = trimmed.starts_with("github.com:");
            continue;
        }
        if !in_github {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("oauth_token:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                token = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("user:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                user = Some(val.to_owned());
            }
        }
    }
    token.map(|t| (user, t))
}

fn parse_copilot_usage(payload: &Value, now_ms: i64) -> AvailableUsageReport {
    let reset_date = payload
        .get("quota_reset_date_utc")
        .or_else(|| payload.get("quota_reset_date"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let plan_label = payload
        .get("copilot_plan")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let mut windows = Vec::new();
    if let Some(snapshots) = payload.get("quota_snapshots").and_then(Value::as_object) {
        for (key, label, short_label, summary) in [
            ("premium_interactions", "Premium requests", "prem", true),
            ("chat", "Chat", "chat", true),
            ("completions", "Completions", "comp", false),
        ] {
            let Some(snap) = snapshots.get(key).and_then(Value::as_object) else {
                continue;
            };
            if snap.get("unlimited").and_then(Value::as_bool) == Some(true)
                || snap.get("has_quota").and_then(Value::as_bool) == Some(false)
                || snap.get("entitlement").and_then(Value::as_f64) == Some(0.0)
            {
                continue;
            }
            let Some(pct_remaining) = snap.get("percent_remaining").and_then(Value::as_f64) else {
                continue;
            };
            let remaining_pct = pct_remaining.clamp(0.0, 100.0);
            let used_pct = (100.0 - remaining_pct).clamp(0.0, 100.0);
            windows.push(ProviderUsageWindow {
                id: key.to_owned(),
                label: label.to_owned(),
                short_label: Some(short_label.to_owned()),
                summary: Some(summary),
                used_pct: Some(used_pct),
                remaining_pct: Some(remaining_pct),
                resets_at: reset_date.clone(),
                duration_seconds: None,
                runs_out_at: None,
                shortfall_pct: None,
                tone: Some(tone_for_used_pct(used_pct)),
            });
        }
    }

    AvailableUsageReport {
        plan_label,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    }
}

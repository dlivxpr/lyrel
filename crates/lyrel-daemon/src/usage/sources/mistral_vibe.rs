//! Built-in read-only provider-embedded **Usage source** for `mistral-vibe`.
//!
//! Security invariants:
//! - Strictly validates header token/ID characters before sending any request.
//! - Relies on [`crate::usage::http::UsageHttpClient`]'s hard redirect refusal (`301/302/303/307/308`)
//!   so `Authorization: Bearer` never leaks across origins.
//! - Optional OIDC workspace discovery is capped at `10` pages (`limit=100`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageDetail, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default Mistral API base URL.
pub const DEFAULT_MISTRAL_VIBE_BASE_URL: &str = "https://api.mistral.ai";

const MAX_WORKSPACE_PAGES: usize = 10;
const WORKSPACE_PAGE_LIMIT: usize = 100;

/// Read-only Mistral Vibe billing budget usage adapter.
pub struct MistralVibeUsageSource;

impl UsageSource for MistralVibeUsageSource {
    fn id(&self) -> &'static str {
        "mistral-vibe"
    }

    fn label(&self) -> &'static str {
        "Mistral Vibe"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["mistral-vibe", "vibe", "mistral"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let mut seen = HashSet::new();

        let vibe_home = scope
            .env("VIBE_HOME")
            .map(PathBuf::from)
            .or_else(|| scope.home_dir.as_ref().map(|h| h.join(".vibe")));

        let mechanism_pref = scope
            .env("VIBE_AUTH_MECHANISM")
            .map(str::to_ascii_lowercase)
            .or_else(|| vibe_home.as_deref().and_then(read_auth_mechanism));

        let env_api_key = scope.env("MISTRAL_API_KEY").map(ToOwned::to_owned);
        let env_base = scope.env("MISTRAL_BASE_URL").map(ToOwned::to_owned);
        let env_org = scope.env("MISTRAL_ORGANIZATION_ID").map(ToOwned::to_owned);
        let env_ws = scope.env("MISTRAL_WORKSPACE_ID").map(ToOwned::to_owned);

        let dotenv_api_key = vibe_home
            .as_deref()
            .and_then(|dir| read_dotenv_key(&dir.join(".env"), "MISTRAL_API_KEY"));

        let oidc_acc = vibe_home
            .as_deref()
            .and_then(|dir| read_oidc_tokens(&dir.join("oidc_tokens.json")));

        let mut push_api_key = |key: String, source_tag: &str| {
            let hash = sha256_hex_prefix(key.as_bytes(), 8);
            if seen.insert(format!("key:{hash}")) {
                let mut credentials = BTreeMap::new();
                credentials.insert("token".to_owned(), UsageSecret::new(key));
                credentials.insert("kind".to_owned(), UsageSecret::new("api_key"));
                if let Some(base) = &env_base {
                    credentials.insert("base_url".to_owned(), UsageSecret::new(base.clone()));
                }
                if let Some(org) = &env_org {
                    credentials.insert("org_id".to_owned(), UsageSecret::new(org.clone()));
                }
                if let Some(ws) = &env_ws {
                    credentials.insert("ws_id".to_owned(), UsageSecret::new(ws.clone()));
                }
                let locator = format!("mistral-vibe-{source_tag}:{hash}");
                result.accounts.push(UsageAccountRef {
                    account_key: locator.clone(),
                    label: Some("Mistral Vibe".to_owned()),
                    locator_key: locator,
                    credentials,
                });
            }
        };

        let prefer_oidc = mechanism_pref.as_deref() == Some("oidc");
        if prefer_oidc && let Some(acc) = oidc_acc {
            if let Some(tok) = acc.secret("token") {
                seen.insert(format!("oidc:{}", sha256_hex_prefix(tok.as_bytes(), 8)));
            }
            result.accounts.push(acc);
            return result;
        }

        if let Some(k) = env_api_key {
            push_api_key(k, "env");
        }
        if let Some(k) = dotenv_api_key {
            push_api_key(k, "dotenv");
        }
        if let Some(acc) = oidc_acc
            && let Some(tok) = acc.secret("token")
            && seen.insert(format!("oidc:{}", sha256_hex_prefix(tok.as_bytes(), 8)))
        {
            result.accounts.push(acc);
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
                        detail: "Missing Mistral Vibe credential.".to_owned(),
                    },
                };
            };
            if !is_valid_header_token(token) {
                return UsageReport::Error {
                    error: "Mistral Vibe credential contains invalid HTTP header characters."
                        .to_owned(),
                    retry_at: None,
                };
            }

            let mut org_id = account.secret("org_id").map(ToOwned::to_owned);
            let mut ws_id = account.secret("ws_id").map(ToOwned::to_owned);
            if let Some(org) = &org_id
                && !is_valid_header_token(org)
            {
                return UsageReport::Error {
                    error: "Mistral organization header contains invalid characters.".to_owned(),
                    retry_at: None,
                };
            }
            if let Some(ws) = &ws_id
                && !is_valid_header_token(ws)
            {
                return UsageReport::Error {
                    error: "Mistral workspace header contains invalid characters.".to_owned(),
                    retry_at: None,
                };
            }

            if let Some(exp_ms) = account
                .secret("expires_at_ms")
                .and_then(|s| s.parse::<i64>().ok())
                && exp_ms <= ctx.now_ms
            {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Expired {
                        expires_at: format_iso_ms(exp_ms),
                        refreshed_by: Some("vibe".to_owned()),
                    },
                };
            }

            let secrets = account.secret_values();
            let default_base = account
                .secret("base_url")
                .unwrap_or(DEFAULT_MISTRAL_VIBE_BASE_URL);
            let base = ctx.base_url("mistral-vibe", default_base);

            // Optional paginated OIDC tenant discovery (max 10 pages) when org/workspace unknown.
            if account.secret("kind") == Some("oidc") && (org_id.is_none() || ws_id.is_none()) {
                let audience_base = ctx
                    .endpoint_overrides
                    .get("mistral-vibe")
                    .map(String::as_str)
                    .or_else(|| account.secret("audience"))
                    .unwrap_or(base)
                    .trim_end_matches('/');
                if let Ok(Some((found_org, found_ws))) =
                    discover_oidc_workspace(&ctx.http, audience_base, token).await
                {
                    if org_id.is_none() && found_org.as_deref().is_some_and(is_valid_header_token) {
                        org_id = found_org;
                    }
                    if ws_id.is_none() && found_ws.as_deref().is_some_and(is_valid_header_token) {
                        ws_id = found_ws;
                    }
                }
            }

            let mut req = UsageHttpRequest::get(format!("{base}/v1/billing/budget"))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .timeout(DEFAULT_HTTP_TIMEOUT);
            if let Some(org) = org_id.as_deref() {
                req = req.header("x-external-organization-id", org);
            }
            if let Some(ws) = ws_id.as_deref() {
                req = req.header("x-external-workspace-id", ws);
            }

            let resp = match ctx.http.send(req).await {
                Ok(r) => r,
                Err(err) => {
                    return UsageReport::Error {
                        error: redact_secrets(&err.sanitized_message(), &secrets),
                        retry_at: None,
                    };
                }
            };

            if resp.status == 401 {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Rejected {
                        status: 401,
                        refreshed_by: Some("vibe".to_owned()),
                    },
                };
            }
            if matches!(resp.status, 403 | 404) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: format!(
                            "Mistral billing budget unavailable (HTTP {}).",
                            resp.status
                        ),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Mistral Vibe usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Mistral Vibe usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            match parse_mistral_budget(&payload, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Mistral billing budget response contained no usage windows."
                            .to_owned(),
                    },
                },
            }
        })
    }
}

/// Strictly validates header token values (ASCII printable, no whitespace/CR/LF/NUL).
fn is_valid_header_token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

async fn discover_oidc_workspace(
    http: &crate::usage::http::UsageHttpClient,
    audience_base: &str,
    token: &str,
) -> Result<Option<(Option<String>, Option<String>)>, ()> {
    for page in 0..MAX_WORKSPACE_PAGES {
        let offset = page * WORKSPACE_PAGE_LIMIT;
        let url = format!(
            "{audience_base}/v1/users/me/workspaces?limit={WORKSPACE_PAGE_LIMIT}&offset={offset}"
        );
        let req = UsageHttpRequest::get(url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json")
            .timeout(DEFAULT_HTTP_TIMEOUT);
        let Ok(resp) = http.send(req).await else {
            return Err(());
        };
        if !(200..300).contains(&resp.status) {
            return Ok(None);
        }
        let Ok(json) = resp.json::<Value>() else {
            return Ok(None);
        };
        let items = json
            .get("items")
            .or_else(|| json.get("data"))
            .and_then(Value::as_array)
            .or_else(|| json.as_array());
        let Some(list) = items else {
            return Ok(None);
        };
        if let Some(first) = list.first() {
            let org = first
                .get("organization_id")
                .or_else(|| first.get("external_organization_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let ws = first
                .get("id")
                .or_else(|| first.get("workspace_id"))
                .or_else(|| first.get("external_workspace_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            return Ok(Some((org, ws)));
        }
        if list.len() < WORKSPACE_PAGE_LIMIT {
            break;
        }
    }
    Ok(None)
}

fn read_auth_mechanism(vibe_home: &Path) -> Option<String> {
    let raw = fs::read_to_string(vibe_home.join("auth_mechanism.json")).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    json.get("mechanism")
        .or_else(|| json.get("auth_mechanism"))
        .or_else(|| json.get("type"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
}

fn read_dotenv_key(path: &Path, key: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let trimmed = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        if k.trim() != key {
            continue;
        }
        let val = v.trim();
        let unquoted = val
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(val)
            .trim();
        if !unquoted.is_empty() {
            return Some(unquoted.to_owned());
        }
    }
    None
}

fn read_oidc_tokens(path: &Path) -> Option<UsageAccountRef> {
    let raw = fs::read_to_string(path).ok()?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    let node = root
        .get("cli-oidc:v1:tokens")
        .or_else(|| root.get("cli-oidc:v1:tokens:fallback"))
        .or_else(|| root.get("cli-oidc:v1:tokens:overflow"))
        .cloned()
        .map(|v| match v {
            Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
            other => other,
        })
        .unwrap_or(root);

    let token = node
        .get("access_token")
        .or_else(|| node.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    credentials.insert("kind".to_owned(), UsageSecret::new("oidc"));
    if let Some(aud) = node
        .get("audience")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    {
        credentials.insert("audience".to_owned(), UsageSecret::new(aud));
    }
    if let Some(org) = node
        .get("organization_id")
        .or_else(|| node.get("external_organization_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("org_id".to_owned(), UsageSecret::new(org));
    }
    if let Some(ws) = node
        .get("workspace_id")
        .or_else(|| node.get("external_workspace_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("ws_id".to_owned(), UsageSecret::new(ws));
    }
    if let Some(exp) = node
        .get("expires_at")
        .or_else(|| node.get("expiresAt"))
        .and_then(Value::as_i64)
    {
        let ms = if exp > 0 && exp < 1_000_000_000_000 {
            exp.saturating_mul(1_000)
        } else {
            exp
        };
        credentials.insert("expires_at_ms".to_owned(), UsageSecret::new(ms.to_string()));
    }

    let hash = sha256_hex_prefix(token.as_bytes(), 8);
    let locator = format!("mistral-vibe-oidc:{hash}");
    Some(UsageAccountRef {
        account_key: locator.clone(),
        label: Some("Mistral Vibe (OIDC)".to_owned()),
        locator_key: locator,
        credentials,
    })
}

fn parse_budget_window(
    node: &Value,
    id: &str,
    label: &str,
    short_label: &str,
) -> Option<(ProviderUsageWindow, Option<bool>)> {
    let pct = node
        .get("usage_percentage")
        .and_then(Value::as_f64)?
        .clamp(0.0, 100.0);
    let resets_at = node
        .get("reset_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let payg = node.get("payg_enabled").and_then(Value::as_bool);
    let window = ProviderUsageWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        short_label: Some(short_label.to_owned()),
        summary: Some(true),
        used_pct: Some(pct),
        remaining_pct: Some((100.0 - pct).clamp(0.0, 100.0)),
        resets_at,
        duration_seconds: Some(30 * 86_400),
        runs_out_at: None,
        shortfall_pct: None,
        tone: Some(tone_for_used_pct(pct)),
    };
    Some((window, payg))
}

fn parse_mistral_budget(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let mut windows = Vec::new();
    let mut details = Vec::new();

    if let Some(vibe) = payload.get("vibe_budget").filter(|v| v.is_object())
        && let Some((w, payg)) = parse_budget_window(vibe, "monthly", "Monthly", "mo")
    {
        windows.push(w);
        if let Some(enabled) = payg {
            details.push(ProviderUsageDetail {
                id: "payg_enabled".to_owned(),
                label: "Pay-as-you-go".to_owned(),
                value: enabled.to_string(),
                tone: None,
            });
        }
    }

    if let Some(api) = payload.get("api_budget").filter(|v| v.is_object())
        && let Some((w, payg)) = parse_budget_window(api, "api_monthly", "API Monthly", "API")
    {
        windows.push(w);
        if let Some(enabled) = payg {
            details.push(ProviderUsageDetail {
                id: "api_payg_enabled".to_owned(),
                label: "API pay-as-you-go".to_owned(),
                value: enabled.to_string(),
                tone: None,
            });
        }
    }

    if windows.is_empty() {
        return None;
    }

    Some(AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: (!details.is_empty()).then_some(details),
    })
}

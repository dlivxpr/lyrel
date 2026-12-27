//! Built-in read-only **Usage source** for `codex` (ChatGPT `wham/usage`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageUnit, ProviderUsageWindow,
    UsageLoginErrorReport, UsageProblem, UsageReport,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageLoginErrorEntry, UsageSecret, UsageSource, format_iso_ms, redact_secrets,
    sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default Codex usage base URL.
pub const DEFAULT_CODEX_BASE_URL: &str = "https://chatgpt.com";

const SUPPRESSING_ENV_VARS: [&str; 3] = ["CODEX_API_KEY", "CODEX_ACCESS_TOKEN", "OPENAI_BASE_URL"];
const CODEX_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)";

/// Read-only OpenAI Codex usage adapter.
pub struct CodexUsageSource;

impl UsageSource for CodexUsageSource {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn label(&self) -> &'static str {
        "Codex"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["codex"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if SUPPRESSING_ENV_VARS.iter().any(|k| scope.env(k).is_some()) {
            return result;
        }

        let mut seen = HashSet::new();

        // 1. $CODEX_HOME/auth.json (default ~/.codex/auth.json)
        let codex_dir = scope
            .env("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| scope.home_dir.as_ref().map(|h| h.join(".codex")));
        if let Some(dir) = codex_dir {
            let auth_path = dir.join("auth.json");
            if auth_path.exists() {
                match read_codex_auth_json(&auth_path) {
                    Ok(Some(acc)) => {
                        if seen.insert(acc.locator_key.clone()) {
                            result.accounts.push(acc);
                        }
                    }
                    Ok(None) => {}
                    Err(msg) => result.login_errors.push(UsageLoginErrorEntry {
                        harness: "codex-auth".to_owned(),
                        report: UsageLoginErrorReport::Error {
                            error: msg,
                            retry_at: None,
                        },
                    }),
                }
            }
        }

        // 2. OpenCode v2 SQLite opencode.db & v1 auth.json under $XDG_DATA_HOME/opencode/
        if let Some(data_home) = scope.data_home() {
            let opencode_dir = data_home.join("opencode");
            let db_path = opencode_dir.join("opencode.db");
            if db_path.exists()
                && let Some(acc) = read_opencode_v2_openai_credential(&db_path)
                && seen.insert(acc.locator_key.clone())
            {
                result.accounts.push(acc);
            }
            let v1_auth = opencode_dir.join("auth.json");
            if v1_auth.exists()
                && let Some(acc) = read_keyed_oauth_file(&v1_auth, "openai", "opencode-openai")
                && seen.insert(acc.locator_key.clone())
            {
                result.accounts.push(acc);
            }
        }

        // 3. Pi auth.json (`openai-codex`)
        let pi_dir = scope
            .env("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| scope.home_dir.as_ref().map(|h| h.join(".pi").join("agent")));
        if let Some(dir) = pi_dir {
            let pi_auth = dir.join("auth.json");
            if pi_auth.exists()
                && let Some(acc) = read_keyed_oauth_file(&pi_auth, "openai-codex", "pi-codex")
                && seen.insert(acc.locator_key.clone())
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
                        detail: "Missing Codex OAuth token.".to_owned(),
                    },
                };
            };
            let secrets = account.secret_values();
            let base = ctx.base_url("codex", DEFAULT_CODEX_BASE_URL);
            let mut req = UsageHttpRequest::get(format!("{base}/backend-api/wham/usage"))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .header("User-Agent", CODEX_USER_AGENT)
                .timeout(DEFAULT_HTTP_TIMEOUT);
            if let Some(acct_id) = account.secret("account_id") {
                req = req.header("ChatGPT-Account-Id", acct_id);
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

            if matches!(resp.status, 401 | 403) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Rejected {
                        status: resp.status,
                        refreshed_by: Some("codex".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Codex usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Codex usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            UsageReport::Available(parse_codex_usage(&payload, ctx.now_ms))
        })
    }
}

fn read_codex_auth_json(path: &Path) -> Result<Option<UsageAccountRef>, String> {
    let raw = fs::read_to_string(path).map_err(|_| "Cannot read Codex auth file.")?;
    let json: Value = serde_json::from_str(&raw).map_err(|_| "Invalid JSON in Codex auth file.")?;
    let tokens = json.get("tokens").unwrap_or(&json);
    let Some(token) = tokens
        .get("access_token")
        .or_else(|| tokens.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "codex-auth:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    if let Some(acct_id) = tokens
        .get("account_id")
        .or_else(|| tokens.get("accountId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("account_id".to_owned(), UsageSecret::new(acct_id));
    }
    Ok(Some(UsageAccountRef {
        account_key: locator.clone(),
        label: None,
        locator_key: locator,
        credentials,
    }))
}

fn read_opencode_v2_openai_credential(db_path: &Path) -> Option<UsageAccountRef> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let raw: String = conn
        .query_row(
            "SELECT data FROM credential WHERE integration_id = 'openai' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let token = json
        .get("access")
        .or_else(|| json.get("access_token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let canonical = fs::canonicalize(db_path).unwrap_or_else(|_| db_path.to_path_buf());
    let locator = format!(
        "opencode-v2-openai:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    Some(UsageAccountRef::with_token(
        locator.clone(),
        Some("OpenCode (OpenAI)".to_owned()),
        locator,
        token,
    ))
}

fn read_keyed_oauth_file(path: &Path, key: &str, prefix: &str) -> Option<UsageAccountRef> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let entry = json.get(key)?;
    let token = entry
        .get("access")
        .or_else(|| entry.get("access_token"))
        .or_else(|| entry.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "{prefix}:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    if let Some(acct_id) = entry
        .get("accountId")
        .or_else(|| entry.get("account_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        credentials.insert("account_id".to_owned(), UsageSecret::new(acct_id));
    }
    Some(UsageAccountRef {
        account_key: locator.clone(),
        label: None,
        locator_key: locator,
        credentials,
    })
}

fn parse_codex_usage(payload: &Value, now_ms: i64) -> AvailableUsageReport {
    let mut windows = Vec::new();
    if let Some(rl) = payload.get("rate_limit") {
        if let Some(w) = parse_codex_window(
            rl.get("primary_window"),
            "primary",
            "Primary",
            Some("5h"),
            true,
        ) {
            windows.push(w);
        }
        if let Some(w) = parse_codex_window(
            rl.get("secondary_window"),
            "secondary",
            "Weekly",
            Some("wk"),
            true,
        ) {
            windows.push(w);
        }
    }
    if let Some(add) = payload
        .get("additional_rate_limits")
        .and_then(Value::as_array)
    {
        for (idx, item) in add.iter().enumerate() {
            let label = item
                .get("limit_name")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("Additional");
            let id = format!("additional_{idx}");
            if let Some(w) = parse_codex_window(
                item.get("rate_limit").or(Some(item)),
                &id,
                label,
                None,
                false,
            ) {
                windows.push(w);
            }
        }
    }
    if let Some(w) = parse_codex_window(
        payload.get("code_review_rate_limit"),
        "code_review",
        "Code review",
        Some("rev"),
        false,
    ) {
        windows.push(w);
    }

    let mut balances = Vec::new();
    if let Some(bal) = payload
        .pointer("/credits/balance")
        .and_then(Value::as_f64)
        .or_else(|| {
            payload
                .pointer("/credits/balance")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<f64>().ok())
        })
    {
        balances.push(ProviderUsageBalance {
            id: "credits".to_owned(),
            label: "Credits".to_owned(),
            short_label: Some("cr".to_owned()),
            used: None,
            remaining: Some(bal),
            limit: None,
            unit: ProviderUsageUnit::Usd,
            resets_at: None,
            tone: None,
        });
    }
    if let Some(spend) = payload.pointer("/spend_control/individual_limit") {
        let used = spend.get("used").and_then(Value::as_f64);
        let limit = spend.get("limit").and_then(Value::as_f64);
        if used.is_some() || limit.is_some() {
            let remaining = match (limit, used) {
                (Some(l), Some(u)) => Some((l - u).max(0.0)),
                _ => None,
            };
            balances.push(ProviderUsageBalance {
                id: "spend_limit".to_owned(),
                label: "Spend limit".to_owned(),
                short_label: Some("spend".to_owned()),
                used,
                remaining,
                limit,
                unit: ProviderUsageUnit::Usd,
                resets_at: None,
                tone: None,
            });
        }
    }

    let plan_label = payload
        .get("plan_type")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    AvailableUsageReport {
        plan_label,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}

fn parse_codex_window(
    node: Option<&Value>,
    id: &str,
    label: &str,
    short_label: Option<&str>,
    summary: bool,
) -> Option<ProviderUsageWindow> {
    let obj = node?.as_object()?;
    let used_pct = obj
        .get("used_percent")
        .or_else(|| obj.get("usedPercent"))
        .and_then(Value::as_f64)
        .map(|v| v.clamp(0.0, 100.0))?;
    let resets_at = obj
        .get("reset_at")
        .and_then(Value::as_i64)
        .map(|sec| format_iso_ms(sec.saturating_mul(1_000)))
        .or_else(|| {
            obj.get("reset_at")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        });
    let duration_seconds = obj.get("limit_window_seconds").and_then(Value::as_u64);
    Some(ProviderUsageWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        short_label: short_label.map(ToOwned::to_owned),
        summary: Some(summary),
        used_pct: Some(used_pct),
        remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
        resets_at,
        duration_seconds,
        runs_out_at: None,
        shortfall_pct: None,
        tone: Some(tone_for_used_pct(used_pct)),
    })
}

//! **GitHub** **Forge** adapter (`gh` CLI), GHES authenticated-host detection, account-level
//! GraphQL batch budget, fork parent `forgeWeb` resolution, and `status.github` compat mirror.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ForgeChangeRequest, ForgeCheckDetailsRequest, ForgeCheckoutRef, ForgeCiCheck, ForgeCliRunner,
    ForgeCreateRequest, ForgeError, ForgeMergeRequest, ForgeRemoteRef, ForgeSearchRequest,
    ForgeService, ForgeSetAutoMergeRequest, ForgeStatusPayload, ForgeWebMetadata,
    format_cr_reference, infer_ci_check_traits,
};

/// Configuration for the account-level GitHub GraphQL batch budget.
#[derive(Debug, Clone)]
pub struct GraphQlBudgetConfig {
    /// Maximum repositories queried in one GraphQL batch call.
    pub max_batch_size: usize,
    /// Maximum budget points allowed per account window.
    pub max_points_per_window: u64,
    /// Sliding reset window duration.
    pub window: Duration,
}

impl Default for GraphQlBudgetConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 20,
            max_points_per_window: 5000,
            window: Duration::from_secs(3600),
        }
    }
}

/// Public snapshot of an account's GraphQL batch budget consumption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphQlBudgetSnapshot {
    /// Account key (`host` or `host/login`).
    pub account: String,
    /// Remaining points in the current window.
    pub remaining: u64,
    /// Total points configured/reported for the window.
    pub limit: u64,
    /// Maximum batch size enforced by the adapter.
    pub max_batch_size: usize,
    /// Points consumed in this local window.
    pub used: u64,
}

struct AccountBudgetState {
    window_start: Instant,
    limit: u64,
    used: u64,
    remote_remaining: Option<u64>,
}

/// Thread-safe account-level GraphQL batch budget shared across all GitHub repositories under the
/// same host/account.
pub struct GraphQlBatchBudget {
    config: GraphQlBudgetConfig,
    accounts: Mutex<BTreeMap<String, AccountBudgetState>>,
}

impl GraphQlBatchBudget {
    /// Creates a new [`GraphQlBatchBudget`].
    pub fn new(config: GraphQlBudgetConfig) -> Self {
        Self {
            config,
            accounts: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns the configured maximum batch size.
    pub fn max_batch_size(&self) -> usize {
        self.config.max_batch_size.max(1)
    }

    /// Splits `items` into bounded batches obeying `max_batch_size`.
    pub fn chunk_batch<T>(&self, items: Vec<T>) -> Vec<Vec<T>> {
        let size = self.max_batch_size();
        let mut out = Vec::new();
        let mut current = Vec::with_capacity(size.min(items.len()));
        for item in items {
            current.push(item);
            if current.len() == size {
                out.push(current);
                current = Vec::with_capacity(size);
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
        out
    }

    /// Attempts to consume `cost` budget points for `account`.
    pub fn try_consume(
        &self,
        account: &str,
        cost: u64,
    ) -> Result<GraphQlBudgetSnapshot, ForgeError> {
        let key = account.trim().to_ascii_lowercase();
        let mut guard = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard
            .entry(key.clone())
            .or_insert_with(|| AccountBudgetState {
                window_start: Instant::now(),
                limit: self.config.max_points_per_window,
                used: 0,
                remote_remaining: None,
            });
        if state.window_start.elapsed() >= self.config.window {
            state.window_start = Instant::now();
            state.used = 0;
            state.remote_remaining = None;
        }
        let effective_remaining = state
            .remote_remaining
            .unwrap_or_else(|| state.limit.saturating_sub(state.used));
        if cost > effective_remaining {
            return Err(ForgeError::BudgetExhausted {
                account: key,
                message: format!("requested {cost} points, only {effective_remaining} remaining"),
            });
        }
        state.used = state.used.saturating_add(cost);
        if let Some(ref mut rem) = state.remote_remaining {
            *rem = rem.saturating_sub(cost);
        }
        let remaining = state
            .remote_remaining
            .unwrap_or_else(|| state.limit.saturating_sub(state.used));
        Ok(GraphQlBudgetSnapshot {
            account: key,
            remaining,
            limit: state.limit,
            max_batch_size: self.max_batch_size(),
            used: state.used,
        })
    }

    /// Records server-reported rate-limit headers/values for `account`.
    pub fn record_rate_limit(&self, account: &str, remaining: u64, limit: u64) {
        let key = account.trim().to_ascii_lowercase();
        let mut guard = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(key).or_insert_with(|| AccountBudgetState {
            window_start: Instant::now(),
            limit,
            used: 0,
            remote_remaining: Some(remaining),
        });
        state.limit = limit;
        state.remote_remaining = Some(remaining);
    }

    /// Returns a snapshot of `account`'s current GraphQL budget state.
    pub fn snapshot(&self, account: &str) -> GraphQlBudgetSnapshot {
        let key = account.trim().to_ascii_lowercase();
        let guard = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(&key) {
            Some(state) => {
                let remaining = state
                    .remote_remaining
                    .unwrap_or_else(|| state.limit.saturating_sub(state.used));
                GraphQlBudgetSnapshot {
                    account: key,
                    remaining,
                    limit: state.limit,
                    max_batch_size: self.max_batch_size(),
                    used: state.used,
                }
            }
            None => GraphQlBudgetSnapshot {
                account: key,
                remaining: self.config.max_points_per_window,
                limit: self.config.max_points_per_window,
                max_batch_size: self.max_batch_size(),
                used: 0,
            },
        }
    }
}

/// **GitHub** adapter backed by `gh` CLI and account-level [`GraphQlBatchBudget`].
pub struct GitHubForgeService {
    budget: Arc<GraphQlBatchBudget>,
}

impl GitHubForgeService {
    /// Creates a new [`GitHubForgeService`].
    pub fn new(budget: Arc<GraphQlBatchBudget>) -> Self {
        Self { budget }
    }

    fn gh_env(remote: &ForgeRemoteRef) -> Vec<(&'static str, &str)> {
        if remote.hostname != "github.com" && remote.hostname != "www.github.com" {
            vec![("GH_HOST", remote.host.as_str())]
        } else {
            Vec::new()
        }
    }

    fn parse_auth_hosts(stdout: &str, stderr: &str) -> Vec<String> {
        let mut hosts = Vec::new();
        // JSON format (if supported by gh / fake CLI): {"hosts": {"ghe.example.com": [...]}}
        if let Ok(val) = serde_json::from_str::<Value>(stdout.trim())
            && let Some(obj) = val.get("hosts").and_then(Value::as_object)
        {
            for (h, entries) in obj {
                let active = entries.as_array().is_some_and(|arr| !arr.is_empty());
                if active {
                    hosts.push(h.to_ascii_lowercase());
                }
            }
            return hosts;
        }
        // Standard `gh auth status` text lines:
        // "github.com"
        // "  ✓ Logged in to github.com account alice ..."
        // "  X Failed to log in to bad.example.com ..."
        for line in stdout.lines().chain(stderr.lines()) {
            let trimmed = line.trim();
            if let Some(idx) = trimmed.find("Logged in to ") {
                let rest = &trimmed[idx + "Logged in to ".len()..];
                if let Some(host) = rest.split_whitespace().next() {
                    let clean = host.trim_end_matches(['.', ':', ',']).to_ascii_lowercase();
                    if !clean.is_empty() && !hosts.contains(&clean) {
                        hosts.push(clean);
                    }
                }
            }
        }
        hosts
    }

    fn resolve_forge_web(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        runner: &ForgeCliRunner,
        env: &[(&str, &str)],
    ) -> ForgeWebMetadata {
        let args = vec![
            "repo".to_owned(),
            "view".to_owned(),
            remote.repository.clone(),
            "--json".to_owned(),
            "nameWithOwner,isFork,parent".to_owned(),
        ];
        if let Ok(val) = runner.run_json("gh", &args, Some(cwd), env) {
            let is_fork = val.get("isFork").and_then(Value::as_bool).unwrap_or(false);
            if is_fork
                && let Some(parent_name) = val
                    .get("parent")
                    .and_then(|p| {
                        p.get("nameWithOwner")
                            .or_else(|| p.get("fullName"))
                            .or_else(|| p.get("full_name"))
                            .and_then(Value::as_str)
                    })
                    .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: parent_name.to_owned(),
                };
            }
            if let Some(owner_repo) = val
                .get("nameWithOwner")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: owner_repo.to_owned(),
                };
            }
        }
        ForgeWebMetadata {
            host: remote.host.clone(),
            reference_repository: remote.repository.clone(),
        }
    }

    fn parse_pr_value(val: &Value) -> Option<ForgeChangeRequest> {
        let number = val.get("number").and_then(Value::as_u64)?;
        let title = val
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let url = val
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let draft = val
            .get("isDraft")
            .or_else(|| val.get("draft"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_state = val
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("open")
            .to_ascii_lowercase();
        let state = match raw_state.as_str() {
            "merged" => "merged".to_owned(),
            "closed" => "closed".to_owned(),
            _ if draft => "draft".to_owned(),
            _ => "open".to_owned(),
        };
        let head_ref = val
            .get("headRefName")
            .or_else(|| val.get("headRef"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let head_sha = val
            .get("headRefOid")
            .or_else(|| val.get("headSha"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let base_ref = val
            .get("baseRefName")
            .or_else(|| val.get("baseRef"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mergeable = val.get("mergeable").and_then(|m| match m {
            Value::Bool(b) => Some(*b),
            Value::String(s) if s.eq_ignore_ascii_case("MERGEABLE") => Some(true),
            Value::String(s) if s.eq_ignore_ascii_case("CONFLICTING") => Some(false),
            _ => None,
        });
        let auto_merge_obj = val.get("autoMergeRequest").filter(|v| !v.is_null());
        let auto_merge_enabled = auto_merge_obj.is_some()
            || val
                .get("autoMergeEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let auto_merge_method = auto_merge_obj
            .and_then(|v| v.get("mergeMethod").and_then(Value::as_str))
            .map(|s| s.to_ascii_lowercase());
        let author = val
            .get("author")
            .and_then(|a| a.get("login").or_else(|| a.as_str().map(|_| a)))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let checks = parse_github_checks(val.get("statusCheckRollup"));

        Some(ForgeChangeRequest {
            number,
            reference: format_cr_reference("github", number),
            title,
            url,
            state,
            draft,
            head_ref,
            head_sha,
            base_ref,
            mergeable,
            auto_merge_enabled,
            auto_merge_method,
            author,
            checks,
            forge_specific: Some(json!({ "forge": "github" })),
        })
    }
}

fn parse_github_checks(rollup: Option<&Value>) -> Vec<ForgeCiCheck> {
    let Some(items) = rollup.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let name = item
            .get("name")
            .or_else(|| item.get("context"))
            .and_then(Value::as_str)
            .unwrap_or("check")
            .to_owned();
        let raw_status = item
            .get("status")
            .or_else(|| item.get("state"))
            .and_then(Value::as_str);
        let raw_conclusion = item.get("conclusion").and_then(Value::as_str);
        let state = normalize_github_check_state(raw_status, raw_conclusion);
        let details_url = item
            .get("detailsUrl")
            .or_else(|| item.get("targetUrl"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let check_id = item
            .get("databaseId")
            .or_else(|| item.get("id"))
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToOwned::to_owned))
            });
        let summary = item
            .get("description")
            .or_else(|| item.get("summary"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let mut traits = infer_ci_check_traits(raw_status, raw_conclusion, false);
        if let Some(explicit) = item.get("traits").and_then(Value::as_array) {
            for t in explicit.iter().filter_map(Value::as_str) {
                if !traits.iter().any(|existing| existing == t) {
                    traits.push(t.to_owned());
                }
            }
        }

        out.push(ForgeCiCheck {
            name,
            state,
            conclusion: raw_conclusion.map(ToOwned::to_owned),
            status: raw_status.map(ToOwned::to_owned),
            url: details_url.clone(),
            details_url,
            summary,
            check_id,
            traits,
        });
    }
    out
}

fn normalize_github_check_state(status: Option<&str>, conclusion: Option<&str>) -> String {
    match conclusion
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "SUCCESS" => return "success".to_owned(),
        "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED" => {
            return "failure".to_owned();
        }
        "CANCELLED" => return "cancelled".to_owned(),
        "SKIPPED" => return "skipped".to_owned(),
        "NEUTRAL" | "STALE" => return "neutral".to_owned(),
        _ => {}
    }
    match status.unwrap_or("").trim().to_ascii_uppercase().as_str() {
        "SUCCESS" => "success".to_owned(),
        "FAILURE" | "ERROR" => "failure".to_owned(),
        "CANCELLED" => "cancelled".to_owned(),
        "SKIPPED" => "skipped".to_owned(),
        _ => "pending".to_owned(),
    }
}

impl ForgeService for GitHubForgeService {
    fn brand_id(&self) -> &'static str {
        "github"
    }

    fn adapter_family(&self) -> &'static str {
        "github"
    }

    fn cli_name(&self) -> &'static str {
        "gh"
    }

    fn authenticated_hosts(&self, runner: &ForgeCliRunner) -> Vec<String> {
        let args = vec!["auth".to_owned(), "status".to_owned()];
        let Ok(out) = runner.run("gh", &args, None, &[], None) else {
            return Vec::new();
        };
        Self::parse_auth_hosts(&out.stdout_lossy(), &out.stderr_lossy())
    }

    fn pr_status(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        branch: Option<&str>,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeStatusPayload, ForgeError> {
        let env = Self::gh_env(remote);
        // Enforce account-level GraphQL batch budget prior to querying GitHub.
        let budget_snap = self.budget.try_consume(&remote.host, 1)?;
        let forge_web = self.resolve_forge_web(cwd, remote, runner, &env);

        let mut args = vec!["pr".to_owned(), "view".to_owned()];
        if let Some(b) = branch.filter(|s| !s.trim().is_empty()) {
            args.push(b.to_owned());
        }
        args.push("--json".to_owned());
        args.push("number,title,url,state,isDraft,headRefName,headRefOid,baseRefName,mergeable,autoMergeRequest,author,statusCheckRollup".to_owned());

        let (pull_request, error, authenticated) =
            match runner.run("gh", &args, Some(cwd), &env, None) {
                Ok(out) if out.success() => match serde_json::from_slice::<Value>(&out.stdout) {
                    Ok(val) => (Self::parse_pr_value(&val), None, true),
                    Err(e) => (None, Some(format!("invalid gh pr view JSON: {e}")), true),
                },
                Ok(out) => {
                    let stderr = out.stderr_lossy();
                    let lower = stderr.to_ascii_lowercase();
                    if lower.contains("no pull requests found")
                        || lower.contains("could not find pull request")
                    {
                        (None, None, true)
                    } else {
                        let trimmed = stderr.trim().to_owned();
                        let unauth = super::is_unauthenticated_cli_error(&trimmed);
                        (None, Some(trimmed), !unauth)
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    let unauth = matches!(err, ForgeError::CliUnavailable { .. })
                        || super::is_unauthenticated_cli_error(&msg);
                    (None, Some(msg), !unauth)
                }
            };

        let mut status = ForgeStatusPayload {
            forge: None,
            adapter_family: None,
            display_name: None,
            change_request_abbrev: None,
            change_request_number_prefix: None,
            host: Some(remote.host.clone()),
            repository: Some(remote.repository.clone()),
            forge_web: Some(forge_web),
            authenticated,
            probe_blocked: false,
            pull_request,
            forge_specific: Some(json!({
                "forge": "github",
                "ghes": remote.hostname != "github.com" && remote.hostname != "www.github.com",
                "graphqlBudget": budget_snap,
            })),
            error,
            github: None,
        }
        .with_manifest_brand("github");
        status.attach_github_compat_mirror();
        Ok(status)
    }

    fn timeline(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let _ = self.budget.try_consume(&remote.host, 1)?;
        let args = vec![
            "pr".to_owned(),
            "view".to_owned(),
            number.to_string(),
            "--json".to_owned(),
            "number,title,state,url,comments,reviews,commits,statusCheckRollup".to_owned(),
        ];
        let val = runner.run_json("gh", &args, Some(cwd), &env)?;
        Ok(json!({
            "forge": "github",
            "number": number,
            "reference": format_cr_reference("github", number),
            "timeline": val,
        }))
    }

    fn create_pr(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeCreateRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let mut args = vec![
            "pr".to_owned(),
            "create".to_owned(),
            "--title".to_owned(),
            req.title.clone(),
            "--body".to_owned(),
            req.body.clone().unwrap_or_default(),
        ];
        if let Some(ref base) = req.base {
            args.push("--base".to_owned());
            args.push(base.clone());
        }
        if let Some(ref head) = req.head {
            args.push("--head".to_owned());
            args.push(head.clone());
        }
        if req.draft {
            args.push("--draft".to_owned());
        }
        let out = runner.run_checked("gh", &args, Some(cwd), &env, None)?;
        let stdout = out.stdout_lossy().trim().to_owned();
        let parsed = serde_json::from_str::<Value>(&stdout).ok();
        let url = parsed
            .as_ref()
            .and_then(|v| v.get("url").and_then(Value::as_str))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| stdout.clone());
        Ok(json!({
            "ok": true,
            "forge": "github",
            "url": url,
            "pullRequest": parsed,
        }))
    }

    fn merge_pr(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let mut args = vec!["pr".to_owned(), "merge".to_owned(), req.number.to_string()];
        match req
            .method
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("squash") => args.push("--squash".to_owned()),
            Some("rebase") => args.push("--rebase".to_owned()),
            _ => args.push("--merge".to_owned()),
        }
        if req.delete_branch {
            args.push("--delete-branch".to_owned());
        }
        let out = runner.run_checked("gh", &args, Some(cwd), &env, None)?;
        Ok(json!({
            "ok": true,
            "forge": "github",
            "number": req.number,
            "reference": format_cr_reference("github", req.number),
            "output": out.stdout_lossy().trim(),
        }))
    }

    fn set_auto_merge(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeSetAutoMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let mut args = vec!["pr".to_owned(), "merge".to_owned(), req.number.to_string()];
        if req.enabled {
            args.push("--auto".to_owned());
            match req
                .method
                .as_deref()
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("squash") => args.push("--squash".to_owned()),
                Some("rebase") => args.push("--rebase".to_owned()),
                _ => args.push("--merge".to_owned()),
            }
        } else {
            args.push("--disable-auto".to_owned());
        }
        let out = runner.run_checked("gh", &args, Some(cwd), &env, None)?;
        Ok(json!({
            "ok": true,
            "forge": "github",
            "number": req.number,
            "enabled": req.enabled,
            "reference": format_cr_reference("github", req.number),
            "output": out.stdout_lossy().trim(),
        }))
    }

    fn get_check_details(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeCheckDetailsRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let args = if let Some(ref check_id) = req.check_id {
            vec![
                "api".to_owned(),
                format!("repos/{}/check-runs/{check_id}", remote.repository),
            ]
        } else if let Some(number) = req.number {
            vec![
                "pr".to_owned(),
                "checks".to_owned(),
                number.to_string(),
                "--json".to_owned(),
                "name,state,conclusion,link,description,workflow".to_owned(),
            ]
        } else {
            return Err(ForgeError::InvalidRequest(
                "checkId or number is required for get_check_details".to_owned(),
            ));
        };
        let raw = runner.run_json("gh", &args, Some(cwd), &env)?;
        let status_s = raw
            .get("status")
            .or_else(|| raw.get("state"))
            .and_then(Value::as_str);
        let conclusion_s = raw.get("conclusion").and_then(Value::as_str);
        let mut traits = infer_ci_check_traits(status_s, conclusion_s, false);
        if let Some(explicit) = raw.get("traits").and_then(Value::as_array) {
            for t in explicit.iter().filter_map(Value::as_str) {
                if !traits.iter().any(|existing| existing == t) {
                    traits.push(t.to_owned());
                }
            }
        }
        Ok(json!({
            "forge": "github",
            "traits": traits,
            "details": raw,
        }))
    }

    fn search(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeSearchRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::gh_env(remote);
        let mut args = vec![
            "search".to_owned(),
            "prs".to_owned(),
            "--repo".to_owned(),
            remote.repository.clone(),
            "--limit".to_owned(),
            req.limit.to_string(),
            "--json".to_owned(),
            "number,title,url,state,isDraft,author,repository".to_owned(),
        ];
        if let Some(ref state) = req.state {
            args.push("--state".to_owned());
            args.push(state.clone());
        }
        if !req.query.trim().is_empty() {
            args.push(req.query.trim().to_owned());
        }
        let val = runner.run_json("gh", &args, Some(cwd), &env)?;
        Ok(json!({
            "forge": "github",
            "results": val,
        }))
    }

    fn resolve_checkout_ref(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeCheckoutRef, ForgeError> {
        let env = Self::gh_env(remote);
        let args = vec![
            "pr".to_owned(),
            "view".to_owned(),
            number.to_string(),
            "--json".to_owned(),
            "number,headRefName,headRefOid".to_owned(),
        ];
        let val = runner.run_json("gh", &args, Some(cwd), &env)?;
        let head_branch = val
            .get("headRefName")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("pr-{number}"));
        let head_sha = val
            .get("headRefOid")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(ForgeCheckoutRef {
            number,
            reference: format_cr_reference("github", number),
            fetch_ref: format!("refs/pull/{number}/head"),
            head_branch,
            head_sha,
        })
    }
}

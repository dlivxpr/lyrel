//! Shared **Gitea** adapter family (`tea` CLI) covering **Gitea**, **Forgejo**, and
//! **Codeberg**.
//!
//! Contract invariant: `forgeSpecific.forge` is ALWAYS `"gitea"` for all three brands, while
//! top-level `status.forge` preserves the specific brand ID (`"gitea"`, `"forgejo"`, or
//! `"codeberg"`).

use std::path::Path;

use serde_json::{Value, json};

use super::{
    ForgeChangeRequest, ForgeCheckDetailsRequest, ForgeCheckoutRef, ForgeCiCheck, ForgeCliRunner,
    ForgeCreateRequest, ForgeError, ForgeMergeRequest, ForgeRemoteRef, ForgeSearchRequest,
    ForgeService, ForgeSetAutoMergeRequest, ForgeStatusPayload, ForgeWebMetadata,
    format_cr_reference, infer_ci_check_traits, normalize_auth_host,
};

/// Shared Gitea adapter family serving `gitea`, `forgejo`, and `codeberg`.
pub struct GiteaForgeService {
    brand_id: &'static str,
}

impl GiteaForgeService {
    /// Creates an adapter instance preserving `brand_id` (`"gitea"`, `"forgejo"`, or `"codeberg"`).
    pub fn new(brand_id: &'static str) -> Self {
        Self { brand_id }
    }

    fn parse_auth_hosts(stdout: &str) -> Vec<String> {
        let mut hosts = Vec::new();
        if let Ok(val) = serde_json::from_str::<Value>(stdout.trim())
            && let Some(arr) = val.as_array()
        {
            for item in arr {
                if let Some(url) = item
                    .get("url")
                    .or_else(|| item.get("host"))
                    .and_then(Value::as_str)
                {
                    let norm = normalize_auth_host(url);
                    if !norm.is_empty() && !hosts.contains(&norm) {
                        hosts.push(norm);
                    }
                }
            }
            return hosts;
        }
        // Fallback: scan table output for http(s) URLs.
        for token in stdout.split_whitespace() {
            if token.starts_with("http://") || token.starts_with("https://") {
                let norm = normalize_auth_host(token);
                if !norm.is_empty() && !hosts.contains(&norm) {
                    hosts.push(norm);
                }
            }
        }
        hosts
    }

    fn resolve_forge_web(
        cwd: &Path,
        remote: &ForgeRemoteRef,
        runner: &ForgeCliRunner,
    ) -> ForgeWebMetadata {
        let args = vec!["api".to_owned(), format!("/repos/{}", remote.repository)];
        if let Ok(val) = runner.run_json("tea", &args, Some(cwd), &[]) {
            if val.get("fork").and_then(Value::as_bool).unwrap_or(false)
                && let Some(parent_name) = val
                    .get("parent")
                    .and_then(|p| p.get("full_name").and_then(Value::as_str))
                    .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: parent_name.to_owned(),
                };
            }
            if let Some(self_name) = val
                .get("full_name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: self_name.to_owned(),
                };
            }
        }
        ForgeWebMetadata {
            host: remote.host.clone(),
            reference_repository: remote.repository.clone(),
        }
    }

    fn parse_pr_value(&self, val: &Value, branch: Option<&str>) -> Option<ForgeChangeRequest> {
        let obj = if let Some(arr) = val.as_array() {
            if let Some(target_branch) = branch.filter(|s| !s.trim().is_empty()) {
                arr.iter()
                    .find(|item| {
                        item.get("head")
                            .and_then(|h| h.get("ref").or_else(|| h.get("label")))
                            .and_then(Value::as_str)
                            .is_some_and(|r| r == target_branch)
                            || item
                                .get("headRef")
                                .and_then(Value::as_str)
                                .is_some_and(|r| r == target_branch)
                    })
                    .or_else(|| arr.first())?
            } else {
                arr.first()?
            }
        } else {
            val
        };

        let number = obj
            .get("number")
            .or_else(|| obj.get("index"))
            .and_then(Value::as_u64)?;
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let url = obj
            .get("html_url")
            .or_else(|| obj.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let draft = obj.get("draft").and_then(Value::as_bool).unwrap_or(false);
        let merged = obj.get("merged").and_then(Value::as_bool).unwrap_or(false);
        let raw_state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("open")
            .to_ascii_lowercase();
        let state = if merged || raw_state == "merged" {
            "merged".to_owned()
        } else if raw_state == "closed" {
            "closed".to_owned()
        } else if draft {
            "draft".to_owned()
        } else {
            "open".to_owned()
        };
        let head_ref = obj
            .get("head")
            .and_then(|h| h.get("ref").or_else(|| h.get("label")))
            .or_else(|| obj.get("headRef"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let head_sha = obj
            .get("head")
            .and_then(|h| h.get("sha"))
            .or_else(|| obj.get("headSha"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let base_ref = obj
            .get("base")
            .and_then(|b| b.get("ref").or_else(|| b.get("label")))
            .or_else(|| obj.get("baseRef"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mergeable = obj.get("mergeable").and_then(Value::as_bool);
        let author = obj
            .get("user")
            .and_then(|u| u.get("login").or_else(|| u.get("username")))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let checks = parse_gitea_checks(obj.get("statuses").or_else(|| obj.get("checks")));

        Some(ForgeChangeRequest {
            number,
            reference: format_cr_reference(self.brand_id, number),
            title,
            url,
            state,
            draft,
            head_ref,
            head_sha,
            base_ref,
            mergeable,
            auto_merge_enabled: false,
            auto_merge_method: None,
            author,
            checks,
            // Contract invariant: adapter family marker is always "gitea".
            forge_specific: Some(json!({ "forge": "gitea" })),
        })
    }
}

fn parse_gitea_checks(raw: Option<&Value>) -> Vec<ForgeCiCheck> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            let name = item
                .get("context")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("status")
                .to_owned();
            let raw_status = item
                .get("status")
                .or_else(|| item.get("state"))
                .and_then(Value::as_str);
            let state = match raw_status.unwrap_or("").to_ascii_lowercase().as_str() {
                "success" => "success".to_owned(),
                "failure" | "error" => "failure".to_owned(),
                "warning" => "neutral".to_owned(),
                _ => "pending".to_owned(),
            };
            let url = item
                .get("target_url")
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let check_id = item.get("id").and_then(|v| {
                v.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToOwned::to_owned))
            });
            let summary = item
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut traits = infer_ci_check_traits(raw_status, raw_status, false);
            if let Some(explicit) = item.get("traits").and_then(Value::as_array) {
                for t in explicit.iter().filter_map(Value::as_str) {
                    if !traits.iter().any(|existing| existing == t) {
                        traits.push(t.to_owned());
                    }
                }
            }
            ForgeCiCheck {
                name,
                state,
                conclusion: raw_status.map(ToOwned::to_owned),
                status: raw_status.map(ToOwned::to_owned),
                url: url.clone(),
                details_url: url,
                summary,
                check_id,
                traits,
            }
        })
        .collect()
}

impl ForgeService for GiteaForgeService {
    fn brand_id(&self) -> &'static str {
        self.brand_id
    }

    fn adapter_family(&self) -> &'static str {
        "gitea"
    }

    fn cli_name(&self) -> &'static str {
        "tea"
    }

    fn authenticated_hosts(&self, runner: &ForgeCliRunner) -> Vec<String> {
        let args = vec![
            "login".to_owned(),
            "list".to_owned(),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let Ok(out) = runner.run("tea", &args, None, &[], None) else {
            return Vec::new();
        };
        Self::parse_auth_hosts(&out.stdout_lossy())
    }

    fn pr_status(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        branch: Option<&str>,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeStatusPayload, ForgeError> {
        let forge_web = Self::resolve_forge_web(cwd, remote, runner);
        let args = vec![
            "pulls".to_owned(),
            "list".to_owned(),
            "--state".to_owned(),
            "all".to_owned(),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let (pull_request, error, authenticated) =
            match runner.run("tea", &args, Some(cwd), &[], None) {
                Ok(out) if out.success() => match serde_json::from_slice::<Value>(&out.stdout) {
                    Ok(val) => (self.parse_pr_value(&val, branch), None, true),
                    Err(e) => (
                        None,
                        Some(format!("invalid tea pulls list JSON: {e}")),
                        true,
                    ),
                },
                Ok(out) => {
                    let trimmed = out.stderr_lossy().trim().to_owned();
                    let unauth = super::is_unauthenticated_cli_error(&trimmed);
                    (None, Some(trimmed), !unauth)
                }
                Err(err) => {
                    let msg = err.to_string();
                    let unauth = matches!(err, ForgeError::CliUnavailable { .. })
                        || super::is_unauthenticated_cli_error(&msg);
                    (None, Some(msg), !unauth)
                }
            };

        Ok(ForgeStatusPayload {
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
            // Contract invariant: `forgeSpecific.forge` is ALWAYS "gitea" while top-level
            // `status.forge` preserves the specific brand id ("gitea" | "forgejo" | "codeberg").
            forge_specific: Some(json!({
                "forge": "gitea",
                "brand": self.brand_id,
            })),
            error,
            github: None,
        }
        .with_manifest_brand(self.brand_id))
    }

    fn timeline(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let args = vec![
            "api".to_owned(),
            format!("/repos/{}/issues/{number}/timeline", remote.repository),
        ];
        let val = runner.run_json("tea", &args, Some(cwd), &[])?;
        Ok(json!({
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
            "number": number,
            "reference": format_cr_reference(self.brand_id, number),
            "timeline": val,
        }))
    }

    fn create_pr(
        &self,
        cwd: &Path,
        _remote: &ForgeRemoteRef,
        req: &ForgeCreateRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let mut args = vec![
            "pulls".to_owned(),
            "create".to_owned(),
            "--title".to_owned(),
            req.title.clone(),
            "--description".to_owned(),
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
        let out = runner.run_checked("tea", &args, Some(cwd), &[], None)?;
        let stdout = out.stdout_lossy().trim().to_owned();
        let parsed = serde_json::from_str::<Value>(&stdout).ok();
        let url = parsed
            .as_ref()
            .and_then(|v| {
                v.get("html_url")
                    .or_else(|| v.get("url"))
                    .and_then(Value::as_str)
            })
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| stdout.clone());
        Ok(json!({
            "ok": true,
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
            "url": url,
            "pullRequest": parsed,
        }))
    }

    fn merge_pr(
        &self,
        cwd: &Path,
        _remote: &ForgeRemoteRef,
        req: &ForgeMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let style = match req
            .method
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("squash") => "squash",
            Some("rebase") => "rebase",
            _ => "merge",
        };
        let args = vec![
            "pulls".to_owned(),
            "merge".to_owned(),
            req.number.to_string(),
            "--style".to_owned(),
            style.to_owned(),
        ];
        let out = runner.run_checked("tea", &args, Some(cwd), &[], None)?;
        Ok(json!({
            "ok": true,
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
            "number": req.number,
            "reference": format_cr_reference(self.brand_id, req.number),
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
        let body = json!({
            "Do": req.method.clone().unwrap_or_else(|| "merge".to_owned()),
            "merge_when_checks_succeed": req.enabled,
        });
        let args = vec![
            "api".to_owned(),
            "-X".to_owned(),
            "POST".to_owned(),
            format!("/repos/{}/pulls/{}/merge", remote.repository, req.number),
            "--data".to_owned(),
            body.to_string(),
        ];
        let out = runner.run_checked("tea", &args, Some(cwd), &[], None)?;
        Ok(json!({
            "ok": true,
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
            "number": req.number,
            "enabled": req.enabled,
            "reference": format_cr_reference(self.brand_id, req.number),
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
        let sha_or_ref = req
            .head_sha
            .clone()
            .or_else(|| req.check_id.clone())
            .ok_or_else(|| {
                ForgeError::InvalidRequest(
                    "headSha or checkId is required for Gitea get_check_details".to_owned(),
                )
            })?;
        let args = vec![
            "api".to_owned(),
            format!("/repos/{}/commits/{sha_or_ref}/statuses", remote.repository),
        ];
        let raw = runner.run_json("tea", &args, Some(cwd), &[])?;
        let mut traits = Vec::new();
        if let Some(arr) = raw.as_array() {
            for item in arr {
                let s = item
                    .get("status")
                    .or_else(|| item.get("state"))
                    .and_then(Value::as_str);
                for t in infer_ci_check_traits(s, s, false) {
                    if !traits.contains(&t) {
                        traits.push(t);
                    }
                }
                if let Some(explicit) = item.get("traits").and_then(Value::as_array) {
                    for t in explicit.iter().filter_map(Value::as_str) {
                        if !traits.iter().any(|existing| existing == t) {
                            traits.push(t.to_owned());
                        }
                    }
                }
            }
        } else {
            let s = raw
                .get("status")
                .or_else(|| raw.get("state"))
                .and_then(Value::as_str);
            traits.extend(infer_ci_check_traits(s, s, false));
        }
        Ok(json!({
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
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
        let args = vec![
            "api".to_owned(),
            format!(
                "/repos/{}/issues?type=pulls&q={}&limit={}",
                remote.repository,
                url_encode_query(&req.query),
                req.limit
            ),
        ];
        let val = runner.run_json("tea", &args, Some(cwd), &[])?;
        Ok(json!({
            "forge": self.brand_id,
            "forgeSpecific": { "forge": "gitea" },
            "results": val,
        }))
    }

    fn resolve_checkout_ref(
        &self,
        cwd: &Path,
        _remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeCheckoutRef, ForgeError> {
        let args = vec![
            "pulls".to_owned(),
            number.to_string(),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let val = runner.run_json("tea", &args, Some(cwd), &[])?;
        let head_branch = val
            .get("head")
            .and_then(|h| h.get("ref").or_else(|| h.get("label")))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("pr-{number}"));
        let head_sha = val
            .get("head")
            .and_then(|h| h.get("sha"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(ForgeCheckoutRef {
            number,
            reference: format_cr_reference(self.brand_id, number),
            fetch_ref: format!("refs/pull/{number}/head"),
            head_branch,
            head_sha,
        })
    }
}

fn url_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

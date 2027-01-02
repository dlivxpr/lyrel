//! **GitLab** **Forge** adapter (`glab` CLI), self-hosted authenticated-host support, `!` **Change
//! request** prefix, fork parent `forgeWeb` resolution, and CI job `traits`.

use std::path::Path;

use serde_json::{Value, json};

use super::{
    ForgeChangeRequest, ForgeCheckDetailsRequest, ForgeCheckoutRef, ForgeCiCheck, ForgeCliRunner,
    ForgeCreateRequest, ForgeError, ForgeMergeRequest, ForgeRemoteRef, ForgeSearchRequest,
    ForgeService, ForgeSetAutoMergeRequest, ForgeStatusPayload, ForgeWebMetadata,
    format_cr_reference, infer_ci_check_traits,
};

/// **GitLab** adapter backed by `glab` CLI.
#[derive(Default)]
pub struct GitLabForgeService;

impl GitLabForgeService {
    /// Creates a new [`GitLabForgeService`].
    pub fn new() -> Self {
        Self
    }

    fn glab_env(remote: &ForgeRemoteRef) -> Vec<(&'static str, &str)> {
        if remote.hostname != "gitlab.com" {
            vec![("GITLAB_HOST", remote.host.as_str())]
        } else {
            Vec::new()
        }
    }

    fn encode_project_path(repository: &str) -> String {
        repository.replace('/', "%2F")
    }

    fn parse_auth_hosts(stdout: &str, stderr: &str) -> Vec<String> {
        let mut hosts = Vec::new();
        if let Ok(val) = serde_json::from_str::<Value>(stdout.trim())
            && let Some(arr) = val.get("hosts").and_then(Value::as_array)
        {
            for item in arr {
                if let Some(h) = item
                    .as_str()
                    .or_else(|| item.get("host").and_then(Value::as_str))
                {
                    let clean = h.to_ascii_lowercase();
                    if !hosts.contains(&clean) {
                        hosts.push(clean);
                    }
                }
            }
            return hosts;
        }
        // Standard `glab auth status` text lines:
        // "gitlab.example.com"
        // "  ✓ Logged in to gitlab.example.com as alice ..."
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
        cwd: &Path,
        remote: &ForgeRemoteRef,
        runner: &ForgeCliRunner,
        env: &[(&str, &str)],
    ) -> ForgeWebMetadata {
        let encoded = Self::encode_project_path(&remote.repository);
        let args = vec!["api".to_owned(), format!("projects/{encoded}")];
        if let Ok(val) = runner.run_json("glab", &args, Some(cwd), env) {
            if let Some(parent) = val
                .get("forked_from_project")
                .and_then(|p| p.get("path_with_namespace").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: parent.to_owned(),
                };
            }
            if let Some(self_path) = val
                .get("path_with_namespace")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return ForgeWebMetadata {
                    host: remote.host.clone(),
                    reference_repository: self_path.to_owned(),
                };
            }
        }
        ForgeWebMetadata {
            host: remote.host.clone(),
            reference_repository: remote.repository.clone(),
        }
    }

    fn parse_mr_value(val: &Value) -> Option<ForgeChangeRequest> {
        let obj = if let Some(arr) = val.as_array() {
            arr.first()?
        } else {
            val
        };
        let number = obj
            .get("iid")
            .or_else(|| obj.get("number"))
            .and_then(Value::as_u64)?;
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let url = obj
            .get("web_url")
            .or_else(|| obj.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let draft = obj
            .get("draft")
            .or_else(|| obj.get("work_in_progress"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("opened")
            .to_ascii_lowercase();
        let state = match raw_state.as_str() {
            "merged" => "merged".to_owned(),
            "closed" => "closed".to_owned(),
            _ if draft => "draft".to_owned(),
            _ => "open".to_owned(),
        };
        let head_ref = obj
            .get("source_branch")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let head_sha = obj
            .get("sha")
            .or_else(|| obj.get("diff_refs").and_then(|d| d.get("head_sha")))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let base_ref = obj
            .get("target_branch")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mergeable = obj
            .get("detailed_merge_status")
            .or_else(|| obj.get("merge_status"))
            .and_then(Value::as_str)
            .and_then(|s| match s {
                "mergeable" | "can_be_merged" => Some(true),
                "conflict" | "cannot_be_merged" => Some(false),
                _ => None,
            });
        let auto_merge_enabled = obj
            .get("merge_when_pipeline_succeeds")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let author = obj
            .get("author")
            .and_then(|a| a.get("username").and_then(Value::as_str))
            .map(ToOwned::to_owned);

        let checks = parse_gitlab_checks(obj.get("jobs").or_else(|| obj.get("checks")));

        Some(ForgeChangeRequest {
            number,
            reference: format_cr_reference("gitlab", number),
            title,
            url,
            state,
            draft,
            head_ref,
            head_sha,
            base_ref,
            mergeable,
            auto_merge_enabled,
            auto_merge_method: None,
            author,
            checks,
            forge_specific: Some(json!({ "forge": "gitlab" })),
        })
    }
}

fn parse_gitlab_checks(raw: Option<&Value>) -> Vec<ForgeCiCheck> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("job")
                .to_owned();
            let raw_status = item.get("status").and_then(Value::as_str);
            let allow_failure = item
                .get("allow_failure")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let state = match raw_status.unwrap_or("").to_ascii_lowercase().as_str() {
                "success" => "success".to_owned(),
                "failed" => "failure".to_owned(),
                "canceled" | "cancelled" => "cancelled".to_owned(),
                "skipped" => "skipped".to_owned(),
                "manual" => "neutral".to_owned(),
                _ => "pending".to_owned(),
            };
            let url = item
                .get("web_url")
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let check_id = item.get("id").and_then(|v| {
                v.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToOwned::to_owned))
            });
            let mut traits = infer_ci_check_traits(raw_status, raw_status, allow_failure);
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
                summary: None,
                check_id,
                traits,
            }
        })
        .collect()
}

impl ForgeService for GitLabForgeService {
    fn brand_id(&self) -> &'static str {
        "gitlab"
    }

    fn adapter_family(&self) -> &'static str {
        "gitlab"
    }

    fn cli_name(&self) -> &'static str {
        "glab"
    }

    fn authenticated_hosts(&self, runner: &ForgeCliRunner) -> Vec<String> {
        let args = vec!["auth".to_owned(), "status".to_owned()];
        let Ok(out) = runner.run("glab", &args, None, &[], None) else {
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
        let env = Self::glab_env(remote);
        let forge_web = Self::resolve_forge_web(cwd, remote, runner, &env);

        let mut args = vec![
            "mr".to_owned(),
            "list".to_owned(),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        if let Some(b) = branch.filter(|s| !s.trim().is_empty()) {
            args.push("--source-branch".to_owned());
            args.push(b.to_owned());
        }
        let (pull_request, error, authenticated) =
            match runner.run("glab", &args, Some(cwd), &env, None) {
                Ok(out) if out.success() => match serde_json::from_slice::<Value>(&out.stdout) {
                    Ok(val) => (Self::parse_mr_value(&val), None, true),
                    Err(e) => (None, Some(format!("invalid glab mr list JSON: {e}")), true),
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
            forge_specific: Some(json!({
                "forge": "gitlab",
                "selfHosted": remote.hostname != "gitlab.com",
            })),
            error,
            github: None,
        }
        .with_manifest_brand("gitlab"))
    }

    fn timeline(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::glab_env(remote);
        let encoded = Self::encode_project_path(&remote.repository);
        let args = vec![
            "api".to_owned(),
            format!("projects/{encoded}/merge_requests/{number}/notes"),
        ];
        let val = runner.run_json("glab", &args, Some(cwd), &env)?;
        Ok(json!({
            "forge": "gitlab",
            "number": number,
            "reference": format_cr_reference("gitlab", number),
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
        let env = Self::glab_env(remote);
        let mut args = vec![
            "mr".to_owned(),
            "create".to_owned(),
            "--title".to_owned(),
            req.title.clone(),
            "--description".to_owned(),
            req.body.clone().unwrap_or_default(),
            "--yes".to_owned(),
        ];
        if let Some(ref base) = req.base {
            args.push("--target-branch".to_owned());
            args.push(base.clone());
        }
        if let Some(ref head) = req.head {
            args.push("--source-branch".to_owned());
            args.push(head.clone());
        }
        if req.draft {
            args.push("--draft".to_owned());
        }
        let out = runner.run_checked("glab", &args, Some(cwd), &env, None)?;
        let stdout = out.stdout_lossy().trim().to_owned();
        let parsed = serde_json::from_str::<Value>(&stdout).ok();
        let url = parsed
            .as_ref()
            .and_then(|v| {
                v.get("web_url")
                    .or_else(|| v.get("url"))
                    .and_then(Value::as_str)
            })
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| stdout.clone());
        Ok(json!({
            "ok": true,
            "forge": "gitlab",
            "url": url,
            "mergeRequest": parsed,
        }))
    }

    fn merge_pr(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError> {
        let env = Self::glab_env(remote);
        let mut args = vec![
            "mr".to_owned(),
            "merge".to_owned(),
            req.number.to_string(),
            "--yes".to_owned(),
        ];
        if req
            .method
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("squash"))
        {
            args.push("--squash".to_owned());
        }
        if req.delete_branch {
            args.push("--remove-source-branch".to_owned());
        }
        let out = runner.run_checked("glab", &args, Some(cwd), &env, None)?;
        Ok(json!({
            "ok": true,
            "forge": "gitlab",
            "number": req.number,
            "reference": format_cr_reference("gitlab", req.number),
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
        let env = Self::glab_env(remote);
        let encoded = Self::encode_project_path(&remote.repository);
        let args = if req.enabled {
            let mut a = vec![
                "mr".to_owned(),
                "merge".to_owned(),
                req.number.to_string(),
                "--auto-merge".to_owned(),
                "--yes".to_owned(),
            ];
            if req
                .method
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("squash"))
            {
                a.push("--squash".to_owned());
            }
            a
        } else {
            vec![
                "api".to_owned(),
                "-X".to_owned(),
                "PUT".to_owned(),
                format!("projects/{encoded}/merge_requests/{}", req.number),
                "-f".to_owned(),
                "merge_when_pipeline_succeeds=false".to_owned(),
            ]
        };
        let out = runner.run_checked("glab", &args, Some(cwd), &env, None)?;
        Ok(json!({
            "ok": true,
            "forge": "gitlab",
            "number": req.number,
            "enabled": req.enabled,
            "reference": format_cr_reference("gitlab", req.number),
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
        let env = Self::glab_env(remote);
        let encoded = Self::encode_project_path(&remote.repository);
        let args = if let Some(ref job_id) = req.check_id {
            vec![
                "api".to_owned(),
                format!("projects/{encoded}/jobs/{job_id}"),
            ]
        } else if let Some(number) = req.number {
            vec![
                "api".to_owned(),
                format!("projects/{encoded}/merge_requests/{number}/pipelines"),
            ]
        } else {
            return Err(ForgeError::InvalidRequest(
                "checkId or number is required for get_check_details".to_owned(),
            ));
        };
        let raw = runner.run_json("glab", &args, Some(cwd), &env)?;
        let status_s = raw.get("status").and_then(Value::as_str);
        let allow_failure = raw
            .get("allow_failure")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut traits = infer_ci_check_traits(status_s, status_s, allow_failure);
        if let Some(explicit) = raw.get("traits").and_then(Value::as_array) {
            for t in explicit.iter().filter_map(Value::as_str) {
                if !traits.iter().any(|existing| existing == t) {
                    traits.push(t.to_owned());
                }
            }
        }
        Ok(json!({
            "forge": "gitlab",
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
        let env = Self::glab_env(remote);
        let mut args = vec![
            "mr".to_owned(),
            "list".to_owned(),
            "--output".to_owned(),
            "json".to_owned(),
            "--per-page".to_owned(),
            req.limit.to_string(),
        ];
        if !req.query.trim().is_empty() {
            args.push("--search".to_owned());
            args.push(req.query.trim().to_owned());
        }
        if let Some(ref state) = req.state {
            match state.to_ascii_lowercase().as_str() {
                "closed" => args.push("--closed".to_owned()),
                "merged" => args.push("--merged".to_owned()),
                "all" => args.push("--all".to_owned()),
                _ => {}
            }
        }
        let val = runner.run_json("glab", &args, Some(cwd), &env)?;
        Ok(json!({
            "forge": "gitlab",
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
        let env = Self::glab_env(remote);
        let args = vec![
            "mr".to_owned(),
            "view".to_owned(),
            number.to_string(),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let val = runner.run_json("glab", &args, Some(cwd), &env)?;
        let head_branch = val
            .get("source_branch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("mr-{number}"));
        let head_sha = val
            .get("sha")
            .or_else(|| val.get("diff_refs").and_then(|d| d.get("head_sha")))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(ForgeCheckoutRef {
            number,
            reference: format_cr_reference("gitlab", number),
            fetch_ref: format!("refs/merge-requests/{number}/head"),
            head_branch,
            head_sha,
        })
    }
}

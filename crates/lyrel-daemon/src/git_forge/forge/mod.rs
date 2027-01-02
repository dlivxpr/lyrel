//! Unified multi-**Forge** backend registry (5 brands, 3 adapter families), strict self-hosted
//! security probing guard, `forgeWeb` fork parent resolution, and `COMPAT` mirrors.
//!
//! Adapter families:
//! - **GitHub** (`github` via `gh` CLI + account-level GraphQL batch budget + GHES detection)
//! - **GitLab** (`gitlab` via `glab` CLI + self-hosted + `!` prefix)
//! - **Gitea / Forgejo / Codeberg** (`gitea` shared family via `tea` CLI; `forgeSpecific.forge` is
//!   always `"gitea"`, while top-level `status.forge` preserves the specific brand ID).
//!
//! Security invariant: **never** send anonymous HTTP probes to unknown remote hosts. Network
//! probes are strictly gated to known `cloudHosts` from `lyrel-protocol::forge_manifest` or hosts
//! authenticated in the local companion CLI.

mod cli_runner;
pub mod gitea;
pub mod github;
mod github_compat_mirror;
pub mod gitlab;
mod remote_url;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_protocol::forge_manifest::{forge_definition, format_change_request_ref};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::auto_archive::{AutoArchiveDecision, AutoArchiveInput};
use crate::checkout_ops::{collect_checkout_status, validate_checkout_cwd};
use crate::context::SharedDaemonState;
use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git, run_git_checked};
use crate::worktrees::BranchAction;

use self::gitea::GiteaForgeService;
use self::github::{GitHubForgeService, GraphQlBatchBudget};
use self::gitlab::GitLabForgeService;

pub(crate) use self::cli_runner::is_unauthenticated_cli_error;
pub use self::cli_runner::{ForgeCliConfig, ForgeCliExecutable, ForgeCliOutput, ForgeCliRunner};
pub use self::github_compat_mirror::attach_github_compat_mirror;
pub use self::remote_url::{
    ForgeRemoteRef, ensure_host_allowed_for_probe, host_matches_list, is_known_cloud_host,
    normalize_auth_host, probe_http_json_guarded,
};

/// Default timeout for companion CLI (`gh`/`glab`/`tea`) invocations.
pub const DEFAULT_FORGE_CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// Default timeout for guarded HTTP/1.1 self-hosted detection probes.
pub const DEFAULT_FORGE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Open CI check trait string indicating manual approval/trigger.
pub const CHECK_TRAIT_MANUAL: &str = "manual";
/// Open CI check trait string indicating action required.
pub const CHECK_TRAIT_ACTION_REQUIRED: &str = "action_required";
/// Open CI check trait string indicating warning / allowed failure.
pub const CHECK_TRAIT_WARNING: &str = "warning";

/// Structured error produced by the multi-**Forge** subsystem.
#[derive(Debug, Error)]
pub enum ForgeError {
    /// Directory has no usable Git remote URL.
    #[error("no supported forge remote found for repository")]
    NotDetected,
    /// Security guard blocked probing an unknown / unauthenticated remote host.
    #[error("refused to probe unauthenticated remote host: {0}")]
    ProbeBlocked(String),
    /// Host is not authenticated in the local companion CLI.
    #[error("forge host '{host}' is not authenticated; run `{hint}`")]
    HostUnauthenticated {
        /// Hostname requiring sign-in.
        host: String,
        /// CLI login command hint from `forge-manifest`.
        hint: String,
    },
    /// Companion CLI executable could not be spawned.
    #[error("forge CLI '{cli}' unavailable: {message}")]
    CliUnavailable {
        /// Companion CLI name (`gh`/`glab`/`tea`).
        cli: String,
        /// Spawn error description.
        message: String,
    },
    /// Companion CLI exited non-zero.
    #[error("forge CLI '{cli}' failed (exit {code:?}): {stderr}")]
    CliFailed {
        /// Companion CLI name.
        cli: String,
        /// Exit code when available.
        code: Option<i32>,
        /// Trimmed stderr message.
        stderr: String,
    },
    /// Companion CLI timed out and was killed.
    #[error("forge CLI '{cli}' timed out after {timeout_ms}ms")]
    CliTimeout {
        /// Companion CLI name.
        cli: String,
        /// Timeout in milliseconds.
        timeout_ms: u64,
    },
    /// Companion CLI returned malformed or unexpected JSON.
    #[error("invalid response from forge CLI '{cli}': {message}")]
    InvalidResponse {
        /// Companion CLI name.
        cli: String,
        /// Parse/shape error message.
        message: String,
    },
    /// GitHub account-level GraphQL batch budget was exhausted.
    #[error("GraphQL batch budget exhausted for account '{account}': {message}")]
    BudgetExhausted {
        /// Account key (`host` or `host/login`).
        account: String,
        /// Diagnostic message.
        message: String,
    },
    /// Request parameters were missing or invalid.
    #[error("invalid forge request: {0}")]
    InvalidRequest(String),
    /// Operation is not supported by this Forge adapter or transport.
    #[error("unsupported forge operation: {0}")]
    UnsupportedOperation(String),
    /// Git CLI error encountered during remote lookup or fetch.
    #[error("git error: {0}")]
    GitError(String),
    /// Guarded HTTP probe failed.
    #[error("forge probe failed: {0}")]
    ProbeFailed(String),
    /// Invalid directory or forbidden path.
    #[error("{message}")]
    Access {
        /// Stable wire code.
        code: &'static str,
        /// Error message.
        message: String,
    },
}

impl ForgeError {
    /// Stable programmatic wire error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotDetected => "forge_not_detected",
            Self::ProbeBlocked(_) => "forge_probe_blocked",
            Self::HostUnauthenticated { .. } => "forge_host_unauthenticated",
            Self::CliUnavailable { .. } => "forge_cli_unavailable",
            Self::CliFailed { .. } => "forge_cli_failed",
            Self::CliTimeout { .. } => "forge_cli_timeout",
            Self::InvalidResponse { .. } => "forge_invalid_response",
            Self::BudgetExhausted { .. } => "forge_budget_exhausted",
            Self::InvalidRequest(_) => "forge_invalid_request",
            Self::UnsupportedOperation(_) => "forge_unsupported_operation",
            Self::GitError(_) => "forge_git_error",
            Self::ProbeFailed(_) => "forge_probe_failed",
            Self::Access { code, .. } => code,
        }
    }
}

/// Web navigation metadata emitted by the **Daemon** so clients resolve fork PR/MR links accurately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeWebMetadata {
    /// **Forge** hostname (with non-default port if applicable).
    pub host: String,
    /// Upstream parent repository (`owner/repo`) when this repo is a fork; otherwise the repo itself.
    pub reference_repository: String,
}

/// Normalized CI check entry with open `traits` array (`manual`, `action_required`, `warning`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCiCheck {
    /// Check / job / status display name.
    pub name: String,
    /// Normalized check state (`pending`, `success`, `failure`, `neutral`, `skipped`, `cancelled`).
    pub state: String,
    /// Raw conclusion string reported by the **Forge**, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    /// Raw status string reported by the **Forge**, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Browser URL pointing to the check/job, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Details URL alias, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_url: Option<String>,
    /// Optional short summary line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Stable provider check/job identifier passed to `get_check_details`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// Open trait list (e.g. `["manual"]`, `["action_required"]`, `["warning"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
}

/// Normalized **Change request** (PR / MR) summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeChangeRequest {
    /// Numeric **Change request** number.
    pub number: u64,
    /// Formatted reference using manifest prefix (`#123` or `!123`).
    pub reference: String,
    /// Title of the **Change request**.
    pub title: String,
    /// Canonical web URL of the **Change request**.
    pub url: String,
    /// Normalized state (`open`, `draft`, `merged`, `closed`).
    pub state: String,
    /// Whether the **Change request** is a draft / WIP.
    #[serde(default)]
    pub draft: bool,
    /// Source / head branch name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_ref: Option<String>,
    /// Exact source / head commit SHA (used by `auto-archive-on-merge` Gate 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// Target / base branch name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Mergeability flag when reported by the **Forge**.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    /// Whether auto-merge / merge-when-pipeline-succeeds is enabled.
    #[serde(default)]
    pub auto_merge_enabled: bool,
    /// Configured auto-merge strategy (`merge`/`squash`/`rebase`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_merge_method: Option<String>,
    /// Author username, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Associated CI checks with open `traits`.
    #[serde(default)]
    pub checks: Vec<ForgeCiCheck>,
    /// Open forge-specific passthrough envelope (Gitea family sets `{"forge": "gitea", ...}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_specific: Option<Value>,
}

/// Top-level normalized **Forge** status payload returned by `checkout_pr_status_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeStatusPayload {
    /// Specific **Forge** brand identifier (`github`, `gitlab`, `gitea`, `forgejo`, `codeberg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<String>,
    /// Adapter family (`github`, `gitlab`, `gitea`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_family: Option<String>,
    /// Brand display name from `forge-manifest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// **Change request** abbreviation (`PR` or `MR`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_request_abbrev: Option<String>,
    /// **Change request** prefix (`#` or `!`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_request_number_prefix: Option<String>,
    /// Resolved host (with non-default port if applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Repository slug (`owner/repo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Web reference metadata resolving fork parent repository when forked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_web: Option<ForgeWebMetadata>,
    /// Whether the host is authenticated or a known cloud host.
    pub authenticated: bool,
    /// `true` when self-hosted security guard blocked probing an unknown remote host.
    #[serde(default)]
    pub probe_blocked: bool,
    /// Active **Change request** for the current branch, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<ForgeChangeRequest>,
    /// Open forge-specific passthrough envelope (Gitea family ALWAYS sets `"forge": "gitea"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_specific: Option<Value>,
    /// Error message when the **Forge** query failed (blocks `auto-archive-on-merge` Gate 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Compatibility mirror populated exclusively when `forge == "github"`.
    // COMPAT(statusGithub): remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<Value>,
}

impl ForgeStatusPayload {
    /// Builds a clean blocked status payload without performing any network request.
    pub fn probe_blocked(remote: &ForgeRemoteRef, message: String) -> Self {
        Self {
            forge: None,
            adapter_family: None,
            display_name: None,
            change_request_abbrev: None,
            change_request_number_prefix: None,
            host: Some(remote.host.clone()),
            repository: Some(remote.repository.clone()),
            forge_web: Some(ForgeWebMetadata {
                host: remote.host.clone(),
                reference_repository: remote.repository.clone(),
            }),
            authenticated: false,
            probe_blocked: true,
            pull_request: None,
            forge_specific: None,
            error: Some(message),
            github: None,
        }
    }

    /// Applies manifest branding metadata for `brand_id`.
    pub fn with_manifest_brand(mut self, brand_id: &str) -> Self {
        if let Some(def) = forge_definition(brand_id) {
            self.forge = Some(def.id.to_owned());
            self.adapter_family = Some(def.adapter_family.to_owned());
            self.display_name = Some(def.display_name.to_owned());
            self.change_request_abbrev = Some(def.change_request_abbrev.to_owned());
            self.change_request_number_prefix = Some(def.change_request_number_prefix.to_owned());
        } else {
            self.forge = Some(brand_id.to_owned());
        }
        self
    }

    /// Populates `status.github` compatibility mirror when `forge == "github"`.
    // COMPAT(statusGithub): remove after 2027-01-17.
    pub fn attach_github_compat_mirror(&mut self) {
        self::github_compat_mirror::attach_github_compat_mirror(self);
    }
}

/// Request payload for `checkout_pr_create_request`.
#[derive(Debug, Clone)]
pub struct ForgeCreateRequest {
    /// **Change request** title.
    pub title: String,
    /// Optional body / description.
    pub body: Option<String>,
    /// Optional target base branch.
    pub base: Option<String>,
    /// Optional source head branch.
    pub head: Option<String>,
    /// Create as draft / WIP.
    pub draft: bool,
}

/// Request payload for `checkout_pr_merge_request`.
#[derive(Debug, Clone)]
pub struct ForgeMergeRequest {
    /// **Change request** number.
    pub number: u64,
    /// Merge method (`merge`, `squash`, `rebase`).
    pub method: Option<String>,
    /// Delete source branch after merge.
    pub delete_branch: bool,
}

/// Request payload for `checkout.forge.set_auto_merge.request` (and `COMPAT` github alias).
#[derive(Debug, Clone)]
pub struct ForgeSetAutoMergeRequest {
    /// **Change request** number.
    pub number: u64,
    /// Enable (`true`) or disable (`false`) auto-merge.
    pub enabled: bool,
    /// Merge method (`merge`, `squash`, `rebase`).
    pub method: Option<String>,
}

/// Request payload for `checkout.forge.get_check_details.request` (and `COMPAT` github alias).
#[derive(Debug, Clone)]
pub struct ForgeCheckDetailsRequest {
    /// Optional **Change request** number.
    pub number: Option<u64>,
    /// Optional commit SHA.
    pub head_sha: Option<String>,
    /// Specific check/job identifier.
    pub check_id: Option<String>,
    /// Optional check display name.
    pub check_name: Option<String>,
}

/// Request payload for `forge.search.request` (and `COMPAT` github alias).
#[derive(Debug, Clone)]
pub struct ForgeSearchRequest {
    /// Free-text search query.
    pub query: String,
    /// Optional state filter (`open`, `closed`, `merged`, `all`).
    pub state: Option<String>,
    /// Optional maximum item count.
    pub limit: usize,
}

/// Ref metadata resolved before creating a managed **Worktree** from a **Change request**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeCheckoutRef {
    /// **Change request** number.
    pub number: u64,
    /// Formatted reference (`#123` / `!123`).
    pub reference: String,
    /// Git ref to fetch from the remote (e.g. `refs/pull/42/head` or `refs/merge-requests/42/head`).
    pub fetch_ref: String,
    /// Suggested local branch name when checking out or branching off.
    pub head_branch: String,
    /// Optional head commit SHA reported by the **Forge**.
    pub head_sha: Option<String>,
}

/// Uniform backend interface implemented by the 3 **Forge** adapter families (covering 5 brands).
pub trait ForgeService: Send + Sync {
    /// Canonical lowercase brand ID (`github`, `gitlab`, `gitea`, `forgejo`, `codeberg`).
    fn brand_id(&self) -> &'static str;
    /// Adapter family ID (`github`, `gitlab`, `gitea`).
    fn adapter_family(&self) -> &'static str;
    /// Companion CLI name (`gh`, `glab`, `tea`).
    fn cli_name(&self) -> &'static str;
    /// Queries local companion CLI for authenticated hosts (zero anonymous remote probing).
    fn authenticated_hosts(&self, runner: &ForgeCliRunner) -> Vec<String>;
    /// Fetches **Change request** status, CI checks, `forgeWeb`, and compat mirrors.
    fn pr_status(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        branch: Option<&str>,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeStatusPayload, ForgeError>;
    /// Fetches **Change request** conversation/review/commit timeline.
    fn timeline(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Creates a **Change request**.
    fn create_pr(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeCreateRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Merges a **Change request**.
    fn merge_pr(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Enables or disables auto-merge on a **Change request**.
    fn set_auto_merge(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeSetAutoMergeRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Retrieves detailed output/metadata for a CI check including open `traits`.
    fn get_check_details(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeCheckDetailsRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Searches **Change requests** (and optionally issues) on the **Forge**.
    fn search(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        req: &ForgeSearchRequest,
        runner: &ForgeCliRunner,
    ) -> Result<Value, ForgeError>;
    /// Resolves Git fetch ref and branch name for **Branch off / Check out** from a CR.
    fn resolve_checkout_ref(
        &self,
        cwd: &Path,
        remote: &ForgeRemoteRef,
        number: u64,
        runner: &ForgeCliRunner,
    ) -> Result<ForgeCheckoutRef, ForgeError>;
}

type PrStateMap = BTreeMap<String, (Option<String>, Option<String>)>;

/// Registry dispatching all 5 **Forge** brands across the 3 adapter families.
pub struct ForgeRegistry {
    runner: ForgeCliRunner,
    services: BTreeMap<String, Arc<dyn ForgeService>>,
    github_budget: Arc<GraphQlBatchBudget>,
    /// Tracks last observed CR state per normalized `cwd` to detect `open -> merged` transitions.
    last_pr_states: Mutex<PrStateMap>,
}

impl Default for ForgeRegistry {
    fn default() -> Self {
        Self::new(ForgeCliConfig::default())
    }
}

impl ForgeRegistry {
    /// Creates a new [`ForgeRegistry`] registering all 5 brands (`github`, `gitlab`, `gitea`,
    /// `forgejo`, `codeberg`).
    pub fn new(config: ForgeCliConfig) -> Self {
        let github_budget = Arc::new(GraphQlBatchBudget::new(
            config.github_graphql_budget.clone(),
        ));
        let mut services: BTreeMap<String, Arc<dyn ForgeService>> = BTreeMap::new();
        services.insert(
            "github".to_owned(),
            Arc::new(GitHubForgeService::new(Arc::clone(&github_budget))),
        );
        services.insert("gitlab".to_owned(), Arc::new(GitLabForgeService::new()));
        for brand in ["gitea", "forgejo", "codeberg"] {
            services.insert(brand.to_owned(), Arc::new(GiteaForgeService::new(brand)));
        }
        Self {
            runner: ForgeCliRunner::new(config),
            services,
            github_budget,
            last_pr_states: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns the shared GitHub account-level GraphQL batch budget.
    pub fn github_budget(&self) -> Arc<GraphQlBatchBudget> {
        Arc::clone(&self.github_budget)
    }

    /// Returns the companion CLI runner.
    pub fn runner(&self) -> &ForgeCliRunner {
        &self.runner
    }

    /// Lists all registered brand identifiers.
    pub fn registered_brands(&self) -> Vec<String> {
        self.services.keys().cloned().collect()
    }

    /// Looks up a registered adapter by brand identifier (case-insensitive).
    pub fn get(&self, brand_id: &str) -> Option<Arc<dyn ForgeService>> {
        self.services
            .get(&brand_id.trim().to_ascii_lowercase())
            .cloned()
    }

    /// Detects the primary Git remote for `cwd` (`origin` preferred, else first lexically ordered
    /// valid remote).
    pub fn detect_remote(
        &self,
        cwd: &Path,
        preferred_remote: Option<&str>,
    ) -> Result<ForgeRemoteRef, ForgeError> {
        if let Some(name) = preferred_remote.map(str::trim).filter(|s| !s.is_empty())
            && let Some(r) =
                read_remote_url(cwd, name).and_then(|u| ForgeRemoteRef::parse_remote_url(name, &u))
        {
            return Ok(r);
        }
        if let Some(origin_url) = read_remote_url(cwd, "origin")
            && let Some(r) = ForgeRemoteRef::parse_remote_url("origin", &origin_url)
        {
            return Ok(r);
        }
        let out = run_git(
            ["remote"],
            GitRunOptions {
                cwd: Some(cwd),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .map_err(|e| ForgeError::GitError(e.to_string()))?;
        if !out.success() {
            return Err(ForgeError::NotDetected);
        }
        let mut names: Vec<String> = out
            .stdout_lossy()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        names.sort();
        for name in names {
            if let Some(url) = read_remote_url(cwd, &name)
                && let Some(parsed) = ForgeRemoteRef::parse_remote_url(&name, &url)
            {
                return Ok(parsed);
            }
        }
        Err(ForgeError::NotDetected)
    }

    /// Resolves the **Forge** adapter for `remote` while strictly enforcing the self-hosted
    /// anti-anonymous-probe guard.
    ///
    /// Order:
    /// 1. Explicit `host_overrides` in config (still requires cloud host OR CLI authentication).
    /// 2. Known `cloudHosts` from `lyrel-protocol::forge_manifest`.
    /// 3. Authenticated hosts reported by local `gh`, `glab`, `tea` CLIs.
    /// 4. Otherwise returns `Err(ForgeError::ProbeBlocked)` with **zero** HTTP requests sent.
    pub fn resolve_adapter(
        &self,
        remote: &ForgeRemoteRef,
    ) -> Result<(Arc<dyn ForgeService>, Vec<String>), ForgeError> {
        let gh_hosts = self
            .get("github")
            .map(|s| s.authenticated_hosts(&self.runner))
            .unwrap_or_default();
        let glab_hosts = self
            .get("gitlab")
            .map(|s| s.authenticated_hosts(&self.runner))
            .unwrap_or_default();
        let tea_hosts = self
            .get("gitea")
            .map(|s| s.authenticated_hosts(&self.runner))
            .unwrap_or_default();

        // 1. Explicit host override (still verified against cloud host or CLI auth!).
        let override_brand = self
            .runner
            .config()
            .host_overrides
            .get(&remote.host)
            .or_else(|| self.runner.config().host_overrides.get(&remote.hostname))
            .cloned();
        if let Some(brand) = override_brand
            && let Some(svc) = self.get(&brand)
        {
            let auth_hosts = match svc.adapter_family() {
                "github" => &gh_hosts,
                "gitlab" => &glab_hosts,
                _ => &tea_hosts,
            };
            ensure_host_allowed_for_probe(remote, auth_hosts)?;
            return Ok((svc, auth_hosts.clone()));
        }

        // 2. Known first-party cloud hosts from `forge-manifest` (zero network probe).
        if let Some(def) = is_known_cloud_host(remote)
            && let Some(svc) = self.get(def.id)
        {
            let auth_hosts = match svc.adapter_family() {
                "github" => gh_hosts,
                "gitlab" => glab_hosts,
                _ => tea_hosts,
            };
            return Ok((svc, auth_hosts));
        }

        // 3. Authenticated hosts reported by local CLIs.
        if host_matches_list(&remote.host, &remote.hostname, &gh_hosts)
            && let Some(svc) = self.get("github")
        {
            return Ok((svc, gh_hosts));
        }
        if host_matches_list(&remote.host, &remote.hostname, &glab_hosts)
            && let Some(svc) = self.get("gitlab")
        {
            return Ok((svc, glab_hosts));
        }
        if host_matches_list(&remote.host, &remote.hostname, &tea_hosts) {
            let detected_brand = detect_gitea_family_brand(remote, &tea_hosts, &self.runner);
            if let Some(svc) = self.get(detected_brand) {
                return Ok((svc, tea_hosts));
            }
        }

        // 4. Hard reject: NEVER send anonymous HTTP probes to unknown remote hosts.
        Err(ForgeError::ProbeBlocked(remote.host.clone()))
    }

    /// Queries **Change request** status for `cwd`, updating previous-state tracking for
    /// `auto-archive-on-merge` Gate 1 (`open -> merged`).
    pub fn fetch_pr_status(
        &self,
        cwd: &Path,
        preferred_remote: Option<&str>,
    ) -> Result<(ForgeStatusPayload, Option<String>), ForgeError> {
        let remote = self.detect_remote(cwd, preferred_remote)?;
        let (adapter, auth_hosts) = match self.resolve_adapter(&remote) {
            Ok(pair) => pair,
            Err(ForgeError::ProbeBlocked(host)) => {
                let msg = format!("refused to probe unauthenticated remote host: {host}");
                let status = ForgeStatusPayload::probe_blocked(&remote, msg);
                return Ok((status, None));
            }
            Err(err) => return Err(err),
        };
        let branch = crate::git_cli::current_branch(cwd);
        let mut status = adapter.pr_status(cwd, &remote, branch.as_deref(), &self.runner)?;
        if status.pull_request.is_none()
            && !host_matches_list(&remote.host, &remote.hostname, &auth_hosts)
        {
            status.authenticated = false;
        }
        if status.forge.is_none() {
            status = status.with_manifest_brand(adapter.brand_id());
        }
        status.attach_github_compat_mirror();

        let prev_state = self.record_and_swap_pr_state(
            cwd,
            status.pull_request.as_ref().map(|p| p.state.clone()),
            status.pull_request.as_ref().map(|p| p.url.clone()),
        );
        Ok((status, prev_state))
    }

    /// Records the observed PR state for `cwd`, returning the previous state if it belonged to
    /// the same PR URL (or `None` when none existed yet).
    pub fn record_and_swap_pr_state(
        &self,
        cwd: &Path,
        current_state: Option<String>,
        current_url: Option<String>,
    ) -> Option<String> {
        let key = crate::git_cli::normalize_path_key(cwd);
        let mut guard = self
            .last_pr_states
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = guard.get(&key).cloned();
        let prev_state = match (prev, &current_url) {
            (Some((Some(old_state), Some(old_url))), Some(new_url))
                if old_url.eq_ignore_ascii_case(new_url) =>
            {
                Some(old_state)
            }
            (Some((Some(old_state), _)), None) => Some(old_state),
            _ => None,
        };
        guard.insert(key, (current_state, current_url));
        prev_state
    }

    /// Fetches a PR/MR ref from `fetch_remote` (defaults to `remote.remote_name`) into a safe
    /// local ref and returns the resolved branch.
    pub fn fetch_change_request_into_repo(
        &self,
        repo_root: &Path,
        remote: &ForgeRemoteRef,
        fetch_remote: &str,
        number: u64,
        branch_action: BranchAction,
        explicit_branch_name: Option<&str>,
    ) -> Result<(ForgeCheckoutRef, String), ForgeError> {
        let (adapter, _) = self.resolve_adapter(remote)?;
        let checkout_ref = adapter.resolve_checkout_ref(repo_root, remote, number, &self.runner)?;
        let safe_local_branch = explicit_branch_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| sanitize_pr_local_branch(&checkout_ref));

        let refspec = match branch_action {
            BranchAction::CheckOut => {
                format!("{}:refs/heads/{safe_local_branch}", checkout_ref.fetch_ref)
            }
            BranchAction::BranchOff => format!(
                "{}:refs/lyrel/forge-pr/{}/{}",
                checkout_ref.fetch_ref,
                adapter.brand_id(),
                checkout_ref.number
            ),
        };
        let target_base = match branch_action {
            BranchAction::CheckOut => safe_local_branch.clone(),
            BranchAction::BranchOff => format!(
                "refs/lyrel/forge-pr/{}/{}",
                adapter.brand_id(),
                checkout_ref.number
            ),
        };

        let fetch_target = if fetch_remote.trim().is_empty() {
            remote.remote_name.as_str()
        } else {
            fetch_remote.trim()
        };

        run_git_checked(
            ["fetch", "--force", fetch_target, &refspec],
            GitRunOptions {
                cwd: Some(repo_root),
                ..Default::default()
            },
        )
        .map_err(|e| ForgeError::GitError(e.to_string()))?;

        Ok((checkout_ref, target_base))
    }
}

/// Detects whether an authenticated `tea` host is `codeberg`, `forgejo`, or `gitea`.
/// Only called AFTER `host_matches_list` confirms the host is authenticated in `tea`!
fn detect_gitea_family_brand(
    remote: &ForgeRemoteRef,
    authenticated_hosts: &[String],
    runner: &ForgeCliRunner,
) -> &'static str {
    let host_l = remote.hostname.to_ascii_lowercase();
    if host_l.contains("codeberg") {
        return "codeberg";
    }
    if host_l.contains("forgejo") {
        return "forgejo";
    }
    // Attempt guarded HTTP/1.1 probe only on already-authenticated http:// hosts.
    if remote.scheme == "http"
        && let Ok(val) = probe_http_json_guarded(
            remote,
            "/api/v1/version",
            authenticated_hosts,
            runner.config().probe_timeout,
        )
        && let Some(ver) = val.get("version").and_then(Value::as_str)
    {
        let ver_l = ver.to_ascii_lowercase();
        if ver_l.contains("forgejo") {
            return "forgejo";
        }
    }
    "gitea"
}

fn sanitize_pr_local_branch(cr: &ForgeCheckoutRef) -> String {
    let raw = cr.head_branch.trim();
    if raw.is_empty() || raw.contains("..") || raw.starts_with('-') {
        format!("pr-{}", cr.number)
    } else {
        raw.replace(' ', "-")
    }
}

fn read_remote_url(cwd: &Path, remote_name: &str) -> Option<String> {
    let key = format!("remote.{remote_name}.url");
    let out = run_git(
        ["config", "--get", &key],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let s = out.stdout_lossy().trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

/// Formats a **Change request** reference (`#123` or `!123`) using the static `forge-manifest`.
pub fn format_cr_reference(brand_id: &str, number: u64) -> String {
    format_change_request_ref(brand_id, number)
}

/// Infers open CI check `traits` from raw status/conclusion/allow-failure hints.
pub fn infer_ci_check_traits(
    status: Option<&str>,
    conclusion: Option<&str>,
    allow_failure: bool,
) -> Vec<String> {
    let mut traits = Vec::new();
    let s = status.unwrap_or("").trim().to_ascii_lowercase();
    let c = conclusion.unwrap_or("").trim().to_ascii_lowercase();

    if s == "manual" || c == "manual" || s == "waiting_for_approval" {
        traits.push(CHECK_TRAIT_MANUAL.to_owned());
    }
    if c == "action_required"
        || s == "action_required"
        || s == "blocked"
        || s == "waiting_for_resource"
    {
        traits.push(CHECK_TRAIT_ACTION_REQUIRED.to_owned());
    }
    if allow_failure && matches!(c.as_str(), "failure" | "failed" | "timed_out" | "warning")
        || c == "warning"
        || s == "warning"
    {
        traits.push(CHECK_TRAIT_WARNING.to_owned());
    }
    traits
}

pub(crate) fn resolve_cwd_and_remote(
    state: &SharedDaemonState,
    raw_cwd: &str,
    preferred_remote: Option<&str>,
) -> Result<(PathBuf, ForgeRemoteRef), ForgeError> {
    let cwd =
        validate_checkout_cwd(raw_cwd, &state.file_guard).map_err(|e| ForgeError::Access {
            code: e.code,
            message: e.message,
        })?;
    let remote = state.forge_registry.detect_remote(&cwd, preferred_remote)?;
    Ok((cwd, remote))
}

pub(crate) fn extract_str(map: &BTreeMap<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = map.get(*k).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub(crate) fn extract_u64(map: &BTreeMap<String, Value>, keys: &[&str]) -> Option<u64> {
    for k in keys {
        if let Some(n) = map.get(*k).and_then(Value::as_u64) {
            return Some(n);
        }
        if let Some(s) = map.get(*k).and_then(Value::as_str)
            && let Ok(n) = s.trim().trim_start_matches(['#', '!']).parse::<u64>()
        {
            return Some(n);
        }
    }
    None
}

/// Evaluates `auto-archive-on-merge` for any active workspace currently targeting `cwd` after a
/// `checkout_pr_status` refresh.
pub(crate) fn maybe_auto_archive_for_cwd(
    state: &SharedDaemonState,
    cwd: &Path,
    status: &ForgeStatusPayload,
    previous_pr_state: Option<&str>,
) -> Vec<AutoArchiveDecision> {
    let Some(pr) = status.pull_request.as_ref() else {
        return Vec::new();
    };
    let target_key = crate::git_cli::normalize_path_key(cwd);
    let Ok(active) = state.workspaces.list(true, false) else {
        return Vec::new();
    };
    let matching: Vec<_> = active
        .into_iter()
        .filter(|w| crate::git_cli::normalize_path_key(Path::new(&w.cwd)) == target_key)
        .collect();
    if matching.is_empty() {
        return Vec::new();
    }

    let git_snap = collect_checkout_status(cwd).ok();
    let (git_head_sha, is_dirty, ahead_of_origin, behind_of_origin) = match git_snap {
        Some(g) => (
            g.head_sha,
            g.is_dirty,
            g.ahead_of_origin,
            g.behind_of_origin,
        ),
        None => return Vec::new(),
    };

    let mut decisions = Vec::new();
    for ws in matching {
        let input = AutoArchiveInput {
            workspace_id: ws.workspace_id.clone(),
            previous_pr_state: previous_pr_state.map(ToOwned::to_owned),
            current_pr_state: Some(pr.state.clone()),
            pr_url: Some(pr.url.clone()),
            pr_head_sha: pr.head_sha.clone(),
            forge_error: status.error.clone(),
            git_head_sha: git_head_sha.clone(),
            is_dirty,
            ahead_of_origin,
            behind_of_origin,
        };
        if let Ok(decision) = state
            .auto_archive
            .evaluate_and_archive(&state.workspaces, &input)
        {
            if decision.archived {
                state
                    .git_runtime_store
                    .unregister_workspace_by_id(&ws.workspace_id);
                if let Some(ref outcome) = decision.outcome
                    && let Ok(val) = serde_json::to_value(&outcome.workspace)
                    && let Ok(mut archive) = state.workspace_archive_sync.lock()
                {
                    archive.replace(val);
                }
            }
            decisions.push(decision);
        }
    }
    decisions
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::remote_url::decode_chunked_body;
    use super::*;

    #[test]
    fn executable_rejects_unknown_cli_name() {
        let runner = ForgeCliRunner::new(ForgeCliConfig::default());
        let err = runner
            .executable("evil-cli")
            .expect_err("unknown CLI must not fall back to gh");
        assert!(matches!(err, ForgeError::CliUnavailable { ref cli, .. } if cli == "evil-cli"));
    }

    #[test]
    fn probe_path_rejects_crlf_and_control_chars() {
        let remote =
            ForgeRemoteRef::parse_remote_url("origin", "http://127.0.0.1:8080/org/repo.git")
                .expect("valid remote");
        let auth = vec![remote.host.clone()];
        for bad in [
            "/api/v1/version\r\nX-Injected: 1",
            "/api/v1/version\nHost: evil",
            "/api/v1/version\0",
            "/api/v1/\tversion",
        ] {
            let err = probe_http_json_guarded(&remote, bad, &auth, Duration::from_secs(1))
                .expect_err(&format!("expected control char path rejected: {bad:?}"));
            assert!(
                matches!(err, ForgeError::InvalidRequest(_)),
                "expected InvalidRequest for {bad:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn probe_http_json_decodes_chunked_transfer_encoding() {
        let body = r#"{"version":"1.22.0"}"#;
        let decoded =
            decode_chunked_body(b"a;ext=1\r\n{\"version\"\r\nA\r\n:\"1.22.0\"}\r\n0\r\n\r\n")
                .expect("chunked decode");
        assert_eq!(decoded, body.as_bytes());
        assert!(decode_chunked_body(b"5\r\nabc\r\n0\r\n\r\n").is_err());

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n7\r\n{\"ver\":\r\n8\r\n\"1.0.0\"}\r\n0\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let remote = ForgeRemoteRef::parse_remote_url(
            "origin",
            &format!("http://127.0.0.1:{}/org/repo.git", addr.port()),
        )
        .expect("remote");
        let val = probe_http_json_guarded(
            &remote,
            "/api/v1/version",
            std::slice::from_ref(&remote.host),
            Duration::from_secs(2),
        )
        .expect("chunked HTTP probe should succeed");
        let _ = server.join();
        assert_eq!(val["ver"], "1.0.0");
    }
}

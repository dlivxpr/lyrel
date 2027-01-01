//! Unified multi-**Forge** backend registry (5 brands, 3 adapter families), strict self-hosted
//! security probing guard, `forgeWeb` fork parent resolution, `COMPAT` mirrors, and Session RPC
//! handlers.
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

pub mod gitea;
pub mod github;
pub mod gitlab;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lyrel_protocol::forge_manifest::{
    ForgeDefinition, forge_definition, forge_definition_by_cloud_host, format_change_request_ref,
};
use lyrel_protocol::session::checkout_forge::{
    CheckoutCwdRequest, CheckoutForgeOutbound, GenericCheckoutRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use url::Url;

use crate::auto_archive::{AutoArchiveDecision, AutoArchiveInput};
use crate::checkout_ops::{collect_checkout_status, validate_checkout_cwd};
use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git, run_git_checked};
use crate::http_server::SharedDaemonState;
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

use self::gitea::GiteaForgeService;
use self::github::{GitHubForgeService, GraphQlBatchBudget, GraphQlBudgetConfig};
use self::gitlab::GitLabForgeService;

/// Default timeout for companion CLI (`gh`/`glab`/`tea`) invocations.
pub const DEFAULT_FORGE_CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// Default timeout for guarded HTTP/1.1 self-hosted detection probes.
pub const DEFAULT_FORGE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum captured stdout/stderr bytes from a companion CLI invocation (`8 MiB`).
const MAX_CLI_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum response body accepted from a guarded HTTP/1.1 probe (`1 MiB`).
const MAX_PROBE_BODY_BYTES: usize = 1024 * 1024;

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

/// Returns `true` when companion CLI stderr/error output indicates missing or invalid auth.
pub(crate) fn is_unauthenticated_cli_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "not logged in",
        "not logged into",
        "gh auth login",
        "glab auth login",
        "tea login",
        "no logins found",
        "authentication failed",
        "authentication required",
        "not authenticated",
        "must be authenticated",
        "invalid token",
        "missing token",
        "no token",
        "bad credentials",
        "unauthorized",
        "401",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Parsed Git remote coordinates pointing at a **Forge** host and repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeRemoteRef {
    /// Git remote name (e.g. `origin`).
    pub remote_name: String,
    /// Original remote URL as configured in Git.
    pub raw_url: String,
    /// Normalized lowercase host (with non-default port preserved, trailing dot stripped).
    pub host: String,
    /// Lowercase hostname without port (used for cloud-host comparisons).
    pub hostname: String,
    /// Optional explicit non-default port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// URL scheme (`https`, `http`, `ssh`, `git`).
    pub scheme: String,
    /// Owner/namespace path (supports nested GitLab groups such as `org/team`).
    pub owner: String,
    /// Repository short name without `.git` suffix.
    pub repo: String,
    /// Combined `owner/repo` path.
    pub repository: String,
}

impl ForgeRemoteRef {
    /// Returns the base origin URL (`scheme://host`) for API or guarded HTTP probing.
    pub fn base_url(&self) -> String {
        let scheme = if self.scheme == "http" {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://{}", self.host)
    }

    /// Parses HTTPS/HTTP/SSH/SCP-style Git remote URLs into a [`ForgeRemoteRef`].
    ///
    /// Rejects local paths, `file://` URLs, control characters, backslashes, and `..` traversal.
    pub fn parse_remote_url(remote_name: &str, raw_url: &str) -> Option<Self> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty()
            || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
            || trimmed.contains('\\')
            || trimmed.starts_with('/')
        {
            return None;
        }
        // Reject Windows drive paths (`C:/...`).
        if trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            return None;
        }

        let (scheme, hostname, port, raw_path) = if let Some(scheme_pos) = trimmed.find("://") {
            let scheme = trimmed[..scheme_pos].to_ascii_lowercase();
            if !matches!(
                scheme.as_str(),
                "https" | "http" | "ssh" | "git" | "git+ssh" | "git+https"
            ) {
                return None;
            }
            let after_scheme = &trimmed[scheme_pos + 3..];
            let raw_before_parse = after_scheme.split_once('/').map(|(_, p)| p).unwrap_or("");
            if raw_before_parse
                .split('/')
                .any(|seg| seg == ".." || seg == ".")
            {
                return None;
            }
            let parse_url = match scheme.as_str() {
                "git+ssh" => format!("ssh://{after_scheme}"),
                "git+https" => format!("https://{after_scheme}"),
                _ => trimmed.to_owned(),
            };
            let parsed = Url::parse(&parse_url).ok()?;
            let host_str = parsed
                .host_str()?
                .trim_end_matches('.')
                .to_ascii_lowercase();
            let port = parsed.port();
            let norm_scheme = match scheme.as_str() {
                "git+ssh" => "ssh".to_owned(),
                "git+https" => "https".to_owned(),
                other => other.to_owned(),
            };
            (norm_scheme, host_str, port, parsed.path().to_owned())
        } else if let Some((authority, path)) = trimmed.split_once(':') {
            if path.is_empty() || path.starts_with('/') {
                return None;
            }
            let host_str = authority
                .rsplit_once('@')
                .map(|(_, h)| h)
                .unwrap_or(authority)
                .trim()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if host_str.is_empty() || host_str.contains('/') {
                return None;
            }
            ("ssh".to_owned(), host_str, None, path.to_owned())
        } else {
            return None;
        };

        if hostname.is_empty() || hostname.contains("..") {
            return None;
        }
        let is_default_port = matches!(
            (scheme.as_str(), port),
            ("ssh", Some(22)) | ("https", Some(443)) | ("http", Some(80)) | ("git", Some(9418))
        );
        let kept_port = port.filter(|_| !is_default_port);
        let host = match kept_port {
            Some(p) => format!("{hostname}:{p}"),
            None => hostname.clone(),
        };

        let mut path_norm = raw_path.trim_matches('/').to_owned();
        if let Some(stripped) = path_norm.strip_suffix(".git") {
            path_norm = stripped.trim_end_matches('/').to_owned();
        }
        let segments: Vec<&str> = path_norm.split('/').collect();
        if segments.len() < 2
            || segments
                .iter()
                .any(|s| s.is_empty() || *s == "." || *s == "..")
        {
            return None;
        }
        let repo = segments[segments.len() - 1].to_owned();
        let owner = segments[..segments.len() - 1].join("/");
        let repository = format!("{owner}/{repo}");

        Some(Self {
            remote_name: remote_name.to_owned(),
            raw_url: trimmed.to_owned(),
            host,
            hostname,
            port: kept_port,
            scheme,
            owner,
            repo,
            repository,
        })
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
        if self.forge.as_deref() == Some("github") {
            let mirror = json!({
                "host": self.host,
                "repository": self.repository,
                "forgeWeb": self.forge_web,
                "authenticated": self.authenticated,
                "pullRequest": self.pull_request,
                "error": self.error,
            });
            self.github = Some(mirror);
        } else {
            self.github = None;
        }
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

/// Specification for invoking a companion CLI executable safely with `shell: false`.
#[derive(Debug, Clone)]
pub struct ForgeCliExecutable {
    /// Path or binary name executed directly via `Command::new`.
    pub program: PathBuf,
    /// Optional fixed prefix arguments (enables cross-platform test helper binaries without shells).
    pub args_prefix: Vec<String>,
}

impl ForgeCliExecutable {
    /// Creates an executable referencing a bare command name on `PATH`.
    pub fn from_name(name: impl Into<PathBuf>) -> Self {
        Self {
            program: name.into(),
            args_prefix: Vec::new(),
        }
    }

    /// Creates an executable invoking `program` with fixed prefix arguments.
    pub fn with_prefix(program: impl Into<PathBuf>, args_prefix: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args_prefix,
        }
    }
}

/// Configurable companion CLI locations and budgets for [`ForgeRegistry`].
#[derive(Debug, Clone)]
pub struct ForgeCliConfig {
    /// GitHub CLI (`gh`).
    pub gh: ForgeCliExecutable,
    /// GitLab CLI (`glab`).
    pub glab: ForgeCliExecutable,
    /// Gitea/Forgejo/Codeberg CLI (`tea`).
    pub tea: ForgeCliExecutable,
    /// Per-command execution timeout.
    pub timeout: Duration,
    /// Timeout for guarded HTTP/1.1 self-hosted detection probes.
    pub probe_timeout: Duration,
    /// Optional explicit host -> brand overrides (still validated by host security guard).
    pub host_overrides: BTreeMap<String, String>,
    /// GitHub account-level GraphQL batch budget configuration.
    pub github_graphql_budget: GraphQlBudgetConfig,
}

impl Default for ForgeCliConfig {
    fn default() -> Self {
        Self {
            gh: ForgeCliExecutable::from_name("gh"),
            glab: ForgeCliExecutable::from_name("glab"),
            tea: ForgeCliExecutable::from_name("tea"),
            timeout: DEFAULT_FORGE_CLI_TIMEOUT,
            probe_timeout: DEFAULT_FORGE_PROBE_TIMEOUT,
            host_overrides: BTreeMap::new(),
            github_graphql_budget: GraphQlBudgetConfig::default(),
        }
    }
}

/// Captured output from a companion CLI execution.
#[derive(Debug, Clone)]
pub struct ForgeCliOutput {
    /// Exit status.
    pub status: ExitStatus,
    /// Captured stdout bytes (bounded).
    pub stdout: Vec<u8>,
    /// Captured stderr bytes (bounded).
    pub stderr: Vec<u8>,
}

impl ForgeCliOutput {
    /// Returns `true` when exit status is 0.
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// Lossily decodes stdout as UTF-8.
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Lossily decodes stderr as UTF-8.
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Safe `shell: false` companion CLI runner shared by all **Forge** adapters.
#[derive(Clone)]
pub struct ForgeCliRunner {
    config: ForgeCliConfig,
}

impl ForgeCliRunner {
    /// Constructs a runner from `config`.
    pub fn new(config: ForgeCliConfig) -> Self {
        Self { config }
    }

    /// Returns the active [`ForgeCliConfig`].
    pub fn config(&self) -> &ForgeCliConfig {
        &self.config
    }

    /// Resolves the configured executable for `cli_name` (`"gh"`, `"glab"`, or `"tea"`).
    pub fn executable(&self, cli_name: &str) -> Result<&ForgeCliExecutable, ForgeError> {
        match cli_name {
            "gh" => Ok(&self.config.gh),
            "glab" => Ok(&self.config.glab),
            "tea" => Ok(&self.config.tea),
            other => Err(ForgeError::CliUnavailable {
                cli: other.to_owned(),
                message: format!("unknown forge CLI '{other}'"),
            }),
        }
    }

    /// Runs a companion CLI directly via `std::process::Command` with `shell: false`, `LC_ALL=C`,
    /// bounded capture, and timeout enforcement.
    pub fn run(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
        stdin: Option<&[u8]>,
    ) -> Result<ForgeCliOutput, ForgeError> {
        let exe = self.executable(cli_name)?;
        let mut cmd = Command::new(&exe.program);
        cmd.args(&exe.args_prefix);
        cmd.args(args);
        cmd.env("LC_ALL", "C").env("NO_COLOR", "1");
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| ForgeError::CliUnavailable {
            cli: cli_name.to_owned(),
            message: e.to_string(),
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || read_bounded(stdout_pipe, MAX_CLI_CAPTURE_BYTES));
        let stderr_handle = thread::spawn(move || read_bounded(stderr_pipe, MAX_CLI_CAPTURE_BYTES));

        let stdin_handle = if let Some(data) = stdin
            && let Some(mut stdin_pipe) = child.stdin.take()
        {
            let owned = data.to_vec();
            Some(thread::spawn(move || -> std::io::Result<()> {
                stdin_pipe.write_all(&owned)?;
                stdin_pipe.flush()?;
                drop(stdin_pipe);
                Ok(())
            }))
        } else {
            None
        };

        let start = Instant::now();
        let timeout = self.config.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(h) = stdin_handle {
                            let _ = h.join();
                        }
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(ForgeError::CliTimeout {
                            cli: cli_name.to_owned(),
                            timeout_ms: timeout.as_millis() as u64,
                        });
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdin_handle {
                        let _ = h.join();
                    }
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(ForgeError::CliFailed {
                        cli: cli_name.to_owned(),
                        code: None,
                        stderr: e.to_string(),
                    });
                }
            }
        };

        let stdin_res = stdin_handle.and_then(|h| h.join().ok());
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();

        if let Some(Err(io_err)) = stdin_res
            && (io_err.kind() != std::io::ErrorKind::BrokenPipe || status.success())
        {
            return Err(ForgeError::CliFailed {
                cli: cli_name.to_owned(),
                code: status.code(),
                stderr: format!("failed writing stdin: {io_err}"),
            });
        }

        Ok(ForgeCliOutput {
            status,
            stdout,
            stderr,
        })
    }

    /// Runs a companion CLI and returns `Err(ForgeError::CliFailed)` on non-zero exit.
    pub fn run_checked(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
        stdin: Option<&[u8]>,
    ) -> Result<ForgeCliOutput, ForgeError> {
        let out = self.run(cli_name, args, cwd, env, stdin)?;
        if !out.success() {
            return Err(ForgeError::CliFailed {
                cli: cli_name.to_owned(),
                code: out.status.code(),
                stderr: out.stderr_lossy().trim().to_owned(),
            });
        }
        Ok(out)
    }

    /// Runs a companion CLI and parses stdout strictly as JSON.
    pub fn run_json(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
    ) -> Result<Value, ForgeError> {
        let out = self.run_checked(cli_name, args, cwd, env, None)?;
        serde_json::from_slice::<Value>(&out.stdout).map_err(|e| ForgeError::InvalidResponse {
            cli: cli_name.to_owned(),
            message: e.to_string(),
        })
    }
}

/// Checks whether `host` matches any authenticated host string (case-insensitive, port-aware).
pub fn host_matches_list(target_host: &str, target_hostname: &str, allowed: &[String]) -> bool {
    let target_host_l = target_host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let target_name_l = target_hostname
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    allowed.iter().any(|entry| {
        let norm = normalize_auth_host(entry);
        !norm.is_empty()
            && (norm == target_host_l || (!norm.contains(':') && norm == target_name_l))
    })
}

/// Extracts a normalized `host[:port]` token from a CLI login entry (handles URLs and bare hosts).
pub fn normalize_auth_host(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://")
        && let Ok(parsed) = Url::parse(trimmed)
        && let Some(host_str) = parsed.host_str()
    {
        let h = host_str.trim_end_matches('.').to_ascii_lowercase();
        let default_port = matches!(
            (parsed.scheme(), parsed.port()),
            ("https", Some(443)) | ("http", Some(80)) | ("ssh", Some(22))
        );
        return match parsed.port() {
            Some(p) if !default_port => format!("{h}:{p}"),
            _ => h,
        };
    }
    trimmed.trim_end_matches('.').to_ascii_lowercase()
}

/// Returns `true` if `remote` points at a known first-party cloud host in `FORGE_DEFINITIONS`.
pub fn is_known_cloud_host(remote: &ForgeRemoteRef) -> Option<&'static ForgeDefinition> {
    forge_definition_by_cloud_host(&remote.hostname)
}

/// Security guard checking whether `remote.host` may be contacted (known cloud host OR present in
/// local CLI authenticated hosts). Unknown remote hosts are hard-rejected before any socket call.
pub fn ensure_host_allowed_for_probe(
    remote: &ForgeRemoteRef,
    authenticated_hosts: &[String],
) -> Result<(), ForgeError> {
    if is_known_cloud_host(remote).is_some() {
        return Ok(());
    }
    if host_matches_list(&remote.host, &remote.hostname, authenticated_hosts) {
        return Ok(());
    }
    Err(ForgeError::ProbeBlocked(remote.host.clone()))
}

fn validate_probe_path(path: &str) -> Result<String, ForgeError> {
    if path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ForgeError::InvalidRequest(
            "probe path must not contain control characters".to_owned(),
        ));
    }
    Ok(if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    })
}

fn header_is_chunked(header_text: &str) -> bool {
    header_text.lines().skip(1).any(|line| {
        let Some((name, val)) = line.split_once(':') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("transfer-encoding")
            && val
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, ForgeError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let rel_end = raw[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| {
                ForgeError::ProbeFailed("malformed chunked HTTP encoding: missing CRLF".to_owned())
            })?;
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_end]).map_err(|_| {
            ForgeError::ProbeFailed("malformed chunked HTTP encoding: non-UTF8 size".to_owned())
        })?;
        let hex_size = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_size, 16).map_err(|_| {
            ForgeError::ProbeFailed(
                "malformed chunked HTTP encoding: invalid chunk size".to_owned(),
            )
        })?;
        pos += rel_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > MAX_PROBE_BODY_BYTES {
            return Err(ForgeError::ProbeFailed(
                "chunked HTTP response exceeds size limit".to_owned(),
            ));
        }
        let end = pos
            .checked_add(chunk_len)
            .filter(|&e| e + 2 <= raw.len())
            .ok_or_else(|| {
                ForgeError::ProbeFailed(
                    "malformed chunked HTTP encoding: truncated chunk".to_owned(),
                )
            })?;
        out.extend_from_slice(&raw[pos..end]);
        if &raw[end..end + 2] != b"\r\n" {
            return Err(ForgeError::ProbeFailed(
                "malformed chunked HTTP encoding: missing chunk terminator".to_owned(),
            ));
        }
        pos = end + 2;
    }
    Err(ForgeError::ProbeFailed(
        "malformed chunked HTTP encoding: missing terminating 0 chunk".to_owned(),
    ))
}

/// Performs a bounded pure-Rust HTTP/1.1 GET probe **only** after verifying the target host is
/// either a known cloud host or authenticated in a local companion CLI.
///
/// Unknown remote hosts return `Err(ForgeError::ProbeBlocked)` before any DNS lookup or TCP
/// connection is attempted.
pub fn probe_http_json_guarded(
    remote: &ForgeRemoteRef,
    path: &str,
    authenticated_hosts: &[String],
    timeout: Duration,
) -> Result<Value, ForgeError> {
    // STRICT SECURITY GATE: block unknown remote hosts BEFORE any network activity.
    ensure_host_allowed_for_probe(remote, authenticated_hosts)?;

    let safe_path = validate_probe_path(path)?;

    if remote.scheme != "http" {
        return Err(ForgeError::UnsupportedOperation(
            "HTTPS self-hosted probes must execute through the authenticated companion CLI"
                .to_owned(),
        ));
    }

    let port = remote.port.unwrap_or(80);
    let addr_str = format!("{}:{port}", remote.hostname);
    let sock_addr = addr_str
        .to_socket_addrs()
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?
        .next()
        .ok_or_else(|| ForgeError::ProbeFailed(format!("failed to resolve {addr_str}")))?;

    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let request = format!(
        "GET {safe_path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: lyrel-daemon\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        remote.host
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;
    stream
        .flush()
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;

    let raw = read_bounded(Some(stream), MAX_PROBE_BODY_BYTES);
    let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(ForgeError::ProbeFailed(
            "malformed HTTP response".to_owned(),
        ));
    };
    let header_text = String::from_utf8_lossy(&raw[..header_end]);
    let status_code = header_text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| ForgeError::ProbeFailed("missing HTTP status code".to_owned()))?;
    if !(200..300).contains(&status_code) {
        return Err(ForgeError::ProbeFailed(format!(
            "HTTP probe returned status {status_code}"
        )));
    }
    let raw_body = &raw[header_end + 4..];
    let decoded_body;
    let body = if header_is_chunked(&header_text) {
        decoded_body = decode_chunked_body(raw_body)?;
        decoded_body.as_slice()
    } else {
        raw_body
    };
    serde_json::from_slice::<Value>(body).map_err(|e| ForgeError::ProbeFailed(e.to_string()))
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

fn read_bounded<R: Read>(mut pipe: Option<R>, limit: usize) -> Vec<u8> {
    let Some(reader) = pipe.as_mut() else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = n.min(limit - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Err(_) => break,
        }
    }
    buf
}

fn send_forge_error(sender: &OutboundSender, req_id: &str, wire_type: &str, err: ForgeError) {
    send_rpc_error_pub(
        sender,
        req_id,
        Some(wire_type),
        err.code(),
        &err.to_string(),
    );
}

fn resolve_cwd_and_remote(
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

fn extract_str(map: &BTreeMap<String, Value>, keys: &[&str]) -> Option<String> {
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

fn extract_u64(map: &BTreeMap<String, Value>, keys: &[&str]) -> Option<u64> {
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
fn maybe_auto_archive_for_cwd(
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

/// Handles `checkout_pr_status_request`.
pub fn handle_checkout_pr_status(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    let req_id_err = req.request_id.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard).map_err(|e| {
                ForgeError::Access {
                    code: e.code,
                    message: e.message,
                }
            })?;
            let (status, prev_state) = state.forge_registry.fetch_pr_status(&cwd, None)?;

            // Update `WorkspaceGitRuntimeStore` with Forge-only snapshot (NEVER clears staleCwds).
            if let Ok(forge_val) = serde_json::to_value(&status) {
                state
                    .git_runtime_store
                    .upsert_forge_snapshot(&cwd, forge_val);
            }

            let auto_archive_decisions =
                maybe_auto_archive_for_cwd(&state, &cwd, &status, prev_state.as_deref());
            let mut payload =
                serde_json::to_value(&status).map_err(|e| ForgeError::InvalidResponse {
                    cli: "forge".to_owned(),
                    message: e.to_string(),
                })?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("requestId".to_owned(), json!(req_id));
                if !auto_archive_decisions.is_empty() {
                    let archived_ids: Vec<&str> = auto_archive_decisions
                        .iter()
                        .filter(|d| d.archived)
                        .map(|d| d.workspace_id.as_str())
                        .collect();
                    if !archived_ids.is_empty() {
                        obj.insert("autoArchivedWorkspaces".to_owned(), json!(archived_ids));
                    }
                }
            }
            Ok::<_, ForgeError>(payload)
        })
        .await;
        let req_id = req_id_err;
        match res {
            Ok(Ok(payload)) => send_session_json_pub(
                &sender,
                &CheckoutForgeOutbound::CheckoutPrStatusResponse { payload },
            ),
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_status_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_status_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `pull_request_timeline_request`.
pub fn handle_pull_request_timeline(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload = adapter.timeline(&cwd, &remote, number, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::PullRequestTimelineResponse { payload },
                );
            }
            Ok(Err(err)) => {
                send_forge_error(&sender, &req_id, "pull_request_timeline_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("pull_request_timeline_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pr_create_request`.
pub fn handle_checkout_pr_create(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let title = extract_str(&req.extra, &["title"])
                .ok_or_else(|| ForgeError::InvalidRequest("title is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let create_req = ForgeCreateRequest {
                title,
                body: extract_str(&req.extra, &["body", "description"]),
                base: extract_str(&req.extra, &["base", "baseBranch", "targetBranch"]),
                head: extract_str(&req.extra, &["head", "headBranch", "sourceBranch"]),
                draft: req
                    .extra
                    .get("draft")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.create_pr(&cwd, &remote, &create_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPrCreateResponse { payload },
                );
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_create_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_create_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pr_merge_request`.
pub fn handle_checkout_pr_merge(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let merge_req = ForgeMergeRequest {
                number,
                method: extract_str(&req.extra, &["method", "mergeMethod", "strategy"]),
                delete_branch: req
                    .extra
                    .get("deleteBranch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.merge_pr(&cwd, &remote, &merge_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPrMergeResponse { payload },
                );
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, "checkout_pr_merge_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pr_merge_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.forge.set_auto_merge.request` and `COMPAT` `checkout.github.set_auto_merge.request`.
// COMPAT(checkoutGithubSetAutoMerge): remove after 2027-01-17.
pub fn handle_set_auto_merge(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "checkout.github.set_auto_merge.request"
    } else {
        "checkout.forge.set_auto_merge.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let number = extract_u64(&req.extra, &["number", "prNumber", "mrNumber"])
                .ok_or_else(|| ForgeError::InvalidRequest("number is required".to_owned()))?;
            let enabled = req
                .extra
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let auto_req = ForgeSetAutoMergeRequest {
                number,
                enabled,
                method: extract_str(&req.extra, &["method", "mergeMethod", "strategy"]),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.set_auto_merge(&cwd, &remote, &auto_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::CheckoutGithubSetAutoMergeResponse { payload }
                } else {
                    CheckoutForgeOutbound::CheckoutForgeSetAutoMergeResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.forge.get_check_details.request` and `COMPAT` `checkout.github.get_check_details.request`.
// COMPAT(githubCheckDetails): remove after 2027-01-17.
pub fn handle_get_check_details(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "checkout.github.get_check_details.request"
    } else {
        "checkout.forge.get_check_details.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let check_req = ForgeCheckDetailsRequest {
                number: extract_u64(&req.extra, &["number", "prNumber", "mrNumber"]),
                head_sha: extract_str(&req.extra, &["headSha", "sha"]),
                check_id: extract_str(&req.extra, &["checkId", "id", "jobId", "runId"]),
                check_name: extract_str(&req.extra, &["checkName", "name"]),
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload = adapter.get_check_details(
                &cwd,
                &remote,
                &check_req,
                state.forge_registry.runner(),
            )?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::CheckoutGithubGetCheckDetailsResponse { payload }
                } else {
                    CheckoutForgeOutbound::CheckoutForgeGetCheckDetailsResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `forge.search.request` and `COMPAT` `github_search_request`.
// COMPAT(githubSearchRpc): remove after 2027-01-17.
pub fn handle_forge_search(
    req: GenericCheckoutRequest,
    is_github_compat: bool,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = if is_github_compat {
        "github_search_request"
    } else {
        "forge.search.request"
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = extract_str(&req.extra, &["cwd"])
                .ok_or_else(|| ForgeError::InvalidRequest("cwd is required".to_owned()))?;
            let preferred = extract_str(&req.extra, &["remote"]);
            let (cwd, remote) = resolve_cwd_and_remote(&state, &cwd_raw, preferred.as_deref())?;
            let query = extract_str(&req.extra, &["query", "q"]).unwrap_or_default();
            let limit = req
                .extra
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 100) as usize)
                .unwrap_or(20);
            let search_req = ForgeSearchRequest {
                query,
                state: extract_str(&req.extra, &["state"]),
                limit,
            };
            let (adapter, _) = state.forge_registry.resolve_adapter(&remote)?;
            let payload =
                adapter.search(&cwd, &remote, &search_req, state.forge_registry.runner())?;
            Ok::<_, ForgeError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                let msg = if is_github_compat {
                    CheckoutForgeOutbound::GithubSearchResponse { payload }
                } else {
                    CheckoutForgeOutbound::ForgeSearchResponse { payload }
                };
                send_session_json_pub(&sender, &msg);
            }
            Ok(Err(err)) => send_forge_error(&sender, &req_id, wire_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some(wire_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `create_paseo_worktree_request` when `forgeCheckout` / `forge_checkout` is supplied
/// (**Branch off / Check out** from a **Change request**).
pub fn handle_create_worktree_from_forge_checkout(
    req: GenericCheckoutRequest,
    forge_checkout: Value,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let repo_raw =
                extract_str(&req.extra, &["repoRoot", "cwd", "path"]).ok_or_else(|| {
                    ForgeError::InvalidRequest("repoRoot or cwd is required".to_owned())
                })?;
            let repo_root = validate_checkout_cwd(&repo_raw, &state.file_guard).map_err(|e| {
                ForgeError::Access {
                    code: e.code,
                    message: e.message,
                }
            })?;
            let fc_obj = forge_checkout.as_object().ok_or_else(|| {
                ForgeError::InvalidRequest("forgeCheckout must be an object".to_owned())
            })?;
            let number = fc_obj
                .get("number")
                .or_else(|| fc_obj.get("prNumber"))
                .or_else(|| fc_obj.get("mrNumber"))
                .and_then(|v| {
                    v.as_u64().or_else(|| {
                        v.as_str().and_then(|s| {
                            s.trim().trim_start_matches(['#', '!']).parse::<u64>().ok()
                        })
                    })
                })
                .ok_or_else(|| {
                    ForgeError::InvalidRequest("forgeCheckout.number is required".to_owned())
                })?;
            let preferred_remote = fc_obj
                .get("remote")
                .and_then(Value::as_str)
                .or_else(|| req.extra.get("remote").and_then(Value::as_str));
            let branch_action = match req
                .extra
                .get("branchAction")
                .or_else(|| fc_obj.get("branchAction"))
                .and_then(Value::as_str)
                .unwrap_or("branch_off")
            {
                "check_out" | "checkout" => BranchAction::CheckOut,
                _ => BranchAction::BranchOff,
            };
            let explicit_branch_name = req
                .extra
                .get("branchName")
                .or_else(|| req.extra.get("branch"))
                .or_else(|| fc_obj.get("branchName"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            let remote = state
                .forge_registry
                .detect_remote(&repo_root, preferred_remote)?;
            let fetch_remote = fc_obj
                .get("fetchRemote")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(remote.remote_name.as_str())
                .to_owned();
            let (checkout_ref, target_base) = state.forge_registry.fetch_change_request_into_repo(
                &repo_root,
                &remote,
                &fetch_remote,
                number,
                branch_action,
                explicit_branch_name.as_deref(),
            )?;

            let project_id = req
                .extra
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    Some(format!(
                        "{} {}",
                        checkout_ref.reference, checkout_ref.head_branch
                    ))
                });

            let outcome = create_workspace(
                state.file_guard.lyrel_home(),
                &state.workspaces,
                CreateWorkspaceOptions {
                    explicit_id: None,
                    project_id,
                    isolation: WorkspaceIsolation::NewWorktree {
                        repo_root,
                        base_ref: target_base,
                        branch_action,
                        branch_name: explicit_branch_name,
                    },
                    title,
                    background: false,
                    internal: false,
                },
            )
            .map_err(|e| ForgeError::GitError(e.to_string()))?;

            state.git_runtime_store.register_workspace(
                &outcome.workspace.workspace_id,
                Path::new(&outcome.workspace.cwd),
            );
            Ok::<_, ForgeError>(json!({
                "workspace": outcome.workspace,
                "worktreeInclude": outcome.worktree_include,
                "setupResults": outcome.setup_results,
                "forgeCheckout": {
                    "number": checkout_ref.number,
                    "reference": checkout_ref.reference,
                    "headBranch": checkout_ref.head_branch,
                    "headSha": checkout_ref.head_sha,
                    "fetchRef": checkout_ref.fetch_ref,
                }
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CreatePaseoWorktreeResponse { payload },
                );
            }
            Ok(Err(err)) => {
                send_forge_error(&sender, &req_id, "create_paseo_worktree_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("create_paseo_worktree_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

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

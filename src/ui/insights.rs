//! Right-panel GitHub & Insights tool mounting `lyrel_insights` onto `SharedHost`:
//! - GitHub repository & multi-remote discovery (`lyrel_insights::github::remote`)
//! - Keychain PAT, system `GH_TOKEN`/`gh`, multi-account fallback & remote `gh auth token`
//!   (`lyrel_insights::github::{accounts, http, token}` + `crate::core::keychain`)
//! - Pinned current-branch Pull Request card, Pull Requests / Issues tabs,
//!   `Open` / `Closed` / `All` state filter, search filter, clickable label chips,
//!   CI check status & review status badges, and stacked PR hierarchy connectors
//!   (`lyrel_insights::github::{api, model, stack}`)
//! - Full in-panel PR / Issue detail drill-down view with sanitized Markdown
//!   descriptions, signed private attachments, foldable CI checks, reviewers,
//!   changed files, and comments timeline (`lyrel_insights::github::markdown`)

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::text::{MarkdownNode, TextView, TextViewStyle, markdown_ast};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClipboardItem, Context, ElementId, Entity,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    px, rems, rgb,
};
use lyrel_foundation::host::{SharedHost, StdioProcessEvent, StdioProcessSpec};
use lyrel_insights::github::accounts::FallbackTransport;
use lyrel_insights::github::http::HttpTransport;
use lyrel_insights::github::markdown;
use lyrel_insights::github::remote::{GitHubRemote, RepoSlug, default_remote, github_remotes};
use lyrel_insights::github::stack::{Cell, StackRow, stack_order};
use lyrel_insights::github::{
    ApiError, Check, CheckState, Checks, Comment, Detail, Item, ItemState, Kind, Label, ListPage,
    ListQuery, PrFile, PullInfo, Readiness, ReviewState, Reviewer, StateFilter, TokenSource,
    Transport, api, readiness, token,
};
use lyrel_insights::skills::{ScanRequest, scan as scan_skills};
use lyrel_insights::statistics::{Period, pricing};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use lyrel_insights::usage::providers::Provider;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::external_link::{ExternalLinkSource, open_external_link};
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t, t_fmt, t_plural};
use lyrel_ui_base::presets;
use zeroize::Zeroizing;

use crate::core::keychain::{CredentialStore as _, OsCredentialStore};

const GITHUB_PAT_SERVICE: &str = "lyrel-github";
const GITHUB_PAT_ACCOUNT: &str = "github.com";

const PANEL_TEXT_REM: f32 = 12.5 / 16.0;
const PANEL_META_REM: f32 = 11.5 / 16.0;
const CLAMP_CHARS: usize = 1600;
const CLAMP_LINES: usize = 30;
const CLAMP_HEIGHT_REM: f32 = 14.0;
const CHECKS_FOLD_AT: usize = 6;
const REVIEWERS_FOLD_AT: usize = 5;
const FILES_FOLD_AT: usize = 10;
const COMMENTS_FOLD_AT: usize = 8;
const COMMENTS_KEPT_LATEST: usize = 4;
const PREFETCH_PR_LIMIT: usize = 8;
const UNSAFE_MARKDOWN_BLOCK: &str = "lyrel-github-unsafe-block";

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InsightsTab {
    #[default]
    GitHub,
    Skills,
    Usage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredSkillRow {
    pub(crate) name: String,
    pub(crate) path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum GitHubUiStateFilter {
    #[default]
    Open,
    Closed,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthOrigin {
    KeychainPat,
    SystemEnv,
    LocalGhCli,
    HostGhCli,
    Anonymous,
}

#[derive(Clone)]
struct ResolvedGitHubAuth {
    transport: Arc<dyn Transport>,
    origin: AuthOrigin,
    has_keychain_pat: bool,
}

impl ResolvedGitHubAuth {
    fn is_authenticated(&self) -> bool {
        self.transport.authenticated()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ListKey {
    slug: RepoSlug,
    kind: Kind,
    state: GitHubUiStateFilter,
}

#[derive(Clone, Debug, Default)]
struct PrRollup {
    check: Option<CheckState>,
    review: Option<ReviewState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DetailFold {
    Body,
    Checks,
    Reviews,
    Files,
    Comments,
    Comment(u64),
}

#[derive(Clone, Debug)]
struct SelectedEntry {
    slug: RepoSlug,
    item: Item,
    detail: Option<Arc<Detail>>,
    loading: bool,
    error: Option<ApiError>,
    copied_branch: bool,
}

#[derive(Clone, Debug, Default)]
enum RepoProbeState {
    #[default]
    Loading,
    Disconnected,
    NotGitRepo,
    Ready {
        root: PathBuf,
        remotes: Vec<GitHubRemote>,
        branch: Option<String>,
        upstream_remote: Option<String>,
    },
}

/// Run blocking `SharedHost` / `ureq` HTTPS work off the GPUI UI thread so
/// `lyrel_foundation::host::guard_off_ui()` is never tripped and slow remote or
/// network calls never stall frame rendering.
async fn off_ui<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = smol::channel::bounded(1);
    std::thread::Builder::new()
        .name("lyrel-github".into())
        .spawn(move || {
            let _ = tx.send_blocking(work());
        })
        .ok()?;
    rx.recv().await.ok()
}

fn is_zh() -> bool {
    current_language_code() == "zh-CN"
}

fn bi<'a>(en: &'a str, zh: &'a str) -> &'a str {
    if is_zh() { zh } else { en }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Localized relative timestamp (`just now`, `12m ago`, `3h ago`, `5d ago`).
pub(crate) fn relative_time(now: i64, timestamp: i64) -> String {
    if timestamp <= 0 {
        return String::new();
    }
    let delta = (now - timestamp).max(0);
    if delta < 60 {
        t(L10nKey::HomeTimeJustNow).to_string()
    } else if delta < 3600 {
        t_plural(L10nKey::HomeTimeMinutesAgo, (delta / 60) as usize, &[])
    } else if delta < 86_400 {
        t_plural(L10nKey::HomeTimeHoursAgo, (delta / 3600) as usize, &[])
    } else if delta < 30 * 86_400 {
        t_plural(L10nKey::HomeTimeDaysAgo, (delta / 86_400) as usize, &[])
    } else if delta < 365 * 86_400 {
        t_plural(
            L10nKey::HomeTimeMonthsAgo,
            (delta / (30 * 86_400)) as usize,
            &[],
        )
    } else {
        t(L10nKey::HomeTimeOverYearAgo).to_string()
    }
}

/// Short GitHub-style check duration (`18s`, `1m 12s`, `14m`, `2h 5m`).
pub(crate) fn short_duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) if m < 10 => format!("{m}m {s}s"),
        (0, m, _) => format!("{m}m"),
        (h, 0, _) => format!("{h}h"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

fn check_duration(check: &Check, now: i64) -> Option<String> {
    if check.started_at <= 0 {
        return None;
    }
    let end = match check.state {
        CheckState::Pending => now,
        _ if check.completed_at >= check.started_at => check.completed_at,
        _ => return None,
    };
    Some(short_duration(end - check.started_at))
}

fn runs_long(source: &str) -> bool {
    source.chars().count() > CLAMP_CHARS || source.lines().count() > CLAMP_LINES
}

/// Classify a GitHub API error into a localized headline + actionable hint,
/// plus whether showing the inline Token/Account Connect banner will help.
pub(crate) fn describe_github_error(
    err: &ApiError,
    authenticated: bool,
) -> (String, Option<String>, bool) {
    match err {
        ApiError::NotFound if !authenticated => (
            t(L10nKey::GitHubNotFoundSignedOut).to_string(),
            Some(t(L10nKey::GitHubSignInHint).to_string()),
            true,
        ),
        ApiError::NotFound => (t(L10nKey::GitHubNotFoundSignedIn).to_string(), None, false),
        ApiError::Unauthorized => (
            t(L10nKey::GitHubUnauthorized).to_string(),
            Some(t(L10nKey::GitHubSignInHint).to_string()),
            true,
        ),
        ApiError::RateLimited { reset } => {
            let now = now_unix();
            let mut hint = reset
                .filter(|at| *at > now)
                .map(|at| {
                    let mins = ((at - now + 59) / 60).max(1);
                    t_fmt(
                        L10nKey::GitHubRateLimitResetIn,
                        &[("minutes", &mins.to_string())],
                    )
                })
                .unwrap_or_default();
            if !authenticated {
                let sign_in = t(L10nKey::GitHubRateLimitSignedOut);
                hint = if hint.is_empty() {
                    sign_in.to_string()
                } else {
                    format!("{hint} · {sign_in}")
                };
            }
            (
                t(L10nKey::GitHubRateLimited).to_string(),
                (!hint.is_empty()).then_some(hint),
                !authenticated,
            )
        }
        ApiError::Forbidden(msg) => (
            t(L10nKey::GitHubForbidden).to_string(),
            (!msg.is_empty()).then(|| msg.clone()),
            !authenticated,
        ),
        ApiError::Network(msg) => (
            t(L10nKey::GitHubNetworkError).to_string(),
            (!msg.is_empty()).then(|| msg.clone()),
            false,
        ),
        ApiError::Http(status) => (
            t_fmt(L10nKey::GitHubHttpError, &[("status", &status.to_string())]),
            None,
            false,
        ),
        ApiError::Decode(msg) => (
            t(L10nKey::GitHubDecodeError).to_string(),
            (!msg.is_empty()).then(|| msg.clone()),
            false,
        ),
    }
}

/// Probe `gh auth token --hostname github.com` on a `SharedHost` when local
/// credentials are absent and the host supports controlled stdio processes.
fn resolve_token_from_host(host: &SharedHost, cwd: &std::path::Path) -> Option<Zeroizing<String>> {
    if !host.is_connected() || !host.supports_lsp_process() {
        return None;
    }
    let gh_path = host.resolve_executable("gh").ok().flatten()?;
    let spec = StdioProcessSpec::new(gh_path.to_string_lossy().into_owned())
        .args(["auth", "token", "--hostname", "github.com"])
        .cwd(cwd.to_path_buf());
    let handle = host.spawn_stdio(spec).ok()?;
    let mut stdout = Vec::new();
    let mut exit_code = None;
    while let Some(event) = handle.recv() {
        match event {
            StdioProcessEvent::Stdout(bytes) => {
                if stdout.len() + bytes.len() <= 8192 {
                    stdout.extend_from_slice(&bytes);
                }
            }
            StdioProcessEvent::Stderr(_) => {}
            StdioProcessEvent::Exited { code } => {
                exit_code = code;
                break;
            }
        }
    }
    if exit_code != Some(0) {
        return None;
    }
    let trimmed = std::str::from_utf8(&stdout).ok()?.trim().to_owned();
    (!trimmed.is_empty()).then(|| Zeroizing::new(trimmed))
}

fn resolve_github_auth(
    host: &SharedHost,
    cwd: &std::path::Path,
    manual_proxy: Option<&str>,
) -> ResolvedGitHubAuth {
    let mk_proxy = || lyrel_foundation::proxy::resolve("https://api.github.com", manual_proxy);

    let keychain_pat = OsCredentialStore
        .get(GITHUB_PAT_SERVICE, GITHUB_PAT_ACCOUNT)
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Some(pat_tok) = keychain_pat.as_deref().and_then(token::Token::new) {
        let transport: Arc<dyn Transport> = Arc::new(HttpTransport::new(Some(pat_tok), mk_proxy()));
        return ResolvedGitHubAuth {
            transport,
            origin: AuthOrigin::KeychainPat,
            has_keychain_pat: true,
        };
    }

    if let Some((tok, source)) = token::resolve_token_from_system() {
        let primary: Arc<dyn Transport> = Arc::new(HttpTransport::new(Some(tok), mk_proxy()));
        let transport: Arc<dyn Transport> = match source {
            TokenSource::GhCli => {
                let manual_proxy_owned = manual_proxy.map(str::to_owned);
                Arc::new(FallbackTransport::new(
                    primary,
                    Box::new(move || {
                        token::other_gh_accounts_from_system()
                            .into_iter()
                            .map(|(login, tok)| lyrel_insights::github::accounts::Account {
                                login,
                                transport: Arc::new(HttpTransport::new(
                                    Some(tok),
                                    lyrel_foundation::proxy::resolve(
                                        "https://api.github.com",
                                        manual_proxy_owned.as_deref(),
                                    ),
                                )),
                            })
                            .collect()
                    }),
                ))
            }
            TokenSource::Env(_) => primary,
        };
        let origin = match source {
            TokenSource::Env(_) => AuthOrigin::SystemEnv,
            TokenSource::GhCli => AuthOrigin::LocalGhCli,
        };
        return ResolvedGitHubAuth {
            transport,
            origin,
            has_keychain_pat: false,
        };
    }

    if let Some(host_tok) = resolve_token_from_host(host, cwd).and_then(|z| token::Token::new(&z)) {
        let transport: Arc<dyn Transport> =
            Arc::new(HttpTransport::new(Some(host_tok), mk_proxy()));
        return ResolvedGitHubAuth {
            transport,
            origin: AuthOrigin::HostGhCli,
            has_keychain_pat: false,
        };
    }

    ResolvedGitHubAuth {
        transport: Arc::new(HttpTransport::new(None, mk_proxy())),
        origin: AuthOrigin::Anonymous,
        has_keychain_pat: false,
    }
}

fn parse_upstream_remote(upstream: &str) -> Option<String> {
    let trimmed = upstream.trim();
    let (remote, branch) = trimmed.split_once('/')?;
    (!remote.is_empty() && !branch.is_empty()).then(|| remote.to_string())
}

fn fetch_list_for_ui_filter(
    transport: &dyn Transport,
    slug: &RepoSlug,
    kind: Kind,
    state: GitHubUiStateFilter,
    page: u32,
) -> Result<ListPage, ApiError> {
    match state {
        GitHubUiStateFilter::Open => api::list(
            transport,
            &ListQuery {
                slug: slug.clone(),
                kind,
                state: StateFilter::Open,
                label: None,
            },
            page,
        ),
        GitHubUiStateFilter::Closed => api::list(
            transport,
            &ListQuery {
                slug: slug.clone(),
                kind,
                state: StateFilter::Closed,
                label: None,
            },
            page,
        ),
        GitHubUiStateFilter::All => {
            let open = api::list(
                transport,
                &ListQuery {
                    slug: slug.clone(),
                    kind,
                    state: StateFilter::Open,
                    label: None,
                },
                page,
            )?;
            let closed = api::list(
                transport,
                &ListQuery {
                    slug: slug.clone(),
                    kind,
                    state: StateFilter::Closed,
                    label: None,
                },
                page,
            )?;
            let mut seen = HashSet::new();
            let mut merged = Vec::with_capacity(open.items.len() + closed.items.len());
            for item in open.items.into_iter().chain(closed.items) {
                if seen.insert(item.number) {
                    merged.push(item);
                }
            }
            merged.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.number.cmp(&a.number))
            });
            let next_page = match (open.next_page, closed.next_page) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            Ok(ListPage {
                items: merged,
                next_page,
            })
        }
    }
}

fn rollup_from_detail(detail: &Detail) -> PrRollup {
    let check = detail.checks.as_ref().and_then(Checks::rollup);
    let review = detail.reviewers.as_ref().and_then(|revs| {
        if revs
            .iter()
            .any(|r| r.state == ReviewState::ChangesRequested)
        {
            Some(ReviewState::ChangesRequested)
        } else if revs.iter().any(|r| r.state == ReviewState::Approved) {
            Some(ReviewState::Approved)
        } else if revs.iter().any(|r| r.state == ReviewState::Requested) {
            Some(ReviewState::Requested)
        } else if revs.iter().any(|r| r.state == ReviewState::Commented) {
            Some(ReviewState::Commented)
        } else {
            None
        }
    });
    PrRollup { check, review }
}

/// Interactive GitHub & Insights panel directly backed by `crates/lyrel-insights`.
pub(crate) struct InsightsPanel {
    host: SharedHost,
    cwd: PathBuf,
    active_tab: InsightsTab,

    // Repository & remote discovery state
    probe_generation: u64,
    repo_state: RepoProbeState,
    github_remotes: Vec<GitHubRemote>,
    preferred_remotes: HashMap<PathBuf, String>,

    // GitHub auth & connect UI
    auth: Option<ResolvedGitHubAuth>,
    auth_popover_open: bool,
    auth_notice: Option<String>,
    token_input: Option<Entity<InputState>>,
    search_input: Option<Entity<InputState>>,
    search_query: String,
    _subscriptions: Vec<Subscription>,

    // GitHub list & filters
    gh_kind: Kind,
    gh_state: GitHubUiStateFilter,
    label_filter: Option<String>,
    gh_list_generation: u64,
    gh_loaded_key: Option<ListKey>,
    gh_items: Vec<Item>,
    gh_next_page: Option<u32>,
    gh_loading: bool,
    gh_loading_more: bool,
    gh_error: Option<ApiError>,

    // Pinned current-branch PR & per-PR CI/review rollup cache
    branch_pull_generation: u64,
    branch_pull_key: Option<(RepoSlug, String, String)>,
    branch_pull: Option<Item>,
    pr_rollups: HashMap<(RepoSlug, u64), PrRollup>,
    prefetched_prs: HashSet<(RepoSlug, u64)>,

    // In-panel detail drill-down state
    detail_generation: u64,
    selected: Option<SelectedEntry>,
    unfolded: HashSet<(RepoSlug, u64, DetailFold)>,

    // Auxiliary insights fields preserved for callers & tests
    discovered_skills: Vec<DiscoveredSkillRow>,
    active_period: Period,
    pricing_catalog_url: &'static str,
    status_message: Option<String>,
    initial_probe_started: bool,
}

#[allow(dead_code)]
impl InsightsPanel {
    pub(crate) fn new(host: SharedHost, cwd: PathBuf) -> Self {
        let mut panel = Self {
            host,
            cwd,
            active_tab: InsightsTab::GitHub,
            probe_generation: 0,
            repo_state: RepoProbeState::Loading,
            github_remotes: Vec::new(),
            preferred_remotes: HashMap::new(),
            auth: None,
            auth_popover_open: false,
            auth_notice: None,
            token_input: None,
            search_input: None,
            search_query: String::new(),
            _subscriptions: Vec::new(),
            gh_kind: Kind::Pulls,
            gh_state: GitHubUiStateFilter::Open,
            label_filter: None,
            gh_list_generation: 0,
            gh_loaded_key: None,
            gh_items: Vec::new(),
            gh_next_page: None,
            gh_loading: false,
            gh_loading_more: false,
            gh_error: None,
            branch_pull_generation: 0,
            branch_pull_key: None,
            branch_pull: None,
            pr_rollups: HashMap::new(),
            prefetched_prs: HashSet::new(),
            detail_generation: 0,
            selected: None,
            unfolded: HashSet::new(),
            discovered_skills: Vec::new(),
            active_period: Period::LastSevenDays,
            pricing_catalog_url: pricing::CATALOG_URL,
            status_message: None,
            initial_probe_started: false,
        };
        if cfg!(test) {
            panel.refresh_sync_for_test();
        }
        panel
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        if self.cwd != cwd {
            self.cwd = cwd;
            self.gh_loaded_key = None;
            self.branch_pull_key = None;
            self.selected = None;
            self.refresh(cx);
        }
    }

    pub(crate) fn set_host(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        let changed = self.host.id() != host.id() || !Arc::ptr_eq(&self.host, &host);
        self.host = host;
        if changed {
            self.auth = None;
            self.gh_loaded_key = None;
            self.branch_pull_key = None;
            self.selected = None;
            self.refresh(cx);
        }
    }

    pub(crate) fn active_tab(&self) -> InsightsTab {
        self.active_tab
    }

    pub(crate) fn set_tab(&mut self, tab: InsightsTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        cx.notify();
    }

    pub(crate) fn github_remotes(&self) -> &[GitHubRemote] {
        &self.github_remotes
    }

    pub(crate) fn discovered_skills(&self) -> &[DiscoveredSkillRow] {
        &self.discovered_skills
    }

    pub(crate) fn pricing_catalog_url(&self) -> &'static str {
        self.pricing_catalog_url
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            self.refresh_sync_for_test();
            cx.notify();
            return;
        }
        self.initial_probe_started = true;
        self.auth = None;
        self.gh_loaded_key = None;
        self.branch_pull_key = None;
        self.prefetched_prs.clear();
        self.spawn_repo_probe(true, cx);
        cx.notify();
    }

    fn refresh_sync_for_test(&mut self) {
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let (repo_state, remotes, skills, status_msg) = crate::ui::off_ui_thread(|| {
            if !host.is_connected() {
                return (RepoProbeState::Disconnected, Vec::new(), Vec::new(), None);
            }
            let (repo_state, remotes) = match host.repo_root(&cwd) {
                Ok(Some(root)) => {
                    let remotes = host
                        .git(&root, &["remote", "-v"])
                        .ok()
                        .filter(|o| o.success())
                        .map(|o| github_remotes(&String::from_utf8_lossy(&o.stdout)))
                        .unwrap_or_default();
                    let branch = host
                        .git(&root, &["symbolic-ref", "-q", "--short", "HEAD"])
                        .ok()
                        .filter(|o| o.success())
                        .map(|o| o.stdout_trimmed())
                        .filter(|b| !b.is_empty());
                    let upstream_remote = host
                        .git(
                            &root,
                            &[
                                "rev-parse",
                                "--abbrev-ref",
                                "--symbolic-full-name",
                                "@{upstream}",
                            ],
                        )
                        .ok()
                        .filter(|o| o.success())
                        .and_then(|o| parse_upstream_remote(&o.stdout_trimmed()));
                    (
                        RepoProbeState::Ready {
                            root,
                            remotes: remotes.clone(),
                            branch,
                            upstream_remote,
                        },
                        remotes,
                    )
                }
                _ => (RepoProbeState::NotGitRepo, Vec::new()),
            };

            let home = host
                .agent_environment()
                .ok()
                .and_then(|env| {
                    env.get("USERPROFILE")
                        .or_else(|| env.get("HOME"))
                        .cloned()
                        .map(PathBuf::from)
                })
                .or_else(|| {
                    lyrel_foundation::core::config::config_dir_path()
                        .and_then(|p| p.parent().map(PathBuf::from))
                })
                .unwrap_or_else(|| cwd.clone());
            let req = ScanRequest::new(home)
                .with_project(cwd.clone())
                .with_working_directory(cwd);
            let (skills, msg) = match scan_skills(host.as_ref(), &req) {
                Ok(snapshot) => (
                    snapshot
                        .installations()
                        .iter()
                        .map(|s| DiscoveredSkillRow {
                            name: s.name().to_string(),
                            path: s.path().display().to_string(),
                        })
                        .collect(),
                    None,
                ),
                Err(err) => (Vec::new(), Some(format!("Skill scan: {err}"))),
            };
            (repo_state, remotes, skills, msg)
        });
        self.repo_state = repo_state;
        self.github_remotes = remotes;
        self.discovered_skills = skills;
        self.status_message = status_msg;
        self.initial_probe_started = true;
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let search = cx.new(|cx| {
                InputState::new(window, cx).placeholder(bi(
                    "Filter title, #number, author, branch…",
                    "筛选标题、#编号、作者、分支…",
                ))
            });
            let sub = cx.subscribe(&search, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            });
            self._subscriptions.push(sub);
            self.search_input = Some(search);
        }
        if self.token_input.is_none() {
            let token_state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("ghp_… / github_pat_…")
                    .masked(true)
            });
            let sub = cx.subscribe(&token_state, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.save_pat_token(cx);
                }
            });
            self._subscriptions.push(sub);
            self.token_input = Some(token_state);
        }
    }

    fn active_remote(&self) -> Option<&GitHubRemote> {
        let RepoProbeState::Ready { root, remotes, .. } = &self.repo_state else {
            return default_remote(&self.github_remotes, None);
        };
        let preferred = self.preferred_remotes.get(root).map(String::as_str);
        default_remote(remotes, preferred)
    }

    fn manual_proxy(cx: &App) -> Option<String> {
        cx.try_global::<Config>()
            .and_then(|cfg| cfg.http_proxy.clone())
    }

    fn spawn_repo_probe(&mut self, reload_detail: bool, cx: &mut Context<Self>) {
        self.probe_generation = self.probe_generation.wrapping_add(1);
        let generation = self.probe_generation;
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let manual_proxy = Self::manual_proxy(cx);
        let need_auth = self.auth.is_none();

        if matches!(
            self.repo_state,
            RepoProbeState::NotGitRepo | RepoProbeState::Disconnected
        ) {
            self.repo_state = RepoProbeState::Loading;
        }

        cx.spawn(async move |this, cx| {
            let outcome = off_ui(move || {
                if !host.is_connected() {
                    return (RepoProbeState::Disconnected, Vec::new(), None, Vec::new());
                }
                let (repo_state, remotes) = match host.repo_root(&cwd) {
                    Ok(Some(root)) => {
                        let remotes = host
                            .git(&root, &["remote", "-v"])
                            .ok()
                            .filter(|o| o.success())
                            .map(|o| github_remotes(&String::from_utf8_lossy(&o.stdout)))
                            .unwrap_or_default();
                        let branch = host
                            .git(&root, &["symbolic-ref", "-q", "--short", "HEAD"])
                            .ok()
                            .filter(|o| o.success())
                            .map(|o| o.stdout_trimmed())
                            .filter(|b| !b.is_empty());
                        let upstream_remote = host
                            .git(
                                &root,
                                &[
                                    "rev-parse",
                                    "--abbrev-ref",
                                    "--symbolic-full-name",
                                    "@{upstream}",
                                ],
                            )
                            .ok()
                            .filter(|o| o.success())
                            .and_then(|o| parse_upstream_remote(&o.stdout_trimmed()));
                        (
                            RepoProbeState::Ready {
                                root,
                                remotes: remotes.clone(),
                                branch,
                                upstream_remote,
                            },
                            remotes,
                        )
                    }
                    _ => (RepoProbeState::NotGitRepo, Vec::new()),
                };

                let auth =
                    need_auth.then(|| resolve_github_auth(&host, &cwd, manual_proxy.as_deref()));

                let skills = host
                    .agent_environment()
                    .ok()
                    .and_then(|env| {
                        env.get("USERPROFILE")
                            .or_else(|| env.get("HOME"))
                            .cloned()
                            .map(PathBuf::from)
                    })
                    .and_then(|home| {
                        let req = ScanRequest::new(home)
                            .with_project(cwd.clone())
                            .with_working_directory(cwd);
                        scan_skills(host.as_ref(), &req).ok()
                    })
                    .map(|snap| {
                        snap.installations()
                            .iter()
                            .map(|s| DiscoveredSkillRow {
                                name: s.name().to_string(),
                                path: s.path().display().to_string(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();

                (repo_state, remotes, auth, skills)
            })
            .await;

            let Some((repo_state, remotes, auth, skills)) = outcome else {
                return;
            };

            let _ = this.update(cx, |panel, cx| {
                if panel.probe_generation != generation {
                    return;
                }
                panel.repo_state = repo_state;
                panel.github_remotes = remotes;
                if !skills.is_empty() {
                    panel.discovered_skills = skills;
                }
                if let Some(resolved_auth) = auth {
                    panel.auth = Some(resolved_auth);
                }
                panel.ensure_list_and_branch_loaded(cx);
                if reload_detail && let Some(sel) = panel.selected.as_ref() {
                    let item = sel.item.clone();
                    let slug = sel.slug.clone();
                    panel.open_detail(slug, item, true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_list_and_branch_loaded(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let Some(remote) = self.active_remote().cloned() else {
            self.gh_items.clear();
            self.gh_next_page = None;
            self.gh_loading = false;
            self.gh_error = None;
            self.branch_pull = None;
            return;
        };

        let slug = remote.slug.clone();
        let key = ListKey {
            slug: slug.clone(),
            kind: self.gh_kind,
            state: self.gh_state,
        };
        if self.gh_loaded_key.as_ref() != Some(&key) {
            self.gh_loaded_key = Some(key.clone());
            self.gh_loading = true;
            self.gh_loading_more = false;
            self.gh_error = None;
            self.gh_list_generation = self.gh_list_generation.wrapping_add(1);
            let generation = self.gh_list_generation;
            let transport = auth.transport.clone();
            let kind = self.gh_kind;
            let state = self.gh_state;

            cx.spawn(async move |this, cx| {
                let slug_for_work = key.slug.clone();
                let res = off_ui(move || {
                    fetch_list_for_ui_filter(transport.as_ref(), &slug_for_work, kind, state, 1)
                })
                .await;
                let Some(res) = res else { return };
                let _ = this.update(cx, |panel, cx| {
                    if panel.gh_list_generation != generation
                        || panel.gh_loaded_key.as_ref() != Some(&key)
                    {
                        return;
                    }
                    panel.gh_loading = false;
                    match res {
                        Ok(page) => {
                            panel.gh_items = page.items;
                            panel.gh_next_page = page.next_page;
                            panel.gh_error = None;
                            panel.spawn_pr_rollups_prefetch(cx);
                        }
                        Err(err) => {
                            panel.gh_items.clear();
                            panel.gh_next_page = None;
                            panel.gh_error = Some(err);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        // Probe pinned current-branch Pull Request whenever branch or repo changes
        if let RepoProbeState::Ready {
            remotes,
            branch: Some(branch),
            upstream_remote,
            ..
        } = &self.repo_state
            && !matches!(branch.as_str(), "main" | "master" | "trunk" | "develop")
        {
            let head_owner = upstream_remote
                .as_deref()
                .and_then(|up| remotes.iter().find(|r| r.remote == up))
                .map(|r| r.slug.owner.clone())
                .unwrap_or_else(|| slug.owner.clone());
            let bp_key = (slug.clone(), head_owner.clone(), branch.clone());
            if self.branch_pull_key.as_ref() != Some(&bp_key) {
                self.branch_pull_key = Some(bp_key.clone());
                self.branch_pull_generation = self.branch_pull_generation.wrapping_add(1);
                let generation = self.branch_pull_generation;
                let transport = auth.transport;
                let branch_clone = branch.clone();
                let slug_clone = slug.clone();
                cx.spawn(async move |this, cx| {
                    let res = off_ui(move || {
                        let found = api::pull_for_branch(
                            transport.as_ref(),
                            &slug_clone,
                            &head_owner,
                            &branch_clone,
                        )
                        .ok()
                        .flatten();
                        let rollup = found.as_ref().and_then(|item| {
                            api::detail(transport.as_ref(), &slug_clone, item.number)
                                .ok()
                                .map(|d| (item.number, rollup_from_detail(&d)))
                        });
                        (found, rollup)
                    })
                    .await;
                    let Some((found, rollup)) = res else { return };
                    let _ = this.update(cx, |panel, cx| {
                        if panel.branch_pull_generation != generation
                            || panel.branch_pull_key.as_ref() != Some(&bp_key)
                        {
                            return;
                        }
                        if let Some((num, r)) = rollup {
                            panel.pr_rollups.insert((bp_key.0.clone(), num), r);
                        }
                        panel.branch_pull = found;
                        cx.notify();
                    });
                })
                .detach();
            }
        } else {
            self.branch_pull = None;
            self.branch_pull_key = None;
        }
    }

    fn spawn_pr_rollups_prefetch(&mut self, cx: &mut Context<Self>) {
        if self.gh_kind != Kind::Pulls {
            return;
        }
        let Some(auth) = self.auth.as_ref() else {
            return;
        };
        let Some(remote) = self.active_remote() else {
            return;
        };
        let slug = remote.slug.clone();
        let mut targets = Vec::new();
        for item in self.gh_items.iter().take(PREFETCH_PR_LIMIT) {
            let key = (slug.clone(), item.number);
            if !self.pr_rollups.contains_key(&key) && self.prefetched_prs.insert(key) {
                targets.push(item.number);
            }
        }
        if targets.is_empty() {
            return;
        }
        let transport = auth.transport.clone();
        cx.spawn(async move |this, cx| {
            let slug_work = slug.clone();
            let rollups = off_ui(move || {
                let mut out = Vec::new();
                for number in targets {
                    if let Ok(d) = api::detail(transport.as_ref(), &slug_work, number) {
                        out.push((number, rollup_from_detail(&d)));
                    }
                }
                out
            })
            .await;
            let Some(rollups) = rollups else { return };
            if rollups.is_empty() {
                return;
            }
            let _ = this.update(cx, |panel, cx| {
                for (num, rollup) in rollups {
                    panel.pr_rollups.insert((slug.clone(), num), rollup);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.gh_loading || self.gh_loading_more {
            return;
        }
        let Some(next_page) = self.gh_next_page else {
            return;
        };
        let Some(auth) = self.auth.as_ref() else {
            return;
        };
        let Some(key) = self.gh_loaded_key.clone() else {
            return;
        };
        self.gh_loading_more = true;
        let generation = self.gh_list_generation;
        let transport = auth.transport.clone();
        cx.spawn(async move |this, cx| {
            let slug = key.slug.clone();
            let kind = key.kind;
            let state = key.state;
            let res = off_ui(move || {
                fetch_list_for_ui_filter(transport.as_ref(), &slug, kind, state, next_page)
            })
            .await;
            let Some(res) = res else { return };
            let _ = this.update(cx, |panel, cx| {
                if panel.gh_list_generation != generation
                    || panel.gh_loaded_key.as_ref() != Some(&key)
                {
                    return;
                }
                panel.gh_loading_more = false;
                match res {
                    Ok(page) => {
                        let mut existing: HashSet<u64> =
                            panel.gh_items.iter().map(|i| i.number).collect();
                        for item in page.items {
                            if existing.insert(item.number) {
                                panel.gh_items.push(item);
                            }
                        }
                        panel.gh_next_page = page.next_page;
                    }
                    Err(err) => {
                        panel.gh_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_detail(
        &mut self,
        slug: RepoSlug,
        item: Item,
        force_reload: bool,
        cx: &mut Context<Self>,
    ) {
        let already_loaded = !force_reload
            && self.selected.as_ref().is_some_and(|s| {
                s.slug == slug && s.item.number == item.number && s.detail.is_some()
            });
        if already_loaded {
            return;
        }
        let previous_detail = self
            .selected
            .as_ref()
            .filter(|s| s.slug == slug && s.item.number == item.number)
            .and_then(|s| s.detail.clone());

        self.selected = Some(SelectedEntry {
            slug: slug.clone(),
            item: item.clone(),
            detail: previous_detail,
            loading: true,
            error: None,
            copied_branch: false,
        });
        let Some(auth) = self.auth.as_ref() else {
            return;
        };
        self.detail_generation = self.detail_generation.wrapping_add(1);
        let generation = self.detail_generation;
        let transport = auth.transport.clone();
        let number = item.number;

        cx.spawn(async move |this, cx| {
            let slug_work = slug.clone();
            let res = off_ui(move || api::detail(transport.as_ref(), &slug_work, number)).await;
            let Some(res) = res else { return };
            let _ = this.update(cx, |panel, cx| {
                if panel.detail_generation != generation {
                    return;
                }
                let Some(sel) = panel.selected.as_mut() else {
                    return;
                };
                if sel.slug != slug || sel.item.number != number {
                    return;
                }
                sel.loading = false;
                match res {
                    Ok(detail) => {
                        if detail.item.is_pr {
                            panel
                                .pr_rollups
                                .insert((slug.clone(), number), rollup_from_detail(&detail));
                        }
                        sel.item = detail.item.clone();
                        sel.detail = Some(Arc::new(detail));
                        sel.error = None;
                    }
                    Err(err) => {
                        sel.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_pat_token(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.token_input.as_ref() else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.auth_notice = Some(
                bi(
                    "Paste a GitHub Personal Access Token first.",
                    "请先粘贴 GitHub 个人访问令牌 (PAT)。",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let manual_proxy = Self::manual_proxy(cx);
        cx.spawn(async move |this, cx| {
            let res = off_ui(move || {
                OsCredentialStore
                    .set(GITHUB_PAT_SERVICE, GITHUB_PAT_ACCOUNT, &raw)
                    .map(|()| resolve_github_auth(&host, &cwd, manual_proxy.as_deref()))
                    .map_err(|e| e.to_string())
            })
            .await;
            let Some(res) = res else { return };
            let _ = this.update(cx, |panel, cx| {
                match res {
                    Ok(auth) => {
                        panel.auth = Some(auth);
                        panel.auth_popover_open = false;
                        panel.auth_notice = None;
                        panel.gh_loaded_key = None;
                        panel.branch_pull_key = None;
                        panel.ensure_list_and_branch_loaded(cx);
                        if let Some(sel) = panel.selected.as_ref() {
                            panel.open_detail(sel.slug.clone(), sel.item.clone(), true, cx);
                        }
                    }
                    Err(err) => {
                        panel.auth_notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_pat_token(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let manual_proxy = Self::manual_proxy(cx);
        cx.spawn(async move |this, cx| {
            let auth = off_ui(move || {
                let _ = OsCredentialStore.delete(GITHUB_PAT_SERVICE, GITHUB_PAT_ACCOUNT);
                resolve_github_auth(&host, &cwd, manual_proxy.as_deref())
            })
            .await;
            let Some(auth) = auth else { return };
            let _ = this.update(cx, |panel, cx| {
                panel.auth = Some(auth);
                panel.auth_notice = None;
                panel.gh_loaded_key = None;
                panel.branch_pull_key = None;
                panel.ensure_list_and_branch_loaded(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reprobe_gh_auth(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let manual_proxy = Self::manual_proxy(cx);
        cx.spawn(async move |this, cx| {
            let auth =
                off_ui(move || resolve_github_auth(&host, &cwd, manual_proxy.as_deref())).await;
            let Some(auth) = auth else { return };
            let _ = this.update(cx, |panel, cx| {
                panel.auth_notice = Some(match auth.origin {
                    AuthOrigin::KeychainPat => {
                        bi("Connected via saved PAT.", "已通过保存的 PAT 连接。").to_string()
                    }
                    AuthOrigin::SystemEnv => bi(
                        "Connected via GH_TOKEN / GITHUB_TOKEN.",
                        "已通过环境变量令牌连接。",
                    )
                    .to_string(),
                    AuthOrigin::LocalGhCli => {
                        bi("Connected via local gh CLI.", "已通过本地 gh CLI 连接。").to_string()
                    }
                    AuthOrigin::HostGhCli => bi(
                        "Connected via remote host gh CLI.",
                        "已通过远端主机 gh CLI 连接。",
                    )
                    .to_string(),
                    AuthOrigin::Anonymous => t(L10nKey::GitHubSignInHint).to_string(),
                });
                if auth.is_authenticated() {
                    panel.auth_popover_open = false;
                    panel.auth_notice = None;
                }
                panel.auth = Some(auth);
                panel.gh_loaded_key = None;
                panel.branch_pull_key = None;
                panel.ensure_list_and_branch_loaded(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn select_remote(&mut self, remote_name: String, cx: &mut Context<Self>) {
        if let RepoProbeState::Ready { root, .. } = &self.repo_state {
            self.preferred_remotes.insert(root.clone(), remote_name);
            self.selected = None;
            self.label_filter = None;
            self.gh_loaded_key = None;
            self.branch_pull_key = None;
            self.ensure_list_and_branch_loaded(cx);
            cx.notify();
        }
    }

    fn matches_filters(&self, item: &Item) -> bool {
        if let Some(wanted) = self.label_filter.as_deref()
            && !item.labels.iter().any(|l| l.name == wanted)
        {
            return false;
        }
        let q = self.search_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let num = format!("#{}", item.number);
        if num.contains(&q)
            || item.number.to_string().contains(&q)
            || item.title.to_ascii_lowercase().contains(&q)
            || item.author.to_ascii_lowercase().contains(&q)
            || item
                .labels
                .iter()
                .any(|l| l.name.to_ascii_lowercase().contains(&q))
        {
            return true;
        }
        if let Some(pull) = &item.pull
            && (pull.head_ref.to_ascii_lowercase().contains(&q)
                || pull.base_ref.to_ascii_lowercase().contains(&q))
        {
            return true;
        }
        false
    }

    fn toggle_fold(
        &mut self,
        slug: &RepoSlug,
        number: u64,
        fold: DetailFold,
        cx: &mut Context<Self>,
    ) {
        let key = (slug.clone(), number, fold);
        if !self.unfolded.remove(&key) {
            self.unfolded.insert(key);
        }
        cx.notify();
    }

    fn render_github_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let fg = theme.foreground;

        let RepoProbeState::Ready { remotes, .. } = &self.repo_state else {
            return h_flex()
                .h(px(34.))
                .px(px(10.))
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(border)
                .flex_none()
                .child(
                    div()
                        .text_size(rems(PANEL_TEXT_REM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(t(L10nKey::PanelGitHubTitle)),
                )
                .child(
                    Button::new("gh-header-refresh-empty")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Loader).xsmall())
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element();
        };

        let active = self.active_remote().cloned();
        let repo_selector: AnyElement = if remotes.len() > 1 {
            let current_name = active
                .as_ref()
                .map(|r| r.remote.clone())
                .unwrap_or_else(|| "origin".to_string());
            let label = active
                .as_ref()
                .map(|r| format!("{} · {}", r.remote, r.slug.full()))
                .unwrap_or_else(|| t(L10nKey::PanelGitHubTitle).to_string());
            let remotes_for_menu = remotes.clone();
            let this_entity = cx.entity();
            Button::new("gh-remote-dropdown")
                .ghost()
                .xsmall()
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(4.))
                        .max_w(px(190.))
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(PANEL_META_REM))
                                .child(label),
                        )
                        .child(Icon::new(IconName::ChevronDown).xsmall().text_color(muted)),
                )
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _window, _cx| {
                    for r in &remotes_for_menu {
                        let selected = r.remote == current_name;
                        let name = r.remote.clone();
                        let item_label = format!("{} · {}", r.remote, r.slug.full());
                        let entity = this_entity.clone();
                        menu =
                            menu.item(PopupMenuItem::new(item_label).checked(selected).on_click(
                                move |_, _w, app| {
                                    entity.update(app, |panel, cx| {
                                        panel.select_remote(name.clone(), cx);
                                    });
                                },
                            ));
                    }
                    menu
                })
                .into_any_element()
        } else if let Some(remote) = &active {
            div()
                .truncate()
                .text_size(rems(PANEL_TEXT_REM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(remote.slug.full())
                .into_any_element()
        } else {
            div()
                .text_size(rems(PANEL_TEXT_REM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(t(L10nKey::PanelGitHubTitle))
                .into_any_element()
        };

        let auth_label = match self.auth.as_ref().map(|a| a.origin) {
            Some(AuthOrigin::KeychainPat) => "PAT",
            Some(AuthOrigin::SystemEnv) => "ENV",
            Some(AuthOrigin::LocalGhCli) => "gh",
            Some(AuthOrigin::HostGhCli) => "ssh·gh",
            _ => bi("Connect", "连接"),
        };
        let is_authed = self.auth.as_ref().is_some_and(|a| a.is_authenticated());
        let repo_url = active
            .as_ref()
            .map(|r| format!("https://github.com/{}", r.slug.full()));

        h_flex()
            .h(px(34.))
            .px(px(8.))
            .gap(px(4.))
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border)
            .flex_none()
            .child(div().min_w_0().flex_1().child(repo_selector))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(3.))
                    .flex_none()
                    .child(
                        div()
                            .id("gh-auth-toggle")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .bg(if self.auth_popover_open {
                                theme.accent
                            } else if is_authed {
                                theme.success.opacity(0.14)
                            } else {
                                theme.secondary
                            })
                            .text_size(rems(10.5 / 16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if self.auth_popover_open {
                                theme.accent_foreground
                            } else if is_authed {
                                theme.success
                            } else {
                                muted
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auth_popover_open = !this.auth_popover_open;
                                cx.notify();
                            }))
                            .child(auth_label),
                    )
                    .when_some(repo_url, |row, url| {
                        row.child(
                            Button::new("gh-open-repo-web")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ExternalLink).xsmall())
                                .on_click(move |_, window, cx| {
                                    open_external_link(
                                        &url,
                                        ExternalLinkSource::GitHub,
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .child(
                        Button::new("gh-refresh-btn")
                            .ghost()
                            .xsmall()
                            .disabled(self.gh_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                            .child("↻"),
                    ),
            )
            .into_any_element()
    }

    fn render_auth_connect_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let auto_prompt = self.gh_error.as_ref().is_some_and(|err| {
            let authed = self.auth.as_ref().is_some_and(|a| a.is_authenticated());
            describe_github_error(err, authed).2
        });
        if !self.auth_popover_open && !auto_prompt {
            return None;
        }
        let theme = cx.theme();
        let has_pat = self.auth.as_ref().is_some_and(|a| a.has_keychain_pat);
        let status_line = match self.auth.as_ref().map(|a| a.origin) {
            Some(AuthOrigin::KeychainPat) => bi(
                "Authenticated with a Personal Access Token stored in your OS Keychain.",
                "已使用保存在系统凭据库中的 GitHub 个人访问令牌 (PAT) 认证。",
            ),
            Some(AuthOrigin::SystemEnv) => bi(
                "Authenticated via GH_TOKEN / GITHUB_TOKEN environment variable.",
                "已通过 GH_TOKEN / GITHUB_TOKEN 环境变量认证。",
            ),
            Some(AuthOrigin::LocalGhCli) => bi(
                "Authenticated via local GitHub CLI (`gh auth status`).",
                "已通过本地 GitHub CLI (`gh auth status`) 认证。",
            ),
            Some(AuthOrigin::HostGhCli) => bi(
                "Authenticated via remote host GitHub CLI (`gh auth token`).",
                "已通过远端主机 GitHub CLI (`gh auth token`) 认证。",
            ),
            _ => t(L10nKey::GitHubSignInHint),
        };

        let mut card = v_flex()
            .mx(px(8.))
            .mt(px(6.))
            .p(px(8.))
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.6))
            .flex_none()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(rems(PANEL_META_REM))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(bi("GitHub Authentication", "GitHub 身份认证")),
                    )
                    .when(self.auth_popover_open, |row| {
                        row.child(
                            div()
                                .id("gh-auth-close")
                                .cursor_pointer()
                                .px(px(4.))
                                .text_size(rems(PANEL_META_REM))
                                .text_color(theme.muted_foreground)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.auth_popover_open = false;
                                    cx.notify();
                                }))
                                .child("×"),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(rems(11.0 / 16.0))
                    .text_color(theme.muted_foreground)
                    .child(status_line),
            );

        if let Some(input) = &self.token_input {
            card = card.child(Input::new(input).xsmall().mask_toggle().cleanable(true));
        }

        if let Some(notice) = &self.auth_notice {
            card = card.child(
                div()
                    .text_size(rems(11.0 / 16.0))
                    .text_color(theme.warning)
                    .child(notice.clone()),
            );
        }

        card = card.child(
            h_flex()
                .items_center()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    Button::new("gh-save-pat")
                        .primary()
                        .xsmall()
                        .label(bi("Save Token", "保存令牌"))
                        .on_click(cx.listener(|this, _, _, cx| this.save_pat_token(cx))),
                )
                .child(
                    Button::new("gh-retry-cli-auth")
                        .ghost()
                        .xsmall()
                        .label(bi("Probe gh CLI", "检测 gh CLI"))
                        .on_click(cx.listener(|this, _, _, cx| this.reprobe_gh_auth(cx))),
                )
                .when(has_pat, |row| {
                    row.child(
                        Button::new("gh-clear-pat")
                            .ghost()
                            .xsmall()
                            .label(bi("Clear PAT", "清除 PAT"))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_pat_token(cx))),
                    )
                }),
        );

        Some(card.into_any_element())
    }

    fn render_filter_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let pill = |id: &'static str, label: String, active: bool| {
            div()
                .id(id)
                .px(px(7.))
                .py(px(2.5))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(rems(PANEL_META_REM))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .bg(if active {
                    theme.accent
                } else {
                    gpui_kit::transparent_black()
                })
                .text_color(if active {
                    theme.accent_foreground
                } else {
                    theme.muted_foreground
                })
                .hover(|s| if active { s } else { s.bg(theme.secondary) })
                .child(label)
        };

        let kind_bar = h_flex()
            .items_center()
            .justify_between()
            .gap(px(4.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        pill(
                            "gh-kind-pulls",
                            t(L10nKey::GitHubPulls).to_string(),
                            self.gh_kind == Kind::Pulls,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.gh_kind != Kind::Pulls {
                                this.gh_kind = Kind::Pulls;
                                this.gh_loaded_key = None;
                                this.ensure_list_and_branch_loaded(cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        pill(
                            "gh-kind-issues",
                            t(L10nKey::GitHubIssues).to_string(),
                            self.gh_kind == Kind::Issues,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.gh_kind != Kind::Issues {
                                this.gh_kind = Kind::Issues;
                                this.gh_loaded_key = None;
                                this.ensure_list_and_branch_loaded(cx);
                                cx.notify();
                            }
                        })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        pill(
                            "gh-state-open",
                            t(L10nKey::GitHubOpen).to_string(),
                            self.gh_state == GitHubUiStateFilter::Open,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.gh_state != GitHubUiStateFilter::Open {
                                this.gh_state = GitHubUiStateFilter::Open;
                                this.gh_loaded_key = None;
                                this.ensure_list_and_branch_loaded(cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        pill(
                            "gh-state-closed",
                            t(L10nKey::GitHubClosed).to_string(),
                            self.gh_state == GitHubUiStateFilter::Closed,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.gh_state != GitHubUiStateFilter::Closed {
                                this.gh_state = GitHubUiStateFilter::Closed;
                                this.gh_loaded_key = None;
                                this.ensure_list_and_branch_loaded(cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        pill(
                            "gh-state-all",
                            bi("All", "全部").to_string(),
                            self.gh_state == GitHubUiStateFilter::All,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.gh_state != GitHubUiStateFilter::All {
                                this.gh_state = GitHubUiStateFilter::All;
                                this.gh_loaded_key = None;
                                this.ensure_list_and_branch_loaded(cx);
                                cx.notify();
                            }
                        })),
                    ),
            );

        let mut bar = v_flex()
            .px(px(8.))
            .py(px(6.))
            .gap(px(6.))
            .border_b_1()
            .border_color(theme.border)
            .flex_none()
            .child(kind_bar);

        if let Some(search) = &self.search_input {
            bar = bar.child(Input::new(search).xsmall().cleanable(true));
        }

        if let Some(active_label) = &self.label_filter {
            bar = bar.child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(rems(11.0 / 16.0))
                            .text_color(theme.muted_foreground)
                            .child(t(L10nKey::GitHubFilterByLabel)),
                    )
                    .child(
                        h_flex()
                            .id("gh-clear-active-label")
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(1.5))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .bg(theme.accent)
                            .text_size(rems(11.0 / 16.0))
                            .text_color(theme.accent_foreground)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.label_filter = None;
                                cx.notify();
                            }))
                            .child(active_label.clone())
                            .child("×"),
                    ),
            );
        }

        bar.into_any_element()
    }

    fn render_pinned_branch_card(
        &self,
        slug: &RepoSlug,
        branch: &str,
        pr: &Item,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let rollup = self.pr_rollups.get(&(slug.clone(), pr.number));
        let slug_click = slug.clone();
        let pr_click = pr.clone();

        v_flex()
            .id("gh-pinned-branch-pr")
            .mx(px(8.))
            .mt(px(8.))
            .mb(px(4.))
            .p(px(8.))
            .gap(px(4.))
            .rounded(px(7.))
            .border_1()
            .border_color(theme.ring.opacity(0.45))
            .bg(theme.secondary.opacity(0.55))
            .cursor_pointer()
            .hover(|s| s.bg(theme.secondary))
            .flex_none()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_detail(slug_click.clone(), pr_click.clone(), false, cx);
            }))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .min_w_0()
                            .child(
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(theme.primary.opacity(0.16))
                                    .text_size(rems(10.5 / 16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary)
                                    .child(t(L10nKey::GitHubThisBranch)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(rems(11.0 / 16.0))
                                    .text_color(theme.muted_foreground)
                                    .child(branch.to_string()),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .flex_none()
                            .when_some(rollup.and_then(|r| r.check), |row, st| {
                                row.child(render_check_glyph(st, cx))
                            })
                            .when_some(rollup.and_then(|r| r.review), |row, rev| {
                                row.child(render_review_badge(rev, cx))
                            })
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(rems(11.0 / 16.0))
                                    .text_color(theme.muted_foreground)
                                    .child(format!("#{}", pr.number)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(render_item_state_glyph(pr.state, pr.is_pr, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(PANEL_TEXT_REM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(pr.title.clone()),
                    ),
            )
            .into_any_element()
    }

    /// Render a single PR or Issue list row, including optional stacked PR tree
    /// box-drawing connectors (`lyrel_insights::github::stack`).
    fn render_list_row(
        &self,
        slug: &RepoSlug,
        item: &Item,
        stack_prefix: &[Cell],
        stack_arrow: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let hover_bg = cx
            .try_global::<presets::Surfaces>()
            .map(|s| rgb(s.sidebar.hover).into())
            .unwrap_or(theme.secondary);
        let rollup = self.pr_rollups.get(&(slug.clone(), item.number));
        let slug_click = slug.clone();
        let item_click = item.clone();

        // Stacked PR hierarchy connectors adapted from `lyrel_insights::github::stack`.
        let prefix_text: Option<String> = (!stack_prefix.is_empty() || stack_arrow).then(|| {
            let mut s = String::new();
            for cell in stack_prefix {
                match cell {
                    Cell::Empty => s.push_str("  "),
                    Cell::Pipe => s.push_str("│ "),
                    Cell::Node {
                        up: true,
                        down: true,
                    } => s.push_str("├─"),
                    Cell::Node {
                        up: false,
                        down: true,
                    } => s.push_str("┌─"),
                    Cell::Node {
                        up: true,
                        down: false,
                    } => s.push_str("└─"),
                    Cell::Node {
                        up: false,
                        down: false,
                    } => s.push_str("• "),
                    Cell::Join => s.push_str("╯ "),
                }
            }
            if stack_arrow {
                s.push_str("↳ ");
            }
            s
        });

        let age = relative_time(now, item.updated_at);
        let branch_summary = item
            .pull
            .as_ref()
            .filter(|p| !p.head_ref.is_empty())
            .map(|p| format!("{} → {}", p.head_ref, p.base_ref));

        v_flex()
            .id(ElementId::NamedInteger("gh-list-item".into(), item.number))
            .mx(px(6.))
            .px(px(8.))
            .py(px(6.))
            .gap(px(3.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .flex_none()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_detail(slug_click.clone(), item_click.clone(), false, cx);
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(5.))
                    .min_w_0()
                    .when_some(prefix_text, |row, prefix| {
                        row.child(
                            div()
                                .flex_none()
                                .font_family(theme.mono_font_family.clone())
                                .text_size(rems(11.0 / 16.0))
                                .text_color(theme.muted_foreground)
                                .child(prefix),
                        )
                    })
                    .child(render_item_state_glyph(item.state, item.is_pr, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(PANEL_TEXT_REM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(item.title.clone()),
                    )
                    .when_some(rollup.and_then(|r| r.check), |row, st| {
                        row.child(render_check_glyph(st, cx))
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .pl(px(18.))
                    .text_size(rems(11.0 / 16.0))
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .child(format!("#{}", item.number)),
                    )
                    .child(format!("@{}", item.author))
                    .when(!age.is_empty(), |row| row.child(format!("· {age}")))
                    .when(item.comments > 0, |row| {
                        row.child(format!("· 💬 {}", item.comments))
                    })
                    .when_some(rollup.and_then(|r| r.review), |row, rev| {
                        row.child(render_review_badge(rev, cx))
                    }),
            )
            .when_some(branch_summary, |col, br| {
                col.child(
                    div()
                        .pl(px(18.))
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .text_size(rems(10.5 / 16.0))
                        .text_color(theme.muted_foreground.opacity(0.85))
                        .child(br),
                )
            })
            .when(!item.labels.is_empty(), |col| {
                let labels = item.labels.clone();
                col.child(
                    h_flex()
                        .pl(px(18.))
                        .pt(px(1.))
                        .flex_wrap()
                        .gap(px(4.))
                        .children(labels.into_iter().take(5).enumerate().map(|(ix, lbl)| {
                            let name_for_click = lbl.name.clone();
                            render_label_chip(
                                ElementId::Name(format!("gh-lbl-{}-{ix}", item.number).into()),
                                &lbl,
                                cx,
                            )
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.label_filter.as_deref() == Some(name_for_click.as_str())
                                    {
                                        this.label_filter = None;
                                    } else {
                                        this.label_filter = Some(name_for_click.clone());
                                    }
                                    cx.notify();
                                },
                            ))
                        })),
                )
            })
            .into_any_element()
    }

    fn render_list_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let mono_font = cx.theme().mono_font_family.clone();
        let muted_col = cx.theme().muted_foreground;
        let border_col = cx.theme().border;
        match &self.repo_state {
            RepoProbeState::Loading => {
                return render_empty_state(t(L10nKey::PanelLoading), None, cx);
            }
            RepoProbeState::Disconnected => {
                return render_empty_state(
                    t(L10nKey::StatusRemoteDisconnected),
                    Some(bi(
                        "Reconnect the remote workspace to query its GitHub remotes.",
                        "重新连接远程工作区后即可读取其 GitHub 远端。",
                    )),
                    cx,
                );
            }
            RepoProbeState::NotGitRepo => {
                return render_empty_state(
                    t(L10nKey::PanelNotAGitRepo),
                    Some(t(L10nKey::PanelNotAGitRepoHint)),
                    cx,
                );
            }
            RepoProbeState::Ready { remotes, .. } if remotes.is_empty() => {
                return render_empty_state(
                    t(L10nKey::GitHubNoRemote),
                    Some(t(L10nKey::GitHubNoRemoteHint)),
                    cx,
                );
            }
            RepoProbeState::Ready { .. } => {}
        }

        let Some(remote) = self.active_remote() else {
            return render_empty_state(
                t(L10nKey::GitHubNoRemote),
                Some(t(L10nKey::GitHubNoRemoteHint)),
                cx,
            );
        };
        let slug = &remote.slug;
        let current_branch = match &self.repo_state {
            RepoProbeState::Ready { branch, .. } => branch.as_deref(),
            _ => None,
        };

        let mut list = v_flex()
            .id("gh-items-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(4.))
            .overflow_y_scroll();

        if let Some(banner) = self.render_auth_connect_banner(cx) {
            list = list.child(banner);
        }

        if let (Some(branch), Some(pinned)) = (current_branch, self.branch_pull.as_ref()) {
            list = list.child(self.render_pinned_branch_card(slug, branch, pinned, cx));
        }

        if let Some(err) = &self.gh_error {
            let authed = self.auth.as_ref().is_some_and(|a| a.is_authenticated());
            let (headline, hint, _) = describe_github_error(err, authed);
            list = list.child(div().flex_none().child(render_empty_state(
                &headline,
                hint.as_deref(),
                cx,
            )));
            return list.into_any_element();
        }

        if self.gh_loading && self.gh_items.is_empty() {
            list = list.child(div().flex_none().child(render_empty_state(
                t(L10nKey::PanelLoading),
                None,
                cx,
            )));
            return list.into_any_element();
        }

        let filtered: Vec<Item> = self
            .gh_items
            .iter()
            .filter(|i| self.matches_filters(i))
            .cloned()
            .collect();

        if filtered.is_empty() {
            let empty_msg = if self.gh_kind == Kind::Pulls {
                t(L10nKey::GitHubNoPulls)
            } else {
                t(L10nKey::GitHubNoIssues)
            };
            list = list.child(
                div()
                    .flex_none()
                    .child(render_empty_state(empty_msg, None, cx)),
            );
            return list.into_any_element();
        }

        let now = now_unix();
        if self.gh_kind == Kind::Pulls {
            for row in stack_order(&filtered) {
                match row {
                    StackRow::Trunk { source_ix } => {
                        let base = filtered
                            .get(source_ix)
                            .and_then(|it| it.pull.as_ref())
                            .map(|p| p.base_ref.as_str())
                            .unwrap_or("main");
                        list = list.child(
                            h_flex()
                                .mx(px(10.))
                                .mt(px(6.))
                                .mb(px(2.))
                                .gap(px(6.))
                                .items_center()
                                .flex_none()
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(rems(10.5 / 16.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(muted_col)
                                        .child(format!("base: {base}")),
                                )
                                .child(div().flex_1().h(px(1.)).bg(border_col.opacity(0.6))),
                        );
                    }
                    StackRow::Item { source_ix, cells } => {
                        if let Some(item) = filtered.get(source_ix) {
                            let show_cells = if cells.len() > 1
                                || cells.iter().any(|c| {
                                    matches!(
                                        c,
                                        Cell::Node { up: true, .. }
                                            | Cell::Node { down: true, .. }
                                            | Cell::Pipe
                                            | Cell::Join
                                    )
                                }) {
                                cells.as_slice()
                            } else {
                                &[]
                            };
                            list = list.child(
                                self.render_list_row(slug, item, show_cells, false, now, cx),
                            );
                        }
                    }
                }
            }
        } else {
            for item in &filtered {
                list = list.child(self.render_list_row(slug, item, &[], false, now, cx));
            }
        }

        if self.gh_next_page.is_some() {
            list = list.child(
                div().px(px(10.)).py(px(8.)).flex_none().child(
                    Button::new("gh-load-more")
                        .ghost()
                        .small()
                        .w_full()
                        .disabled(self.gh_loading_more)
                        .label(if self.gh_loading_more {
                            t(L10nKey::PanelLoading).to_string()
                        } else {
                            t(L10nKey::GitHubLoadMore).to_string()
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                ),
            );
        }

        list.into_any_element()
    }

    fn render_detail_view(&self, entry: &SelectedEntry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let item = entry
            .detail
            .as_ref()
            .map(|d| &d.item)
            .unwrap_or(&entry.item);
        let slug = &entry.slug;
        let number = item.number;
        let now = now_unix();
        let html_url = item.html_url.clone();
        let head_branch = entry
            .detail
            .as_ref()
            .and_then(|d| d.pull.as_ref().map(|p| p.head_ref.clone()))
            .or_else(|| item.pull.as_ref().map(|p| p.head_ref.clone()));

        let top_bar = h_flex()
            .h(px(34.))
            .px(px(8.))
            .gap(px(4.))
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .flex_none()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(
                        Button::new("gh-detail-back")
                            .ghost()
                            .xsmall()
                            .label(format!("← {}", bi("Back", "返回")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(rems(PANEL_META_REM))
                            .text_color(theme.muted_foreground)
                            .child(format!("{}#{number}", slug.full())),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(3.))
                    .flex_none()
                    .when_some(head_branch.clone(), |row, branch| {
                        let copied = entry.copied_branch;
                        row.child(
                            Button::new("gh-detail-copy-branch")
                                .ghost()
                                .xsmall()
                                .label(if copied {
                                    t(L10nKey::SettingsCopied).to_string()
                                } else {
                                    t(L10nKey::StatusCheckoutCopyBranch).to_string()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        branch.clone(),
                                    ));
                                    if let Some(sel) = this.selected.as_mut() {
                                        sel.copied_branch = true;
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("gh-detail-open-external")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ExternalLink).xsmall())
                            .on_click(move |_, window, cx| {
                                open_external_link(
                                    &html_url,
                                    ExternalLinkSource::GitHub,
                                    window,
                                    cx,
                                );
                            }),
                    ),
            );

        let mut scroll = v_flex()
            .id("gh-detail-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(10.))
            .gap(px(10.))
            .overflow_y_scroll();

        // Title + State Pill + Author + Branch refs
        let (state_label, state_color) = item_state_label_and_color(item.state, item.is_pr, cx);
        let opened_age = relative_time(now, item.created_at);
        let pull_info: Option<&PullInfo> = entry.detail.as_ref().and_then(|d| d.pull.as_ref());

        let mut header_block = v_flex()
            .px(px(12.))
            .gap(px(6.))
            .flex_none()
            .child(
                div()
                    .text_size(rems(14.0 / 16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(item.title.clone()),
            )
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(99.))
                            .bg(state_color.opacity(0.16))
                            .text_size(rems(11.0 / 16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(state_color)
                            .child(render_item_state_glyph(item.state, item.is_pr, cx))
                            .child(state_label),
                    )
                    .child(
                        div()
                            .text_size(rems(PANEL_META_REM))
                            .text_color(theme.muted_foreground)
                            .child(if opened_age.is_empty() {
                                format!("@{}", item.author)
                            } else {
                                format!("@{} · {opened_age}", item.author)
                            }),
                    ),
            );

        if let Some(refs) = item.pull.as_ref() {
            header_block = header_block.child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(theme.secondary)
                            .font_family(theme.mono_font_family.clone())
                            .text_size(rems(11.0 / 16.0))
                            .text_color(theme.foreground)
                            .child(format!("{} ← {}", refs.base_ref, refs.head_ref)),
                    )
                    .when_some(pull_info, |row, p| {
                        row.child(
                            h_flex()
                                .items_center()
                                .gap(px(4.))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(rems(11.0 / 16.0))
                                .child(
                                    div()
                                        .text_color(theme.success)
                                        .child(format!("+{}", p.additions)),
                                )
                                .child(
                                    div()
                                        .text_color(theme.danger)
                                        .child(format!("−{}", p.deletions)),
                                )
                                .when(p.commits > 0, |r| {
                                    r.child(div().text_color(theme.muted_foreground).child(
                                        format!(
                                            "· {}",
                                            t_plural(
                                                L10nKey::GitHubCommits,
                                                p.commits as usize,
                                                &[]
                                            )
                                        ),
                                    ))
                                }),
                        )
                    }),
            );
        }

        if let Some(detail) = entry.detail.as_ref()
            && let Some(pull) = detail.pull.as_ref()
            && let Some(ready) = readiness(
                item.state,
                pull.merge_state,
                detail.checks.as_ref(),
                detail.reviewers.as_deref(),
            )
        {
            header_block = header_block.child(render_readiness_line(ready, cx));
        }

        if !item.labels.is_empty() {
            header_block = header_block.child(h_flex().flex_wrap().gap(px(4.)).children(
                item.labels.iter().enumerate().map(|(ix, lbl)| {
                    render_label_chip(
                        ElementId::Name(format!("gh-detail-lbl-{ix}").into()),
                        lbl,
                        cx,
                    )
                }),
            ));
        }

        scroll = scroll.child(header_block);

        if let Some(detail) = entry.detail.as_ref() {
            if let Some(checks) = detail.checks.as_ref()
                && (!checks.items.is_empty() || checks.counted() > 0)
            {
                scroll = scroll.child(div().flex_none().child(self.render_checks_section(
                    slug,
                    number,
                    checks,
                    &item.html_url,
                    cx,
                )));
            }

            if let Some(reviewers) = detail.reviewers.as_ref()
                && !reviewers.is_empty()
            {
                scroll = scroll.child(
                    div()
                        .flex_none()
                        .child(self.render_reviews_section(slug, number, reviewers, cx)),
                );
            }

            // Description body
            scroll = scroll.child(div().flex_none().child(self.render_clamped_markdown(
                format!("gh-detail-body-{}-{number}", slug.full()),
                &detail.body,
                t(L10nKey::GitHubNoDescription),
                slug,
                number,
                DetailFold::Body,
                cx,
            )));

            if let Some(files) = detail.files.as_ref()
                && !files.is_empty()
            {
                scroll = scroll.child(div().flex_none().child(self.render_files_section(
                    slug,
                    number,
                    files,
                    detail.files_truncated,
                    &item.html_url,
                    cx,
                )));
            }

            scroll = scroll.child(
                div()
                    .flex_none()
                    .child(self.render_comments_section(slug, number, detail, now, cx)),
            );
        } else if entry.loading {
            scroll = scroll.child(div().flex_none().child(render_empty_state(
                t(L10nKey::PanelLoading),
                None,
                cx,
            )));
        }

        if let Some(err) = &entry.error {
            let authed = self.auth.as_ref().is_some_and(|a| a.is_authenticated());
            let (headline, hint, _) = describe_github_error(err, authed);
            scroll = scroll.child(div().flex_none().child(render_empty_state(
                &headline,
                hint.as_deref(),
                cx,
            )));
        }

        v_flex()
            .size_full()
            .min_h_0()
            .child(top_bar)
            .child(scroll)
            .into_any_element()
    }

    fn render_clamped_markdown(
        &self,
        id: String,
        source: &str,
        empty: &str,
        slug: &RepoSlug,
        number: u64,
        fold: DetailFold,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let block = render_markdown_block(id.clone(), source, empty, cx);
        if !runs_long(source) {
            return block;
        }
        let unfolded = self
            .unfolded
            .contains(&(slug.clone(), number, fold.clone()));
        let slug_click = slug.clone();
        v_flex()
            .gap(px(4.))
            .child(if unfolded {
                block
            } else {
                div()
                    .max_h(rems(CLAMP_HEIGHT_REM))
                    .overflow_hidden()
                    .child(block)
                    .into_any_element()
            })
            .child(
                div()
                    .id(SharedString::from(format!("{id}-toggle")))
                    .px(px(12.))
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(cx.theme().link)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(&slug_click, number, fold.clone(), cx);
                    }))
                    .child(if unfolded {
                        t(L10nKey::GitHubShowLess).to_string()
                    } else {
                        t(L10nKey::GitHubShowFullText).to_string()
                    }),
            )
            .into_any_element()
    }

    fn render_checks_section(
        &self,
        slug: &RepoSlug,
        number: u64,
        checks: &Checks,
        html_url: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let unfolded = self
            .unfolded
            .contains(&(slug.clone(), number, DetailFold::Checks));
        let counted = checks.counted();
        let summary = if counted == 0 {
            t(L10nKey::GitHubChecksNoneCounted).to_string()
        } else {
            t_fmt(
                L10nKey::GitHubChecksPassed,
                &[
                    ("passed", &checks.count(CheckState::Passed).to_string()),
                    ("total", &counted.to_string()),
                ],
            )
        };
        let foldable = checks.items.len() > CHECKS_FOLD_AT;
        let limit = if foldable && !unfolded {
            CHECKS_FOLD_AT - 1
        } else {
            checks.items.len()
        };
        let now = now_unix();
        let mut rows = v_flex().px(px(12.)).gap(px(3.));

        for (ix, check) in checks.items.iter().enumerate().take(limit) {
            let dur = check_duration(check, now);
            let url = check
                .url
                .as_ref()
                .filter(|u| markdown::is_safe_target(u))
                .cloned();
            rows = rows.child(
                h_flex()
                    .id(("gh-check-row", ix))
                    .items_center()
                    .gap(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .when(url.is_some(), |r| {
                        r.cursor_pointer().hover(|s| s.bg(theme.secondary))
                    })
                    .when_some(url, |r, link| {
                        r.on_click(move |_, window, cx| {
                            open_external_link(&link, ExternalLinkSource::GitHub, window, cx);
                        })
                    })
                    .child(render_check_glyph(check.state, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(PANEL_META_REM))
                            .text_color(theme.foreground)
                            .child(check.name.clone()),
                    )
                    .when_some(dur, |r, d| {
                        r.child(
                            div()
                                .flex_none()
                                .font_family(theme.mono_font_family.clone())
                                .text_size(rems(10.5 / 16.0))
                                .text_color(theme.muted_foreground)
                                .child(d),
                        )
                    }),
            );
        }

        if foldable {
            let slug_click = slug.clone();
            rows = rows.child(
                div()
                    .id("gh-checks-fold-toggle")
                    .pt(px(2.))
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.link)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(&slug_click, number, DetailFold::Checks, cx);
                    }))
                    .child(if unfolded {
                        t(L10nKey::GitHubShowLess).to_string()
                    } else {
                        format!(
                            "{} ({})",
                            bi("Show all checks", "显示全部检查"),
                            checks.items.len()
                        )
                    }),
            );
        }
        if checks.truncated {
            let checks_url = format!("{html_url}/checks");
            rows = rows.child(
                div()
                    .id("gh-checks-more-web")
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.link)
                    .on_click(move |_, window, cx| {
                        open_external_link(&checks_url, ExternalLinkSource::GitHub, window, cx);
                    })
                    .child(t(L10nKey::GitHubMoreOnGitHub)),
            );
        }

        v_flex()
            .gap(px(4.))
            .pt(px(6.))
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .child(
                h_flex()
                    .px(px(12.))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(rems(PANEL_META_REM))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(t(L10nKey::GitHubChecks)),
                    )
                    .child(
                        div()
                            .text_size(rems(11.0 / 16.0))
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    ),
            )
            .child(rows)
            .into_any_element()
    }

    fn render_reviews_section(
        &self,
        slug: &RepoSlug,
        number: u64,
        reviewers: &[Reviewer],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let unfolded = self
            .unfolded
            .contains(&(slug.clone(), number, DetailFold::Reviews));
        let foldable = reviewers.len() > REVIEWERS_FOLD_AT;
        let limit = if foldable && !unfolded {
            REVIEWERS_FOLD_AT - 1
        } else {
            reviewers.len()
        };

        let mut rows = v_flex().px(px(12.)).gap(px(3.));
        for r in reviewers.iter().take(limit) {
            rows = rows.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(PANEL_META_REM))
                            .text_color(theme.foreground)
                            .child(format!("@{}", r.login)),
                    )
                    .child(render_review_badge(r.state, cx)),
            );
        }
        if foldable {
            let slug_click = slug.clone();
            rows = rows.child(
                div()
                    .id("gh-reviews-fold-toggle")
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.link)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(&slug_click, number, DetailFold::Reviews, cx);
                    }))
                    .child(if unfolded {
                        t(L10nKey::GitHubShowLess).to_string()
                    } else {
                        t_plural(L10nKey::GitHubShowAllReviewers, reviewers.len(), &[])
                    }),
            );
        }

        v_flex()
            .gap(px(4.))
            .pt(px(6.))
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .child(
                div()
                    .px(px(12.))
                    .text_size(rems(PANEL_META_REM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(t(L10nKey::GitHubReviews)),
            )
            .child(rows)
            .into_any_element()
    }

    fn render_files_section(
        &self,
        slug: &RepoSlug,
        number: u64,
        files: &[PrFile],
        truncated: bool,
        html_url: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let unfolded = self
            .unfolded
            .contains(&(slug.clone(), number, DetailFold::Files));
        let foldable = files.len() > FILES_FOLD_AT;
        let limit = if foldable && !unfolded {
            FILES_FOLD_AT - 1
        } else {
            files.len()
        };

        let mut rows = v_flex().px(px(12.)).gap(px(3.));
        for f in files.iter().take(limit) {
            rows = rows.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(rems(11.0 / 16.0))
                            .text_color(theme.foreground)
                            .child(f.path.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(px(4.))
                            .font_family(theme.mono_font_family.clone())
                            .text_size(rems(10.5 / 16.0))
                            .child(
                                div()
                                    .text_color(theme.success)
                                    .child(format!("+{}", f.additions)),
                            )
                            .child(
                                div()
                                    .text_color(theme.danger)
                                    .child(format!("−{}", f.deletions)),
                            ),
                    ),
            );
        }
        if foldable {
            let slug_click = slug.clone();
            rows = rows.child(
                div()
                    .id("gh-files-fold-toggle")
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.link)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(&slug_click, number, DetailFold::Files, cx);
                    }))
                    .child(if unfolded {
                        t(L10nKey::GitHubShowLess).to_string()
                    } else {
                        t_plural(L10nKey::GitHubShowAllFiles, files.len(), &[])
                    }),
            );
        }
        if truncated {
            let files_url = format!("{html_url}/files");
            rows = rows.child(
                div()
                    .id("gh-files-more-web")
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.link)
                    .on_click(move |_, window, cx| {
                        open_external_link(&files_url, ExternalLinkSource::GitHub, window, cx);
                    })
                    .child(t(L10nKey::GitHubMoreOnGitHub)),
            );
        }

        v_flex()
            .gap(px(4.))
            .pt(px(6.))
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .child(
                div()
                    .px(px(12.))
                    .text_size(rems(PANEL_META_REM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(t_plural(L10nKey::ScmFilesChanged, files.len(), &[])),
            )
            .child(rows)
            .into_any_element()
    }

    fn render_comments_section(
        &self,
        slug: &RepoSlug,
        number: u64,
        detail: &Detail,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border_col = cx.theme().border;
        let muted_col = cx.theme().muted_foreground;
        let link_col = cx.theme().link;
        let total = detail.comments.len();
        let count_label = t_plural(
            L10nKey::GitHubComments,
            total.max(detail.item.comments as usize),
            &[],
        );
        let unfolded = self
            .unfolded
            .contains(&(slug.clone(), number, DetailFold::Comments));
        let foldable = total > COMMENTS_FOLD_AT;
        let hidden = if foldable && !unfolded {
            1..total.saturating_sub(COMMENTS_KEPT_LATEST)
        } else {
            0..0
        };

        let mut section = v_flex()
            .gap(px(8.))
            .pt(px(6.))
            .border_t_1()
            .border_color(border_col.opacity(0.6))
            .child(
                div()
                    .px(px(12.))
                    .text_size(rems(PANEL_META_REM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted_col)
                    .child(count_label),
            );

        for (ix, comment) in detail.comments.iter().enumerate() {
            if hidden.contains(&ix) {
                if ix == hidden.start {
                    let slug_click = slug.clone();
                    let hidden_count = hidden.len();
                    section = section.child(
                        div()
                            .id("gh-comments-unfold-middle")
                            .px(px(12.))
                            .cursor_pointer()
                            .text_size(rems(PANEL_META_REM))
                            .text_color(link_col)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_fold(&slug_click, number, DetailFold::Comments, cx);
                            }))
                            .child(t_plural(
                                L10nKey::GitHubShowHiddenComments,
                                hidden_count,
                                &[],
                            )),
                    );
                }
                continue;
            }
            section = section.child(self.render_comment_card(slug, number, comment, now, cx));
        }

        if foldable && unfolded {
            let slug_click = slug.clone();
            section = section.child(
                div()
                    .id("gh-comments-fold-less")
                    .px(px(12.))
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(link_col)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(&slug_click, number, DetailFold::Comments, cx);
                    }))
                    .child(t(L10nKey::GitHubShowLess)),
            );
        }

        if detail.comments_truncated {
            let url = detail.item.html_url.clone();
            section = section.child(
                div()
                    .id("gh-comments-more-web")
                    .px(px(12.))
                    .cursor_pointer()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(link_col)
                    .on_click(move |_, window, cx| {
                        open_external_link(&url, ExternalLinkSource::GitHub, window, cx);
                    })
                    .child(t(L10nKey::GitHubMoreOnGitHub)),
            );
        }

        section.into_any_element()
    }

    fn render_comment_card(
        &self,
        slug: &RepoSlug,
        number: u64,
        comment: &Comment,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border_col = cx.theme().border;
        let sec_col = cx.theme().secondary;
        let fg_col = cx.theme().foreground;
        let muted_col = cx.theme().muted_foreground;
        let age = relative_time(now, comment.created_at);
        let body = self.render_clamped_markdown(
            format!("gh-comment-{}-{number}-{}", slug.full(), comment.id),
            &comment.body,
            "",
            slug,
            number,
            DetailFold::Comment(comment.id),
            cx,
        );

        v_flex()
            .mx(px(8.))
            .py(px(6.))
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(border_col.opacity(0.65))
            .bg(sec_col.opacity(0.35))
            .child(
                h_flex()
                    .px(px(12.))
                    .items_baseline()
                    .justify_between()
                    .gap(px(6.))
                    .text_size(rems(11.0 / 16.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg_col)
                            .child(format!("@{}", comment.author)),
                    )
                    .when(!age.is_empty(), |row| {
                        row.child(div().text_color(muted_col).child(age))
                    }),
            )
            .child(body)
            .into_any_element()
    }

    fn render_skills_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut col = v_flex()
            .id("insights-skills-scroll")
            .flex_1()
            .min_h_0()
            .p(px(10.))
            .gap(px(6.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex_none()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.muted_foreground)
                    .child(t_fmt(
                        L10nKey::SkillsCount,
                        &[("count", &self.discovered_skills.len().to_string())],
                    )),
            );
        if self.discovered_skills.is_empty() {
            col = col.child(
                div()
                    .flex_none()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.muted_foreground)
                    .child(t(L10nKey::SkillsEmpty)),
            );
        } else {
            for s in &self.discovered_skills {
                col = col.child(
                    v_flex()
                        .flex_none()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(theme.secondary)
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(rems(PANEL_TEXT_REM))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(s.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .text_size(rems(10.5 / 16.0))
                                .text_color(theme.muted_foreground)
                                .child(s.path.clone()),
                        ),
                );
            }
        }
        col.into_any_element()
    }

    fn render_usage_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut col = v_flex()
            .id("insights-usage-scroll")
            .flex_1()
            .min_h_0()
            .p(px(10.))
            .gap(px(6.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex_none()
                    .text_size(rems(PANEL_META_REM))
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{:?} · {}",
                        self.active_period, self.pricing_catalog_url
                    )),
            );
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            for provider in [
                Provider::DeepSeek,
                Provider::Kimi,
                Provider::CommandCode,
                Provider::StepFun,
                Provider::MiMo,
            ] {
                col = col.child(
                    div()
                        .flex_none()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(theme.secondary)
                        .text_size(rems(PANEL_TEXT_REM))
                        .text_color(theme.foreground)
                        .child(provider.label()),
                );
            }
        }
        col.into_any_element()
    }
}

impl Render for InsightsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        if !self.initial_probe_started {
            self.initial_probe_started = true;
            self.spawn_repo_probe(false, cx);
        }

        let theme = cx.theme();
        let bg = theme.background;
        let fg = theme.foreground;

        let content: AnyElement = match self.active_tab {
            InsightsTab::GitHub => {
                if let Some(selected) = &self.selected {
                    self.render_detail_view(selected, cx)
                } else {
                    v_flex()
                        .size_full()
                        .min_h_0()
                        .child(self.render_github_header(cx))
                        .child(self.render_filter_controls(cx))
                        .child(self.render_list_body(cx))
                        .into_any_element()
                }
            }
            InsightsTab::Skills => self.render_skills_tab(cx),
            InsightsTab::Usage => self.render_usage_tab(cx),
        };

        div()
            .id("insights-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .child(content)
    }
}

fn item_state_label_and_color(state: ItemState, is_pr: bool, cx: &App) -> (String, Hsla) {
    let theme = cx.theme();
    match state {
        ItemState::Open => (t(L10nKey::GitHubOpen).to_string(), theme.success),
        ItemState::Draft => (t(L10nKey::GitHubDraft).to_string(), theme.muted_foreground),
        ItemState::Merged => (t(L10nKey::GitHubMerged).to_string(), rgb(0x8957e5).into()),
        ItemState::Closed if is_pr => (t(L10nKey::GitHubClosed).to_string(), theme.danger),
        ItemState::Closed => (t(L10nKey::GitHubClosed).to_string(), rgb(0x8957e5).into()),
        ItemState::NotPlanned => (
            t(L10nKey::GitHubNotPlanned).to_string(),
            theme.muted_foreground,
        ),
    }
}

fn render_item_state_glyph(state: ItemState, is_pr: bool, cx: &App) -> AnyElement {
    let (_, color) = item_state_label_and_color(state, is_pr, cx);
    let glyph = match (is_pr, state) {
        (true, ItemState::Open) => "⎇",
        (true, ItemState::Draft) => "◌",
        (true, ItemState::Merged) => "⛙",
        (true, ItemState::Closed | ItemState::NotPlanned) => "✕",
        (false, ItemState::Open) => "●",
        (false, ItemState::Draft) => "◌",
        (false, ItemState::Merged | ItemState::Closed) => "✓",
        (false, ItemState::NotPlanned) => "⊘",
    };
    div()
        .flex_none()
        .text_size(rems(PANEL_META_REM))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(glyph)
        .into_any_element()
}

fn render_check_glyph(state: CheckState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (glyph, color) = match state {
        CheckState::Passed => ("✓", theme.success),
        CheckState::Failed => ("✗", theme.danger),
        CheckState::Pending => ("●", theme.warning),
        CheckState::Skipped => ("○", theme.muted_foreground),
    };
    div()
        .flex_none()
        .text_size(rems(PANEL_META_REM))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(glyph)
        .into_any_element()
}

fn render_review_badge(state: ReviewState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (key, color) = match state {
        ReviewState::Approved => (L10nKey::GitHubReviewApproved, theme.success),
        ReviewState::ChangesRequested => (L10nKey::GitHubReviewChangesRequested, theme.danger),
        ReviewState::Commented => (L10nKey::GitHubReviewCommented, theme.muted_foreground),
        ReviewState::Requested => (L10nKey::GitHubReviewRequested, theme.warning),
    };
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(color.opacity(0.14))
        .text_size(rems(10.0 / 16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(t(key))
        .into_any_element()
}

fn render_readiness_line(ready: Readiness, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (glyph, color, text) = match ready {
        Readiness::Ready => (
            CheckState::Passed,
            theme.success,
            t(L10nKey::GitHubReadyToMerge).to_string(),
        ),
        Readiness::Conflicts => (
            CheckState::Failed,
            theme.danger,
            t(L10nKey::GitHubMergeConflicts).to_string(),
        ),
        Readiness::ChecksFailing(n) => (
            CheckState::Failed,
            theme.danger,
            t_plural(L10nKey::GitHubChecksFailing, n, &[]),
        ),
        Readiness::ChangesRequested => (
            CheckState::Failed,
            theme.danger,
            t(L10nKey::GitHubReviewChangesRequested).to_string(),
        ),
        Readiness::WaitingOnChecks(n) => (
            CheckState::Pending,
            theme.warning,
            t_plural(L10nKey::GitHubWaitingOnChecks, n, &[]),
        ),
        Readiness::ReviewRequired => (
            CheckState::Pending,
            theme.warning,
            t(L10nKey::GitHubReviewRequired).to_string(),
        ),
        Readiness::Behind => (
            CheckState::Pending,
            theme.warning,
            t(L10nKey::GitHubBehindBase).to_string(),
        ),
        Readiness::Blocked => (
            CheckState::Failed,
            theme.warning,
            t(L10nKey::GitHubMergeBlocked).to_string(),
        ),
    };
    h_flex()
        .items_center()
        .gap(px(5.))
        .child(render_check_glyph(glyph, cx))
        .child(
            div()
                .text_size(rems(PANEL_META_REM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(text),
        )
        .into_any_element()
}

fn render_label_chip(id: ElementId, label: &Label, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    let (bg_color, fg_color): (Hsla, Hsla) = if let Some(raw_rgb) = label.color {
        let base_c: Hsla = rgb(raw_rgb).into();
        let ink = if cx.theme().mode.is_dark() {
            rgb(presets::mix(raw_rgb, 0xffffff, 0.42)).into()
        } else {
            rgb(presets::mix(raw_rgb, 0x000000, 0.45)).into()
        };
        (base_c.opacity(0.18), ink)
    } else {
        (theme.secondary, theme.muted_foreground)
    };

    div()
        .id(id)
        .px(px(5.5))
        .py(px(1.))
        .rounded(px(99.))
        .bg(bg_color)
        .border_1()
        .border_color(fg_color.opacity(0.28))
        .text_size(rems(10.0 / 16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg_color)
        .child(label.name.clone())
}

fn render_empty_state(headline: &str, hint: Option<&str>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .px(px(14.))
        .py(px(24.))
        .gap(px(6.))
        .items_center()
        .justify_center()
        .child(
            div()
                .text_center()
                .text_size(rems(PANEL_TEXT_REM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(headline.to_string()),
        )
        .when_some(hint, |col, h| {
            col.child(
                div()
                    .text_center()
                    .text_size(rems(11.0 / 16.0))
                    .text_color(theme.muted_foreground.opacity(0.85))
                    .child(h.to_string()),
            )
        })
        .into_any_element()
}

fn panel_markdown_style() -> TextViewStyle {
    TextViewStyle {
        heading_font_size: Some(Arc::new(|level, base| match level {
            1 => base * 1.22,
            2 => base * 1.14,
            _ => base * 1.05,
        })),
        ..TextViewStyle::default()
    }
}

fn markdown_ast_is_safe(node: &markdown_ast::Node) -> bool {
    use markdown_ast::Node;
    let safe_here = match node {
        Node::Image(img) => markdown::is_github_hosted(&img.url),
        Node::ImageReference(_) => false,
        Node::Link(link) => markdown::is_safe_target(&link.url),
        Node::Definition(def) => markdown::is_safe_target(&def.url),
        Node::Html(html) => markdown::html_is_safe(&html.value),
        _ => true,
    };
    safe_here
        && node
            .children()
            .is_none_or(|children| children.iter().all(markdown_ast_is_safe))
}

fn render_markdown_block(id: String, source: &str, empty: &str, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    if source.trim().is_empty() {
        if empty.is_empty() {
            return div().into_any_element();
        }
        return div()
            .px(px(12.))
            .text_size(rems(PANEL_META_REM))
            .italic()
            .text_color(muted)
            .child(empty.to_string())
            .into_any_element();
    }
    let safe = markdown::sanitize(source, t(L10nKey::GitHubImage));
    div()
        .px(px(12.))
        .min_w_0()
        .text_size(rems(PANEL_TEXT_REM))
        .child(
            TextView::markdown(SharedString::from(id), safe)
                .style(panel_markdown_style())
                .selectable(true)
                .markdown_block_parser(|node, parse| {
                    (!markdown_ast_is_safe(node)).then(|| {
                        let text = parse.node_source(node).unwrap_or_default().to_string();
                        MarkdownNode::new(UNSAFE_MARKDOWN_BLOCK, text.clone()).text(text)
                    })
                })
                .markdown_block_renderer(UNSAFE_MARKDOWN_BLOCK, |node, _window, cx| {
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .whitespace_normal()
                        .child(node.data::<String>().cloned().unwrap_or_default())
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn insights_panel_reads_github_remotes_skills_and_pricing_catalog(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        let root = dir.path().to_path_buf();
        assert!(host.git(&root, &["init"]).unwrap().success());
        assert!(
            host.git(
                &root,
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/dlivxpr/lyrel.git",
                ],
            )
            .unwrap()
            .success()
        );

        let (panel, cx) = cx.add_window_view(|_window, _cx| InsightsPanel::new(host, root));
        panel.read_with(cx, |this, _| {
            assert_eq!(this.github_remotes().len(), 1);
            assert_eq!(this.github_remotes()[0].slug.owner, "dlivxpr");
            assert_eq!(this.github_remotes()[0].slug.name, "lyrel");
            assert!(this.pricing_catalog_url().starts_with("https://"));
        });
    }

    #[test]
    fn upstream_remote_and_duration_helpers_are_exact() {
        assert_eq!(
            parse_upstream_remote("upstream/feature/ui"),
            Some("upstream".to_string())
        );
        assert_eq!(parse_upstream_remote("HEAD"), None);
        assert_eq!(short_duration(18), "18s");
        assert_eq!(short_duration(72), "1m 12s");
        assert_eq!(short_duration(14 * 60 + 5), "14m");
        assert_eq!(short_duration(-4), "0s");
    }

    #[test]
    fn github_error_classification_flags_auth_prompts_only_when_helpful() {
        let (_, _, needs_auth) = describe_github_error(&ApiError::NotFound, false);
        assert!(needs_auth);
        let (_, _, needs_auth_signed_in) = describe_github_error(&ApiError::NotFound, true);
        assert!(!needs_auth_signed_in);
        let (_, _, unauth) = describe_github_error(&ApiError::Unauthorized, true);
        assert!(unauth);
    }
}

//! 设置页「skills」分组。

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::text::TextView;
use lyrel_foundation::core::lyrel_skill::{
    self, LyrelSkillState, LyrelSkillStatus, LyrelSkillTarget, RemoveOptions, SetupOptions,
};
use lyrel_foundation::host::{Host, HostId, SharedHost};
use lyrel_insights::github::{ApiError, Transport};
use lyrel_insights::skills::{
    self, DiscoveryState, ScanRequest, ScanSnapshot, SkillInstallation, SourceKind,
    catalog::{self, GitHubSource, SkillCatalog, SkillSearchResult},
    install::{
        self, ExistingContent, InstallDecision, InstallPreview, InstallStatus, InstallTarget,
    },
    maintenance::{self, LocalChanges, RemovalStatus, RemovePreview, UpdateStatus},
};
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::t_fmt;

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GuideTargetChoice {
    #[default]
    Shared,
    Agent(HookAgent),
    Project,
}

impl GuideTargetChoice {
    fn label(self) -> SharedString {
        match self {
            GuideTargetChoice::Shared => t(L10nKey::SkillsLyrelGuideTargetShared).into(),
            GuideTargetChoice::Agent(agent) => agent.display_name().into(),
            GuideTargetChoice::Project => t(L10nKey::SkillsLyrelGuideTargetProject).into(),
        }
    }
}

#[derive(Default)]
struct InstallModalState {
    open: bool,
    generation: u64,
    busy: bool,
    committing: bool,
    project_scope: bool,
    source_input: Option<Entity<InputState>>,
    _source_sub: Option<Subscription>,
    ref_input: Option<Entity<InputState>>,
    _ref_sub: Option<Subscription>,
    subpath_input: Option<Entity<InputState>>,
    _subpath_sub: Option<Subscription>,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    inputs: [String; 4],
    catalogue: Option<Arc<SkillCatalog>>,
    download: Option<Arc<dyn Transport>>,
    selected: BTreeSet<String>,
    hits: Vec<SkillSearchResult>,
    searched: bool,
    discovered: bool,
    preview: Option<InstallPreview>,
    decisions: Vec<InstallDecision>,
    review_host: Option<SharedHost>,
    messages: Vec<String>,
    error: Option<String>,
}

impl InstallModalState {
    fn input_values(&self, cx: &App) -> [String; 4] {
        let read = |opt: &Option<Entity<InputState>>| {
            opt.as_ref()
                .map(|e| e.read(cx).value().to_string())
                .unwrap_or_default()
        };
        [
            read(&self.source_input),
            read(&self.ref_input),
            read(&self.subpath_input),
            read(&self.search_input),
        ]
    }

    fn invalidate(&mut self) {
        if self.committing {
            return;
        }
        self.generation += 1;
        self.busy = false;
        self.review_host = None;
        self.preview = None;
        self.decisions.clear();
        self.error = None;
        self.messages.clear();
    }

    fn target_locked(&self) -> bool {
        self.committing || self.preview.is_some()
    }

    fn cancel_review(&mut self) -> bool {
        if self.preview.take().is_none() {
            return false;
        }
        self.decisions.clear();
        self.review_host = None;
        true
    }
}

#[derive(Default)]
struct MaintenanceModalState {
    open: bool,
    generation: u64,
    busy: bool,
    committing: bool,
    path: Option<PathBuf>,
    skill_name: Option<String>,
    host: Option<SharedHost>,
    update: Option<InstallPreview>,
    remove: Option<RemovePreview>,
    replace: bool,
    status: Option<UpdateStatus>,
    local_changes: Option<LocalChanges>,
    messages: Vec<String>,
    error: Option<String>,
}

impl MaintenanceModalState {
    fn target_locked(&self) -> bool {
        self.busy || self.update.is_some() || self.remove.is_some()
    }

    fn invalidate(&mut self) {
        if self.committing {
            return;
        }
        self.generation += 1;
        self.open = false;
        self.busy = false;
        self.path = None;
        self.skill_name = None;
        self.host = None;
        self.update = None;
        self.remove = None;
        self.replace = false;
        self.status = None;
        self.local_changes = None;
        self.messages.clear();
        self.error = None;
    }
}

enum MaintenanceReview {
    Update(maintenance::UpdateCheck),
    Remove(RemovePreview),
}

enum MaintenancePlan {
    Update(InstallPreview),
    Remove(RemovePreview),
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    initialized: bool,
    selected_host: HostId,
    generation: u64,
    project: Option<PathBuf>,
    project_input: Option<Entity<InputState>>,
    _project_sub: Option<Subscription>,
    query_input: Option<Entity<InputState>>,
    _query_sub: Option<Subscription>,
    filter: Option<SourceKind>,
    snapshot: Option<Arc<ScanSnapshot>>,
    loading: bool,
    error: Option<String>,
    selected: Option<PathBuf>,
    page: usize,
    list_scroll: gpui_kit::ScrollHandle,
    detail_scroll: gpui_kit::ScrollHandle,
    modal_scroll: gpui_kit::ScrollHandle,
    guide_generation: u64,
    guide_target: GuideTargetChoice,
    guide_loading: bool,
    guide_busy: bool,
    guide_status: Option<LyrelSkillStatus>,
    guide_notice: Option<String>,
    guide_error: Option<String>,
    install: InstallModalState,
    maintenance: MaintenanceModalState,
}

impl Default for State {
    fn default() -> Self {
        Self {
            initialized: false,
            selected_host: HostId::LOCAL,
            generation: 0,
            project: None,
            project_input: None,
            _project_sub: None,
            query_input: None,
            _query_sub: None,
            filter: None,
            snapshot: None,
            loading: false,
            error: None,
            selected: None,
            page: 0,
            list_scroll: gpui_kit::ScrollHandle::new(),
            detail_scroll: gpui_kit::ScrollHandle::new(),
            modal_scroll: gpui_kit::ScrollHandle::new(),
            guide_generation: 0,
            guide_target: GuideTargetChoice::Shared,
            guide_loading: false,
            guide_busy: false,
            guide_status: None,
            guide_notice: None,
            guide_error: None,
            install: InstallModalState::default(),
            maintenance: MaintenanceModalState::default(),
        }
    }
}

fn host_display_label(id: HostId, alias: Option<&str>) -> SharedString {
    if id.is_local() {
        t(L10nKey::AppAgentHooksThisComputer).into()
    } else if let Some(name) = alias.filter(|s| !s.trim().is_empty()) {
        name.to_owned().into()
    } else {
        format!("{id:?}").into()
    }
}

fn source_key(kind: SourceKind) -> L10nKey {
    match kind {
        SourceKind::UserShared => L10nKey::SkillsUserShared,
        SourceKind::ProjectShared => L10nKey::SkillsProjectShared,
        SourceKind::AgentPrivate => L10nKey::SkillsPrivate,
    }
}

fn state_key(state: DiscoveryState) -> L10nKey {
    match state {
        DiscoveryState::Discovered => L10nKey::SkillsDiscovered,
        DiscoveryState::Disabled => L10nKey::SkillsDisabled,
        DiscoveryState::Unknown => L10nKey::SkillsUnknown,
    }
}

fn guide_state_key(state: LyrelSkillState) -> L10nKey {
    match state {
        LyrelSkillState::NotInstalled => L10nKey::SkillsLyrelGuideStatusNotInstalled,
        LyrelSkillState::Installed => L10nKey::SkillsLyrelGuideStatusInstalled,
        LyrelSkillState::Outdated => L10nKey::SkillsLyrelGuideStatusOutdated,
        LyrelSkillState::Modified => L10nKey::SkillsLyrelGuideStatusModified,
        LyrelSkillState::Foreign => L10nKey::SkillsLyrelGuideStatusForeign,
    }
}

fn skill_scope(skill: &SkillInstallation) -> SourceKind {
    [SourceKind::UserShared, SourceKind::ProjectShared]
        .into_iter()
        .find(|kind| skill.sources().iter().any(|source| source.kind() == *kind))
        .unwrap_or(SourceKind::AgentPrivate)
}

fn is_maintainable_skill(skill: &SkillInstallation) -> bool {
    skill.sources().iter().any(|source| {
        matches!(
            source.kind(),
            SourceKind::UserShared | SourceKind::ProjectShared
        )
    })
}

fn row_id(path: &Path) -> String {
    format!(
        "skill-installation-{}",
        lyrel_foundation::host::fnv1a64(path.to_string_lossy().as_bytes())
    )
}

fn skill_icon(tk: &Tk) -> impl IntoElement + use<> {
    gpui_kit::svg()
        .path("icons/settings/integrations.svg")
        .size(fs(16.))
        .flex_none()
        .text_color(tk.k45)
}

fn skill_timestamp(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M %:z")
                .to_string()
        })
        .unwrap_or_else(|| t(L10nKey::SkillsUnknown).to_string())
}

fn skill_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{bytes} B")
    }
}

fn safe_node(node: &gpui_kit::component::text::markdown_ast::Node) -> bool {
    use gpui_kit::component::text::markdown_ast::Node;
    let here = match node {
        Node::Image(_) | Node::ImageReference(_) | Node::Html(_) => false,
        Node::Link(link) => lyrel_insights::github::markdown::is_safe_target(&link.url),
        Node::Definition(def) => lyrel_insights::github::markdown::is_safe_target(&def.url),
        _ => true,
    };
    here && node
        .children()
        .is_none_or(|children| children.iter().all(safe_node))
}

fn catalog_error(error: catalog::CatalogError) -> String {
    let key = match &error {
        catalog::CatalogError::Http(ApiError::Unauthorized) => {
            Some(L10nKey::SkillsGithubUnauthorized)
        }
        catalog::CatalogError::Http(ApiError::Forbidden(_)) => Some(L10nKey::SkillsGithubForbidden),
        catalog::CatalogError::Http(ApiError::NotFound) => Some(L10nKey::SkillsGithubInvisible),
        catalog::CatalogError::Http(ApiError::RateLimited { .. }) => {
            Some(L10nKey::SkillsGithubRateLimited)
        }
        catalog::CatalogError::Http(ApiError::Network(_)) => Some(L10nKey::SkillsGithubNetwork),
        _ => None,
    };
    key.map_or_else(|| error.to_string(), |key| t(key).to_string())
}

fn removal_message(status: &RemovalStatus) -> String {
    match status {
        RemovalStatus::Removed => t(L10nKey::SkillsRemoved).into(),
        RemovalStatus::Retained(reason) => {
            t_fmt(L10nKey::SkillsMaintenanceRetained, &[("reason", reason)])
        }
        RemovalStatus::Failed(reason) => {
            t_fmt(L10nKey::SkillsMaintenanceFailed, &[("error", reason)])
        }
        RemovalStatus::OutcomeUnknown(reason) => t_fmt(
            L10nKey::SkillsMaintenanceUnknownOutcome,
            &[("error", reason)],
        ),
    }
}

fn resolve_host_home(host: &dyn Host) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let env = host.agent_environment()?;
    let keys = if host.separator() == '\\' {
        ["USERPROFILE", "HOME"]
    } else {
        ["HOME", "USERPROFILE"]
    };
    let home = keys
        .into_iter()
        .find_map(|key| env.get(key).filter(|v| !v.is_empty()).cloned())
        .map(PathBuf::from)
        .or_else(|| {
            host.id().is_local().then(|| {
                std::env::var_os("USERPROFILE")
                    .or_else(|| std::env::var_os("HOME"))
                    .map(PathBuf::from)
            })?
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "selected Host did not report HOME/USERPROFILE",
            )
        })?;
    let xdg_state = env
        .get("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Ok((home, xdg_state))
}

fn target_and_request(
    host: &dyn Host,
    skill: &SkillInstallation,
    project: Option<PathBuf>,
    launches: std::collections::HashMap<String, String>,
) -> io::Result<(InstallTarget, ScanRequest)> {
    let (home, state) = resolve_host_home(host)?;
    let cwd = if host.id().is_local() || state.as_ref().is_some_and(|s| !host.is_absolute(s)) {
        host.canonicalize(Path::new("."))?
    } else {
        PathBuf::new()
    };
    let mut request = ScanRequest::new(home.clone()).with_launch_commands(launches);
    if !cwd.as_os_str().is_empty() {
        request = request.with_working_directory(cwd.clone());
    }
    if let Some(project) = &project {
        request = request.with_project(project);
    }
    let target = if skill
        .sources()
        .iter()
        .any(|s| s.kind() == SourceKind::ProjectShared)
    {
        let owner = skill
            .sources()
            .iter()
            .filter_map(|source| source.project())
            .next()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "project installation has no proven owner",
                )
            })?;
        if project
            .as_deref()
            .map(|selected| host.canonicalize(selected))
            .transpose()?
            != Some(host.canonicalize(owner)?)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                t_fmt(
                    L10nKey::SkillsOwnerProjectRequired,
                    &[("project", &owner.to_string_lossy())],
                ),
            ));
        }
        InstallTarget::project(host, owner.to_path_buf())?
    } else {
        InstallTarget::user(host, home, state, cwd)?
    };
    Ok((target, request))
}

fn skill_detail_row(
    id: SharedString,
    label: SharedString,
    value: String,
    copy_path: bool,
    tk: &Tk,
) -> gpui_kit::AnyElement {
    let value_element = if copy_path {
        let copied = value.clone();
        Button::new("value")
            .small()
            .ghost()
            .w_full()
            .min_w_0()
            .px_0()
            .accessibility_label(format!("{} · {label}", t(L10nKey::SkillsCopyPath)))
            .tooltip(value.clone())
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(12.))
                    .text_color(tk.fg)
                    .child(value),
            )
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
            })
            .into_any_element()
    } else {
        let full = value.clone();
        div()
            .id("value")
            .min_w_0()
            .py(fs(4.))
            .text_size(fs(12.))
            .text_color(tk.fg)
            .truncate()
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
            })
            .child(value)
            .into_any_element()
    };
    let full_label = label.clone();
    h_flex()
        .id(id)
        .text_left()
        .min_w_0()
        .items_center()
        .gap(fs(12.))
        .border_b_1()
        .border_color(tk.k08)
        .child(
            div()
                .id("label")
                .w(fs(104.))
                .flex_none()
                .truncate()
                .text_size(fs(12.))
                .text_color(tk.k45)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full_label.clone()).build(window, cx)
                })
                .child(label),
        )
        .child(div().min_w_0().flex_1().child(value_element))
        .into_any_element()
}

impl SettingsView {
    fn selected_skills_host(&self, cx: &App) -> Option<(HostId, SharedString, SharedHost)> {
        let entries = HostRegistry::entries(cx);
        let wanted = self.page_skills.selected_host;
        if let Some((id, alias, host)) = entries.iter().find(|(id, _, _)| *id == wanted) {
            return Some((*id, host_display_label(*id, alias.as_deref()), host.clone()));
        }
        entries
            .into_iter()
            .next()
            .map(|(id, alias, host)| (id, host_display_label(id, alias.as_deref()), host))
    }

    fn skills_target_locked(&self) -> bool {
        self.page_skills.guide_busy
            || self.page_skills.install.target_locked()
            || self.page_skills.maintenance.target_locked()
    }

    fn ensure_skills_page_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_skills.project_input.is_none() {
            let inp =
                cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SkillsProjectHint)));
            let sub = cx.subscribe_in(&inp, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_skills_project_page(cx);
                }
            });
            self.page_skills.project_input = Some(inp);
            self.page_skills._project_sub = Some(sub);
        }
        if self.page_skills.query_input.is_none() {
            let inp =
                cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SkillsSearch)));
            let sub = cx.subscribe_in(&inp, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.page_skills.page = 0;
                    this.page_skills
                        .list_scroll
                        .set_offset(gpui_kit::point(px(0.), px(0.)));
                    cx.notify();
                }
            });
            self.page_skills.query_input = Some(inp);
            self.page_skills._query_sub = Some(sub);
        }
        if self.page_skills.install.source_input.is_none() {
            let make_input = |key: L10nKey, window: &mut Window, cx: &mut Context<Self>| {
                let inp = cx.new(|cx| InputState::new(window, cx).placeholder(t(key)));
                let sub = cx.subscribe_in(&inp, window, |this, _, event, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let inputs = this.page_skills.install.input_values(cx);
                        if inputs != this.page_skills.install.inputs {
                            this.page_skills.install.inputs = inputs;
                            this.page_skills.install.invalidate();
                            this.page_skills.install.catalogue = None;
                            this.page_skills.install.selected.clear();
                            this.page_skills.install.hits.clear();
                            this.page_skills.install.discovered = false;
                            this.page_skills.install.searched = false;
                        }
                        cx.notify();
                    }
                });
                (inp, sub)
            };
            let (source, source_sub) = make_input(L10nKey::SkillsGithubHint, window, cx);
            let (reference, ref_sub) = make_input(L10nKey::SkillsRefHint, window, cx);
            let (subpath, subpath_sub) = make_input(L10nKey::SkillsSubpathHint, window, cx);
            let (search, search_sub) = make_input(L10nKey::SkillsRegistryQuery, window, cx);
            self.page_skills.install.source_input = Some(source);
            self.page_skills.install._source_sub = Some(source_sub);
            self.page_skills.install.ref_input = Some(reference);
            self.page_skills.install._ref_sub = Some(ref_sub);
            self.page_skills.install.subpath_input = Some(subpath);
            self.page_skills.install._subpath_sub = Some(subpath_sub);
            self.page_skills.install.search_input = Some(search);
            self.page_skills.install._search_sub = Some(search_sub);
        }
        if !self.page_skills.initialized {
            self.page_skills.initialized = true;
            self.refresh_skills_page(cx);
            self.refresh_lyrel_guide_page(cx);
        }
    }

    fn select_skills_host_page(&mut self, host_id: HostId, cx: &mut Context<Self>) {
        if self.skills_target_locked() || self.page_skills.selected_host == host_id {
            return;
        }
        self.page_skills.selected_host = host_id;
        self.page_skills.selected = None;
        self.page_skills.snapshot = None;
        self.page_skills.error = None;
        self.page_skills.page = 0;
        self.page_skills
            .list_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        self.page_skills
            .detail_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        self.page_skills.guide_status = None;
        self.page_skills.guide_notice = None;
        self.page_skills.guide_error = None;
        self.page_skills.install.invalidate();
        self.page_skills.maintenance.invalidate();
        self.refresh_skills_page(cx);
        self.refresh_lyrel_guide_page(cx);
    }

    fn resolve_guide_target_page(&self) -> Result<LyrelSkillTarget, L10nKey> {
        match self.page_skills.guide_target {
            GuideTargetChoice::Shared => Ok(LyrelSkillTarget::Shared),
            GuideTargetChoice::Agent(agent) => Ok(LyrelSkillTarget::Agent(agent)),
            GuideTargetChoice::Project => self
                .page_skills
                .project
                .clone()
                .map(LyrelSkillTarget::Project)
                .ok_or(L10nKey::SkillsLyrelGuideProjectRequired),
        }
    }

    fn apply_skills_project_page(&mut self, cx: &mut Context<Self>) {
        if self.skills_target_locked() {
            return;
        }
        let raw = self
            .page_skills
            .project_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_string())
            .unwrap_or_default();
        self.page_skills.project = if raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(raw))
        };
        self.page_skills.page = 0;
        self.page_skills
            .list_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        self.page_skills.install.invalidate();
        self.page_skills.maintenance.invalidate();
        self.refresh_skills_page(cx);
        if self.page_skills.guide_target == GuideTargetChoice::Project {
            self.refresh_lyrel_guide_page(cx);
        }
    }

    fn refresh_skills_page(&mut self, cx: &mut Context<Self>) {
        self.page_skills.generation += 1;
        let generation = self.page_skills.generation;
        self.page_skills.loading = true;
        self.page_skills.error = None;
        let Some((host_id, _, host)) = self.selected_skills_host(cx) else {
            self.page_skills.loading = false;
            self.page_skills.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_skills.selected_host = host_id;
        let launches = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        let project = self.page_skills.project.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (home, _) = resolve_host_home(&*host)?;
                    let mut req = ScanRequest::new(home).with_launch_commands(launches);
                    if host.id().is_local()
                        && let Ok(cwd) = host.canonicalize(Path::new("."))
                    {
                        req = req.with_working_directory(cwd);
                    }
                    if let Some(proj) = project {
                        req = req.with_project(proj);
                    }
                    skills::scan(&*host, &req)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.generation != generation {
                    return;
                }
                this.page_skills.loading = false;
                match result {
                    Ok(snapshot) => {
                        this.page_skills.snapshot = Some(Arc::new(snapshot));
                        this.page_skills.error = None;
                    }
                    Err(err) => {
                        this.page_skills.error = Some(t_fmt(
                            L10nKey::SkillsReadError,
                            &[("error", &err.to_string())],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_lyrel_guide_target_page(
        &mut self,
        target: GuideTargetChoice,
        cx: &mut Context<Self>,
    ) {
        if self.page_skills.guide_busy || self.page_skills.guide_target == target {
            return;
        }
        self.page_skills.guide_target = target;
        self.page_skills.guide_status = None;
        self.page_skills.guide_notice = None;
        self.page_skills.guide_error = None;
        self.refresh_lyrel_guide_page(cx);
    }

    fn refresh_lyrel_guide_page(&mut self, cx: &mut Context<Self>) {
        let target = match self.resolve_guide_target_page() {
            Ok(target) => target,
            Err(key) => {
                self.page_skills.guide_generation += 1;
                self.page_skills.guide_loading = false;
                self.page_skills.guide_status = None;
                self.page_skills.guide_error = None;
                self.page_skills.guide_notice = Some(t(key).to_string());
                cx.notify();
                return;
            }
        };
        let Some((_, _, host)) = self.selected_skills_host(cx) else {
            self.page_skills.guide_loading = false;
            self.page_skills.guide_status = None;
            self.page_skills.guide_error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_skills.guide_generation += 1;
        let generation = self.page_skills.guide_generation;
        self.page_skills.guide_loading = true;
        self.page_skills.guide_error = None;
        self.page_skills.guide_notice = None;
        let launches = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { lyrel_skill::status(&*host, Some(&launches), &target) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.guide_generation != generation {
                    return;
                }
                this.page_skills.guide_loading = false;
                match result {
                    Ok(st) => {
                        this.page_skills.guide_status = Some(st);
                        this.page_skills.guide_error = None;
                    }
                    Err(err) => {
                        this.page_skills.guide_status = None;
                        this.page_skills.guide_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn install_lyrel_guide_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.guide_busy {
            return;
        }
        let target = match self.resolve_guide_target_page() {
            Ok(target) => target,
            Err(key) => {
                self.page_skills.guide_notice = Some(t(key).to_string());
                cx.notify();
                return;
            }
        };
        let Some((_, _, host)) = self
            .selected_skills_host(cx)
            .filter(|(_, _, h)| h.is_connected())
        else {
            self.page_skills.guide_error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_skills.guide_generation += 1;
        let generation = self.page_skills.guide_generation;
        self.page_skills.guide_busy = true;
        self.page_skills.guide_error = None;
        self.page_skills.guide_notice = None;
        let launches = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    lyrel_skill::setup(&*host, Some(&launches), &target, SetupOptions::default())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.guide_generation != generation {
                    return;
                }
                this.page_skills.guide_busy = false;
                match result {
                    Ok(_) => {
                        this.page_skills.guide_error = None;
                        this.refresh_lyrel_guide_page(cx);
                        this.refresh_skills_page(cx);
                    }
                    Err(err) => {
                        this.page_skills.guide_error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn uninstall_lyrel_guide_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.guide_busy {
            return;
        }
        let target = match self.resolve_guide_target_page() {
            Ok(target) => target,
            Err(key) => {
                self.page_skills.guide_notice = Some(t(key).to_string());
                cx.notify();
                return;
            }
        };
        let Some((_, _, host)) = self
            .selected_skills_host(cx)
            .filter(|(_, _, h)| h.is_connected())
        else {
            self.page_skills.guide_error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_skills.guide_generation += 1;
        let generation = self.page_skills.guide_generation;
        self.page_skills.guide_busy = true;
        self.page_skills.guide_error = None;
        self.page_skills.guide_notice = None;
        let launches = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    lyrel_skill::remove(&*host, Some(&launches), &target, RemoveOptions::default())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.guide_generation != generation {
                    return;
                }
                this.page_skills.guide_busy = false;
                match result {
                    Ok(outcome) => {
                        this.page_skills.guide_error = None;
                        if !outcome.preserved_files.is_empty() {
                            this.page_skills.guide_notice = Some(t_fmt(
                                L10nKey::SkillsLyrelGuidePreserved,
                                &[("files", &outcome.preserved_files.join(", "))],
                            ));
                        }
                        this.refresh_lyrel_guide_page(cx);
                        this.refresh_skills_page(cx);
                    }
                    Err(err) => {
                        this.page_skills.guide_error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---- 第三方技能安装弹窗 ----

    fn close_skills_install_modal(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.install.committing {
            return;
        }
        if self.page_skills.install.cancel_review() {
            self.page_skills
                .modal_scroll
                .set_offset(gpui_kit::point(px(0.), px(0.)));
        } else {
            self.page_skills.install.open = false;
            self.page_skills.install.invalidate();
        }
        cx.notify();
    }

    fn discover_public_skills_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.install.busy {
            return;
        }
        let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
        let state = &mut self.page_skills.install;
        state.invalidate();
        state.inputs = state.input_values(cx);
        let raw_source = state
            .source_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        let reference = state
            .ref_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let subpath = state
            .subpath_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let source = GitHubSource::parse(&raw_source).and_then(|source| {
            source.with_selection(
                (!reference.is_empty()).then_some(reference.as_str()),
                (!subpath.is_empty()).then_some(subpath.as_str()),
            )
        });
        let source = match source {
            Ok(source) => source,
            Err(err) => {
                state.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        state.catalogue = None;
        state.download = None;
        state.selected.clear();
        state.discovered = false;
        state.busy = true;
        let generation = state.generation;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let resolved = lyrel_foundation::proxy::resolve(
                        "https://api.github.com",
                        proxy.as_deref(),
                    );
                    let transport = catalog::desktop_github_transport(resolved);
                    catalog::discover(transport.as_ref(), &source)
                        .map(|catalogue| (Arc::new(catalogue), transport))
                        .map_err(catalog_error)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.install.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.install;
                state.busy = false;
                state.discovered = true;
                match result {
                    Ok((catalogue, transport)) => {
                        state.catalogue = Some(catalogue);
                        state.download = Some(transport);
                    }
                    Err(err) => state.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn search_public_skills_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.install.busy {
            return;
        }
        let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
        let state = &mut self.page_skills.install;
        state.invalidate();
        state.hits.clear();
        state.searched = false;
        state.busy = true;
        state.inputs = state.input_values(cx);
        let query = state
            .search_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        let generation = state.generation;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let resolved =
                        lyrel_foundation::proxy::resolve("https://skills.sh", proxy.as_deref());
                    let transport = catalog::SkillsSearchHttp::new(resolved);
                    catalog::search(&transport, &query).map_err(|e| e.to_string())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.install.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.install;
                state.busy = false;
                state.searched = true;
                match result {
                    Ok(hits) => state.hits = hits,
                    Err(err) => state.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn review_public_install_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.install.busy || self.page_skills.install.selected.is_empty() {
            return;
        }
        let Some(catalogue) = self.page_skills.install.catalogue.clone() else {
            return;
        };
        let project = if self.page_skills.install.project_scope {
            match self.page_skills.project.clone() {
                Some(p) => Some(p),
                None => return,
            }
        } else {
            None
        };
        let Some((_, _, host)) = self
            .selected_skills_host(cx)
            .filter(|(_, _, h)| h.is_connected())
        else {
            self.page_skills.install.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
        let selected = self.page_skills.install.selected.clone();
        let existing_transport = self.page_skills.install.download.clone();
        self.page_skills.install.invalidate();
        self.page_skills.install.busy = true;
        let generation = self.page_skills.install.generation;
        let bound_host = host.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let transport = existing_transport.unwrap_or_else(|| {
                        let resolved = lyrel_foundation::proxy::resolve(
                            "https://api.github.com",
                            proxy.as_deref(),
                        );
                        catalog::desktop_github_transport(resolved)
                    });
                    let indices: Vec<usize> = catalogue
                        .candidates()
                        .iter()
                        .enumerate()
                        .filter_map(|(ix, candidate)| {
                            selected.contains(&candidate.skill_path).then_some(ix)
                        })
                        .collect();
                    let skills = catalogue
                        .prepare_many(transport.as_ref(), &indices)
                        .map_err(catalog_error)?;
                    let target = if let Some(project) = project {
                        InstallTarget::project(&*host, project).map_err(|e| e.to_string())?
                    } else {
                        let (home, state) = resolve_host_home(&*host).map_err(|e| e.to_string())?;
                        let cwd = if state.as_ref().is_some_and(|s| !host.is_absolute(s)) {
                            host.canonicalize(Path::new("."))
                                .map_err(|e| e.to_string())?
                        } else {
                            PathBuf::new()
                        };
                        InstallTarget::user(&*host, home, state, cwd).map_err(|e| e.to_string())?
                    };
                    install::preview_install(&*host, target, skills).map_err(|e| e.to_string())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.install.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.install;
                state.busy = false;
                match result {
                    Ok(preview) => {
                        state.decisions = preview
                            .items()
                            .iter()
                            .map(|item| match item.existing() {
                                ExistingContent::Absent => InstallDecision::Install,
                                _ => InstallDecision::Keep,
                            })
                            .collect();
                        state.preview = Some(preview);
                        state.review_host = Some(bound_host);
                    }
                    Err(err) => state.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_public_install_page(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.install.busy {
            return;
        }
        let Some(preview) = self.page_skills.install.preview.take() else {
            return;
        };
        let Some(host) = self.page_skills.install.review_host.take() else {
            self.page_skills.install.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_skills.install.committing = true;
        self.page_skills.install.busy = true;
        self.page_skills.install.messages.clear();
        self.page_skills.install.error = None;
        let generation = self.page_skills.install.generation;
        let decisions = std::mem::take(&mut self.page_skills.install.decisions);
        cx.spawn(async move |weak, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    install::apply_install(
                        &*host,
                        preview,
                        &decisions,
                        &chrono::Utc::now().to_rfc3339(),
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.install.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.install;
                state.busy = false;
                state.committing = false;
                for item in report.items {
                    let path = item.destination.to_string_lossy();
                    state.messages.push(match item.status {
                        InstallStatus::Installed | InstallStatus::Replaced => t_fmt(
                            L10nKey::SkillsInstallDone,
                            &[("name", &item.name), ("path", &path)],
                        ),
                        InstallStatus::Kept => t_fmt(
                            L10nKey::SkillsInstallRetained,
                            &[("name", &item.name), ("path", &path)],
                        ),
                        InstallStatus::Failed(error) => t_fmt(
                            L10nKey::SkillsInstallError,
                            &[("name", &item.name), ("path", &path), ("error", &error)],
                        ),
                    });
                }
                state.messages.extend(report.warnings);
                this.refresh_skills_page(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- 第三方技能维护（检查更新 / 升级 / 卸载）弹窗 ----

    fn close_skills_maintenance_modal(&mut self, cx: &mut Context<Self>) {
        if self.page_skills.maintenance.committing {
            return;
        }
        self.page_skills.maintenance.invalidate();
        cx.notify();
    }

    fn selected_skill_installation(&self) -> Option<SkillInstallation> {
        let selected = self.page_skills.selected.as_deref()?;
        self.page_skills
            .snapshot
            .as_ref()?
            .installations()
            .iter()
            .find(|skill| skill.path() == selected)
            .cloned()
    }

    fn review_skill_maintenance_page(&mut self, remove: bool, cx: &mut Context<Self>) {
        if self.page_skills.maintenance.busy || self.page_skills.install.target_locked() {
            return;
        }
        let Some(skill) = self.selected_skill_installation() else {
            return;
        };
        if !is_maintainable_skill(&skill) {
            return;
        }
        let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
        let launches = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        let project = self.page_skills.project.clone();
        self.page_skills.maintenance.invalidate();
        self.page_skills.maintenance.open = true;
        self.page_skills.maintenance.path = Some(skill.path().to_path_buf());
        self.page_skills.maintenance.skill_name = Some(skill.name().to_string());
        self.page_skills.maintenance.busy = true;
        self.page_skills
            .modal_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        let generation = self.page_skills.maintenance.generation;
        let Some(host) = HostRegistry::lookup(cx, skill.host()).filter(|h| h.is_connected()) else {
            self.page_skills.maintenance.busy = false;
            self.page_skills.maintenance.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        let fixed_host = host.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (target, request) = target_and_request(&*host, &skill, project, launches)
                        .map_err(|e| e.to_string())?;
                    if remove {
                        let roots = maintenance::private_roots(&*host, &request)
                            .map_err(|e| e.to_string())?;
                        maintenance::preview_remove(&*host, target, &skill, &roots)
                            .map(MaintenanceReview::Remove)
                            .map_err(|e| e.to_string())
                    } else {
                        let resolved = lyrel_foundation::proxy::resolve(
                            "https://api.github.com",
                            proxy.as_deref(),
                        );
                        let http = catalog::desktop_github_transport(resolved);
                        Ok(MaintenanceReview::Update(maintenance::check_update(
                            &*host,
                            target,
                            &skill,
                            http.as_ref(),
                        )))
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.maintenance.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.maintenance;
                state.busy = false;
                match result {
                    Ok(MaintenanceReview::Update(check)) => {
                        state.status = Some(check.status);
                        state.local_changes = Some(check.local_changes);
                        state.update = check.preview;
                        state.messages = check.warnings;
                        state.host = Some(fixed_host);
                    }
                    Ok(MaintenanceReview::Remove(preview)) => {
                        state.remove = Some(preview);
                        state.host = Some(fixed_host);
                    }
                    Err(err) => state.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_skill_maintenance_page(&mut self, remove: bool, cx: &mut Context<Self>) {
        if self.page_skills.maintenance.busy {
            return;
        }
        if !remove && !self.page_skills.maintenance.replace {
            return;
        }
        let plan = if remove {
            self.page_skills
                .maintenance
                .remove
                .take()
                .map(MaintenancePlan::Remove)
        } else {
            self.page_skills
                .maintenance
                .update
                .take()
                .map(MaintenancePlan::Update)
        };
        let Some(plan) = plan else {
            return;
        };
        let Some(host) = self.page_skills.maintenance.host.take() else {
            return;
        };
        self.page_skills.maintenance.busy = true;
        self.page_skills.maintenance.committing = true;
        self.page_skills.maintenance.error = None;
        self.page_skills.maintenance.messages.clear();
        let generation = self.page_skills.maintenance.generation;
        cx.spawn(async move |weak, cx| {
            let messages = cx
                .background_executor()
                .spawn(async move {
                    match plan {
                        MaintenancePlan::Update(preview) => {
                            let report = install::apply_install(
                                &*host,
                                preview,
                                &[InstallDecision::Replace],
                                &chrono::Utc::now().to_rfc3339(),
                            );
                            let mut messages: Vec<String> = report
                                .items
                                .into_iter()
                                .map(|item| match item.status {
                                    InstallStatus::Installed | InstallStatus::Replaced => t_fmt(
                                        L10nKey::SkillsUpdateApplied,
                                        &[("path", &item.destination.to_string_lossy())],
                                    ),
                                    InstallStatus::Kept => t_fmt(
                                        L10nKey::SkillsInstallRetained,
                                        &[
                                            ("name", &item.name),
                                            ("path", &item.destination.to_string_lossy()),
                                        ],
                                    ),
                                    InstallStatus::Failed(error) => t_fmt(
                                        L10nKey::SkillsMaintenanceFailed,
                                        &[("error", &error)],
                                    ),
                                })
                                .collect();
                            messages.extend(report.warnings);
                            messages
                        }
                        MaintenancePlan::Remove(preview) => {
                            let path = preview.destination().to_string_lossy().into_owned();
                            let lock = preview.target().lock_path().to_string_lossy().into_owned();
                            let report = maintenance::apply_remove(&*host, preview);
                            let mut messages = vec![
                                format!("{path}: {}", removal_message(&report.content)),
                                format!("{lock}: {}", removal_message(&report.source_record)),
                            ];
                            messages.extend(report.links.iter().map(|link| {
                                format!(
                                    "{}: {}",
                                    link.path.display(),
                                    removal_message(&link.status)
                                )
                            }));
                            messages.extend(report.warnings);
                            messages
                        }
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_skills.maintenance.generation != generation {
                    return;
                }
                let state = &mut this.page_skills.maintenance;
                state.busy = false;
                state.committing = false;
                state.replace = false;
                state.messages = messages;
                state.status = None;
                state.local_changes = None;
                this.refresh_skills_page(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- 渲染辅助 ----

    fn render_skills_modal_frame(
        &self,
        id: &'static str,
        title: SharedString,
        dismissable: bool,
        on_dismiss: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        body: gpui_kit::AnyElement,
        footer: gpui_kit::AnyElement,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let on_dismiss = std::rc::Rc::new(on_dismiss);
        let dismiss_bg = on_dismiss.clone();
        let dismiss_x = on_dismiss;
        let card = v_flex()
            .id(id)
            .test_support()
            .w(fs(580.))
            .max_w_full()
            .max_h(gpui_kit::relative(0.88))
            .rounded(fs(10.))
            .border_1()
            .border_color(tk.k15)
            .bg(tk.menu)
            .shadow(tk.popover())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(fs(16.))
                    .py(fs(12.))
                    .border_b_1()
                    .border_color(tk.k08)
                    .child(
                        div()
                            .text_size(fs(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.fg)
                            .child(title),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id}-close")))
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .disabled(!dismissable)
                            .accessibility_label(t(L10nKey::Close))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if dismissable {
                                    dismiss_x(this, cx);
                                }
                            })),
                    ),
            )
            .child(
                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                    lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                        SharedString::from(format!("{id}-scrollbar")),
                        div()
                            .id(SharedString::from(format!("{id}-scroll")))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_skills.modal_scroll)
                            .child(div().p(fs(16.)).min_w_0().child(body)),
                        &self.page_skills.modal_scroll,
                    ),
                ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .gap(fs(8.))
                    .px(fs(16.))
                    .py(fs(10.))
                    .border_t_1()
                    .border_color(tk.k08)
                    .child(footer),
            );

        div()
            .id(SharedString::from(format!("{id}-scrim")))
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(fs(16.))
            .bg(gpui_kit::black().opacity(if tk.dark { 0.55 } else { 0.35 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if dismissable {
                        dismiss_bg(this, cx);
                    }
                }),
            )
            .child(card)
            .into_any_element()
    }

    fn render_skills_install_modal(
        &self,
        host_label: SharedString,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let state = &self.page_skills.install;
        let project_text = self
            .page_skills
            .project
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| t(L10nKey::SkillsUserShared).to_string());

        let mut body: Vec<gpui_kit::AnyElement> = vec![
            div()
                .text_size(fs(12.))
                .text_color(tk.k5)
                .child(format!(
                    "{}: {host_label} · {}: {project_text}",
                    t(L10nKey::SkillsMachine),
                    t(L10nKey::SkillsProject)
                ))
                .into_any_element(),
        ];

        let mut footer = h_flex().gap(fs(8.)).child(
            Button::new("skills-install-browse")
                .small()
                .ghost()
                .label(t(L10nKey::SkillsInstallBrowse))
                .disabled(state.committing)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.page_skills.install.open = false;
                    this.page_skills.install.invalidate();
                    cx.notify();
                })),
        );

        if state.busy {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsInstallWorking))
                    .into_any_element(),
            );
        }
        if let Some(err) = &state.error {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.danger)
                    .child(err.clone())
                    .into_any_element(),
            );
        }
        for msg in &state.messages {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.fg)
                    .child(msg.clone())
                    .into_any_element(),
            );
        }

        if let Some(preview) = &state.preview {
            body.push(
                div()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(t(L10nKey::SkillsInstallDestination))
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(
                        preview
                            .target()
                            .shared_root()
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(preview.target().lock_path().to_string_lossy().into_owned())
                    .into_any_element(),
            );
            if let Some(catalogue) = &state.catalogue {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t_fmt(
                            L10nKey::SkillsInstallRefResolved,
                            &[("source", catalogue.tree_sha())],
                        ))
                        .into_any_element(),
                );
            }
            for (ix, item) in preview.items().iter().enumerate() {
                let mut row = v_flex()
                    .gap(fs(4.))
                    .p(fs(10.))
                    .rounded(fs(6.))
                    .border_1()
                    .border_color(tk.k08)
                    .bg(tk.k04)
                    .min_w_0()
                    .child(
                        div()
                            .text_size(fs(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.fg)
                            .child(item.name().to_string()),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(tk.k5)
                            .child(item.destination().to_string_lossy().into_owned()),
                    )
                    .child(div().text_size(fs(12.)).text_color(tk.k5).child(format!(
                        "{} · {} · {}",
                        item.source().url(),
                        item.source().reference.as_deref().unwrap_or("HEAD"),
                        item.skill_path()
                    )));
                if let ExistingContent::Directory { files, bytes } = item.existing() {
                    row = row
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.warn_text)
                                .child(t_fmt(
                                    L10nKey::SkillsCompanions,
                                    &[
                                        ("files", &files.to_string()),
                                        ("bytes", &skill_size(*bytes)),
                                        ("limited", ""),
                                    ],
                                )),
                        )
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(t(L10nKey::SkillsInstallKeep)),
                        )
                        .child(
                            Checkbox::new(SharedString::from(format!(
                                "skills-replace-{}",
                                item.name()
                            )))
                            .small()
                            .label(t(L10nKey::SkillsInstallReplace))
                            .checked(matches!(
                                state.decisions.get(ix),
                                Some(InstallDecision::Replace)
                            ))
                            .on_click(cx.listener(
                                move |this, checked, _, cx| {
                                    if let Some(slot) =
                                        this.page_skills.install.decisions.get_mut(ix)
                                    {
                                        *slot = if *checked {
                                            InstallDecision::Replace
                                        } else {
                                            InstallDecision::Keep
                                        };
                                    }
                                    cx.notify();
                                },
                            )),
                        );
                }
                body.push(row.into_any_element());
            }
            footer = footer
                .child(
                    Button::new("skills-install-cancel")
                        .small()
                        .ghost()
                        .label(t(L10nKey::SkillsInstallCancel))
                        .disabled(state.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page_skills.install.cancel_review();
                            this.page_skills
                                .modal_scroll
                                .set_offset(gpui_kit::point(px(0.), px(0.)));
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("skills-install-confirm")
                        .small()
                        .primary()
                        .label(t(L10nKey::SkillsInstallConfirm))
                        .disabled(state.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page_skills
                                .modal_scroll
                                .set_offset(gpui_kit::point(px(0.), px(0.)));
                            this.confirm_public_install_page(cx);
                        })),
                );
        } else {
            for (label, input, id) in [
                (
                    L10nKey::SkillsGithubSource,
                    &state.source_input,
                    "skills-install-source",
                ),
                (L10nKey::SkillsRef, &state.ref_input, "skills-install-ref"),
                (
                    L10nKey::SkillsSubpath,
                    &state.subpath_input,
                    "skills-install-subpath",
                ),
            ] {
                if let Some(inp) = input {
                    body.push(
                        v_flex()
                            .gap(fs(4.))
                            .child(div().text_size(fs(12.)).text_color(tk.k5).child(t(label)))
                            .child(
                                Input::new(inp)
                                    .id(id)
                                    .small()
                                    .aria_label(t(label))
                                    .disabled(state.busy),
                            )
                            .into_any_element(),
                    );
                }
            }
            let source_empty = state
                .source_input
                .as_ref()
                .map(|i| i.read(cx).value().trim().is_empty())
                .unwrap_or(true);
            let is_proj = state.project_scope;
            let scope_label = t(if is_proj {
                L10nKey::SkillsProjectShared
            } else {
                L10nKey::SkillsUserShared
            });
            let weak = cx.entity().downgrade();
            let scope_picker = Button::new("skills-install-scope")
                .small()
                .ghost()
                .bg(tk.k05)
                .disabled(state.busy)
                .accessibility_label(format!(
                    "{} · {scope_label}",
                    t(L10nKey::SkillsInstallScope)
                ))
                .child(
                    h_flex()
                        .gap(fs(8.))
                        .items_center()
                        .child(scope_label)
                        .child(Icon::new(IconName::ChevronDown).small()),
                )
                .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, move |menu, _, _| {
                    let weak_u = weak.clone();
                    let weak_p = weak.clone();
                    menu.item(
                        PopupMenuItem::new(t(L10nKey::SkillsUserShared))
                            .checked(!is_proj)
                            .on_click(move |_, _, cx| {
                                let _ = weak_u.update(cx, |this, cx| {
                                    this.page_skills.install.project_scope = false;
                                    this.page_skills.install.invalidate();
                                    cx.notify();
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t(L10nKey::SkillsProjectShared))
                            .checked(is_proj)
                            .on_click(move |_, _, cx| {
                                let _ = weak_p.update(cx, |this, cx| {
                                    this.page_skills.install.project_scope = true;
                                    this.page_skills.install.invalidate();
                                    cx.notify();
                                });
                            }),
                    )
                });

            body.push(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(fs(8.))
                    .child(
                        Button::new("skills-discover")
                            .small()
                            .primary()
                            .label(t(L10nKey::SkillsDiscover))
                            .disabled(state.busy || source_empty)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.discover_public_skills_page(cx);
                            })),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(fs(8.))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::SkillsInstallScope)),
                            )
                            .child(scope_picker),
                    )
                    .into_any_element(),
            );

            if state.project_scope && self.page_skills.project.is_none() {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.warn_text)
                        .child(t(L10nKey::SkillsProjectHint))
                        .into_any_element(),
                );
            }

            if let Some(catalogue) = &state.catalogue {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t_fmt(
                            L10nKey::SkillsInstallRefResolved,
                            &[("source", catalogue.tree_sha())],
                        ))
                        .into_any_element(),
                );
                for problem in catalogue.problems() {
                    body.push(
                        div()
                            .text_size(fs(12.))
                            .text_color(tk.warn_text)
                            .child(problem.clone())
                            .into_any_element(),
                    );
                }
                body.push(
                    div()
                        .text_size(fs(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tk.fg)
                        .child(t_fmt(
                            L10nKey::SkillsInstallCandidates,
                            &[("count", &catalogue.candidates().len().to_string())],
                        ))
                        .into_any_element(),
                );
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SkillsInstallSelect))
                        .into_any_element(),
                );
                for candidate in catalogue.candidates() {
                    let path = candidate.skill_path.clone();
                    body.push(
                        v_flex()
                            .gap(fs(2.))
                            .p(fs(8.))
                            .rounded(fs(6.))
                            .border_1()
                            .border_color(tk.k08)
                            .child(
                                Checkbox::new(SharedString::from(format!(
                                    "skills-candidate-{path}"
                                )))
                                .small()
                                .label(candidate.name.clone())
                                .checked(state.selected.contains(&path))
                                .disabled(state.busy)
                                .on_click(cx.listener(
                                    move |this, checked, _, cx| {
                                        if *checked {
                                            this.page_skills.install.selected.insert(path.clone());
                                        } else {
                                            this.page_skills.install.selected.remove(&path);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.fg)
                                    .child(candidate.description.clone()),
                            )
                            .child(
                                div()
                                    .text_size(fs(11.5))
                                    .text_color(tk.k5)
                                    .child(candidate.skill_path.clone()),
                            )
                            .into_any_element(),
                    );
                }
                footer = footer.child(
                    Button::new("skills-install-review")
                        .small()
                        .primary()
                        .label(t(L10nKey::SkillsInstallReview))
                        .disabled(
                            state.busy
                                || state.selected.is_empty()
                                || (state.project_scope && self.page_skills.project.is_none()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page_skills
                                .modal_scroll
                                .set_offset(gpui_kit::point(px(0.), px(0.)));
                            this.review_public_install_page(cx);
                        })),
                );
            }

            if let Some(search_inp) = &state.search_input {
                let query_len = search_inp.read(cx).value().trim().chars().count();
                body.push(
                    v_flex()
                        .pt(fs(8.))
                        .border_t_1()
                        .border_color(tk.k08)
                        .gap(fs(6.))
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(t(L10nKey::SkillsRegistryQuery)),
                        )
                        .child(
                            h_flex()
                                .gap(fs(8.))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(search_inp)
                                            .id("skills-registry-query")
                                            .small()
                                            .aria_label(t(L10nKey::SkillsRegistryQuery))
                                            .disabled(state.busy),
                                    ),
                                )
                                .child(
                                    Button::new("skills-registry-search")
                                        .small()
                                        .ghost()
                                        .bg(tk.k05)
                                        .label(t(L10nKey::SkillsRegistrySearch))
                                        .disabled(state.busy || query_len < 2)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.search_public_skills_page(cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_size(fs(11.5))
                                .text_color(tk.k45)
                                .child(t(L10nKey::SkillsRegistryNote)),
                        )
                        .into_any_element(),
                );
            }

            for hit in &state.hits {
                let source = format!("{}@{}", hit.source.repository(), hit.skill_id);
                body.push(
                    Button::new(SharedString::from(format!("skills-registry-{}", hit.id)))
                        .small()
                        .ghost()
                        .w_full()
                        .justify_start()
                        .label(format!("{} — {}", hit.name, hit.source.repository()))
                        .disabled(state.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(inp) = &this.page_skills.install.source_input {
                                inp.update(cx, |i, cx| i.set_value(source.clone(), window, cx));
                            }
                            if let Some(inp) = &this.page_skills.install.ref_input {
                                inp.update(cx, |i, cx| i.set_value("", window, cx));
                            }
                            if let Some(inp) = &this.page_skills.install.subpath_input {
                                inp.update(cx, |i, cx| i.set_value("", window, cx));
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }

            if (state.searched && state.hits.is_empty()
                || state.discovered
                    && state
                        .catalogue
                        .as_ref()
                        .is_some_and(|c| c.candidates().is_empty()))
                && state.error.is_none()
            {
                body.push(
                    div()
                        .text_size(fs(12.5))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SkillsInstallEmpty))
                        .into_any_element(),
                );
            }
        }

        for key in [
            L10nKey::SkillsInstallSafety,
            L10nKey::SkillsGithubAuthorization,
        ] {
            body.push(
                div()
                    .text_size(fs(11.5))
                    .text_color(tk.k45)
                    .child(t(key))
                    .into_any_element(),
            );
        }

        self.render_skills_modal_frame(
            "skills-install-dialog",
            t(L10nKey::SkillsInstallTitle).into(),
            !state.committing,
            |this, cx| this.close_skills_install_modal(cx),
            v_flex()
                .gap(fs(10.))
                .min_w_0()
                .children(body)
                .into_any_element(),
            footer.into_any_element(),
            tk,
            cx,
        )
    }

    fn render_skills_maintenance_modal(
        &self,
        host_label: SharedString,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let state = &self.page_skills.maintenance;
        let mut body: Vec<gpui_kit::AnyElement> = vec![
            div()
                .text_size(fs(12.))
                .text_color(tk.k5)
                .child(format!("{}: {host_label}", t(L10nKey::SkillsMachine)))
                .into_any_element(),
        ];
        if let Some(name) = &state.skill_name {
            body.push(
                div()
                    .text_size(fs(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(name.clone())
                    .into_any_element(),
            );
        }
        if let Some(path) = &state.path {
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(format!(
                        "{}: {}",
                        t(L10nKey::SkillsLocation),
                        path.display()
                    ))
                    .into_any_element(),
            );
        }

        let mut footer = h_flex().gap(fs(8.)).child(
            Button::new("skills-maintenance-cancel")
                .small()
                .ghost()
                .label(t(L10nKey::SkillsMaintenanceCancel))
                .disabled(state.committing)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_skills_maintenance_modal(cx);
                })),
        );

        if state.busy {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsMaintenanceWorking))
                    .into_any_element(),
            );
        }
        if let Some(status) = &state.status {
            let (key, reason) = match status {
                UpdateStatus::Available => (L10nKey::SkillsUpdateAvailable, None),
                UpdateStatus::UpToDate => (L10nKey::SkillsUpdateCurrent, None),
                UpdateStatus::DeletedUpstream => (L10nKey::SkillsUpdateDeleted, None),
                UpdateStatus::UnknownSource(reason) => (L10nKey::SkillsUpdateUnknown, Some(reason)),
                UpdateStatus::Failed(reason) => (L10nKey::SkillsUpdateFailed, Some(reason)),
            };
            body.push(
                div()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(t(key))
                    .into_any_element(),
            );
            if let Some(reason) = reason {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(reason.clone())
                        .into_any_element(),
                );
            }
        }

        if let Some(preview) = &state.update {
            let changes = match state.local_changes.as_ref() {
                Some(LocalChanges::Unmodified) => L10nKey::SkillsBaselineUnmodified,
                Some(LocalChanges::Modified) => L10nKey::SkillsBaselineModified,
                _ => L10nKey::SkillsBaselineUnknown,
            };
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.warn_text)
                    .child(t(changes))
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(preview.target().lock_path().to_string_lossy().into_owned())
                    .into_any_element(),
            );
            for item in preview.items() {
                body.push(
                    v_flex()
                        .gap(fs(2.))
                        .p(fs(8.))
                        .rounded(fs(6.))
                        .border_1()
                        .border_color(tk.k08)
                        .bg(tk.k04)
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.fg)
                                .child(item.destination().display().to_string()),
                        )
                        .child(div().text_size(fs(11.5)).text_color(tk.k5).child(format!(
                            "{} · {} · {}",
                            item.source().repository(),
                            item.source().reference.as_deref().unwrap_or("HEAD"),
                            item.skill_path()
                        )))
                        .into_any_element(),
                );
            }
            body.push(
                Checkbox::new("skills-update-replace")
                    .small()
                    .checked(state.replace)
                    .label(t(L10nKey::SkillsUpdateReplace))
                    .on_click(cx.listener(|this, checked, _, cx| {
                        if !this.page_skills.maintenance.busy {
                            this.page_skills.maintenance.replace = *checked;
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            footer = footer.child(
                Button::new("skills-update-confirm")
                    .small()
                    .primary()
                    .label(t(L10nKey::SkillsUpdateConfirm))
                    .disabled(state.busy || !state.replace)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page_skills
                            .modal_scroll
                            .set_offset(gpui_kit::point(px(0.), px(0.)));
                        this.confirm_skill_maintenance_page(false, cx);
                    })),
            );
        }

        if let Some(preview) = &state.remove {
            body.push(
                div()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(t(L10nKey::SkillsRemoveImpact))
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(preview.destination().to_string_lossy().into_owned())
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(format!(
                        "{} · {}",
                        preview.target().lock_path().display(),
                        preview.lock_key().unwrap_or(t(L10nKey::SkillsNoSource))
                    ))
                    .into_any_element(),
            );
            body.push(
                div()
                    .text_size(fs(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(t(L10nKey::SkillsRemoveLinks))
                    .into_any_element(),
            );
            if preview.links().is_empty() {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SkillsRemoveNoLinks))
                        .into_any_element(),
                );
            }
            for link in preview.links() {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(format!(
                            "{} → {}",
                            link.path().display(),
                            link.target().display()
                        ))
                        .into_any_element(),
                );
            }
            for warning in preview.warnings() {
                body.push(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.warn_text)
                        .child(warning.clone())
                        .into_any_element(),
                );
            }
            footer = footer.child(
                Button::new("skills-remove-confirm")
                    .small()
                    .danger()
                    .label(t(L10nKey::SkillsRemoveConfirm))
                    .disabled(state.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page_skills
                            .modal_scroll
                            .set_offset(gpui_kit::point(px(0.), px(0.)));
                        this.confirm_skill_maintenance_page(true, cx);
                    })),
            );
        } else if !state.busy && !state.committing && state.messages.is_empty() {
            // 在检查更新结果视图中也提供一键切换到卸载审查的入口
            footer = footer.child(
                Button::new("skills-maintenance-switch-remove")
                    .small()
                    .ghost()
                    .label(t(L10nKey::SkillsRemoveReview))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.review_skill_maintenance_page(true, cx);
                    })),
            );
        }

        if let Some(error) = &state.error {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        for msg in &state.messages {
            body.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.fg)
                    .child(msg.clone())
                    .into_any_element(),
            );
        }

        self.render_skills_modal_frame(
            "skills-maintenance-dialog",
            t(L10nKey::SkillsMaintenanceTitle).into(),
            !state.committing,
            |this, cx| this.close_skills_maintenance_modal(cx),
            v_flex()
                .gap(fs(10.))
                .min_w_0()
                .children(body)
                .into_any_element(),
            footer.into_any_element(),
            tk,
            cx,
        )
    }

    fn render_lyrel_guide_card(
        &self,
        host_label: SharedString,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let state = &self.page_skills;
        let busy = state.guide_busy || state.guide_loading;
        let status = state.guide_status.as_ref();

        let status_label: SharedString = if state.guide_loading {
            t(L10nKey::SkillsLoading).into()
        } else if let Some(st) = status {
            t(guide_state_key(st.state)).into()
        } else {
            t(L10nKey::SkillsUnknown).into()
        };
        let status_color = match status.map(|s| s.state) {
            Some(LyrelSkillState::Installed) => tk.ok,
            Some(
                LyrelSkillState::Outdated | LyrelSkillState::Modified | LyrelSkillState::Foreign,
            ) => tk.warn_text,
            _ => tk.k5,
        };

        let can_install = !busy
            && matches!(
                status.map(|s| s.state),
                Some(LyrelSkillState::NotInstalled | LyrelSkillState::Outdated)
            );
        let can_uninstall = !busy
            && matches!(
                status.map(|s| s.state),
                Some(
                    LyrelSkillState::Installed
                        | LyrelSkillState::Outdated
                        | LyrelSkillState::Modified
                )
            );
        let install_label = if matches!(status.map(|s| s.state), Some(LyrelSkillState::Outdated)) {
            t(L10nKey::SkillsLyrelGuideUpdate)
        } else {
            t(L10nKey::SkillsLyrelGuideInstall)
        };

        let current_choice = state.guide_target;
        let mut choices = vec![GuideTargetChoice::Shared];
        for agent in HookAgent::ALL {
            choices.push(GuideTargetChoice::Agent(agent));
        }
        choices.push(GuideTargetChoice::Project);
        let current_target_label = current_choice.label();

        let target_picker = Button::new("skills-lyrel-guide-target")
            .small()
            .ghost()
            .w(fs(208.))
            .min_w_0()
            .disabled(busy)
            .accessibility_label(format!(
                "{} · {current_target_label}",
                t(L10nKey::SkillsLyrelGuideTarget)
            ))
            .tooltip(current_target_label.clone())
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap(fs(8.))
                    .child(div().flex_1().truncate().child(current_target_label))
                    .child(Icon::new(IconName::ChevronDown).small()),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, {
                let weak = cx.entity().downgrade();
                move |mut menu, _, _| {
                    for choice in &choices {
                        let choice = *choice;
                        let weak = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(choice.label())
                                .checked(choice == current_choice)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.select_lyrel_guide_target_page(choice, cx);
                                    });
                                }),
                        );
                    }
                    menu
                }
            });

        let resolved_path = status
            .map(|s| s.path.to_string_lossy().into_owned())
            .unwrap_or_default();

        v_flex()
            .id("skills-lyrel-guide-card")
            .test_support()
            .flex_none()
            .gap(fs(4.))
            .px(fs(12.))
            .py(fs(8.))
            .mb(fs(8.))
            .rounded(fs(8.))
            .border_1()
            .border_color(tk.k15)
            .bg(tk.k04)
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(fs(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(fs(8.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(fs(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.fg)
                                    .child(t(L10nKey::SkillsLyrelGuideTitle)),
                            )
                            .child(
                                div()
                                    .id("skills-lyrel-guide-status")
                                    .test_support()
                                    .text_size(fs(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(status_color)
                                    .child(status_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(fs(8.))
                            .child(target_picker)
                            .child(
                                Button::new("skills-lyrel-guide-install")
                                    .small()
                                    .primary()
                                    .label(install_label)
                                    .disabled(!can_install)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_lyrel_guide_page(cx);
                                    })),
                            )
                            .child(
                                Button::new("skills-lyrel-guide-uninstall")
                                    .small()
                                    .ghost()
                                    .label(t(L10nKey::SkillsLyrelGuideUninstall))
                                    .disabled(!can_uninstall)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.uninstall_lyrel_guide_page(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(fs(8.))
                    .min_w_0()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(
                        div()
                            .id("skills-lyrel-guide-host")
                            .test_support()
                            .flex_none()
                            .child(host_label),
                    )
                    .when(!resolved_path.is_empty(), |row| {
                        row.child("·").child(
                            div()
                                .id("skills-lyrel-guide-path")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(resolved_path),
                        )
                    }),
            )
            .when_some(state.guide_notice.clone(), |card, notice| {
                card.child(
                    div()
                        .id("skills-lyrel-guide-notice")
                        .test_support()
                        .text_size(fs(12.))
                        .text_color(tk.warn_text)
                        .child(notice),
                )
            })
            .when_some(state.guide_error.clone(), |card, err| {
                card.child(
                    div()
                        .id("skills-lyrel-guide-error")
                        .test_support()
                        .text_size(fs(12.))
                        .text_color(tk.danger)
                        .child(err),
                )
            })
            .into_any_element()
    }

    fn render_skill_detail(
        &self,
        skill: &SkillInstallation,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let path = skill.path().to_path_buf();
        let markdown_path = skill.document().to_path_buf();
        let browse_path = if skill.document() == skill.path() {
            skill
                .document()
                .parent()
                .unwrap_or(skill.path())
                .to_path_buf()
        } else {
            path.clone()
        };
        let copy_path = path.to_string_lossy().into_owned();
        let scope = skill_scope(skill);
        let is_local = skill.host().is_local();
        let maintainable = is_maintainable_skill(skill);
        let maint_disabled =
            self.page_skills.maintenance.target_locked() || self.page_skills.install.open;
        let discovery = skill.sources().iter().map(|source| source.state()).next();
        let uniform_state = discovery.filter(|state| {
            skill
                .sources()
                .iter()
                .all(|source| source.state() == *state)
        });

        let mut content: Vec<gpui_kit::AnyElement> = Vec::new();
        content.push(
            h_flex()
                .gap(fs(12.))
                .min_w_0()
                .child(
                    div()
                        .size(fs(32.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(fs(6.))
                        .bg(tk.k05)
                        .child(skill_icon(tk)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(fs(2.))
                        .child(
                            div()
                                .id("skills-detail-name")
                                .test_support()
                                .truncate()
                                .text_size(fs(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tk.fg)
                                .child(skill.name().to_string()),
                        )
                        .child(div().truncate().text_size(fs(12.)).text_color(tk.k5).child(
                            format!(
                                    "{} · {}",
                                    t(source_key(scope)),
                                    t(uniform_state
                                        .map(state_key)
                                        .unwrap_or(L10nKey::SkillsMixedState))
                                ),
                        )),
                )
                .into_any_element(),
        );
        content.push(
            div()
                .text_size(fs(13.))
                .text_color(tk.fg)
                .child(
                    skill
                        .description()
                        .unwrap_or(t(L10nKey::SkillsNoDescription))
                        .to_string(),
                )
                .into_any_element(),
        );

        let companions = skill.companions();
        let mut metadata = v_flex()
            .id("skills-detail-metadata")
            .test_support()
            .min_w_0();
        if let Some(hint) = skill.invocation() {
            metadata = metadata.child(skill_detail_row(
                "skills-argument-hint".into(),
                t(L10nKey::SkillsInvocation).into(),
                hint.to_string(),
                false,
                tk,
            ));
        }
        metadata = metadata.child(skill_detail_row(
            "skills-location".into(),
            t(L10nKey::SkillsLocation).into(),
            path.to_string_lossy().into_owned(),
            true,
            tk,
        ));
        for (id, key, value) in [
            (
                "skills-contents",
                L10nKey::SkillsContents,
                t_fmt(
                    L10nKey::SkillsCompanions,
                    &[
                        ("files", &companions.files().to_string()),
                        ("bytes", &skill_size(companions.bytes())),
                        (
                            "limited",
                            if companions.is_incomplete() {
                                t(L10nKey::SkillsFileLimit)
                            } else {
                                ""
                            },
                        ),
                    ],
                ),
            ),
            (
                "skills-updated",
                L10nKey::SkillsUpdated,
                skill
                    .updated()
                    .map(|time| skill_timestamp(time.secs))
                    .unwrap_or_else(|| t(L10nKey::SkillsUnknown).to_string()),
            ),
            (
                "skills-origin",
                L10nKey::SkillsOrigin,
                skill
                    .origin()
                    .unwrap_or(t(L10nKey::SkillsNoSource))
                    .to_string(),
            ),
        ] {
            metadata = metadata.child(skill_detail_row(id.into(), t(key).into(), value, false, tk));
        }
        content.push(metadata.into_any_element());

        for problem in skill.problems() {
            content.push(
                div()
                    .text_color(tk.warn_text)
                    .text_size(fs(13.))
                    .child(problem.clone())
                    .into_any_element(),
            );
        }

        let mut actions = h_flex()
            .id("skills-detail-actions")
            .test_support()
            .flex_wrap()
            .gap(fs(8.))
            .when(is_local, |row| {
                row.child(
                    kit::button(
                        "skills-open-file",
                        t(L10nKey::SkillsOpenFile),
                        kit::BtnKind::Secondary,
                    )
                    .on_click(move |_, _, _| {
                        crate::ui::open_external_path(&markdown_path);
                    }),
                )
                .child(
                    kit::button(
                        "skills-browse-files",
                        t(L10nKey::SkillsBrowseFiles),
                        kit::BtnKind::Secondary,
                    )
                    .on_click(move |_, _, _| {
                        crate::ui::open_external_path(&browse_path);
                    }),
                )
            })
            .child(
                kit::button(
                    "skills-copy-path",
                    t(L10nKey::SkillsCopyPath),
                    kit::BtnKind::Secondary,
                )
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                }),
            );

        if maintainable {
            actions = actions
                .child(
                    Button::new("skills-detail-check-update")
                        .small()
                        .ghost()
                        .bg(tk.k05)
                        .label(t(L10nKey::SkillsCheckUpdate))
                        .disabled(maint_disabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.review_skill_maintenance_page(false, cx);
                        })),
                )
                .child(
                    Button::new("skills-detail-remove-review")
                        .small()
                        .ghost()
                        .bg(tk.k05)
                        .label(t(L10nKey::SkillsRemoveReview))
                        .disabled(maint_disabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.review_skill_maintenance_page(true, cx);
                        })),
                );
        }
        content.push(actions.into_any_element());

        if scope == SourceKind::AgentPrivate {
            content.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsReadonly))
                    .into_any_element(),
            );
        }

        if let Some(markdown) = skill.markdown() {
            let safe =
                lyrel_insights::github::markdown::sanitize(markdown, t(L10nKey::GitHubImage));
            content.push(
                div()
                    .pt(fs(8.))
                    .border_t_1()
                    .border_color(tk.k08)
                    .text_size(fs(12.))
                    .text_color(tk.k45)
                    .child("SKILL.md")
                    .into_any_element(),
            );
            content.push(
                TextView::markdown(
                    SharedString::from(format!("skill-markdown-{}", row_id(skill.path()))),
                    safe,
                )
                .selectable(true)
                .markdown_extensions(
                    gpui_kit::component::text::MarkdownExtensions::default().frontmatter(),
                )
                .markdown_block_parser(|node, parse| {
                    if matches!(node, gpui_kit::component::text::markdown_ast::Node::Yaml(_)) {
                        return Some(
                            gpui_kit::component::text::MarkdownNode::new("skill-frontmatter", ())
                                .text(""),
                        );
                    }
                    (!safe_node(node)).then(|| {
                        let source = parse.node_source(node).unwrap_or_default().to_string();
                        gpui_kit::component::text::MarkdownNode::new("skill-unsafe", source.clone())
                            .text(source)
                    })
                })
                .markdown_block_renderer("skill-frontmatter", |_, _, _| div().h_0())
                .markdown_block_renderer("skill-unsafe", |node, _, _| {
                    div().child(node.data::<String>().cloned().unwrap_or_default())
                })
                .into_any_element(),
            );
        }

        v_flex()
            .gap(fs(12.))
            .min_w_0()
            .children(content)
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_skills(
        &mut self,
        _cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.ensure_skills_page_ready(window, cx);
        let tk = Tk::of(cx);
        let locked = self.skills_target_locked();

        let host_entries: Vec<(HostId, SharedString)> = HostRegistry::entries(cx)
            .into_iter()
            .map(|(id, alias, _)| (id, host_display_label(id, alias.as_deref())))
            .collect();
        let current_host_id = self.page_skills.selected_host;
        let current_host_label: SharedString = host_entries
            .iter()
            .find(|(id, _)| *id == current_host_id)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| t(L10nKey::AppAgentHooksThisComputer).into());

        let host_picker = Button::new("skills-machine")
            .small()
            .ghost()
            .w(fs(176.))
            .min_w_0()
            .disabled(locked)
            .accessibility_label(format!(
                "{} · {current_host_label}",
                t(L10nKey::SkillsMachine)
            ))
            .tooltip(current_host_label.clone())
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap(fs(8.))
                    .child(div().flex_1().truncate().child(current_host_label.clone()))
                    .child(Icon::new(IconName::ChevronDown).small()),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, {
                let weak = cx.entity().downgrade();
                let entries = host_entries.clone();
                move |mut menu, _, _| {
                    for (id, label) in &entries {
                        let id = *id;
                        let weak = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(id == current_host_id)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.select_skills_host_page(id, cx);
                                    });
                                }),
                        );
                    }
                    menu
                }
            });

        let selected_skill = self.selected_skill_installation();
        let can_maintain_selected = selected_skill.as_ref().is_some_and(is_maintainable_skill);

        let install_trigger = Button::new("skills-install-open")
            .small()
            .ghost()
            .bg(tk.k05)
            .icon(IconName::Plus)
            .label(t(L10nKey::SkillsInstallTitle))
            .accessibility_label(t(L10nKey::SkillsInstallTitle))
            .tooltip(t(L10nKey::SkillsInstallTitle))
            .disabled(
                self.page_skills.maintenance.target_locked() || self.page_skills.maintenance.open,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.page_skills
                    .modal_scroll
                    .set_offset(gpui_kit::point(px(0.), px(0.)));
                this.page_skills.install.open = true;
                if let Some(inp) = &this.page_skills.install.source_input {
                    inp.update(cx, |i, cx| i.focus(window, cx));
                }
                cx.notify();
            }));

        let maintenance_trigger = Button::new("skills-maintenance-open")
            .small()
            .ghost()
            .bg(tk.k05)
            .label(t(L10nKey::SkillsCheckUpdate))
            .accessibility_label(t(L10nKey::SkillsMaintenanceTitle))
            .tooltip(t(L10nKey::SkillsMaintenanceTitle))
            .disabled(
                !can_maintain_selected
                    || self.page_skills.maintenance.target_locked()
                    || self.page_skills.install.open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.review_skill_maintenance_page(false, cx);
            }));

        let guide_card = self.render_lyrel_guide_card(current_host_label.clone(), &tk, cx);

        let local_query = self
            .page_skills
            .query_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let effective_query = if !local_query.trim().is_empty() {
            local_query
        } else {
            query_lower.to_owned()
        };

        let filter = self.page_skills.filter;
        let total = self
            .page_skills
            .snapshot
            .as_ref()
            .map_or(0, |s| s.installations().len());
        let mut matches: Vec<SkillInstallation> = self
            .page_skills
            .snapshot
            .as_ref()
            .map(|s| s.filtered(&effective_query, filter).cloned().collect())
            .unwrap_or_default();
        matches.sort_unstable_by(|a, b| {
            let scope_ord = |s: &SkillInstallation| match skill_scope(s) {
                SourceKind::UserShared => 0,
                SourceKind::ProjectShared => 1,
                SourceKind::AgentPrivate => 2,
            };
            (scope_ord(a), a.name(), a.path()).cmp(&(scope_ord(b), b.name(), b.path()))
        });

        let page = self
            .page_skills
            .page
            .min(matches.len().saturating_sub(1) / 50);

        let mut rows = v_flex().gap(fs(4.)).p(fs(8.)).min_w_0();
        if self.page_skills.loading {
            rows = rows.child(
                div()
                    .p(fs(8.))
                    .text_size(fs(13.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsLoading)),
            );
        }
        if self.page_skills.error.is_some()
            || self
                .page_skills
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.problems().is_empty())
        {
            rows = rows.child(
                div()
                    .p(fs(8.))
                    .text_size(fs(13.))
                    .text_color(tk.warn_text)
                    .child(t(L10nKey::SkillsIncomplete)),
            );
        }
        if let Some(error) = &self.page_skills.error {
            rows = rows.child(
                div()
                    .p(fs(8.))
                    .text_size(fs(13.))
                    .text_color(tk.danger)
                    .child(error.clone()),
            );
        }
        if let Some(snapshot) = &self.page_skills.snapshot {
            for problem in snapshot.problems() {
                rows = rows.child(
                    div()
                        .p(fs(8.))
                        .text_size(fs(13.))
                        .text_color(tk.warn_text)
                        .child(problem.clone()),
                );
            }
        }
        if matches.is_empty() && !self.page_skills.loading {
            rows = rows.child(
                div()
                    .p(fs(8.))
                    .text_size(fs(13.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsEmpty)),
            );
        }

        let mut previous_scope = None;
        for skill in matches.iter().skip(page * 50).take(50) {
            let scope = skill_scope(skill);
            if previous_scope != Some(scope) {
                let count = matches.iter().filter(|s| skill_scope(s) == scope).count();
                rows = rows.child(
                    h_flex()
                        .gap(fs(8.))
                        .px(fs(8.))
                        .pt(fs(8.))
                        .pb(fs(4.))
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(t(source_key(scope))),
                        )
                        .child(count.to_string()),
                );
                previous_scope = Some(scope);
            }
            let path = skill.path().to_path_buf();
            let selected = self.page_skills.selected.as_deref() == Some(path.as_path());
            let scopes = skill
                .sources()
                .iter()
                .map(|source| {
                    let sc = t(source_key(source.kind()));
                    if source.kind() == SourceKind::ProjectShared {
                        let owner = source
                            .project()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy())
                            .unwrap_or_default();
                        format!("{} · {sc} · {owner}", source.agent().display_name())
                    } else {
                        format!("{} · {sc}", source.agent().display_name())
                    }
                })
                .collect::<Vec<_>>()
                .join(" · ");

            rows = rows.child(
                Button::new(SharedString::from(row_id(&path)))
                    .ghost()
                    .w_full()
                    .h_auto()
                    .px(fs(8.))
                    .py(fs(4.))
                    .justify_start()
                    .accessibility_label(format!(
                        "{} · {} · {}",
                        skill.name(),
                        scopes,
                        path.display()
                    ))
                    .when(selected, |button| button.bg(tk.k06))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap(fs(8.))
                            .items_center()
                            .child(skill_icon(&tk))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(fs(13.5))
                                            .truncate()
                                            .text_color(tk.fg)
                                            .font_weight(if selected {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .child(skill.name().to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(12.))
                                            .truncate()
                                            .text_color(tk.k5)
                                            .child(
                                                skill.description().unwrap_or(&scopes).to_string(),
                                            ),
                                    ),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page_skills.selected = Some(path.clone());
                        this.page_skills
                            .detail_scroll
                            .set_offset(gpui_kit::point(px(0.), px(0.)));
                        cx.notify();
                    })),
            );
        }

        let pagination = (matches.len() > 50).then(|| {
            let last = matches.len().saturating_sub(1) / 50;
            h_flex()
                .flex_none()
                .px(fs(8.))
                .py(fs(4.))
                .items_center()
                .justify_between()
                .gap(fs(8.))
                .child(
                    Button::new("skills-prev")
                        .small()
                        .ghost()
                        .label("←")
                        .accessibility_label(t(L10nKey::SkillsBack))
                        .disabled(page == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page_skills.page = this.page_skills.page.saturating_sub(1);
                            this.page_skills
                                .list_scroll
                                .set_offset(gpui_kit::point(px(0.), px(0.)));
                            cx.notify();
                        })),
                )
                .child(div().text_size(fs(12.5)).text_color(tk.k6).child(format!(
                    "{} / {}",
                    page + 1,
                    last + 1
                )))
                .child(
                    Button::new("skills-next")
                        .small()
                        .ghost()
                        .label("→")
                        .accessibility_label(t(L10nKey::SkillsNextPage))
                        .disabled(page == last)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.page_skills.page = (page + 1).min(last);
                            this.page_skills
                                .list_scroll
                                .set_offset(gpui_kit::point(px(0.), px(0.)));
                            cx.notify();
                        })),
                )
        });

        let filter_options = [
            None,
            Some(SourceKind::UserShared),
            Some(SourceKind::ProjectShared),
            Some(SourceKind::AgentPrivate),
        ];
        let filter_label = t(filter.map(source_key).unwrap_or(L10nKey::SkillsAllSources));
        let source_picker = Button::new("skills-source")
            .small()
            .ghost()
            .bg(tk.k05)
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(fs(8.))
                    .child(div().truncate().child(filter_label))
                    .child(Icon::new(IconName::ChevronDown).small()),
            )
            .accessibility_label(format!("{} · {filter_label}", t(L10nKey::SkillsSource)))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, {
                let weak = cx.entity().downgrade();
                move |mut menu, _, _| {
                    for kind in filter_options {
                        let weak = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(t(kind
                                .map(source_key)
                                .unwrap_or(L10nKey::SkillsAllSources)))
                            .checked(kind == filter)
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.page_skills.filter = kind;
                                    this.page_skills.page = 0;
                                    this.page_skills
                                        .list_scroll
                                        .set_offset(gpui_kit::point(px(0.), px(0.)));
                                    cx.notify();
                                });
                            }),
                        );
                    }
                    menu
                }
            });

        let left_pane = v_flex()
            .h_full()
            .min_h_0()
            .min_w_0()
            .w(fs(272.))
            .flex_none()
            .overflow_hidden()
            .border_r_1()
            .border_color(tk.k08)
            .child(
                v_flex()
                    .flex_none()
                    .p(fs(8.))
                    .gap(fs(8.))
                    .children(self.page_skills.query_input.as_ref().map(|inp| {
                        Input::new(inp)
                            .id("skills-query")
                            .small()
                            .prefix(Icon::new(IconName::Search).small())
                            .w_full()
                            .aria_label(t(L10nKey::SkillsSearch))
                    }))
                    .child(source_picker),
            )
            .child(
                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                    lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                        "skills-list-scrollbar",
                        div()
                            .id("skills-list-scroll")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_skills.list_scroll)
                            .child(rows),
                        &self.page_skills.list_scroll,
                    ),
                ),
            )
            .children(pagination)
            .child(
                h_flex()
                    .flex_none()
                    .border_t_1()
                    .border_color(tk.k08)
                    .p(fs(8.))
                    .gap(fs(4.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(12.))
                            .text_color(tk.k5)
                            .child(t_fmt(
                                L10nKey::SkillsCount,
                                &[
                                    ("shown", &matches.len().to_string()),
                                    ("total", &total.to_string()),
                                ],
                            )),
                    )
                    .child(
                        Button::new("skills-refresh")
                            .small()
                            .ghost()
                            .loading(self.page_skills.loading)
                            .icon(IconName::RefreshCw)
                            .accessibility_label(t(L10nKey::SkillsRefresh))
                            .tooltip(t(L10nKey::SkillsRefresh))
                            .disabled(self.page_skills.loading || locked)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_skills_page(cx);
                                this.refresh_lyrel_guide_page(cx);
                            })),
                    ),
            );

        let detail = selected_skill
            .as_ref()
            .map(|skill| self.render_skill_detail(skill, &tk, cx))
            .unwrap_or_else(|| {
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_size(fs(13.))
                    .text_color(tk.k45)
                    .child(t(L10nKey::SkillsSelectSkill))
                    .into_any_element()
            });

        let detail_pane = v_flex().flex_1().min_h_0().min_w_0().child(
            lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "skills-detail-scrollbar",
                div()
                    .id("skills-detail-scroll")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_skills.detail_scroll)
                    .child(div().p(fs(16.)).min_w_0().child(detail)),
                &self.page_skills.detail_scroll,
            ),
        );

        let active_modal: Option<gpui_kit::AnyElement> = if self.page_skills.maintenance.open {
            Some(self.render_skills_maintenance_modal(current_host_label.clone(), &tk, cx))
        } else if self.page_skills.install.open {
            Some(self.render_skills_install_modal(current_host_label.clone(), &tk, cx))
        } else {
            None
        };

        v_flex()
            .id("settings-skills")
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
                    if this.page_skills.maintenance.open {
                        this.close_skills_maintenance_modal(cx);
                        cx.stop_propagation();
                    } else if this.page_skills.install.open {
                        this.close_skills_install_modal(cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .child(
                div()
                    .flex_none()
                    .pb(fs(8.))
                    .text_size(fs(13.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::SkillsBrowserDescription)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap(fs(8.))
                    .pb(fs(8.))
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(fs(8.))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::SkillsMachine)),
                            )
                            .child(host_picker),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(fs(220.))
                            .items_center()
                            .gap(fs(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::SkillsProject)),
                            )
                            .children(self.page_skills.project_input.as_ref().map(|inp| {
                                div().flex_1().min_w_0().child(
                                    Input::new(inp)
                                        .id("skills-project-input")
                                        .small()
                                        .aria_label(t(L10nKey::SkillsProject))
                                        .disabled(locked)
                                        .w_full(),
                                )
                            }))
                            .child(
                                Button::new("skills-apply-project")
                                    .small()
                                    .ghost()
                                    .label(t(L10nKey::SkillsApplyProject))
                                    .disabled(locked)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_skills_project_page(cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(fs(6.))
                            .child(install_trigger)
                            .child(maintenance_trigger),
                    ),
            )
            .child(guide_card)
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(left_pane)
                    .child(detail_pane),
            )
            .children(active_modal)
            .into_any_element()
    }
}

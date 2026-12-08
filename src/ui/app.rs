//! Next-native desktop window shell (`LyrelApp`) backed by `lyrel-runtime`,
//! `NextTerminal`, `BlockView` / `RoamingWorkspace`, `ShellLayoutRuntime`,
//! `WindowPluginRuntime`, dynamic `SharedHost` routing, and restored 1:1 `main`
//! desktop workbench UI/UX.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, Axis, BorrowAppContext as _, ClipboardItem, Context, ElementId,
    Entity, FocusHandle, Focusable, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Render,
    SharedString, Subscription, Window, div, prelude::*, px, rems,
};
use lyrel_client::PushClient;
use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_foundation::core::config::{DiffViewMode, DocumentLayout, RightPanelTab};
use lyrel_foundation::core::machine::TabId;
use lyrel_foundation::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
use lyrel_foundation::core::shells::{DetectedShell, ShellInventory};
use lyrel_foundation::host::{HostId as FoundationHostId, SharedHost};
use lyrel_luau::window::FrameBudget;
use lyrel_ui_base::actions::*;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t, t_fmt};
use lyrel_ui_base::notification_history::{self, Notification, NotificationWindowExt as _};
use lyrel_ui_base::session::{WindowState, WorkspaceId, WorkspaceStore};
use lyrel_wire::layout::{RegionLayout, ShellLayout, ShellRegionId};
use lyrel_wire::workspace::Axis as WireAxis;
use lyrel_workbench_editor::code_editor::{
    BarKind, BufferId, BufferKind, EditorPanelEvent, EditorPanelState, EditorStatusCommand, TabCode,
};
use uuid::Uuid;

use crate::ui::block_view::RoamingWorkspace;
use crate::ui::browser::{
    BrowserView, HtmlPreviewService, RouteGuard, render_browser_column, render_browser_page_list,
};
use crate::ui::caffeine::CaffeineState;
use crate::ui::diff_overlay::{
    DiffOverlayCallbacks, DiffOverlayState, render_diff_overlay, take_pending_overlay,
};
use crate::ui::document_column::{DocumentColumnCallbacks, render_document_column};
use crate::ui::file_tree::FileTreePanel;
use crate::ui::host_metrics::HostMetricsSampler;
use crate::ui::insights::InsightsPanel;
use crate::ui::keymap::ToggleComposer;
use crate::ui::next_terminal::{self, NextTerminal, Route};
use crate::ui::palette::{CommandPalette, PaletteCommand, SearchScope};
use crate::ui::right_panel::{
    DEFAULT_RIGHT_PANEL_WIDTH, ForwardKindUi, InfoAction, InfoTabData, MIN_RIGHT_PANEL_WIDTH,
    ManagedForwardItem, MonitorAction, MonitorRange, MonitorUiState, ParkedDeckAction,
    ParkedPaneItem, RightPanelCommand, SessionRowAction, render_info_tab, render_monitor_tab,
    render_parked_deck_overlay, render_right_panel, render_sessions_tab, shown_tab,
};
use crate::ui::scm::ScmPanel;
use crate::ui::search::GlobalSearchPanel;
use crate::ui::settings::{SettingsSection, SettingsView};
use crate::ui::sftp::SftpPanel;
use crate::ui::shell_layout::ShellLayoutRuntime;
use crate::ui::ssh_connect::SshConnectPanel;
use crate::ui::status_bar::{
    Clock, NotificationFilter, StatusBarContext, StatusGitAction, render_in_app_notice,
    render_notifications_popover, render_status_bar,
};
use crate::ui::switcher::{SwitcherAction, SwitcherWorkspaceEntry, WorkspaceSwitcher};
use crate::ui::system_badge::SystemBadgeState;
use crate::ui::tab_sidebar::{
    DEFAULT_SIDEBAR_WIDTH, MIN_SIDEBAR_WIDTH, SidebarTabItem, TabContextCommand, TabStatusKind,
    clean_shell_title, render_tab_sidebar, short_path_label,
};
use crate::ui::tray::TrayState;
use crate::ui::window_chrome::{ChromeCommand, PARK_ENTRY_W, WindowChrome, chrome_tile_variant};
use crate::ui::window_plugins::{PluginSlotContent, WindowPluginRuntime};

const TERMINAL_MIN_W: f32 = 360.;
const DOC_COLUMN_MIN_W: f32 = 320.;
const HOME_CURSOR_BLINK_MS: u64 = 600;

pub(crate) struct WorkbenchTab {
    pub(crate) id: TabId,
    pub(crate) custom_name: Option<String>,
    pub(crate) cwd: PathBuf,
    pub(crate) shell_name: String,
    pub(crate) roaming: Entity<RoamingWorkspace>,
    pub(crate) code: Option<Box<TabCode>>,
    pub(crate) agent: Option<CLIAgent>,
    pub(crate) muted: bool,
    pub(crate) unread: bool,
    pub(crate) hibernated: bool,
    pub(crate) repo_name: Option<String>,
    pub(crate) git_branch: Option<String>,
    pub(crate) git_added: u32,
    pub(crate) git_removed: u32,
}

#[derive(Clone)]
struct ClosedTabRecord {
    custom_name: Option<String>,
    cwd: PathBuf,
    agent: Option<CLIAgent>,
}

struct TabRenaming {
    tab_id: TabId,
    input: Entity<InputState>,
    _sub: Subscription,
}

#[derive(Clone, Copy)]
enum PanelDrag {
    Left {
        start_x: f32,
        start_w: f32,
    },
    Right {
        start_x: f32,
        start_w: f32,
    },
    Document {
        start_x: f32,
        start_ratio: f32,
        canvas_w: f32,
    },
}

fn is_abs_path_str(s: &str) -> bool {
    s.starts_with('/') || s.starts_with('\\') || (s.len() >= 2 && s.as_bytes()[1] == b':')
}

/// Resolves the canonical Git repository name for `dir`, honoring linked Git
/// worktrees (where `.git` is a file pointing to `<common-repo>/.git/worktrees/<wt>`)
/// so worktree tabs group under `<common-repo>` (e.g. `lyrel`) matching `main`.
fn resolve_common_git_repo_name(dir: &Path) -> Option<String> {
    let dir_owned = dir.to_path_buf();
    crate::ui::off_ui_thread(move || {
        let host = lyrel_host::local::shared();
        let mut cur = Some(dir_owned.as_path());
        while let Some(candidate) = cur {
            let dot_git = candidate.join(".git");
            if let Ok(meta) = host.stat(&dot_git) {
                if meta.is_dir {
                    return candidate
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                }
                if let Ok(bytes) = host.read_file(&dot_git, 4096) {
                    let raw = String::from_utf8_lossy(&bytes);
                    if let Some(rest) = raw.lines().find_map(|l| l.trim().strip_prefix("gitdir:")) {
                        let trimmed = rest.trim();
                        let gitdir = if is_abs_path_str(trimmed) {
                            PathBuf::from(trimmed)
                        } else {
                            candidate.join(trimmed)
                        };
                        // Walk up from `<repo>/.git/worktrees/<wt>` to `<repo>/.git` -> `<repo>`.
                        let mut g = gitdir.as_path();
                        while let Some(parent) = g.parent() {
                            if g.file_name().is_some_and(|n| n == ".git") {
                                return parent
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned());
                            }
                            g = parent;
                        }
                    }
                }
                return candidate
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned());
            }
            cur = candidate.parent();
        }
        None
    })
}

fn detect_agent_from_label(text: &str) -> Option<CLIAgent> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        match token {
            "omp" | "oh-my-pi" => return Some(CLIAgent::OhMyPi),
            "pi" => return Some(CLIAgent::Pi),
            "opencode" | "opencode2" => return Some(CLIAgent::OpenCode),
            "kimi" => return Some(CLIAgent::Kimi),
            "hermes" => return Some(CLIAgent::Hermes),
            "agy" | "antigravity" | "antigravity-cli" => return Some(CLIAgent::Antigravity),
            _ => {}
        }
    }
    None
}

fn effective_agent_launch_command(agent: CLIAgent, cfg: &Config) -> String {
    if !cfg.agent_launch.is_empty() {
        let cmd = agent.launch_command(&cfg.agent_launch);
        if cmd != agent.binary() || cfg.agent_commands.is_empty() {
            return cmd;
        }
    }
    agent.launch_command(&cfg.agent_commands)
}

/// Main Next desktop window entity uniting `RoamingWorkspace` + `BlockView`,
/// declarative 5-region `ShellLayoutRuntime`, `WindowPluginRuntime` slots, and
/// full 1:1 `main` desktop workbench UI/UX.
pub struct LyrelApp {
    focus: FocusHandle,
    workspace: WorkspaceId,
    workspace_uuid: Uuid,
    workspace_name: String,
    route: Route,
    route_label: String,
    host: SharedHost,
    host_id: FoundationHostId,
    state_dir: Option<PathBuf>,
    cwd: PathBuf,
    git_repo_name: Option<String>,
    git_branch: Option<String>,
    git_added: u32,
    git_removed: u32,
    shells: ShellInventory,
    tabs: Vec<WorkbenchTab>,
    active_tab: usize,
    closed_tabs: Vec<ClosedTabRecord>,
    renaming: Option<TabRenaming>,
    left_panel_open: bool,
    sidebar_width: f32,
    right_panel_open: bool,
    right_panel_width: f32,
    right_open_tabs: Vec<RightPanelTab>,
    right_active_tab: RightPanelTab,
    files_search_mode: bool,
    panel_drag: Option<PanelDrag>,
    file_tree: Entity<FileTreePanel>,
    scm: Entity<ScmPanel>,
    search: Entity<GlobalSearchPanel>,
    sftp: Entity<SftpPanel>,
    ssh_connect: Entity<SshConnectPanel>,
    insights: Entity<InsightsPanel>,
    sidebar_browser: Entity<BrowserView>,
    editor: Entity<EditorPanelState>,
    diff_overlay: Option<DiffOverlayState>,
    #[allow(dead_code)]
    settings: Entity<SettingsView>,
    palette: Entity<CommandPalette>,
    switcher: Entity<WorkspaceSwitcher>,
    status_clock: Entity<Clock>,
    host_metrics: Entity<HostMetricsSampler>,
    show_palette: bool,
    show_switcher: bool,
    show_notifications: bool,
    show_parked_deck: bool,
    notification_filter: NotificationFilter,
    show_sftp_drawer: bool,
    show_ssh_drawer: bool,
    parked_terminals: Vec<Entity<NextTerminal>>,
    folded_groups: BTreeSet<String>,
    past_sessions: Vec<lyrel_foundation::core::agent_history::PastSession>,
    monitor_range: MonitorRange,
    monitor_lyrel_expanded: bool,
    monitor_scope_pane: bool,
    monitor_sort_memory: bool,
    monitor_filter_input: Entity<InputState>,
    sessions_filter_current_dir: bool,
    sessions_search_input: Entity<InputState>,
    forwards: Vec<ManagedForwardItem>,
    adding_forward: bool,
    forward_kind: ForwardKindUi,
    forward_bind_input: Entity<InputState>,
    forward_target_input: Entity<InputState>,
    active_notice: Option<String>,
    home_cursor_on: bool,
    pending_open_paths: Vec<PathBuf>,
    pending_open_urls: Vec<(String, Option<String>)>,
    font_size: f32,
    font_family: String,
    _editor_sub: Subscription,
    _activation_sub: Subscription,
    _bounds_sub: Option<Subscription>,
    _appearance_sub: Option<Subscription>,
}

fn route_display_label(route: &Route) -> String {
    match route {
        Route::Local => t(L10nKey::RemoteThisComputer).to_string(),
        Route::Managed(managed) => managed.host.host.clone(),
        Route::BareSsh(host) => host.host.clone(),
        #[cfg(feature = "test-support")]
        Route::Fixture { managed, .. } => managed.host.host.clone(),
    }
}

fn route_owner_host(route: &Route) -> String {
    match route {
        Route::Local => "local".into(),
        Route::Managed(managed) => managed.host.host.clone(),
        Route::BareSsh(host) => format!("ssh:{}", host.host),
        #[cfg(feature = "test-support")]
        Route::Fixture { managed, .. } => managed.host.host.clone(),
    }
}

fn route_remote_target_display(route: &Route) -> Option<String> {
    match route {
        Route::Local => None,
        Route::Managed(managed) => Some(format!(
            "{}@{}:{}",
            managed.host.user, managed.host.host, managed.host.port
        )),
        Route::BareSsh(host) => Some(format!("{}@{}:{}", host.user, host.host, host.port)),
        #[cfg(feature = "test-support")]
        Route::Fixture { managed, .. } => Some(format!(
            "{}@{}:{}",
            managed.host.user, managed.host.host, managed.host.port
        )),
    }
}

fn shell_for_command(command: String) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        ("cmd.exe".to_owned(), vec!["/K".to_owned(), command])
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        (shell, vec!["-lc".to_owned(), command])
    }
}

fn default_shell_display_name(shells: &ShellInventory) -> String {
    shells
        .shells
        .first()
        .map(|s| {
            std::path::Path::new(&s.program)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| s.label.clone())
        })
        .unwrap_or_else(|| {
            #[cfg(windows)]
            {
                "pwsh.exe".to_string()
            }
            #[cfg(not(windows))]
            {
                "sh".to_string()
            }
        })
}

fn runtime_binary_beside_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "lyrel-runtime.exe"
    } else {
        "lyrel-runtime"
    };
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

impl LyrelApp {
    pub fn ensure_image_proxy_resolver(cx: &mut App) {
        let _ = cx;
    }

    pub fn for_workspace_at(
        workspace: WorkspaceId,
        cwd: Option<PathBuf>,
        route: Route,
        initial_command: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_workspace_with_options(
            workspace,
            None,
            cwd,
            route,
            initial_command,
            None,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_workspace_with_options(
        workspace: WorkspaceId,
        custom_workspace_name: Option<String>,
        cwd: Option<PathBuf>,
        route: Route,
        initial_command: Option<String>,
        transferred_tab: Option<WorkbenchTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        lyrel_ui_base::notification_history::ensure(cx);
        let config = cx.global::<Config>().clone();
        let font_size = config.font_size;
        let font_family = config.font_family.clone();
        let launch_cwd = cwd.as_ref().and_then(|p| {
            if p.is_file() {
                p.parent().map(PathBuf::from)
            } else {
                Some(p.clone())
            }
        });
        let workbench_cwd = transferred_tab
            .as_ref()
            .map(|t| t.cwd.clone())
            .or(launch_cwd)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir);
        let state_dir =
            lyrel_foundation::core::config::config_dir_path().map(|dir| dir.join("next-terminal"));
        let workspace_uuid = workspace
            .to_string()
            .parse::<Uuid>()
            .unwrap_or_else(|_| Uuid::new_v4());

        let stored_view = WorkspaceStore::all(cx).get(workspace).cloned();
        let workspace_name = custom_workspace_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                stored_view
                    .as_ref()
                    .and_then(|v| v.label.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| lyrel_foundation::core::codename::unique(|_| false));
        window.set_window_title(&workspace_name);

        let route_label = route_display_label(&route);
        let owner_host = route_owner_host(&route);
        let shells = lyrel_foundation::core::shells::inventory();
        let default_shell_name = default_shell_display_name(&shells);

        let weak_self = cx.entity().downgrade();

        let initial_tab = if let Some(tab) = transferred_tab {
            let weak_park = weak_self.clone();
            tab.roaming.update(cx, |ws, _| {
                ws.set_park_handler(Arc::new(move |term, _window, cx| {
                    let _ = weak_park.update(cx, |app, cx| {
                        app.parked_terminals.push(term);
                        cx.notify();
                    });
                }));
            });
            if let Some(term) = tab.roaming.read(cx).focused_terminal() {
                let fh = term.read(cx).terminal_focus_handle();
                window.focus(&fh, cx);
            }
            tab
        } else {
            let hydrated_layout = if matches!(route, Route::Local)
                && initial_command.is_none()
                && let Some(dir) = state_dir.as_deref()
                && dir.is_dir()
            {
                PushClient::connect(dir)
                    .ok()
                    .and_then(|mut c| c.workspace_snapshot(workspace_uuid).ok())
                    .filter(|snap| snap.root.is_some() && !snap.blocks.is_empty())
            } else {
                None
            };

            let detected_agent = initial_command.as_deref().and_then(detect_agent_from_label);

            let initial_roaming = if let Some(existing_layout) = hydrated_layout {
                cx.new(|cx| {
                    let mut ws = RoamingWorkspace::new(
                        workspace_uuid,
                        owner_host.clone(),
                        state_dir.clone(),
                        route.clone(),
                        font_size,
                    );
                    ws.apply_remote_layout(existing_layout, window, cx);
                    ws
                })
            } else {
                let shell = initial_command.map(shell_for_command);
                let launch = next_terminal::launch(Some(workbench_cwd.clone()), shell);
                let terminal = cx.new(|cx| {
                    NextTerminal::new(route.clone(), launch, None, font_size, window, cx)
                });
                cx.observe(&terminal, |_, _, cx| cx.notify()).detach();
                let fh = terminal.read(cx).terminal_focus_handle();
                window.focus(&fh, cx);
                let initial_block_id = Uuid::new_v4();
                cx.new(|cx| {
                    let mut ws = RoamingWorkspace::new(
                        workspace_uuid,
                        owner_host.clone(),
                        state_dir.clone(),
                        route.clone(),
                        font_size,
                    );
                    ws.mount_initial_terminal(initial_block_id, terminal, cx);
                    ws
                })
            };

            if matches!(route, Route::Local)
                && let Some(dir) = state_dir.clone()
                && dir.is_dir()
            {
                RoamingWorkspace::start_roaming_subscription(
                    &initial_roaming,
                    dir,
                    workspace_uuid,
                    window,
                    cx,
                );
            }

            let weak_park0 = weak_self.clone();
            initial_roaming.update(cx, |ws, _| {
                ws.set_park_handler(Arc::new(move |term, _window, cx| {
                    let _ = weak_park0.update(cx, |app, cx| {
                        app.parked_terminals.push(term);
                        cx.notify();
                    });
                }));
            });

            WorkbenchTab {
                id: TabId::new(),
                custom_name: None,
                cwd: workbench_cwd.clone(),
                shell_name: default_shell_name,
                roaming: initial_roaming,
                code: None,
                agent: detected_agent,
                muted: false,
                unread: false,
                hibernated: false,
                repo_name: None,
                git_branch: None,
                git_added: 0,
                git_removed: 0,
            }
        };

        let host = lyrel_host::local::shared();
        let host_id = host.id();
        let editor = cx.new(|cx| EditorPanelState::new(window, cx));
        let editor_sub = cx.subscribe_in(
            &editor,
            window,
            |this: &mut Self, _ed, event: &EditorPanelEvent, window, cx| {
                this.handle_editor_event(event, window, cx);
            },
        );
        let common_repo_name = matches!(route, Route::Local)
            .then(|| resolve_common_git_repo_name(&workbench_cwd))
            .flatten();

        let weak_files_open = weak_self.clone();
        let weak_files_ins = weak_self.clone();
        let weak_files_search = weak_self.clone();
        let file_tree = cx.new(|cx| {
            let mut panel = FileTreePanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_file_handler(Arc::new(move |path, window, cx| {
                let _ = weak_files_open.update(cx, |app, cx| {
                    app.open_file_in_document_column(path, window, cx);
                });
            }));
            panel.set_insert_path_handler(Arc::new(move |rel_path, _window, cx| {
                let _ = weak_files_ins.update(cx, |app, cx| {
                    if let Some(roaming) = app.active_roaming()
                        && let Some(term) = roaming.read(cx).focused_terminal()
                    {
                        let quoted = if rel_path.contains(' ') {
                            format!("'{rel_path}'")
                        } else {
                            rel_path
                        };
                        term.update(cx, |t, cx| t.send_text(&quoted, cx));
                    }
                });
            }));
            panel.set_toggle_search_handler(Arc::new(move |window, cx| {
                let _ = weak_files_search.update(cx, |app, cx| {
                    app.files_search_mode = true;
                    app.search.update(cx, |s, cx| s.focus_input(window, cx));
                    cx.notify();
                });
            }));
            panel
        });

        let weak_scm = weak_self.clone();
        let weak_scm_state = weak_self.clone();
        let scm = cx.new(|cx| {
            let mut panel = ScmPanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_diff_handler(Arc::new(move |path, staged, orig, modif, _window, cx| {
                let _ = weak_scm.update(cx, |app, cx| {
                    app.open_diff_in_overlay(
                        path,
                        staged,
                        orig.unwrap_or_default(),
                        modif.unwrap_or_default(),
                        cx,
                    );
                });
            }));
            panel.set_open_diff_state_handler(Arc::new(move |state, _window, cx| {
                let _ = weak_scm_state.update(cx, |app, cx| {
                    app.diff_overlay = Some(state);
                    cx.notify();
                });
            }));
            panel
        });

        // Observe ScmPanel async snapshots so FileTree Git decorations, Tab Sidebar badges,
        // and Status Bar Git pills update live whenever Git status refreshes.
        cx.observe(&scm, |this, scm_ent, cx| {
            let (branch, scm_repo, added, removed, status_map) = {
                let s = scm_ent.read(cx);
                let br = s.branch().to_string();
                let (a, r) = s.diff_counts();
                (
                    (!br.is_empty()).then_some(br),
                    s.repo_name(),
                    a as u32,
                    r as u32,
                    s.status_by_path(),
                )
            };
            let common_repo = matches!(this.route, Route::Local)
                .then(|| resolve_common_git_repo_name(&this.cwd))
                .flatten();
            let resolved_repo = common_repo.or(scm_repo);
            this.git_repo_name = resolved_repo.clone();
            this.git_branch = branch.clone();
            this.git_added = added;
            this.git_removed = removed;
            if let Some(tab) = this.tabs.get_mut(this.active_tab) {
                tab.repo_name = resolved_repo;
                tab.git_branch = branch;
                tab.git_added = added;
                tab.git_removed = removed;
            }
            this.file_tree
                .update(cx, |ft, cx| ft.set_git_status_map(status_map, cx));
            cx.notify();
        })
        .detach();

        let (git_repo_name, git_branch, git_added, git_removed, init_status_map) = {
            let scm_ref = scm.read(cx);
            let br = scm_ref.branch();
            let (a, r) = scm_ref.diff_counts();
            (
                common_repo_name.or_else(|| scm_ref.repo_name()),
                (!br.is_empty()).then(|| br.to_string()),
                a as u32,
                r as u32,
                scm_ref.status_by_path(),
            )
        };
        if !init_status_map.is_empty() {
            file_tree.update(cx, |ft, cx| ft.set_git_status_map(init_status_map, cx));
        }

        let weak_search_open = weak_self.clone();
        let weak_search_back = weak_self.clone();
        let search = cx.new(|cx| {
            let mut panel = GlobalSearchPanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_handler(Arc::new(move |path, line, window, cx| {
                let _ = weak_search_open.update(cx, |app, cx| {
                    let line0 = line.map(|l| l.saturating_sub(1) as usize);
                    app.open_file_in_document_column_at(path, line0, None, window, cx);
                });
            }));
            panel.set_back_to_files_handler(Arc::new(move |_, cx| {
                let _ = weak_search_back.update(cx, |app, cx| {
                    app.files_search_mode = false;
                    cx.notify();
                });
            }));
            panel
        });

        let sftp = cx.new(|cx| {
            SftpPanel::new(
                host.clone(),
                host.clone(),
                workbench_cwd.clone(),
                workbench_cwd.clone(),
                window,
                cx,
            )
        });

        let ssh_connect = cx.new(|cx| {
            let mut panel = SshConnectPanel::new(window, cx);
            panel.set_launch_handler(Arc::new(move |next_route, _window, cx| {
                crate::ui::windows::open_with_route(cx, None, None, next_route, None);
            }));
            panel
        });

        let insights = cx.new(|_| InsightsPanel::new(host.clone(), workbench_cwd.clone()));

        let weak_browser = weak_self.clone();
        let sidebar_browser = cx.new(|cx| {
            let mut view = BrowserView::new(
                host_id,
                "about:blank".into(),
                Some("Side Panel Browser".into()),
                RouteGuard::Open,
                window,
                cx,
            );
            view.set_share_handler(Arc::new(move |payload, cx| {
                let _ = weak_browser.update(cx, |app, cx| {
                    if let Some(roaming) = app.active_roaming() {
                        roaming.update(cx, |ws, cx| {
                            if let Some(term) = ws.focused_terminal() {
                                term.update(cx, |t, cx| t.send_text(&payload, cx));
                            }
                        });
                    }
                });
            }));
            view
        });

        let settings = cx.new(|_| SettingsView::new(SettingsSection::General));

        let weak_palette = weak_self.clone();
        let palette = cx.new(|cx| {
            let mut p = CommandPalette::new(window, cx);
            p.set_action_handler(Arc::new(move |cmd, window, cx| {
                let _ = weak_palette.update(cx, |app, cx| {
                    app.execute_palette_command(cmd, window, cx);
                });
            }));
            p
        });

        let weak_switcher = weak_self.clone();
        let switcher = cx.new(|cx| {
            let mut s = WorkspaceSwitcher::new(window, cx);
            s.set_handler(Arc::new(move |action, window, cx| {
                let _ = weak_switcher.update(cx, |app, cx| {
                    app.handle_switcher_action(action, window, cx);
                });
            }));
            s
        });

        let status_clock = cx.new(Clock::new);
        let host_metrics =
            cx.new(|cx| HostMetricsSampler::new(host.clone(), workbench_cwd.clone(), cx));
        cx.observe(&host_metrics, |_, _, cx| cx.notify()).detach();

        // Connect Managed SSH `NextRemoteHost` off-thread when opening a Managed Remote workspace.
        if let Route::Managed(managed) = route.clone()
            && let Some(runtime_bin) = runtime_binary_beside_exe()
        {
            let remote_key = format!(
                "managed-ssh:{}@{}:{}",
                managed.host.user, managed.host.host, managed.host.port
            );
            let remote_id = FoundationHostId::from_connection_key(&remote_key);
            let bg = cx.background_executor().spawn(async move {
                lyrel_host::NextRemoteHost::connect_managed(remote_id, &runtime_bin, &managed).ok()
            });
            cx.spawn(async move |this, cx| {
                if let Some(connected) = bg.await {
                    let shared: SharedHost = Arc::new(connected);
                    let _ = this.update(cx, |app, cx| {
                        app.set_active_host(shared, cx);
                    });
                }
            })
            .detach();
        }

        // Scan AI coding session history asynchronously for the Sessions tool tab.
        cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async move {
                    lyrel_foundation::core::agent_history::Roots::local()
                        .map(|roots| lyrel_foundation::core::agent_history::scan(&roots, None))
                        .unwrap_or_default()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.past_sessions = sessions;
                cx.notify();
            });
        })
        .detach();

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                WorkspaceStore::focus(cx, this.workspace);
            }
            crate::ui::theme::replay_window_backdrop(window, cx);
        });

        // Home empty-screen cursor blink timer (ticks only when tabs are empty).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(HOME_CURSOR_BLINK_MS))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.tabs.is_empty() {
                            this.home_cursor_on = !this.home_cursor_on;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let mut pending_open_paths = Vec::new();
        if let Some(path) = cwd
            && path.is_file()
        {
            pending_open_paths.push(path);
        }

        // Restore persisted workspace Right Panel tool layout if present in `WorkspaceStore`.
        let (right_panel_open, right_open_tabs, right_active_tab) = stored_view
            .as_ref()
            .and_then(|v| v.tool_layout.as_ref())
            .filter(|tl| tl.readable())
            .map(|tl| {
                let mut tools: Vec<RightPanelTab> = tl
                    .order
                    .iter()
                    .filter_map(|entry| match entry {
                        TabEntryState::Tool(t) => Some(shown_tab(*t)),
                        TabEntryState::Web(_) => Some(RightPanelTab::Browser),
                    })
                    .fold(Vec::new(), |mut acc, t| {
                        if !acc.contains(&t) {
                            acc.push(t);
                        }
                        acc
                    });
                let active = match &tl.active {
                    TabSelectionState::Tool(t) => shown_tab(*t),
                    TabSelectionState::Web(_) => RightPanelTab::Browser,
                };
                if tools.is_empty() {
                    tools.push(shown_tab(tl.last_used));
                }
                let eff_active = if tools.contains(&active) {
                    active
                } else {
                    tools[0]
                };
                (tl.open, tools, eff_active)
            })
            .unwrap_or_else(|| {
                let init_t = shown_tab(config.right_panel_tab);
                (config.right_panel_visible, vec![init_t], init_t)
            });

        let sidebar_width = config.sidebar_width.max(MIN_SIDEBAR_WIDTH);
        let right_panel_width = config.right_panel_width.max(MIN_RIGHT_PANEL_WIDTH);

        let monitor_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::MonitorFilterPlaceholder))
        });
        let sessions_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::PanelSessionsSearch)));
        let forward_bind_input = cx.new(|cx| InputState::new(window, cx).placeholder("8080"));
        let forward_target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1:8080"));

        let mut initial_tab = initial_tab;
        initial_tab.repo_name = git_repo_name.clone();
        initial_tab.git_branch = git_branch.clone();
        initial_tab.git_added = git_added;
        initial_tab.git_removed = git_removed;

        Self {
            focus: cx.focus_handle(),
            workspace,
            workspace_uuid,
            workspace_name,
            route,
            route_label,
            host,
            host_id,
            state_dir,
            cwd: workbench_cwd,
            git_repo_name,
            git_branch,
            git_added,
            git_removed,
            shells,
            tabs: vec![initial_tab],
            active_tab: 0,
            closed_tabs: Vec::new(),
            renaming: None,
            left_panel_open: !config.sidebar_collapsed,
            sidebar_width: if sidebar_width < MIN_SIDEBAR_WIDTH {
                DEFAULT_SIDEBAR_WIDTH
            } else {
                sidebar_width
            },
            right_panel_open,
            right_panel_width: if right_panel_width < MIN_RIGHT_PANEL_WIDTH {
                DEFAULT_RIGHT_PANEL_WIDTH
            } else {
                right_panel_width
            },
            right_open_tabs,
            right_active_tab,
            files_search_mode: false,
            panel_drag: None,
            file_tree,
            scm,
            search,
            sftp,
            ssh_connect,
            insights,
            sidebar_browser,
            editor,
            diff_overlay: None,
            settings,
            palette,
            switcher,
            status_clock,
            host_metrics,
            show_palette: false,
            show_switcher: false,
            show_notifications: false,
            show_parked_deck: false,
            notification_filter: NotificationFilter::All,
            show_sftp_drawer: false,
            show_ssh_drawer: false,
            parked_terminals: Vec::new(),
            folded_groups: BTreeSet::new(),
            past_sessions: Vec::new(),
            monitor_range: MonitorRange::TwoMinutes,
            monitor_lyrel_expanded: false,
            monitor_scope_pane: false,
            monitor_sort_memory: false,
            monitor_filter_input,
            sessions_filter_current_dir: false,
            sessions_search_input,
            forwards: Vec::new(),
            adding_forward: false,
            forward_kind: ForwardKindUi::Local,
            forward_bind_input,
            forward_target_input,
            active_notice: None,
            home_cursor_on: true,
            pending_open_paths,
            pending_open_urls: Vec::new(),
            font_size,
            font_family,
            _editor_sub: editor_sub,
            _activation_sub: activation_sub,
            _bounds_sub: None,
            _appearance_sub: None,
        }
    }

    /// Installs OS window geometry persistence, live system appearance tracking,
    /// and tray-safe window-close handling.
    pub(crate) fn install_window_lifecycle_hooks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            let wb = window.window_bounds().get_bounds();
            let state = WindowState {
                x: wb.origin.x.as_f32(),
                y: wb.origin.y.as_f32(),
                width: wb.size.width.as_f32(),
                height: wb.size.height.as_f32(),
            };
            state.save();
            WorkspaceStore::record_geometry(cx, this.workspace, state);
        });
        let appearance_sub = cx.observe_window_appearance(window, |_, window, cx| {
            crate::ui::theme::refresh_system_appearance(cx);
            crate::ui::theme::apply_theme(Some(window), cx);
        });
        self._bounds_sub = Some(bounds_sub);
        self._appearance_sub = Some(appearance_sub);

        let ws_id = self.workspace;
        let editor_ent = self.editor.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let wb = window.window_bounds().get_bounds();
            let state = WindowState {
                x: wb.origin.x.as_f32(),
                y: wb.origin.y.as_f32(),
                width: wb.size.width.as_f32(),
                height: wb.size.height.as_f32(),
            };
            state.save();
            WorkspaceStore::record_geometry(cx, ws_id, state);
            WorkspaceStore::close_window(cx, ws_id);
            editor_ent.update(cx, |ed, cx| ed.lsp_window_closed(cx));

            let open_count = crate::ui::windows::WindowRegistry::count(cx);
            let can_tray = cx
                .try_global::<TrayState>()
                .is_some_and(TrayState::can_retire_to_tray);
            if open_count <= 1 && !can_tray {
                cx.spawn(async move |cx| {
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
            true
        });
    }

    pub(crate) fn set_active_host(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        self.host_id = host.id();
        self.host = host.clone();
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, host.clone());
        self.file_tree
            .update(cx, |ft, cx| ft.set_host(host.clone(), cx));
        self.scm.update(cx, |s, cx| s.set_host(host.clone(), cx));
        self.search.update(cx, |s, cx| s.set_host(host.clone(), cx));
        self.insights
            .update(cx, |i, cx| i.set_host(host.clone(), cx));
        self.sftp.update(cx, |sf, cx| {
            sf.set_remote_host_without_window(host.clone(), self.cwd.clone(), cx);
        });
        self.host_metrics
            .update(cx, |m, _| m.set_host(host.clone()));
        self.editor
            .update(cx, |ed, cx| ed.rebuild_watch(Some(host), cx));
        cx.notify();
    }

    pub(crate) fn refresh_shells(&mut self, cx: &mut Context<Self>) {
        self.shells = lyrel_foundation::core::shells::inventory();
        cx.notify();
    }

    fn persist_tool_layout(&self, cx: &mut App) {
        let layout = ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION,
            order: self
                .right_open_tabs
                .iter()
                .copied()
                .map(TabEntryState::Tool)
                .collect(),
            active: TabSelectionState::Tool(self.right_active_tab),
            last_used: self.right_active_tab,
            open: self.right_panel_open,
        };
        WorkspaceStore::record_tool_layout(cx, self.workspace, &layout);
    }

    fn active_tab_ref(&self) -> Option<&WorkbenchTab> {
        self.tabs.get(self.active_tab)
    }

    fn active_roaming(&self) -> Option<Entity<RoamingWorkspace>> {
        self.active_tab_ref().map(|t| t.roaming.clone())
    }

    #[cfg(test)]
    pub(crate) fn roaming(&self) -> Entity<RoamingWorkspace> {
        self.active_roaming()
            .expect("whole_window tests require an active tab")
    }

    fn editor_has_focus(&self, window: &Window, cx: &App) -> bool {
        let Some(tab) = self.active_tab_ref() else {
            return false;
        };
        let Some(code) = tab.code.as_deref() else {
            return false;
        };
        if !code.visible || code.active_id().is_none() {
            return false;
        }
        // If focused terminal currently holds keyboard focus, the editor does NOT have focus.
        if let Some(term) = tab.roaming.read(cx).focused_terminal()
            && term.read(cx).terminal_focus_handle().is_focused(window)
        {
            return false;
        }
        true
    }

    pub fn apply_config(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.font_size = config.font_size;
        self.font_family = config.font_family.clone();
        self.left_panel_open = !config.sidebar_collapsed;
        for tab in &self.tabs {
            tab.roaming
                .update(cx, |ws, cx| ws.set_font_size(config.font_size, cx));
        }
        if !config.toolbar.caffeine && cx.has_global::<CaffeineState>() {
            cx.global_mut::<CaffeineState>().reset();
        }
        cx.notify();
    }

    pub fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.pending_open_paths.push(path);
        cx.notify();
    }

    pub fn open_url(&mut self, url: String, title: Option<String>, cx: &mut Context<Self>) {
        self.pending_open_urls.push((url, title));
        cx.notify();
    }

    fn open_file_in_document_column(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_in_document_column_at(path, None, None, window, cx);
    }

    fn open_file_in_document_column_at(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let tab_id = tab.id;
        let root_cwd = tab.cwd.clone();
        let code = tab.code.get_or_insert_with(|| Box::new(TabCode::new()));
        if code.roots.is_empty() {
            code.roots.push(root_cwd);
        }
        code.visible = true;
        let group = code.group();
        self.diff_overlay = None;

        let host = self.host.clone();
        let host_id = self.host_id;
        let workspace = self.workspace;
        let cursor = line.map(|l| gpui_kit::base::input::Position {
            line: l as u32,
            character: column.unwrap_or(0) as u32,
        });
        let reused = self.editor.update(cx, |editor, cx| {
            editor.open_on_host_at(
                host,
                &path,
                cursor,
                None,
                workspace,
                tab_id,
                Some(group),
                host_id,
                window,
                cx,
            )
        });
        if let Some(id) = reused {
            self.editor_show_buffer_in_tab(tab_id, id, true, window, cx);
            if let Some(l) = line {
                let col = column.unwrap_or(0);
                if let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) {
                    let code_ref = tab.code.as_deref();
                    self.editor.update(cx, |editor, cx| {
                        editor.go_to_position(tab_id, code_ref, l as u32, col as u32, window, cx);
                    });
                }
            }
        }
        self.editor.update(cx, |ed, cx| ed.lsp_sync_buffers(cx));
        cx.notify();
    }

    fn editor_show_buffer_in_tab(
        &mut self,
        tab_id: TabId,
        id: BufferId,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        let code = tab.code.get_or_insert_with(|| Box::new(TabCode::new()));
        if front {
            self.sidebar_browser
                .update(cx, |b, cx| b.set_column_open(false, cx));
            code.show(id);
            code.visible = true;
            let code_ref: &TabCode = code;
            self.editor.update(cx, |editor, cx| {
                editor.focus_editor(tab_id, code_ref, window, cx);
                editor.lsp_sync_buffers(cx);
            });
        } else {
            code.append(id);
            self.editor.update(cx, |ed, cx| ed.lsp_sync_buffers(cx));
        }
        cx.notify();
    }

    fn editor_new_untitled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let tab_id = tab.id;
        let host = self.host.clone();
        let id = self.editor.update(cx, |editor, cx| {
            editor.new_untitled(host, BufferKind::Text, window, cx)
        });
        self.diff_overlay = None;
        self.editor_show_buffer_in_tab(tab_id, id, true, window, cx);
    }

    fn editor_open_text_in_untitled(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let tab_id = tab.id;
        let host = self.host.clone();
        let id = self.editor.update(cx, |editor, cx| {
            let id = editor.new_untitled(host, BufferKind::Text, window, cx);
            if let Some(code_input) = editor
                .buffers()
                .get(id)
                .and_then(|f| f.input.code().cloned())
            {
                code_input.update(cx, |st, cx| st.set_value(text, window, cx));
            }
            id
        });
        self.diff_overlay = None;
        self.editor_show_buffer_in_tab(tab_id, id, true, window, cx);
    }

    fn editor_close_buffer(&mut self, id: BufferId, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_label = self
            .editor
            .read(cx)
            .buffers()
            .get(id)
            .filter(|b| b.dirty)
            .map(|b| b.label().to_string());
        if let Some(label) = dirty_label {
            let is_zh = current_language_code() == "zh-CN";
            let title = if is_zh {
                format!("关闭未保存的文件“{label}”？")
            } else {
                format!("Close unsaved file \"{label}\"?")
            };
            let detail = if is_zh {
                "如果不保存，未保存的更改将丢失。"
            } else {
                "Your changes will be lost if you don't save them."
            };
            let answer = window.prompt(
                gpui_kit::PromptLevel::Warning,
                &title,
                Some(detail),
                &[
                    gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
                    gpui_kit::PromptButton::ok(if is_zh {
                        "不保存并关闭"
                    } else {
                        "Don't Save"
                    }),
                    gpui_kit::PromptButton::ok(if is_zh { "保存并关闭" } else { "Save" }),
                ],
                cx,
            );
            let save_root = self
                .active_tab_ref()
                .map(|t| t.cwd.clone())
                .unwrap_or_else(|| self.cwd.clone());
            cx.spawn_in(window, async move |this, cx| match answer.await {
                Ok(1) => {
                    let _ = this.update_in(cx, |app, window, cx| {
                        app.editor_force_close_buffer(id, window, cx);
                    });
                }
                Ok(2) => {
                    let _ = this.update_in(cx, |app, window, cx| {
                        app.editor.update(cx, |ed, cx| {
                            ed.save(id, false, &save_root, window, cx);
                        });
                        app.editor_force_close_buffer(id, window, cx);
                    });
                }
                _ => {}
            })
            .detach();
            return;
        }
        self.editor_force_close_buffer(id, window, cx);
    }

    fn editor_force_close_buffer(
        &mut self,
        id: BufferId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor
            .update(cx, |ed, cx| ed.discard_code_draft(id, cx));
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let tab_id = tab.id;
        if let Some(code) = tab.code.as_deref_mut() {
            code.close_in_focused(id);
            if code.files.is_empty() && !code.is_split() {
                code.active = 0;
                code.visible = false;
                self.focus_active_terminal(window, cx);
            } else {
                let code_ref: &TabCode = code;
                self.editor.update(cx, |editor, cx| {
                    editor.focus_editor(tab_id, code_ref, window, cx);
                });
            }
        }
        self.editor.update(cx, |ed, cx| ed.lsp_sync_buffers(cx));
        cx.notify();
    }

    fn editor_close_other_buffers(
        &mut self,
        keep_id: BufferId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let others: Vec<BufferId> = self
            .active_tab_ref()
            .and_then(|t| t.code.as_deref())
            .map(|c| {
                c.files
                    .iter()
                    .copied()
                    .filter(|&fid| fid != keep_id)
                    .collect()
            })
            .unwrap_or_default();
        for fid in others {
            self.editor_close_buffer(fid, window, cx);
        }
    }

    fn preview_html_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<HtmlPreviewService>() {
            return;
        }
        let service = cx.global::<HtmlPreviewService>().clone();
        let host = self.host.clone();
        if let Ok(mount) = crate::ui::off_ui_thread(move || service.mount_in_app(host, &path)) {
            let url = mount.url().to_string();
            self.sidebar_browser.update(cx, |b, cx| {
                b.set_html_mount(mount);
                b.navigate_typed(&url, window, cx);
            });
            self.open_right_tool(RightPanelTab::Browser, cx);
        }
    }

    fn handle_editor_event(
        &mut self,
        event: &EditorPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorPanelEvent::OpenCompleted { tab, id, front, .. } => {
                self.editor_show_buffer_in_tab(*tab, *id, *front, window, cx);
            }
            EditorPanelEvent::BuffersDiscarded { ids } => {
                for tab in &mut self.tabs {
                    if let Some(code) = tab.code.as_deref_mut() {
                        for id in ids {
                            code.forget_everywhere(*id);
                        }
                        if code.files.is_empty() && !code.is_split() {
                            code.active = 0;
                            code.visible = false;
                        }
                    }
                }
                self.editor.update(cx, |ed, cx| ed.lsp_sync_buffers(cx));
                cx.notify();
            }
            EditorPanelEvent::StatusCommand(cmd) => {
                let Some(tab) = self.tabs.get(self.active_tab) else {
                    return;
                };
                let tab_id = tab.id;
                let Some(code) = tab.code.as_deref() else {
                    return;
                };
                match cmd {
                    EditorStatusCommand::TogglePreview => {
                        self.editor.update(cx, |ed, cx| {
                            ed.toggle_document_preview(tab_id, code, window, cx);
                        });
                    }
                    EditorStatusCommand::ToggleWrap => {
                        if let Some(wrap) = self
                            .editor
                            .update(cx, |ed, cx| ed.toggle_document_wrap(code, window, cx))
                        {
                            cx.update_global::<Config, _>(|cfg, _| {
                                cfg.0.editor_soft_wrap = wrap;
                                let _ = cfg.0.save();
                            });
                        }
                    }
                    EditorStatusCommand::ToggleLineEnding => {
                        self.editor.update(cx, |ed, cx| {
                            ed.toggle_line_ending(code, cx);
                        });
                    }
                    EditorStatusCommand::GoToLine => {
                        if let Some(id) = code.active_id() {
                            self.editor.update(cx, |ed, cx| {
                                ed.open_bar(BarKind::GoToLine { id }, String::new(), window, cx);
                            });
                        }
                    }
                }
                cx.notify();
            }
            EditorPanelEvent::BufferSaved { id, .. } => {
                let buf_id = *id;
                self.editor
                    .update(cx, |ed, cx| ed.lsp_buffer_saved(buf_id, cx));
                self.scm.update(cx, |scm, cx| scm.refresh(cx));
                cx.notify();
            }
            EditorPanelEvent::OpenEditorSettings => {
                crate::ui::settings_window::open_or_focus(SettingsSection::Editor, cx);
            }
            EditorPanelEvent::OpenLocationAt {
                path, line, column, ..
            } => {
                self.open_file_in_document_column_at(
                    path.clone(),
                    Some(line.saturating_sub(1) as usize),
                    Some(column.saturating_sub(1) as usize),
                    window,
                    cx,
                );
            }
            EditorPanelEvent::FollowLink { path, .. } => {
                self.open_file_in_document_column(path.clone(), window, cx);
            }
            _ => {}
        }
    }

    fn open_diff_in_overlay(
        &mut self,
        path: String,
        staged: bool,
        orig: String,
        modif: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(prebuilt) = take_pending_overlay(&path) {
            self.diff_overlay = Some(prebuilt);
            cx.notify();
            return;
        }
        let repo_root = self
            .scm
            .read(cx)
            .repo_root()
            .map(PathBuf::from)
            .or_else(|| self.active_tab_ref().map(|t| t.cwd.clone()))
            .unwrap_or_else(|| self.cwd.clone());
        let badge = if orig.is_empty() && !modif.is_empty() {
            'U'
        } else if modif.is_empty() && !orig.is_empty() {
            'D'
        } else {
            'M'
        };
        self.diff_overlay = Some(DiffOverlayState::from_texts(
            repo_root, path, staged, badge, orig, modif,
        ));
        cx.notify();
    }

    fn active_document_path(&self, cx: &App) -> Option<String> {
        if let Some(diff) = self.diff_overlay.as_ref() {
            return Some(
                lyrel_ui_base::path_display::native_separators(&diff.absolute_path())
                    .display()
                    .to_string(),
            );
        }
        let tab = self.active_tab_ref()?;
        let code = tab.code.as_deref()?;
        if !code.visible {
            return None;
        }
        let id = code.active_id()?;
        let file = self.editor.read(cx).buffers().get(id)?;
        if file.path.as_os_str().is_empty() {
            None
        } else {
            Some(
                lyrel_ui_base::path_display::native_separators(&file.path)
                    .display()
                    .to_string(),
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_tab_with_agent(
        &mut self,
        cwd: PathBuf,
        shell: Option<(String, Vec<String>)>,
        custom_name: Option<String>,
        agent: Option<CLIAgent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell_name = shell
            .as_ref()
            .and_then(|(p, _)| {
                std::path::Path::new(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| default_shell_display_name(&self.shells));
        let launch = next_terminal::launch(Some(cwd.clone()), shell);
        let terminal = cx.new(|cx| {
            NextTerminal::new(self.route.clone(), launch, None, self.font_size, window, cx)
        });
        cx.observe(&terminal, |_, _, cx| cx.notify()).detach();
        let fh = terminal.read(cx).terminal_focus_handle();
        window.focus(&fh, cx);
        if let Some(ag) = agent {
            WorkspaceStore::record_agent_seen(cx, self.workspace, ag);
        }
        self.mount_terminal_as_new_tab(cwd, shell_name, custom_name, agent, terminal, cx);
    }

    fn mount_terminal_as_new_tab(
        &mut self,
        cwd: PathBuf,
        shell_name: String,
        custom_name: Option<String>,
        agent: Option<CLIAgent>,
        terminal: Entity<NextTerminal>,
        cx: &mut Context<Self>,
    ) {
        let owner_host = route_owner_host(&self.route);
        let tab_ws_id = Uuid::new_v4();
        let initial_block_id = Uuid::new_v4();
        let weak_park = cx.entity().downgrade();
        let roaming = cx.new(|cx| {
            let mut ws = RoamingWorkspace::new(
                tab_ws_id,
                owner_host,
                self.state_dir.clone(),
                self.route.clone(),
                self.font_size,
            );
            ws.set_park_handler(Arc::new(move |term, _window, cx| {
                let _ = weak_park.update(cx, |app, cx| {
                    app.parked_terminals.push(term);
                    cx.notify();
                });
            }));
            ws.mount_initial_terminal(initial_block_id, terminal, cx);
            ws
        });

        let repo_name = matches!(self.route, Route::Local)
            .then(|| resolve_common_git_repo_name(&cwd))
            .flatten()
            .or_else(|| self.git_repo_name.clone());

        let new_tab = WorkbenchTab {
            id: TabId::new(),
            custom_name,
            cwd,
            shell_name,
            roaming,
            code: None,
            agent,
            muted: false,
            unread: false,
            hibernated: false,
            repo_name,
            git_branch: self.git_branch.clone(),
            git_added: self.git_added,
            git_removed: self.git_removed,
        };
        let insert_at = if self.tabs.is_empty() {
            0
        } else {
            match cx.global::<Config>().new_tab_position {
                lyrel_foundation::core::config::NewTabPosition::AfterCurrent => {
                    (self.active_tab + 1).min(self.tabs.len())
                }
                lyrel_foundation::core::config::NewTabPosition::End => self.tabs.len(),
            }
        };
        self.tabs.insert(insert_at, new_tab);
        self.active_tab = insert_at;
        cx.notify();
    }

    fn create_tab_with(
        &mut self,
        cwd: PathBuf,
        shell: Option<(String, Vec<String>)>,
        custom_name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_tab_with_agent(cwd, shell, custom_name, None, window, cx);
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self
            .active_tab_ref()
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        self.create_tab_with(cwd, None, None, window, cx);
    }

    fn launch_agent_tab(
        &mut self,
        agent: CLIAgent,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self
            .active_tab_ref()
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let cmd_str = effective_agent_launch_command(agent, cx.global::<Config>());
        let spec = shell_for_command(cmd_str);
        WorkspaceStore::record_agent_seen(cx, self.workspace, agent);
        if split && let Some(roaming) = self.active_roaming() {
            roaming.update(cx, |ws, cx| {
                ws.open_new_terminal_with_shell(
                    WireAxis::Horizontal,
                    Some(cwd),
                    Some(spec),
                    window,
                    cx,
                );
            });
            cx.notify();
        } else {
            self.create_tab_with_agent(
                cwd,
                Some(spec),
                Some(agent.display_name().to_owned()),
                Some(agent),
                window,
                cx,
            );
        }
    }

    fn create_worktree_tab(
        &mut self,
        source_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base_cwd = self
            .tabs
            .get(source_idx)
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let repo_root = self
            .scm
            .read(cx)
            .repo_root()
            .map(PathBuf::from)
            .unwrap_or(base_cwd);
        let Some(parent_dir) = repo_root.parent().map(PathBuf::from) else {
            return;
        };
        let repo_stem = repo_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let suffix = lyrel_foundation::core::codename::unique(|_| false);
        let wt_dir = parent_dir.join(format!("{repo_stem}-{suffix}"));
        let branch_name = format!("wt/{suffix}");
        let host = self.host.clone();
        let wt_str = wt_dir.to_string_lossy().into_owned();
        let res = crate::ui::off_ui_thread(move || {
            host.git(
                &repo_root,
                &["worktree", "add", "-b", &branch_name, &wt_str],
            )
        });
        match res {
            Ok(out) if out.success() => {
                self.scm.update(cx, |s, cx| s.refresh(cx));
                self.create_tab_with(wt_dir, None, Some(suffix), window, cx);
            }
            Ok(out) => {
                self.show_notice(out.stderr_trimmed(), cx);
            }
            Err(err) => {
                self.show_notice(format!("{err}"), cx);
            }
        }
    }

    fn launch_detected_shell(
        &mut self,
        shell: &DetectedShell,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self
            .active_tab_ref()
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let spec = (shell.program.clone(), shell.args.clone());
        if split && let Some(roaming) = self.active_roaming() {
            roaming.update(cx, |ws, cx| {
                ws.open_new_terminal_with_shell(
                    WireAxis::Horizontal,
                    Some(cwd),
                    Some(spec),
                    window,
                    cx,
                );
            });
            cx.notify();
        } else {
            self.create_tab_with(cwd, Some(spec), None, window, cx);
        }
    }

    fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.active_tab = index;
            self.tabs[index].unread = false;
            for term in self.tabs[index].roaming.read(cx).all_terminals() {
                term.update(cx, |t, cx| t.clear_unread(cx));
            }
            if let Some(term) = self.tabs[index].roaming.read(cx).focused_terminal() {
                let fh = term.read(cx).terminal_focus_handle();
                window.focus(&fh, cx);
            }
            let cwd = self.tabs[index].cwd.clone();
            if self.cwd != cwd {
                self.cwd = cwd.clone();
                self.file_tree
                    .update(cx, |ft, cx| ft.set_root(cwd.clone(), cx));
                self.scm.update(cx, |s, cx| s.set_cwd(cwd.clone(), cx));
                self.search.update(cx, |s, cx| s.set_root(cwd.clone(), cx));
                self.insights.update(cx, |i, cx| i.set_cwd(cwd.clone(), cx));
            }
            self.host_metrics.update(cx, |m, _| m.set_cwd(cwd));
            cx.notify();
        }
    }

    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_id = self.active_tab_ref().map(|t| t.id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(aid) = active_id
            && let Some(pos) = self.tabs.iter().position(|t| t.id == aid)
        {
            self.active_tab = pos;
        }
        cx.notify();
    }

    fn toggle_hibernate_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let next_hib = !tab.hibernated;
        tab.hibernated = next_hib;
        for term in tab.roaming.read(cx).all_terminals() {
            term.update(cx, |t, cx| {
                if next_hib {
                    let _ = t.hibernate(cx);
                } else {
                    t.send_text("", cx);
                }
            });
        }
        cx.notify();
    }

    fn close_tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let removed = self.tabs.remove(index);
        let removed_id = removed.id;
        self.editor.update(cx, |ed, cx| {
            ed.forget_tab(removed_id);
            ed.lsp_sync_buffers(cx);
        });
        self.closed_tabs.push(ClosedTabRecord {
            custom_name: removed.custom_name,
            cwd: removed.cwd,
            agent: removed.agent,
        });
        if self.closed_tabs.len() > 20 {
            self.closed_tabs.remove(0);
        }
        if self.tabs.is_empty() {
            self.active_tab = 0;
            window.focus(&self.focus, cx);
        } else {
            self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            if let Some(term) = self.tabs[self.active_tab]
                .roaming
                .read(cx)
                .focused_terminal()
            {
                let fh = term.read(cx).terminal_focus_handle();
                window.focus(&fh, cx);
            }
        }
        cx.notify();
    }

    fn close_active_pane_or_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_overlay.is_some() {
            self.diff_overlay = None;
            self.focus_active_terminal(window, cx);
            cx.notify();
            return;
        }
        if self.editor_has_focus(window, cx)
            && let Some(tab) = self.active_tab_ref()
            && let Some(code) = tab.code.as_deref()
            && let Some(id) = code.active_id()
        {
            self.editor_close_buffer(id, window, cx);
            return;
        }
        let Some(roaming) = self.active_roaming() else {
            return;
        };
        let confirm_mode = cx.global::<Config>().confirm_close;
        let is_running = roaming.read(cx).has_running_terminal(cx);
        let should_confirm = match confirm_mode {
            lyrel_foundation::core::config::ConfirmClose::Never => false,
            lyrel_foundation::core::config::ConfirmClose::Always => true,
            lyrel_foundation::core::config::ConfirmClose::WhenBusy => is_running,
        };
        if should_confirm && confirm_mode == lyrel_foundation::core::config::ConfirmClose::Always {
            let is_zh = current_language_code() == "zh-CN";
            let answer = window.prompt(
                gpui_kit::PromptLevel::Warning,
                if is_zh {
                    "确认关闭当前终端窗格？"
                } else {
                    "Close current terminal pane?"
                },
                Some(if is_zh {
                    "关闭后该终端中的正在运行进程将被终止。"
                } else {
                    "Running processes in this terminal will be terminated."
                }),
                &[
                    gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
                    gpui_kit::PromptButton::ok(t(L10nKey::Close)),
                ],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                if matches!(answer.await, Ok(1)) {
                    let _ = this.update_in(cx, |app, window, cx| {
                        app.close_active_pane_or_tab_unchecked(window, cx);
                    });
                }
            })
            .detach();
            return;
        }
        self.close_active_pane_or_tab_unchecked(window, cx);
    }

    fn close_active_pane_or_tab_unchecked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(roaming) = self.active_roaming() else {
            return;
        };
        let should_close_tab = roaming.update(cx, |ws, cx| {
            ws.close_focused_block(cx);
            ws.is_empty()
        });
        if should_close_tab {
            self.close_tab_at(self.active_tab, window, cx);
        } else {
            if let Some(term) = roaming.read(cx).focused_terminal() {
                let fh = term.read(cx).terminal_focus_handle();
                window.focus(&fh, cx);
            }
            cx.notify();
        }
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rec) = self.closed_tabs.pop() {
            if let Some(agent) = rec.agent {
                let cmd_str = effective_agent_launch_command(agent, cx.global::<Config>());
                self.create_tab_with_agent(
                    rec.cwd,
                    Some(shell_for_command(cmd_str)),
                    rec.custom_name,
                    Some(agent),
                    window,
                    cx,
                );
            } else {
                self.create_tab_with(rec.cwd, None, rec.custom_name, window, cx);
            }
        }
    }

    fn split_active(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let Some(roaming) = self.active_roaming() else {
            return;
        };
        let wire_axis = match axis {
            Axis::Horizontal => WireAxis::Horizontal,
            Axis::Vertical => WireAxis::Vertical,
        };
        let cwd = self
            .active_tab_ref()
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        roaming.update(cx, |ws, cx| {
            ws.open_new_terminal_with_shell(wire_axis, Some(cwd), None, window, cx);
        });
        cx.notify();
    }

    fn start_rename_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let tab_id = tab.id;
        let current_label = self.tab_label(tab);
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(current_label, window, cx);
            state
        });
        let input_for_focus = input.clone();
        window.defer(cx, move |window, cx| {
            input_for_focus.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, event, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let val = input.read(cx).value().trim().to_string();
                    if let Some(ren) = this.renaming.take()
                        && let Some(tab) = this.tabs.iter_mut().find(|t| t.id == ren.tab_id)
                    {
                        tab.custom_name = (!val.is_empty()).then_some(val);
                    }
                    this.focus_active_terminal(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.renaming = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self.renaming = Some(TabRenaming {
            tab_id,
            input,
            _sub: sub,
        });
        cx.notify();
    }

    fn tab_label(&self, tab: &WorkbenchTab) -> String {
        if let Some(name) = tab.custom_name.as_deref()
            && !name.trim().is_empty()
        {
            return name.to_string();
        }
        short_path_label(&tab.cwd.to_string_lossy())
    }

    fn focus_active_terminal(&self, window: &mut Window, cx: &mut App) {
        if let Some(roaming) = self.active_roaming()
            && let Some(term) = roaming.read(cx).focused_terminal()
        {
            let fh = term.read(cx).terminal_focus_handle();
            window.focus(&fh, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    fn open_right_tool(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        let tab = shown_tab(tab);
        if !self.right_open_tabs.contains(&tab) {
            self.right_open_tabs.push(tab);
        }
        self.right_active_tab = tab;
        self.right_panel_open = true;
        self.show_sftp_drawer = false;
        self.show_ssh_drawer = false;
        self.persist_tool_layout(cx);
        cx.notify();
    }

    fn handle_right_panel_command(
        &mut self,
        cmd: RightPanelCommand,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cmd {
            RightPanelCommand::SelectTab(tab) => {
                self.right_active_tab = shown_tab(tab);
                self.show_sftp_drawer = false;
                self.show_ssh_drawer = false;
            }
            RightPanelCommand::CloseTab(tab) => {
                let tab = shown_tab(tab);
                self.right_open_tabs.retain(|t| *t != tab);
                if self.right_open_tabs.is_empty() {
                    self.right_panel_open = false;
                    self.right_open_tabs.push(RightPanelTab::Info);
                    self.right_active_tab = RightPanelTab::Info;
                } else if self.right_active_tab == tab {
                    self.right_active_tab = *self.right_open_tabs.last().unwrap();
                }
            }
            RightPanelCommand::AddTab(tab) => {
                self.open_right_tool(tab, cx);
                return;
            }
            RightPanelCommand::MoveLeft(tab) => {
                let tab = shown_tab(tab);
                if let Some(pos) = self.right_open_tabs.iter().position(|&t| t == tab)
                    && pos > 0
                {
                    self.right_open_tabs.swap(pos, pos - 1);
                }
            }
            RightPanelCommand::MoveRight(tab) => {
                let tab = shown_tab(tab);
                if let Some(pos) = self.right_open_tabs.iter().position(|&t| t == tab)
                    && pos + 1 < self.right_open_tabs.len()
                {
                    self.right_open_tabs.swap(pos, pos + 1);
                }
            }
        }
        self.persist_tool_layout(cx);
        cx.notify();
    }

    fn toggle_left_panel(&mut self, cx: &mut Context<Self>) {
        self.left_panel_open = !self.left_panel_open;
        let collapsed = !self.left_panel_open;
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.sidebar_collapsed = collapsed;
                let _ = cfg.save();
            });
        }
        cx.notify();
    }

    fn toggle_right_panel(&mut self, cx: &mut Context<Self>) {
        self.right_panel_open = !self.right_panel_open;
        if self.right_panel_open && self.right_open_tabs.is_empty() {
            self.right_open_tabs.push(RightPanelTab::Info);
            self.right_active_tab = RightPanelTab::Info;
        }
        let open = self.right_panel_open;
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.right_panel_visible = open;
                let _ = cfg.save();
            });
        }
        self.persist_tool_layout(cx);
        cx.notify();
    }

    fn open_palette_with_scope(
        &mut self,
        initial_scope: SearchScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_palette = true;
        self.show_switcher = false;
        self.show_notifications = false;
        self.show_parked_deck = false;
        let summaries = self
            .active_roaming()
            .map(|r| r.read(cx).block_summaries())
            .unwrap_or_default();
        let tabs_list: Vec<(usize, String, String)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                (
                    i,
                    self.tab_label(tab),
                    short_path_label(&tab.cwd.to_string_lossy()),
                )
            })
            .collect();
        let sessions_list: Vec<(usize, String, String)> = self
            .past_sessions
            .iter()
            .take(50)
            .enumerate()
            .map(|(i, s)| {
                let title = if s.title.trim().is_empty() {
                    s.id.clone()
                } else {
                    s.title.clone()
                };
                let sub = format!(
                    "{}{}",
                    s.agent.display_name(),
                    s.cwd
                        .as_ref()
                        .map(|p| format!(" · {}", short_path_label(&p.to_string_lossy())))
                        .unwrap_or_default()
                );
                (i, title, sub)
            })
            .collect();
        let hosts_list: Vec<(usize, String, String)> = cx
            .global::<Config>()
            .ssh_profiles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    i,
                    p.name.clone(),
                    format!(
                        "{}@{}:{}",
                        lyrel_foundation::core::ssh_profile::login_user(&p.user),
                        p.host,
                        p.port
                    ),
                )
            })
            .collect();
        let shells = self.shells.shells.clone();
        let active_root = self
            .active_tab_ref()
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let host = self.host.clone();
        self.palette.update(cx, |p, cx| {
            p.open_with_scope(
                initial_scope,
                &shells,
                tabs_list,
                sessions_list,
                hosts_list,
                summaries,
                Some((host, active_root)),
                window,
                cx,
            )
        });
        cx.notify();
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_palette {
            self.show_palette = false;
            self.focus_active_terminal(window, cx);
            cx.notify();
        } else {
            self.open_palette_with_scope(SearchScope::All, window, cx);
        }
    }

    fn toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_switcher = !self.show_switcher;
        if self.show_switcher {
            self.show_palette = false;
            self.show_notifications = false;
            self.show_parked_deck = false;
            let entries = self.build_switcher_entries(cx);
            self.switcher
                .update(cx, |s, cx| s.open_with(entries, window, cx));
        } else {
            self.focus_active_terminal(window, cx);
        }
        cx.notify();
    }

    fn build_switcher_entries(&self, cx: &App) -> Vec<SwitcherWorkspaceEntry> {
        let format_tab_sub = |tab: &WorkbenchTab| -> Option<String> {
            let br = tab.git_branch.as_deref()?;
            if tab.git_added == 0 && tab.git_removed == 0 {
                Some(br.to_string())
            } else {
                Some(format!("{br} · +{} −{}", tab.git_added, tab.git_removed))
            }
        };

        let mut out = Vec::new();
        let my_tabs: Vec<(String, bool)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| (self.tab_label(tab), i == self.active_tab))
            .collect();
        let my_subs: Vec<Option<String>> = self.tabs.iter().map(format_tab_sub).collect();
        out.push(SwitcherWorkspaceEntry {
            id: self.workspace,
            name: self.workspace_name.clone(),
            host_label: self.route_label.clone(),
            path_label: short_path_label(&self.cwd.to_string_lossy()),
            age_label: t(L10nKey::HomeTimeJustNow).to_string(),
            is_current_window: true,
            tabs: my_tabs,
            tab_subtitles: my_subs,
        });

        let mut seen = BTreeSet::new();
        seen.insert(self.workspace.to_string());
        for (ws_id, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
            if ws_id == self.workspace {
                continue;
            }
            seen.insert(ws_id.to_string());
            if let Some(other) = weak.upgrade() {
                let app = other.read(cx);
                let tabs = app
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, tab)| (app.tab_label(tab), i == app.active_tab))
                    .collect();
                let subs = app.tabs.iter().map(format_tab_sub).collect();
                out.push(SwitcherWorkspaceEntry {
                    id: ws_id,
                    name: app.workspace_name.clone(),
                    host_label: app.route_label.clone(),
                    path_label: short_path_label(&app.cwd.to_string_lossy()),
                    age_label: t(L10nKey::HomeTimeJustNow).to_string(),
                    is_current_window: false,
                    tabs,
                    tab_subtitles: subs,
                });
            }
        }
        let now_secs = crate::ui::home::now_secs();
        for view in &WorkspaceStore::all(cx).views {
            if seen.contains(&view.id.to_string()) {
                continue;
            }
            out.push(SwitcherWorkspaceEntry {
                id: view.id,
                name: view
                    .label
                    .clone()
                    .unwrap_or_else(|| view.id.to_string()[..8].to_string()),
                host_label: view
                    .host
                    .as_ref()
                    .map(|h| h.target.to_string())
                    .unwrap_or_else(|| t(L10nKey::RemoteThisComputer).to_string()),
                path_label: view.subject.clone().unwrap_or_else(|| "~".into()),
                age_label: crate::ui::home::relative_time(now_secs, view.last_active),
                is_current_window: false,
                tabs: Vec::new(),
                tab_subtitles: Vec::new(),
            });
        }
        out
    }

    fn handle_switcher_action(
        &mut self,
        action: SwitcherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_switcher = false;
        match action {
            SwitcherAction::Close => {
                self.focus_active_terminal(window, cx);
            }
            SwitcherAction::NewWorkspace => {
                crate::ui::windows::open(cx, None);
            }
            SwitcherAction::CreateWorkspace { name, cwd } => {
                let dir = cwd.or_else(|| Some(self.cwd.clone()));
                crate::ui::windows::open_named_with_route(cx, None, name, dir, Route::Local);
            }
            SwitcherAction::RenameWorkspace { workspace, name } => {
                if workspace == self.workspace {
                    self.workspace_name = name.clone();
                    window.set_window_title(&name);
                } else if let Some(other) =
                    crate::ui::windows::WindowRegistry::app_for(cx, workspace)
                        .and_then(|w| w.upgrade())
                {
                    let n2 = name.clone();
                    other.update(cx, |app, cx| {
                        app.workspace_name = n2;
                        cx.notify();
                    });
                }
            }
            SwitcherAction::CloseWorkspace(ws_id) => {
                crate::ui::windows::WindowRegistry::close_workspace_window(cx, ws_id);
            }
            SwitcherAction::DeleteWorkspace(ws_id) => {
                crate::ui::windows::WindowRegistry::close_workspace_window(cx, ws_id);
                WorkspaceStore::remove(cx, ws_id);
            }
            SwitcherAction::Activate {
                workspace,
                tab_index,
                new_window,
            } => {
                if new_window {
                    crate::ui::windows::open(cx, Some(workspace));
                } else if workspace == self.workspace {
                    if let Some(idx) = tab_index {
                        self.select_tab(idx, window, cx);
                    } else {
                        self.focus_active_terminal(window, cx);
                    }
                } else if !crate::ui::windows::WindowRegistry::activate_workspace(cx, workspace) {
                    crate::ui::windows::open(cx, Some(workspace));
                }
            }
        }
        cx.notify();
    }

    fn select_workspace_by_index(
        &mut self,
        index_0: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.build_switcher_entries(cx);
        if let Some(entry) = entries.get(index_0) {
            if entry.id == self.workspace {
                self.focus_active_terminal(window, cx);
            } else if !crate::ui::windows::WindowRegistry::activate_workspace(cx, entry.id) {
                crate::ui::windows::open(cx, Some(entry.id));
            }
        }
    }

    fn handle_tab_context_command(
        &mut self,
        cmd: TabContextCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cmd {
            TabContextCommand::Select(idx) => self.select_tab(idx, window, cx),
            TabContextCommand::Close(idx) => self.close_tab_at(idx, window, cx),
            TabContextCommand::Rename(idx) => self.start_rename_tab(idx, window, cx),
            TabContextCommand::ToggleMute(idx) => {
                if let Some(tab) = self.tabs.get_mut(idx) {
                    tab.muted = !tab.muted;
                    let muted = tab.muted;
                    for term in tab.roaming.read(cx).all_terminals() {
                        term.update(cx, |t, cx| t.set_muted(muted, cx));
                    }
                    cx.notify();
                }
            }
            TabContextCommand::ToggleUnread(idx) => {
                if let Some(tab) = self.tabs.get_mut(idx) {
                    tab.unread = !tab.unread;
                    cx.notify();
                }
            }
            TabContextCommand::ToggleHibernate(idx) => {
                self.toggle_hibernate_tab(idx, cx);
            }
            TabContextCommand::SplitRight(idx) => {
                self.select_tab(idx, window, cx);
                self.split_active(Axis::Horizontal, window, cx);
            }
            TabContextCommand::SplitDown(idx) => {
                self.select_tab(idx, window, cx);
                self.split_active(Axis::Vertical, window, cx);
            }
            TabContextCommand::CopyWorkingDir(idx) => {
                if let Some(tab) = self.tabs.get(idx) {
                    let path = tab.cwd.display().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                    window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                }
            }
            TabContextCommand::CloseOthers(idx) => {
                if idx < self.tabs.len() {
                    let keep = self.tabs.remove(idx);
                    self.tabs.clear();
                    self.tabs.push(keep);
                    self.active_tab = 0;
                    cx.notify();
                }
            }
            TabContextCommand::CloseBelow(idx) => {
                if idx + 1 < self.tabs.len() {
                    self.tabs.truncate(idx + 1);
                    self.active_tab = self.active_tab.min(self.tabs.len() - 1);
                    cx.notify();
                }
            }
            TabContextCommand::MoveToNewWindow(idx) => {
                if self.tabs.len() > 1 && idx < self.tabs.len() {
                    let transferred = self.tabs.remove(idx);
                    self.active_tab = self.active_tab.min(self.tabs.len().saturating_sub(1));
                    let route = self.route.clone();
                    crate::ui::windows::open_with_transferred_tab(cx, transferred, route);
                    cx.notify();
                }
            }
            TabContextCommand::MoveLeft(idx) => {
                if idx > 0 {
                    self.move_tab(idx, idx - 1, cx);
                }
            }
            TabContextCommand::MoveRight(idx) => {
                if idx + 1 < self.tabs.len() {
                    self.move_tab(idx, idx + 1, cx);
                }
            }
            TabContextCommand::NewWorktreeTab(idx) => {
                self.create_worktree_tab(idx, window, cx);
            }
            TabContextCommand::NewTab => self.new_tab(window, cx),
            TabContextCommand::OpenDiff(idx) => {
                self.select_tab(idx, window, cx);
                self.open_right_tool(RightPanelTab::Scm, cx);
            }
            TabContextCommand::ToggleGroupFold(repo) => {
                if !self.folded_groups.remove(&repo) {
                    self.folded_groups.insert(repo);
                }
                cx.notify();
            }
        }
    }

    fn show_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let msg = msg.into();
        self.active_notice = Some(msg.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| {
                if this.active_notice.as_deref() == Some(msg.as_str()) {
                    this.active_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sync_live_terminal_state(&mut self, cx: &mut Context<Self>) {
        let mut active_cwd_changed: Option<PathBuf> = None;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let roaming = tab.roaming.read(cx);
            let any_unread = roaming
                .all_terminals()
                .iter()
                .any(|t| t.read(cx).is_unread());
            if i != self.active_tab && any_unread && !tab.muted {
                tab.unread = true;
            }
            if let Some(term) = roaming.focused_terminal() {
                let t = term.read(cx);
                tab.hibernated = t.is_hibernated();
                if tab.agent.is_none() {
                    tab.agent = detect_agent_from_label(t.title());
                }
                if let Some(live_cwd) = t.cwd().cloned()
                    && tab.cwd != live_cwd
                {
                    tab.cwd = live_cwd.clone();
                    if matches!(self.route, Route::Local) {
                        tab.repo_name = resolve_common_git_repo_name(&live_cwd);
                    }
                    if i == self.active_tab {
                        active_cwd_changed = Some(live_cwd);
                    }
                }
                if let Some(sh) = t.shell_name()
                    && tab.shell_name != sh
                {
                    tab.shell_name = sh.to_string();
                }
            }
        }

        if let Some(new_cwd) = active_cwd_changed {
            self.cwd = new_cwd.clone();
            self.file_tree
                .update(cx, |ft, cx| ft.set_root(new_cwd.clone(), cx));
            self.scm
                .update(cx, |scm, cx| scm.set_cwd(new_cwd.clone(), cx));
            self.search
                .update(cx, |s, cx| s.set_root(new_cwd.clone(), cx));
            self.insights
                .update(cx, |i, cx| i.set_cwd(new_cwd.clone(), cx));
            self.host_metrics.update(cx, |m, _| m.set_cwd(new_cwd));
        }
    }

    fn handle_parked_deck_action(
        &mut self,
        action: ParkedDeckAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ParkedDeckAction::Dismiss => {
                self.show_parked_deck = false;
                self.focus_active_terminal(window, cx);
            }
            ParkedDeckAction::Restore(idx) => {
                if idx < self.parked_terminals.len() {
                    let term = self.parked_terminals.remove(idx);
                    if let Some(roaming) = self.active_roaming() {
                        roaming.update(cx, |ws, cx| {
                            ws.restore_parked_terminal(term, WireAxis::Horizontal, window, cx);
                        });
                    }
                    if self.parked_terminals.is_empty() {
                        self.show_parked_deck = false;
                    }
                }
            }
            ParkedDeckAction::Close(idx) => {
                if idx < self.parked_terminals.len() {
                    self.parked_terminals.remove(idx);
                    if self.parked_terminals.is_empty() {
                        self.show_parked_deck = false;
                    }
                }
            }
        }
        cx.notify();
    }

    fn resume_past_session(
        &mut self,
        session: lyrel_foundation::core::agent_history::PastSession,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = session.cwd.clone().unwrap_or_else(|| self.cwd.clone());
        let base_cmd = effective_agent_launch_command(session.agent, cx.global::<Config>());
        let launch_argv = lyrel_foundation::core::cli_agent::command_argv(&base_cmd);
        let req = lyrel_foundation::host::session_operations::SessionOperation {
            expected_host: self.host_id.0.clone(),
            agent: session.agent,
            kind: lyrel_foundation::host::session_operations::SessionOperationKind::Resume,
            source_id: session.id.clone(),
            cwd: cwd.clone(),
            launch_argv,
            scope: session.scope.clone().unwrap_or_default(),
        };
        let host = self.host.clone();
        let prepared = crate::ui::off_ui_thread(move || host.session_operation(&req));
        let (spec, run_cwd) = match prepared {
            Ok(prep) => {
                if let Some(cmd) = prep.command.filter(|s| !s.trim().is_empty()) {
                    (shell_for_command(cmd), prep.cwd)
                } else if !prep.launch_argv.is_empty() {
                    let joined = prep
                        .launch_argv
                        .iter()
                        .map(|a| {
                            if a.contains(' ') {
                                format!("\"{}\"", a.replace('"', "\\\""))
                            } else {
                                a.clone()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    (shell_for_command(joined), prep.cwd)
                } else {
                    (shell_for_command(base_cmd), prep.cwd)
                }
            }
            _ => (shell_for_command(base_cmd), cwd),
        };
        WorkspaceStore::record_agent_seen(cx, self.workspace, session.agent);
        if split && let Some(roaming) = self.active_roaming() {
            roaming.update(cx, |ws, cx| {
                ws.open_new_terminal_with_shell(
                    WireAxis::Horizontal,
                    Some(run_cwd),
                    Some(spec),
                    window,
                    cx,
                );
            });
            cx.notify();
        } else {
            let title = if session.title.trim().is_empty() {
                session.agent.display_name().to_owned()
            } else {
                session.title
            };
            self.create_tab_with_agent(
                run_cwd,
                Some(spec),
                Some(title),
                Some(session.agent),
                window,
                cx,
            );
        }
    }

    pub(crate) fn execute_palette_command(
        &mut self,
        command: PaletteCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(command, PaletteCommand::SelectTheme { commit: false, .. }) {
            if let PaletteCommand::SelectTheme { slug, .. } = command {
                cx.update_global::<Config, _>(|cfg, _| {
                    cfg.theme_preset = slug;
                });
                crate::ui::theme::apply_theme(Some(window), cx);
                cx.notify();
            }
            return;
        }
        if matches!(command, PaletteCommand::OpenThemePicker) {
            let themes: Vec<(String, String)> = lyrel_ui_base::presets::all(cx)
                .into_iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect();
            let current = lyrel_ui_base::presentation::effective_preset_id(cx);
            self.show_palette = true;
            self.palette
                .update(cx, |p, cx| p.open_theme_picker(themes, current, window, cx));
            cx.notify();
            return;
        }

        self.show_palette = false;
        match command {
            PaletteCommand::ClosePalette => {
                self.focus_active_terminal(window, cx);
            }
            PaletteCommand::NewTerminal => self.new_tab(window, cx),
            PaletteCommand::LaunchShell { program, args } => {
                let cwd = self
                    .active_tab_ref()
                    .map(|t| t.cwd.clone())
                    .unwrap_or_else(|| self.cwd.clone());
                self.create_tab_with(cwd, Some((program, args)), None, window, cx);
            }
            PaletteCommand::SplitTerminalHorizontal => {
                self.split_active(Axis::Horizontal, window, cx);
            }
            PaletteCommand::SplitTerminalVertical => {
                self.split_active(Axis::Vertical, window, cx);
            }
            PaletteCommand::RenameActiveTab => {
                self.start_rename_tab(self.active_tab, window, cx);
            }
            PaletteCommand::CloseActiveTab => {
                self.close_active_pane_or_tab(window, cx);
            }
            PaletteCommand::ReopenClosedTab => {
                self.reopen_closed_tab(window, cx);
            }
            PaletteCommand::ToggleLeftPanel => self.toggle_left_panel(cx),
            PaletteCommand::ToggleRightPanel => self.toggle_right_panel(cx),
            PaletteCommand::ToggleFileTree => {
                self.files_search_mode = false;
                self.open_right_tool(RightPanelTab::Files, cx);
            }
            PaletteCommand::ToggleScm => self.open_right_tool(RightPanelTab::Scm, cx),
            PaletteCommand::ToggleSearch => {
                self.files_search_mode = true;
                self.open_right_tool(RightPanelTab::Files, cx);
            }
            PaletteCommand::ToggleBrowser => self.open_right_tool(RightPanelTab::Browser, cx),
            PaletteCommand::ToggleMonitor => self.open_right_tool(RightPanelTab::Monitor, cx),
            PaletteCommand::ToggleInsights => self.open_right_tool(RightPanelTab::GitHub, cx),
            PaletteCommand::ToggleSftp => {
                self.right_panel_open = true;
                self.show_sftp_drawer = true;
                self.show_ssh_drawer = false;
            }
            PaletteCommand::OpenSshConnect => {
                self.right_panel_open = true;
                self.show_ssh_drawer = true;
                self.show_sftp_drawer = false;
            }
            PaletteCommand::OpenSettings => {
                crate::ui::settings_window::open_or_focus(SettingsSection::General, cx);
            }
            PaletteCommand::OpenSwitcher => {
                self.toggle_switcher(window, cx);
                return;
            }
            PaletteCommand::OpenThemePicker => {}
            PaletteCommand::SelectTheme { slug, commit } => {
                cx.update_global::<Config, _>(|cfg, _| {
                    cfg.theme_preset = slug;
                    if commit {
                        let _ = cfg.save();
                    }
                });
                crate::ui::theme::apply_theme(Some(window), cx);
                self.focus_active_terminal(window, cx);
            }
            PaletteCommand::ToggleCaffeine => {
                if cx.has_global::<CaffeineState>() {
                    cx.update_global::<CaffeineState, _>(|c, _| {
                        c.cycle(false);
                    });
                }
            }
            PaletteCommand::TriggerSafeMode => {
                if cx.has_global::<ShellLayoutRuntime>() {
                    cx.update_global::<ShellLayoutRuntime, _>(|rt, _| {
                        rt.trigger_escape_hatch();
                    });
                }
            }
            PaletteCommand::ToggleZoom => {
                if let Some(roaming) = self.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.toggle_zoom(cx);
                    });
                }
            }
            PaletteCommand::FindInTerminal => {
                if let Some(roaming) = self.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.toggle_find(cx));
                }
            }
            PaletteCommand::ClearScrollback => {
                if let Some(roaming) = self.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.clear_screen(cx));
                }
            }
            PaletteCommand::SelectTab(idx) => {
                self.select_tab(idx, window, cx);
            }
            PaletteCommand::ConnectSshProfile(idx) => {
                if let Some(profile) = cx.global::<Config>().ssh_profiles.get(idx).cloned() {
                    let known_hosts = lyrel_foundation::core::config::config_dir_path()
                        .map(|d| d.join("known_hosts"))
                        .unwrap_or_default();
                    let identity = profile
                        .expanded_identity_files()
                        .into_iter()
                        .next()
                        .map(PathBuf::from)
                        .unwrap_or_default();
                    let route = Route::Managed(lyrel_wire::terminal::ManagedSsh {
                        host: lyrel_wire::terminal::SshHost {
                            host: profile.host.clone(),
                            port: profile.port,
                            user: lyrel_foundation::core::ssh_profile::login_user(&profile.user),
                            identity,
                            known_hosts,
                        },
                        runtime: String::new(),
                        state: String::new(),
                    });
                    crate::ui::windows::open_with_route(cx, None, None, route, None);
                }
            }
            PaletteCommand::QuickConnectSsh(spec) => {
                if let Some(qc) = lyrel_foundation::core::ssh_profile::parse_quick_connect(&spec) {
                    crate::ui::windows::quick_connect_from_url(cx, qc);
                }
            }
            PaletteCommand::ResumePastSession(idx) => {
                if let Some(session) = self.past_sessions.get(idx).cloned() {
                    self.resume_past_session(session, false, window, cx);
                }
            }
            PaletteCommand::FocusBlock(block_id) => {
                if let Some(roaming) = self.active_roaming() {
                    roaming.update(cx, |ws, cx| ws.focus_block_in_window(block_id, window, cx));
                }
            }
            PaletteCommand::OpenFileAt { path, line, col } => {
                self.open_file_in_document_column_at(
                    path,
                    line.map(|l| l.saturating_sub(1) as usize),
                    col.map(|c| c.saturating_sub(1) as usize),
                    window,
                    cx,
                );
            }
            PaletteCommand::DispatchAction(action_name) => {
                self.focus_active_terminal(window, cx);
                if let Some(act) = crate::ui::keymap::action_by_name(action_name, cx) {
                    window.dispatch_action(act, cx);
                }
            }
        }
        cx.notify();
    }

    fn adjust_font_size(&mut self, delta: f32, reset: bool, cx: &mut Context<Self>) {
        let next = if reset {
            14.0
        } else {
            (self.font_size + delta).clamp(
                lyrel_foundation::core::config::FONT_SIZE_MIN,
                lyrel_foundation::core::config::FONT_SIZE_MAX,
            )
        };
        self.font_size = next;
        for tab in &self.tabs {
            tab.roaming.update(cx, |ws, cx| ws.set_font_size(next, cx));
        }
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.font_size = next;
                let _ = cfg.save();
            });
        }
        cx.notify();
    }

    fn set_document_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let clamped = ratio.clamp(0.25, 0.75);
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.document_layout = DocumentLayout::Dock;
                cfg.document_ratio = clamped;
                let _ = cfg.save();
            });
        }
        cx.notify();
    }

    fn new_tab_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let shells = self.shells.shells.clone();
        let ssh_profiles = cx.global::<Config>().ssh_profiles.clone();
        let weak = cx.entity().downgrade();
        let btn = Button::new("titlebar-add")
            .custom(chrome_tile_variant(cx))
            .size_8()
            .rounded_lg()
            .icon(Icon::empty().path("icons/plus.svg").size_4())
            .accessibility_label(t(L10nKey::AppMenuNewTab))
            .tooltip_with_action(t(L10nKey::AppMenuNewTab), &NewTab, None)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, window, cx| {
                menu = menu
                    .min_w(px(210.))
                    .item(PopupMenuItem::label(t(L10nKey::TabMenuLocalShells)));
                if let Some(first) = shells.first().cloned() {
                    let w = weak.clone();
                    let name = first.label.clone();
                    let default_tag = t(L10nKey::ShellDefault);
                    menu = menu.item(
                        PopupMenuItem::element(move |_window, cx| {
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .child(div().text_color(cx.theme().foreground).child(name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(default_tag),
                                )
                        })
                        .accessibility_label(format!("{} ({})", first.label, default_tag))
                        .on_click(move |_, window, cx| {
                            let split = window.modifiers().alt;
                            let _ = w.update(cx, |this, cx| {
                                this.launch_detected_shell(&first, split, window, cx);
                            });
                        }),
                    );
                } else {
                    let w = weak.clone();
                    menu = menu.item(PopupMenuItem::new(t(L10nKey::AppMenuNewTab)).on_click(
                        move |_, window, cx| {
                            let _ = w.update(cx, |this, cx| this.new_tab(window, cx));
                        },
                    ));
                }
                if shells.len() > 1 {
                    let rest_shells: Vec<DetectedShell> = shells.iter().skip(1).cloned().collect();
                    let w_sh = weak.clone();
                    menu = menu.submenu(
                        t(L10nKey::TabMenuOtherShells),
                        window,
                        cx,
                        move |mut sub, _w, _cx| {
                            for sh in &rest_shells {
                                let sh_clone = sh.clone();
                                let w_i = w_sh.clone();
                                sub = sub.item(PopupMenuItem::new(sh.label.clone()).on_click(
                                    move |_, window, cx| {
                                        let split = window.modifiers().alt;
                                        let _ = w_i.update(cx, |this, cx| {
                                            this.launch_detected_shell(
                                                &sh_clone, split, window, cx,
                                            );
                                        });
                                    },
                                ));
                            }
                            sub
                        },
                    );
                }
                menu = menu
                    .separator()
                    .item(PopupMenuItem::label(t(L10nKey::CmdGroupSsh)));
                for profile in ssh_profiles.iter().take(6).cloned() {
                    menu = menu.item(PopupMenuItem::new(profile.name.clone()).on_click(
                        move |_, _window, cx| {
                            let known_hosts = lyrel_foundation::core::config::config_dir_path()
                                .map(|d| d.join("known_hosts"))
                                .unwrap_or_default();
                            let identity = profile
                                .expanded_identity_files()
                                .into_iter()
                                .next()
                                .map(PathBuf::from)
                                .unwrap_or_default();
                            let route = Route::Managed(lyrel_wire::terminal::ManagedSsh {
                                host: lyrel_wire::terminal::SshHost {
                                    host: profile.host.clone(),
                                    port: profile.port,
                                    user: lyrel_foundation::core::ssh_profile::login_user(
                                        &profile.user,
                                    ),
                                    identity,
                                    known_hosts,
                                },
                                runtime: String::new(),
                                state: String::new(),
                            });
                            crate::ui::windows::open_with_route(cx, None, None, route, None);
                        },
                    ));
                }
                menu = menu.item(PopupMenuItem::new(t(L10nKey::TabMenuAddHost)).on_click(
                    move |_, _window, cx| {
                        crate::ui::settings_window::open_or_focus(SettingsSection::Ssh, cx);
                    },
                ));
                let split_hint = t_fmt(
                    L10nKey::TabMenuSplitHint,
                    &[(
                        "key",
                        if cfg!(target_os = "macos") {
                            "Option"
                        } else {
                            "Alt"
                        },
                    )],
                );
                menu = menu
                    .separator()
                    .item(PopupMenuItem::label(t(L10nKey::CmdGroupAgents)));
                let w_sub = weak.clone();
                menu.submenu(
                    t(L10nKey::TabMenuOtherAgents),
                    window,
                    cx,
                    move |mut sub, _window, _cx| {
                        for agent in CLIAgent::ALL {
                            let w_ag = w_sub.clone();
                            sub = sub.item(
                                PopupMenuItem::new(agent.display_name())
                                    .icon(Icon::empty().path(agent.icon_path()).size(px(14.)))
                                    .on_click(move |_, window, cx| {
                                        let split = window.modifiers().alt;
                                        let _ = w_ag.update(cx, |this, cx| {
                                            this.launch_agent_tab(agent, split, window, cx);
                                        });
                                    }),
                            );
                        }
                        sub
                    },
                )
                .item(PopupMenuItem::label(split_hint))
            });
        btn.into_any_element()
    }

    fn render_park_entry(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, f32)> {
        if self.tabs.is_empty() && self.parked_terminals.is_empty() {
            return None;
        }
        let count = self.parked_terminals.len();
        let width = PARK_ENTRY_W * (window.rem_size().as_f32() / 16.);
        let count_label = count.to_string();
        let badge = t_fmt(L10nKey::ParkedEntryCount, &[("count", &count_label)]);
        let entry = Button::new("titlebar-park")
            .custom(chrome_tile_variant(cx))
            .h(rems(2.))
            .w(px(width))
            .gap(rems(6. / 16.))
            .items_center()
            .justify_center()
            .rounded_lg()
            .icon(Icon::empty().path("icons/park.svg").size_4())
            .label(count_label)
            .tooltip(badge.clone())
            .accessibility_label(badge)
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_parked_deck = !this.show_parked_deck;
                if this.show_parked_deck {
                    this.show_palette = false;
                    this.show_switcher = false;
                    this.show_notifications = false;
                }
                cx.notify();
            }));
        Some((entry.into_any_element(), width))
    }

    fn render_plugin_slots(
        &self,
        region_id: ShellRegionId,
        region: &RegionLayout,
        budget: &mut FrameBudget,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let plugin_slots = region.visible_plugin_slots();
        if plugin_slots.is_empty() {
            return Vec::new();
        }
        let theme = cx.theme();
        let mut elements = Vec::with_capacity(plugin_slots.len());
        for (slot, plugin_id, panel_id) in plugin_slots {
            let content = cx.try_global::<WindowPluginRuntime>().map_or_else(
                || PluginSlotContent::Unavailable("plugin runtime inactive".into()),
                |rt| rt.render_slot_content(&plugin_id, &panel_id, budget),
            );
            let card = match content {
                PluginSlotContent::Rendered(panel) => div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "plugin-slot-{}-{}",
                        region_id.as_str(),
                        slot.id
                    ))))
                    .p_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(panel.title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(panel.body),
                    )
                    .into_any_element(),
                PluginSlotContent::Quarantined(reason) => div()
                    .p_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.danger)
                    .child(format!(
                        "Plugin {plugin_id}:{panel_id} quarantined: {reason}"
                    ))
                    .into_any_element(),
                PluginSlotContent::Unavailable(reason) => div()
                    .p_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Plugin {plugin_id}:{panel_id} ({reason})"))
                    .into_any_element(),
            };
            elements.push(card);
        }
        elements
    }

    fn render_right_panel_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.show_sftp_drawer {
            return self.sftp.clone().into_any_element();
        }
        if self.show_ssh_drawer {
            return self.ssh_connect.clone().into_any_element();
        }
        match shown_tab(self.right_active_tab) {
            RightPanelTab::Info => {
                let (cwd_display, cwd_full, shell) = if let Some(tab) = self.active_tab_ref() {
                    (
                        short_path_label(&tab.cwd.to_string_lossy()),
                        tab.cwd.clone(),
                        tab.shell_name.clone(),
                    )
                } else {
                    (
                        short_path_label(&self.cwd.to_string_lossy()),
                        self.cwd.clone(),
                        default_shell_display_name(&self.shells),
                    )
                };
                let ports: Vec<lyrel_foundation::host::procs::PortEntry> = Vec::new();
                let data = InfoTabData {
                    cwd_display,
                    cwd_full,
                    is_local: matches!(self.route, Route::Local),
                    shell,
                    remote_target: route_remote_target_display(&self.route),
                    link_rtt_ms: None,
                    branch: self.git_branch.clone(),
                    git_added: self.git_added,
                    git_removed: self.git_removed,
                    ports,
                    forwards: self.forwards.clone(),
                    adding_forward: self.adding_forward,
                    forward_kind: self.forward_kind,
                    forward_bind_input: Some(self.forward_bind_input.clone()),
                    forward_target_input: Some(self.forward_target_input.clone()),
                };
                let weak_info = cx.entity().downgrade();
                render_info_tab(&data, cx, move |action, window, cx| {
                    let _ = weak_info.update(cx, |this, cx| {
                        match action {
                            InfoAction::CopyText(txt) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(txt));
                                window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                                this.show_notice(t(L10nKey::SkillsCopied), cx);
                            }
                            InfoAction::RevealPath(p) => {
                                crate::ui::open_external_path(&p);
                            }
                            InfoAction::OpenDiff => {
                                this.open_right_tool(RightPanelTab::Scm, cx);
                            }
                            InfoAction::OpenPortInBrowser(port) => {
                                let url = format!("http://127.0.0.1:{port}/");
                                this.sidebar_browser
                                    .update(cx, |b, cx| b.navigate_typed(&url, window, cx));
                                this.open_right_tool(RightPanelTab::Browser, cx);
                            }
                            InfoAction::OpenPortExternal(port) => {
                                crate::core::update::open_url(&format!("http://127.0.0.1:{port}/"));
                            }
                            InfoAction::ToggleAddForward => {
                                this.adding_forward = !this.adding_forward;
                            }
                            InfoAction::CycleForwardKind => {
                                this.forward_kind = this.forward_kind.next();
                            }
                            InfoAction::SubmitForward => {
                                let bind_port = this
                                    .forward_bind_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .parse::<u16>()
                                    .unwrap_or(0);
                                let target_raw = this
                                    .forward_target_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                if bind_port > 0 {
                                    let (target_host, target_port) = target_raw
                                        .rsplit_once(':')
                                        .and_then(|(h, p)| {
                                            p.parse::<u16>().ok().map(|pt| (h.to_string(), pt))
                                        })
                                        .unwrap_or_else(|| ("127.0.0.1".into(), bind_port));
                                    this.forwards.push(ManagedForwardItem {
                                        kind: this.forward_kind,
                                        bind_port,
                                        target_host,
                                        target_port,
                                        enabled: true,
                                        active: !matches!(this.route, Route::Local),
                                    });
                                    this.adding_forward = false;
                                }
                            }
                            InfoAction::ToggleForward(ix) => {
                                if let Some(item) = this.forwards.get_mut(ix) {
                                    item.enabled = !item.enabled;
                                    item.active =
                                        item.enabled && !matches!(this.route, Route::Local);
                                }
                            }
                            InfoAction::DeleteForward(ix) => {
                                if ix < this.forwards.len() {
                                    this.forwards.remove(ix);
                                }
                            }
                        }
                        cx.notify();
                    });
                })
            }
            RightPanelTab::Files | RightPanelTab::Search => {
                if self.files_search_mode {
                    self.search.clone().into_any_element()
                } else {
                    self.file_tree.clone().into_any_element()
                }
            }
            RightPanelTab::Scm => self.scm.clone().into_any_element(),
            RightPanelTab::GitHub => self.insights.clone().into_any_element(),
            RightPanelTab::Sessions => {
                let weak_scope = cx.entity().downgrade();
                let weak_refresh = cx.entity().downgrade();
                let weak_act = cx.entity().downgrade();
                let active_cwd = self
                    .active_tab_ref()
                    .map(|t| t.cwd.clone())
                    .unwrap_or_else(|| self.cwd.clone());
                render_sessions_tab(
                    &self.past_sessions,
                    &active_cwd,
                    self.sessions_filter_current_dir,
                    &self.sessions_search_input,
                    cx,
                    move |_, cx| {
                        let _ = weak_scope.update(cx, |this, cx| {
                            this.sessions_filter_current_dir = !this.sessions_filter_current_dir;
                            cx.notify();
                        });
                    },
                    move |_, cx| {
                        let _ = weak_refresh.update(cx, |_this, cx| {
                            cx.spawn(async move |this, cx| {
                                let fresh = cx
                                    .background_executor()
                                    .spawn(async move {
                                        lyrel_foundation::core::agent_history::Roots::local()
                                            .map(|r| {
                                                lyrel_foundation::core::agent_history::scan(
                                                    &r, None,
                                                )
                                            })
                                            .unwrap_or_default()
                                    })
                                    .await;
                                let _ = this.update(cx, |this, cx| {
                                    this.past_sessions = fresh;
                                    cx.notify();
                                });
                            })
                            .detach();
                        });
                    },
                    move |row_action, window, cx| {
                        let _ = weak_act.update(cx, |this, cx| match row_action {
                            SessionRowAction::Resume(session) => {
                                this.resume_past_session(session, false, window, cx);
                            }
                            SessionRowAction::ResumeSplit(session) => {
                                this.resume_past_session(session, true, window, cx);
                            }
                            SessionRowAction::CopyId(id) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(id));
                                window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                                this.show_notice(t(L10nKey::SkillsCopied), cx);
                            }
                            SessionRowAction::Delete(session) => {
                                if let Some(path) =
                                    session.scope.as_ref().and_then(|s| s.session_file.clone())
                                {
                                    let host = this.host.clone();
                                    let _ =
                                        crate::ui::off_ui_thread(move || host.remove(&path, false));
                                }
                                let hidden_key = format!("{}:{}", session.agent.slug(), session.id);
                                if let Some(mut cfg) = cx.try_global::<Config>().cloned() {
                                    cfg.hidden_agent_sessions.insert(hidden_key);
                                    cfg.save();
                                    cx.set_global(cfg);
                                }
                                this.past_sessions.retain(|s| s.id != session.id);
                                cx.notify();
                            }
                        });
                    },
                )
            }
            RightPanelTab::Monitor => {
                let snapshot = self.host_metrics.read(cx).snapshot().clone();
                let active_pid = self
                    .active_tab_ref()
                    .and_then(|tab| tab.roaming.read(cx).focused_terminal())
                    .and_then(|t| t.read(cx).pid());
                let pane_pids: BTreeSet<u32> = self
                    .tabs
                    .iter()
                    .flat_map(|tab| tab.roaming.read(cx).all_terminals())
                    .filter_map(|t| t.read(cx).pid())
                    .collect();
                let disk_dir_label = short_path_label(&self.cwd.to_string_lossy());
                let ui = MonitorUiState {
                    range: self.monitor_range,
                    lyrel_expanded: self.monitor_lyrel_expanded,
                    scope_current_pane: self.monitor_scope_pane,
                    sort_by_memory: self.monitor_sort_memory,
                    filter_input: self.monitor_filter_input.clone(),
                    active_pid,
                    pane_pids,
                    disk_dir_label,
                };
                let weak_mon = cx.entity().downgrade();
                render_monitor_tab(&snapshot, &ui, cx, move |action, window, cx| {
                    let _ = weak_mon.update(cx, |this, cx| {
                        match action {
                            MonitorAction::SetRange(r) => this.monitor_range = r,
                            MonitorAction::ToggleLyrelExpanded => {
                                this.monitor_lyrel_expanded = !this.monitor_lyrel_expanded;
                            }
                            MonitorAction::SetScopeCurrentPane(v) => {
                                this.monitor_scope_pane = v;
                            }
                            MonitorAction::SetSortByMemory(v) => {
                                this.monitor_sort_memory = v;
                            }
                            MonitorAction::KillProcess(pid, started) => {
                                let is_zh = current_language_code() == "zh-CN";
                                let answer = window.prompt(
                                    gpui_kit::PromptLevel::Warning,
                                    &if is_zh {
                                        format!("确认结束进程 PID {pid}？")
                                    } else {
                                        format!("Terminate process PID {pid}?")
                                    },
                                    Some(if is_zh {
                                        "强制结束进程可能导致该程序未保存的数据丢失。"
                                    } else {
                                        "Unsaved data in that process may be lost."
                                    }),
                                    &[
                                        gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
                                        gpui_kit::PromptButton::ok(if is_zh {
                                            "结束进程"
                                        } else {
                                            "Terminate"
                                        }),
                                    ],
                                    cx,
                                );
                                let metrics = this.host_metrics.clone();
                                cx.spawn(async move |this, cx| {
                                    if matches!(answer.await, Ok(1)) {
                                        let res = metrics
                                            .read_with(cx, |m, _| m.end_process(pid, started));
                                        let _ = this.update(cx, |app, cx| match res {
                                            Ok(()) => {
                                                app.show_notice(format!("Terminated PID {pid}"), cx)
                                            }
                                            Err(e) => app.show_notice(format!("{e}"), cx),
                                        });
                                    }
                                })
                                .detach();
                            }
                        }
                        cx.notify();
                    });
                })
            }
            RightPanelTab::Browser => render_browser_page_list(&self.sidebar_browser, cx),
        }
    }

    fn bind_actions<E: InteractiveElement>(root: E, cx: &mut Context<Self>) -> E {
        root.on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &CloseActiveTab, window, cx| {
                this.close_active_pane_or_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                this.split_active(Axis::Horizontal, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                this.split_active(Axis::Vertical, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLeftPanel, _, cx| {
                this.toggle_left_panel(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| {
                this.toggle_right_panel(cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                this.toggle_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpenFile, window, cx| {
                this.open_palette_with_scope(SearchScope::Files, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSwitcher, window, cx| {
                this.toggle_switcher(window, cx);
            }))
            .on_action(cx.listener(|_, _: &OpenSettings, _, cx| {
                crate::ui::settings_window::open_or_focus(SettingsSection::General, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameTab, window, cx| {
                this.start_rename_tab(this.active_tab, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewWorktreeTab, window, cx| {
                this.create_worktree_tab(this.active_tab, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkTabUnread, _, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab) {
                    tab.unread = !tab.unread;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &MuteTab, window, cx| {
                this.handle_tab_context_command(
                    TabContextCommand::ToggleMute(this.active_tab),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &HibernateTab, _, cx| {
                this.toggle_hibernate_tab(this.active_tab, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveTabLeft, _, cx| {
                if this.active_tab > 0 {
                    this.move_tab(this.active_tab, this.active_tab - 1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MoveTabRight, _, cx| {
                if this.active_tab + 1 < this.tabs.len() {
                    this.move_tab(this.active_tab, this.active_tab + 1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MoveTabToNewWindow, window, cx| {
                this.handle_tab_context_command(
                    TabContextCommand::MoveToNewWindow(this.active_tab),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &CloseOtherTabs, window, cx| {
                this.handle_tab_context_command(
                    TabContextCommand::CloseOthers(this.active_tab),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &CloseTabsToTheRight, window, cx| {
                this.handle_tab_context_command(
                    TabContextCommand::CloseBelow(this.active_tab),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &CopyWorkingDirectory, window, cx| {
                this.handle_tab_context_command(
                    TabContextCommand::CopyWorkingDir(this.active_tab),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &GoToDirectory, window, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.open_goto_directory(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &InsertPathOrFile, window, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.open_insert_path(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                if !this.tabs.is_empty() {
                    let next = (this.active_tab + 1) % this.tabs.len();
                    this.select_tab(next, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
                if !this.tabs.is_empty() {
                    let prev = (this.active_tab + this.tabs.len() - 1) % this.tabs.len();
                    this.select_tab(prev, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNextTab, window, cx| {
                if !this.tabs.is_empty() {
                    let next = (this.active_tab + 1) % this.tabs.len();
                    this.select_tab(next, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevTab, window, cx| {
                if !this.tabs.is_empty() {
                    let prev = (this.active_tab + this.tabs.len() - 1) % this.tabs.len();
                    this.select_tab(prev, window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &ActivateTab1, window, cx| this.select_tab(0, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab2, window, cx| this.select_tab(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab3, window, cx| this.select_tab(2, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab4, window, cx| this.select_tab(3, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab5, window, cx| this.select_tab(4, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab6, window, cx| this.select_tab(5, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab7, window, cx| this.select_tab(6, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ActivateTab8, window, cx| this.select_tab(7, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ActivateTab9, window, cx| {
                if !this.tabs.is_empty() {
                    this.select_tab(this.tabs.len() - 1, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace1, window, cx| {
                this.select_workspace_by_index(0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace2, window, cx| {
                this.select_workspace_by_index(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace3, window, cx| {
                this.select_workspace_by_index(2, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace4, window, cx| {
                this.select_workspace_by_index(3, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace5, window, cx| {
                this.select_workspace_by_index(4, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace6, window, cx| {
                this.select_workspace_by_index(5, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace7, window, cx| {
                this.select_workspace_by_index(6, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace8, window, cx| {
                this.select_workspace_by_index(7, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWorkspace9, window, cx| {
                this.select_workspace_by_index(8, window, cx);
            }))
            .on_action(cx.listener(|this, action: &LaunchAgent, window, cx| {
                this.launch_agent_tab(action.agent, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewAgentTab, window, cx| {
                this.launch_agent_tab(CLIAgent::OhMyPi, false, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &FocusNextAgentNeedingAttention, window, cx| {
                    let count = this.tabs.len();
                    for step in 1..=count {
                        let idx = (this.active_tab + step) % count;
                        if this.tabs[idx].unread {
                            this.select_tab(idx, window, cx);
                            return;
                        }
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| ws.focus_cycle_block(true, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPrevPane, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| ws.focus_cycle_block(false, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NavigateFocusBack, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.navigate_focus_back(window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &NavigateFocusForward, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.navigate_focus_forward(window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &IncreaseFontSize, _, cx| {
                this.adjust_font_size(1.0, false, cx);
            }))
            .on_action(cx.listener(|this, _: &DecreaseFontSize, _, cx| {
                this.adjust_font_size(-1.0, false, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetFontSize, _, cx| {
                this.adjust_font_size(0.0, true, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleMaximizePane, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.toggle_zoom(cx);
                    });
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &RevealPaneHeader, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| ws.reveal_focused_pane_header(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &MovePaneToTab, window, cx| {
                let extracted = this.active_roaming().and_then(|roaming| {
                    roaming.update(cx, |ws, cx| ws.extract_focused_terminal_for_tab(cx))
                });
                if let Some(term) = extracted {
                    let (cwd, sh, fh) = {
                        let t = term.read(cx);
                        (
                            t.cwd().cloned().unwrap_or_else(|| this.cwd.clone()),
                            t.shell_name()
                                .map(str::to_owned)
                                .unwrap_or_else(|| default_shell_display_name(&this.shells)),
                            t.terminal_focus_handle(),
                        )
                    };
                    this.mount_terminal_as_new_tab(cwd, sh, None, None, term, cx);
                    window.focus(&fh, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewPipPane, window, cx| {
                let cwd = this
                    .active_tab_ref()
                    .map(|t| t.cwd.clone())
                    .unwrap_or_else(|| this.cwd.clone());
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.open_new_pip_terminal(Some(cwd), None, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePanePip, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.toggle_pip_focused(cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &RestorePanePip, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.restore_pip(cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &RestartPaneShell, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.restart_focused_terminal(window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &OpenScrollbackInEditor, window, cx| {
                let text = this
                    .active_roaming()
                    .and_then(|r| r.read(cx).focused_terminal())
                    .map(|t| t.read(cx).scrollback_plain_text());
                if let Some(text) = text {
                    this.editor_open_text_in_untitled(text, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &JumpToPreviousPrompt, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| {
                        t.jump_to_previous_prompt(cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &JumpToNextPrompt, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| {
                        t.jump_to_next_prompt(cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleComposer, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.toggle_cmd_editor(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FindInTerminal, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.toggle_find(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ClearPaneScreen, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.read(cx).focused_terminal()
                {
                    term.update(cx, |t, cx| t.clear_screen(cx));
                }
            }))
            .on_action(cx.listener(|_, _: &NewWorkspace, _, cx| {
                crate::ui::windows::open(cx, None);
            }))
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| {
                crate::ui::windows::open(cx, None);
            }))
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| {
                window.remove_window();
            }))
            .on_action(cx.listener(|this, _: &ToggleSftp, _, cx| {
                this.right_panel_open = true;
                this.show_sftp_drawer = !this.show_sftp_drawer;
                this.show_ssh_drawer = false;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowSshForwards, _, cx| {
                this.adding_forward = true;
                this.open_right_tool(RightPanelTab::Info, cx);
            }))
            .on_action(cx.listener(|_, _: &OpenSshProfiles, _, cx| {
                crate::ui::settings_window::open_or_focus(SettingsSection::Ssh, cx);
            }))
            .on_action(cx.listener(|_, _: &About, _, cx| {
                crate::ui::settings_window::open_or_focus(SettingsSection::About, cx);
            }))
            .on_action(cx.listener(|_, _: &ShowKeyboardShortcuts, _, cx| {
                crate::ui::settings_window::open_or_focus(SettingsSection::Input, cx);
            }))
            .on_action(cx.listener(|_, _: &CheckForUpdates, _, cx| {
                crate::core::update::spawn_check(cx);
                crate::ui::settings_window::open_or_focus(SettingsSection::About, cx);
            }))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(cx.listener(|_, _: &MinimizeWindow, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_, _: &ZoomWindow, window, _| {
                window.zoom_window();
            }))
            .on_action(cx.listener(|_, _: &OpenDocumentation, _, _| {
                crate::core::update::open_url("https://github.com/dlivxpr/lyrel");
            }))
            .on_action(cx.listener(|_, _: &OpenProject, _, _| {
                crate::core::update::open_url("https://github.com/dlivxpr/lyrel");
            }))
            .on_action(cx.listener(|_, _: &ReportIssue, _, _| {
                crate::core::update::open_url("https://github.com/dlivxpr/lyrel/issues/new");
            }))
            // Spatial pane navigation, resize, swap, best-fit split & park
            .on_action(cx.listener(|this, _: &SplitBestFit, window, cx| {
                let axis = this
                    .active_roaming()
                    .map(|r| match r.read(cx).best_fit_axis() {
                        WireAxis::Horizontal => Axis::Horizontal,
                        WireAxis::Vertical => Axis::Vertical,
                    })
                    .unwrap_or(Axis::Horizontal);
                this.split_active(axis, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.focus_direction(-1, 0, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.focus_direction(1, 0, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.focus_direction(0, -1, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.focus_direction(0, 1, window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ResizePaneLeft, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.resize_focused_pane(WireAxis::Horizontal, -400, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ResizePaneRight, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.resize_focused_pane(WireAxis::Horizontal, 400, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ResizePaneUp, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.resize_focused_pane(WireAxis::Vertical, -400, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ResizePaneDown, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.resize_focused_pane(WireAxis::Vertical, 400, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &SwapPaneNext, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.swap_focused_pane(true, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &SwapPanePrev, _, cx| {
                if let Some(roaming) = this.active_roaming() {
                    roaming.update(cx, |ws, cx| {
                        ws.swap_focused_pane(false, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &ParkPane, _, cx| {
                if let Some(roaming) = this.active_roaming()
                    && let Some(term) = roaming.update(cx, |ws, cx| ws.park_focused_block(cx))
                {
                    this.parked_terminals.push(term);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &RestoreParkedPane, window, cx| {
                if let Some(term) = this.parked_terminals.pop()
                    && let Some(roaming) = this.active_roaming()
                {
                    roaming.update(cx, |ws, cx| {
                        ws.restore_parked_terminal(term, WireAxis::Horizontal, window, cx);
                    });
                    cx.notify();
                }
            }))
            // Right Panel tool shortcuts
            .on_action(cx.listener(|this, _: &ShowRightPanelInfo, _, cx| {
                this.open_right_tool(RightPanelTab::Info, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelChanges, _, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelFiles, _, cx| {
                this.files_search_mode = false;
                this.open_right_tool(RightPanelTab::Files, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelSearch, window, cx| {
                this.files_search_mode = true;
                this.open_right_tool(RightPanelTab::Files, cx);
                this.search.update(cx, |s, cx| s.focus_input(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelGitHub, _, cx| {
                this.open_right_tool(RightPanelTab::GitHub, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelSessions, _, cx| {
                this.open_right_tool(RightPanelTab::Sessions, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRightPanelMonitor, _, cx| {
                this.open_right_tool(RightPanelTab::Monitor, cx);
            }))
            // SCM actions
            .on_action(cx.listener(|this, _: &ScmCommit, window, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm.update(cx, |scm, cx| scm.commit_now(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ScmCommitAmend, window, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm.update(cx, |scm, cx| scm.toggle_amend(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ScmStageAll, _, cx| {
                this.scm.update(cx, |scm, cx| {
                    let _ = scm.stage_all(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ScmUnstageAll, _, cx| {
                this.scm.update(cx, |scm, cx| {
                    let _ = scm.unstage_all(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ScmDiscardAll, window, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm
                    .update(cx, |scm, cx| scm.discard_all_confirmed(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ScmRefresh, _, cx| {
                this.scm.update(cx, |scm, cx| scm.refresh(cx));
            }))
            .on_action(cx.listener(|this, _: &ScmSync, _, cx| {
                this.scm.update(cx, |scm, cx| scm.sync_remote(cx));
            }))
            .on_action(cx.listener(|this, _: &ScmFetch, _, cx| {
                this.scm.update(cx, |scm, cx| {
                    let _ = scm.fetch(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ScmPush, _, cx| {
                this.scm.update(cx, |scm, cx| {
                    let _ = scm.push(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ScmPull, _, cx| {
                this.scm.update(cx, |scm, cx| {
                    let _ = scm.pull(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ScmCheckoutBranch, window, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm
                    .update(cx, |scm, cx| scm.focus_branch_picker(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ScmCreateBranch, window, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm
                    .update(cx, |scm, cx| scm.start_create_branch(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ScmToggleGraph, _, cx| {
                this.open_right_tool(RightPanelTab::Scm, cx);
                this.scm.update(cx, |scm, cx| scm.toggle_graph(cx));
            }))
            // Document Column & Editor actions (propagating Ctrl+S / Ctrl+G to terminal when terminal has focus!)
            .on_action(cx.listener(|this, _: &EditorSave, window, cx| {
                if !this.editor_has_focus(window, cx) {
                    cx.propagate();
                    return;
                }
                if let Some(tab) = this.active_tab_ref()
                    && let Some(code) = tab.code.as_deref()
                    && let Some(id) = code.active_id()
                {
                    let root = tab.cwd.clone();
                    this.editor
                        .update(cx, |ed, cx| ed.save(id, false, &root, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &EditorSaveAs, window, cx| {
                if !this.editor_has_focus(window, cx) {
                    cx.propagate();
                    return;
                }
                if let Some(tab) = this.active_tab_ref()
                    && let Some(code) = tab.code.as_deref()
                    && let Some(id) = code.active_id()
                {
                    let root = tab.cwd.clone();
                    this.editor
                        .update(cx, |ed, cx| ed.save_as(id, &root, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &EditorGoToLine, window, cx| {
                if !this.editor_has_focus(window, cx) {
                    cx.propagate();
                    return;
                }
                if let Some(tab) = this.active_tab_ref()
                    && let Some(code) = tab.code.as_deref()
                    && let Some(id) = code.active_id()
                {
                    this.editor.update(cx, |ed, cx| {
                        ed.open_bar(BarKind::GoToLine { id }, String::new(), window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &EditorNewFile, window, cx| {
                this.editor_new_untitled(window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorNewMarkdownFile, window, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab) {
                    let tab_id = tab.id;
                    let host = this.host.clone();
                    let id = this.editor.update(cx, |ed, cx| {
                        ed.new_untitled(host, BufferKind::Markdown, window, cx)
                    });
                    this.diff_overlay = None;
                    this.editor_show_buffer_in_tab(tab_id, id, true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EditorSplitRight, window, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab)
                    && let Some(code) = tab.code.as_deref_mut()
                    && let Some(id) = code.active_id()
                {
                    let tid = tab.id;
                    code.split_with(id);
                    let code_ref: &TabCode = code;
                    this.editor
                        .update(cx, |ed, cx| ed.focus_editor(tid, code_ref, window, cx));
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &EditorFocusLeftGroup, window, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab)
                    && let Some(code) = tab.code.as_deref_mut()
                    && code.is_split()
                    && !code.focus_is_left()
                {
                    let tid = tab.id;
                    code.swap_focus();
                    let code_ref: &TabCode = code;
                    this.editor
                        .update(cx, |ed, cx| ed.focus_editor(tid, code_ref, window, cx));
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &EditorFocusRightGroup, window, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab)
                    && let Some(code) = tab.code.as_deref_mut()
                    && code.is_split()
                    && code.focus_is_left()
                {
                    let tid = tab.id;
                    code.swap_focus();
                    let code_ref: &TabCode = code;
                    this.editor
                        .update(cx, |ed, cx| ed.focus_editor(tid, code_ref, window, cx));
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &EditorGoToDefinition, window, cx| {
                let active_ix = this.active_tab;
                let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take()) else {
                    return;
                };
                this.editor
                    .update(cx, |ed, cx| ed.lsp_go_to_definition(&code, window, cx));
                if let Some(t) = this.tabs.get_mut(active_ix)
                    && t.code.is_none()
                {
                    t.code = Some(code);
                }
            }))
            .on_action(
                cx.listener(|this, _: &EditorGoToTypeDefinition, window, cx| {
                    let active_ix = this.active_tab;
                    let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take())
                    else {
                        return;
                    };
                    this.editor.update(cx, |ed, cx| {
                        ed.lsp_go_to_type_definition(&code, window, cx);
                    });
                    if let Some(t) = this.tabs.get_mut(active_ix)
                        && t.code.is_none()
                    {
                        t.code = Some(code);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &EditorGoToImplementation, window, cx| {
                    let active_ix = this.active_tab;
                    let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take())
                    else {
                        return;
                    };
                    this.editor.update(cx, |ed, cx| {
                        ed.lsp_go_to_implementation(&code, window, cx);
                    });
                    if let Some(t) = this.tabs.get_mut(active_ix)
                        && t.code.is_none()
                    {
                        t.code = Some(code);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &EditorFormatDocument, window, cx| {
                let active_ix = this.active_tab;
                let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take()) else {
                    return;
                };
                this.editor
                    .update(cx, |ed, cx| ed.lsp_format_document(&code, window, cx));
                if let Some(t) = this.tabs.get_mut(active_ix)
                    && t.code.is_none()
                {
                    t.code = Some(code);
                }
            }))
            .on_action(cx.listener(|this, _: &EditorRenameSymbol, window, cx| {
                let active_ix = this.active_tab;
                let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take()) else {
                    return;
                };
                this.editor
                    .update(cx, |ed, cx| ed.lsp_rename_start(&code, window, cx));
                if let Some(t) = this.tabs.get_mut(active_ix)
                    && t.code.is_none()
                {
                    t.code = Some(code);
                }
            }))
            .on_action(cx.listener(|this, _: &EditorQuickFix, window, cx| {
                let active_ix = this.active_tab;
                let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take()) else {
                    return;
                };
                this.editor
                    .update(cx, |ed, cx| ed.lsp_code_actions(&code, window, cx));
                if let Some(t) = this.tabs.get_mut(active_ix)
                    && t.code.is_none()
                {
                    t.code = Some(code);
                }
            }))
            .on_action(cx.listener(|this, _: &EditorToggleWorkspaceLsp, _, cx| {
                let active_ix = this.active_tab;
                let Some(code) = this.tabs.get_mut(active_ix).and_then(|t| t.code.take()) else {
                    return;
                };
                this.editor
                    .update(cx, |ed, cx| ed.lsp_toggle_workspace(&code, cx));
                if let Some(t) = this.tabs.get_mut(active_ix)
                    && t.code.is_none()
                {
                    t.code = Some(code);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleCodePanel, _, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active_tab)
                    && let Some(code) = tab.code.as_deref_mut()
                {
                    code.visible = !code.visible;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_this, _: &ToggleDocumentFill, _, cx| {
                cx.update_global::<Config, _>(|c, _| {
                    c.0.document_layout = match c.0.document_layout {
                        DocumentLayout::Dock => DocumentLayout::Fill,
                        DocumentLayout::Fill => DocumentLayout::Dock,
                    };
                    let _ = c.0.save();
                });
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DocumentWidthThird, _, cx| {
                this.set_document_ratio(1.0 / 3.0, cx);
            }))
            .on_action(cx.listener(|this, _: &DocumentWidthHalf, _, cx| {
                this.set_document_ratio(0.5, cx);
            }))
            .on_action(cx.listener(|this, _: &DocumentWidthTwoThirds, _, cx| {
                this.set_document_ratio(2.0 / 3.0, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleDocumentPreview, window, cx| {
                if let Some(tab) = this.active_tab_ref()
                    && let Some(code) = tab.code.as_deref()
                {
                    let tab_id = tab.id;
                    this.editor.update(cx, |ed, cx| {
                        ed.toggle_document_preview(tab_id, code, window, cx);
                    });
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleDocumentWrap, window, cx| {
                if let Some(tab) = this.active_tab_ref()
                    && let Some(code) = tab.code.as_deref()
                    && let Some(wrap) = this
                        .editor
                        .update(cx, |ed, cx| ed.toggle_document_wrap(code, window, cx))
                {
                    cx.update_global::<Config, _>(|c, _| {
                        c.0.editor_soft_wrap = wrap;
                        let _ = c.0.save();
                    });
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_this, _: &ToggleDiffViewMode, _, cx| {
                cx.update_global::<Config, _>(|c, _| {
                    c.0.diff_view = match c.0.diff_view {
                        DiffViewMode::Split => DiffViewMode::Unified,
                        DiffViewMode::Unified => DiffViewMode::Content,
                        DiffViewMode::Content => DiffViewMode::Split,
                    };
                    let _ = c.0.save();
                });
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleEditorProblems, _, cx| {
                this.editor.update(cx, |ed, cx| ed.toggle_problems(cx));
                cx.notify();
            }))
    }
}

impl Focusable for LyrelApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LyrelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(cx.global::<Config>().ui_font_size));
        self.sync_live_terminal_state(cx);

        if !self.pending_open_paths.is_empty() {
            let paths = std::mem::take(&mut self.pending_open_paths);
            for path in paths {
                if path.is_file() {
                    self.open_file_in_document_column(path, window, cx);
                } else {
                    self.create_tab_with(path, None, None, window, cx);
                }
            }
        }
        if !self.pending_open_urls.is_empty() {
            let urls = std::mem::take(&mut self.pending_open_urls);
            if let Some((last_url, _)) = urls.last() {
                let target = last_url.clone();
                self.sidebar_browser
                    .update(cx, |b, cx| b.navigate_typed(&target, window, cx));
                self.open_right_tool(RightPanelTab::Browser, cx);
            }
        }

        let (layout, safe_mode) = cx.try_global::<ShellLayoutRuntime>().map_or_else(
            || (ShellLayout::builtin_default(), false),
            |rt| (rt.active_layout().clone(), rt.is_safe_mode()),
        );
        let mut frame_budget = FrameBudget::default();
        let theme_fg = cx.theme().foreground;
        let theme_border = cx.theme().border;
        let theme_sidebar_border = cx.theme().sidebar_border;
        let theme_warning = cx.theme().warning;
        let theme_warning_fg = cx.theme().warning_foreground;
        let has_tabs = !self.tabs.is_empty();

        // 1. Top 48px WindowChrome (exact `main` layout)
        let weak_mon = cx.entity().downgrade();
        let metrics_capsule =
            self.host_metrics
                .read(cx)
                .render_titlebar_capsule(window, cx, move |_window, cx| {
                    let _ = weak_mon.update(cx, |this, cx| {
                        this.open_right_tool(RightPanelTab::Monitor, cx);
                    });
                });
        let park_entry = self.render_park_entry(window, cx);
        let new_tab_btn = self.new_tab_button(cx);
        let left_shown = self.left_panel_open && has_tabs;
        let right_shown = self.right_panel_open && has_tabs;

        // Demand-gate heavy host process / disk / LyrelUsage sampling strictly to when
        // Activity Monitor is open (eliminating idle CPU background polling).
        let monitor_active = right_shown
            && !self.show_sftp_drawer
            && !self.show_ssh_drawer
            && shown_tab(self.right_active_tab) == RightPanelTab::Monitor;
        self.host_metrics.read(cx).set_monitor_open(monitor_active);

        // CRITICAL: Always hide native WebView2 child HWND when BrowserColumn is not the active
        // workspace column or when any modal overlay / drawer is covering the window.
        let overlay_occluded = self.show_sftp_drawer
            || self.show_ssh_drawer
            || self.show_palette
            || self.show_switcher
            || self.show_parked_deck
            || self.show_notifications;
        let host_lbl = self.route_label.clone();
        self.sidebar_browser.update(cx, |b, cx| {
            b.set_host_label(host_lbl);
            b.set_overlay_occluded(overlay_occluded, cx);
        });
        let browser_hwnd_visible = has_tabs
            && self.diff_overlay.is_none()
            && self.sidebar_browser.read(cx).is_column_visible()
            && !overlay_occluded;
        self.sidebar_browser
            .read(cx)
            .set_surface_visible(browser_hwnd_visible);

        let top_chrome = if layout.region(ShellRegionId::Titlebar).visible {
            Some(
                WindowChrome::new(
                    left_shown,
                    right_shown,
                    has_tabs,
                    new_tab_btn,
                    park_entry,
                    metrics_capsule,
                    cx,
                    |cmd| {
                        cx.listener(move |this, _, window, cx| match cmd {
                            ChromeCommand::ToggleLeftPanel => this.toggle_left_panel(cx),
                            ChromeCommand::ToggleSearch => this.toggle_palette(window, cx),
                            ChromeCommand::Split(axis) => this.split_active(axis, window, cx),
                            ChromeCommand::ToggleRightPanel => this.toggle_right_panel(cx),
                        })
                    },
                )
                .render(window, cx),
            )
        } else {
            None
        };

        // 2. Left Tab Sidebar (sole tab rail matching `main`: no fabricated `#top-tab-strip` when collapsed)
        let show_badge_hints = if cfg!(target_os = "macos") {
            window.modifiers().platform
        } else {
            window.modifiers().alt
        };
        let mut active_program_label: Option<String> = None;
        let mut any_agents_working = false;

        let sidebar_items: Vec<SidebarTabItem> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let roaming = tab.roaming.read(cx);
                let focused_term = roaming.focused_terminal();
                let progress = focused_term
                    .as_ref()
                    .and_then(|t| t.read(cx).progress_percent());
                let progress_state = focused_term.as_ref().and_then(|t| t.read(cx).progress());
                let status = focused_term.as_ref().and_then(|t| {
                    let snap = t.read(cx).program_status_snapshot()?;
                    let rec = snap.records.last()?;
                    if i == self.active_tab
                        && !matches!(rec.state, lyrel_wire::push::ProgramState::Idle)
                    {
                        active_program_label = Some(
                            rec.app
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    rec.title
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                })
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("{:?}", rec.state)),
                        );
                    }
                    Some(match rec.state {
                        lyrel_wire::push::ProgramState::Working => {
                            if tab.agent.is_some() {
                                any_agents_working = true;
                            }
                            TabStatusKind::Working
                        }
                        lyrel_wire::push::ProgramState::Blocked => TabStatusKind::Waiting,
                        lyrel_wire::push::ProgramState::Done => TabStatusKind::Done,
                        lyrel_wire::push::ProgramState::Error => TabStatusKind::Error,
                        lyrel_wire::push::ProgramState::Idle => return None,
                    })
                });
                SidebarTabItem {
                    id: tab.id,
                    index: i,
                    label: self.tab_label(tab),
                    full_title: tab
                        .custom_name
                        .clone()
                        .unwrap_or_else(|| tab.cwd.display().to_string()),
                    cwd: tab.cwd.display().to_string(),
                    active: i == self.active_tab,
                    muted: tab.muted,
                    unread: tab.unread,
                    zoomed: roaming.is_zoomed(),
                    hibernated: tab.hibernated,
                    pane_count: roaming.views().len(),
                    progress,
                    progress_state,
                    status,
                    agent: tab.agent,
                    badge_hint: (show_badge_hints && i < 9).then_some((i + 1) as u8),
                    repo_name: tab.repo_name.clone(),
                    git_branch: tab.git_branch.clone(),
                    git_added: tab.git_added,
                    git_removed: tab.git_removed,
                }
            })
            .collect();
        let renaming = self.renaming.as_ref().map(|r| (r.tab_id, r.input.clone()));

        let sidebar_plugins = self.render_plugin_slots(
            ShellRegionId::Sidebar,
            layout.region(ShellRegionId::Sidebar),
            &mut frame_budget,
            cx,
        );
        let sidebar = if left_shown && layout.region(ShellRegionId::Sidebar).visible {
            let weak_cmd = cx.entity().downgrade();
            let weak_drag = cx.entity().downgrade();
            let el = render_tab_sidebar(
                self.sidebar_width,
                &self.workspace_name,
                &sidebar_items,
                &self.folded_groups,
                renaming,
                cx,
                move |cmd, window, cx| {
                    let _ = weak_cmd.update(cx, |this, cx| {
                        this.handle_tab_context_command(cmd, window, cx);
                    });
                },
                move |start_x, _, cx| {
                    let _ = weak_drag.update(cx, |this, _| {
                        this.panel_drag = Some(PanelDrag::Left {
                            start_x,
                            start_w: this.sidebar_width,
                        });
                    });
                },
            );
            Some(el)
        } else if !sidebar_plugins.is_empty() {
            Some(
                v_flex()
                    .w(px(self.sidebar_width))
                    .h_full()
                    .border_r_1()
                    .border_color(theme_sidebar_border)
                    .bg(crate::ui::theme::rail_surface_color(cx))
                    .children(sidebar_plugins)
                    .into_any_element(),
            )
        } else {
            None
        };

        // 3. Center Canvas (Active Tab's RoamingWorkspace OR Empty Home Screen)
        let viewport_w = window.viewport_size().width.as_f32();
        let used_left = if sidebar.is_some() {
            self.sidebar_width
        } else {
            0.0
        };
        let used_right = if right_shown && layout.region(ShellRegionId::RightPanel).visible {
            self.right_panel_width
        } else {
            0.0
        };
        let canvas_avail_w =
            (viewport_w - used_left - used_right).max(TERMINAL_MIN_W + DOC_COLUMN_MIN_W);

        let canvas_plugins = self.render_plugin_slots(
            ShellRegionId::Canvas,
            layout.region(ShellRegionId::Canvas),
            &mut frame_budget,
            cx,
        );
        let center_body: AnyElement = if let Some(tab) = self.active_tab_ref() {
            tab.roaming.clone().into_any_element()
        } else {
            let closed_hint = self.closed_tabs.last().and_then(|rec| {
                rec.custom_name.clone().or_else(|| {
                    rec.cwd
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
            });
            crate::ui::home::render_home_screen(
                &self.font_family,
                self.home_cursor_on,
                closed_hint.as_deref(),
                cx,
            )
        };
        let (doc_layout, doc_ratio, diff_mode, diff_syntax, editor_font_size) = {
            let cfg = cx.global::<Config>();
            (
                cfg.document_layout,
                cfg.document_ratio.clamp(0.25, 0.75),
                cfg.diff_view,
                cfg.editor_diff_syntax_highlight,
                cfg.editor_font_size,
            )
        };
        let dock_width_px = (canvas_avail_w * doc_ratio).clamp(
            DOC_COLUMN_MIN_W,
            (canvas_avail_w - TERMINAL_MIN_W).max(DOC_COLUMN_MIN_W),
        );

        let active_doc_surface: Option<(AnyElement, DocumentLayout)> =
            if let Some(diff) = self.diff_overlay.as_ref() {
                let weak_m = cx.entity().downgrade();
                let weak_l = cx.entity().downgrade();
                let weak_c = cx.entity().downgrade();
                let weak_o = cx.entity().downgrade();
                let weak_st = cx.entity().downgrade();
                let weak_dc = cx.entity().downgrade();
                let weak_x = cx.entity().downgrade();
                let el = render_diff_overlay(
                    diff,
                    diff_mode,
                    doc_layout,
                    diff_syntax,
                    editor_font_size,
                    DiffOverlayCallbacks {
                        on_set_view_mode: Rc::new(move |mode: DiffViewMode, _, cx| {
                            cx.update_global::<Config, _>(|c, _| {
                                c.0.diff_view = mode;
                                let _ = c.0.save();
                            });
                            let _ = weak_m.update(cx, |_, cx| cx.notify());
                        }),
                        on_set_layout: Rc::new(move |lay: DocumentLayout, _, cx| {
                            cx.update_global::<Config, _>(|c, _| {
                                c.0.document_layout = lay;
                                let _ = c.0.save();
                            });
                            let _ = weak_l.update(cx, |_, cx| cx.notify());
                        }),
                        on_toggle_collapse: Rc::new(move |_, cx| {
                            let _ = weak_c.update(cx, |this, cx| {
                                if let Some(d) = this.diff_overlay.as_mut() {
                                    d.collapsed = !d.collapsed;
                                }
                                cx.notify();
                            });
                        }),
                        on_open_file: Rc::new(move |path, window, cx| {
                            let _ = weak_o.update(cx, |this, cx| {
                                this.open_file_in_document_column(path, window, cx);
                            });
                        }),
                        on_stage_toggle: Rc::new(move |path, is_staged, _, cx| {
                            let _ = weak_st.update(cx, |this, cx| {
                                this.scm.update(cx, |scm, cx| {
                                    let _ = if is_staged {
                                        scm.unstage_path(&path, cx)
                                    } else {
                                        scm.stage_path(&path, cx)
                                    };
                                });
                                if let Some(d) = this.diff_overlay.as_mut() {
                                    d.staged = !is_staged;
                                }
                                cx.notify();
                            });
                        }),
                        on_discard_file: Rc::new(move |path, window, cx| {
                            let is_zh = current_language_code() == "zh-CN";
                            let answer = window.prompt(
                                gpui_kit::PromptLevel::Warning,
                                &if is_zh {
                                    format!("确认放弃“{path}”的更改？")
                                } else {
                                    format!("Discard changes to \"{path}\"?")
                                },
                                Some(if is_zh {
                                    "此操作不可撤销。"
                                } else {
                                    "This action cannot be undone."
                                }),
                                &[
                                    gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
                                    gpui_kit::PromptButton::ok(t(L10nKey::ScmDiscard)),
                                ],
                                cx,
                            );
                            let w_dc = weak_dc.clone();
                            cx.spawn(async move |cx| {
                                if matches!(answer.await, Ok(1)) {
                                    let _ = w_dc.update(cx, |this, cx| {
                                        this.scm.update(cx, |scm, cx| {
                                            let _ = scm.discard_path(&path, cx);
                                        });
                                        this.diff_overlay = None;
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                        }),
                        on_close: Rc::new(move |_, cx| {
                            let _ = weak_x.update(cx, |this, cx| {
                                this.diff_overlay = None;
                                cx.notify();
                            });
                        }),
                    },
                    cx,
                );
                Some((el, doc_layout))
            } else if self.sidebar_browser.read(cx).is_column_visible() {
                let weak_bl = cx.entity().downgrade();
                let weak_brt = cx.entity().downgrade();
                let weak_bcc = cx.entity().downgrade();
                let weak_brs = cx.entity().downgrade();
                let el = render_browser_column(
                    &self.sidebar_browser,
                    doc_layout,
                    Some(dock_width_px),
                    Rc::new(move |lay: DocumentLayout, _, cx| {
                        cx.update_global::<Config, _>(|c, _| {
                            c.0.document_layout = lay;
                            let _ = c.0.save();
                        });
                        let _ = weak_bl.update(cx, |_, cx| cx.notify());
                    }),
                    Rc::new(move |window, cx| {
                        cx.update_global::<Config, _>(|c, _| {
                            c.0.document_layout = DocumentLayout::Dock;
                            let _ = c.0.save();
                        });
                        let _ = weak_brt.update(cx, |this, cx| {
                            this.focus_active_terminal(window, cx);
                            cx.notify();
                        });
                    }),
                    Rc::new(move |window, cx| {
                        let _ = weak_bcc.update(cx, |this, cx| {
                            this.sidebar_browser
                                .update(cx, |b, cx| b.set_column_open(false, cx));
                            this.focus_active_terminal(window, cx);
                            cx.notify();
                        });
                    }),
                    Rc::new(move |start_x, _, cx| {
                        let _ = weak_brs.update(cx, |this, cx| {
                            let ratio = cx.global::<Config>().document_ratio.clamp(0.25, 0.75);
                            this.panel_drag = Some(PanelDrag::Document {
                                start_x,
                                start_ratio: ratio,
                                canvas_w: canvas_avail_w,
                            });
                        });
                    }),
                    cx,
                );
                Some((el, doc_layout))
            } else if let Some(tab) = self.active_tab_ref()
                && let Some(code) = tab.code.as_deref()
                && code.visible
            {
                let tab_id = tab.id;
                let save_root = tab.cwd.clone();
                let weak_s = cx.entity().downgrade();
                let weak_cb = cx.entity().downgrade();
                let weak_co = cx.entity().downgrade();
                let weak_rv = cx.entity().downgrade();
                let weak_ph = cx.entity().downgrade();
                let weak_sw = cx.entity().downgrade();
                let weak_nf = cx.entity().downgrade();
                let weak_l = cx.entity().downgrade();
                let weak_rt = cx.entity().downgrade();
                let weak_cc = cx.entity().downgrade();
                let weak_rs = cx.entity().downgrade();
                let el = render_document_column(
                    &self.editor,
                    tab_id,
                    code,
                    save_root,
                    doc_layout,
                    Some(dock_width_px),
                    DocumentColumnCallbacks {
                        on_select_file: Rc::new(move |ix, window, cx| {
                            let _ = weak_s.update(cx, |this, cx| {
                                if let Some(t) = this.tabs.get_mut(this.active_tab)
                                    && let Some(c) = t.code.as_deref_mut()
                                {
                                    let tid = t.id;
                                    this.editor.update(cx, |ed, cx| {
                                        ed.activate(ix, tid, c, window, cx);
                                    });
                                }
                                cx.notify();
                            });
                        }),
                        on_close_file: Rc::new(move |id, window, cx| {
                            let _ = weak_cb.update(cx, |this, cx| {
                                this.editor_close_buffer(id, window, cx);
                            });
                        }),
                        on_close_other_files: Rc::new(move |keep_id, window, cx| {
                            let _ = weak_co.update(cx, |this, cx| {
                                this.editor_close_other_buffers(keep_id, window, cx);
                            });
                        }),
                        on_reveal_in_tree: Rc::new(move |path, _window, cx| {
                            let _ = weak_rv.update(cx, |this, cx| {
                                this.files_search_mode = false;
                                this.open_right_tool(RightPanelTab::Files, cx);
                                this.file_tree
                                    .update(cx, |ft, cx| ft.reveal_path(&path, cx));
                            });
                        }),
                        on_preview_html: Rc::new(move |path, window, cx| {
                            let _ = weak_ph.update(cx, |this, cx| {
                                this.preview_html_file(path, window, cx);
                            });
                        }),
                        on_swap_split_focus: Rc::new(move |window, cx| {
                            let _ = weak_sw.update(cx, |this, cx| {
                                if let Some(t) = this.tabs.get_mut(this.active_tab)
                                    && let Some(c) = t.code.as_deref_mut()
                                {
                                    let tid = t.id;
                                    c.swap_focus();
                                    let c_ref: &TabCode = c;
                                    this.editor.update(cx, |ed, cx| {
                                        ed.focus_editor(tid, c_ref, window, cx);
                                    });
                                    cx.notify();
                                }
                            });
                        }),
                        on_new_file: Rc::new(move |window, cx| {
                            let _ = weak_nf.update(cx, |this, cx| {
                                this.editor_new_untitled(window, cx);
                            });
                        }),
                        on_set_layout: Rc::new(move |lay: DocumentLayout, _, cx| {
                            cx.update_global::<Config, _>(|c, _| {
                                c.0.document_layout = lay;
                                let _ = c.0.save();
                            });
                            let _ = weak_l.update(cx, |_, cx| cx.notify());
                        }),
                        on_return_to_terminal: Rc::new(move |window, cx| {
                            cx.update_global::<Config, _>(|c, _| {
                                c.0.document_layout = DocumentLayout::Dock;
                                let _ = c.0.save();
                            });
                            let _ = weak_rt.update(cx, |this, cx| {
                                this.focus_active_terminal(window, cx);
                                cx.notify();
                            });
                        }),
                        on_close_column: Rc::new(move |window, cx| {
                            let _ = weak_cc.update(cx, |this, cx| {
                                if let Some(t) = this.tabs.get_mut(this.active_tab)
                                    && let Some(c) = t.code.as_deref_mut()
                                {
                                    c.visible = false;
                                }
                                this.focus_active_terminal(window, cx);
                                cx.notify();
                            });
                        }),
                        on_resize_start: Rc::new(move |start_x, _, cx| {
                            let _ = weak_rs.update(cx, |this, cx| {
                                let ratio = cx.global::<Config>().document_ratio.clamp(0.25, 0.75);
                                this.panel_drag = Some(PanelDrag::Document {
                                    start_x,
                                    start_ratio: ratio,
                                    canvas_w: canvas_avail_w,
                                });
                            });
                        }),
                    },
                    window,
                    cx,
                );
                Some((el, doc_layout))
            } else {
                None
            };

        let mut canvas = div()
            .id("shell-region-canvas")
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();

        match active_doc_surface {
            Some((doc_el, DocumentLayout::Dock)) => {
                canvas = canvas.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(TERMINAL_MIN_W))
                                .min_h_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .child(center_body),
                        )
                        .child(doc_el),
                );
            }
            Some((doc_el, DocumentLayout::Fill)) => {
                canvas = canvas
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(center_body),
                    )
                    .child(doc_el);
            }
            None => {
                canvas = canvas.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(center_body),
                );
            }
        }
        let canvas = canvas.children(canvas_plugins);

        // 4. Right Detail Panel (7-tool host)
        let right_plugins = self.render_plugin_slots(
            ShellRegionId::RightPanel,
            layout.region(ShellRegionId::RightPanel),
            &mut frame_budget,
            cx,
        );
        let right_panel = if right_shown && layout.region(ShellRegionId::RightPanel).visible {
            let body = self.render_right_panel_body(cx);
            let scm_changes = self.scm.read(cx).total_changes();
            let weak_rp = cx.entity().downgrade();
            let weak_rdrag = cx.entity().downgrade();
            Some(render_right_panel(
                self.right_panel_width,
                &self.right_open_tabs,
                self.right_active_tab,
                scm_changes,
                body,
                cx,
                move |cmd, window, cx| {
                    let _ = weak_rp.update(cx, |this, cx| {
                        this.handle_right_panel_command(cmd, window, cx);
                    });
                },
                move |start_x, _, cx| {
                    let _ = weak_rdrag.update(cx, |this, _| {
                        this.panel_drag = Some(PanelDrag::Right {
                            start_x,
                            start_w: this.right_panel_width,
                        });
                    });
                },
            ))
        } else if !right_plugins.is_empty() {
            Some(
                v_flex()
                    .w(px(self.right_panel_width))
                    .h_full()
                    .border_l_1()
                    .border_color(theme_border)
                    .bg(crate::ui::theme::workspace_surface_color(cx))
                    .children(right_plugins)
                    .into_any_element(),
            )
        } else {
            None
        };

        // 5. Global Bottom Status Bar + Native Taskbar / Tray Unread Sync
        let unread_count = notification_history::history(cx).read(cx).unread_count();
        let tab_attention = sidebar_items
            .iter()
            .filter(|item| {
                item.unread
                    || matches!(
                        item.status,
                        Some(TabStatusKind::Waiting | TabStatusKind::Error)
                    )
            })
            .count();
        let badge_count = tab_attention.max(unread_count);
        SystemBadgeState::sync(badge_count, cx);
        if cx.has_global::<TrayState>() {
            cx.update_global::<TrayState, _>(|tray, _| tray.set_unread_count(badge_count));
        }

        let active_cwd = self.active_tab_ref().map(|t| {
            lyrel_ui_base::path_display::native_separators(&t.cwd)
                .display()
                .to_string()
        });
        let active_doc_path = self.active_document_path(cx);
        let (git_repo_root, git_head_sha, git_branches, git_worktrees) = {
            let s = self.scm.read(cx);
            (
                s.repo_root().map(PathBuf::from),
                s.commits().first().map(|c| c.short_hash.clone()),
                s.branches().to_vec(),
                s.worktrees().to_vec(),
            )
        };
        let status_ctx = StatusBarContext {
            host_label: self.route_label.clone(),
            is_remote: !matches!(self.route, Route::Local),
            cwd_display: active_cwd,
            active_doc_path,
            program_status_label: active_program_label,
            agents_working: any_agents_working,
            git_repo_name: has_tabs.then(|| self.git_repo_name.clone()).flatten(),
            git_repo_root,
            git_head_sha,
            git_branch: has_tabs.then(|| self.git_branch.clone()).flatten(),
            git_branches,
            git_worktrees,
            git_added: self.git_added,
            git_removed: self.git_removed,
            notifications_open: self.show_notifications,
            unread_count,
        };
        let weak_copy = cx.entity().downgrade();
        let weak_changes = cx.entity().downgrade();
        let weak_caff = cx.entity().downgrade();
        let weak_notif = cx.entity().downgrade();
        let statusbar = if layout.region(ShellRegionId::Statusbar).visible {
            Some(render_status_bar(
                status_ctx,
                self.status_clock.clone().into_any_element(),
                cx,
                move |copied, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied));
                    window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                    let _ = weak_copy.update(cx, |this, cx| {
                        this.show_notice(t(L10nKey::SkillsCopied), cx);
                    });
                },
                move |action, window, cx| {
                    let _ = weak_changes.update(cx, |this, cx| match action {
                        StatusGitAction::OpenChanges => {
                            this.open_right_tool(RightPanelTab::Scm, cx);
                        }
                        StatusGitAction::OpenFiles => {
                            this.files_search_mode = false;
                            this.open_right_tool(RightPanelTab::Files, cx);
                        }
                        StatusGitAction::CheckoutBranch(br) => {
                            let res = this.scm.update(cx, |scm, cx| scm.checkout_branch(&br, cx));
                            match res {
                                Ok(()) => {
                                    this.git_branch = Some(br.clone());
                                    if let Some(tab) = this.tabs.get_mut(this.active_tab) {
                                        tab.git_branch = Some(br.clone());
                                    }
                                    this.show_notice(format!("Switched to {br}"), cx);
                                }
                                Err(err) => {
                                    this.show_notice(format!("{err}"), cx);
                                }
                            }
                        }
                        StatusGitAction::OpenWorktree(path) => {
                            this.create_tab_with(path, None, None, window, cx);
                        }
                        StatusGitAction::NewWorktree => {
                            this.create_worktree_tab(this.active_tab, window, cx);
                        }
                        StatusGitAction::Fetch => {
                            let res = this.scm.update(cx, |scm, cx| scm.fetch(cx));
                            match res {
                                Ok(()) => this.show_notice(t(L10nKey::ScmFetch), cx),
                                Err(err) => this.show_notice(format!("{err}"), cx),
                            }
                        }
                        StatusGitAction::CopyPath => {
                            let path = this
                                .active_tab_ref()
                                .map(|t| t.cwd.display().to_string())
                                .unwrap_or_else(|| this.cwd.display().to_string());
                            cx.write_to_clipboard(ClipboardItem::new_string(path));
                            window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                            this.show_notice(t(L10nKey::SkillsCopied), cx);
                        }
                        StatusGitAction::CopyBranch(br) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(br));
                            window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                            this.show_notice(t(L10nKey::SkillsCopied), cx);
                        }
                        StatusGitAction::CopyRepo(repo) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(repo));
                            window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                            this.show_notice(t(L10nKey::SkillsCopied), cx);
                        }
                        StatusGitAction::CopyCommitSha(sha) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(sha));
                            window.notify_app(Notification::info(t(L10nKey::SkillsCopied)), cx);
                            this.show_notice(t(L10nKey::SkillsCopied), cx);
                        }
                        StatusGitAction::RevealRepoInExplorer(path) => {
                            crate::ui::open_external_path(&path);
                        }
                    });
                },
                move |_, cx| {
                    let _ = weak_caff.update(cx, |_, cx| cx.notify());
                },
                move |_, cx| {
                    let _ = weak_notif.update(cx, |this, cx| {
                        this.show_notifications = !this.show_notifications;
                        if this.show_notifications {
                            this.show_palette = false;
                            this.show_switcher = false;
                            this.show_parked_deck = false;
                        }
                        cx.notify();
                    });
                },
            ))
        } else {
            None
        };

        // 6. Notifications Popover
        let notifications_overlay = self.show_notifications.then(|| {
            let weak_f = cx.entity().downgrade();
            let weak_r = cx.entity().downgrade();
            let weak_c = cx.entity().downgrade();
            render_notifications_popover(
                self.notification_filter,
                cx,
                move |filter, _, cx| {
                    let _ = weak_f.update(cx, |this, cx| {
                        this.notification_filter = filter;
                        cx.notify();
                    });
                },
                move |_, cx| {
                    let inbox = notification_history::history(cx).clone();
                    inbox.update(cx, |inbox, cx| {
                        inbox.mark_read();
                        cx.notify();
                    });
                    let _ = weak_r.update(cx, |_, cx| cx.notify());
                },
                move |_, cx| {
                    let inbox = notification_history::history(cx).clone();
                    inbox.update(cx, |inbox, cx| {
                        inbox.clear();
                        cx.notify();
                    });
                    let _ = weak_c.update(cx, |_, cx| cx.notify());
                },
            )
        });

        // 7. Parked Deck Overlay & 6-position In-App Notice
        let parked_overlay = self.show_parked_deck.then(|| {
            let items: Vec<ParkedPaneItem> = self
                .parked_terminals
                .iter()
                .enumerate()
                .map(|(index, term)| {
                    let t = term.read(cx);
                    let cwd = t
                        .cwd()
                        .map(|p| short_path_label(&p.to_string_lossy()))
                        .unwrap_or_default();
                    let title = clean_shell_title(t.title(), &cwd);
                    ParkedPaneItem { index, title, cwd }
                })
                .collect();
            let weak_pd = cx.entity().downgrade();
            render_parked_deck_overlay(&items, cx, move |action, window, cx| {
                let _ = weak_pd.update(cx, |this, cx| {
                    this.handle_parked_deck_action(action, window, cx);
                });
            })
        });

        let notice_overlay = self.active_notice.as_deref().map(|msg| {
            let weak_n = cx.entity().downgrade();
            render_in_app_notice(msg, cx, move |_, cx| {
                let _ = weak_n.update(cx, |this, cx| {
                    this.active_notice = None;
                    cx.notify();
                });
            })
        });

        let root = div()
            .id("lyrel-root")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(crate::ui::theme::workspace_background(cx))
            .text_color(theme_fg)
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if let Some(drag) = this.panel_drag {
                    let cur_x = event.position.x.as_f32();
                    match drag {
                        PanelDrag::Left { start_x, start_w } => {
                            let max_w = (viewport_w - TERMINAL_MIN_W - this.right_panel_width)
                                .min(viewport_w * 0.5)
                                .max(MIN_SIDEBAR_WIDTH);
                            this.sidebar_width =
                                (start_w + (cur_x - start_x)).clamp(MIN_SIDEBAR_WIDTH, max_w);
                            cx.notify();
                        }
                        PanelDrag::Right { start_x, start_w } => {
                            let max_w = (viewport_w - TERMINAL_MIN_W - this.sidebar_width)
                                .min(viewport_w * 0.5)
                                .max(MIN_RIGHT_PANEL_WIDTH);
                            this.right_panel_width =
                                (start_w - (cur_x - start_x)).clamp(MIN_RIGHT_PANEL_WIDTH, max_w);
                            cx.notify();
                        }
                        PanelDrag::Document {
                            start_x,
                            start_ratio,
                            canvas_w,
                        } => {
                            let delta_ratio = -(cur_x - start_x) / canvas_w.max(1.0);
                            let next_ratio = (start_ratio + delta_ratio).clamp(0.25, 0.75);
                            if cx.has_global::<Config>() {
                                cx.update_global::<Config, _>(|cfg, _| {
                                    cfg.document_ratio = next_ratio;
                                });
                            }
                            cx.notify();
                        }
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.panel_drag.take().is_some() && cx.has_global::<Config>() {
                        let sw = this.sidebar_width;
                        let rw = this.right_panel_width;
                        cx.update_global::<Config, _>(|cfg, _| {
                            cfg.sidebar_width = sw;
                            cfg.right_panel_width = rw;
                            let _ = cfg.save();
                        });
                    }
                }),
            )
            .capture_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        if this.show_parked_deck {
                            this.show_parked_deck = false;
                            this.focus_active_terminal(window, cx);
                            cx.notify();
                            cx.stop_propagation();
                        } else if this.show_notifications {
                            this.show_notifications = false;
                            this.focus_active_terminal(window, cx);
                            cx.notify();
                            cx.stop_propagation();
                        } else if this.renaming.is_some() {
                            this.renaming = None;
                            this.focus_active_terminal(window, cx);
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                }),
            );

        let root = Self::bind_actions(root, cx);

        let content_area = div()
            .id("workbench-content")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(safe_mode, |el| {
                el.child(
                    div()
                        .id("shell-safe-mode-banner")
                        .w_full()
                        .px_3()
                        .py_1()
                        .bg(theme_warning)
                        .text_color(theme_warning_fg)
                        .text_xs()
                        .child(
                            "Safe Mode active (builtin default layout; user plugins skipped; user config untouched)",
                        ),
                )
            })
            .when_some(top_chrome, |el, bar| el.child(bar))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when_some(sidebar, |row, sb| row.child(sb))
                    .child(canvas)
                    .when_some(right_panel, |row, rp| row.child(rp)),
            )
            .when_some(notice_overlay, |el, toast| el.child(toast))
            .when_some(parked_overlay, |el, deck| el.child(deck))
            .when_some(notifications_overlay, |el, pop| el.child(pop))
            .when(self.show_switcher, |el| el.child(self.switcher.clone()))
            .when(self.show_palette, |el| el.child(self.palette.clone()));

        root.child(content_area)
            .when_some(statusbar, |el, bar| el.child(bar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::caffeine::CaffeineMode;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn lyrel_app_mounts_all_workbench_panels_and_dispatches_palette_commands(
        cx: &mut TestAppContext,
    ) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Config::default());
            lyrel_ui_base::notification_history::ensure(cx);
            ShellLayoutRuntime::install(cx, false);
            WindowPluginRuntime::install(cx);
            CaffeineState::init(cx);
            TrayState::init(cx, true);
        });

        let (app, cx_win) = cx.add_window_view(|window, cx| {
            LyrelApp::for_workspace_at(WorkspaceId::new(), None, Route::Local, None, window, cx)
        });

        cx_win.update(|window, cx| {
            app.update(cx, |this, cx| {
                this.execute_palette_command(PaletteCommand::ToggleFileTree, window, cx);
                assert!(this.right_panel_open);
                assert_eq!(this.right_active_tab, RightPanelTab::Files);
                this.execute_palette_command(PaletteCommand::ToggleScm, window, cx);
                assert_eq!(this.right_active_tab, RightPanelTab::Scm);
                this.execute_palette_command(PaletteCommand::ToggleBrowser, window, cx);
                assert_eq!(this.right_active_tab, RightPanelTab::Browser);
                this.execute_palette_command(PaletteCommand::ToggleMonitor, window, cx);
                assert_eq!(this.right_active_tab, RightPanelTab::Monitor);
                this.execute_palette_command(PaletteCommand::ToggleCaffeine, window, cx);
                assert_eq!(cx.global::<CaffeineState>().mode(), CaffeineMode::AlwaysOn);
                assert!(cx.global::<CaffeineState>().is_held());
                cx.update_global::<CaffeineState, _>(|c, _| c.reset());
                this.execute_palette_command(PaletteCommand::NewTerminal, window, cx);
                assert_eq!(this.tabs.len(), 2);
                this.move_tab(1, 0, cx);
                assert_eq!(this.active_tab, 0);
                this.execute_palette_command(PaletteCommand::SplitTerminalHorizontal, window, cx);
                assert_eq!(this.active_roaming().unwrap().read(cx).views().len(), 2);
            });
        });
    }
}

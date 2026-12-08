//! 随处搜索 / 命令面板居中浮层（6 范围标签 `All/Files/Terminals/Sessions/Hosts/Commands`、
//! 165+ 全量快捷键动作自动注入、`path:line[:col]` 快速打开文件、SSH 主机快速连接、
//! 实时主题预览选择器、Kbd 徽章与底部提示），与 main 1:1 对齐。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    App, Context, ElementId, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, Render,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use lyrel_foundation::core::shells::DetectedShell;
use lyrel_foundation::host::SharedHost;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SearchScope {
    #[default]
    All,
    Files,
    Terminals,
    Sessions,
    Hosts,
    Commands,
}

impl SearchScope {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Files,
        Self::Terminals,
        Self::Sessions,
        Self::Hosts,
        Self::Commands,
    ];

    fn next(self) -> Self {
        match self {
            Self::All => Self::Files,
            Self::Files => Self::Terminals,
            Self::Terminals => Self::Sessions,
            Self::Sessions => Self::Hosts,
            Self::Hosts => Self::Commands,
            Self::Commands => Self::All,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::All => Self::Commands,
            Self::Files => Self::All,
            Self::Terminals => Self::Files,
            Self::Sessions => Self::Terminals,
            Self::Hosts => Self::Sessions,
            Self::Commands => Self::Hosts,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => t(L10nKey::SearchTabAll),
            Self::Files => t(L10nKey::PanelFilesTitle),
            Self::Terminals => t(L10nKey::SearchTabTerminals),
            Self::Sessions => t(L10nKey::SearchTabSessions),
            Self::Hosts => t(L10nKey::SearchTabHosts),
            Self::Commands => t(L10nKey::SearchTabActions),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCommand {
    NewTerminal,
    LaunchShell {
        program: String,
        args: Vec<String>,
    },
    SplitTerminalHorizontal,
    SplitTerminalVertical,
    RenameActiveTab,
    CloseActiveTab,
    ReopenClosedTab,
    ToggleLeftPanel,
    ToggleRightPanel,
    ToggleFileTree,
    ToggleScm,
    ToggleSearch,
    ToggleBrowser,
    ToggleSftp,
    ToggleInsights,
    ToggleMonitor,
    OpenSettings,
    OpenSshConnect,
    OpenSwitcher,
    OpenThemePicker,
    ToggleCaffeine,
    TriggerSafeMode,
    ToggleZoom,
    FindInTerminal,
    ClearScrollback,
    SelectTab(usize),
    ConnectSshProfile(usize),
    QuickConnectSsh(String),
    ResumePastSession(usize),
    FocusBlock(lyrel_wire::workspace::BlockId),
    OpenFileAt {
        path: PathBuf,
        line: Option<u32>,
        col: Option<u32>,
    },
    DispatchAction(&'static str),
    SelectTheme {
        slug: String,
        commit: bool,
    },
    ClosePalette,
}

#[derive(Clone, Debug)]
pub(crate) struct PaletteEntry {
    pub(crate) label: String,
    pub(crate) subtitle: Option<String>,
    pub(crate) scope: SearchScope,
    pub(crate) action_name: Option<&'static str>,
    pub(crate) command: PaletteCommand,
}

pub(crate) type PaletteActionHandler =
    Arc<dyn Fn(PaletteCommand, &mut Window, &mut App) + Send + Sync>;

const MAX_VISIBLE_ROWS: usize = 120;
const MAX_SCANNED_FILES: usize = 2500;

/// Splits an optional `:line[:col]` suffix off a file query (e.g. `src/ui/app.rs:240:5`).
pub(crate) fn split_file_line_col(raw: &str) -> (&str, Option<u32>, Option<u32>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("", None, None);
    }
    // Avoid splitting Windows drive letter `C:\...`
    let Some((left, last)) = trimmed.rsplit_once(':') else {
        return (trimmed, None, None);
    };
    if left.len() == 1 && left.as_bytes()[0].is_ascii_alphabetic() {
        return (trimmed, None, None);
    }
    let Ok(n_last) = last.parse::<u32>() else {
        return (trimmed, None, None);
    };
    if let Some((path_part, mid)) = left.rsplit_once(':')
        && !(path_part.len() == 1 && path_part.as_bytes()[0].is_ascii_alphabetic())
        && let Ok(n_line) = mid.parse::<u32>()
    {
        return (path_part, Some(n_line), Some(n_last));
    }
    (left, Some(n_last), None)
}

fn scan_workspace_files_on_host(host: &SharedHost, root: &Path) -> Vec<(String, PathBuf)> {
    const IGNORED_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".next",
        "dist",
        "build",
        ".venv",
        "venv",
        "__pycache__",
        ".conpty",
    ];
    let mut results = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((root.to_path_buf(), String::new(), 0usize));
    while let Some((dir, rel_prefix, depth)) = queue.pop_front() {
        if results.len() >= MAX_SCANNED_FILES || depth > 6 {
            continue;
        }
        let Ok(mut listing) = host.read_dir(&dir, Some(root)) else {
            continue;
        };
        listing.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in listing {
            if results.len() >= MAX_SCANNED_FILES {
                break;
            }
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel_prefix}/{}", entry.name)
            };
            let full = dir.join(&entry.name);
            if entry.is_dir {
                if IGNORED_DIRS.contains(&entry.name.as_str()) {
                    continue;
                }
                queue.push_back((full, rel, depth + 1));
            } else {
                results.push((rel, full));
            }
        }
    }
    results
}

pub(crate) struct CommandPalette {
    focus: FocusHandle,
    query_input: Entity<InputState>,
    _query_sub: Subscription,
    scope: SearchScope,
    base_entries: Vec<PaletteEntry>,
    file_entries: Vec<PaletteEntry>,
    entries: Vec<PaletteEntry>,
    filtered: Vec<usize>,
    selected: usize,
    file_scan_gen: u64,
    theme_picker_prev: Option<String>,
    on_select: Option<PaletteActionHandler>,
}

#[allow(dead_code)]
impl CommandPalette {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SearchPlaceholderAll)));
        let query_sub =
            cx.subscribe_in(
                &query_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        let q = input.read(cx).value().to_string();
                        this.filter(&q, cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        this.execute_selected(window, cx);
                    }
                    _ => {}
                },
            );
        let initial = Self::default_commands(&[]);
        let mut palette = Self {
            focus: cx.focus_handle(),
            query_input,
            _query_sub: query_sub,
            scope: SearchScope::All,
            base_entries: initial.clone(),
            file_entries: Vec::new(),
            entries: initial,
            filtered: Vec::new(),
            selected: 0,
            file_scan_gen: 0,
            theme_picker_prev: None,
            on_select: None,
        };
        palette.refilter("");
        palette
    }

    pub(crate) fn default_commands(shells: &[DetectedShell]) -> Vec<PaletteEntry> {
        let is_zh = current_language_code() == "zh-CN";
        let mut list = Vec::new();
        for (i, shell) in shells.iter().enumerate() {
            list.push(PaletteEntry {
                label: format!("Shell：{}", shell.label),
                subtitle: (i == 0).then(|| t(L10nKey::ShellDefault).to_string()),
                scope: SearchScope::Terminals,
                action_name: None,
                command: PaletteCommand::LaunchShell {
                    program: shell.program.clone(),
                    args: shell.args.clone(),
                },
            });
        }
        list.extend([
            PaletteEntry {
                label: t(L10nKey::AppMenuNewTab).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("NewTab"),
                command: PaletteCommand::NewTerminal,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuRenameTab).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("RenameTab"),
                command: PaletteCommand::RenameActiveTab,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuSplitRight).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("SplitRight"),
                command: PaletteCommand::SplitTerminalHorizontal,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuSplitDown).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("SplitDown"),
                command: PaletteCommand::SplitTerminalVertical,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuClosePaneTab).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("CloseActiveTab"),
                command: PaletteCommand::CloseActiveTab,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuReopenClosedTab).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ReopenClosedTab"),
                command: PaletteCommand::ReopenClosedTab,
            },
            PaletteEntry {
                label: t(L10nKey::CmdSwitchWorkspace).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ToggleSwitcher"),
                command: PaletteCommand::OpenSwitcher,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuLeftSidebar).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ToggleLeftPanel"),
                command: PaletteCommand::ToggleLeftPanel,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuRightPanel).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ToggleRightPanel"),
                command: PaletteCommand::ToggleRightPanel,
            },
            PaletteEntry {
                label: t(L10nKey::PanelFilesTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ShowRightPanelFiles"),
                command: PaletteCommand::ToggleFileTree,
            },
            PaletteEntry {
                label: t(L10nKey::PanelChangesTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ShowRightPanelChanges"),
                command: PaletteCommand::ToggleScm,
            },
            PaletteEntry {
                label: t(L10nKey::PanelMonitorTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ShowRightPanelMonitor"),
                command: PaletteCommand::ToggleMonitor,
            },
            PaletteEntry {
                label: t(L10nKey::PanelBrowserTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: None,
                command: PaletteCommand::ToggleBrowser,
            },
            PaletteEntry {
                label: t(L10nKey::CmdSshRemoteFiles).into(),
                subtitle: None,
                scope: SearchScope::Hosts,
                action_name: Some("ToggleSftp"),
                command: PaletteCommand::ToggleSftp,
            },
            PaletteEntry {
                label: t(L10nKey::CmdSshManageProfiles).into(),
                subtitle: None,
                scope: SearchScope::Hosts,
                action_name: Some("OpenSshProfiles"),
                command: PaletteCommand::OpenSshConnect,
            },
            PaletteEntry {
                label: t(L10nKey::PanelGitHubTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ShowRightPanelGitHub"),
                command: PaletteCommand::ToggleInsights,
            },
            PaletteEntry {
                label: t(L10nKey::CmdSettings).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("OpenSettings"),
                command: PaletteCommand::OpenSettings,
            },
            PaletteEntry {
                label: if is_zh {
                    "切换主题配色…".into()
                } else {
                    "Switch Theme…".into()
                },
                subtitle: Some(t(L10nKey::CmdGroupAppearance_or_View(is_zh)).into()),
                scope: SearchScope::Commands,
                action_name: None,
                command: PaletteCommand::OpenThemePicker,
            },
            PaletteEntry {
                label: t(L10nKey::StatusCaffeineTitle).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: None,
                command: PaletteCommand::ToggleCaffeine,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuZoomPane).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ToggleMaximizePane"),
                command: PaletteCommand::ToggleZoom,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuFind).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("FindInTerminal"),
                command: PaletteCommand::FindInTerminal,
            },
            PaletteEntry {
                label: t(L10nKey::AppMenuClearScrollback).into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: Some("ClearPaneScreen"),
                command: PaletteCommand::ClearScrollback,
            },
            PaletteEntry {
                label: "Safe Mode (Reset Shell Layout)".into(),
                subtitle: None,
                scope: SearchScope::Commands,
                action_name: None,
                command: PaletteCommand::TriggerSafeMode,
            },
        ]);

        // Auto-populate ALL remaining ~165 shipped workbench actions from `keymap::default_bindings()`
        // so Search Everywhere exposes 100% of main's command catalog without duplicate rows.
        let mut covered: HashSet<&'static str> =
            list.iter().filter_map(|e| e.action_name).collect();
        covered.extend([
            "TogglePalette",
            "CopyText",
            "PasteText",
            "AlternatePaste",
            "InsertNewline",
        ]);
        for (action_name, _) in crate::ui::keymap::default_bindings() {
            if !covered.insert(action_name) {
                continue;
            }
            let (group, label) = crate::ui::keymap::action_entry(action_name);
            let scope = match group {
                crate::ui::keymap::CommandGroup::Ssh => SearchScope::Hosts,
                _ => SearchScope::Commands,
            };
            list.push(PaletteEntry {
                label,
                subtitle: Some(group.label().to_string()),
                scope,
                action_name: Some(action_name),
                command: PaletteCommand::DispatchAction(action_name),
            });
        }

        list
    }

    pub(crate) fn set_action_handler(&mut self, handler: PaletteActionHandler) {
        self.on_select = Some(handler);
    }

    fn rebuild_combined_entries(&mut self, trimmed_query: &str) {
        let mut combined = self.base_entries.clone();
        combined.extend(self.file_entries.iter().cloned());
        if !trimmed_query.is_empty()
            && trimmed_query.contains('@')
            && lyrel_foundation::core::ssh_profile::parse_quick_connect(trimmed_query).is_some()
        {
            let is_zh = current_language_code() == "zh-CN";
            combined.insert(
                0,
                PaletteEntry {
                    label: if is_zh {
                        format!("SSH 快速连接 {trimmed_query}")
                    } else {
                        format!("SSH Quick Connect to {trimmed_query}")
                    },
                    subtitle: Some("SSH".into()),
                    scope: SearchScope::Hosts,
                    action_name: None,
                    command: PaletteCommand::QuickConnectSsh(trimmed_query.to_string()),
                },
            );
        }
        self.entries = combined;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_and_focus(
        &mut self,
        shells: &[DetectedShell],
        tabs: Vec<(usize, String, String)>,
        sessions: Vec<(usize, String, String)>,
        hosts: Vec<(usize, String, String)>,
        blocks: Vec<(lyrel_wire::workspace::BlockId, String, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_with_scope(
            SearchScope::All,
            shells,
            tabs,
            sessions,
            hosts,
            blocks,
            None,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_with_scope(
        &mut self,
        initial_scope: SearchScope,
        shells: &[DetectedShell],
        tabs: Vec<(usize, String, String)>,
        sessions: Vec<(usize, String, String)>,
        hosts: Vec<(usize, String, String)>,
        blocks: Vec<(lyrel_wire::workspace::BlockId, String, bool)>,
        workspace_files_target: Option<(SharedHost, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_picker_prev = None;
        self.scope = initial_scope;
        let mut base = Self::default_commands(shells);
        for (idx, label, cwd) in tabs {
            base.push(PaletteEntry {
                label,
                subtitle: (!cwd.is_empty()).then_some(cwd),
                scope: SearchScope::Terminals,
                action_name: None,
                command: PaletteCommand::SelectTab(idx),
            });
        }
        for (idx, title, subtitle) in sessions {
            base.push(PaletteEntry {
                label: title,
                subtitle: (!subtitle.is_empty()).then_some(subtitle),
                scope: SearchScope::Sessions,
                action_name: None,
                command: PaletteCommand::ResumePastSession(idx),
            });
        }
        let mut seen_hosts = HashSet::new();
        for (idx, name, addr) in hosts {
            seen_hosts.insert(name.to_ascii_lowercase());
            base.push(PaletteEntry {
                label: name,
                subtitle: Some(addr),
                scope: SearchScope::Hosts,
                action_name: None,
                command: PaletteCommand::ConnectSshProfile(idx),
            });
        }
        for imported in lyrel_ui_base::ssh_config::import_profiles()
            .into_iter()
            .take(40)
        {
            let prof = imported.profile;
            if !seen_hosts.insert(prof.name.to_ascii_lowercase()) {
                continue;
            }
            let target = if prof.user.trim().is_empty() {
                format!("{}:{}", prof.host, prof.port)
            } else {
                format!("{}@{}:{}", prof.user, prof.host, prof.port)
            };
            base.push(PaletteEntry {
                label: prof.name,
                subtitle: Some(format!("{target} (~/.ssh/config)")),
                scope: SearchScope::Hosts,
                action_name: None,
                command: PaletteCommand::QuickConnectSsh(target),
            });
        }
        for (id, label, _) in blocks {
            base.push(PaletteEntry {
                label,
                subtitle: None,
                scope: SearchScope::Terminals,
                action_name: None,
                command: PaletteCommand::FocusBlock(id),
            });
        }

        self.base_entries = base;
        self.rebuild_combined_entries("");
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.refilter("");
        cx.notify();

        if let Some((host, root)) = workspace_files_target {
            self.schedule_workspace_file_scan(host, root, cx);
        }
    }

    pub(crate) fn open_theme_picker(
        &mut self,
        themes: Vec<(String, String)>,
        current_slug: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_picker_prev = Some(current_slug.clone());
        self.scope = SearchScope::Commands;
        self.file_entries.clear();
        let mut active_pos = 0usize;
        self.base_entries = themes
            .into_iter()
            .enumerate()
            .map(|(ix, (slug, display))| {
                if slug == current_slug {
                    active_pos = ix;
                }
                PaletteEntry {
                    label: display,
                    subtitle: Some(slug.clone()),
                    scope: SearchScope::Commands,
                    action_name: None,
                    command: PaletteCommand::SelectTheme { slug, commit: true },
                }
            })
            .collect();
        self.entries = self.base_entries.clone();
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.refilter("");
        self.selected = active_pos.min(self.filtered.len().saturating_sub(1));
        cx.notify();
    }

    fn schedule_workspace_file_scan(
        &mut self,
        host: SharedHost,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.file_scan_gen = self.file_scan_gen.wrapping_add(1);
        let generation = self.file_scan_gen;
        let bg = cx
            .background_executor()
            .spawn(async move { scan_workspace_files_on_host(&host, &root) });
        cx.spawn(async move |weak, cx| {
            let scanned = bg.await;
            let _ = weak.update(cx, |this, cx| {
                if this.file_scan_gen != generation || this.theme_picker_prev.is_some() {
                    return;
                }
                this.file_entries = scanned
                    .into_iter()
                    .map(|(rel, full)| {
                        let file_name = Path::new(&rel)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&rel)
                            .to_string();
                        PaletteEntry {
                            label: file_name,
                            subtitle: Some(rel),
                            scope: SearchScope::Files,
                            action_name: None,
                            command: PaletteCommand::OpenFileAt {
                                path: full,
                                line: None,
                                col: None,
                            },
                        }
                    })
                    .collect();
                let q = this.query_input.read(cx).value().to_string();
                this.refilter(&q);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_open_blocks(
        &mut self,
        blocks: Vec<(lyrel_wire::workspace::BlockId, String, bool)>,
        cx: &mut Context<Self>,
    ) {
        self.theme_picker_prev = None;
        self.base_entries = Self::default_commands(&[]);
        for (id, label, _) in blocks {
            self.base_entries.push(PaletteEntry {
                label: format!("Switch to: {label}"),
                subtitle: None,
                scope: SearchScope::Sessions,
                action_name: None,
                command: PaletteCommand::FocusBlock(id),
            });
        }
        let q = self.query_input.read(cx).value().to_string();
        self.filter(&q, cx);
    }

    pub(crate) fn filter(&mut self, query: &str, cx: &mut Context<Self>) {
        self.refilter(query);
        cx.notify();
    }

    fn preview_selected_theme(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_picker_prev.is_none() {
            return;
        }
        if let Some(&idx) = self.filtered.get(self.selected)
            && let Some(PaletteEntry {
                command: PaletteCommand::SelectTheme { slug, .. },
                ..
            }) = self.entries.get(idx)
            && let Some(handler) = self.on_select.clone()
        {
            handler(
                PaletteCommand::SelectTheme {
                    slug: slug.clone(),
                    commit: false,
                },
                window,
                cx,
            );
        }
    }

    fn cancel_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev_slug) = self.theme_picker_prev.take()
            && let Some(handler) = self.on_select.clone()
        {
            handler(
                PaletteCommand::SelectTheme {
                    slug: prev_slug,
                    commit: true,
                },
                window,
                cx,
            );
        }
        if let Some(handler) = self.on_select.clone() {
            handler(PaletteCommand::ClosePalette, window, cx);
        }
    }

    pub(crate) fn execute_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(&idx) = self.filtered.get(self.selected) else {
            return false;
        };
        let Some(entry) = self.entries.get(idx) else {
            return false;
        };
        let mut cmd = entry.command.clone();
        if let PaletteCommand::OpenFileAt { path, .. } = &cmd {
            let q = self.query_input.read(cx).value().to_string();
            let (_, line, col) = split_file_line_col(&q);
            cmd = PaletteCommand::OpenFileAt {
                path: path.clone(),
                line,
                col,
            };
        }
        self.theme_picker_prev = None;
        if let Some(handler) = self.on_select.clone() {
            handler(cmd, window, cx);
            return true;
        }
        false
    }

    fn set_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        if self.theme_picker_prev.is_some() {
            return;
        }
        self.scope = scope;
        let q = self.query_input.read(cx).value().to_string();
        self.refilter(&q);
        cx.notify();
    }

    fn refilter(&mut self, query: &str) {
        let trimmed = query.trim();
        if self.theme_picker_prev.is_none() {
            self.rebuild_combined_entries(trimmed);
        }
        let (file_needle, _, _) = split_file_line_col(trimmed);
        let in_scope =
            |entry: &PaletteEntry| self.scope == SearchScope::All || entry.scope == self.scope;
        if trimmed.is_empty() {
            self.filtered = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| in_scope(e))
                .map(|(i, _)| i)
                .collect();
            self.selected = 0;
            return;
        }
        let needle_lower = trimmed.to_ascii_lowercase();
        let file_needle_lower = file_needle.to_ascii_lowercase();
        let mut scored: Vec<(i32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| in_scope(e))
            .filter_map(|(idx, entry)| {
                let effective_q = if entry.scope == SearchScope::Files && !file_needle.is_empty() {
                    file_needle
                } else {
                    trimmed
                };
                let eff_lower = if entry.scope == SearchScope::Files && !file_needle.is_empty() {
                    &file_needle_lower
                } else {
                    &needle_lower
                };
                let sub = entry.subtitle.as_deref().unwrap_or("");
                let hay = format!("{} {} {}", entry.scope.label(), entry.label, sub);
                let base = lyrel_ui_base::fuzzy::fuzzy_score(effective_q, &entry.label)
                    .or_else(|| {
                        (!sub.is_empty())
                            .then(|| lyrel_ui_base::fuzzy::fuzzy_score(effective_q, sub))
                            .flatten()
                    })
                    .or_else(|| lyrel_ui_base::fuzzy::fuzzy_score(effective_q, &hay))?;
                let bonus = if entry.label.to_ascii_lowercase().contains(eff_lower) {
                    260
                } else if sub.to_ascii_lowercase().contains(eff_lower) {
                    180
                } else {
                    0
                };
                Some((base + bonus, idx))
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        self.filtered = scored.into_iter().map(|(_, idx)| idx).collect();
        self.selected = 0;
    }
}

trait AppearanceGroupFallback {
    #[allow(non_snake_case)]
    fn CmdGroupAppearance_or_View(is_zh: bool) -> Self;
}

impl AppearanceGroupFallback for L10nKey {
    fn CmdGroupAppearance_or_View(_is_zh: bool) -> Self {
        L10nKey::CmdGroupView
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_zh = current_language_code() == "zh-CN";
        let nav_hint = if is_zh { "导航" } else { "Navigate" };
        let hover_bg: gpui_kit::Hsla = cx
            .try_global::<lyrel_ui_base::presets::Surfaces>()
            .map(|s| gpui_kit::rgb(s.window.hover).into())
            .unwrap_or_else(|| theme.muted.opacity(0.6));
        let selected_bg = theme.sidebar_accent;

        let kbd = |label: &'static str| {
            div()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.muted.opacity(0.65))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };

        let mut scope_bar = h_flex()
            .w_full()
            .px_3()
            .py_1p5()
            .gap_1()
            .border_b_1()
            .border_color(theme.border);
        if self.theme_picker_prev.is_some() {
            scope_bar = scope_bar.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if is_zh {
                        "上下键实时预览配色方案，回车确认，Esc 还原"
                    } else {
                        "Up/Down to preview theme live · Enter to apply · Esc to revert"
                    }),
            );
        } else {
            for sc in SearchScope::ALL {
                let active = self.scope == sc;
                scope_bar = scope_bar.child(
                    div()
                        .id(SharedString::from(format!("palette-scope-{sc:?}")))
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .text_xs()
                        .cursor_pointer()
                        .bg(if active {
                            theme.muted
                        } else {
                            theme.transparent
                        })
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| this.set_scope(sc, cx)),
                        )
                        .child(sc.label()),
                );
            }
        }

        let mut rows = v_flex()
            .id("palette-rows-scroll")
            .flex_1()
            .min_h_0()
            .gap_0p5()
            .p_2()
            .overflow_y_scroll();
        let mut last_scope: Option<SearchScope> = None;
        for (pos, &idx) in self.filtered.iter().take(MAX_VISIBLE_ROWS).enumerate() {
            let entry = &self.entries[idx];
            if self.theme_picker_prev.is_none()
                && self.scope == SearchScope::All
                && last_scope != Some(entry.scope)
            {
                last_scope = Some(entry.scope);
                rows = rows.child(
                    div()
                        .flex_none()
                        .px_2()
                        .pt_1p5()
                        .pb_0p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(entry.scope.label()),
                );
            }
            let active = pos == self.selected;
            let tokens = entry
                .action_name
                .and_then(|act| crate::ui::home::key_tokens(act, cx));

            rows = rows.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "palette-row-{pos}"
                    ))))
                    .flex_none()
                    .w_full()
                    .h(px(30.))
                    .px_2p5()
                    .rounded_md()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .bg(if active {
                        selected_bg
                    } else {
                        theme.transparent
                    })
                    .hover(move |s| s.bg(if active { selected_bg } else { hover_bg }))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.selected != pos {
                            this.selected = pos;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.selected = pos;
                            this.execute_selected(window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(entry.label.clone()),
                    )
                    .when_some(entry.subtitle.clone(), |r, sub| {
                        r.child(
                            div()
                                .flex_none()
                                .max_w(px(260.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(sub),
                        )
                    })
                    .when_some(tokens, |r, toks| {
                        r.child(crate::ui::home::render_key_caps(&toks, cx))
                    }),
            );
        }
        if self.filtered.is_empty() {
            rows = rows.child(
                div()
                    .flex_none()
                    .p_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t(L10nKey::SwitcherNoMatch)),
            );
        }

        div()
            .id("command-palette-backdrop")
            .test_support()
            .key_context("SearchModal")
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .bg(gpui_kit::black().opacity(0.16))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(96.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.cancel_palette(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &lyrel_ui_base::actions::SearchNextTab, _, cx| {
                    let next = this.scope.next();
                    this.set_scope(next, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &lyrel_ui_base::actions::SearchPrevTab, _, cx| {
                    let prev = this.scope.prev();
                    this.set_scope(prev, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let ctrl_jk = cx
                    .try_global::<lyrel_ui_base::config::Config>()
                    .is_some_and(|c| c.picker_ctrl_jk_navigation);
                let count = this.filtered.len().min(MAX_VISIBLE_ROWS);
                match key {
                    "escape" => {
                        this.cancel_palette(window, cx);
                        cx.stop_propagation();
                    }
                    "tab" => {
                        let next = if event.keystroke.modifiers.shift {
                            this.scope.prev()
                        } else {
                            this.scope.next()
                        };
                        this.set_scope(next, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        if count > 0 {
                            this.selected = (this.selected + 1) % count;
                            this.preview_selected_theme(window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        if count > 0 {
                            this.selected = (this.selected + count - 1) % count;
                            this.preview_selected_theme(window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "j" if ctrl_jk && event.keystroke.modifiers.control => {
                        if count > 0 {
                            this.selected = (this.selected + 1) % count;
                            this.preview_selected_theme(window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "k" if ctrl_jk && event.keystroke.modifiers.control => {
                        if count > 0 {
                            this.selected = (this.selected + count - 1) % count;
                            this.preview_selected_theme(window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.execute_selected(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .id("command-palette")
                    .occlude()
                    .w(px(620.))
                    .max_h(px(520.))
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_2()
                            .items_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                Icon::empty()
                                    .path("icons/search.svg")
                                    .size(px(15.))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.query_input).appearance(false)),
                            )
                            .child(kbd("esc")),
                    )
                    .child(scope_bar)
                    .child(rows)
                    .child(
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_2()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(kbd("⇥"))
                                    .child(t(L10nKey::SearchHintNextScope)),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(kbd("↑"))
                                            .child(kbd("↓"))
                                            .child(nav_hint),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(kbd("↵"))
                                            .child(t(L10nKey::SwitcherHintOpen)),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::sync::{Arc, Mutex};

    #[gpui_kit::test]
    fn command_palette_fuzzy_filters_and_dispatches_selected_action(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let fired: Arc<Mutex<Vec<PaletteCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let fired_clone = fired.clone();
        let (palette, cx_win) = cx.add_window_view(|window, cx| {
            let mut p = CommandPalette::new(window, cx);
            p.set_action_handler(Arc::new(move |cmd, _, _| {
                fired_clone.lock().unwrap().push(cmd);
            }));
            p
        });

        cx_win.update(|window, cx| {
            palette.update(cx, |p, cx| {
                assert!(
                    p.entries.len() >= 140,
                    "CommandPalette must auto-register the full shipped action catalog"
                );
                p.filter("Safe Mode", cx);
                assert!(!p.filtered.is_empty());
                assert!(p.execute_selected(window, cx));
            });
        });

        assert_eq!(
            *fired.lock().unwrap(),
            vec![PaletteCommand::TriggerSafeMode]
        );
    }

    #[test]
    fn split_file_line_col_parses_optional_line_and_column_suffixes() {
        assert_eq!(
            split_file_line_col("src/ui/app.rs:240:12"),
            ("src/ui/app.rs", Some(240), Some(12))
        );
        assert_eq!(
            split_file_line_col("Cargo.toml:18"),
            ("Cargo.toml", Some(18), None)
        );
        assert_eq!(
            split_file_line_col("C:\\repo\\main.rs:42"),
            ("C:\\repo\\main.rs", Some(42), None)
        );
        assert_eq!(
            split_file_line_col("C:\\repo\\main.rs"),
            ("C:\\repo\\main.rs", None, None)
        );
    }
}

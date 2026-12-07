//! Next-native desktop window shell (`LyrelApp`) backed by `lyrel-runtime`,
//! `NextTerminal`, `BlockView` / `RoamingWorkspace`, `ShellLayoutRuntime`,
//! `WindowPluginRuntime`, and the full desktop workbench panels (File Tree,
//! Git/SCM, Global Search, SFTP, SSH Manager, Side Panel Browser, Insights,
//! Settings Center, Command Palette, Caffeine, System Tray).

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, BorrowAppContext as _, Context, ElementId, Entity, FocusHandle, Focusable,
    IntoElement, MouseButton, Render, SharedString, Window, div, prelude::*, px,
};
use lyrel_client::PushClient;
use lyrel_foundation::host::HostId as FoundationHostId;
use lyrel_luau::window::FrameBudget;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::session::WorkspaceId;
use lyrel_wire::layout::{RegionLayout, ShellLayout, ShellRegionId};
use lyrel_wire::workspace::Axis as WireAxis;
use uuid::Uuid;

use crate::ui::block_view::RoamingWorkspace;
use crate::ui::browser::{BrowserView, RouteGuard};
use crate::ui::caffeine::{CaffeineMode, CaffeineState};
use crate::ui::file_tree::FileTreePanel;
use crate::ui::insights::InsightsPanel;
use crate::ui::next_terminal::{self, NextTerminal, Route};
use crate::ui::palette::{CommandPalette, PaletteCommand};
use crate::ui::scm::ScmPanel;
use crate::ui::search::GlobalSearchPanel;
use crate::ui::settings::{SettingsSection, SettingsView};
use crate::ui::sftp::SftpPanel;
use crate::ui::shell_layout::{ShellLayoutRuntime, apply_region_size_width};
use crate::ui::ssh_connect::SshConnectPanel;
use crate::ui::tray::TrayState;
use crate::ui::window_plugins::{PluginSlotContent, WindowPluginRuntime};

/// Which tool is currently displayed in the Left Sidebar rail (`None` = collapsed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeftTool {
    Files,
    Scm,
    Search,
    Sftp,
    Ssh,
}

/// Which tool is currently displayed in the Right Panel rail (`None` = collapsed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RightTool {
    Insights,
    Browser,
}

/// Main Next desktop window entity uniting `RoamingWorkspace` + `BlockView`,
/// declarative 5-region `ShellLayoutRuntime`, `WindowPluginRuntime` slots, and
/// all interactive desktop workbench panels.
pub struct LyrelApp {
    focus: FocusHandle,
    workspace_id: Uuid,
    route_label: String,
    cwd: PathBuf,
    git_branch: Option<String>,
    roaming: Entity<RoamingWorkspace>,
    file_tree: Entity<FileTreePanel>,
    scm: Entity<ScmPanel>,
    search: Entity<GlobalSearchPanel>,
    sftp: Entity<SftpPanel>,
    ssh_connect: Entity<SshConnectPanel>,
    insights: Entity<InsightsPanel>,
    sidebar_browser: Entity<BrowserView>,
    settings: Entity<SettingsView>,
    palette: Entity<CommandPalette>,
    left_tool: Option<LeftTool>,
    right_tool: Option<RightTool>,
    show_settings: bool,
    show_palette: bool,
    pending_open_paths: Vec<PathBuf>,
    pending_open_urls: Vec<(String, Option<String>)>,
    font_size: f32,
}

fn route_display_label(route: &Route) -> String {
    match route {
        Route::Local => "Local".into(),
        Route::Managed(managed) => format!("Managed SSH · {}", managed.host.host),
        Route::BareSsh(host) => format!("Bare SSH (RO Patch) · {}", host.host),
        #[cfg(feature = "test-support")]
        Route::Fixture { managed, .. } => format!("Fixture · {}", managed.host.host),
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
        let config = cx.global::<Config>().clone();
        let font_size = config.font_size;
        let launch_cwd = cwd.as_ref().and_then(|p| {
            if p.is_file() {
                p.parent().map(PathBuf::from)
            } else {
                Some(p.clone())
            }
        });
        let workbench_cwd = launch_cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir);
        let state_dir =
            lyrel_foundation::core::config::config_dir_path().map(|dir| dir.join("next-terminal"));
        let roaming_workspace_id = workspace
            .to_string()
            .parse::<Uuid>()
            .unwrap_or_else(|_| Uuid::new_v4());
        let route_label = route_display_label(&route);
        let owner_host = route_owner_host(&route);

        let hydrated_layout = if matches!(route, Route::Local)
            && initial_command.is_none()
            && let Some(dir) = state_dir.as_deref()
            && dir.is_dir()
        {
            PushClient::connect(dir)
                .ok()
                .and_then(|mut c| c.workspace_snapshot(roaming_workspace_id).ok())
                .filter(|snap| snap.root.is_some() && !snap.blocks.is_empty())
        } else {
            None
        };

        let roaming = if let Some(existing_layout) = hydrated_layout {
            cx.new(|cx| {
                let mut ws = RoamingWorkspace::new(
                    roaming_workspace_id,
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
            let launch = next_terminal::launch(launch_cwd, shell);
            let terminal =
                cx.new(|cx| NextTerminal::new(route.clone(), launch, None, font_size, window, cx));
            let initial_block_id = Uuid::new_v4();
            cx.new(|cx| {
                let mut ws = RoamingWorkspace::new(
                    roaming_workspace_id,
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
            && let Some(dir) = state_dir
            && dir.is_dir()
        {
            RoamingWorkspace::start_roaming_subscription(
                &roaming,
                dir,
                roaming_workspace_id,
                window,
                cx,
            );
        }

        let host = lyrel_host::local::shared();
        let git_branch = crate::ui::scm::probe_branch(&host, &workbench_cwd);

        // Wire interactive workbench panels backed by `Host` & `lyrel-insights`.
        let roaming_for_files = roaming.clone();
        let file_tree = cx.new(|cx| {
            let mut panel = FileTreePanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_file_handler(Arc::new(move |path, window, cx| {
                roaming_for_files.update(cx, |ws, cx| ws.open_local_path(path, window, cx));
            }));
            panel
        });

        let roaming_for_scm = roaming.clone();
        let scm = cx.new(|cx| {
            let mut panel = ScmPanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_diff_handler(Arc::new(move |path, staged, orig, modif, window, cx| {
                roaming_for_scm.update(cx, |ws, cx| {
                    ws.open_diff_block(path, staged, orig, modif, window, cx);
                });
            }));
            panel
        });

        let roaming_for_search = roaming.clone();
        let search = cx.new(|cx| {
            let mut panel =
                GlobalSearchPanel::new(host.clone(), workbench_cwd.clone(), window, cx);
            panel.set_open_handler(Arc::new(move |path, window, cx| {
                roaming_for_search.update(cx, |ws, cx| ws.open_local_path(path, window, cx));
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

        let roaming_for_browser = roaming.clone();
        let sidebar_browser = cx.new(|cx| {
            let mut view = BrowserView::new(
                FoundationHostId::LOCAL,
                "about:blank".into(),
                Some("Side Panel Browser".into()),
                RouteGuard::Open,
                window,
                cx,
            );
            view.set_share_handler(Arc::new(move |payload, cx| {
                roaming_for_browser.update(cx, |ws, cx| {
                    if let Some(term) = ws.focused_terminal() {
                        term.update(cx, |t, cx| t.send_text(&payload, cx));
                    }
                });
            }));
            view
        });

        let settings = cx.new(|_| SettingsView::new(SettingsSection::General));

        let weak_self = cx.entity().downgrade();
        let palette = cx.new(|cx| {
            let mut p = CommandPalette::new(window, cx);
            p.set_action_handler(Arc::new(move |cmd, window, cx| {
                let _ = weak_self.update(cx, |app, cx| {
                    app.execute_palette_command(cmd, window, cx);
                });
            }));
            p
        });

        let mut pending_open_paths = Vec::new();
        if let Some(path) = cwd
            && path.is_file()
        {
            pending_open_paths.push(path);
        }
        let focus = cx.focus_handle();
        Self {
            focus,
            workspace_id: roaming_workspace_id,
            route_label,
            cwd: workbench_cwd,
            git_branch,
            roaming,
            file_tree,
            scm,
            search,
            sftp,
            ssh_connect,
            insights,
            sidebar_browser,
            settings,
            palette,
            left_tool: None,
            right_tool: None,
            show_settings: false,
            show_palette: false,
            pending_open_paths,
            pending_open_urls: Vec::new(),
            font_size,
        }
    }

    pub fn apply_config(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.font_size = config.font_size;
        self.roaming
            .update(cx, |ws, cx| ws.set_font_size(config.font_size, cx));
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

    pub(crate) fn roaming(&self) -> &Entity<RoamingWorkspace> {
        &self.roaming
    }

    pub(crate) fn toggle_left_tool(&mut self, tool: LeftTool, cx: &mut Context<Self>) {
        self.left_tool = if self.left_tool == Some(tool) {
            None
        } else {
            Some(tool)
        };
        cx.notify();
    }

    pub(crate) fn toggle_right_tool(&mut self, tool: RightTool, cx: &mut Context<Self>) {
        self.right_tool = if self.right_tool == Some(tool) {
            None
        } else {
            Some(tool)
        };
        cx.notify();
    }

    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.show_settings = !self.show_settings;
        if self.show_settings {
            self.show_palette = false;
        }
        cx.notify();
    }

    pub(crate) fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.show_palette = !self.show_palette;
        if self.show_palette {
            self.show_settings = false;
            let summaries = self.roaming.read(cx).block_summaries();
            self.palette
                .update(cx, |p, cx| p.set_open_blocks(summaries, cx));
        }
        cx.notify();
    }

    pub(crate) fn execute_palette_command(
        &mut self,
        command: PaletteCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_palette = false;
        match command {
            PaletteCommand::NewTerminal | PaletteCommand::SplitTerminalHorizontal => {
                self.roaming.update(cx, |ws, cx| {
                    ws.open_new_terminal(WireAxis::Horizontal, window, cx);
                });
            }
            PaletteCommand::SplitTerminalVertical => {
                self.roaming.update(cx, |ws, cx| {
                    ws.open_new_terminal(WireAxis::Vertical, window, cx);
                });
            }
            PaletteCommand::ToggleFileTree => self.toggle_left_tool(LeftTool::Files, cx),
            PaletteCommand::ToggleScm => self.toggle_left_tool(LeftTool::Scm, cx),
            PaletteCommand::ToggleSearch => self.toggle_left_tool(LeftTool::Search, cx),
            PaletteCommand::ToggleSftp => self.toggle_left_tool(LeftTool::Sftp, cx),
            PaletteCommand::OpenSshConnect => self.toggle_left_tool(LeftTool::Ssh, cx),
            PaletteCommand::ToggleBrowser => self.toggle_right_tool(RightTool::Browser, cx),
            PaletteCommand::ToggleInsights => self.toggle_right_tool(RightTool::Insights, cx),
            PaletteCommand::OpenSettings => self.toggle_settings(cx),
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
            PaletteCommand::FocusBlock(block_id) => {
                self.roaming
                    .update(cx, |ws, cx| ws.focus_block(block_id, cx));
            }
        }
        cx.notify();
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
                    .child(format!("Plugin {plugin_id}:{panel_id} quarantined: {reason}"))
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

    fn render_shell_region(
        &self,
        region_id: ShellRegionId,
        layout: &ShellLayout,
        budget: &mut FrameBudget,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let region = layout.region(region_id);
        if !region.visible {
            return None;
        }
        let theme = cx.theme();
        let plugin_cards = self.render_plugin_slots(region_id, region, budget, cx);

        match region_id {
            ShellRegionId::Titlebar => {
                let blocks = self.roaming.read(cx).block_summaries();
                let mut tabs = div().flex().flex_row().items_center().gap_1().overflow_hidden();
                for (block_id, label, focused) in blocks {
                    tabs = tabs.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "tab-{block_id}"
                            ))))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if focused {
                                theme.background
                            } else {
                                theme.secondary
                            })
                            .border_1()
                            .border_color(if focused { theme.ring } else { theme.border })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.roaming
                                        .update(cx, |ws, cx| ws.focus_block(block_id, cx));
                                }),
                            )
                            .child(label)
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "tab-close-{block_id}"
                                    ))))
                                    .px_1()
                                    .text_color(theme.muted_foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.roaming
                                                .update(cx, |ws, cx| ws.close_block(block_id, cx));
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("×"),
                            ),
                    );
                }

                let tool_btn = |id: &'static str, label: &'static str, active: bool| {
                    div()
                        .id(id)
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(if active {
                            theme.primary
                        } else {
                            theme.background
                        })
                        .text_color(if active {
                            theme.primary_foreground
                        } else {
                            theme.foreground
                        })
                        .child(label)
                };

                let controls = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tool_btn("tb-new-term", "+Term", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.roaming.update(cx, |ws, cx| {
                                ws.open_new_terminal(WireAxis::Horizontal, window, cx);
                            });
                        }),
                    ))
                    .child(
                        tool_btn("tb-files", "Files", self.left_tool == Some(LeftTool::Files))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_left_tool(LeftTool::Files, cx);
                                }),
                            ),
                    )
                    .child(
                        tool_btn("tb-scm", "Git", self.left_tool == Some(LeftTool::Scm))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_left_tool(LeftTool::Scm, cx);
                                }),
                            ),
                    )
                    .child(
                        tool_btn(
                            "tb-search",
                            "Search",
                            self.left_tool == Some(LeftTool::Search),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_left_tool(LeftTool::Search, cx);
                            }),
                        ),
                    )
                    .child(
                        tool_btn("tb-sftp", "SFTP", self.left_tool == Some(LeftTool::Sftp))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_left_tool(LeftTool::Sftp, cx);
                                }),
                            ),
                    )
                    .child(
                        tool_btn("tb-ssh", "SSH", self.left_tool == Some(LeftTool::Ssh))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_left_tool(LeftTool::Ssh, cx);
                                }),
                            ),
                    )
                    .child(
                        tool_btn(
                            "tb-browser",
                            "Browser",
                            self.right_tool == Some(RightTool::Browser),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_right_tool(RightTool::Browser, cx);
                            }),
                        ),
                    )
                    .child(
                        tool_btn(
                            "tb-insights",
                            "Insights",
                            self.right_tool == Some(RightTool::Insights),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_right_tool(RightTool::Insights, cx);
                            }),
                        ),
                    )
                    .child(tool_btn("tb-palette", "⌘P", self.show_palette).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.toggle_palette(cx)),
                    ))
                    .child(
                        tool_btn("tb-settings", "Settings", self.show_settings).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| this.toggle_settings(cx)),
                        ),
                    );

                let mut bar = div()
                    .id("shell-region-titlebar")
                    .w_full()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(format!(
                                        "Lyrel Next · ws {}",
                                        &self.workspace_id.to_string()[..8]
                                    )),
                            )
                            .child(tabs),
                    )
                    .child(controls);
                for card in plugin_cards {
                    bar = bar.child(card);
                }
                Some(bar.into_any_element())
            }
            ShellRegionId::Sidebar => {
                if self.left_tool.is_none() && plugin_cards.is_empty() {
                    return None;
                }
                let width = apply_region_size_width(region.size.as_ref(), 260.0);
                let mut panel = div()
                    .id("shell-region-sidebar")
                    .w(px(width))
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .flex()
                    .flex_col();
                if let Some(tool) = self.left_tool {
                    let tool_el: AnyElement = match tool {
                        LeftTool::Files => self.file_tree.clone().into_any_element(),
                        LeftTool::Scm => self.scm.clone().into_any_element(),
                        LeftTool::Search => self.search.clone().into_any_element(),
                        LeftTool::Sftp => self.sftp.clone().into_any_element(),
                        LeftTool::Ssh => self.ssh_connect.clone().into_any_element(),
                    };
                    panel = panel.child(div().flex_1().min_h_0().child(tool_el));
                }
                for card in plugin_cards {
                    panel = panel.child(card);
                }
                Some(panel.into_any_element())
            }
            ShellRegionId::Canvas => {
                let mut center = div()
                    .id("shell-region-canvas")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(if self.show_settings {
                        self.settings.clone().into_any_element()
                    } else {
                        self.roaming.clone().into_any_element()
                    }));
                if self.show_palette {
                    center = center.child(
                        div()
                            .absolute()
                            .top(px(24.0))
                            .left(px(24.0))
                            .child(self.palette.clone()),
                    );
                }
                for card in plugin_cards {
                    center = center.child(card);
                }
                Some(center.into_any_element())
            }
            ShellRegionId::RightPanel => {
                if self.right_tool.is_none() && plugin_cards.is_empty() {
                    return None;
                }
                let width = apply_region_size_width(region.size.as_ref(), 320.0);
                let mut panel = div()
                    .id("shell-region-right-panel")
                    .w(px(width))
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .flex()
                    .flex_col();
                if let Some(tool) = self.right_tool {
                    let tool_el: AnyElement = match tool {
                        RightTool::Insights => self.insights.clone().into_any_element(),
                        RightTool::Browser => self.sidebar_browser.clone().into_any_element(),
                    };
                    panel = panel.child(div().flex_1().min_h_0().child(tool_el));
                }
                for card in plugin_cards {
                    panel = panel.child(card);
                }
                Some(panel.into_any_element())
            }
            ShellRegionId::Statusbar => {
                let (block_count, dirty_drafts, term_dims) = {
                    let ws = self.roaming.read(cx);
                    let dims = ws.focused_terminal().map(|t| {
                        let s = t.read(cx).size();
                        format!("{}×{}", s.cols, s.rows)
                    });
                    (ws.views().len(), ws.local().dirty_draft_count(), dims)
                };
                let caffeine_label = cx
                    .try_global::<CaffeineState>()
                    .map_or(CaffeineMode::Off.label(), |c| c.mode().label());
                let tray_badge = cx
                    .try_global::<TrayState>()
                    .filter(|t| t.is_enabled())
                    .map(|t| format!("Tray({})", t.unread_count()))
                    .unwrap_or_default();
                let branch_tag = self
                    .git_branch
                    .as_deref()
                    .map(|b| format!(" · ⎇ {b}"))
                    .unwrap_or_default();
                let dims_tag = term_dims
                    .as_deref()
                    .map(|d| format!(" · {d}"))
                    .unwrap_or_default();

                let mut bar = div()
                    .id("shell-region-statusbar")
                    .w_full()
                    .px_3()
                    .py_0p5()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{}{} · blocks: {block_count} · drafts: {dirty_drafts}{dims_tag}",
                        self.route_label, branch_tag
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("status-caffeine")
                                    .px_1p5()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_, _, _, cx| {
                                            if cx.has_global::<CaffeineState>() {
                                                cx.update_global::<CaffeineState, _>(|c, _| {
                                                    c.cycle(false);
                                                });
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child(caffeine_label),
                            )
                            .child(format!(
                                "layout: {}{}{}",
                                layout.name,
                                if tray_badge.is_empty() { "" } else { " · " },
                                tray_badge
                            )),
                    );
                for card in plugin_cards {
                    bar = bar.child(card);
                }
                Some(bar.into_any_element())
            }
        }
    }
}

impl Focusable for LyrelApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LyrelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.pending_open_paths.is_empty() {
            let paths = std::mem::take(&mut self.pending_open_paths);
            self.roaming.update(cx, |ws, cx| {
                for path in paths {
                    ws.open_local_path(path, window, cx);
                }
            });
        }
        if !self.pending_open_urls.is_empty() {
            let urls = std::mem::take(&mut self.pending_open_urls);
            self.roaming.update(cx, |ws, cx| {
                for (url, title) in urls {
                    ws.open_webview_url(url, title, window, cx);
                }
            });
        }

        let (layout, safe_mode) = cx.try_global::<ShellLayoutRuntime>().map_or_else(
            || (ShellLayout::builtin_default(), false),
            |rt| (rt.active_layout().clone(), rt.is_safe_mode()),
        );
        let mut frame_budget = FrameBudget::default();
        let theme = cx.theme();

        let mut root = div()
            .id("lyrel-next-window")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(self.font_size))
            .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                let m = &event.keystroke.modifiers;
                let primary = m.control || m.platform;
                if primary && m.shift && event.keystroke.key.eq_ignore_ascii_case("p") {
                    this.toggle_palette(cx);
                    cx.stop_propagation();
                } else if primary && !m.shift && event.keystroke.key == "," {
                    this.toggle_settings(cx);
                    cx.stop_propagation();
                }
            }));

        if safe_mode {
            root = root.child(
                div()
                    .id("shell-safe-mode-banner")
                    .w_full()
                    .px_3()
                    .py_1()
                    .bg(theme.warning)
                    .text_color(theme.warning_foreground)
                    .text_xs()
                    .child(
                        "Safe Mode active (builtin default layout; user plugins skipped; user config untouched)",
                    ),
            );
        }

        if let Some(titlebar) =
            self.render_shell_region(ShellRegionId::Titlebar, &layout, &mut frame_budget, cx)
        {
            root = root.child(titlebar);
        }

        let mut band = div().flex_1().min_h_0().w_full().flex().flex_row();
        for region_id in layout.workspace_region_order() {
            if let Some(el) = self.render_shell_region(region_id, &layout, &mut frame_budget, cx) {
                band = band.child(el);
            }
        }
        root = root.child(band);

        if let Some(statusbar) =
            self.render_shell_region(ShellRegionId::Statusbar, &layout, &mut frame_budget, cx)
        {
            root = root.child(statusbar);
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn lyrel_app_mounts_all_workbench_panels_and_dispatches_palette_commands(
        cx: &mut TestAppContext,
    ) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Config::default());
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
                assert_eq!(this.left_tool, Some(LeftTool::Files));
                this.execute_palette_command(PaletteCommand::ToggleScm, window, cx);
                assert_eq!(this.left_tool, Some(LeftTool::Scm));
                this.execute_palette_command(PaletteCommand::ToggleBrowser, window, cx);
                assert_eq!(this.right_tool, Some(RightTool::Browser));
                this.execute_palette_command(PaletteCommand::ToggleInsights, window, cx);
                assert_eq!(this.right_tool, Some(RightTool::Insights));
                this.execute_palette_command(PaletteCommand::OpenSettings, window, cx);
                assert!(this.show_settings);
                this.execute_palette_command(PaletteCommand::ToggleCaffeine, window, cx);
                assert_eq!(
                    cx.global::<CaffeineState>().mode(),
                    CaffeineMode::AlwaysOn
                );
                assert!(cx.global::<CaffeineState>().is_held());
                cx.update_global::<CaffeineState, _>(|c, _| c.reset());
                this.execute_palette_command(PaletteCommand::NewTerminal, window, cx);
                assert_eq!(this.roaming.read(cx).views().len(), 2);
            });
        });
    }
}

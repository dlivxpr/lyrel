//! 全局状态栏；工作区上下文由窗口投影，时钟独立更新，不触发终端重绘。

use chrono::Timelike as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, button::Button, h_flex};
use gpui_kit::{Anchor, AnyElement, Context, SharedString, Window, div, prelude::*, px, rems};

use crate::ui::app::LyrelApp;
use crate::ui::remote_workspace::RemoteStatus;
use crate::ui::scm::state::RepoKey;
use lyrel_ui_base::actions::{OpenSettings, ToggleSwitcher};
use lyrel_ui_base::i18n::{L10nKey, t};

mod checkout_menu;

pub(crate) struct Clock {
    text: SharedString,
}

impl Clock {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                let now = chrono::Local::now();
                let delay = 60_000
                    - u64::from(now.second()) * 1_000
                    - u64::from(now.nanosecond()) / 1_000_000;
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        let next: SharedString =
                            chrono::Local::now().format("%H:%M").to_string().into();
                        if this.text != next {
                            this.text = next;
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
        Self {
            text: chrono::Local::now().format("%H:%M").to_string().into(),
        }
    }
}

impl Render for Clock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("status-clock")
            .test_support()
            .flex_none()
            .px_2()
            .text_xs()
            // Tabular figures keep the colon and both digit pairs on one grid
            // while the time changes under them; the bar's fixed tools stay
            // visually anchored as the clock ticks.
            .font_features(crate::ui::theme::tabular_figures())
            .text_color(cx.theme().muted_foreground)
            .child(self.text.clone())
    }
}

fn group_line_count(count: u32, sign: char) -> String {
    let mut label = format!("{sign}{count}");
    let start = sign.len_utf8();
    let mut end = label.len();
    while end > start + 3 {
        end -= 3;
        label.insert(end, ',');
    }
    label
}

/// The subtle neutral well that groups one piece of variable context — Host,
/// path, worktree and branch, Git counts, program status. The pill takes the
/// shrink before the fixed right-side tools do, and its own content
/// truncates inside it, so a long path or branch never squeezes the clock,
/// Caffeine, or the bell out of the window. Separators between context
/// groups are gone: the fill alone carries the grouping.
fn context_pill(
    id: &'static str,
    cx: &gpui_kit::App,
) -> impl gpui_kit::ParentElement + gpui_kit::IntoElement + gpui_kit::Styled + use<> {
    div()
        .id(id)
        .test_support()
        .flex_shrink_1()
        .min_w_0()
        .h(rems(1.5))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(rems(0.5))
        .rounded(rems(0.375))
        .bg(cx.theme().muted)
}

impl LyrelApp {
    /// Only content focus changes this choice; opening a status control or a
    /// window overlay must not silently switch a docked editor back to a shell.
    pub(crate) fn watch_document_status_focus(
        &self,
        handle: &gpui_kit::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.on_focus_in(handle, window, |this, _, cx| {
            if let Some(tab) = this.tabs.get(this.tabs.active_index()) {
                this.status_document_focus = Some((tab.id(), true));
                cx.notify();
            }
        })
        .detach();
    }

    pub(crate) fn status_document_context(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<crate::ui::tab::OverlayTop> {
        let front = self.document_front()?;
        if self.document_dock_px(window, cx).is_none() {
            return Some(front);
        }
        let tab = self.tabs.get(self.tabs.active_index())?;
        if tab
            .pane
            .leaves()
            .iter()
            .any(|leaf| leaf.contains_focused(window, cx))
        {
            return None;
        }
        let document = self.editor_panel_has_focus(window, cx)
            || tab
                .diff_overlay
                .as_ref()
                .is_some_and(|diff| diff.focus_handle.contains_focused(window, cx))
            || tab
                .github_detail
                .as_ref()
                .is_some_and(|doc| doc.focus_handle.contains_focused(window, cx))
            || self
                .status_document_focus
                .filter(|(id, _)| *id == tab.id())
                .is_none_or(|(_, document)| document);
        document.then_some(front)
    }

    pub(crate) fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let toolbar = cx.global::<lyrel_ui_base::config::Config>().toolbar;
        let document_context = self.status_document_context(window, cx);
        let document = document_context.is_some();
        let location = match document_context {
            Some(crate::ui::tab::OverlayTop::Code) => self.editor_active_location(cx),
            Some(crate::ui::tab::OverlayTop::Diff) => self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.diff_overlay.as_ref())
                .map(|diff| (diff.host_id, diff.cwd.as_path())),
            Some(crate::ui::tab::OverlayTop::Github) => self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.github_detail.as_ref())
                .map(|doc| (doc.host_id, doc.cwd.as_path())),
            Some(crate::ui::tab::OverlayTop::Browser) | None => None,
        };
        let host = location.map_or_else(
            || self.remote_machine_label(cx),
            |(id, _)| {
                if id.is_local() {
                    return t(L10nKey::RemoteThisComputer).to_string();
                }
                lyrel_ui_base::session::WorkspaceStore::all(cx)
                    .views
                    .iter()
                    .filter_map(|workspace| workspace.host.as_ref())
                    .find(|host| host.host_id() == id)
                    .map(|host| crate::ui::desktop_lookups::route_label(cx, host))
                    .or_else(|| {
                        self.host_snapshots
                            .get(&id)
                            .map(|snapshot| snapshot.target.to_string())
                    })
                    .unwrap_or_else(|| {
                        lyrel_ui_base::i18n::t_fmt(
                            L10nKey::StatusRemoteHost,
                            &[("id", &format!("{:016x}", id.0))],
                        )
                    })
            },
        );
        let document_host = location.map(|(id, _)| id);
        let path = if document {
            location.map(|(host, path)| {
                if host.is_local() {
                    lyrel_ui_base::path_display::native_separators(path)
                        .display()
                        .to_string()
                } else {
                    path.display().to_string()
                }
            })
        } else {
            self.context_cwd_text(window, cx)
        };
        // The Git context reads the Context Pane — the last valid terminal
        // pane of the active Workspace — like every other surface that names
        // a repository (#349). A document, a menu or the panel holding focus
        // must not hand the subject back to the tab's first leaf.
        let leaf = self.context_pane(window, cx);
        let checkout = leaf.as_ref().and_then(|leaf| {
            let pane = leaf.read(cx);
            let cwd = pane.git_status_cwd()?;
            let root = lyrel_ui_base::scm_snapshot::repo_root_for(cx, pane.host_id(), cwd)?;
            Some((
                RepoKey {
                    host: pane.host_id(),
                    root,
                },
                pane.git_status(cx)?,
            ))
        });
        let checkout = checkout.filter(|_| toolbar.git);
        let path = path.filter(|_| toolbar.path && (document || checkout.is_none()));
        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let added_ink = cx.theme().success;
        let removed_ink = cx.theme().danger;
        let program = (toolbar.running && !document)
            .then(|| {
                leaf.as_ref().and_then(|leaf| {
                    leaf.read(cx).with_program_status(|status| {
                        status.representative().map(|record| {
                            context_pill("status-program-pill", cx)
                                .child(crate::ui::program_status::current_status(record, cx))
                        })
                    })
                })
            })
            .flatten();
        let context = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .when(toolbar.host, |row| {
                row.child(self.render_status_host_pill(host, document_host, cx))
            })
            .when_some(path, |row, path| {
                let copied = path.clone();
                row.child(
                    context_pill("status-path-pill", cx).max_w(rems(26.)).child(
                        Button::new("status-path")
                            .ghost()
                            .xsmall()
                            .flex_shrink_1()
                            .min_w(rems(1.5))
                            .label(path.clone())
                            .tooltip(path)
                            .accessibility_label(t(if document {
                                L10nKey::FileTreeContextCopyPath
                            } else {
                                L10nKey::CmdCopyWorkingDirectory
                            }))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                    copied.clone(),
                                ));
                            }),
                    ),
                )
            })
            .when_some(checkout, |row, (repo, git)| {
                let root = &repo.root;
                let name = root
                    .file_name()
                    .unwrap_or(root.as_os_str())
                    .to_string_lossy();
                let label = format!("{name} / {}", git.branch);
                let branch: gpui_kit::SharedString = git.branch.into();
                let tooltip = format!(
                    "{}\n{label}\n{}",
                    t(L10nKey::StatusGitWorktree),
                    root.display()
                );
                let checkout_button = Button::new("status-git-branch")
                    .ghost()
                    .xsmall()
                    .flex_shrink_1()
                    .min_w_0()
                    .icon(Icon::empty().path("icons/folder.svg").text_color(muted))
                    .accessibility_label(label)
                    .tooltip(tooltip)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .text_color(foreground)
                            .child(div().min_w_0().truncate().child(name.into_owned()))
                            .child(div().flex_none().text_color(muted).child("/"))
                            .child(div().min_w_0().truncate().child(branch.clone())),
                    );
                let row = row.child(context_pill("status-git-pill", cx).max_w(rems(22.)).child(
                    self.status_checkout_trigger(checkout_button, repo, branch, window, cx),
                ));
                if git.added == 0 && git.removed == 0 {
                    return row;
                }
                // The separate action inspects changes without navigating. It
                // is its own pill — no hairline separators remain around it.
                let added = group_line_count(git.added, '+');
                let removed = group_line_count(git.removed, '−');
                row.child(
                    context_pill("status-git-counts-pill", cx)
                        .flex_none()
                        .child(
                            Button::new("status-git-counts")
                                .ghost()
                                .xsmall()
                                .flex_none()
                                .accessibility_label(format!("{added} {removed}"))
                                .tooltip(t(L10nKey::PanelScmTitle))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(div().text_color(added_ink).child(added))
                                        .child(div().text_color(removed_ink).child(removed)),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_right_panel_tab(
                                        lyrel_core::core::config::RightPanelTab::Scm,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
            });
        h_flex()
            .id("workbench-status")
            .test_support()
            .flex_none()
            .w_full()
            .h(rems(lyrel_ui_base::display::GLOBAL_STATUS_BAR_HEIGHT_REM))
            .px(rems(0.75))
            .items_center()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(crate::ui::theme::workspace_surface_color(cx))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when(toolbar.settings, |row| {
                row.child(
                    Button::new("status-settings")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/settings/general.svg"))
                        .accessibility_label(t(L10nKey::CmdSettings))
                        .tooltip(t(L10nKey::CmdSettings))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenSettings), cx)
                        }),
                )
            })
            .child(context)
            .children(program)
            // Document state lives in the editor panel's own bottom bar now;
            // the global bar only carries window context, and host CPU/RAM
            // moved to the title bar (#373). The fixed tools sit as plain,
            // separated ghost controls — no permanent pill fills.
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .when(toolbar.caffeine, |row| {
                        row.child(self.render_caffeine(window, cx))
                    })
                    .when(toolbar.clock, |row| row.child(self.status_clock.clone()))
                    .when(toolbar.notifications, |row| {
                        row.child(self.notification_bell.clone())
                    }),
            )
            .into_any_element()
    }

    fn render_status_host_pill(
        &self,
        host: String,
        document_host: Option<lyrel_ui_base::host_ops::HostId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let window_remote = lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, self.workspace);
        let is_remote_subject = match document_host {
            Some(id) => !id.is_local() && window_remote.as_ref().is_some_and(|r| r.host_id() == id),
            None => window_remote.is_some(),
        };
        let Some(remote) = window_remote.filter(|_| is_remote_subject) else {
            return context_pill("status-host-pill", cx)
                .max_w(rems(10.))
                .child(
                    Button::new("status-host")
                        .ghost()
                        .xsmall()
                        // Button defaults to shrink=0; instance styles
                        // are applied last, and its native label already
                        // owns ellipsis.
                        .flex_shrink_1()
                        .min_w(rems(1.5))
                        .label(host.clone())
                        .tooltip(host)
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleSwitcher), cx)
                        }),
                )
                .into_any_element();
        };

        let status = self.remote_status(cx).unwrap_or(RemoteStatus::Disconnected);
        let rtt = (matches!(status, RemoteStatus::Attached)
            && self.right_panel.link_host == Some(remote.host_id()))
        .then_some(self.right_panel.link_rtt)
        .flatten();
        let rtt_text = rtt.map(crate::ui::right_panel::format_rtt);

        let theme = cx.theme();
        let (dot_color, health_label) = match &status {
            RemoteStatus::Attached
                if rtt.is_some_and(|d| d >= std::time::Duration::from_millis(300)) =>
            {
                (theme.warning, t(L10nKey::StatusRemoteDegraded))
            }
            RemoteStatus::Attached => (theme.success, t(L10nKey::StatusRemoteConnected)),
            RemoteStatus::Connecting
            | RemoteStatus::Reconnecting { .. }
            | RemoteStatus::Preempted { .. } => (theme.warning, t(L10nKey::StatusRemoteDegraded)),
            RemoteStatus::Disconnected => {
                (theme.muted_foreground, t(L10nKey::StatusRemoteDisconnected))
            }
            RemoteStatus::Failed(_) | RemoteStatus::ServerMismatch(_) | RemoteStatus::RouteLost => {
                (theme.danger, t(L10nKey::StatusRemoteDisconnected))
            }
        };

        let summary_line = match &rtt_text {
            Some(rtt_str) => format!("{host} · {health_label} · {rtt_str}"),
            None => format!("{host} · {health_label}"),
        };

        let app = cx.entity().downgrade();
        let target = remote.target;
        let host_label = host.clone();
        let menu_status = status;
        let menu_summary = summary_line.clone();
        let mut actions_btn = Button::new("status-host-actions")
            .ghost()
            .xsmall()
            .flex_none()
            .accessibility_label(menu_summary.clone())
            .tooltip(menu_summary.clone());
        if let Some(rtt_str) = &rtt_text {
            actions_btn = actions_btn.label(rtt_str.clone());
        } else {
            actions_btn = actions_btn.icon(
                Icon::new(gpui_kit::component::IconName::ChevronDown)
                    .size(px(11.))
                    .text_color(theme.muted_foreground),
            );
        }
        let actions_trigger =
            actions_btn.dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _window, _cx| {
                let mut menu = menu
                    .item(PopupMenuItem::label(menu_summary.clone()))
                    .item(PopupMenuItem::new(t(L10nKey::CmdSwitchWorkspace)).on_click(
                        |_, window, cx| {
                            window.dispatch_action(Box::new(ToggleSwitcher), cx);
                        },
                    ))
                    .separator();

                let engaged = matches!(
                    menu_status,
                    RemoteStatus::Attached
                        | RemoteStatus::Connecting
                        | RemoteStatus::Reconnecting { .. }
                );
                if matches!(menu_status, RemoteStatus::RouteLost) {
                    let app_cfg = app.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t(L10nKey::RemoteActionConfigureHosts)).on_click(
                            move |_, window, cx| {
                                let _ = app_cfg.update(cx, |this, cx| {
                                    this.open_settings_then(window, cx, |this, window, cx| {
                                        this.navigate_settings(
                                            crate::ui::settings::SettingsSection::Ssh,
                                            None,
                                            window,
                                            cx,
                                        );
                                    });
                                });
                            },
                        ),
                    );
                } else if engaged {
                    let app_disc = app.clone();
                    let target_disc = target.clone();
                    menu = menu.item(PopupMenuItem::new(t(L10nKey::SwitcherDisconnect)).on_click(
                        move |_, _window, cx| {
                            let _ = app_disc.update(cx, |this, cx| {
                                this.switcher_disconnect(&target_disc, cx);
                            });
                        },
                    ));
                } else {
                    let app_conn = app.clone();
                    let action_label = menu_status
                        .action_label()
                        .unwrap_or_else(|| t(L10nKey::RemoteActionConnect));
                    menu = menu.item(PopupMenuItem::new(action_label).on_click(
                        move |_, _window, cx| {
                            let _ = app_conn.update(cx, |this, cx| {
                                this.remote_retry(cx);
                            });
                        },
                    ));
                }

                if target.hosts_our_server() {
                    let app_restart = app.clone();
                    let target_restart = target.clone();
                    let label_restart = host_label.clone();
                    let app_update = app.clone();
                    let target_update = target.clone();
                    let label_update = host_label.clone();
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new(t(L10nKey::AppMenuRestartServer)).on_click(
                                move |_, window, cx| {
                                    let _ = app_restart.update(cx, |this, cx| {
                                        this.confirm_restart_remote_server(
                                            target_restart.clone(),
                                            label_restart.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ),
                        )
                        .item(
                            PopupMenuItem::new(t(L10nKey::AppMenuUpdateServer)).on_click(
                                move |_, window, cx| {
                                    let _ = app_update.update(cx, |this, cx| {
                                        this.confirm_update_remote_server(
                                            target_update.clone(),
                                            label_update.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ),
                        );
                }

                if let Some(form_label) = crate::ui::switcher::host_form_label(&target) {
                    let app_edit = app.clone();
                    let target_edit = target.clone();
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new(form_label).on_click(move |_, window, cx| {
                                let _ = app_edit.update(cx, |this, cx| {
                                    this.edit_ssh_host_of_target(&target_edit, window, cx);
                                });
                            }),
                        );
                }

                menu
            });

        let max_w = if rtt_text.is_some() {
            rems(14.)
        } else {
            rems(11.)
        };
        context_pill("status-host-pill", cx)
            .max_w(max_w)
            .child(
                div()
                    .id("status-host-dot")
                    .aria_label(health_label)
                    .test_support()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(dot_color),
            )
            .child(
                Button::new("status-host")
                    .ghost()
                    .xsmall()
                    .flex_shrink_1()
                    .min_w(rems(1.5))
                    .label(host)
                    .tooltip(summary_line)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSwitcher), cx)),
            )
            .child(actions_trigger)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::app::test_window::harness_with_pane;
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{TestAppContext, VisualTestContext, px, size};
    use lyrel_ui_base::actions::{EditorNewFile, ToggleCodePanel, ToggleDocumentFill};
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::i18n::L10nKey;
    use lyrel_ui_base::i18n::t;

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        cx.run_until_parked();
    }

    fn settle_slide(cx: &mut VisualTestContext) {
        settle(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(
                crate::ui::panel_slide::PANEL_SLIDE_MS + 40,
            ));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
        cx.run_until_parked();
    }

    fn assert_global_controls_in_bounds(window: &gpui_kit::Window) {
        let bar = window.find("workbench-status").bounds();
        assert!(bar.right() <= window.viewport_size().width);
        for id in ["status-settings", "status-clock", "status-notifications"] {
            let control = window.find(id);
            let bounds = control.bounds();
            assert!(control.visible(), "{id} must remain visible");
            assert!(
                bounds.size.width >= window.rem_size() * 1.25,
                "{id} must retain its standard compact target width"
            );
            assert!(
                bounds.left() >= bar.left() && bounds.right() <= bar.right(),
                "{id} must remain horizontally inside the status bar"
            );
            assert!(
                bounds.top() >= bar.top() && bounds.bottom() <= bar.bottom(),
                "{id} must remain vertically inside the status bar"
            );
        }
    }

    #[gpui_kit::test]
    fn long_host_and_cjk_path_yield_to_global_controls_at_narrow_zoom(cx: &mut TestAppContext) {
        use lyrel_ui_base::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let hostname = "构建主机很长的机器名称-build-host.example.internal";
        let path =
            "/srv/项目目录/具有很长名称的工作区/多语言测试与生产环境/源码目录/工作台状态栏回归";
        let remote = WindowView::on_remote(RemoteRef::new(
            RemoteTarget::direct("developer", hostname, 22),
            WorkspaceId::new(),
        ));
        app.update_in(&mut vcx, |app, _, cx| {
            app.workspace = remote.id;
            let mut views = WorkspaceStore::all(cx).clone();
            views.views.push(remote);
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: views.views,
                    active: None,
                },
            );
            let workspace = app.window_workspace(cx);
            app.tabs[app.tabs.active_index()].pane.terminals()[0].update(cx, |pane, _| {
                pane.set_workspace(workspace);
                pane.terminal.seed_cwd(Some(path.into()));
            });
            app.sidebar_collapsed = true;
            app.right_panel_visible = false;
            cx.notify();
        });
        let mut wide_path = None;
        for (width, font) in [(1440., 16.), (1440., 24.), (720., 20.), (720., 24.)] {
            vcx.simulate_resize(size(px(width), px(720.)));
            app.update_in(&mut vcx, |_, _, cx| {
                cx.global_mut::<Config>().ui_font_size = font;
                gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(font));
                cx.notify();
            });
            settle(&mut vcx);
            vcx.update(|window, cx| {
                assert_global_controls_in_bounds(window);
                let clock = window.find("status-clock").bounds();
                assert!(
                    window.try_find("status-host-metrics").is_none(),
                    "host metrics moved to the title bar (#373)"
                );
                let host = window.find("status-host");
                assert!(host.label().unwrap().contains(hostname));
                assert!(host.visible());
                let path_bounds = window.find("status-path").bounds();
                assert!(path_bounds.left() >= host.bounds().right());
                assert!(path_bounds.right() <= clock.left());
                assert!(path_bounds.size.width >= window.rem_size() * 1.25);
                if font == 24. {
                    if width == 1440. {
                        wide_path = Some(path_bounds.size.width);
                    } else {
                        assert!(
                            path_bounds.size.width < wide_path.unwrap(),
                            "the path must truncate before global controls leave the window"
                        );
                    }
                }
                window.click("status-path", cx);
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some(path)
                );
                window.click("status-host", cx);
            });
            settle(&mut vcx);
            assert!(app.read_with(&vcx, |app, _| app.switcher.is_some()));
            vcx.simulate_keystrokes("escape");
            settle(&mut vcx);
            vcx.update(|window, cx| window.click("status-notifications", cx));
            settle(&mut vcx);
            vcx.update(|window, _| assert!(window.find("notification-inbox").visible()));
            vcx.simulate_keystrokes("escape");
            settle(&mut vcx);
            vcx.update(|window, cx| window.click("status-settings", cx));
            settle(&mut vcx);
            assert!(app.read_with(&vcx, |app, _| app.settings.is_some()));
            vcx.simulate_keystrokes("escape");
            settle(&mut vcx);
        }
    }

    #[gpui_kit::test]
    fn settings_remains_reachable_below_terminal_and_filled_document(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        for (width, font) in [(1440., 16.), (720., 20.), (720., 24.)] {
            vcx.simulate_resize(size(px(width), px(720.)));
            app.update_in(&mut vcx, |app, _, cx| {
                cx.global_mut::<Config>().ui_font_size = font;
                gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(font));
                app.sidebar_collapsed = true;
                app.right_panel_visible = false;
                cx.notify();
            });
            for filled in [false, true] {
                if filled {
                    vcx.dispatch_action(EditorNewFile);
                    vcx.dispatch_action(ToggleDocumentFill);
                    settle_slide(&mut vcx);
                } else {
                    settle(&mut vcx);
                }
                if !filled {
                    app.read_with(&vcx, |app, cx| {
                        let pane = app.tabs[app.tabs.active_index()].pane.terminals()[0].read(cx);
                        assert!(pane.terminal.term.lock().screen_lines() >= 24,
                            "the terminal must use the content height, not collapse to its intrinsic size");
                    });
                }
                let line_ending = vcx.update(|window, cx| {
                    let status = window.find("workbench-status").bounds();
                    let content = window.find("workbench-content").bounds();
                    assert_global_controls_in_bounds(window);
                    let mut line_ending = None;
                    if filled && width == 720. {
                        let local = window.find("code-status-bar").bounds();
                        let document = window.find("document-status").bounds();
                        assert!(
                            local.contains(&document.center()),
                            "document status must sit inside the editor's local bar"
                        );
                        assert!(
                            local.bottom() <= status.top(),
                            "the local bar must sit above the global status bar"
                        );
                        assert!(document.right() <= local.right());
                        // At the largest UI scale the local bar's items
                        // overflow; scroll its own strip to reach the tail.
                        window.scroll(
                            "document-status",
                            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(-4000.), px(0.))),
                            cx,
                        );
                        let eol = window.find("status-eol");
                        assert!(eol.visible());
                        assert!(eol.bounds().right() <= local.right());
                        assert_global_controls_in_bounds(window);
                        let label = eol.label().unwrap().to_owned();
                        window.click("status-eol", cx);
                        line_ending = Some(label);
                    }
                    assert!(content.bottom() <= status.top());
                    assert!(status.bottom() <= window.viewport_size().height);
                    assert!(window.find("status-settings").visible());
                    line_ending
                });
                if let Some(label) = line_ending {
                    // The editor's click notifies the window through a GPUI event
                    // after the input callback returns.
                    settle(&mut vcx);
                    vcx.update(|window, _| {
                        assert_ne!(window.find("status-eol").label(), Some(label.as_str()));
                    });
                }
                vcx.update(|window, cx| window.click("status-settings", cx));
                settle(&mut vcx);
                assert!(app.read_with(&vcx, |app, _| app.settings.is_some()));
                vcx.simulate_keystrokes("escape");
                settle(&mut vcx);
                assert!(app.read_with(&vcx, |app, _| app.settings.is_none()));
                if filled {
                    vcx.dispatch_action(ToggleCodePanel);
                    settle(&mut vcx);
                }
            }
        }
    }

    #[gpui_kit::test]
    fn markdown_status_belongs_to_the_document_panel(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("status.md");
        std::fs::write(&path, "# Status\n").unwrap();
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_file_in_editor(&path, window, cx)
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while app.read_with(&vcx, |app, cx| !app.markdown_document_active(cx)) {
            assert!(
                std::time::Instant::now() < deadline,
                "Markdown fixture loads"
            );
            settle(&mut vcx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        settle(&mut vcx);
        vcx.update(|window, _| {
            let document = window.find("document-status").bounds();
            let local = window.find("markdown-status-bar").bounds();
            let global = window.find("workbench-status").bounds();
            assert!(
                local.contains(&document.center()),
                "Markdown status must be inside its editor panel: document={document:?}, local={local:?}"
            );
            assert!(
                document.bottom() <= global.top(),
                "Markdown status sits above, not inside, the global status bar"
            );
        });
    }

    #[gpui_kit::test]
    fn status_git_and_info_follow_the_context_pane(cx: &mut TestAppContext) {
        use crate::ui::app::{LyrelApp, test_window::harness};
        use crate::ui::pane::{Pane, PaneSlot};
        use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
        use lyrel_core::core::config::MotionPreference;
        use crate::legacy_terminal::view::quiet_test_pane;
        use lyrel_ui_base::actions::{FocusRightPanelNavigation, ShowRightPanelInfo};
        use lyrel_ui_base::host_ops::HostId;

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cfg.motion_preference = MotionPreference::Reduce;
            cx.set_global(cfg);
        });
        let (left, right, _streams) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(1, window, cx);
            let (right, right_stream) = quiet_test_pane(2, window, cx);
            LyrelApp::watch_terminal(&left, window, cx);
            LyrelApp::watch_terminal(&right, window, cx);
            app.tabs.push(crate::ui::tab::Tab::new(Pane::split_node(
                gpui_kit::Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left.clone())),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            )));
            app.tabs.select(0);
            // Two panes in two repositories: the cache knows each cwd's root
            // and branch, the way the tab badge probe would have reported it.
            for (view, cwd, branch) in [
                (&left, "/repo-left", "ctx-left"),
                (&right, "/repo-right", "ctx-right"),
            ] {
                let cwd = std::path::PathBuf::from(cwd);
                let root = cwd.clone();
                let home = cwd.clone();
                view.update(cx, |view, _| {
                    view.set_git_status_cwd_for_test(Some(cwd.clone()));
                    view.terminal.seed_cwd(Some(cwd.clone()));
                });
                cx.default_global::<GitStatusCache>().finish_probe(
                    HostId::LOCAL,
                    &cwd,
                    Some(RepoSnapshot {
                        root,
                        home,
                        branch: branch.into(),
                        counts: Some((0, 0)),
                    }),
                );
            }
            cx.notify();
            (left, right, (left_stream, right_stream))
        });
        vcx.background_executor.run_until_parked();

        let branch_text = |vcx: &mut VisualTestContext| -> Option<String> {
            vcx.update(|window, _| {
                window
                    .try_find("status-git-branch")
                    .filter(|element| element.visible())
                    .and_then(|element| element.label().map(str::to_owned))
            })
        };
        let info_cwd_shows = |vcx: &mut VisualTestContext, cwd: &str| -> bool {
            vcx.update(|window, _| {
                window
                    .try_find("panel-info-row-0")
                    .filter(|row| row.visible())
                    .and_then(|row| row.label().map(str::to_owned))
                    .is_some_and(|label| label.contains(cwd.trim_start_matches('/')))
            })
        };

        // Start with the left pane focused; the harness may focus either pane at startup.
        app.update_in(&mut vcx, |_, window, cx| {
            left.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.dispatch_action(ShowRightPanelInfo);
        settle(&mut vcx);
        vcx.update(|window, _| assert!(window.find("workbench-status").visible()));
        assert_eq!(
            branch_text(&mut vcx).as_deref(),
            Some("repo-left / ctx-left")
        );
        assert!(info_cwd_shows(&mut vcx, "/repo-left"));

        // Focusing a different terminal pane moves the bottom Git indicator
        // and the Info session together.
        app.update_in(&mut vcx, |_, window, cx| {
            right.read(cx).focus_handle.clone().focus(window, cx);
        });
        settle(&mut vcx);
        assert_eq!(
            branch_text(&mut vcx).as_deref(),
            Some("repo-right / ctx-right")
        );
        assert!(info_cwd_shows(&mut vcx, "/repo-right"));

        // Moving focus into the panel does not change which pane supplies the
        // data: the indicator stays on the last focused pane, not the tab's
        // first leaf. The panel's tab list settles its roving stop over a few
        // frames, the way the navigation consumer test settles it.
        vcx.dispatch_action(FocusRightPanelNavigation);
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
        }
        vcx.run_until_parked();
        vcx.update(|window, _| {
            assert_eq!(
                window.find("tool-tab-info").focused(),
                Some(true),
                "the panel's tab list must own keyboard focus for this check"
            );
        });
        assert_eq!(
            branch_text(&mut vcx).as_deref(),
            Some("repo-right / ctx-right")
        );
        assert!(info_cwd_shows(&mut vcx, "/repo-right"));

        // Opening a document changes its status controls, not the Git subject.
        vcx.dispatch_action(EditorNewFile);
        settle(&mut vcx);
        assert!(app.read_with(&vcx, |app, cx| app.active_buffer(cx).is_some()));
        assert_eq!(
            branch_text(&mut vcx).as_deref(),
            Some("repo-right / ctx-right")
        );

        // Back in the terminal, then on to the other pane.
        vcx.simulate_keystrokes("escape");
        settle(&mut vcx);
        app.update_in(&mut vcx, |_, window, cx| {
            left.read(cx).focus_handle.clone().focus(window, cx);
        });
        settle(&mut vcx);
        assert_eq!(
            branch_text(&mut vcx).as_deref(),
            Some("repo-left / ctx-left")
        );
        assert!(info_cwd_shows(&mut vcx, "/repo-left"));
    }

    #[gpui_kit::test]
    fn status_git_counts_open_changes_and_the_branch_menu_offers_worktrees(
        cx: &mut TestAppContext,
    ) {
        use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
        use lyrel_ui_base::host_ops::HostId;

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let pane = app.read_with(&vcx, |app, _| {
            app.tabs[0]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("test pane")
        });
        let root = std::path::PathBuf::from("/repo-left");
        let cwd = root.join("nested");
        app.update_in(&mut vcx, |_, _, cx| {
            pane.update(cx, |view, _| {
                view.set_git_status_cwd_for_test(Some(cwd.clone()));
            });
            cx.default_global::<GitStatusCache>().finish_probe(
                HostId::LOCAL,
                &cwd,
                Some(RepoSnapshot {
                    root: root.clone(),
                    home: root.clone(),
                    branch: "ctx-left".into(),
                    counts: Some((4_374, 5)),
                }),
            );
            cx.notify();
        });
        settle(&mut vcx);

        // Real +added −removed counts sit beside the branch…
        vcx.update(|window, _| {
            let counts = window.find("status-git-counts");
            assert!(counts.visible());
            assert_eq!(counts.label(), Some("+4,374 −5"));
            assert_eq!(
                window.find("status-git-branch").label(),
                Some("repo-left / ctx-left")
            );
            assert!(window.try_find("status-path").is_none());
        });
        // …and open Changes — never the removal confirmation.
        vcx.update(|window, cx| window.click("status-git-counts", cx));
        settle(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(app.right_panel_visible, "counts open the Changes tool");
            assert_eq!(
                app.right_panel_tab,
                lyrel_core::core::config::RightPanelTab::Scm
            );
            assert!(
                app.worktree_removal.is_none(),
                "the counts action never touches the worktree removal"
            );
        });

        // The branch control opens the checkout menu, which offers the
        // shared 工作树 submenu the Changes panel's branch menu appends too.
        vcx.update(|window, cx| window.click("status-git-branch", cx));
        settle(&mut vcx);
        assert!(app.read_with(&vcx, |app, _| app.worktree_removal.is_none()));
        vcx.update(|window, _| {
            assert!(
                window.try_find_by_label(t(L10nKey::ScmWorktrees)).is_some(),
                "the checkout menu offers the 工作树 submenu"
            );
        });
    }

    #[gpui_kit::test]
    fn status_bar_shows_only_osc7501_program_status_without_duplicate_agent_slot(
        cx: &mut TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::daemon::protocol::DaemonMsg;
        use lyrel_core::core::program_status::{
            ProgramRecord, ProgramSnapshot, ProgramState, ProgramStatusFrame,
        };

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, mut stream) = harness_with_pane(cx);
        let leaf = app.read_with(&vcx, |app, _| {
            app.tabs[0]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("test pane")
        });

        DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
            .encode(&mut stream)
            .unwrap();
        DaemonMsg::AgentStatus(Some(Box::new(AgentSessionState {
            status: AgentStatus::Working,
            rich: true,
            turns: 1,
            ..Default::default()
        })))
        .encode(&mut stream)
        .unwrap();
        DaemonMsg::ProgramStatus(ProgramStatusFrame::Baseline(ProgramSnapshot::new(
            "sess-1".into(),
            1,
            0,
            vec![ProgramRecord::new(
                String::new(),
                ProgramState::Working,
                None,
                Some("omp".into()),
                None,
                None,
                None,
                1,
                1,
                0,
            )],
        )))
        .encode(&mut stream)
        .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            vcx.run_until_parked();
            let ready = leaf.read_with(&vcx, |view, _| {
                view.agent() == Some(CLIAgent::OhMyPi)
                    && view.with_program_status(|status| status.records().count() == 1)
            });
            if ready {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for agent and program status"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        settle(&mut vcx);
        vcx.update(|window, _| {
            let program = window.find("status-program");
            assert!(program.visible());
            // A named program omits the generic Program prefix; the semantic
            // dot sits beside the text label inside its context pill.
            assert_eq!(program.label(), Some("omp · Working"));
            assert!(window.find("status-program-dot").visible());
            assert!(window.find("status-program-pill").visible());
            assert!(
                window.try_find("status-agent").is_none(),
                "status bar must not render a duplicate agent status slot"
            );
        });
    }

    #[gpui_kit::test]
    fn global_bar_is_two_rem_with_twelve_px_insets_and_distinct_local_bar(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        for (width, font) in [(1440., 16.), (720., 24.)] {
            vcx.simulate_resize(size(px(width), px(720.)));
            app.update_in(&mut vcx, |_, _, cx| {
                cx.global_mut::<Config>().ui_font_size = font;
                gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(font));
                cx.notify();
            });
            settle(&mut vcx);
            vcx.update(|window, _| {
                let bar = window.find("workbench-status").bounds();
                assert_eq!(
                    bar.size.height,
                    window.rem_size() * 2.,
                    "the global bar is 2rem at any UI scale"
                );
                assert_eq!(
                    window.rem_size(),
                    px(font),
                    "the harness rem tracks the configured UI font size"
                );
                // 12 px horizontal insets at default scale, following the rem
                // as the interface zooms.
                let inset = window.rem_size() * 0.75;
                let settings = window.find("status-settings").bounds();
                let bell = window.find("status-notifications").bounds();
                assert_eq!(
                    settings.left() - bar.left(),
                    inset,
                    "content starts 12px from the bar's left edge at default scale"
                );
                assert_eq!(
                    bar.right() - bell.right(),
                    inset,
                    "content ends 12px from the bar's right edge at default scale"
                );
            });
        }

        // The editor's local status bar stays at 1.625rem, clearly distinct
        // from and stacked above the global bar.
        vcx.simulate_resize(size(px(1440.), px(720.)));
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().ui_font_size = 16.;
            gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(16.));
            cx.notify();
        });
        vcx.dispatch_action(EditorNewFile);
        vcx.dispatch_action(ToggleDocumentFill);
        settle(&mut vcx);
        vcx.update(|window, _| {
            let bar = window.find("workbench-status").bounds();
            let local = window.find("code-status-bar").bounds();
            assert_eq!(
                local.size.height,
                window.rem_size() * 1.625,
                "the editor-local bar keeps its own 1.625rem height"
            );
            assert!(
                local.bottom() <= bar.top(),
                "the local bar sits directly above the global bar"
            );
        });
    }

    #[gpui_kit::test]
    fn context_pills_group_git_without_separators(cx: &mut TestAppContext) {
        use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
        use lyrel_ui_base::host_ops::HostId;

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let pane = app.read_with(&vcx, |app, _| {
            app.tabs[0]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("test pane")
        });
        let root = std::path::PathBuf::from("/repo-left");
        let cwd = root.join("nested");
        app.update_in(&mut vcx, |_, _, cx| {
            pane.update(cx, |view, _| {
                view.set_git_status_cwd_for_test(Some(cwd.clone()));
            });
            cx.default_global::<GitStatusCache>().finish_probe(
                HostId::LOCAL,
                &cwd,
                Some(RepoSnapshot {
                    root: root.clone(),
                    home: root.clone(),
                    branch: "ctx-left".into(),
                    counts: Some((4, 0)),
                }),
            );
            cx.notify();
        });
        settle(&mut vcx);

        vcx.update(|window, _| {
            let bar = window.find("workbench-status").bounds();
            // Host, worktree+branch and counts each sit in their own neutral
            // pill; the counts pill is the last piece of context before the
            // fixed tools and carries no trailing separator.
            let host_pill = window.find("status-host-pill").bounds();
            let git_pill = window.find("status-git-pill").bounds();
            let counts_pill = window.find("status-git-counts-pill").bounds();
            let caffeine = window.find("status-caffeine").bounds();
            for pill in [host_pill, git_pill, counts_pill] {
                assert!(
                    pill.top() >= bar.top() && pill.bottom() <= bar.bottom(),
                    "pills stay vertically inside the 2rem bar"
                );
                assert!(
                    pill.left() >= bar.left() && pill.right() <= bar.right(),
                    "pills stay horizontally inside the bar"
                );
            }
            assert!(host_pill.right() < git_pill.left());
            assert!(git_pill.right() < counts_pill.left());
            assert!(
                counts_pill.right() < caffeine.left(),
                "context ends before the fixed tools; nothing trails the counts"
            );
            // The counts stay actionable inside their pill.
            let counts = window.find("status-git-counts");
            assert!(counts.visible());
            assert_eq!(counts.label(), Some("+4 −0"));
            assert!(counts_pill.contains(&counts.bounds().center()));
            // The branch control still truncates inside its pill, not by
            // shoving the fixed tools out of the window.
            let branch = window.find("status-git-branch").bounds();
            assert!(git_pill.contains(&branch.center()));
            assert_global_controls_in_bounds(window);
        });
    }

    #[gpui_kit::test]
    fn toolbar_visibility_switches_still_hide_status_bar_items(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().toolbar.host = false;
            cx.global_mut::<Config>().toolbar.path = false;
            cx.global_mut::<Config>().toolbar.caffeine = false;
            cx.global_mut::<Config>().toolbar.clock = false;
            cx.global_mut::<Config>().toolbar.notifications = false;
            cx.notify();
        });
        settle(&mut vcx);
        vcx.update(|window, _| {
            for id in [
                "status-host",
                "status-host-pill",
                "status-path",
                "status-path-pill",
                "status-caffeine",
                "status-clock",
                "status-notifications",
            ] {
                assert!(
                    window.try_find(id).is_none(),
                    "{id} must follow its toolbar visibility switch"
                );
            }
            // Untoggled items stay put.
            assert!(window.find("status-settings").visible());
        });
    }

    #[gpui_kit::test]
    fn remote_host_pill_shows_connection_health_rtt_and_quick_actions(cx: &mut TestAppContext) {
        use lyrel_ui_base::host_ops::{Entry, Host, HostId, Meta, Output, SearchHit, WatchSub};
        use lyrel_ui_base::host_registry::HostRegistry;
        use lyrel_ui_base::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        use std::path::{Path, PathBuf};
        use std::sync::{Arc, Mutex};

        struct RttHost {
            id: HostId,
            inner: lyrel_ui_base::host_ops::SharedHost,
            rtt: Arc<Mutex<Option<std::time::Duration>>>,
        }
        impl Host for RttHost {
            fn id(&self) -> HostId {
                self.id
            }
            fn separator(&self) -> char {
                self.inner.separator()
            }
            fn is_absolute(&self, p: &Path) -> bool {
                self.inner.is_absolute(p)
            }
            fn read_dir(&self, dir: &Path, root: Option<&Path>) -> std::io::Result<Vec<Entry>> {
                self.inner.read_dir(dir, root)
            }
            fn stat(&self, p: &Path) -> std::io::Result<Meta> {
                self.inner.stat(p)
            }
            fn read_file(&self, p: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
                self.inner.read_file(p, max_bytes)
            }
            fn canonicalize(&self, p: &Path) -> std::io::Result<PathBuf> {
                self.inner.canonicalize(p)
            }
            fn search(
                &self,
                roots: &[PathBuf],
                query: &str,
                limit: usize,
                max_dirs: usize,
                show_hidden: bool,
            ) -> std::io::Result<Vec<SearchHit>> {
                self.inner
                    .search(roots, query, limit, max_dirs, show_hidden)
            }
            fn search_content(
                &self,
                roots: &[PathBuf],
                query: &lyrel_core::host::ContentQuery,
                limits: &lyrel_core::host::ContentLimits,
            ) -> std::io::Result<lyrel_core::host::ContentResults> {
                self.inner.search_content(roots, query, limits)
            }
            fn write_file(&self, p: &Path, bytes: &[u8]) -> std::io::Result<Meta> {
                self.inner.write_file(p, bytes)
            }
            fn create_file_new(&self, p: &Path) -> std::io::Result<()> {
                self.inner.create_file_new(p)
            }
            fn create_dir(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
                self.inner.create_dir(p, recursive)
            }
            fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
                self.inner.rename(from, to)
            }
            fn remove(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
                self.inner.remove(p, recursive)
            }
            fn repo_root(&self, p: &Path) -> std::io::Result<Option<PathBuf>> {
                self.inner.repo_root(p)
            }
            fn git(&self, cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
                self.inner.git(cwd, args)
            }
            fn shells(&self) -> std::io::Result<lyrel_core::host::ShellInventory> {
                self.inner.shells()
            }
            fn watch(&self, dirs: &[PathBuf]) -> std::io::Result<WatchSub> {
                self.inner.watch(dirs)
            }
            fn link_rtt(&self) -> Option<std::time::Duration> {
                *self.rtt.lock().unwrap()
            }
        }

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let target = RemoteTarget::Direct {
            user: "dev".into(),
            host: "build-box.internal".into(),
            port: 22,
        };
        let host_id = target.host_id();
        let rtt_cell = Arc::new(Mutex::new(Some(std::time::Duration::from_millis(18))));
        let rtt_host = Arc::new(RttHost {
            id: host_id,
            inner: lyrel_core::host::local::shared(),
            rtt: Arc::clone(&rtt_cell),
        });
        let remote = WindowView::on_remote(RemoteRef::new(target.clone(), WorkspaceId::new()));
        let ws_id = remote.id;

        app.update_in(&mut vcx, |app, _, cx| {
            HostRegistry::insert(cx, rtt_host);
            let mut views = WindowViews::default();
            views.views.push(remote);
            WorkspaceStore::install_for_test(cx, views);
            app.workspace = ws_id;
            let workspace = app.window_workspace(cx);
            app.tabs[app.tabs.active_index()].pane.terminals()[0].update(cx, |pane, _| {
                pane.set_workspace(workspace);
            });
            app.right_panel.link_host = Some(host_id);
            app.right_panel.link_rtt = Some(std::time::Duration::from_millis(18));
            cx.notify();
        });
        settle(&mut vcx);

        // Initially disconnected (no active RemoteLinks attachment).
        vcx.update(|window, cx| {
            let dot = window.find("status-host-dot");
            assert_eq!(dot.label(), Some(t(L10nKey::StatusRemoteDisconnected)));
            // Opening the quick actions menu exposes Connect + server actions.
            window.click("status-host-actions", cx);
        });
        settle(&mut vcx);
        vcx.update(|window, _| {
            let menu = window.within("popup-menu");
            assert!(
                menu.try_find_by_label(t(L10nKey::RemoteActionConnect))
                    .is_some()
            );
            assert!(
                menu.try_find_by_label(t(L10nKey::AppMenuRestartServer))
                    .is_some()
            );
            assert!(
                menu.try_find_by_label(t(L10nKey::AppMenuUpdateServer))
                    .is_some()
            );
        });
        vcx.simulate_keystrokes("escape");
        settle(&mut vcx);

        // Mark remote as attached with low RTT -> Connected + RTT shown.
        app.update_in(&mut vcx, |app, _, cx| {
            crate::ui::remote_workspace::RemoteLinks::set_attached_for_test(cx, host_id);
            app.right_panel.link_host = Some(host_id);
            app.right_panel.link_rtt = Some(std::time::Duration::from_millis(18));
            cx.notify();
        });
        settle(&mut vcx);
        vcx.update(|window, cx| {
            let dot = window.find("status-host-dot");
            assert_eq!(dot.label(), Some(t(L10nKey::StatusRemoteConnected)));
            let actions = window.find("status-host-actions");
            assert!(
                actions.label().unwrap().contains("18 ms"),
                "expected RTT in status-host-actions label, got {:?}",
                actions.label()
            );
            window.click("status-host-actions", cx);
        });
        settle(&mut vcx);
        vcx.update(|window, _| {
            assert!(
                window
                    .within("popup-menu")
                    .try_find_by_label(t(L10nKey::SwitcherDisconnect))
                    .is_some()
            );
        });
        vcx.simulate_keystrokes("escape");
        settle(&mut vcx);

        // High RTT while attached -> Degraded.
        *rtt_cell.lock().unwrap() = Some(std::time::Duration::from_millis(420));
        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel.link_host = Some(host_id);
            app.right_panel.link_rtt = Some(std::time::Duration::from_millis(420));
            cx.notify();
        });
        settle(&mut vcx);
        vcx.update(|window, _| {
            let dot = window.find("status-host-dot");
            assert_eq!(dot.label(), Some(t(L10nKey::StatusRemoteDegraded)));
            let actions = window.find("status-host-actions");
            assert!(
                actions.label().unwrap().contains("420 ms"),
                "expected high RTT in status-host-actions label, got {:?}",
                actions.label()
            );
        });
    }

    #[gpui_kit::test]
    fn route_lost_status_strip_renders_actionable_recovery_button(cx: &mut TestAppContext) {
        use lyrel_ui_base::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        // A profile UUID that does not exist in Config -> resolves to RouteLost.
        let missing_profile = uuid::Uuid::new_v4();
        let target = RemoteTarget::Profile {
            id: missing_profile,
        };
        let remote = WindowView::on_remote(RemoteRef::new(target, WorkspaceId::new()));
        let ws_id = remote.id;

        app.update_in(&mut vcx, |app, _, cx| {
            let mut views = WindowViews::default();
            views.views.push(remote);
            WorkspaceStore::install_for_test(cx, views);
            app.workspace = ws_id;
            cx.notify();
        });
        settle(&mut vcx);

        vcx.update(|window, cx| {
            let btn = window.find("remote-status-action");
            assert!(btn.visible());
            assert_eq!(btn.label(), Some(t(L10nKey::RemoteActionConfigureHosts)));
            window.click("remote-status-action", cx);
        });
        settle(&mut vcx);
        assert!(
            app.read_with(&vcx, |app, _| app.settings.is_some()),
            "clicking the RouteLost recovery button must open Settings"
        );
    }

    #[gpui_kit::test]
    fn remote_checkout_view_files_reveals_repo_in_files_panel(cx: &mut TestAppContext) {
        use lyrel_ui_base::host_ops::{Entry, Host, HostId, Meta, Output, SearchHit, WatchSub};
        use lyrel_ui_base::host_registry::HostRegistry;
        use lyrel_ui_base::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        use std::path::{Path, PathBuf};
        use std::sync::Arc;

        struct RemoteLocalMirrorHost {
            id: HostId,
            inner: lyrel_ui_base::host_ops::SharedHost,
        }
        impl Host for RemoteLocalMirrorHost {
            fn id(&self) -> HostId {
                self.id
            }
            fn separator(&self) -> char {
                self.inner.separator()
            }
            fn is_absolute(&self, p: &Path) -> bool {
                self.inner.is_absolute(p)
            }
            fn read_dir(&self, dir: &Path, root: Option<&Path>) -> std::io::Result<Vec<Entry>> {
                self.inner.read_dir(dir, root)
            }
            fn stat(&self, p: &Path) -> std::io::Result<Meta> {
                self.inner.stat(p)
            }
            fn read_file(&self, p: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
                self.inner.read_file(p, max_bytes)
            }
            fn canonicalize(&self, p: &Path) -> std::io::Result<PathBuf> {
                self.inner.canonicalize(p)
            }
            fn search(
                &self,
                roots: &[PathBuf],
                query: &str,
                limit: usize,
                max_dirs: usize,
                show_hidden: bool,
            ) -> std::io::Result<Vec<SearchHit>> {
                self.inner
                    .search(roots, query, limit, max_dirs, show_hidden)
            }
            fn search_content(
                &self,
                roots: &[PathBuf],
                query: &lyrel_core::host::ContentQuery,
                limits: &lyrel_core::host::ContentLimits,
            ) -> std::io::Result<lyrel_core::host::ContentResults> {
                self.inner.search_content(roots, query, limits)
            }
            fn write_file(&self, p: &Path, bytes: &[u8]) -> std::io::Result<Meta> {
                self.inner.write_file(p, bytes)
            }
            fn create_file_new(&self, p: &Path) -> std::io::Result<()> {
                self.inner.create_file_new(p)
            }
            fn create_dir(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
                self.inner.create_dir(p, recursive)
            }
            fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
                self.inner.rename(from, to)
            }
            fn remove(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
                self.inner.remove(p, recursive)
            }
            fn repo_root(&self, p: &Path) -> std::io::Result<Option<PathBuf>> {
                self.inner.repo_root(p)
            }
            fn git(&self, cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
                self.inner.git(cwd, args)
            }
            fn shells(&self) -> std::io::Result<lyrel_core::host::ShellInventory> {
                self.inner.shells()
            }
            fn watch(&self, dirs: &[PathBuf]) -> std::io::Result<WatchSub> {
                self.inner.watch(dirs)
            }
        }

        lyrel_ui_base::i18n::set_locale("en");
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo_root = tmp.path().join("remote-repo");
        std::fs::create_dir_all(&repo_root).expect("create repo dir");

        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let target = RemoteTarget::Direct {
            user: "dev".into(),
            host: "repo-box.internal".into(),
            port: 22,
        };
        let host_id = target.host_id();
        let host = Arc::new(RemoteLocalMirrorHost {
            id: host_id,
            inner: lyrel_core::host::local::shared(),
        });
        let remote = WindowView::on_remote(RemoteRef::new(target, WorkspaceId::new()));
        let ws_id = remote.id;

        app.update_in(&mut vcx, |app, _, cx| {
            use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
            HostRegistry::insert(cx, host);
            let mut views = WindowViews::default();
            views.views.push(remote);
            WorkspaceStore::install_for_test(cx, views);
            app.workspace = ws_id;
            let workspace = app.window_workspace(cx);
            app.tabs[app.tabs.active_index()].pane.terminals()[0].update(cx, |pane, _| {
                pane.set_workspace(workspace);
                pane.set_git_status_cwd_for_test(Some(repo_root.clone()));
                pane.terminal.seed_cwd(Some(repo_root.clone()));
            });
            cx.default_global::<GitStatusCache>().finish_probe(
                host_id,
                &repo_root,
                Some(RepoSnapshot {
                    root: repo_root.clone(),
                    home: repo_root.clone(),
                    branch: "main".into(),
                    counts: Some((0, 0)),
                }),
            );
            app.right_panel_visible = false;
            app.right_panel_tab = lyrel_core::core::config::RightPanelTab::Info;
            cx.notify();
        });
        settle(&mut vcx);

        vcx.update(|window, cx| {
            window.click("status-git-branch", cx);
        });
        settle(&mut vcx);

        vcx.update(|window, cx| {
            use gpui_kit::test::TestEventExt as _;
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            let item = menu.find_by_label(t(L10nKey::StatusCheckoutViewFiles));
            let pos = item.bounds().center();
            window.pointer_down(pos, gpui_kit::MouseButton::Left, cx);
            window.pointer_up(pos, gpui_kit::MouseButton::Left, cx);
        });
        settle(&mut vcx);

        let (panel_open, tab, is_selected, focused) = vcx.update(|window, cx| {
            let a = app.read(cx);
            let open = a.right_panel_open(cx);
            let tab = a.right_panel_tab;
            let is_selected = a
                .file_tree
                .read(cx)
                .selected()
                .contains(host_id, &repo_root);
            let focused = a.file_tree.read(cx).focus_handle.is_focused(window);
            (open, tab, is_selected, focused)
        });
        assert!(panel_open, "Files panel should open for remote repo");
        assert_eq!(tab, lyrel_core::core::config::RightPanelTab::Files);
        assert!(is_selected, "repo root should be selected in File Tree");
        assert!(focused, "File Tree should be focused after View Files");
    }
}

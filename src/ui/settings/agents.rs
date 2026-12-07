//! Integrations: the agent hooks that put each agent's live status in the
//! sidebar, per machine, and the `lyrel` command on PATH.

use crate::core::agent_hooks::{HookAgent, HooksState};
use lyrel_ui_base::host_ops::HostOps;

use super::kit::{self, BtnKind, Tk, fs};
use super::shell::MenuEntry;
use super::*;
use gpui_kit::TestSupportExt as _;

/// The agent the tab bar draws for this hook, so the two show the same mark.
fn cli_agent(agent: HookAgent) -> crate::core::cli_agent::CLIAgent {
    use crate::core::cli_agent::CLIAgent as C;
    match agent {
        HookAgent::OpenCode => C::OpenCode,
        HookAgent::Pi => C::Pi,
        HookAgent::OhMyPi => C::OhMyPi,
        HookAgent::Kimi => C::Kimi,
        HookAgent::Hermes => C::Hermes,
        HookAgent::Antigravity => C::Antigravity,
    }
}

impl SettingsWindow {
    pub(crate) fn render_settings_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        Self::settings_page([
            self.render_agent_hooks_group(cx),
            self.render_command_line_rows(cx),
        ])
    }

    pub(crate) fn render_command_line_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = cx.global::<Config>().install_cli_on_path;
        let control = self.settings_switch("install-cli-on-path", on, cx, |this, on, _, cx| {
            this.set_install_cli_on_path(on, cx)
        });
        self.settings_group(
            Some(t(L10nKey::SettingsCommandLine)),
            None,
            [self
                .settings_row(
                    t(L10nKey::SettingsInstallCliOnPath),
                    t(L10nKey::SettingsCommandLineDesc),
                    control,
                    cx,
                )
                .into_any_element()],
            cx,
        )
    }

    fn render_agent_hooks_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let Some(s) = self.active_settings() else {
            return div().into_any_element();
        };
        let view = s.agent_hooks_states.clone();
        let note = s.agent_hooks_note.clone();
        let selected = s.agent_hooks_host;
        let query_input = s.agent_query.clone();
        let query = query_input.read(cx).value().trim().to_lowercase();
        let show_all = s.agent_show_all;
        let touched = s.agent_touched.clone();
        let busy = s.agent_busy.clone();
        let focused = s.navigation.focused_setting();

        // The machine the hooks below belong to.
        let machines = self.agent_hooks_machines(cx);
        let offline = self.agent_hooks_offline_count(cx);
        let current = machines
            .iter()
            .find(|m| m.host == selected)
            .map(|m| m.label.clone())
            .unwrap_or_default();
        let rows: Vec<AgentHookRow> = match &view {
            AgentHooksView::Ready(rows) => rows.clone(),
            _ => Vec::new(),
        };
        let installed = rows
            .iter()
            .filter(|r| r.state != HooksState::NotInstalled)
            .count();
        let mut entries = vec![MenuEntry::Heading(
            t(L10nKey::SettingsConnectedMachines).into(),
        )];
        for m in &machines {
            let host = m.host;
            entries.push(MenuEntry::Item {
                label: m.label.clone().into(),
                checked: host == selected,
                font: None,
                danger: false,
                trailing: (host == selected && matches!(view, AgentHooksView::Ready(_))).then(
                    || {
                        t_fmt(
                            L10nKey::SettingsInstalledCount,
                            &[("count", &installed.to_string())],
                        )
                        .into()
                    },
                ),
                on_pick: std::rc::Rc::new(move |this, _w, cx| {
                    if let Some(s) = this.active_settings_mut() {
                        s.agent_touched.clear();
                    }
                    this.select_agent_hooks_host(host, cx)
                }),
            });
        }
        if offline > 0 {
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::Note(
                t_plural(L10nKey::SettingsOfflineMachines, offline, &[]).into(),
            ));
        }
        let machine_icon = Icon::empty()
            .path(if selected.is_local() {
                "icons/settings/machine-local.svg"
            } else {
                "icons/settings/machine-remote.svg"
            })
            .size(px(12.))
            .text_color(tk.k5)
            .into_any_element();
        let machine = self.settings_dropdown(
            "agent-hooks-machine",
            current.clone(),
            Some(machine_icon),
            entries,
            cx,
        );
        let machine_desc = if selected.is_local() {
            t(L10nKey::SettingsMachineLocalDesc).to_string()
        } else {
            t_fmt(L10nKey::SettingsMachineRemoteDesc, &[("name", &current)])
        };
        let machine_row = h_flex()
            .min_h(px(52.))
            .py(px(12.))
            .gap(px(32.))
            .items_center()
            .justify_between()
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_size(fs(13.)).child(t(L10nKey::SettingsMachine)))
                    .child(
                        div()
                            .text_size(fs(12.))
                            .line_height(px(17.))
                            .text_color(tk.k5)
                            .child(machine_desc),
                    ),
            )
            .child(machine)
            .into_any_element();

        let total = HookAgent::ALL.len();
        let toolbar = h_flex()
            .gap(px(12.))
            .items_center()
            .pt(px(10.))
            .pb(px(8.))
            .child(
                kit::search_field(&query_input, &tk)
                    .w(px(240.))
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key.as_str() == "escape" {
                            let input = this.active_settings().map(|s| s.agent_query.clone());
                            if let Some(input) = input
                                && !input.read(cx).value().is_empty()
                            {
                                input.update(cx, |i, cx| i.set_value("", window, cx));
                                cx.stop_propagation();
                            }
                        }
                    })),
            )
            .child(div().flex_1())
            .when(matches!(view, AgentHooksView::Ready(_)), |r| {
                r.child(div().text_size(fs(12.)).text_color(tk.k45).child(t_fmt(
                    L10nKey::SettingsAgentsInstalledSummary,
                    &[
                        ("count", &installed.to_string()),
                        ("total", &total.to_string()),
                    ],
                )))
            })
            .into_any_element();

        let mut body: Vec<AnyElement> = vec![machine_row, toolbar];
        match &view {
            AgentHooksView::Loading => body.push(
                div()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t(L10nKey::SettingsReadingAgentConfig))
                    .into_any_element(),
            ),
            AgentHooksView::Unavailable(reason) => body.push(
                div()
                    .py(px(12.))
                    .text_size(fs(12.5))
                    .text_color(tk.warn_text)
                    .child(reason.clone())
                    .into_any_element(),
            ),
            AgentHooksView::Ready(rows) => {
                let has = |r: &AgentHookRow| r.state != HooksState::NotInstalled;
                let is_focused =
                    |r: &AgentHookRow| focused.is_some_and(|k| t(k) == r.agent.display_name());
                let mut list: Vec<&AgentHookRow> = rows
                    .iter()
                    .filter(|r| {
                        if !query.is_empty() {
                            return format!("{} {}", r.agent.display_name(), r.target)
                                .to_lowercase()
                                .contains(&query);
                        }
                        show_all || has(r) || touched.contains(&r.agent) || is_focused(r)
                    })
                    .collect();
                let rank = |r: &AgentHookRow| match r.state {
                    HooksState::Outdated => 0,
                    HooksState::Installed => 1,
                    HooksState::NotInstalled => 2,
                };
                list.sort_by_key(|r| {
                    (
                        rank(r),
                        HookAgent::ALL
                            .iter()
                            .position(|a| *a == r.agent)
                            .unwrap_or(0),
                    )
                });
                let none = list.is_empty();
                let bounded = !query.is_empty() || show_all;
                let scroll = s.agent_list_scroll.clone();
                let mut col = v_flex().id("agent-hook-list-rows").when(bounded, |c| {
                    c.on_scroll(nested_settings_list_wheel(scroll.clone()))
                });
                for (i, row) in list.into_iter().enumerate() {
                    let row_note = note
                        .as_ref()
                        .filter(|(a, _)| *a == row.agent)
                        .map(|(_, text)| text.clone());
                    col = col.child(self.render_agent_row(
                        i,
                        row,
                        busy.contains(&row.agent),
                        row_note,
                        cx,
                    ));
                }
                body.push(
                    div()
                        .id("agent-hook-list")
                        .test_support()
                        .when(bounded, |c| {
                            c.max_h(px(416.)).overflow_y_scroll().track_scroll(&scroll)
                        })
                        .child(col)
                        .into_any_element(),
                );
                if none {
                    body.push(
                        div()
                            .id("agent-hook-list-empty")
                            .test_support()
                            .h(px(44.))
                            .flex()
                            .items_center()
                            .text_color(tk.k35)
                            .child(if query.is_empty() {
                                t(L10nKey::SettingsNoAgentsInstalled).to_string()
                            } else {
                                t_fmt(L10nKey::SettingsNoAgentsMatch, &[("query", &query)])
                            })
                            .into_any_element(),
                    );
                }
                let rest = total - installed;
                if query.is_empty() && rest > 0 {
                    body.push(
                        h_flex()
                            .h(px(40.))
                            .gap(px(8.))
                            .items_center()
                            .text_size(fs(12.))
                            .text_color(tk.k45)
                            .when(!show_all, |r| {
                                r.child(t_plural(L10nKey::SettingsMoreAgents, rest, &[]))
                            })
                            .child(
                                kit::button(
                                    "agent-show-all",
                                    if show_all {
                                        t(L10nKey::SettingsShowInstalledOnly)
                                    } else {
                                        t(L10nKey::SettingsShowAll)
                                    },
                                    BtnKind::Link,
                                )
                                .on_click(cx.listener(
                                    |this, _, _w, cx| {
                                        if let Some(s) = this.active_settings_mut() {
                                            s.agent_show_all = !s.agent_show_all;
                                            s.agent_touched.clear();
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        self.settings_group(
            Some(t(L10nKey::SettingsAgentsIntro)),
            Some(t(L10nKey::SettingsAgentsIntroDesc).to_string()),
            body,
            cx,
        )
    }

    fn render_agent_row(
        &self,
        i: usize,
        row: &AgentHookRow,
        busy: bool,
        note: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::{Disableable as _, IconName, Sizable as _};

        let tk = Tk::of(cx);
        let note = note.or_else(|| row.diagnostic.as_ref().and_then(integration_diagnostic));
        let agent = row.agent;
        let mark = cli_agent(agent);
        let installed = row.state != HooksState::NotInstalled;
        let outdated = row.state == HooksState::Outdated;
        let host_id = self
            .active_settings()
            .map_or(lyrel_ui_base::host_ops::HostId::LOCAL, |s| {
                s.agent_hooks_host
            });
        let local = host_id.is_local();
        let target = row.target.clone();
        let refresh_label = if outdated {
            t(L10nKey::SettingsUpdate)
        } else {
            t(L10nKey::SettingsReinstall)
        };
        let reveal_label = t(L10nKey::SettingsRevealHookFile);

        let refresh_btn = Button::new(("agent-hooks-refresh", i))
            .icon(IconName::RefreshCw)
            .ghost()
            .xsmall()
            .disabled(!installed || busy)
            .when(outdated && !busy, |b| b.text_color(tk.warn_text))
            .accessibility_label(refresh_label)
            .tooltip(refresh_label)
            .on_click(cx.listener(move |this, _, _w, cx| {
                this.settings_install_agent_hooks(agent, cx);
            }));

        let reveal_btn = Button::new(("agent-hooks-reveal", i))
            .icon(IconName::FolderOpen)
            .ghost()
            .xsmall()
            .disabled(!installed || busy || target.is_empty())
            .accessibility_label(reveal_label)
            .tooltip(reveal_label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if local {
                    let dir = hook_directory(&target);
                    if let Err(err) = lyrel_ui_base::desktop_file::open_file_path(&dir) {
                        log::warn!("failed to open hook directory {}: {err}", dir.display());
                    }
                } else {
                    this.settings_open_remote_hook_file(host_id, target.clone(), window, cx);
                }
            }));

        let toggle = kit::switch(("agent-hooks-toggle", i))
            .small()
            .checked(installed)
            .disabled(busy)
            .label(agent.display_name())
            .on_click(cx.listener(move |this, on, _w, cx| {
                if *on {
                    this.settings_install_agent_hooks(agent, cx);
                } else {
                    this.settings_uninstall_agent_hooks(agent, cx);
                }
            }));

        v_flex()
            .id(SharedString::from(format!("agent-row-{i}")))
            .test_support()
            .anchor_scroll(self.first_hit_anchor(agent.display_name(), cx))
            .child(
                h_flex()
                    .min_h(px(52.))
                    .py(px(8.))
                    .gap(px(12.))
                    .items_center()
                    .child(
                        // The tab bar's agent disc: the brand field, the mark
                        // on it, and a hairline where the field is the page.
                        div()
                            .size(px(20.))
                            .flex_shrink_0()
                            .rounded_full()
                            .overflow_hidden()
                            .bg(rgb(mark.accent_rgb()))
                            .when(presets::needs_edge(mark.accent_rgb(), tk.page), |d| {
                                d.shadow(vec![kit::ring(tk.k15, 0.5, false)])
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(gpui_kit::img(mark.icon_path()).size(px(20.)).object_fit(
                                if matches!(
                                    mark,
                                    crate::core::cli_agent::CLIAgent::Kimi
                                        | crate::core::cli_agent::CLIAgent::Hermes
                                        | crate::core::cli_agent::CLIAgent::OpenCode
                                ) {
                                    gpui_kit::ObjectFit::Cover
                                } else {
                                    gpui_kit::ObjectFit::Contain
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(agent.display_name())
                            .child(
                                div()
                                    .font_family(Tk::mono(cx))
                                    .text_size(fs(11.5))
                                    .text_color(tk.k45)
                                    .truncate()
                                    .child(row.target.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap(px(6.))
                            .items_center()
                            .when(busy, |r| {
                                r.child(
                                    div()
                                        .text_size(fs(12.))
                                        .text_color(tk.k45)
                                        .whitespace_nowrap()
                                        .child(t(L10nKey::SettingsWorking)),
                                )
                            })
                            .child(refresh_btn)
                            .child(reveal_btn)
                            .child(div().pl(px(4.)).child(toggle)),
                    ),
            )
            .when_some(note, |col, text| {
                col.child(
                    div()
                        .pl(px(32.))
                        .pb(px(8.))
                        .mt(px(-4.))
                        .text_size(fs(12.))
                        .line_height(px(17.))
                        .text_color(tk.k45)
                        .child(text),
                )
            })
            .into_any_element()
    }
}

fn expand_remote_tilde(
    host: &dyn lyrel_core::host::Host,
    home: &std::path::Path,
    target: &str,
) -> std::path::PathBuf {
    let tail = target
        .strip_prefix("~/")
        .or_else(|| target.strip_prefix("~\\"))
        .unwrap_or("");
    if tail.is_empty() {
        return home.to_path_buf();
    }
    let mut path = home.to_path_buf();
    for segment in tail.split(['/', '\\']).filter(|s| !s.is_empty()) {
        path = host.join(&path, segment);
    }
    path
}

fn hook_directory(target: &str) -> std::path::PathBuf {
    let expanded = crate::core::ssh_profile::expand_tilde(target);
    let normalized =
        lyrel_ui_base::path_display::native_separators(std::path::Path::new(&expanded))
            .into_owned();
    if normalized.is_dir() {
        normalized
    } else {
        normalized
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .unwrap_or(normalized)
    }
}

fn integration_diagnostic(
    diagnostic: &crate::core::agent_hooks::HooksDiagnostic,
) -> Option<String> {
    use crate::core::agent_hooks::HooksDiagnostic;
    match diagnostic {
        HooksDiagnostic::PiExtension
        | HooksDiagnostic::OmpExtension
        | HooksDiagnostic::KimiHistory
        | HooksDiagnostic::HermesObserver { .. }
        | HooksDiagnostic::AntigravityRegistry { .. } => None,
        HooksDiagnostic::ScopeUnavailable { error } => Some(t_fmt(
            L10nKey::IntegrationScopeUnavailable,
            &[("error", error)],
        )),
        HooksDiagnostic::OpenCodeUnreadable { path } => Some(t_fmt(
            L10nKey::IntegrationOpenCodeUnreadable,
            &[("path", &path.display().to_string())],
        )),
        HooksDiagnostic::OpenCodeRuntimeDiagnosis { path } => Some(t_fmt(
            L10nKey::IntegrationOpenCodeRuntimeDiagnosis,
            &[("path", &path.display().to_string())],
        )),
        HooksDiagnostic::OpenCodeDisabled { path, pattern } => Some(t_fmt(
            L10nKey::IntegrationOpenCodeDisabled,
            &[("path", &path.display().to_string()), ("pattern", pattern)],
        )),
    }
}

impl SettingsWindow {
    pub(crate) fn agent_hooks_machines(
        &self,
        cx: &mut App,
    ) -> Vec<crate::ui::settings::AgentHooksMachine> {
        use crate::ui::settings::AgentHooksMachine;
        use std::collections::HashMap;

        let mut out = vec![AgentHooksMachine {
            host: lyrel_ui_base::host_ops::HostId::LOCAL,
            label: t(L10nKey::AppAgentHooksThisComputer).to_string(),
        }];
        let configured = crate::ui::desktop_lookups::available_hosts(cx);
        let ids = lyrel_ui_base::host_registry::HostRegistry::ids(cx);
        let workspaces = lyrel_ui_base::session::WorkspaceStore::all(cx);

        let mut remote: Vec<(lyrel_ui_base::host_ops::HostId, String, String)> = Vec::new();
        for id in ids {
            if id.is_local() {
                continue;
            }
            let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, id) else {
                continue;
            };
            if !host.is_machine_host() || !host.is_connected() {
                continue;
            }
            let (label, detail) =
                if let Some(choice) = configured.iter().find(|h| h.target.host_id() == id) {
                    (choice.label.clone(), choice.detail.clone())
                } else if let Some(target) = crate::ui::desktop_lookups::HostLinks::target(cx, id) {
                    let label = crate::ui::desktop_lookups::label_from_hosts(&configured, &target);
                    let detail = target.to_string();
                    (label, detail)
                } else if let Some(remote_ref) = workspaces
                    .views
                    .iter()
                    .filter_map(|v| v.host.as_ref())
                    .find(|r| r.host_id() == id)
                {
                    let label = crate::ui::desktop_lookups::route_label(cx, remote_ref);
                    let detail = remote_ref.target.to_string();
                    (label, detail)
                } else {
                    (
                        t(L10nKey::AppAgentHooksRemoteMachine).to_string(),
                        String::new(),
                    )
                };
            remote.push((id, label, detail));
        }

        let mut counts: HashMap<String, usize> = HashMap::new();
        for (_, label, _) in &remote {
            *counts.entry(label.clone()).or_insert(0) += 1;
        }
        remote.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        for (host, mut label, detail) in remote {
            if counts.get(&label).copied().unwrap_or(0) > 1 && !detail.is_empty() && detail != label
            {
                label = format!("{label} ({detail})");
            }
            out.push(AgentHooksMachine { host, label });
        }
        out
    }

    pub(crate) fn agent_hooks_offline_count(&self, cx: &mut App) -> usize {
        let connected: Vec<lyrel_ui_base::host_ops::HostId> =
            lyrel_ui_base::host_registry::HostRegistry::ids(cx)
                .into_iter()
                .filter(|&id| {
                    !id.is_local()
                        && lyrel_ui_base::host_registry::HostRegistry::get(cx, id)
                            .is_some_and(|h| h.is_machine_host() && h.is_connected())
                })
                .collect();
        cx.global::<Config>()
            .ssh_profiles
            .iter()
            .filter(|p| {
                !connected
                    .contains(&lyrel_ui_base::session::RemoteTarget::Profile { id: p.id }.host_id())
            })
            .count()
    }

    pub(crate) fn select_agent_hooks_host(
        &mut self,
        host: lyrel_ui_base::host_ops::HostId,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = self.settings.as_mut() {
            if s.agent_hooks_host == host {
                return;
            }
            s.agent_hooks_host = host;
            s.agent_hooks_note = None;
            s.agent_hooks_states = crate::ui::settings::AgentHooksView::Loading;
        }
        self.load_agent_hooks_states(cx);
        cx.notify();
    }

    pub(super) fn load_agent_hooks_states(&mut self, cx: &mut Context<Self>) {
        use crate::core::agent_hooks::{HookAgent, HookTarget};
        use crate::ui::settings::{AgentHookRow, AgentHooksView};

        let Some(host_id) = self.settings.as_ref().map(|s| s.agent_hooks_host) else {
            return;
        };
        let seq = match self.settings.as_mut() {
            Some(s) => {
                s.agent_hooks_seq += 1;
                s.agent_hooks_seq
            }
            None => return,
        };
        let Some((host, home)) = self.agent_hooks_link(host_id, cx) else {
            if let Some(s) = self.settings.as_mut() {
                s.agent_hooks_states = AgentHooksView::Unavailable(Self::agent_hooks_offline_msg());
            }
            cx.notify();
            return;
        };
        let launch_commands = cx.global::<Config>().agent_launch.clone();

        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                let target = match &home {
                    Some(home) => HookTarget::remote(h, home.clone()),
                    None => HookTarget::local(h)?,
                }
                .with_launch_commands(&launch_commands);
                Some(
                    HookAgent::ALL
                        .into_iter()
                        .map(|agent| AgentHookRow {
                            agent,
                            state: crate::core::agent_hooks::hooks_state(&target, agent),
                            target: agent.target_display(&target),
                            diagnostic: crate::core::agent_hooks::hooks_diagnostic(&target, agent),
                        })
                        .collect::<Vec<_>>(),
                )
            },
            move |this, rows, cx| {
                if let Some(s) = this.settings.as_mut()
                    && s.agent_hooks_seq == seq
                {
                    s.agent_hooks_states = match rows {
                        Some(rows) => AgentHooksView::Ready(rows),
                        None => AgentHooksView::Unavailable(
                            t(L10nKey::AppAgentHooksNoHomeDir).to_string(),
                        ),
                    };
                    cx.notify();
                }
            },
        );
    }

    fn agent_hooks_offline_msg() -> String {
        t(L10nKey::AppAgentHooksOffline).to_string()
    }

    fn agent_hooks_link(
        &self,
        host_id: lyrel_ui_base::host_ops::HostId,
        cx: &mut App,
    ) -> Option<(
        lyrel_ui_base::host_ops::SharedHost,
        Option<std::path::PathBuf>,
    )> {
        let host = lyrel_ui_base::host_registry::HostRegistry::get(cx, host_id)?;
        if host_id.is_local() {
            return Some((host, None));
        }
        if !host.is_connected() {
            return None;
        }
        let home = crate::ui::desktop_lookups::HostLinks::home(cx, host_id)?;
        Some((host, Some(home)))
    }

    fn settings_open_remote_hook_file(
        &mut self,
        host_id: lyrel_ui_base::host_ops::HostId,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::get(cx, host_id)
            .filter(|h| h.is_connected())
        else {
            return;
        };
        let needs_home = target == "~" || target.starts_with("~/") || target.starts_with("~\\");
        if !needs_home {
            self.close_settings(window, cx);
            cx.emit(crate::ui::settings::SettingsEvent::OpenFile(
                host,
                std::path::PathBuf::from(target),
            ));
            return;
        }
        if let Some(home) = crate::ui::desktop_lookups::HostLinks::home(cx, host_id) {
            let path = expand_remote_tilde(host.as_ref(), &home, &target);
            self.close_settings(window, cx);
            cx.emit(crate::ui::settings::SettingsEvent::OpenFile(host, path));
            return;
        }
        let host_for_emit = host.clone();
        HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let env = h.agent_environment()?;
                let home = env
                    .get("HOME")
                    .or_else(|| env.get("USERPROFILE"))
                    .filter(|v| !v.is_empty())
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "remote host did not report HOME/USERPROFILE",
                        )
                    })?;
                Ok(expand_remote_tilde(h, &home, &target))
            },
            move |this, result: std::io::Result<std::path::PathBuf>, window, cx| match result {
                Ok(path) => {
                    this.close_settings(window, cx);
                    cx.emit(crate::ui::settings::SettingsEvent::OpenFile(
                        host_for_emit,
                        path,
                    ));
                }
                Err(err) => {
                    HostOps::notify_err(window, cx, t(L10nKey::SettingsRevealHookFile), &err);
                }
            },
        );
    }

    pub(crate) fn settings_install_agent_hooks(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        cx: &mut Context<Self>,
    ) {
        self.run_agent_hooks_action(agent, true, cx);
    }

    pub(crate) fn settings_uninstall_agent_hooks(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        cx: &mut Context<Self>,
    ) {
        self.run_agent_hooks_action(agent, false, cx);
    }

    /// Words a hook install or removal for the note in Settings.
    ///
    /// `agent_hooks` returns what it did rather than a sentence, because it
    /// lives in `lyrel-core` and cannot reach `src/ui/i18n` — it used to hand
    /// back English prose, which a Chinese or Japanese UI then showed as-is.
    fn agent_hooks_outcome_msg(outcome: &crate::core::agent_hooks::HookOutcome) -> String {
        use crate::core::agent_hooks::HookOutcome as O;
        match outcome {
            O::Installed => t(L10nKey::AppAgentHooksInstalled).to_string(),
            O::Removed => t(L10nKey::AppAgentHooksRemoved).to_string(),
            O::NothingInstalled => t(L10nKey::AppAgentHooksNothingInstalled).to_string(),
            O::NoLyrelHooks => t(L10nKey::AppAgentHooksNoLyrelHooks).to_string(),
        }
    }

    fn run_agent_hooks_action(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        install: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::core::agent_hooks::HookTarget;

        let Some(host_id) = self.settings.as_ref().map(|s| s.agent_hooks_host) else {
            return;
        };
        let Some((host, home)) = self.agent_hooks_link(host_id, cx) else {
            if let Some(s) = self.settings.as_mut() {
                s.agent_hooks_note = Some((agent, Self::agent_hooks_offline_msg()));
                s.agent_hooks_states = crate::ui::settings::AgentHooksView::Unavailable(
                    Self::agent_hooks_offline_msg(),
                );
            }
            cx.notify();
            return;
        };

        // Antigravity hook commands run `agent-hook antigravity` on the
        // selected Host's server, so installing them on a peer that never
        // advertised `antigravity-v1` would leave hooks its binary cannot
        // consume. Refuse with the same upgrade path exact resume uses
        // (`RemoteHost::session_operation`); removal stays allowed, since it
        // only edits the registry and must remain possible after a downgrade.
        if install
            && agent == crate::core::agent_hooks::HookAgent::Antigravity
            && !host_id.is_local()
            && !crate::ui::desktop_lookups::HostLinks::peer_supports(
                cx,
                host_id,
                crate::daemon::control::feature::ANTIGRAVITY,
            )
        {
            if let Some(s) = self.settings.as_mut() {
                s.agent_hooks_note = Some((
                    agent,
                    t(L10nKey::AppAgentHooksAntigravityUpdateServer).to_string(),
                ));
            }
            cx.notify();
            return;
        }

        if let Some(s) = self.settings.as_mut() {
            s.agent_busy.insert(agent);
            s.agent_touched.insert(agent);
        }
        cx.notify();
        let launch_commands = cx.global::<Config>().agent_launch.clone();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                let target = match &home {
                    Some(home) => HookTarget::remote(h, home.clone()),
                    None => HookTarget::local(h).ok_or_else(|| {
                        anyhow::anyhow!("{}", t(L10nKey::AppAgentHooksHomeDirUnresolved))
                    })?,
                }
                .with_launch_commands(&launch_commands);
                if install {
                    crate::core::agent_hooks::install_hooks(&target, agent)
                } else {
                    crate::core::agent_hooks::uninstall_hooks(&target, agent)
                }
            },
            move |this, result, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.agent_busy.remove(&agent);
                    s.agent_hooks_note = Some((
                        agent,
                        match result {
                            Ok(outcome) => Self::agent_hooks_outcome_msg(&outcome),
                            // Every sibling error names its action; this one
                            // said only "Failed:", leaving the note that
                            // reports it silent about which half of the
                            // toggle had not happened.
                            Err(e) => t_fmt(
                                match install {
                                    true => L10nKey::AppAgentHooksInstallFailed,
                                    false => L10nKey::AppAgentHooksRemoveFailed,
                                },
                                &[("error", &e.to_string())],
                            ),
                        },
                    ));
                }
                this.load_agent_hooks_states(cx);
                cx.notify();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::settings::test_window::harness_standalone;
    use lyrel_ui_base::host_registry::HostRegistry;
    use crate::legacy_terminal::route::SftpRoute;
    use lyrel_ui_base::session::{
        RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
    };

    #[gpui_kit::test]
    fn agent_hooks_machines_excludes_sftp_pane_hosts_and_names_direct_remote_hosts(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, _creds, mut vcx) = harness_standalone(cx);
        let home = tempfile::tempdir().expect("tempdir");
        let sftp_host: lyrel_ui_base::host_ops::SharedHost = std::sync::Arc::new(
            crate::ui::sftp_host::SftpHost::new(SftpRoute::new(42, None)),
        );
        let direct_target = RemoteTarget::direct("xyz", "10.0.0.99", 2222);
        let direct_id = direct_target.host_id();

        vcx.update(|_, cx| {
            HostRegistry::insert(cx, sftp_host);
            let ws =
                WindowView::on_remote(RemoteRef::new(direct_target.clone(), WorkspaceId::new()));
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![ws],
                    active: None,
                },
            );
        });
        view.update(&mut vcx, |_this, cx| {
            crate::ui::settings::skills::test_host::install_on(home.path(), direct_id, false, cx);
        });

        let machines = view.update(&mut vcx, |this, cx| this.agent_hooks_machines(cx));
        let labels: Vec<&str> = machines.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(
            machines.len(),
            2,
            "SftpHost pane adapters must not appear as remote machines; got {labels:?}"
        );
        assert_eq!(machines[1].host, direct_id);
        assert_eq!(
            machines[1].label, "xyz@10.0.0.99:2222",
            "connected direct remote host must use its real label instead of generic Remote machine"
        );
    }

    #[test]
    fn informational_integration_diagnostics_are_suppressed_while_errors_remain() {
        use crate::core::agent_hooks::HooksDiagnostic;
        use std::path::PathBuf;

        assert_eq!(
            super::integration_diagnostic(&HooksDiagnostic::OmpExtension),
            None
        );
        assert_eq!(
            super::integration_diagnostic(&HooksDiagnostic::PiExtension),
            None
        );
        assert_eq!(
            super::integration_diagnostic(&HooksDiagnostic::KimiHistory),
            None
        );
        assert_eq!(
            super::integration_diagnostic(&HooksDiagnostic::HermesObserver {
                home: PathBuf::from("/tmp/.hermes"),
            }),
            None
        );
        assert_eq!(
            super::integration_diagnostic(&HooksDiagnostic::AntigravityRegistry {
                path: PathBuf::from("/tmp/hooks.json"),
            }),
            None
        );
        assert!(
            super::integration_diagnostic(&HooksDiagnostic::ScopeUnavailable {
                error: "permission denied".into(),
            })
            .is_some()
        );
    }

    #[test]
    fn hook_directory_resolves_parent_folder_with_native_separators() {
        let dir = super::hook_directory("~/.omp/agent/extensions/lyrel/index.ts");
        let text = dir.to_string_lossy();
        assert!(
            text.ends_with("lyrel"),
            "expected hook parent directory ending with lyrel, got {text}"
        );
        #[cfg(windows)]
        assert!(
            !text.contains('/'),
            "Windows hook directory must use native separators, got {text}"
        );
    }

    #[gpui_kit::test]
    fn remote_reveal_hook_file_opens_remote_hook_in_editor(cx: &mut gpui_kit::TestAppContext) {
        use crate::core::agent_hooks::{HookAgent, HooksState};
        use crate::ui::settings::{AgentHookRow, AgentHooksView, SettingsEvent, SettingsSection};
        use gpui_kit::test::TestWindowExt as _;
        use std::path::PathBuf;
        use std::rc::Rc;

        cx.executor().allow_parking();
        let (view, _creds, mut vcx) = harness_standalone(cx);
        let home = tempfile::tempdir().expect("tempdir");
        let hook_dir = home.path().join(".claude");
        std::fs::create_dir_all(&hook_dir).expect("create .claude dir");
        let hook_file = hook_dir.join("settings.json");
        std::fs::write(&hook_file, "{}").expect("write hook file");

        let remote_id = lyrel_ui_base::host_ops::HostId(909);
        let opened: Rc<std::cell::RefCell<Vec<(lyrel_ui_base::host_ops::HostId, PathBuf)>>> =
            Rc::new(std::cell::RefCell::new(Vec::new()));
        let opened_sub = Rc::clone(&opened);

        view.update_in(&mut vcx, |this, window, cx| {
            crate::ui::settings::skills::test_host::install_on(home.path(), remote_id, false, cx);
            cx.subscribe(&cx.entity(), move |_, _, event: &SettingsEvent, _| {
                if let SettingsEvent::OpenFile(host, path) = event {
                    opened_sub.borrow_mut().push((host.id(), path.clone()));
                }
            })
            .detach();
            this.open_settings_section(SettingsSection::Agents, window, cx);
            if let Some(s) = this.active_settings_mut() {
                s.agent_hooks_seq = s.agent_hooks_seq.wrapping_add(1);
                s.agent_hooks_host = remote_id;
                s.agent_hooks_states = AgentHooksView::Ready(vec![AgentHookRow {
                    agent: HookAgent::OpenCode,
                    state: HooksState::Installed,
                    target: "~/.claude/settings.json".to_string(),
                    diagnostic: None,
                }]);
            }
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click(("agent-hooks-reveal", 0usize), cx);
        });
        for _ in 0..200 {
            vcx.run_until_parked();
            if !opened.borrow().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        vcx.update(|window, cx| window.render_frame(cx));

        let opened = opened.borrow();
        assert_eq!(
            opened.len(),
            1,
            "clicking Reveal Hook File on a remote host must open the hook file in the built-in editor"
        );
        assert_eq!(opened[0].0, remote_id);
        assert_eq!(opened[0].1, hook_file);
    }
}

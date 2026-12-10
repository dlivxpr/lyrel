//! 设置页「integrations」分组：Agent 钩子（品牌图标、折叠展开、机器下拉、安装/更新/目录打开）与命令行集成。

use std::collections::{HashMap, HashSet};

use gpui_kit::KeyDownEvent;
use gpui_kit::component::IconName;
use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_ui_base::host_registry::{Host, HostId, HostRegistry, SharedHost};
use lyrel_ui_base::i18n::{t_fmt, t_plural};

use super::kit::{self, BtnKind, Tk, fs};
use super::*;

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    show_all: bool,
    touched: HashSet<HookAgent>,
    busy: HashSet<(HostId, HookAgent)>,
    selected_host: HostId,
    hooks_by_host: HashMap<HostId, Vec<CachedHookEntry>>,
    host_errors: HashMap<HostId, String>,
    loading_host: Option<HostId>,
    list_scroll: gpui_kit::ScrollHandle,
}

impl Default for State {
    fn default() -> Self {
        Self {
            show_all: false,
            touched: HashSet::new(),
            busy: HashSet::new(),
            selected_host: HostId::LOCAL,
            hooks_by_host: HashMap::new(),
            host_errors: HashMap::new(),
            loading_host: None,
            list_scroll: gpui_kit::ScrollHandle::new(),
        }
    }
}

struct MachineEntry {
    id: HostId,
    label: String,
    host: SharedHost,
}

fn machine_label(
    id: HostId,
    alias: Option<&str>,
    cfg: &lyrel_foundation::core::config::Config,
) -> String {
    if id.is_local() {
        return t(L10nKey::AppAgentHooksThisComputer).to_string();
    }
    if let Some(raw) = alias.map(str::trim).filter(|s| !s.is_empty()) {
        let stripped = raw
            .strip_prefix("ssh-direct:")
            .or_else(|| raw.strip_prefix("ssh:"))
            .unwrap_or(raw);
        if let Some(profile) = cfg.ssh_profiles.iter().find(|p| {
            let endpoint = format!("{}@{}:{}", p.user, p.host, p.port);
            let short = format!("{}@{}", p.user, p.host);
            p.name == stripped || p.host == stripped || endpoint == stripped || short == stripped
        }) && !profile.name.is_empty()
        {
            return profile.name.clone();
        }
        return stripped.to_string();
    }
    format!("{} ({id:?})", t(L10nKey::AppAgentHooksRemoteMachine))
}

fn connected_machines(cfg: &lyrel_foundation::core::config::Config, cx: &App) -> Vec<MachineEntry> {
    HostRegistry::entries(cx)
        .into_iter()
        .filter(|(id, _, host)| id.is_local() || (host.is_machine_host() && host.is_connected()))
        .map(|(id, alias, host)| MachineEntry {
            id,
            label: machine_label(id, alias.as_deref(), cfg),
            host,
        })
        .collect()
}

fn build_hook_target<'a>(
    host: &'a dyn Host,
    launch_cmds: &HashMap<String, String>,
) -> anyhow::Result<(
    lyrel_foundation::core::agent_hooks::HookTarget<'a>,
    Option<std::path::PathBuf>,
)> {
    let env_home = host
        .agent_environment()
        .ok()
        .and_then(|env| {
            env.get("HOME")
                .or_else(|| env.get("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .cloned()
        })
        .map(std::path::PathBuf::from);
    let base = if host.id().is_local() {
        lyrel_foundation::core::agent_hooks::HookTarget::local(host)
            .ok_or_else(|| anyhow::anyhow!("{}", t(L10nKey::AppAgentHooksNoHomeDir)))?
    } else {
        let Some(home) = env_home.clone() else {
            anyhow::bail!("{}", t(L10nKey::AppAgentHooksHomeDirUnresolved));
        };
        lyrel_foundation::core::agent_hooks::HookTarget::remote(host, home)
    };
    Ok((base.with_launch_commands(launch_cmds), env_home))
}

fn cli_agent(agent: HookAgent) -> CLIAgent {
    match agent {
        HookAgent::OpenCode => CLIAgent::OpenCode,
        HookAgent::Pi => CLIAgent::Pi,
        HookAgent::OhMyPi => CLIAgent::OhMyPi,
        HookAgent::Kimi => CLIAgent::Kimi,
        HookAgent::Hermes => CLIAgent::Hermes,
        HookAgent::Antigravity => CLIAgent::Antigravity,
    }
}

impl SettingsView {
    fn ensure_host_hooks_loaded(
        &mut self,
        host_id: HostId,
        host: SharedHost,
        cx: &mut Context<Self>,
    ) {
        if self.page_integrations.hooks_by_host.contains_key(&host_id)
            || self.page_integrations.host_errors.contains_key(&host_id)
            || self.page_integrations.loading_host == Some(host_id)
        {
            return;
        }
        self.page_integrations.loading_host = Some(host_id);
        let launch_cmds = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (tgt, home) = build_hook_target(&*host, &launch_cmds)?;
                    let is_local = host.id().is_local();
                    let entries = HookAgent::ALL
                        .into_iter()
                        .map(|ha| {
                            let st = lyrel_foundation::core::agent_hooks::hooks_state(&tgt, ha);
                            let disp = ha.target_display(&tgt);
                            let parent_dir = if is_local {
                                let expanded = if let Some(rest) =
                                    disp.strip_prefix("~/").or_else(|| disp.strip_prefix("~\\"))
                                {
                                    home.as_ref().map(|h| h.join(rest))
                                } else {
                                    Some(std::path::PathBuf::from(&disp))
                                };
                                expanded.and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                            } else {
                                None
                            };
                            CachedHookEntry {
                                agent: ha,
                                state: st,
                                target_display: disp,
                                parent_dir,
                            }
                        })
                        .collect::<Vec<_>>();
                    Ok::<_, anyhow::Error>(entries)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_integrations.loading_host == Some(host_id) {
                    this.page_integrations.loading_host = None;
                }
                match result {
                    Ok(entries) => {
                        this.page_integrations.host_errors.remove(&host_id);
                        this.page_integrations
                            .hooks_by_host
                            .insert(host_id, entries);
                    }
                    Err(err) => {
                        this.page_integrations.hooks_by_host.remove(&host_id);
                        this.page_integrations
                            .host_errors
                            .insert(host_id, err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_machine_dropdown(
        &self,
        machines: &[MachineEntry],
        selected: HostId,
        current_label: &str,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let id = "agent-hooks-machine";
        let open = self.open_menu.as_deref() == Some(id);

        let connected_remote_count = machines.iter().filter(|m| !m.id.is_local()).count();
        let offline = cfg
            .ssh_profiles
            .len()
            .saturating_sub(connected_remote_count);

        let leading_icon = Icon::empty()
            .path(if selected.is_local() {
                "icons/settings/machine-local.svg"
            } else {
                "icons/settings/machine-remote.svg"
            })
            .size(fs(12.))
            .text_color(tk.k5)
            .into_any_element();

        let trigger =
            kit::select_trigger(id, current_label.to_string(), Some(leading_icon), open, &tk)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_menu = if this.open_menu.as_deref() == Some(id) {
                        None
                    } else {
                        Some(SharedString::from(id))
                    };
                    cx.notify();
                }));

        let panel = open.then(|| {
            let mut menu = kit::menu_panel(&tk)
                .id(SharedString::from(format!("{id}-menu")))
                .min_w(fs(kit::CONTROL_W))
                .max_h(fs(320.))
                .overflow_y_scroll()
                .child(kit::menu_heading(
                    t(L10nKey::SettingsConnectedMachines),
                    &tk,
                ));

            for (idx, machine) in machines.iter().enumerate() {
                let hid = machine.id;
                let host = machine.host.clone();
                let label = machine.label.clone();
                let is_selected = hid == selected;
                let trailing = self.page_integrations.hooks_by_host.get(&hid).map(|list| {
                    let count = list
                        .iter()
                        .filter(|e| e.state != HooksState::NotInstalled)
                        .count();
                    t_fmt(
                        L10nKey::SettingsInstalledCount,
                        &[("count", &count.to_string())],
                    )
                });
                let icon_path = if hid.is_local() {
                    "icons/settings/machine-local.svg"
                } else {
                    "icons/settings/machine-remote.svg"
                };
                menu = menu.child(
                    kit::menu_row(SharedString::from(format!("{id}-{idx}")), false, &tk)
                        .aria_label(label.clone())
                        .child(kit::check_mark(is_selected, &tk))
                        .child(
                            Icon::empty()
                                .path(icon_path)
                                .size(fs(12.))
                                .text_color(tk.k5),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when_some(trailing, |row, count_text| {
                            row.child(
                                div()
                                    .text_size(fs(11.5))
                                    .text_color(tk.k45)
                                    .child(count_text),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_menu = None;
                            if this.page_integrations.selected_host != hid {
                                this.page_integrations.selected_host = hid;
                                this.page_integrations.touched.clear();
                                this.ensure_host_hooks_loaded(hid, host.clone(), cx);
                            }
                            cx.notify();
                        })),
                );
            }

            if offline > 0 {
                menu = menu.child(kit::menu_separator(&tk)).child(
                    div()
                        .px(fs(8.))
                        .py(fs(4.))
                        .text_size(fs(11.5))
                        .text_color(tk.k45)
                        .child(t_plural(L10nKey::SettingsOfflineMachines, offline, &[])),
                );
            }

            kit::popover_below(true, 4., menu)
        });

        div()
            .relative()
            .child(trigger)
            .children(panel)
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_integrations(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        #[cfg(windows)]
        let is_zh = current_language_code() == "zh-CN";
        let entity_weak = cx.entity().downgrade();
        let show_row = |title: &str, desc: &str, modified: bool| -> bool {
            if only_modified && !modified {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            title.to_ascii_lowercase().contains(query_lower)
                || desc.to_ascii_lowercase().contains(query_lower)
        };
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };

        // CRITICAL: Load hook states asynchronously off the UI thread so `guard_off_ui`
        // in `lyrel_foundation::host` is never tripped during rendering!
        let machines = connected_machines(cfg, cx);
        let (selected_id, current_label, selected_host) = match machines
            .iter()
            .find(|m| m.id == self.page_integrations.selected_host)
        {
            Some(m) => (m.id, m.label.clone(), m.host.clone()),
            None => {
                self.page_integrations.selected_host = HostId::LOCAL;
                self.page_integrations.touched.clear();
                let local = machines.first();
                (
                    HostId::LOCAL,
                    local
                        .map(|m| m.label.clone())
                        .unwrap_or_else(|| t(L10nKey::AppAgentHooksThisComputer).to_string()),
                    local
                        .map(|m| m.host.clone())
                        .unwrap_or_else(|| self.host.clone()),
                )
            }
        };
        self.ensure_host_hooks_loaded(selected_id, selected_host.clone(), cx);

        if self.agent_filter_input.is_none() {
            let inp = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t(L10nKey::SettingsSearchAgents))
            });
            let sub = cx.subscribe_in(&inp, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.agent_filter = input.read(cx).value().to_string();
                    cx.notify();
                }
            });
            self.agent_filter_input = Some(inp);
            self._agent_filter_sub = Some(sub);
        }

        let ag_q = self.agent_filter.trim().to_ascii_lowercase();
        let hooks_ready = self
            .page_integrations
            .hooks_by_host
            .contains_key(&selected_id);
        let host_error = self
            .page_integrations
            .host_errors
            .get(&selected_id)
            .cloned();
        let total_agents = HookAgent::ALL.len();
        let entries = self
            .page_integrations
            .hooks_by_host
            .get(&selected_id)
            .cloned()
            .unwrap_or_default();
        // Match main: both `Installed` and `Outdated` count as installed (`!= NotInstalled`).
        let installed_count = entries
            .iter()
            .filter(|e| e.state != HooksState::NotInstalled)
            .count();

        let machine_control =
            self.render_machine_dropdown(&machines, selected_id, &current_label, cfg, cx);
        let machine_desc = if selected_id.is_local() {
            t(L10nKey::SettingsMachineLocalDesc).to_string()
        } else {
            t_fmt(
                L10nKey::SettingsMachineRemoteDesc,
                &[("name", &current_label)],
            )
        };

        let filter_el = self.agent_filter_input.as_ref().map(|inp| {
            kit::search_field(inp, &tk)
                .w(fs(240.))
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key.as_str() == "escape"
                        && let Some(input) = this.agent_filter_input.clone()
                        && !input.read(cx).value().is_empty()
                    {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        this.agent_filter.clear();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
        });

        let toolbar = h_flex()
            .gap(fs(12.))
            .items_center()
            .pt(fs(10.))
            .pb(fs(8.))
            .children(filter_el)
            .child(div().flex_1())
            .when(hooks_ready, |r| {
                r.child(div().text_size(fs(12.)).text_color(tk.k45).child(t_fmt(
                    L10nKey::SettingsAgentsInstalledSummary,
                    &[
                        ("count", &installed_count.to_string()),
                        ("total", &total_agents.to_string()),
                    ],
                )))
            });

        let mut hooks_body = v_flex()
            .w_full()
            .child(pref_row(
                t(L10nKey::SettingsMachine),
                machine_desc,
                machine_control,
                cx,
            ))
            .child(toolbar);

        if let Some(reason) = host_error {
            hooks_body = hooks_body.child(
                div()
                    .py(fs(12.))
                    .text_size(fs(12.5))
                    .text_color(tk.warn_text)
                    .child(reason),
            );
        } else if !hooks_ready {
            hooks_body = hooks_body.child(
                div()
                    .h(fs(44.))
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t(L10nKey::SettingsReadingAgentConfig)),
            );
        } else {
            let show_all = self.page_integrations.show_all;
            let touched = &self.page_integrations.touched;
            let busy_set = &self.page_integrations.busy;

            let mut visible_entries: Vec<&CachedHookEntry> = entries
                .iter()
                .filter(|e| {
                    if !ag_q.is_empty() {
                        return format!("{} {}", e.agent.display_name(), e.target_display)
                            .to_ascii_lowercase()
                            .contains(&ag_q);
                    }
                    show_all || e.state != HooksState::NotInstalled || touched.contains(&e.agent)
                })
                .collect();

            let rank = |e: &CachedHookEntry| match e.state {
                HooksState::Outdated => 0,
                HooksState::Installed => 1,
                HooksState::NotInstalled => 2,
            };
            visible_entries.sort_by_key(|e| {
                (
                    rank(e),
                    HookAgent::ALL
                        .iter()
                        .position(|a| *a == e.agent)
                        .unwrap_or(0),
                )
            });

            let none = visible_entries.is_empty();
            let bounded = !ag_q.is_empty() || show_all;
            let scroll = self.page_integrations.list_scroll.clone();
            let mut agent_rows = v_flex().id("agent-hook-list-rows").w_full();

            for (idx, entry) in visible_entries.into_iter().enumerate() {
                let ha = entry.agent;
                let name = ha.display_name();
                let mark = cli_agent(ha);
                let is_installed = entry.state != HooksState::NotInstalled;
                let is_outdated = entry.state == HooksState::Outdated;
                let is_busy = busy_set.contains(&(selected_id, ha));

                let host_reinstall = selected_host.clone();
                let host_toggle = selected_host.clone();
                let launch_reinstall = cfg.agent_launch.clone();
                let launch_toggle = cfg.agent_launch.clone();
                let open_parent = selected_id
                    .is_local()
                    .then(|| entry.parent_dir.clone())
                    .flatten();
                let refresh_label = if is_outdated {
                    t(L10nKey::SettingsUpdate)
                } else {
                    t(L10nKey::SettingsReinstall)
                };
                let reveal_label = t(L10nKey::SettingsRevealHookFile);

                let refresh_btn = Button::new(("agent-hooks-refresh", idx))
                    .icon(IconName::RefreshCw)
                    .ghost()
                    .xsmall()
                    .disabled(!is_installed || is_busy)
                    .when(is_outdated && !is_busy, |b| b.text_color(tk.warn_text))
                    .tooltip(refresh_label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page_integrations.busy.insert((selected_id, ha));
                        this.page_integrations.touched.insert(ha);
                        cx.notify();
                        let h = host_reinstall.clone();
                        let h_reload = host_reinstall.clone();
                        let cmds = launch_reinstall.clone();
                        cx.spawn(async move |weak, cx| {
                            let res = cx
                                .background_executor()
                                .spawn(async move {
                                    let (tgt, _) = build_hook_target(&*h, &cmds)?;
                                    lyrel_foundation::core::agent_hooks::install_hooks(&tgt, ha)
                                })
                                .await;
                            let _ = weak.update(cx, |this, cx| {
                                this.page_integrations.busy.remove(&(selected_id, ha));
                                if let Err(e) = res {
                                    this.status_message = Some(format!("Hook error: {e}"));
                                }
                                this.page_integrations.hooks_by_host.remove(&selected_id);
                                this.page_integrations.host_errors.remove(&selected_id);
                                this.ensure_host_hooks_loaded(selected_id, h_reload, cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    }));

                let reveal_btn = Button::new(("agent-hooks-reveal", idx))
                    .icon(IconName::FolderOpen)
                    .ghost()
                    .xsmall()
                    .disabled(!is_installed || is_busy || open_parent.is_none())
                    .tooltip(reveal_label)
                    .on_click(move |_, _, _| {
                        if let Some(dir) = open_parent.as_ref() {
                            crate::ui::open_external_path(dir);
                        }
                    });

                let toggle = kit::switch(("agent-hooks-toggle", idx))
                    .small()
                    .checked(is_installed)
                    .disabled(is_busy)
                    .label(name)
                    .on_click(cx.listener(move |this, on, _, cx| {
                        let install = *on;
                        this.page_integrations.busy.insert((selected_id, ha));
                        this.page_integrations.touched.insert(ha);
                        cx.notify();
                        let h = host_toggle.clone();
                        let h_reload = host_toggle.clone();
                        let cmds = launch_toggle.clone();
                        cx.spawn(async move |weak, cx| {
                            let res = cx
                                .background_executor()
                                .spawn(async move {
                                    let (tgt, _) = build_hook_target(&*h, &cmds)?;
                                    if install {
                                        lyrel_foundation::core::agent_hooks::install_hooks(&tgt, ha)
                                    } else {
                                        lyrel_foundation::core::agent_hooks::uninstall_hooks(
                                            &tgt, ha,
                                        )
                                    }
                                })
                                .await;
                            let _ = weak.update(cx, |this, cx| {
                                this.page_integrations.busy.remove(&(selected_id, ha));
                                if let Err(e) = res {
                                    this.status_message = Some(format!("Hook error: {e}"));
                                }
                                this.page_integrations.hooks_by_host.remove(&selected_id);
                                this.page_integrations.host_errors.remove(&selected_id);
                                this.ensure_host_hooks_loaded(selected_id, h_reload, cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    }));

                let brand_disc = div()
                    .size(fs(20.))
                    .flex_shrink_0()
                    .rounded_full()
                    .overflow_hidden()
                    .bg(gpui_kit::rgb(mark.accent_rgb()))
                    .when(presets::needs_edge(mark.accent_rgb(), tk.page), |d| {
                        d.shadow(vec![kit::ring(tk.k15, 0.5, false)])
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(gpui_kit::img(mark.icon_path()).size(fs(20.)).object_fit(
                        if matches!(mark, CLIAgent::Kimi | CLIAgent::Hermes | CLIAgent::OpenCode) {
                            gpui_kit::ObjectFit::Cover
                        } else {
                            gpui_kit::ObjectFit::Contain
                        },
                    ));

                agent_rows = agent_rows.child(
                    h_flex()
                        .id(("agent-row", idx))
                        .test_support()
                        .min_h(fs(52.))
                        .py(fs(8.))
                        .gap(fs(12.))
                        .items_center()
                        .child(brand_disc)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(fs(2.))
                                .child(div().text_size(fs(13.)).text_color(tk.fg).child(name))
                                .child(
                                    div()
                                        .font_family(Tk::mono(cx))
                                        .text_size(fs(11.5))
                                        .text_color(tk.k45)
                                        .truncate()
                                        .child(entry.target_display.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap(fs(6.))
                                .items_center()
                                .when(is_busy, |r| {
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
                                .child(div().pl(fs(4.)).child(toggle)),
                        ),
                );
            }

            hooks_body = hooks_body.child(
                div()
                    .id("agent-hook-list")
                    .test_support()
                    .when(bounded, |c| {
                        c.max_h(fs(416.)).overflow_y_scroll().track_scroll(&scroll)
                    })
                    .child(agent_rows),
            );

            if none {
                hooks_body = hooks_body.child(
                    div()
                        .id("agent-hook-list-empty")
                        .test_support()
                        .h(fs(44.))
                        .flex()
                        .items_center()
                        .text_color(tk.k35)
                        .child(if ag_q.is_empty() {
                            t(L10nKey::SettingsNoAgentsInstalled).to_string()
                        } else {
                            t_fmt(L10nKey::SettingsNoAgentsMatch, &[("query", &ag_q)])
                        }),
                );
            }

            let rest = total_agents.saturating_sub(installed_count);
            if ag_q.is_empty() && rest > 0 {
                hooks_body = hooks_body.child(
                    h_flex()
                        .h(fs(40.))
                        .gap(fs(8.))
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page_integrations.show_all = !this.page_integrations.show_all;
                                this.page_integrations.touched.clear();
                                cx.notify();
                            })),
                        ),
                );
            }
        }

        let mut root_col = v_flex().w_full();

        if !only_modified && query_lower.is_empty() {
            root_col = root_col
                .child(kit::section_head(
                    t(L10nKey::SettingsAgentsIntro),
                    Some(t(L10nKey::SettingsAgentsIntroDesc).to_string()),
                    &tk,
                ))
                .child(hooks_body);
        }

        // 命令行分组（含 main 的 PATH 开关 + next 独有的资源管理器右键菜单）
        let cli_title = t(L10nKey::SettingsInstallCliOnPath);
        let cli_desc = t(L10nKey::SettingsCommandLineDesc);
        let show_cli = show_row(
            cli_title,
            cli_desc,
            cfg.install_cli_on_path != defaults.install_cli_on_path,
        );

        #[cfg(windows)]
        let exp_title = if is_zh {
            "资源管理器右键菜单"
        } else {
            "Explorer Context Menu"
        };
        #[cfg(windows)]
        let exp_desc = if is_zh {
            "在文件夹空白处右键添加“在 Lyrel 中打开”菜单项。"
        } else {
            "Add 'Open in Lyrel' to Windows File Explorer context menu."
        };
        #[cfg(windows)]
        let show_exp = show_row(exp_title, exp_desc, false);
        #[cfg(not(windows))]
        let show_exp = false;

        if show_cli || show_exp {
            root_col = root_col.child(section_heading(t(L10nKey::SettingsCommandLine), cx));
            if show_cli {
                root_col = root_col.child(pref_row(
                    cli_title,
                    cli_desc,
                    toggle_cfg(
                        "int-cli-path",
                        cfg.install_cli_on_path,
                        |c, v| {
                            c.install_cli_on_path = v;
                            std::thread::spawn(move || {
                                let _ = crate::core::cli_install::install(v);
                            });
                        },
                        cx,
                    ),
                    cx,
                ));
            }
            #[cfg(windows)]
            if show_exp {
                root_col = root_col.child(pref_row(
                    exp_title,
                    exp_desc,
                    h_flex()
                        .gap(fs(10.))
                        .items_center()
                        .child(
                            kit::button(
                                "int-exp-reg",
                                if is_zh { "注册" } else { "Register" },
                                BtnKind::Secondary,
                            )
                            .on_click(|_, _, _| {
                                let _ = crate::core::explorer_context_menu::register();
                            }),
                        )
                        .child(
                            kit::button(
                                "int-exp-unreg",
                                if is_zh { "移除" } else { "Remove" },
                                BtnKind::Link,
                            )
                            .on_click(|_, _, _| {
                                let _ = crate::core::explorer_context_menu::unregister();
                            }),
                        ),
                    cx,
                ));
            }
        }

        root_col.into_any_element()
    }
}

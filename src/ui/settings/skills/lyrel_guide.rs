//! Built-in Lyrel usage guide management card in Settings -> Skills.
//!
//! Uses `lyrel_core::core::lyrel_skill` (re-exported from `lyrel-protocol`) so the
//! resolved path, status, install/update, and uninstall semantics match `lyrel skill`
//! identically on both local and remote Hosts.

use super::{shell::MenuEntry, *};
use gpui_kit::component::{
    button::Button,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::rems;
use lyrel_core::core::agent_hooks::HookAgent;
use lyrel_core::core::lyrel_skill::{
    self, LyrelSkillState, LyrelSkillStatus, LyrelSkillTarget, RemoveOptions, SetupOptions,
};
use lyrel_ui_base::host_ops::HostOps;
use lyrel_ui_base::host_registry::HostRegistry;

#[cfg(test)]
#[path = "lyrel_guide_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GuideTargetChoice {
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
pub(super) struct LyrelGuideState {
    pub(super) generation: u64,
    pub(super) target: GuideTargetChoice,
    pub(super) loading: bool,
    pub(super) busy: bool,
    pub(super) status: Option<LyrelSkillStatus>,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
}

impl LyrelGuideState {
    pub(super) fn invalidate(&mut self) {
        self.generation += 1;
        self.loading = false;
        self.busy = false;
        self.status = None;
        self.notice = None;
        self.error = None;
    }

    pub(super) fn target_locked(&self) -> bool {
        self.busy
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

impl SettingsWindow {
    fn resolve_guide_target(&self) -> Result<LyrelSkillTarget, L10nKey> {
        let Some(s) = self.active_settings() else {
            return Err(L10nKey::SkillsNoMachine);
        };
        match s.skills.guide.target {
            GuideTargetChoice::Shared => Ok(LyrelSkillTarget::Shared),
            GuideTargetChoice::Agent(agent) => Ok(LyrelSkillTarget::Agent(agent)),
            GuideTargetChoice::Project => s
                .skills
                .project
                .clone()
                .map(LyrelSkillTarget::Project)
                .ok_or(L10nKey::SkillsLyrelGuideProjectRequired),
        }
    }

    pub(super) fn select_lyrel_guide_target(
        &mut self,
        target: GuideTargetChoice,
        cx: &mut Context<Self>,
    ) {
        if self.active_settings().is_some_and(|s| {
            s.skills.guide.busy
                || s.skills.install.target_locked()
                || s.skills.maintenance.target_locked()
        }) {
            return;
        }
        if let Some(s) = self.active_settings_mut() {
            if s.skills.guide.target == target {
                return;
            }
            s.skills.guide.target = target;
            s.skills.guide.status = None;
            s.skills.guide.notice = None;
            s.skills.guide.error = None;
        }
        self.refresh_lyrel_guide(cx);
    }

    pub(super) fn refresh_lyrel_guide(&mut self, cx: &mut Context<Self>) {
        let launches = cx.global::<Config>().agent_launch.clone();
        let target = match self.resolve_guide_target() {
            Ok(target) => target,
            Err(key) => {
                if let Some(s) = self.active_settings_mut() {
                    s.skills.guide.generation += 1;
                    s.skills.guide.loading = false;
                    s.skills.guide.status = None;
                    s.skills.guide.error = None;
                    s.skills.guide.notice = Some(t(key).to_string());
                }
                cx.notify();
                return;
            }
        };
        let Some(s) = self.active_settings_mut() else {
            return;
        };
        s.skills.guide.generation += 1;
        let (session, generation, host_id) =
            (s.skills.session, s.skills.guide.generation, s.skills.host);
        s.skills.guide.loading = true;
        s.skills.guide.error = None;

        let Some(host) = HostRegistry::get(cx, host_id).filter(|host| host.is_connected()) else {
            if let Some(s) = self.active_settings_mut() {
                s.skills.guide.loading = false;
                s.skills.guide.status = None;
                s.skills.guide.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            }
            cx.notify();
            return;
        };

        HostOps::run(
            host,
            cx,
            move |host| lyrel_skill::status(host, Some(&launches), &target),
            move |this, result: io::Result<LyrelSkillStatus>, cx| {
                let Some(s) = this.active_settings_mut().filter(|s| {
                    s.navigation.section() == SettingsSection::Skills
                        && s.skills.session == session
                        && s.skills.guide.generation == generation
                        && s.skills.host == host_id
                }) else {
                    return;
                };
                s.skills.guide.loading = false;
                match result {
                    Ok(status) => {
                        s.skills.guide.status = Some(status);
                        s.skills.guide.error = None;
                    }
                    Err(err) => {
                        s.skills.guide.status = None;
                        s.skills.guide.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn install_lyrel_guide(&mut self, cx: &mut Context<Self>) {
        if self.active_settings().is_some_and(|s| s.skills.guide.busy) {
            return;
        }
        let launches = cx.global::<Config>().agent_launch.clone();
        let target = match self.resolve_guide_target() {
            Ok(target) => target,
            Err(key) => {
                if let Some(s) = self.active_settings_mut() {
                    s.skills.guide.notice = Some(t(key).to_string());
                }
                cx.notify();
                return;
            }
        };
        let Some(s) = self.active_settings_mut() else {
            return;
        };
        s.skills.guide.generation += 1;
        let (session, generation, host_id) =
            (s.skills.session, s.skills.guide.generation, s.skills.host);
        s.skills.guide.busy = true;
        s.skills.guide.error = None;
        s.skills.guide.notice = None;

        let Some(host) = HostRegistry::get(cx, host_id).filter(|host| host.is_connected()) else {
            if let Some(s) = self.active_settings_mut() {
                s.skills.guide.busy = false;
                s.skills.guide.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            }
            cx.notify();
            return;
        };

        HostOps::run(
            host,
            cx,
            move |host| lyrel_skill::setup(host, Some(&launches), &target, SetupOptions::default()),
            move |this, result, cx| {
                let Some(s) = this.active_settings_mut().filter(|s| {
                    s.navigation.section() == SettingsSection::Skills
                        && s.skills.session == session
                        && s.skills.guide.generation == generation
                        && s.skills.host == host_id
                }) else {
                    return;
                };
                s.skills.guide.busy = false;
                match result {
                    Ok(_outcome) => {
                        s.skills.guide.error = None;
                        this.refresh_lyrel_guide(cx);
                        this.refresh_skills(cx);
                    }
                    Err(err) => {
                        s.skills.guide.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        );
        cx.notify();
    }

    pub(super) fn uninstall_lyrel_guide(&mut self, cx: &mut Context<Self>) {
        if self.active_settings().is_some_and(|s| s.skills.guide.busy) {
            return;
        }
        let launches = cx.global::<Config>().agent_launch.clone();
        let target = match self.resolve_guide_target() {
            Ok(target) => target,
            Err(key) => {
                if let Some(s) = self.active_settings_mut() {
                    s.skills.guide.notice = Some(t(key).to_string());
                }
                cx.notify();
                return;
            }
        };
        let Some(s) = self.active_settings_mut() else {
            return;
        };
        s.skills.guide.generation += 1;
        let (session, generation, host_id) =
            (s.skills.session, s.skills.guide.generation, s.skills.host);
        s.skills.guide.busy = true;
        s.skills.guide.error = None;
        s.skills.guide.notice = None;

        let Some(host) = HostRegistry::get(cx, host_id).filter(|host| host.is_connected()) else {
            if let Some(s) = self.active_settings_mut() {
                s.skills.guide.busy = false;
                s.skills.guide.error = Some(t(L10nKey::SkillsNoMachine).to_string());
            }
            cx.notify();
            return;
        };

        HostOps::run(
            host,
            cx,
            move |host| {
                lyrel_skill::remove(host, Some(&launches), &target, RemoveOptions::default())
            },
            move |this, result, cx| {
                let Some(s) = this.active_settings_mut().filter(|s| {
                    s.navigation.section() == SettingsSection::Skills
                        && s.skills.session == session
                        && s.skills.guide.generation == generation
                        && s.skills.host == host_id
                }) else {
                    return;
                };
                s.skills.guide.busy = false;
                match result {
                    Ok(outcome) => {
                        s.skills.guide.error = None;
                        if !outcome.preserved_files.is_empty() {
                            s.skills.guide.notice = Some(t_fmt(
                                L10nKey::SkillsLyrelGuidePreserved,
                                &[("files", &outcome.preserved_files.join(", "))],
                            ));
                        }
                        this.refresh_lyrel_guide(cx);
                        this.refresh_skills(cx);
                    }
                    Err(err) => {
                        s.skills.guide.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        );
        cx.notify();
    }

    pub(super) fn render_lyrel_guide_card(
        &self,
        locked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.active_settings().unwrap().skills;
        let guide = &state.guide;
        let host_id = state.host;
        let connected = machines_connected(cx, host_id);
        let machines = self.agent_hooks_machines(cx);
        let host_label: SharedString = machines
            .iter()
            .find(|m| m.host == host_id)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| t(L10nKey::SkillsNoMachine).to_string())
            .into();

        let busy = locked || guide.busy || guide.loading;
        let status = guide.status.as_ref();
        let status_label: SharedString = if guide.loading {
            t(L10nKey::SkillsLoading).into()
        } else if let Some(st) = status {
            t(guide_state_key(st.state)).into()
        } else {
            t(L10nKey::SkillsUnknown).into()
        };
        let status_color = match status.map(|s| s.state) {
            Some(LyrelSkillState::Installed) => cx.theme().primary,
            Some(
                LyrelSkillState::Outdated | LyrelSkillState::Modified | LyrelSkillState::Foreign,
            ) => cx.theme().warning,
            _ => cx.theme().muted_foreground,
        };

        let can_install = connected
            && !busy
            && matches!(
                status.map(|s| s.state),
                Some(LyrelSkillState::NotInstalled | LyrelSkillState::Outdated)
            );
        let can_uninstall = connected
            && !busy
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

        let current_choice = guide.target;
        let mut target_choices = vec![GuideTargetChoice::Shared];
        for agent in HookAgent::ALL {
            target_choices.push(GuideTargetChoice::Agent(agent));
        }
        target_choices.push(GuideTargetChoice::Project);
        let target_entries: Vec<MenuEntry> = target_choices
            .into_iter()
            .map(|choice| {
                MenuEntry::item(
                    choice.label(),
                    choice == current_choice,
                    move |this, _, cx| {
                        this.select_lyrel_guide_target(choice, cx);
                    },
                )
            })
            .collect();
        let current_target_label = current_choice.label();

        let target_picker = Button::new("skills-lyrel-guide-target")
            .small()
            .ghost()
            .w(rems(13.))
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
                    .gap_2()
                    .child(div().flex_1().truncate().child(current_target_label))
                    .child(Icon::new(gpui_kit::component::IconName::ChevronDown).small()),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, {
                let app = cx.entity().downgrade();
                move |mut menu, _, _| {
                    for entry in &target_entries {
                        if let MenuEntry::Item {
                            label,
                            checked,
                            on_pick,
                            ..
                        } = entry
                        {
                            let app = app.clone();
                            let on_pick = on_pick.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label.clone())
                                    .checked(*checked)
                                    .on_click(move |_, window, cx| {
                                        let _ = app.update(cx, |app, cx| on_pick(app, window, cx));
                                    }),
                            );
                        }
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
            .gap_1()
            .px_3()
            .py_2()
            .mb_2()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary.opacity(0.35))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t(L10nKey::SkillsLyrelGuideTitle)),
                            )
                            .child(
                                div()
                                    .id("skills-lyrel-guide-status")
                                    .test_support()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(status_color)
                                    .child(status_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(target_picker)
                            .child(
                                Button::new("skills-lyrel-guide-install")
                                    .small()
                                    .primary()
                                    .label(install_label)
                                    .disabled(!can_install)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_lyrel_guide(cx);
                                    })),
                            )
                            .child(
                                Button::new("skills-lyrel-guide-uninstall")
                                    .small()
                                    .ghost()
                                    .label(t(L10nKey::SkillsLyrelGuideUninstall))
                                    .disabled(!can_uninstall)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.uninstall_lyrel_guide(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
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
            .when_some(guide.notice.clone(), |card, notice| {
                card.child(
                    div()
                        .id("skills-lyrel-guide-notice")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(notice),
                )
            })
            .when_some(guide.error.clone(), |card, err| {
                card.child(
                    div()
                        .id("skills-lyrel-guide-error")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .into_any_element()
    }
}

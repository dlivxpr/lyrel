//! SSH Connection Manager UI backed by `Config.ssh_profiles`, `~/.ssh/config`
//! discovery (`lyrel_ui_base::ssh_config`), and `crate::core::keychain`.
//!
//! Launches either **Managed Next Remote** (`Route::Managed`) or **Bare SSH**
//! (`Route::BareSsh`) workspaces cleanly.

use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, BorrowAppContext as _, Context, ElementId, Entity,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use lyrel_foundation::core::ssh_profile::SshProfile;
use lyrel_wire::terminal::{ManagedSsh, SshHost};

use crate::core::keychain::{CredentialStore, OsCredentialStore};
use crate::ui::next_terminal::Route;

/// Callback invoked when the user launches a Managed or Bare SSH connection.
pub(crate) type LaunchSshHandler = Arc<dyn Fn(Route, &mut Window, &mut App) + Send + Sync>;

/// Interactive SSH profile manager & quick-connect panel.
pub(crate) struct SshConnectPanel {
    profiles: Vec<SshProfile>,
    ssh_config_profiles: Vec<SshProfile>,
    name_input: Entity<InputState>,
    host_input: Entity<InputState>,
    user_input: Entity<InputState>,
    port_input: Entity<InputState>,
    password_input: Entity<InputState>,
    status_message: Option<String>,
    on_launch: Option<LaunchSshHandler>,
}

#[allow(dead_code)]
impl SshConnectPanel {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let profiles = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|cfg| cfg.ssh_profiles.clone())
            .unwrap_or_default();
        let ssh_config_profiles = lyrel_ui_base::ssh_config::import_profiles()
            .into_iter()
            .map(|h| h.profile)
            .take(40)
            .collect();
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Profile name"));
        let host_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Hostname or IP (e.g. prod.dev)"));
        let user_input = cx.new(|cx| InputState::new(window, cx).placeholder("User (e.g. root)"));
        let port_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("22");
            input.set_value("22".to_string(), window, cx);
            input
        });
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional password (stored in OS Keychain)")
                .masked(true)
        });
        Self {
            profiles,
            ssh_config_profiles,
            name_input,
            host_input,
            user_input,
            port_input,
            password_input,
            status_message: None,
            on_launch: None,
        }
    }

    pub(crate) fn set_launch_handler(&mut self, handler: LaunchSshHandler) {
        self.on_launch = Some(handler);
    }

    pub(crate) fn profiles(&self) -> &[SshProfile] {
        &self.profiles
    }

    pub(crate) fn add_profile(
        &mut self,
        profile: SshProfile,
        password: Option<&str>,
        store: &dyn CredentialStore,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if profile.host.trim().is_empty() {
            anyhow::bail!("SSH host cannot be empty");
        }
        let mut profile = profile;
        if let Some(secret) = password.filter(|s| !s.is_empty()) {
            let user = if profile.user.is_empty() {
                "root"
            } else {
                profile.user.as_str()
            };
            let cref = store.set_password(user, &profile.host, profile.port, secret)?;
            profile.credential_ref = Some(cref);
        }
        self.profiles.push(profile.clone());
        if cx.has_global::<lyrel_ui_base::config::Config>() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.ssh_profiles.push(profile);
                let _ = cfg.save();
            });
        }
        self.status_message = Some("Saved SSH profile".into());
        cx.notify();
        Ok(())
    }

    fn build_ssh_host(profile: &SshProfile) -> SshHost {
        let known_hosts = lyrel_foundation::core::config::config_dir_path()
            .map(|d| d.join("known_hosts"))
            .unwrap_or_default();
        let identity = profile
            .expanded_identity_files()
            .into_iter()
            .next()
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        SshHost {
            host: profile.host.clone(),
            port: profile.port,
            user: lyrel_foundation::core::ssh_profile::login_user(&profile.user),
            identity,
            known_hosts,
            passphrase: None,
            password: None,
        }
    }

    pub(crate) fn build_managed_route(profile: &SshProfile) -> Route {
        Route::Managed(ManagedSsh {
            host: Self::build_ssh_host(profile),
            runtime: String::new(),
            state: String::new(),
        })
    }

    pub(crate) fn build_bare_route(profile: &SshProfile) -> Route {
        Route::BareSsh(Self::build_ssh_host(profile))
    }
}

impl Render for SshConnectPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut form = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("New SSH Profile (OS Keychain)"),
            )
            .child(Input::new(&self.name_input))
            .child(Input::new(&self.host_input))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.user_input)))
                    .child(
                        div()
                            .w(gpui_kit::px(64.0))
                            .child(Input::new(&self.port_input)),
                    ),
            )
            .child(Input::new(&self.password_input))
            .child(
                div()
                    .id("ssh-save-profile")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let host = this.host_input.read(cx).value().trim().to_string();
                            let name_raw = this.name_input.read(cx).value().trim().to_string();
                            let user = this.user_input.read(cx).value().trim().to_string();
                            let port = this
                                .port_input
                                .read(cx)
                                .value()
                                .trim()
                                .parse::<u16>()
                                .unwrap_or(22);
                            let pw = this.password_input.read(cx).value().to_string();
                            let mut profile = SshProfile::new(if name_raw.is_empty() {
                                host.clone()
                            } else {
                                name_raw
                            });
                            profile.host = host;
                            profile.user = user;
                            profile.port = port;
                            let store = OsCredentialStore;
                            match this.add_profile(
                                profile,
                                (!pw.is_empty()).then_some(pw.as_str()),
                                &store,
                                cx,
                            ) {
                                Ok(()) => {
                                    this.password_input.update(cx, |inp, cx| {
                                        inp.set_value(String::new(), window, cx);
                                    });
                                }
                                Err(err) => {
                                    this.status_message = Some(format!("{err}"));
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    .child("Save Profile"),
            );

        if let Some(status) = &self.status_message {
            form = form.child(div().text_xs().text_color(theme.info).child(status.clone()));
        }

        let mut list = div()
            .id("ssh-profiles-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_2();
        for (idx, profile) in self.profiles.iter().enumerate() {
            let managed = Self::build_managed_route(profile);
            let bare = Self::build_bare_route(profile);
            let has_keychain = profile.credential_ref.is_some();
            let label = format!(
                "{}{} ({}@{}:{})",
                profile.name,
                if has_keychain { " 🔑" } else { "" },
                if profile.user.is_empty() {
                    "default"
                } else {
                    profile.user.as_str()
                },
                profile.host,
                profile.port
            );
            list = list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ssh-prof-{idx}"
                    ))))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_xs()
                    .child(div().flex_1().truncate().child(label))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "ssh-managed-{idx}"
                                    ))))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            if let Some(handler) = this.on_launch.clone() {
                                                handler(managed.clone(), window, cx);
                                            }
                                        }),
                                    )
                                    .child("Managed"),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "ssh-bare-{idx}"
                                    ))))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(theme.background)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            if let Some(handler) = this.on_launch.clone() {
                                                handler(bare.clone(), window, cx);
                                            }
                                        }),
                                    )
                                    .child("Bare SSH"),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "ssh-del-{idx}"
                                    ))))
                                    .px_1()
                                    .py_0p5()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.text_color(theme.danger))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if idx < this.profiles.len() {
                                                this.profiles.remove(idx);
                                                if cx.has_global::<lyrel_ui_base::config::Config>()
                                                {
                                                    let updated = this.profiles.clone();
                                                    cx.update_global::<
                                                        lyrel_ui_base::config::Config,
                                                        _,
                                                    >(|cfg, _| {
                                                        cfg.ssh_profiles = updated;
                                                        let _ = cfg.save();
                                                    });
                                                }
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child("×"),
                            ),
                    ),
            );
        }

        if !self.ssh_config_profiles.is_empty() {
            list = list.child(
                div()
                    .flex_none()
                    .pt_2()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "~/.ssh/config ({})",
                        self.ssh_config_profiles.len()
                    )),
            );
            for (c_ix, cfg_prof) in self.ssh_config_profiles.iter().enumerate() {
                let managed = Self::build_managed_route(cfg_prof);
                let bare = Self::build_bare_route(cfg_prof);
                let import_prof = cfg_prof.clone();
                let desc = format!(
                    "{} ({}@{}:{})",
                    cfg_prof.name,
                    if cfg_prof.user.is_empty() {
                        "default"
                    } else {
                        cfg_prof.user.as_str()
                    },
                    cfg_prof.host,
                    cfg_prof.port
                );
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "ssh-cfg-row-{c_ix}"
                        ))))
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .p_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.border.opacity(0.6))
                        .text_xs()
                        .child(div().flex_1().truncate().child(desc))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "ssh-cfg-import-{c_ix}"
                                        ))))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                let store = OsCredentialStore;
                                                let _ = this.add_profile(
                                                    import_prof.clone(),
                                                    None,
                                                    &store,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("+ Save"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "ssh-cfg-managed-{c_ix}"
                                        ))))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.primary)
                                        .text_color(theme.primary_foreground)
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                if let Some(handler) = this.on_launch.clone() {
                                                    handler(managed.clone(), window, cx);
                                                }
                                            }),
                                        )
                                        .child("Managed"),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "ssh-cfg-bare-{c_ix}"
                                        ))))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                if let Some(handler) = this.on_launch.clone() {
                                                    handler(bare.clone(), window, cx);
                                                }
                                            }),
                                        )
                                        .child("Bare"),
                                ),
                        ),
                );
            }
        }

        div()
            .id("ssh-connect-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(form)
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::keychain::InMemoryCredentialStore;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn ssh_connect_stores_keychain_ref_and_builds_managed_and_bare_routes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let store = InMemoryCredentialStore::new();
        let (panel, cx) = cx.add_window_view(SshConnectPanel::new);
        panel.update_in(cx, |this, _window, cx| {
            let mut p = SshProfile::new("prod");
            p.host = "prod.example.com".into();
            p.user = "deploy".into();
            p.port = 2222;
            this.add_profile(p, Some("topsecret"), &store, cx).unwrap();
            assert_eq!(this.profiles().len(), 1);
            assert!(this.profiles()[0].credential_ref.is_some());
            assert_eq!(
                store
                    .password_for("deploy", "prod.example.com", 2222)
                    .unwrap()
                    .as_deref(),
                Some("topsecret")
            );
            assert!(!SshConnectPanel::build_managed_route(&this.profiles()[0]).is_bare_ssh());
            assert!(SshConnectPanel::build_bare_route(&this.profiles()[0]).is_bare_ssh());
        });
    }
}

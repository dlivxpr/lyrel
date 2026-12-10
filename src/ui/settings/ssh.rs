//! 设置页「ssh」分组：主机列表（最近/全部/分组折叠、行内详情与编辑、凭据读写）、SSH Agent 与安全开关。

use std::collections::HashSet;

use gpui_kit::KeyDownEvent;
use lyrel_foundation::core::keychain::{CredentialRef, key_account_from_contents};
use lyrel_foundation::core::ssh_agent::{SshAgentStatus, probe_local_ssh_agent};
#[cfg(not(test))]
use lyrel_foundation::core::ssh_profile::default_identity_candidates;
use lyrel_foundation::core::ssh_profile::{
    AuthMode, SshProfile, expand_identity_placeholders, expand_tilde, login_user, to_connect_string,
};
use lyrel_ui_base::i18n::{t_fmt, t_plural};
use uuid::Uuid;

use super::kit::{self, BtnKind, Tk, fs};
use super::*;
use crate::core::keychain::{CredentialStore as _, OsCredentialStore};

/// How many hosts the page shows before "Show all".
const RECENT_HOSTS: usize = 5;
const DEFAULT_SSH_PORT: u16 = 22;
const SSH_LABEL_W: f32 = 96.;
const FORM_FIELD_W: f32 = 340.;
const DEFAULT_KEY_HINT: &str = "~/.ssh/id_ed25519";

/// This page's own state; add fields here instead of touching `SettingsView`.
#[derive(Default)]
pub(super) struct State {
    open: Option<Uuid>,
    form: Option<SshProfileForm>,
    show_all: bool,
    collapsed_groups: HashSet<String>,
    confirm_remove: bool,
    copied: Option<Uuid>,
    list_scroll: gpui_kit::ScrollHandle,
    agent_status: Option<SshAgentStatus>,
    probing_agent: bool,
    agent_probe_seq: u64,
}

struct SshProfileForm {
    editing: Uuid,
    original: SshProfile,
    carry_group: Option<String>,
    carry_credential_ref: Option<CredentialRef>,
    auth: AuthMode,

    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    identity_files: Entity<InputState>,
    passphrase: Entity<InputState>,
    jump: Entity<InputState>,

    loaded_password: String,
    loaded_passphrase: String,
    loaded_endpoint: (String, String, u16),
    loaded_key: Option<String>,

    _subs: Vec<Subscription>,
}

impl SshProfileForm {
    fn core_is_blank(&self, cx: &App) -> bool {
        [&self.name, &self.host, &self.user]
            .iter()
            .all(|e| e.read(cx).value().trim().is_empty())
    }

    fn secrets_changed(&self, cx: &App) -> bool {
        self.password.read(cx).value().as_ref() != self.loaded_password
            || self.passphrase.read(cx).value().as_ref() != self.loaded_passphrase
    }

    fn wants_password(&self) -> bool {
        matches!(self.auth, AuthMode::Auto | AuthMode::Password)
    }

    fn wants_passphrase(&self) -> bool {
        matches!(self.auth, AuthMode::Auto | AuthMode::PublicKey) && self.loaded_key.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SshFieldError {
    HostMissing,
    PortRange,
    JumpUnknown(String),
    JumpIsSelf,
}

impl SshFieldError {
    fn message(&self) -> String {
        match self {
            Self::HostMissing => t(L10nKey::SettingsHostRequired).to_string(),
            Self::PortRange => t(L10nKey::SettingsPortInvalid).to_string(),
            Self::JumpUnknown(name) => {
                t_fmt(L10nKey::SettingsJumpHostUnknown, &[("jump_name", name)])
            }
            Self::JumpIsSelf => t(L10nKey::SettingsJumpHostSelf).to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SshFormErrors {
    host: Option<SshFieldError>,
    port: Option<SshFieldError>,
    jump: Option<SshFieldError>,
}

impl SshFormErrors {
    fn is_empty(&self) -> bool {
        self.host.is_none() && self.port.is_none() && self.jump.is_none()
    }
}

enum HostLine {
    Head {
        key: String,
        count: usize,
        collapsed: bool,
    },
    Host(Box<SshProfile>),
}

fn ssh_group_key(p: &SshProfile) -> &str {
    p.group.as_deref().unwrap_or("")
}

fn ssh_group_label(key: &str) -> &str {
    match key {
        lyrel_ui_base::ssh_config::IMPORTED_GROUP => "~/.ssh/config",
        "" => t(L10nKey::SettingsInLyrel),
        other => other,
    }
}

fn ssh_group_rank(key: &str) -> u8 {
    match key {
        lyrel_ui_base::ssh_config::IMPORTED_GROUP => 0,
        "" => 2,
        _ => 1,
    }
}

fn ssh_row_matches(p: &SshProfile, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let hit = |s: &str| s.to_lowercase().contains(query);
    hit(&p.name) || hit(&p.host) || hit(&p.user) || hit(&p.port.to_string())
}

fn host_title(p: &SshProfile) -> String {
    if p.name.is_empty() {
        to_connect_string(p)
    } else {
        p.name.clone()
    }
}

fn host_address(p: &SshProfile, profiles: &[SshProfile]) -> String {
    let mut addr = String::new();
    if !p.user.is_empty() {
        addr.push_str(&p.user);
        addr.push('@');
    }
    addr.push_str(&p.host);
    if p.port != DEFAULT_SSH_PORT {
        addr.push_str(&format!(":{}", p.port));
    }
    if let Some(jump) = p
        .jump_host
        .and_then(|j| profiles.iter().find(|q| q.id == j).map(host_title))
    {
        addr.push_str(&format!("  via {jump}"));
    }
    addr
}

fn ssh_command(p: &SshProfile) -> String {
    let mut cmd = String::from("ssh");
    if p.port != DEFAULT_SSH_PORT {
        cmd.push_str(&format!(" -p {}", p.port));
    }
    if let Some(key) = p.identity_files.first() {
        cmd.push_str(&format!(" -i {key}"));
    }
    cmd.push(' ');
    if !p.user.is_empty() {
        cmd.push_str(&p.user);
        cmd.push('@');
    }
    cmd.push_str(&p.host);
    cmd
}

fn parse_port(s: &str) -> Option<u16> {
    s.trim().parse::<u16>().ok().filter(|p| *p > 0)
}

fn split_list(s: &str) -> Vec<String> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn stored_password(profile: &SshProfile) -> String {
    if profile.host.trim().is_empty() {
        return String::new();
    }
    OsCredentialStore
        .password_for(&profile.user, &profile.host, profile.port)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn first_readable_key_in(files: &[String], host: &str, user: &str) -> Option<String> {
    let candidates: Vec<String> = if files.is_empty() {
        #[cfg(not(test))]
        {
            default_identity_candidates()
        }
        #[cfg(test)]
        {
            Vec::new()
        }
    } else {
        files
            .iter()
            .map(|f| expand_identity_placeholders(f, host, user))
            .collect()
    };
    candidates
        .into_iter()
        .find(|p| std::fs::metadata(p).is_ok())
}

fn stored_passphrase(key_path: &str) -> String {
    let path = expand_tilde(key_path);
    let Ok(bytes) = std::fs::read(&path) else {
        return String::new();
    };
    OsCredentialStore
        .passphrase_for_key(&key_account_from_contents(&bytes))
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn seed_hinted(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
    value: &str,
    placeholder: &str,
) -> Entity<InputState> {
    let v = value.to_string();
    let p = placeholder.to_string();
    cx.new(|cx| InputState::new(window, cx).placeholder(p).default_value(v))
}

fn seed_input(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
    value: &str,
) -> Entity<InputState> {
    let v = value.to_string();
    cx.new(|cx| InputState::new(window, cx).default_value(v))
}

impl SettingsView {
    fn ssh_clear_agent_status(&mut self) {
        self.page_ssh.agent_probe_seq = self.page_ssh.agent_probe_seq.wrapping_add(1);
        self.page_ssh.agent_status = None;
        self.page_ssh.probing_agent = false;
    }

    fn ssh_probe_agent(&mut self, cx: &mut Context<Self>) {
        self.page_ssh.agent_probe_seq = self.page_ssh.agent_probe_seq.wrapping_add(1);
        let seq = self.page_ssh.agent_probe_seq;
        self.page_ssh.probing_agent = true;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let status = cx
                .background_executor()
                .spawn(async move { probe_local_ssh_agent() })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_ssh.agent_probe_seq != seq {
                    return;
                }
                this.page_ssh.probing_agent = false;
                this.page_ssh.agent_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    fn ssh_form_load(
        &mut self,
        profile: &SshProfile,
        profiles: &[SshProfile],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let jump_name = profile
            .jump_host
            .and_then(|id| profiles.iter().find(|p| p.id == id).map(|p| p.name.clone()))
            .unwrap_or_default();

        let name = seed_hinted(window, cx, &profile.name, t(L10nKey::SettingsNameHint));
        let host = seed_hinted(window, cx, &profile.host, t(L10nKey::SettingsHostHint));
        let port = seed_input(window, cx, &profile.port.to_string());
        let user = seed_hinted(window, cx, &profile.user, t(L10nKey::SettingsUserHint));
        let jump = seed_input(window, cx, &jump_name);
        let identity_files = seed_hinted(
            window,
            cx,
            &profile.identity_files.join(", "),
            DEFAULT_KEY_HINT,
        );

        let loaded_password = stored_password(profile);
        let loaded_key =
            first_readable_key_in(&profile.identity_files, &profile.host, &profile.user);
        let loaded_passphrase = loaded_key
            .as_deref()
            .map(stored_passphrase)
            .unwrap_or_default();

        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t(L10nKey::SettingsPasswordHint))
                .default_value(loaded_password.clone())
        });
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t(L10nKey::SettingsPasswordHint))
                .default_value(loaded_passphrase.clone())
        });

        let mut subs = Vec::new();
        for input in [&identity_files, &host, &user] {
            subs.push(
                cx.subscribe_in(input, window, |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        this.ssh_resync_key_passphrase(window, cx);
                    }
                }),
            );
        }
        for input in [
            &name,
            &host,
            &port,
            &user,
            &jump,
            &password,
            &passphrase,
            &identity_files,
        ] {
            subs.push(
                cx.subscribe_in(input, window, |_, _, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }),
            );
        }

        let editing = profile.id;
        let known = profiles.iter().any(|p| p.id == editing);
        self.page_ssh.form = Some(SshProfileForm {
            editing,
            original: profile.clone(),
            carry_group: profile.group.clone(),
            carry_credential_ref: profile.credential_ref.clone(),
            auth: profile.auth,
            name,
            host,
            port,
            user,
            password,
            identity_files,
            passphrase,
            jump,
            loaded_password,
            loaded_passphrase,
            loaded_endpoint: (profile.user.clone(), profile.host.clone(), profile.port),
            loaded_key,
            _subs: subs,
        });
        self.page_ssh.confirm_remove = false;
        self.page_ssh.open = known.then_some(editing);
        cx.notify();
    }

    fn ssh_resync_key_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.page_ssh.form.as_ref() else {
            return;
        };
        let files = split_list(&form.identity_files.read(cx).value());
        let host = form.host.read(cx).value().trim().to_string();
        let user = form.user.read(cx).value().trim().to_string();
        let key = first_readable_key_in(&files, &host, &user);
        if key == form.loaded_key {
            return;
        }
        let stored = key.as_deref().map(stored_passphrase).unwrap_or_default();
        let untouched = form.passphrase.read(cx).value().as_ref() == form.loaded_passphrase;
        let input = form.passphrase.clone();
        if let Some(form) = self.page_ssh.form.as_mut() {
            form.loaded_key = key;
            form.loaded_passphrase = stored.clone();
        }
        if untouched {
            input.update(cx, |i, cx| i.set_value(stored, window, cx));
        }
        cx.notify();
    }

    fn ssh_form_collect(
        &self,
        profiles: &[SshProfile],
        cx: &App,
    ) -> Option<(SshProfile, SshFormErrors)> {
        let form = self.page_ssh.form.as_ref()?;
        let val = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();

        let mut errors = SshFormErrors::default();
        let host = val(&form.host);
        if host.is_empty() {
            errors.host = Some(SshFieldError::HostMissing);
        }
        let port_text = val(&form.port);
        let port = if port_text.is_empty() {
            DEFAULT_SSH_PORT
        } else {
            parse_port(&port_text).unwrap_or_else(|| {
                errors.port = Some(SshFieldError::PortRange);
                DEFAULT_SSH_PORT
            })
        };
        let jump_text = val(&form.jump);
        let jump_host = if jump_text.is_empty() {
            None
        } else if let Some(found) = profiles.iter().find(|p| {
            p.name.eq_ignore_ascii_case(&jump_text) || p.host.eq_ignore_ascii_case(&jump_text)
        }) {
            if found.id == form.editing {
                errors.jump = Some(SshFieldError::JumpIsSelf);
                None
            } else {
                Some(found.id)
            }
        } else {
            errors.jump = Some(SshFieldError::JumpUnknown(jump_text));
            None
        };

        let mut profile = form.original.clone();
        profile.id = form.editing;
        profile.name = val(&form.name);
        profile.group = form.carry_group.clone();
        profile.host = host;
        profile.port = port;
        profile.user = val(&form.user);
        profile.jump_host = jump_host;
        profile.identity_files = split_list(&form.identity_files.read(cx).value());
        profile.credential_ref = form.carry_credential_ref.clone();
        profile.auth = form.auth;

        Some((profile, errors))
    }

    fn ssh_form_dirty(&self, profiles: &[SshProfile], cx: &App) -> bool {
        let Some(form) = self.page_ssh.form.as_ref() else {
            return false;
        };
        let saved = profiles.iter().find(|p| p.id == form.editing).cloned();
        self.ssh_form_collect(profiles, cx)
            .map(|(profile, _)| profile)
            != saved
            || form.secrets_changed(cx)
    }

    fn ssh_save_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let profiles = cx
            .try_global::<Config>()
            .map(|c| c.ssh_profiles.clone())
            .unwrap_or_default();
        let Some((mut profile, errors)) = self.ssh_form_collect(&profiles, cx) else {
            return;
        };
        if !errors.is_empty() {
            cx.notify();
            return;
        }

        // Persist secrets to OS credential vault.
        if let Some(form) = self.page_ssh.form.as_ref() {
            let typed = form.password.read(cx).value().to_string();
            let typed_passphrase = form.passphrase.read(cx).value().to_string();
            let (old_user, old_host, old_port) = form.loaded_endpoint.clone();
            let was = form.loaded_password.clone();
            let was_passphrase = form.loaded_passphrase.clone();
            let moved = (old_user.as_str(), old_host.as_str(), old_port)
                != (profile.user.as_str(), profile.host.as_str(), profile.port);

            let drop_old = !was.is_empty() && (moved || typed.is_empty());
            let store = !typed.is_empty() && (typed != was || moved);
            if drop_old
                && !old_host.trim().is_empty()
                && !profiles.iter().any(|p| {
                    p.id != profile.id
                        && p.user == old_user
                        && p.host == old_host
                        && p.port == old_port
                })
            {
                let _ = OsCredentialStore.delete_password(&old_user, &old_host, old_port);
            }
            if store && !profile.host.trim().is_empty() {
                if let Ok(cref) = OsCredentialStore.set_password(
                    &profile.user,
                    &profile.host,
                    profile.port,
                    &typed,
                ) {
                    profile.credential_ref = Some(cref);
                }
            } else if typed.is_empty() {
                profile.credential_ref = None;
            }

            let key = first_readable_key_in(&profile.identity_files, &profile.host, &profile.user);
            if typed_passphrase != was_passphrase
                && let Some(key_path) = key.as_deref()
                && let Ok(bytes) = std::fs::read(expand_tilde(key_path))
            {
                let account = key_account_from_contents(&bytes);
                if typed_passphrase.is_empty() {
                    let _ = OsCredentialStore.delete_key_passphrase(&account);
                } else {
                    let _ = OsCredentialStore.set_key_passphrase(&account, &typed_passphrase);
                }
            }
        }

        let id = profile.id;
        self.mutate_config(window, cx, |c| {
            if let Some(slot) = c.ssh_profiles.iter_mut().find(|p| p.id == id) {
                *slot = profile;
            } else {
                c.ssh_profiles.push(profile);
            }
        });
        self.page_ssh.form = None;
        self.page_ssh.confirm_remove = false;
        self.page_ssh.open = Some(id);
        cx.notify();
    }

    fn ssh_delete_profile(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        // Forget credentials not shared by any other profile.
        if let Some(cfg) = cx.try_global::<Config>() {
            let endpoint = cfg
                .ssh_profiles
                .iter()
                .find(|p| p.id == id)
                .map(|p| (p.user.clone(), p.host.clone(), p.port));
            if let Some((user, host, port)) = endpoint {
                let shared = cfg
                    .ssh_profiles
                    .iter()
                    .any(|p| p.id != id && p.user == user && p.host == host && p.port == port);
                if !shared && !host.trim().is_empty() {
                    let _ = OsCredentialStore.delete_password(&user, &host, port);
                }
            }
        }
        self.mutate_config(window, cx, |c| {
            c.ssh_profiles.retain(|p| p.id != id);
            c.ssh_profile_frecency.remove(&id);
        });
        if self.page_ssh.form.as_ref().is_some_and(|f| f.editing == id) {
            self.page_ssh.form = None;
        }
        if self.page_ssh.open == Some(id) {
            self.page_ssh.open = None;
        }
        self.page_ssh.confirm_remove = false;
        cx.notify();
    }

    fn ssh_import_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let report = lyrel_ui_base::ssh_config::import_report();
        let source = report.source.display().to_string();
        if !report.source_read {
            self.status_message = Some(t_fmt(
                L10nKey::SettingsImportUnreadable,
                &[("path", &source)],
            ));
            cx.notify();
            return;
        }
        if report.profiles.is_empty() {
            self.status_message = Some(t_fmt(L10nKey::SettingsImportNoHosts, &[("path", &source)]));
            cx.notify();
            return;
        }
        let mut stats = lyrel_ui_base::ssh_config::MergeStats::default();
        self.mutate_config(window, cx, |c| {
            stats = lyrel_ui_base::ssh_config::merge_imported(&mut c.ssh_profiles, report.profiles);
        });
        self.status_message = Some(t_plural(
            L10nKey::SettingsImportSummary,
            stats.added,
            &[
                ("updated", &stats.updated.to_string()),
                ("unchanged", &stats.unchanged.to_string()),
            ],
        ));
        cx.notify();
    }

    fn render_ssh_host_group_head(
        &self,
        key: &str,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let owned = key.to_string();
        h_flex()
            .id(SharedString::from(format!("ssh-group-{key}")))
            .h(fs(34.))
            .flex_shrink_0()
            .items_end()
            .pb(fs(7.))
            .gap(fs(6.))
            .cursor_pointer()
            .text_size(fs(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tk.heading)
            .hover(move |s| s.text_color(tk.fg))
            .child(
                div().mb(fs(1.)).child(
                    Icon::empty()
                        .path(if collapsed {
                            "icons/settings/chevron-right.svg"
                        } else {
                            "icons/settings/chevron-down.svg"
                        })
                        .size(fs(9.)),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(ssh_group_label(key).to_string()),
            )
            .child(
                div()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(tk.k35)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.page_ssh.collapsed_groups.remove(&owned) {
                    this.page_ssh.collapsed_groups.insert(owned.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_ssh_host_row(
        &self,
        p: Option<&SshProfile>,
        id: Uuid,
        cfg: &lyrel_foundation::core::config::Config,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let editing = self.page_ssh.form.as_ref().is_some_and(|f| f.editing == id);
        let open = editing || self.page_ssh.open == Some(id);
        let dirty = editing && self.ssh_form_dirty(&cfg.ssh_profiles, cx);

        let (title, address) = match (editing, p) {
            (true, _) => {
                let form = self.page_ssh.form.as_ref().unwrap();
                let name = form.name.read(cx).value().trim().to_string();
                let host = form.host.read(cx).value().trim().to_string();
                let user = form.user.read(cx).value().trim().to_string();
                let port = form.port.read(cx).value().trim().to_string();
                let jump = form.jump.read(cx).value().trim().to_string();
                let mut addr = String::new();
                if !user.is_empty() {
                    addr.push_str(&user);
                    addr.push('@');
                }
                addr.push_str(if host.is_empty() { "…" } else { &host });
                if !port.is_empty() && port != "22" {
                    addr.push(':');
                    addr.push_str(&port);
                }
                if !jump.is_empty() {
                    addr.push_str(&format!("  via {jump}"));
                }
                let host_empty = host.is_empty();
                let title = match (name.is_empty(), host_empty) {
                    (false, _) => name,
                    (true, false) => host,
                    (true, true) => t(L10nKey::SettingsNewHost).to_string(),
                };
                (
                    title,
                    if host_empty {
                        "user@hostname".to_string()
                    } else {
                        addr
                    },
                )
            }
            (false, Some(p)) => (host_title(p), host_address(p, &cfg.ssh_profiles)),
            (false, None) => (t(L10nKey::SettingsNewHost).to_string(), String::new()),
        };

        let blank_title = editing && p.is_none() && title == t(L10nKey::SettingsNewHost);
        let echo = !editing && address == title;

        let (meta, meta_color) = if dirty {
            (t(L10nKey::SettingsUnsaved).to_string(), tk.warn_text)
        } else {
            let used = cfg
                .ssh_profile_frecency
                .get(&id)
                .map(|u| u.last_used)
                .filter(|&ts| ts > 0);
            let text = match (used, p) {
                (_, None) => String::new(),
                (Some(then), _) => {
                    let now = lyrel_foundation::core::config::unix_now();
                    let secs = now.saturating_sub(then);
                    if secs < 60 {
                        t(L10nKey::HomeTimeJustNow).to_string()
                    } else if secs < 3600 {
                        t_plural(L10nKey::HomeTimeMinutesAgo, (secs / 60) as usize, &[])
                    } else if secs < 86400 {
                        t_plural(L10nKey::HomeTimeHoursAgo, (secs / 3600) as usize, &[])
                    } else {
                        t_plural(L10nKey::HomeTimeDaysAgo, (secs / 86400) as usize, &[])
                    }
                }
                (None, _) => t(L10nKey::SettingsNever).to_string(),
            };
            (text, tk.k4)
        };

        let head = div()
            .id(SharedString::from(format!("ssh-host-{}", id.as_u128())))
            .test_support()
            .role(gpui_kit::Role::Button)
            .aria_label(if address.is_empty() {
                title.clone()
            } else {
                format!("{title}, {address}")
            })
            .aria_expanded(open)
            .h(fs(40.))
            .px(fs(10.))
            .flex()
            .items_center()
            .gap(fs(12.))
            .rounded(fs(8.))
            .cursor_pointer()
            .when(!open, |r| r.hover(move |s| s.bg(tk.k04)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(fs(1.))
                    .child(
                        div()
                            .line_height(fs(17.))
                            .truncate()
                            .when(open, |d| d.font_weight(FontWeight::MEDIUM))
                            .text_color(if blank_title { tk.k4 } else { tk.fg })
                            .child(title),
                    )
                    .when(!echo, |col| {
                        col.child(
                            div()
                                .font_family(Tk::mono(cx))
                                .text_size(fs(11.))
                                .line_height(fs(15.))
                                .text_color(tk.k45)
                                .truncate()
                                .child(address),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(fs(12.))
                    .text_color(meta_color)
                    .child(meta),
            )
            .child(
                div().size(fs(10.)).flex_shrink_0().child(
                    Icon::empty()
                        .path(if open {
                            "icons/settings/chevron-down.svg"
                        } else {
                            "icons/settings/chevron-right.svg"
                        })
                        .size(fs(10.))
                        .text_color(tk.k35),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.page_ssh.form.as_ref().is_some_and(|f| f.editing == id) {
                    return;
                }
                this.page_ssh.open = if this.page_ssh.open == Some(id) {
                    None
                } else {
                    Some(id)
                };
                cx.notify();
            }));

        let body = if editing {
            Some(self.render_ssh_host_editor(p.is_some(), &cfg.ssh_profiles, window, cx))
        } else if open {
            p.map(|p| self.render_ssh_host_details(p, &cfg.ssh_profiles, cx))
        } else {
            None
        };

        v_flex()
            .flex_shrink_0()
            .mx(fs(-10.))
            .rounded(fs(8.))
            .when(open, |d| d.bg(tk.k04))
            .child(head)
            .children(body)
            .into_any_element()
    }

    fn render_ssh_host_details(
        &self,
        p: &SshProfile,
        profiles: &[SshProfile],
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let id = p.id;
        let p_conn = p.clone();
        let jump = p
            .jump_host
            .and_then(|j| profiles.iter().find(|q| q.id == j).map(host_title));
        let fields: Vec<(&str, String)> = [
            ("HostName", Some(p.host.clone())),
            (
                "User",
                Some(if p.user.is_empty() {
                    "$USER".to_string()
                } else {
                    p.user.clone()
                }),
            ),
            ("Port", Some(p.port.to_string())),
            ("IdentityFile", p.identity_files.first().cloned()),
            ("ProxyJump", jump),
            (
                t(L10nKey::SettingsDefinedIn),
                Some(ssh_group_label(ssh_group_key(p)).to_string()),
            ),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.filter(|v| !v.is_empty()).map(|v| (k, v)))
        .collect();

        let copied = self.page_ssh.copied == Some(id);
        let command = ssh_command(p);
        let mono = Tk::mono(cx);

        v_flex()
            .gap(fs(14.))
            .px(fs(10.))
            .pt(fs(4.))
            .pb(fs(14.))
            .child(
                v_flex()
                    .gap(fs(6.))
                    .text_size(fs(12.))
                    .children(fields.into_iter().map(|(k, v)| {
                        h_flex()
                            .line_height(fs(17.))
                            .child(
                                div()
                                    .w(fs(SSH_LABEL_W))
                                    .flex_shrink_0()
                                    .text_color(tk.k45)
                                    .child(k.to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_size(fs(11.5))
                                    .text_color(tk.fg)
                                    .child(v),
                            )
                    })),
            )
            .child(
                h_flex()
                    .gap(fs(8.))
                    .items_center()
                    .child(
                        kit::button(
                            "ssh-host-connect",
                            t(L10nKey::SettingsConnectInNewTab),
                            BtnKind::Primary,
                        )
                        .on_click(move |_, _, cx| {
                            let known_hosts = lyrel_foundation::core::config::config_dir_path()
                                .map(|d| d.join("known_hosts"))
                                .unwrap_or_default();
                            let identity = p_conn
                                .expanded_identity_files()
                                .into_iter()
                                .next()
                                .map(std::path::PathBuf::from)
                                .unwrap_or_default();
                            let route = crate::ui::terminal_view::Route::Managed(
                                lyrel_wire::terminal::ManagedSsh {
                                    host: lyrel_wire::terminal::SshHost {
                                        host: p_conn.host.clone(),
                                        port: p_conn.port,
                                        user: login_user(&p_conn.user),
                                        identity,
                                        known_hosts,
                                        passphrase: None,
                                        password: None,
                                    },
                                    runtime: String::new(),
                                    state: String::new(),
                                },
                            );
                            crate::ui::windows::open_with_route(cx, None, None, route, None);
                        }),
                    )
                    .child(
                        kit::button(
                            "ssh-host-edit",
                            t(L10nKey::SettingsEditHost),
                            BtnKind::Secondary,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let list = cx
                                    .try_global::<Config>()
                                    .map(|c| c.ssh_profiles.clone())
                                    .unwrap_or_default();
                                if let Some(profile) = list.iter().find(|p| p.id == id).cloned() {
                                    this.ssh_form_load(&profile, &list, window, cx);
                                }
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        kit::button(
                            "ssh-host-copy",
                            if copied {
                                t(L10nKey::SettingsCopied)
                            } else {
                                t(L10nKey::SettingsCopySshCommand)
                            },
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            this.page_ssh.copied = Some(id);
                            cx.notify();
                            cx.spawn(async move |weak, cx| {
                                smol::Timer::after(std::time::Duration::from_millis(1500)).await;
                                let _ = weak.update(cx, |this, cx| {
                                    if this.page_ssh.copied == Some(id) {
                                        this.page_ssh.copied = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        })),
                    ),
            )
            .into_any_element()
    }

    fn render_ssh_host_editor(
        &self,
        saved: bool,
        profiles: &[SshProfile],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let Some(form) = self.page_ssh.form.as_ref() else {
            return div().into_any_element();
        };
        let id = form.editing;
        let confirm_remove = self.page_ssh.confirm_remove;
        let (_, errors) = self.ssh_form_collect(profiles, cx).unzip();
        let errors = errors.unwrap_or_default();
        let dirty = self.ssh_form_dirty(profiles, cx);
        let core_blank = form.core_is_blank(cx);
        let host_error = errors.host.as_ref().filter(|_| !core_blank);
        let error = host_error
            .or(errors.port.as_ref())
            .or(errors.jump.as_ref())
            .map(SshFieldError::message);
        let can_save = errors.is_empty() && (dirty || !saved);

        let is_focused =
            |input: &Entity<InputState>| input.read(cx).focus_handle(cx).is_focused(window);

        let field = |label: &'static str, input: &Entity<InputState>, bad: bool| {
            let focused = is_focused(input);
            h_flex()
                .items_center()
                .child(
                    div()
                        .w(fs(SSH_LABEL_W))
                        .flex_shrink_0()
                        .text_size(fs(12.))
                        .text_color(tk.k45)
                        .child(label),
                )
                .child(
                    kit::text_field(input, focused, bad, &tk, cx)
                        .bg(tk.page)
                        .text_size(fs(11.5))
                        .flex_1()
                        .max_w(fs(FORM_FIELD_W)),
                )
        };

        let secret = |label: &'static str, input: &Entity<InputState>| {
            let focused = is_focused(input);
            h_flex()
                .items_center()
                .child(
                    div()
                        .w(fs(SSH_LABEL_W))
                        .flex_shrink_0()
                        .text_size(fs(12.))
                        .text_color(tk.k45)
                        .child(label),
                )
                .child(
                    kit::secret_field(input, focused, &tk, cx)
                        .bg(tk.page)
                        .text_size(fs(11.5))
                        .flex_1()
                        .max_w(fs(FORM_FIELD_W)),
                )
        };

        let fields = v_flex()
            .gap(fs(6.))
            .child(field("Alias", &form.name, false))
            .child(field("HostName", &form.host, host_error.is_some()))
            .child(field("User", &form.user, false))
            .child(field("Port", &form.port, errors.port.is_some()))
            .when(form.wants_password(), |v| {
                v.child(secret(t(L10nKey::SettingsPassword), &form.password))
            })
            .child(field("IdentityFile", &form.identity_files, false))
            .when(form.wants_passphrase(), |v| {
                v.child(secret(t(L10nKey::SettingsKeyPassphrase), &form.passphrase))
            })
            .child(field("ProxyJump", &form.jump, errors.jump.is_some()));

        v_flex()
            .gap(fs(14.))
            .px(fs(10.))
            .pt(fs(4.))
            .pb(fs(14.))
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "enter" => {
                        this.ssh_save_form(window, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.page_ssh.form = None;
                        this.page_ssh.confirm_remove = false;
                        cx.stop_propagation();
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .child(fields)
            .when_some(error, |v, e| {
                v.child(div().text_size(fs(12.)).text_color(tk.danger).child(e))
            })
            .child(
                h_flex()
                    .gap(fs(8.))
                    .items_center()
                    .child(
                        kit::button(
                            "ssh-form-save",
                            if saved {
                                t(L10nKey::Save)
                            } else {
                                t(L10nKey::SettingsAddHost)
                            },
                            BtnKind::Primary,
                        )
                        .dimmed(!can_save)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.ssh_save_form(window, cx)),
                        ),
                    )
                    .child(
                        kit::button("ssh-form-cancel", t(L10nKey::Cancel), BtnKind::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page_ssh.form = None;
                                this.page_ssh.confirm_remove = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .pl(fs(4.))
                            .text_size(fs(11.5))
                            .text_color(tk.k4)
                            .child(t(L10nKey::SettingsStoredInLyrel)),
                    )
                    .child(div().flex_1())
                    .when(saved, |r| {
                        r.child(
                            kit::button(
                                "ssh-form-remove",
                                if confirm_remove {
                                    t(L10nKey::SettingsClickAgainToRemove)
                                } else {
                                    t(L10nKey::SettingsRemoveHost)
                                },
                                if confirm_remove {
                                    BtnKind::Danger
                                } else {
                                    BtnKind::Link
                                },
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if this.page_ssh.confirm_remove {
                                        this.ssh_delete_profile(id, window, cx);
                                    } else {
                                        this.page_ssh.confirm_remove = true;
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    }),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_ssh(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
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

        if self.ssh_filter_input.is_none() {
            let inp = cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::FilterHosts)));
            let sub = cx.subscribe_in(&inp, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.ssh_filter = input.read(cx).value().to_string();
                    cx.notify();
                }
            });
            self.ssh_filter_input = Some(inp);
            self._ssh_filter_sub = Some(sub);
        }

        let query = self.ssh_filter.trim().to_lowercase();
        let show_all = self.page_ssh.show_all;
        let scroll = self.page_ssh.list_scroll.clone();
        let collapsed = self.page_ssh.collapsed_groups.clone();
        let editing = self.page_ssh.form.as_ref().map(|f| f.editing);
        let profiles = &cfg.ssh_profiles;
        let adding = editing.filter(|id| !profiles.iter().any(|p| p.id == *id));

        let by_name = |a: &SshProfile, b: &SshProfile| {
            host_title(a)
                .to_lowercase()
                .cmp(&host_title(b).to_lowercase())
        };

        let mut recent_sorted = profiles.clone();
        recent_sorted.sort_by(|a, b| {
            let fa = cfg
                .ssh_profile_frecency
                .get(&a.id)
                .map(|u| u.last_used)
                .unwrap_or(0);
            let fb = cfg
                .ssh_profile_frecency
                .get(&b.id)
                .map(|u| u.last_used)
                .unwrap_or(0);
            fb.cmp(&fa).then_with(|| by_name(a, b))
        });
        let recent: Vec<SshProfile> = recent_sorted.into_iter().take(RECENT_HOSTS).collect();

        let mut lines: Vec<HostLine> = Vec::new();
        if !query.is_empty() {
            let mut hits: Vec<SshProfile> = profiles
                .iter()
                .filter(|p| ssh_row_matches(p, &query))
                .cloned()
                .collect();
            hits.sort_by(by_name);
            lines.extend(hits.into_iter().map(|p| HostLine::Host(Box::new(p))));
        } else if show_all {
            let mut groups: Vec<(String, Vec<SshProfile>)> = Vec::new();
            for p in profiles {
                let key = ssh_group_key(p).to_string();
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, bucket)) => bucket.push(p.clone()),
                    None => groups.push((key, vec![p.clone()])),
                }
            }
            groups.sort_by(|a, b| {
                ssh_group_rank(&a.0)
                    .cmp(&ssh_group_rank(&b.0))
                    .then_with(|| a.0.cmp(&b.0))
            });
            for (key, mut bucket) in groups {
                bucket.sort_by(by_name);
                let is_collapsed = collapsed.contains(&key);
                lines.push(HostLine::Head {
                    key,
                    count: bucket.len(),
                    collapsed: is_collapsed,
                });
                if !is_collapsed {
                    lines.extend(bucket.into_iter().map(|p| HostLine::Host(Box::new(p))));
                }
            }
        } else {
            lines.extend(recent.iter().cloned().map(|p| HostLine::Host(Box::new(p))));
        }

        let visible: Vec<Uuid> = lines
            .iter()
            .filter_map(|l| match l {
                HostLine::Host(p) => Some(p.id),
                _ => None,
            })
            .collect();

        let total = profiles.len();
        let files = profiles
            .iter()
            .map(|p| ssh_group_key(p).to_string())
            .collect::<HashSet<_>>()
            .len();
        let rest = total.saturating_sub(recent.len());

        let filter_el = self.ssh_filter_input.as_ref().map(|filter| {
            let vis = visible.clone();
            kit::search_field(filter, &tk)
                .w(fs(240.))
                .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    match ev.keystroke.key.as_str() {
                        "down" | "up" if !vis.is_empty() && this.page_ssh.form.is_none() => {
                            let at = this
                                .page_ssh
                                .open
                                .and_then(|id| vis.iter().position(|v| *v == id));
                            let next = match (at, ev.keystroke.key.as_str()) {
                                (None, _) => 0,
                                (Some(i), "down") => (i + 1).min(vis.len() - 1),
                                (Some(i), _) => i.saturating_sub(1),
                            };
                            this.page_ssh.open = Some(vis[next]);
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "escape" => {
                            if let Some(inp) = this.ssh_filter_input.clone()
                                && !inp.read(cx).value().is_empty()
                            {
                                inp.update(cx, |f, cx| f.set_value("", window, cx));
                                this.ssh_filter.clear();
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }
                        _ => {}
                    }
                }))
        });

        let toolbar = h_flex()
            .gap(fs(12.))
            .items_center()
            .pb(fs(8.))
            .children(filter_el)
            .child(div().flex_1())
            .child(
                kit::button(
                    "ssh-import-config",
                    t(L10nKey::SettingsImportFromSshConfig),
                    BtnKind::Link,
                )
                .text_size(fs(12.5))
                .on_click(cx.listener(|this, _, window, cx| this.ssh_import_config(window, cx))),
            )
            .child(
                kit::button(
                    "ssh-add-host",
                    t(L10nKey::SettingsAddHost),
                    BtnKind::Secondary,
                )
                .icon("icons/settings/plus.svg")
                .dimmed(adding.is_some())
                .on_click(cx.listener(|this, _, window, cx| {
                    let list = cx
                        .try_global::<Config>()
                        .map(|c| c.ssh_profiles.clone())
                        .unwrap_or_default();
                    if this
                        .page_ssh
                        .form
                        .as_ref()
                        .is_some_and(|f| !list.iter().any(|p| p.id == f.editing))
                    {
                        return;
                    }
                    if let Some(filter) = this.ssh_filter_input.clone() {
                        filter.update(cx, |f, cx| f.set_value("", window, cx));
                        this.ssh_filter.clear();
                    }
                    let profile = SshProfile::new(String::new());
                    this.ssh_form_load(&profile, &list, window, cx);
                    if let Some(first) = this.page_ssh.form.as_ref().map(|f| f.name.clone()) {
                        first.update(cx, |s, cx| s.focus(window, cx));
                    }
                })),
            );

        let bounded = !query.is_empty() || show_all;
        let mut list = v_flex().id("ssh-host-list-rows").px(fs(10.));
        if let Some(id) = adding {
            list = list.child(self.render_ssh_host_row(None, id, cfg, window, cx));
        }
        for line in lines {
            list = match line {
                HostLine::Head {
                    key,
                    count,
                    collapsed,
                } => list.child(self.render_ssh_host_group_head(&key, count, collapsed, cx)),
                HostLine::Host(p) => {
                    list.child(self.render_ssh_host_row(Some(&p), p.id, cfg, window, cx))
                }
            };
        }

        let no_match = !profiles.iter().any(|p| ssh_row_matches(p, &query)) && adding.is_none();
        let footer = if !query.is_empty() {
            no_match.then(|| {
                div()
                    .id("ssh-host-list-empty")
                    .test_support()
                    .h(fs(40.))
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t_fmt(L10nKey::SettingsNoHostsMatch, &[("query", &query)]))
                    .into_any_element()
            })
        } else if total == 0 && adding.is_none() {
            Some(
                div()
                    .id("ssh-host-list-empty")
                    .test_support()
                    .h(fs(40.))
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t(L10nKey::SettingsNoHostsYet))
                    .into_any_element(),
            )
        } else if rest > 0 || show_all {
            Some(
                h_flex()
                    .h(fs(36.))
                    .mt(fs(6.))
                    .gap(fs(8.))
                    .items_center()
                    .text_size(fs(12.))
                    .text_color(tk.k45)
                    .child(if show_all {
                        t_fmt(
                            L10nKey::SettingsHostsFromFiles,
                            &[("count", &total.to_string()), ("files", &files.to_string())],
                        )
                    } else {
                        t_plural(L10nKey::SettingsMoreHosts, rest, &[])
                    })
                    .child(
                        kit::button(
                            "ssh-show-all",
                            if show_all {
                                t(L10nKey::SettingsShowRecentOnly)
                            } else {
                                t(L10nKey::SettingsShowAll)
                            },
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page_ssh.show_all = !this.page_ssh.show_all;
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut root = v_flex().w_full();

        // 1. 主机分组（首页首组不叠 mt 40，与外层 gap 40 对齐）
        if !only_modified && query_lower.is_empty() {
            root = root
                .child(kit::section_head(
                    t(L10nKey::SettingsHosts),
                    Some(t(L10nKey::SettingsHostsDesc).to_string()),
                    &tk,
                ))
                .child(
                    v_flex()
                        .pt(fs(2.))
                        .child(toolbar)
                        .child(
                            div()
                                .id("ssh-host-list")
                                .test_support()
                                .mx(fs(-10.))
                                .when(bounded, |l| {
                                    l.max_h(fs(360.)).overflow_y_scroll().track_scroll(&scroll)
                                })
                                .child(list),
                        )
                        .children(footer),
                );
        }

        // 2. SSH Agent 分组
        if !cfg.ssh_agent_status_authorized {
            if self.page_ssh.agent_status.is_some() || self.page_ssh.probing_agent {
                self.ssh_clear_agent_status();
            }
        } else if self.page_ssh.agent_status.is_none() && !self.page_ssh.probing_agent {
            self.ssh_probe_agent(cx);
        }

        let agent_auth_title = t(L10nKey::SettingsSshAgentAuthorize);
        let agent_auth_desc = t(L10nKey::SettingsSshAgentAuthorizeDesc);
        let agent_status_title = t(L10nKey::SettingsSshAgentStatusLabel);
        let (agent_status_desc, agent_keys) = if !cfg.ssh_agent_status_authorized {
            (t(L10nKey::SettingsSshAgentNotAuthorized).to_string(), None)
        } else if self.page_ssh.probing_agent && self.page_ssh.agent_status.is_none() {
            (t(L10nKey::SettingsSshAgentLoading).to_string(), None)
        } else {
            match self.page_ssh.agent_status.as_ref() {
                None => (t(L10nKey::SettingsSshAgentLoading).to_string(), None),
                Some(SshAgentStatus::Unavailable { endpoint, reason }) => {
                    let detail = if endpoint.is_empty() {
                        reason.clone()
                    } else {
                        format!("{endpoint}: {reason}")
                    };
                    (
                        t_fmt(L10nKey::SettingsSshAgentUnavailable, &[("reason", &detail)]),
                        None,
                    )
                }
                Some(SshAgentStatus::Connected { endpoint, keys }) => {
                    let summary = if keys.is_empty() {
                        t_fmt(
                            L10nKey::SettingsSshAgentConnectedEmpty,
                            &[("endpoint", endpoint)],
                        )
                    } else {
                        t_fmt(
                            L10nKey::SettingsSshAgentConnectedCount,
                            &[("endpoint", endpoint), ("count", &keys.len().to_string())],
                        )
                    };
                    (summary, (!keys.is_empty()).then(|| keys.clone()))
                }
            }
        };
        let show_agent_auth = show_row(
            agent_auth_title,
            agent_auth_desc,
            cfg.ssh_agent_status_authorized != defaults.ssh_agent_status_authorized,
        );
        let show_agent_status = show_row(agent_status_title, &agent_status_desc, false);
        if show_agent_auth || show_agent_status {
            root = root.child(section_heading_with_desc(
                t(L10nKey::SettingsSshAgentTitle),
                t(L10nKey::SettingsSshAgentIntro),
                cx,
            ));
            if show_agent_auth {
                let weak = entity_weak.clone();
                let next_auth = !cfg.ssh_agent_status_authorized;
                let auth_switch = ink_switch(
                    "ssh-agent-auth",
                    cfg.ssh_agent_status_authorized,
                    cx,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.ssh_agent_status_authorized = next_auth;
                            });
                            if next_auth {
                                this.ssh_probe_agent(cx);
                            } else {
                                this.ssh_clear_agent_status();
                                cx.notify();
                            }
                        });
                    },
                );
                root = root.child(pref_row(agent_auth_title, agent_auth_desc, auth_switch, cx));
            }
            if show_agent_status {
                let refresh_btn = if cfg.ssh_agent_status_authorized {
                    kit::button(
                        "ssh-agent-refresh",
                        t(L10nKey::SettingsSshAgentRefresh),
                        BtnKind::Secondary,
                    )
                    .disabled(self.page_ssh.probing_agent)
                    .on_click(cx.listener(|this, _, _, cx| this.ssh_probe_agent(cx)))
                    .into_any_element()
                } else {
                    div().into_any_element()
                };
                root = root.child(pref_row(
                    agent_status_title,
                    agent_status_desc,
                    refresh_btn,
                    cx,
                ));
                if let Some(keys) = agent_keys {
                    let mono = Tk::mono(cx);
                    let list = v_flex()
                        .id("ssh-agent-key-list")
                        .test_support()
                        .gap(fs(4.))
                        .px(fs(12.))
                        .py(fs(8.))
                        .rounded(fs(8.))
                        .bg(tk.k04)
                        .children(keys.into_iter().enumerate().map(|(idx, key)| {
                            h_flex()
                                .id(("ssh-agent-key", idx))
                                .gap(fs(8.))
                                .items_center()
                                .font_family(mono.clone())
                                .text_size(fs(11.5))
                                .line_height(fs(16.))
                                .child(
                                    div()
                                        .w(fs(96.))
                                        .flex_shrink_0()
                                        .truncate()
                                        .text_color(tk.fg)
                                        .child(key.algorithm),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(tk.k45)
                                        .child(key.fingerprint),
                                )
                                .when(!key.comment.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(tk.k4)
                                            .child(key.comment),
                                    )
                                })
                        }));
                    root = root.child(list);
                }
            }
        }

        // 3. 安全分组（含 main 2 项 + next 独有 2 项）
        let verify_title = t(L10nKey::SettingsVerifyHostKeys);
        let verify_desc = t(L10nKey::SettingsVerifyHostKeysDesc);
        let warn_title = t(L10nKey::WarnBeforeClosing);
        let warn_desc = t(L10nKey::SettingsWarnBeforeClosingDesc);
        let loopback_title = if is_zh {
            "SSH 环回转发"
        } else {
            "SSH Loopback Forwarding"
        };
        let loopback_desc = if is_zh {
            "允许远端工具使用本地环回端口转发。"
        } else {
            "Allow remote tools to use local loopback port forwarding."
        };
        let clip_title = if is_zh {
            "允许远端读取剪贴板"
        } else {
            "Allow Remote Clipboard Read"
        };
        let clip_desc = if is_zh {
            "允许远端终端通过 OSC 52 查询本地剪贴板。"
        } else {
            "Allow remote terminals to read local clipboard via OSC 52."
        };

        let show_verify = show_row(
            verify_title,
            verify_desc,
            cfg.verify_host_keys != defaults.verify_host_keys,
        );
        let show_warn = show_row(
            warn_title,
            warn_desc,
            cfg.ssh_warn_on_close != defaults.ssh_warn_on_close,
        );
        let show_loopback = show_row(
            loopback_title,
            loopback_desc,
            cfg.ssh_loopback_forward != defaults.ssh_loopback_forward,
        );
        let show_clip = show_row(
            clip_title,
            clip_desc,
            cfg.allow_remote_clipboard_read != defaults.allow_remote_clipboard_read,
        );

        if show_verify || show_warn || show_loopback || show_clip {
            root = root.child(section_heading_with_desc(
                t(L10nKey::SettingsSecurity),
                t(L10nKey::SettingsSecurityIntro),
                cx,
            ));
            if show_verify {
                root = root.child(pref_row(
                    verify_title,
                    verify_desc,
                    toggle_cfg(
                        "ssh-verify",
                        cfg.verify_host_keys,
                        |c, v| c.verify_host_keys = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_warn {
                root = root.child(pref_row(
                    warn_title,
                    warn_desc,
                    toggle_cfg(
                        "ssh-warn",
                        cfg.ssh_warn_on_close,
                        |c, v| c.ssh_warn_on_close = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_loopback {
                root = root.child(pref_row(
                    loopback_title,
                    loopback_desc,
                    toggle_cfg(
                        "ssh-loopback",
                        cfg.ssh_loopback_forward,
                        |c, v| c.ssh_loopback_forward = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_clip {
                root = root.child(pref_row(
                    clip_title,
                    clip_desc,
                    toggle_cfg(
                        "ssh-clip",
                        cfg.allow_remote_clipboard_read,
                        |c, v| c.allow_remote_clipboard_read = v,
                        cx,
                    ),
                    cx,
                ));
            }
        }

        root.into_any_element()
    }
}

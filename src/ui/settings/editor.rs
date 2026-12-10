//! 设置页「editor」分组。

use std::collections::BTreeMap;

use lyrel_foundation::core::lsp::{
    BuiltinLspPreset, COMMON_LSP_LANGUAGES, LspServerConfig, LspServerHostOverride,
    builtin_lsp_preset, candidate_servers_for_language, default_primary_server_for_language,
    lsp_host_key,
};
use lyrel_ui_base::host_registry::{HostId, HostRegistry};
use lyrel_ui_base::i18n::t_fmt;

use super::*;

/// Idle shutdown presets offered in the dropdown (`None` = Never).
const LSP_IDLE_PRESETS: [Option<u64>; 5] = [Some(30), Some(60), Some(300), Some(900), None];

#[derive(Clone, Debug, PartialEq, Eq)]
enum LspServerOverrideScope {
    Shared,
    Local,
    Remote,
    Host { host_id: HostId, label: String },
}

struct LspServerDialogState {
    editing_id: Option<String>,
    is_builtin: bool,
    scope: LspServerOverrideScope,
    remote_host_option: Option<(HostId, String)>,
    working_cfg: LspServerConfig,
    id_input: Entity<InputState>,
    languages_input: Entity<InputState>,
    command_input: Entity<InputState>,
    args_input: Entity<InputState>,
    env_input: Entity<InputState>,
    settings_input: Entity<InputState>,
    error: Option<String>,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    selected_language: String,
    host: HostId,
    binary_status: BTreeMap<String, bool>,
    binary_status_probed: bool,
    binary_status_seq: u64,
    server_dialog: Option<LspServerDialogState>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            selected_language: COMMON_LSP_LANGUAGES[0].id.to_string(),
            host: HostId::LOCAL,
            binary_status: BTreeMap::new(),
            binary_status_probed: false,
            binary_status_seq: 0,
            server_dialog: None,
        }
    }
}

fn split_shell_args(input: &str) -> Result<Vec<String>, ()> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.clone().next() {
                Some(next @ ('"' | '\\')) => {
                    chars.next();
                    current.push(next);
                }
                _ => current.push('\\'),
            },
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(());
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

fn join_shell_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_shell_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_shell_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        return arg.to_string();
    }
    if !arg.contains('\'') {
        return format!("'{arg}'");
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn format_env_lines(env: &BTreeMap<String, String>) -> String {
    env.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_env_lines(raw: &str) -> Result<BTreeMap<String, String>, ()> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(());
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(());
        }
        map.insert(key.to_string(), value.trim().to_string());
    }
    Ok(map)
}

fn parse_languages_csv(raw: &str) -> Vec<String> {
    let mut langs = Vec::new();
    for part in raw.split(',') {
        let lang = part.trim().to_ascii_lowercase();
        if !lang.is_empty() && !langs.contains(&lang) {
            langs.push(lang);
        }
    }
    langs
}

fn effective_server_command_for_host(
    id: &str,
    host: HostId,
    cfg: &lyrel_foundation::core::config::Config,
) -> String {
    if let Some(cmd) = cfg
        .lsp_servers
        .get(id)
        .and_then(|s| s.effective_command(host))
    {
        return cmd.to_string();
    }
    builtin_lsp_preset(id)
        .map(|p| p.command.to_string())
        .unwrap_or_default()
}

fn active_override_badge(
    id: &str,
    host: HostId,
    cfg: &lyrel_foundation::core::config::Config,
) -> Option<&'static str> {
    let entry = cfg.lsp_servers.get(id)?;
    if host.is_local() {
        (!entry.local.is_empty()).then(|| t(L10nKey::SettingsEditorServerOverrideBadgeLocal))
    } else {
        let key = lsp_host_key(host);
        if entry.hosts.get(&key).is_some_and(|ov| !ov.is_empty()) {
            Some(t(L10nKey::SettingsEditorServerOverrideBadgeHost))
        } else if !entry.remote.is_empty() {
            Some(t(L10nKey::SettingsEditorServerOverrideBadgeRemote))
        } else {
            None
        }
    }
}

fn scope_fields_for_dialog(
    scope: &LspServerOverrideScope,
    preset: Option<&BuiltinLspPreset>,
    entry: &LspServerConfig,
) -> (String, String, String) {
    match scope {
        LspServerOverrideScope::Shared => {
            let cmd = entry
                .command
                .clone()
                .or_else(|| preset.map(|p| p.command.to_string()))
                .unwrap_or_default();
            let args = entry
                .args
                .as_ref()
                .map(|a| join_shell_args(a))
                .or_else(|| {
                    preset.map(|p| {
                        let owned: Vec<String> =
                            p.default_args.iter().map(|s| (*s).to_string()).collect();
                        join_shell_args(&owned)
                    })
                })
                .unwrap_or_default();
            let env = format_env_lines(&entry.env);
            (cmd, args, env)
        }
        LspServerOverrideScope::Local => {
            let cmd = entry.local.command.clone().unwrap_or_default();
            let args = entry
                .local
                .args
                .as_ref()
                .map(|a| join_shell_args(a))
                .unwrap_or_default();
            let env = format_env_lines(&entry.local.env);
            (cmd, args, env)
        }
        LspServerOverrideScope::Remote => {
            let cmd = entry.remote.command.clone().unwrap_or_default();
            let args = entry
                .remote
                .args
                .as_ref()
                .map(|a| join_shell_args(a))
                .unwrap_or_default();
            let env = format_env_lines(&entry.remote.env);
            (cmd, args, env)
        }
        LspServerOverrideScope::Host { host_id, .. } => {
            let key = lsp_host_key(*host_id);
            let ov = entry.hosts.get(&key);
            let cmd = ov.and_then(|o| o.command.clone()).unwrap_or_default();
            let args = ov
                .and_then(|o| o.args.as_ref())
                .map(|a| join_shell_args(a))
                .unwrap_or_default();
            let env = ov.map(|o| format_env_lines(&o.env)).unwrap_or_default();
            (cmd, args, env)
        }
    }
}

fn apply_scope_inputs_to_cfg(
    scope: &LspServerOverrideScope,
    preset: Option<&BuiltinLspPreset>,
    cmd_raw: String,
    args_raw: &str,
    env_raw: &str,
    cfg: &mut LspServerConfig,
) -> Result<(), L10nKey> {
    let parsed_args =
        split_shell_args(args_raw).map_err(|_| L10nKey::SettingsEditorServerErrorInvalidArgs)?;
    let parsed_env =
        parse_env_lines(env_raw).map_err(|()| L10nKey::SettingsEditorServerErrorInvalidEnv)?;

    match scope {
        LspServerOverrideScope::Shared => {
            cfg.command = if preset.is_some_and(|p| cmd_raw.is_empty() || cmd_raw == p.command) {
                None
            } else {
                (!cmd_raw.is_empty()).then_some(cmd_raw)
            };
            cfg.args = if preset.is_some_and(|p| {
                parsed_args.len() == p.default_args.len()
                    && parsed_args
                        .iter()
                        .zip(p.default_args.iter())
                        .all(|(a, b)| a == b)
            }) {
                None
            } else {
                Some(parsed_args)
            };
            cfg.env = parsed_env;
        }
        LspServerOverrideScope::Local => {
            let mut ov = LspServerHostOverride {
                command: (!cmd_raw.is_empty()).then_some(cmd_raw),
                args: (!args_raw.trim().is_empty()).then_some(parsed_args),
                env: parsed_env,
            };
            ov.normalize();
            cfg.local = ov;
        }
        LspServerOverrideScope::Remote => {
            let mut ov = LspServerHostOverride {
                command: (!cmd_raw.is_empty()).then_some(cmd_raw),
                args: (!args_raw.trim().is_empty()).then_some(parsed_args),
                env: parsed_env,
            };
            ov.normalize();
            cfg.remote = ov;
        }
        LspServerOverrideScope::Host { host_id, .. } => {
            let key = lsp_host_key(*host_id);
            let mut ov = LspServerHostOverride {
                command: (!cmd_raw.is_empty()).then_some(cmd_raw),
                args: (!args_raw.trim().is_empty()).then_some(parsed_args),
                env: parsed_env,
            };
            ov.normalize();
            if ov.is_empty() {
                cfg.hosts.remove(&key);
            } else {
                cfg.hosts.insert(key, ov);
            }
        }
    }
    Ok(())
}

fn has_any_command(cfg: &LspServerConfig) -> bool {
    let non_empty = |opt: Option<&str>| opt.is_some_and(|s| !s.trim().is_empty());
    non_empty(cfg.command.as_deref())
        || non_empty(cfg.local.command.as_deref())
        || non_empty(cfg.remote.command.as_deref())
        || cfg
            .hosts
            .values()
            .any(|ov| non_empty(ov.command.as_deref()))
}

fn effective_server_enabled(id: &str, cfg: &lyrel_foundation::core::config::Config) -> bool {
    cfg.lsp_servers.get(id).map(|s| s.enabled).unwrap_or(true)
}

fn effective_server_languages(
    id: &str,
    cfg: &lyrel_foundation::core::config::Config,
) -> Vec<String> {
    if let Some(entry) = cfg.lsp_servers.get(id)
        && !entry.languages.is_empty()
    {
        return entry.languages.clone();
    }
    builtin_lsp_preset(id)
        .map(|p| p.languages.iter().map(|s| (*s).to_string()).collect())
        .unwrap_or_default()
}

fn idle_shutdown_label(secs: Option<u64>) -> String {
    match secs {
        None => t(L10nKey::SettingsEditorLspIdleNever).to_string(),
        Some(s) => t_fmt(
            L10nKey::SettingsEditorLspIdleSeconds,
            &[("secs", &s.to_string())],
        ),
    }
}

fn host_display_label(host_id: HostId) -> String {
    if host_id.is_local() {
        t(L10nKey::AppAgentHooksThisComputer).to_string()
    } else {
        format!(
            "{} ({})",
            t(L10nKey::AppAgentHooksRemoteMachine),
            lsp_host_key(host_id)
        )
    }
}

fn dialog_labelled(
    label: &'static str,
    input: &Entity<InputState>,
    window: &Window,
    cx: &App,
) -> gpui_kit::Div {
    let tk = Tk::of(cx);
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    v_flex()
        .w_full()
        .gap(fs(6.))
        .child(
            div()
                .text_size(fs(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tk.k6)
                .child(label),
        )
        .child(kit::text_field(input, focused, false, &tk, cx).w_full())
}

impl SettingsView {
    fn refresh_editor_server_binary_status(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &mut Context<Self>,
    ) {
        self.page_editor.binary_status_probed = true;
        self.page_editor.binary_status_seq = self.page_editor.binary_status_seq.wrapping_add(1);
        let host_id = self.page_editor.host;
        let seq = self.page_editor.binary_status_seq;

        let host = HostRegistry::get(cx, host_id)
            .filter(|h| h.is_connected())
            .or_else(|| host_id.is_local().then(|| self.host.clone()));
        let Some(host) = host else {
            self.page_editor.binary_status.clear();
            cx.notify();
            return;
        };

        let mut commands: Vec<String> = BUILTIN_LSP_PRESETS
            .iter()
            .map(|p| effective_server_command_for_host(p.id, host_id, cfg))
            .filter(|c| !c.trim().is_empty())
            .collect();
        for id in cfg.lsp_servers.keys() {
            if builtin_lsp_preset(id).is_none() {
                let cmd = effective_server_command_for_host(id, host_id, cfg);
                if !cmd.trim().is_empty() {
                    commands.push(cmd);
                }
            }
        }
        commands.sort();
        commands.dedup();

        cx.spawn(async move |this, cx| {
            let results: BTreeMap<String, bool> = cx
                .background_executor()
                .spawn(async move {
                    commands
                        .into_iter()
                        .map(|cmd| {
                            let found = host.resolve_executable(&cmd).ok().flatten().is_some();
                            (cmd, found)
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.page_editor.binary_status_seq == seq && this.page_editor.host == host_id {
                    this.page_editor.binary_status = results;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_editor_lsp_host(&mut self, host_id: HostId, cx: &mut Context<Self>) {
        if self.page_editor.host == host_id {
            return;
        }
        self.page_editor.host = host_id;
        self.page_editor.binary_status.clear();
        let cfg = cx
            .try_global::<Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        self.refresh_editor_server_binary_status(&cfg, cx);
        cx.notify();
    }

    fn selected_editor_remote_host(&self) -> Option<(HostId, String)> {
        let host_id = self.page_editor.host;
        if host_id.is_local() {
            return None;
        }
        Some((host_id, host_display_label(host_id)))
    }

    fn open_add_lsp_server_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remote_host_option = self.selected_editor_remote_host();
        let id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldIdPlaceholder))
        });
        let languages_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldLanguagesPlaceholder))
        });
        let command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldCommandPlaceholder))
        });
        let args_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldArgsPlaceholder))
        });
        let env_input = cx.new(|cx| InputState::new(window, cx).placeholder("KEY=VALUE"));
        let settings_input = cx.new(|cx| InputState::new(window, cx).placeholder("{}"));
        let focus = id_input.read(cx).focus_handle(cx);
        self.page_editor.server_dialog = Some(LspServerDialogState {
            editing_id: None,
            is_builtin: false,
            scope: LspServerOverrideScope::Shared,
            remote_host_option,
            working_cfg: LspServerConfig::default(),
            id_input,
            languages_input,
            command_input,
            args_input,
            env_input,
            settings_input,
            error: None,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn open_edit_lsp_server_dialog(
        &mut self,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote_host_option = self.selected_editor_remote_host();
        let preset = builtin_lsp_preset(server_id);
        let entry = cx
            .try_global::<Config>()
            .and_then(|c| c.lsp_servers.get(server_id).cloned())
            .unwrap_or_default();

        let initial_scope = match &remote_host_option {
            Some((host_id, label)) => {
                if entry.hosts.contains_key(&lsp_host_key(*host_id)) {
                    LspServerOverrideScope::Host {
                        host_id: *host_id,
                        label: label.clone(),
                    }
                } else {
                    LspServerOverrideScope::Remote
                }
            }
            None => {
                if !entry.local.is_empty() {
                    LspServerOverrideScope::Local
                } else {
                    LspServerOverrideScope::Shared
                }
            }
        };

        let langs_str = if !entry.languages.is_empty() {
            entry.languages.join(", ")
        } else {
            preset.map(|p| p.languages.join(", ")).unwrap_or_default()
        };
        let (cmd_str, args_str, env_str) = scope_fields_for_dialog(&initial_scope, preset, &entry);
        let settings_str = entry
            .settings
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok())
            .unwrap_or_default();

        let id_val = server_id.to_string();
        let id_input = cx.new(|cx| InputState::new(window, cx).default_value(id_val.clone()));
        let languages_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldLanguagesPlaceholder))
                .default_value(langs_str)
        });
        let command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldCommandPlaceholder))
                .default_value(cmd_str)
        });
        let args_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::SettingsEditorServerFieldArgsPlaceholder))
                .default_value(args_str)
        });
        let env_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("KEY=VALUE")
                .default_value(env_str)
        });
        let settings_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("{}")
                .default_value(settings_str)
        });
        let focus = command_input.read(cx).focus_handle(cx);
        self.page_editor.server_dialog = Some(LspServerDialogState {
            editing_id: Some(id_val),
            is_builtin: preset.is_some(),
            scope: initial_scope,
            remote_host_option,
            working_cfg: entry,
            id_input,
            languages_input,
            command_input,
            args_input,
            env_input,
            settings_input,
            error: None,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn set_editor_server_dialog_scope(
        &mut self,
        new_scope: LspServerOverrideScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (old_scope, editing_id, cmd_raw, args_raw, env_raw, cmd_in, args_in, env_in) = {
            let Some(dlg) = self.page_editor.server_dialog.as_ref() else {
                return;
            };
            if dlg.scope == new_scope {
                return;
            }
            (
                dlg.scope.clone(),
                dlg.editing_id.clone(),
                dlg.command_input.read(cx).value().trim().to_string(),
                dlg.args_input.read(cx).value().to_string(),
                dlg.env_input.read(cx).value().to_string(),
                dlg.command_input.clone(),
                dlg.args_input.clone(),
                dlg.env_input.clone(),
            )
        };
        let preset = editing_id.as_deref().and_then(builtin_lsp_preset);
        let next_fields = {
            let Some(dlg) = self.page_editor.server_dialog.as_mut() else {
                return;
            };
            if let Err(err_key) = apply_scope_inputs_to_cfg(
                &old_scope,
                preset,
                cmd_raw,
                &args_raw,
                &env_raw,
                &mut dlg.working_cfg,
            ) {
                dlg.error = Some(t(err_key).to_string());
                cx.notify();
                return;
            }
            dlg.scope = new_scope.clone();
            dlg.error = None;
            scope_fields_for_dialog(&new_scope, preset, &dlg.working_cfg)
        };
        let (next_cmd, next_args, next_env) = next_fields;
        cmd_in.update(cx, |s, cx| s.set_value(next_cmd, window, cx));
        args_in.update(cx, |s, cx| s.set_value(next_args, window, cx));
        env_in.update(cx, |s, cx| s.set_value(next_env, window, cx));
        cx.notify();
    }

    fn cancel_editor_server_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_editor.server_dialog.take().is_none() {
            return;
        }
        if let Some(fh) = self.focus.clone() {
            window.focus(&fh, cx);
        }
        cx.notify();
    }

    fn save_editor_server_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (
            editing_id,
            is_builtin,
            scope,
            mut working_cfg,
            id_raw,
            langs_raw,
            cmd_raw,
            args_raw,
            env_raw,
            settings_raw,
        ) = {
            let Some(dlg) = self.page_editor.server_dialog.as_ref() else {
                return;
            };
            (
                dlg.editing_id.clone(),
                dlg.is_builtin,
                dlg.scope.clone(),
                dlg.working_cfg.clone(),
                dlg.id_input.read(cx).value().trim().to_string(),
                dlg.languages_input.read(cx).value().to_string(),
                dlg.command_input.read(cx).value().trim().to_string(),
                dlg.args_input.read(cx).value().to_string(),
                dlg.env_input.read(cx).value().to_string(),
                dlg.settings_input.read(cx).value().trim().to_string(),
            )
        };

        let id = editing_id.unwrap_or(id_raw);
        if id.is_empty() {
            if let Some(dlg) = self.page_editor.server_dialog.as_mut() {
                dlg.error = Some(t(L10nKey::SettingsEditorServerErrorIdRequired).to_string());
                cx.notify();
            }
            return;
        }
        let preset = builtin_lsp_preset(&id);
        if let Err(err_key) = apply_scope_inputs_to_cfg(
            &scope,
            preset,
            cmd_raw,
            &args_raw,
            &env_raw,
            &mut working_cfg,
        ) {
            if let Some(dlg) = self.page_editor.server_dialog.as_mut() {
                dlg.error = Some(t(err_key).to_string());
                cx.notify();
            }
            return;
        }
        if !is_builtin && !has_any_command(&working_cfg) {
            if let Some(dlg) = self.page_editor.server_dialog.as_mut() {
                dlg.error = Some(t(L10nKey::SettingsEditorServerErrorCommandRequired).to_string());
                cx.notify();
            }
            return;
        }
        let parsed_settings = if settings_raw.is_empty() {
            None
        } else {
            match serde_json::from_str::<serde_json::Value>(&settings_raw) {
                Ok(v) => Some(v),
                Err(_) => {
                    if let Some(dlg) = self.page_editor.server_dialog.as_mut() {
                        dlg.error =
                            Some(t(L10nKey::SettingsEditorServerErrorInvalidJson).to_string());
                        cx.notify();
                    }
                    return;
                }
            }
        };

        let existing = cx
            .try_global::<Config>()
            .and_then(|c| c.lsp_servers.get(&id).cloned())
            .unwrap_or_default();
        let parsed_langs = parse_languages_csv(&langs_raw);

        working_cfg.enabled = existing.enabled;
        working_cfg.languages = if preset.is_some_and(|p| {
            parsed_langs.len() == p.languages.len()
                && parsed_langs
                    .iter()
                    .zip(p.languages.iter())
                    .all(|(a, b)| a == b)
        }) {
            Vec::new()
        } else {
            parsed_langs
        };
        working_cfg.settings = parsed_settings;
        working_cfg.initialization_options = existing.initialization_options;

        let is_builtin_id = preset.is_some();
        self.mutate_config(window, cx, move |c| {
            if is_builtin_id && working_cfg == LspServerConfig::default() {
                c.lsp_servers.remove(&id);
            } else {
                c.lsp_servers.insert(id, working_cfg);
            }
        });
        let updated_cfg = cx
            .try_global::<Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        self.refresh_editor_server_binary_status(&updated_cfg, cx);
        self.page_editor.server_dialog = None;
        if let Some(fh) = self.focus.clone() {
            window.focus(&fh, cx);
        }
        cx.notify();
    }

    fn render_editor_server_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let dlg = self.page_editor.server_dialog.as_ref()?;
        let tk = Tk::of(cx);
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();

        let title = if dlg.editing_id.is_some() {
            t(L10nKey::SettingsEditorServerDialogEditTitle)
        } else {
            t(L10nKey::SettingsEditorServerDialogAddTitle)
        };
        let is_editing = dlg.editing_id.is_some();
        let error = dlg.error.clone();
        let current_scope = dlg.scope.clone();
        let remote_host_option = dlg.remote_host_option.clone();

        let id_field = if is_editing {
            let id_val = dlg.id_input.read(cx).value().to_string();
            v_flex()
                .w_full()
                .gap(fs(6.))
                .child(
                    div()
                        .text_size(fs(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tk.k6)
                        .child(t(L10nKey::SettingsEditorServerFieldId)),
                )
                .child(
                    div()
                        .h(fs(26.))
                        .px(fs(10.))
                        .rounded(fs(6.))
                        .bg(tk.k05)
                        .flex()
                        .items_center()
                        .text_size(fs(12.5))
                        .text_color(tk.k5)
                        .child(id_val),
                )
                .into_any_element()
        } else {
            dialog_labelled(
                t(L10nKey::SettingsEditorServerFieldId),
                &dlg.id_input,
                window,
                cx,
            )
            .into_any_element()
        };

        let mut scope_options: Vec<(LspServerOverrideScope, String)> = vec![
            (
                LspServerOverrideScope::Shared,
                t(L10nKey::SettingsEditorServerScopeShared).to_string(),
            ),
            (
                LspServerOverrideScope::Local,
                t(L10nKey::SettingsEditorServerScopeLocal).to_string(),
            ),
            (
                LspServerOverrideScope::Remote,
                t(L10nKey::SettingsEditorServerScopeRemote).to_string(),
            ),
        ];
        if let Some((host_id, label)) = remote_host_option {
            scope_options.push((
                LspServerOverrideScope::Host {
                    host_id,
                    label: label.clone(),
                },
                t_fmt(L10nKey::SettingsEditorServerScopeHost, &[("host", &label)]),
            ));
        }
        let current_scope_label = scope_options
            .iter()
            .find(|(sc, _)| *sc == current_scope)
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| t(L10nKey::SettingsEditorServerScopeShared).to_string());
        let scope_items: Vec<DropdownItem> = scope_options
            .into_iter()
            .map(|(sc, label)| {
                let checked = sc == current_scope;
                let weak = entity_weak.clone();
                DropdownItem::new(label, checked, move |window, cx| {
                    let target = sc.clone();
                    let _ = weak.update(cx, |this, cx| {
                        this.set_editor_server_dialog_scope(target, window, cx);
                    });
                })
            })
            .collect();
        let scope_ctrl = self.dropdown(
            "editor-lsp-dialog-scope",
            current_scope_label,
            scope_items,
            cx,
        );

        let scope_field = v_flex()
            .w_full()
            .gap(fs(6.))
            .child(
                div()
                    .text_size(fs(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.k6)
                    .child(t(L10nKey::SettingsEditorServerFieldScope)),
            )
            .child(scope_ctrl);

        let cancel_btn = kit::button(
            "editor-lsp-dialog-cancel",
            t(L10nKey::Cancel),
            kit::BtnKind::Secondary,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.cancel_editor_server_dialog(window, cx);
        }));

        let save_btn = kit::button(
            "editor-lsp-dialog-save",
            t(L10nKey::Save),
            kit::BtnKind::Primary,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.save_editor_server_dialog(window, cx);
        }));

        let card = v_flex()
            .id("editor-lsp-server-dialog")
            .w(fs(460.))
            .max_w_full()
            .rounded(fs(12.))
            .bg(theme.popover)
            .border_1()
            .border_color(tk.k15)
            .shadow(tk.popover())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
                        this.cancel_editor_server_dialog(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                h_flex()
                    .h(fs(46.))
                    .px(fs(18.))
                    .items_center()
                    .border_b_1()
                    .border_color(tk.k08)
                    .child(
                        div()
                            .text_size(fs(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.fg)
                            .child(title),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .px(fs(18.))
                    .py(fs(14.))
                    .gap(fs(12.))
                    .child(id_field)
                    .child(dialog_labelled(
                        t(L10nKey::SettingsEditorServerFieldLanguages),
                        &dlg.languages_input,
                        window,
                        cx,
                    ))
                    .child(scope_field)
                    .child(dialog_labelled(
                        t(L10nKey::SettingsEditorServerFieldCommand),
                        &dlg.command_input,
                        window,
                        cx,
                    ))
                    .child(dialog_labelled(
                        t(L10nKey::SettingsEditorServerFieldArgs),
                        &dlg.args_input,
                        window,
                        cx,
                    ))
                    .child(dialog_labelled(
                        t(L10nKey::SettingsEditorServerFieldEnv),
                        &dlg.env_input,
                        window,
                        cx,
                    ))
                    .child(dialog_labelled(
                        t(L10nKey::SettingsEditorServerFieldSettings),
                        &dlg.settings_input,
                        window,
                        cx,
                    ))
                    .when_some(error, |b, err| {
                        b.child(div().text_size(fs(12.)).text_color(tk.danger).child(err))
                    }),
            )
            .child(
                h_flex()
                    .h(fs(44.))
                    .px(fs(18.))
                    .gap(fs(8.))
                    .items_center()
                    .justify_end()
                    .border_t_1()
                    .border_color(tk.k08)
                    .child(cancel_btn)
                    .child(save_btn),
            );

        let scroll_y = (-self.content_scroll.offset().y.as_f32()).max(0.);
        let scrim = div()
            .id("editor-lsp-server-dialog-scrim")
            .absolute()
            .top(px(scroll_y))
            .left_0()
            .w_full()
            .min_h(fs(640.))
            .py(fs(24.))
            .px(fs(16.))
            .rounded(fs(10.))
            .bg(gpui_kit::black().opacity(0.32))
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.cancel_editor_server_dialog(window, cx);
                }),
            )
            .child(card);

        Some(scrim.into_any_element())
    }

    #[inline(never)]
    pub(super) fn render_sec_editor(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        if !self.page_editor.binary_status_probed {
            self.refresh_editor_server_binary_status(cfg, cx);
        }

        let tk = Tk::of(cx);
        let entity_weak = cx.entity().downgrade();
        let is_zh_ed = current_language_code() == "zh-CN";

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

        let mut col = v_flex().w_full();
        let mut has_any_group = false;
        let push_group_head =
            |col: gpui_kit::Div, has_any: &mut bool, title: &str, tk: &Tk| -> gpui_kit::Div {
                let head = kit::section_head(title, None, tk);
                let out = if *has_any {
                    col.child(div().mt(fs(40.)).child(head))
                } else {
                    col.child(head)
                };
                *has_any = true;
                out
            };

        // ---- 1. 编辑与显示 ----
        let mut display_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsEditorSoftWrap),
            t(L10nKey::SettingsEditorSoftWrapDesc),
            cfg.editor_soft_wrap != defaults.editor_soft_wrap,
        ) {
            display_rows.push(pref_row(
                t(L10nKey::SettingsEditorSoftWrap),
                t(L10nKey::SettingsEditorSoftWrapDesc),
                toggle_cfg(
                    "ed-wrap",
                    cfg.editor_soft_wrap,
                    |c, v| c.editor_soft_wrap = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsEditorGitGutter),
            t(L10nKey::SettingsEditorGitGutterDesc),
            cfg.editor_git_gutter != defaults.editor_git_gutter,
        ) {
            display_rows.push(pref_row(
                t(L10nKey::SettingsEditorGitGutter),
                t(L10nKey::SettingsEditorGitGutterDesc),
                toggle_cfg(
                    "ed-gutter",
                    cfg.editor_git_gutter,
                    |c, v| c.editor_git_gutter = v,
                    cx,
                ),
                cx,
            ));
        }

        // Next 独有项：文档布局（保留）
        let doc_layout_title = if is_zh_ed {
            "文档布局"
        } else {
            "Document Layout"
        };
        let doc_layout_desc = if is_zh_ed {
            "文件停靠在终端旁打开，或铺满整个工作区。"
        } else {
            "Dock editor beside terminal or fill workspace."
        };
        if show_row(
            doc_layout_title,
            doc_layout_desc,
            cfg.document_layout != defaults.document_layout,
        ) {
            let doc_layout_label = match cfg.document_layout {
                DocumentLayout::Dock => t(L10nKey::DocumentDock),
                DocumentLayout::Fill => t(L10nKey::DocumentFill),
            };
            let doc_items = [
                (DocumentLayout::Dock, L10nKey::DocumentDock),
                (DocumentLayout::Fill, L10nKey::DocumentFill),
            ]
            .into_iter()
            .map(|(layout, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), cfg.document_layout == layout, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.document_layout = layout);
                    });
                })
            })
            .collect();
            let doc_ctrl = self.dropdown("ed-doc-layout", doc_layout_label, doc_items, cx);
            display_rows.push(pref_row(doc_layout_title, doc_layout_desc, doc_ctrl, cx));
        }

        // Next 独有项：差异视图模式（保留）
        let diff_view_title = if is_zh_ed {
            "差异视图模式"
        } else {
            "Diff View Mode"
        };
        let diff_view_desc = if is_zh_ed {
            "Git 更改差异的默认展示方式。"
        } else {
            "Default presentation mode for Git diffs."
        };
        if show_row(
            diff_view_title,
            diff_view_desc,
            cfg.diff_view != defaults.diff_view,
        ) {
            let diff_view_label = match cfg.diff_view {
                DiffViewMode::Split => t(L10nKey::DiffViewSplit),
                DiffViewMode::Unified => t(L10nKey::DiffViewUnified),
                DiffViewMode::Content => t(L10nKey::DiffViewContent),
            };
            let diff_items = [
                (DiffViewMode::Split, L10nKey::DiffViewSplit),
                (DiffViewMode::Unified, L10nKey::DiffViewUnified),
                (DiffViewMode::Content, L10nKey::DiffViewContent),
            ]
            .into_iter()
            .map(|(mode, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), cfg.diff_view == mode, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.diff_view = mode);
                    });
                })
            })
            .collect();
            let diff_ctrl = self.dropdown("ed-diff-view", diff_view_label, diff_items, cx);
            display_rows.push(pref_row(diff_view_title, diff_view_desc, diff_ctrl, cx));
        }

        if !display_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsEditorGroupDisplay),
                &tk,
            );
            for row in display_rows {
                col = col.child(row);
            }
        }

        // ---- 2. 保存 ----
        let mut saving_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsEditorAutoSave),
            t(L10nKey::SettingsEditorAutoSaveDesc),
            cfg.editor_auto_save != defaults.editor_auto_save,
        ) {
            saving_rows.push(pref_row(
                t(L10nKey::SettingsEditorAutoSave),
                t(L10nKey::SettingsEditorAutoSaveDesc),
                toggle_cfg(
                    "ed-autosave",
                    cfg.editor_auto_save,
                    |c, v| c.editor_auto_save = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsEditorFormatOnSave),
            t(L10nKey::SettingsEditorFormatOnSaveDesc),
            cfg.editor_format_on_save != defaults.editor_format_on_save,
        ) {
            saving_rows.push(pref_row(
                t(L10nKey::SettingsEditorFormatOnSave),
                t(L10nKey::SettingsEditorFormatOnSaveDesc),
                toggle_cfg(
                    "ed-fmt",
                    cfg.editor_format_on_save,
                    |c, v| c.editor_format_on_save = v,
                    cx,
                ),
                cx,
            ));
        }
        if !saving_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsEditorGroupSaving),
                &tk,
            );
            for row in saving_rows {
                col = col.child(row);
            }
        }

        // ---- 3. 语法高亮 ----
        let mut syntax_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsEditorSemanticTokens),
            t(L10nKey::SettingsEditorSemanticTokensDesc),
            cfg.editor_semantic_tokens != defaults.editor_semantic_tokens,
        ) {
            let sem_label = match cfg.editor_semantic_tokens {
                SemanticTokensMode::Combined => t(L10nKey::SettingsEditorSemanticTokensCombined),
                SemanticTokensMode::Off => t(L10nKey::SettingsEditorSemanticTokensOff),
            };
            let sem_items = [
                (
                    SemanticTokensMode::Combined,
                    L10nKey::SettingsEditorSemanticTokensCombined,
                ),
                (
                    SemanticTokensMode::Off,
                    L10nKey::SettingsEditorSemanticTokensOff,
                ),
            ]
            .into_iter()
            .map(|(mode, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(
                    t(key),
                    cfg.editor_semantic_tokens == mode,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.editor_semantic_tokens = mode);
                        });
                    },
                )
            })
            .collect();
            let sem_ctrl = self.dropdown("ed-sem-tokens", sem_label, sem_items, cx);
            syntax_rows.push(pref_row(
                t(L10nKey::SettingsEditorSemanticTokens),
                t(L10nKey::SettingsEditorSemanticTokensDesc),
                sem_ctrl,
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsEditorDiffSyntaxHighlight),
            t(L10nKey::SettingsEditorDiffSyntaxHighlightDesc),
            cfg.editor_diff_syntax_highlight != defaults.editor_diff_syntax_highlight,
        ) {
            syntax_rows.push(pref_row(
                t(L10nKey::SettingsEditorDiffSyntaxHighlight),
                t(L10nKey::SettingsEditorDiffSyntaxHighlightDesc),
                toggle_cfg(
                    "ed-diff-hl",
                    cfg.editor_diff_syntax_highlight,
                    |c, v| c.editor_diff_syntax_highlight = v,
                    cx,
                ),
                cx,
            ));
        }
        if !syntax_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsEditorGroupSyntax),
                &tk,
            );
            for row in syntax_rows {
                col = col.child(row);
            }
        }

        // ---- 4. 语言服务器 (LSP) ----
        let mode_label = |m: LspActivationMode| match m {
            LspActivationMode::OnDemand => t(L10nKey::SettingsEditorLspModeOnDemand),
            LspActivationMode::Auto => t(L10nKey::SettingsEditorLspModeAuto),
            LspActivationMode::Off => t(L10nKey::SettingsEditorLspModeOff),
        };
        let mut lsp_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsEditorLspLocalMode),
            t(L10nKey::SettingsEditorLspLocalModeDesc),
            cfg.lsp_local_mode != defaults.lsp_local_mode,
        ) {
            let items = [
                LspActivationMode::OnDemand,
                LspActivationMode::Auto,
                LspActivationMode::Off,
            ]
            .into_iter()
            .map(|mode| {
                let weak = entity_weak.clone();
                DropdownItem::new(
                    mode_label(mode),
                    cfg.lsp_local_mode == mode,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.lsp_local_mode = mode);
                        });
                    },
                )
            })
            .collect();
            let ctrl = self.dropdown("ed-lsp-local", mode_label(cfg.lsp_local_mode), items, cx);
            lsp_rows.push(pref_row(
                t(L10nKey::SettingsEditorLspLocalMode),
                t(L10nKey::SettingsEditorLspLocalModeDesc),
                ctrl,
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsEditorLspRemoteMode),
            t(L10nKey::SettingsEditorLspRemoteModeDesc),
            cfg.lsp_remote_mode != defaults.lsp_remote_mode,
        ) {
            let items = [
                LspActivationMode::OnDemand,
                LspActivationMode::Auto,
                LspActivationMode::Off,
            ]
            .into_iter()
            .map(|mode| {
                let weak = entity_weak.clone();
                DropdownItem::new(
                    mode_label(mode),
                    cfg.lsp_remote_mode == mode,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.lsp_remote_mode = mode);
                        });
                    },
                )
            })
            .collect();
            let ctrl = self.dropdown("ed-lsp-remote", mode_label(cfg.lsp_remote_mode), items, cx);
            lsp_rows.push(pref_row(
                t(L10nKey::SettingsEditorLspRemoteMode),
                t(L10nKey::SettingsEditorLspRemoteModeDesc),
                ctrl,
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsEditorLspIdleShutdown),
            t(L10nKey::SettingsEditorLspIdleShutdownDesc),
            cfg.lsp_idle_shutdown_secs != defaults.lsp_idle_shutdown_secs,
        ) {
            let cur_idle = cfg.lsp_idle_shutdown_secs;
            let mut idle_items: Vec<DropdownItem> = LSP_IDLE_PRESETS
                .iter()
                .map(|&secs| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(
                        idle_shutdown_label(secs),
                        cur_idle == secs,
                        move |window, cx| {
                            let sanitized = secs.filter(|&s| s > 0).map(|s| s.clamp(5, 3600));
                            let _ = weak.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.lsp_idle_shutdown_secs = sanitized;
                                });
                            });
                        },
                    )
                })
                .collect();
            if !LSP_IDLE_PRESETS.contains(&cur_idle) {
                idle_items.push(DropdownItem::new(
                    idle_shutdown_label(cur_idle),
                    true,
                    |_, _| {},
                ));
            }
            let idle_ctrl =
                self.dropdown("ed-lsp-idle", idle_shutdown_label(cur_idle), idle_items, cx);
            lsp_rows.push(pref_row(
                t(L10nKey::SettingsEditorLspIdleShutdown),
                t(L10nKey::SettingsEditorLspIdleShutdownDesc),
                idle_ctrl,
                cx,
            ));
        }

        // 按语言选择服务器（补齐 main）
        if show_row(
            t(L10nKey::SettingsEditorLspLanguageServers),
            t(L10nKey::SettingsEditorLspLanguageServersDesc),
            !cfg.lsp_languages.is_empty(),
        ) {
            let lang_ix = COMMON_LSP_LANGUAGES
                .iter()
                .position(|l| l.id == self.page_editor.selected_language)
                .unwrap_or(0);
            let lang_entry = &COMMON_LSP_LANGUAGES[lang_ix];
            let lang_id = lang_entry.id;

            let lang_items: Vec<DropdownItem> = COMMON_LSP_LANGUAGES
                .iter()
                .map(|l| {
                    let weak = entity_weak.clone();
                    let target_id = l.id.to_string();
                    DropdownItem::new(l.display_name, l.id == lang_id, move |_, cx| {
                        let tid = target_id.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.page_editor.selected_language = tid;
                            cx.notify();
                        });
                    })
                })
                .collect();
            let lang_picker = self.dropdown(
                "editor-lsp-lang-select",
                lang_entry.display_name,
                lang_items,
                cx,
            );

            let candidates = candidate_servers_for_language(lang_id, &cfg.lsp_servers);
            let lang_cfg = cfg.lsp_languages.get(lang_id).cloned().unwrap_or_default();
            let default_primary = default_primary_server_for_language(lang_id);

            // Primary server dropdown
            let default_primary_label = default_primary
                .map(|id| t_fmt(L10nKey::SettingsEditorServerDefault, &[("name", id)]))
                .unwrap_or_else(|| t(L10nKey::SettingsEditorLspNone).to_string());
            let mut primary_opts: Vec<(Option<String>, String)> =
                vec![(None, default_primary_label.clone())];
            for id in &candidates {
                if Some(id.as_str()) != default_primary {
                    primary_opts.push((Some(id.clone()), id.clone()));
                }
            }
            if let Some(ref cur) = lang_cfg.primary
                && Some(cur.as_str()) != default_primary
                && !primary_opts
                    .iter()
                    .any(|(p, _)| p.as_deref() == Some(cur.as_str()))
            {
                primary_opts.push((Some(cur.clone()), cur.clone()));
            }
            let current_primary_label = match lang_cfg.primary.as_deref() {
                None => default_primary_label,
                Some(p) if Some(p) == default_primary => default_primary_label,
                Some(p) => p.to_string(),
            };
            let primary_items: Vec<DropdownItem> = primary_opts
                .into_iter()
                .map(|(opt_id, label)| {
                    let checked = match (&lang_cfg.primary, &opt_id) {
                        (None, None) => true,
                        (Some(cur), None) => Some(cur.as_str()) == default_primary,
                        (Some(cur), Some(oid)) => cur == oid,
                        _ => false,
                    };
                    let weak = entity_weak.clone();
                    let lang_key = lang_id.to_string();
                    DropdownItem::new(label, checked, move |window, cx| {
                        let picked = opt_id.clone();
                        let lk = lang_key.clone();
                        let _ = weak.update(cx, |this, cx| {
                            let def_p = default_primary_server_for_language(&lk);
                            let normalized =
                                picked.filter(|p| Some(p.as_str()) != def_p && !p.is_empty());
                            this.mutate_config(window, cx, |c| {
                                let entry = c.lsp_languages.entry(lk.clone()).or_default();
                                entry.primary = normalized;
                                if let Some(ref p) = entry.primary {
                                    entry.additional.retain(|s| s != p);
                                }
                                if entry.is_empty() {
                                    c.lsp_languages.remove(&lk);
                                }
                            });
                        });
                    })
                })
                .collect();
            let primary_ctrl = self.dropdown(
                "editor-lsp-primary",
                current_primary_label,
                primary_items,
                cx,
            );

            // Additional servers dropdown (multi-select)
            let effective_primary = lang_cfg
                .primary
                .as_deref()
                .or(default_primary)
                .unwrap_or("");
            let additional_candidates: Vec<String> = candidates
                .iter()
                .filter(|id| id.as_str() != effective_primary)
                .cloned()
                .collect();
            let additional_ctrl = if additional_candidates.is_empty() {
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k45)
                    .child(t(L10nKey::SettingsEditorLspNone))
                    .into_any_element()
            } else {
                let summary = if lang_cfg.additional.is_empty() {
                    t(L10nKey::SettingsEditorLspNone).to_string()
                } else {
                    lang_cfg.additional.join(", ")
                };
                let add_items: Vec<DropdownItem> = additional_candidates
                    .into_iter()
                    .map(|sid| {
                        let active = lang_cfg.additional.iter().any(|s| s == &sid);
                        let weak = entity_weak.clone();
                        let lang_key = lang_id.to_string();
                        DropdownItem::new(sid.clone(), active, move |window, cx| {
                            let lk = lang_key.clone();
                            let s = sid.clone();
                            let _ = weak.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |c| {
                                    let entry = c.lsp_languages.entry(lk.clone()).or_default();
                                    if let Some(pos) = entry.additional.iter().position(|x| x == &s)
                                    {
                                        entry.additional.remove(pos);
                                    } else {
                                        entry.additional.push(s);
                                    }
                                    if entry.is_empty() {
                                        c.lsp_languages.remove(&lk);
                                    }
                                });
                            });
                        })
                    })
                    .collect();
                self.dropdown("editor-lsp-additional", summary, add_items, cx)
            };

            // Preferred formatter dropdown
            let auto_fmt_label = t(L10nKey::SettingsEditorLspFormatterAuto).to_string();
            let mut fmt_opts: Vec<(Option<String>, String)> = vec![(None, auto_fmt_label.clone())];
            for id in &candidates {
                fmt_opts.push((Some(id.clone()), id.clone()));
            }
            if let Some(ref cur) = lang_cfg.formatter
                && !fmt_opts
                    .iter()
                    .any(|(p, _)| p.as_deref() == Some(cur.as_str()))
            {
                fmt_opts.push((Some(cur.clone()), cur.clone()));
            }
            let current_fmt_label = lang_cfg.formatter.clone().unwrap_or(auto_fmt_label);
            let fmt_items: Vec<DropdownItem> = fmt_opts
                .into_iter()
                .map(|(opt_id, label)| {
                    let checked = lang_cfg.formatter == opt_id;
                    let weak = entity_weak.clone();
                    let lang_key = lang_id.to_string();
                    DropdownItem::new(label, checked, move |window, cx| {
                        let picked = opt_id.clone().filter(|s| !s.is_empty());
                        let lk = lang_key.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| {
                                let entry = c.lsp_languages.entry(lk.clone()).or_default();
                                entry.formatter = picked;
                                if entry.is_empty() {
                                    c.lsp_languages.remove(&lk);
                                }
                            });
                        });
                    })
                })
                .collect();
            let formatter_ctrl =
                self.dropdown("editor-lsp-formatter", current_fmt_label, fmt_items, cx);

            let sub_row = |label: &'static str, control: gpui_kit::AnyElement| {
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(fs(12.))
                    .child(div().text_size(fs(12.5)).text_color(tk.k6).child(label))
                    .child(control)
            };

            let detail_panel = v_flex()
                .w_full()
                .mt(fs(4.))
                .p(fs(12.))
                .rounded(fs(8.))
                .bg(tk.k04)
                .gap(fs(10.))
                .child(sub_row(t(L10nKey::SettingsEditorLspPrimary), primary_ctrl))
                .child(sub_row(
                    t(L10nKey::SettingsEditorLspAdditional),
                    additional_ctrl,
                ))
                .child(sub_row(
                    t(L10nKey::SettingsEditorLspFormatter),
                    formatter_ctrl,
                ));

            lsp_rows.push(
                v_flex()
                    .w_full()
                    .gap(fs(4.))
                    .child(pref_row(
                        t(L10nKey::SettingsEditorLspLanguageServers),
                        t(L10nKey::SettingsEditorLspLanguageServersDesc),
                        lang_picker,
                        cx,
                    ))
                    .child(detail_panel)
                    .into_any_element(),
            );
        }

        if !lsp_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsEditorGroupLsp),
                &tk,
            );
            for row in lsp_rows {
                col = col.child(row);
            }
        }

        // ---- 5. 服务器管理 ----
        let show_servers = show_row(
            t(L10nKey::SettingsEditorGroupServers),
            t(L10nKey::SettingsEditorServersDesc),
            !cfg.lsp_servers.is_empty(),
        );
        let show_config_json = show_row(
            t(L10nKey::SettingsEditorOpenConfigJson),
            t(L10nKey::SettingsEditorOpenConfigJsonDesc),
            false,
        );

        if show_servers || show_config_json {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsEditorGroupServers),
                &tk,
            );

            if show_servers {
                let add_btn = kit::button(
                    "editor-lsp-add-server",
                    t(L10nKey::SettingsEditorServerAdd),
                    kit::BtnKind::Secondary,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_add_lsp_server_dialog(window, cx);
                }));

                col = col.child(pref_row(
                    t(L10nKey::SettingsEditorGroupServers),
                    t(L10nKey::SettingsEditorServersDesc),
                    add_btn,
                    cx,
                ));

                // 检查主机
                let selected_host = self.page_editor.host;
                let host_ids = HostRegistry::ids(cx);
                let host_items: Vec<DropdownItem> = host_ids
                    .into_iter()
                    .filter(|&hid| {
                        hid.is_local()
                            || HostRegistry::lookup(cx, hid)
                                .is_some_and(|h| h.is_connected() && h.is_machine_host())
                    })
                    .map(|hid| {
                        let weak = entity_weak.clone();
                        DropdownItem::new(
                            host_display_label(hid),
                            hid == selected_host,
                            move |_, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.select_editor_lsp_host(hid, cx);
                                });
                            },
                        )
                    })
                    .collect();
                let host_picker = self.dropdown(
                    "editor-lsp-host",
                    host_display_label(selected_host),
                    host_items,
                    cx,
                );
                col = col.child(pref_row(
                    t(L10nKey::SettingsEditorServersInspectHost),
                    t(L10nKey::SettingsEditorServersInspectHostDesc),
                    host_picker,
                    cx,
                ));

                // 服务器列表（内置预设 + 自定义服务器）
                let mut server_entries: Vec<(
                    String,
                    String,
                    bool,
                    bool,
                    String,
                    Vec<String>,
                    Option<&'static str>,
                )> = BUILTIN_LSP_PRESETS
                    .iter()
                    .map(|p| {
                        (
                            p.id.to_string(),
                            p.display_name.to_string(),
                            true,
                            effective_server_enabled(p.id, cfg),
                            effective_server_command_for_host(p.id, selected_host, cfg),
                            effective_server_languages(p.id, cfg),
                            active_override_badge(p.id, selected_host, cfg),
                        )
                    })
                    .collect();
                for id in cfg.lsp_servers.keys() {
                    if builtin_lsp_preset(id).is_none() {
                        server_entries.push((
                            id.clone(),
                            id.clone(),
                            false,
                            effective_server_enabled(id, cfg),
                            effective_server_command_for_host(id, selected_host, cfg),
                            effective_server_languages(id, cfg),
                            active_override_badge(id, selected_host, cfg),
                        ));
                    }
                }

                let mut list = v_flex()
                    .w_full()
                    .mt(fs(4.))
                    .mb(fs(8.))
                    .rounded(fs(8.))
                    .bg(tk.k04)
                    .overflow_hidden();

                for (idx, (id, display_name, is_builtin, enabled, cmd, langs, override_badge)) in
                    server_entries.into_iter().enumerate()
                {
                    let installed = if cmd.is_empty() {
                        None
                    } else {
                        self.page_editor.binary_status.get(&cmd).copied()
                    };
                    let status_text = match installed {
                        Some(true) => t(L10nKey::SettingsEditorServerInstalled),
                        Some(false) => t(L10nKey::SettingsEditorServerNotFound),
                        None => "",
                    };
                    let status_color = match installed {
                        Some(true) => tk.ok,
                        _ => tk.k45,
                    };
                    let origin = if is_builtin {
                        t(L10nKey::SettingsEditorServerBuiltin)
                    } else {
                        t(L10nKey::SettingsEditorServerCustom)
                    };
                    let detail = if langs.is_empty() {
                        cmd.clone()
                    } else {
                        langs.join(", ")
                    };
                    let subtitle = match override_badge {
                        Some(badge) => format!("{origin} · {badge} · {detail}"),
                        None => format!("{origin} · {detail}"),
                    };

                    let id_for_edit = id.clone();
                    let edit_btn = kit::button(
                        SharedString::from(format!("editor-lsp-server-edit-{id}")),
                        t(L10nKey::SettingsEditorServerEdit),
                        kit::BtnKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_edit_lsp_server_dialog(&id_for_edit, window, cx);
                    }));

                    let delete_btn = (!is_builtin).then(|| {
                        let id_for_del = id.clone();
                        kit::button(
                            SharedString::from(format!("editor-lsp-server-delete-{id}")),
                            t(L10nKey::SettingsEditorServerDelete),
                            kit::BtnKind::Danger,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let del_id = id_for_del.clone();
                                this.mutate_config(window, cx, move |c| {
                                    c.lsp_servers.remove(&del_id);
                                    let mut empty_langs = Vec::new();
                                    for (lang, lcfg) in &mut c.lsp_languages {
                                        if lcfg.primary.as_deref() == Some(del_id.as_str()) {
                                            lcfg.primary = None;
                                        }
                                        if lcfg.formatter.as_deref() == Some(del_id.as_str()) {
                                            lcfg.formatter = None;
                                        }
                                        lcfg.additional.retain(|s| s != &del_id);
                                        if lcfg.is_empty() {
                                            empty_langs.push(lang.clone());
                                        }
                                    }
                                    for lang in empty_langs {
                                        c.lsp_languages.remove(&lang);
                                    }
                                });
                                let updated = cx
                                    .try_global::<Config>()
                                    .map(|c| c.0.clone())
                                    .unwrap_or_default();
                                this.refresh_editor_server_binary_status(&updated, cx);
                            },
                        ))
                    });

                    let id_for_toggle = id.clone();
                    let weak_toggle = entity_weak.clone();
                    let toggle = kit::switch(SharedString::from(format!(
                        "editor-lsp-server-enabled-{id}"
                    )))
                    .checked(enabled)
                    .on_click(move |on: &bool, window, cx| {
                        let sid = id_for_toggle.clone();
                        let next_on = *on;
                        let is_bi = is_builtin;
                        let _ = weak_toggle.update(cx, |this, cx| {
                            this.mutate_config(window, cx, move |c| {
                                let entry = c.lsp_servers.entry(sid.clone()).or_default();
                                entry.enabled = next_on;
                                if is_bi && *entry == LspServerConfig::default() {
                                    c.lsp_servers.remove(&sid);
                                }
                            });
                        });
                    });

                    list = list.child(
                        h_flex()
                            .id(("ed-lsp-srv", idx))
                            .w_full()
                            .px(fs(12.))
                            .py(fs(8.))
                            .gap(fs(10.))
                            .items_center()
                            .justify_between()
                            .when(idx > 0, |r| r.border_t_1().border_color(tk.k06))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(fs(2.))
                                    .child(
                                        h_flex()
                                            .gap(fs(8.))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(fs(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(tk.fg)
                                                    .truncate()
                                                    .child(display_name),
                                            )
                                            .when(!status_text.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .text_size(fs(11.5))
                                                        .text_color(status_color)
                                                        .child(status_text),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(11.5))
                                            .text_color(tk.k5)
                                            .truncate()
                                            .child(subtitle),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(fs(6.))
                                    .child(edit_btn)
                                    .children(delete_btn)
                                    .child(toggle),
                            ),
                    );
                }

                col = col.child(list);
            }

            if show_config_json {
                let open_btn = kit::button(
                    "ed-open-config-json",
                    t(L10nKey::SettingsEditorOpenConfigJson),
                    kit::BtnKind::Secondary,
                )
                .on_click(|_, _, _| {
                    if let Some(dir) = lyrel_foundation::core::config::config_dir_path() {
                        let path = dir.join("config.json");
                        if !path.exists() {
                            Config::default().save();
                        }
                        crate::ui::open_external_path(&path);
                    }
                });
                col = col.child(pref_row(
                    t(L10nKey::SettingsEditorOpenConfigJson),
                    t(L10nKey::SettingsEditorOpenConfigJsonDesc),
                    open_btn,
                    cx,
                ));
            }
        }

        let dialog_overlay = self.render_editor_server_dialog(window, cx);
        div()
            .w_full()
            .relative()
            .child(col)
            .children(dialog_overlay)
            .into_any_element()
    }
}

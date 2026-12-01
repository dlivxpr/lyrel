//! The dedicated Editor (Settings) page: editing & display, saving, syntax
//! highlighting, Language Servers (LSP) activation & per-language selection,
//! and Server Management with an Add/Edit modal dialog and `config.json` shortcut.

use std::collections::BTreeMap;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, IntoElement, MouseButton, SharedString, Window, div,
    px,
};

use super::kit::{self, Tk, fs};
use super::shell::MenuEntry;
use super::*;
use crate::ui::dialog;
use lyrel_core::core::config::{
    BUILTIN_LSP_PRESETS, BuiltinLspPreset, COMMON_LSP_LANGUAGES, LspActivationMode,
    LspServerConfig, LspServerHostOverride, SemanticTokensMode, builtin_lsp_preset,
    candidate_servers_for_language, default_primary_server_for_language, lsp_host_key,
};
use lyrel_ui_base::config::CoreConfig;
use lyrel_ui_base::host_registry::HostRegistry;

/// Idle shutdown presets offered in the dropdown (`None` = Never).
const LSP_IDLE_PRESETS: [Option<u64>; 5] = [Some(30), Some(60), Some(300), Some(900), None];

/// Which host scope the Add / Edit language server dialog is currently editing
/// for `command`, `args`, and `env`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LspServerOverrideScope {
    /// Shared default (`LspServerConfig::command` / `args` / `env`).
    Shared,
    /// Local desktop override (`LspServerConfig::local`).
    Local,
    /// Default remote override (`LspServerConfig::remote`).
    Remote,
    /// Per-host override (`LspServerConfig::hosts[lsp_host_key(host_id)]`).
    Host { host_id: HostId, label: String },
}

/// Section-local state for the Editor settings page.
pub(crate) struct EditorSettingsState {
    /// Currently selected language id in the per-language server selector.
    pub(crate) selected_language: String,
    /// Selected host for LSP binary inspection and per-host override scoping.
    pub(crate) host: HostId,
    /// Cached `Host::resolve_executable` lookup results for `host`
    /// (command -> installed), refreshed off the UI thread so rendering never
    /// blocks.
    pub(crate) binary_status: BTreeMap<String, bool>,
    /// Monotonic generation counter to drop stale background probe completions.
    pub(crate) binary_status_seq: u64,
    /// Active Add / Edit language server dialog, when open.
    pub(crate) server_dialog: Option<LspServerDialogState>,
}

pub(crate) struct LspServerDialogState {
    /// Existing server id being edited (`None` when adding a new custom server).
    pub(crate) editing_id: Option<String>,
    pub(crate) is_builtin: bool,
    /// Which command/args/env scope is currently loaded in the form inputs.
    pub(crate) scope: LspServerOverrideScope,
    /// Optional connected remote host available as a per-host override target.
    pub(crate) remote_host_option: Option<(HostId, String)>,
    /// Working copy of the server configuration so edits across scopes are
    /// preserved until the user clicks Save.
    pub(crate) working_cfg: LspServerConfig,
    pub(crate) id_input: Entity<InputState>,
    pub(crate) languages_input: Entity<InputState>,
    pub(crate) command_input: Entity<InputState>,
    pub(crate) args_input: Entity<InputState>,
    pub(crate) env_input: Entity<InputState>,
    pub(crate) settings_input: Entity<InputState>,
    pub(crate) error: Option<String>,
}

impl EditorSettingsState {
    pub(crate) fn new(initial_host: HostId) -> Self {
        Self {
            selected_language: COMMON_LSP_LANGUAGES[0].id.to_string(),
            host: initial_host,
            binary_status: BTreeMap::new(),
            binary_status_seq: 0,
            server_dialog: None,
        }
    }
}

impl Default for EditorSettingsState {
    fn default() -> Self {
        Self::new(HostId::LOCAL)
    }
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

fn effective_server_command_for_host(id: &str, host: HostId, cfg: &Config) -> String {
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

fn active_override_badge(id: &str, host: HostId, cfg: &Config) -> Option<&'static str> {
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
                .map(|a| super::arguments::join_shell_args(a))
                .or_else(|| {
                    preset.map(|p| {
                        let owned: Vec<String> =
                            p.default_args.iter().map(|s| (*s).to_string()).collect();
                        super::arguments::join_shell_args(&owned)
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
                .map(|a| super::arguments::join_shell_args(a))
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
                .map(|a| super::arguments::join_shell_args(a))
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
                .map(|a| super::arguments::join_shell_args(a))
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
    let parsed_args = super::arguments::split_shell_args(args_raw)
        .map_err(|_| L10nKey::SettingsEditorServerErrorInvalidArgs)?;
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

fn effective_server_enabled(id: &str, cfg: &Config) -> bool {
    cfg.lsp_servers.get(id).map(|s| s.enabled).unwrap_or(true)
}

fn effective_server_languages(id: &str, cfg: &Config) -> Vec<String> {
    if let Some(entry) = cfg.lsp_servers.get(id)
        && !entry.languages.is_empty()
    {
        return entry.languages.clone();
    }
    builtin_lsp_preset(id)
        .map(|p| p.languages.iter().map(|s| (*s).to_string()).collect())
        .unwrap_or_default()
}

fn activation_mode_index(mode: LspActivationMode) -> usize {
    match mode {
        LspActivationMode::OnDemand => 0,
        LspActivationMode::Auto => 1,
        LspActivationMode::Off => 2,
    }
}

fn activation_mode_from_index(ix: usize) -> LspActivationMode {
    match ix {
        0 => LspActivationMode::OnDemand,
        1 => LspActivationMode::Auto,
        _ => LspActivationMode::Off,
    }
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

impl SettingsWindow {
    /// Switch the host inspected by Settings -> Editor Server Management and
    /// re-probe server binaries on that host off the UI thread.
    pub(crate) fn select_editor_lsp_host(&mut self, host: HostId, cx: &mut Context<Self>) {
        if let Some(s) = self.active_settings_mut() {
            if s.editor.host == host {
                return;
            }
            s.editor.host = host;
            s.editor.binary_status.clear();
        }
        self.refresh_editor_server_binary_status(cx);
        cx.notify();
    }

    /// Kick off an off-UI-thread `Host::resolve_executable` probe for every
    /// built-in and configured language server command on the selected host so
    /// the Server Management list can display accurate installation status
    /// without blocking render.
    pub(crate) fn refresh_editor_server_binary_status(&mut self, cx: &mut Context<Self>) {
        let (host_id, seq) = match self.active_settings_mut() {
            Some(s) => {
                s.editor.binary_status_seq = s.editor.binary_status_seq.wrapping_add(1);
                (s.editor.host, s.editor.binary_status_seq)
            }
            None => return,
        };
        let Some(host) = HostRegistry::get(cx, host_id).filter(|h| h.is_connected()) else {
            if let Some(s) = self.active_settings_mut() {
                s.editor.binary_status.clear();
                cx.notify();
            }
            return;
        };
        let cfg = cx.global::<Config>();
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
            let results: Option<BTreeMap<String, bool>> =
                lyrel_ui_base::host_ops::off_thread(move || {
                    commands
                        .into_iter()
                        .map(|cmd| {
                            let found = host.resolve_executable(&cmd).ok().flatten().is_some();
                            (cmd, found)
                        })
                        .collect()
                })
                .await;
            let Some(results) = results else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.active_settings_mut()
                    && s.editor.binary_status_seq == seq
                    && s.editor.host == host_id
                {
                    s.editor.binary_status = results;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_settings_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        Self::settings_page([
            self.render_editor_display_group(cx),
            self.render_editor_saving_group(cx),
            self.render_editor_syntax_group(cx),
            self.render_editor_lsp_group(cx),
            self.render_editor_servers_group(cx),
        ])
    }

    fn render_editor_display_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let (soft_wrap, git_gutter) = (cfg.editor_soft_wrap, cfg.editor_git_gutter);
        let soft_wrap_sw =
            self.settings_switch("wt-editor-soft-wrap", soft_wrap, cx, |this, on, _, cx| {
                this.set_editor_soft_wrap(on, cx)
            });
        let git_gutter_sw =
            self.settings_switch("wt-editor-git-gutter", git_gutter, cx, |this, on, _, cx| {
                this.set_editor_git_gutter(on, cx)
            });
        self.settings_group(
            Some(t(L10nKey::SettingsEditorGroupDisplay)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsEditorSoftWrap),
                    t(L10nKey::SettingsEditorSoftWrapDesc),
                    soft_wrap_sw,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsEditorGitGutter),
                    t(L10nKey::SettingsEditorGitGutterDesc),
                    git_gutter_sw,
                    cx,
                ),
            ]
            .map(IntoElement::into_any_element),
            cx,
        )
    }

    fn render_editor_saving_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let (auto_save, format_on_save) = (cfg.editor_auto_save, cfg.editor_format_on_save);
        let auto_save_sw =
            self.settings_switch("wt-editor-auto-save", auto_save, cx, |this, on, _, cx| {
                this.set_editor_auto_save(on, cx)
            });
        let format_sw = self.settings_switch(
            "wt-editor-format-on-save",
            format_on_save,
            cx,
            |this, on, _, cx| this.set_editor_format_on_save(on, cx),
        );
        self.settings_group(
            Some(t(L10nKey::SettingsEditorGroupSaving)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsEditorAutoSave),
                    t(L10nKey::SettingsEditorAutoSaveDesc),
                    auto_save_sw,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsEditorFormatOnSave),
                    t(L10nKey::SettingsEditorFormatOnSaveDesc),
                    format_sw,
                    cx,
                ),
            ]
            .map(IntoElement::into_any_element),
            cx,
        )
    }

    fn render_editor_syntax_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let semantic_mode = cfg.editor_semantic_tokens;
        let diff_hl = cfg.editor_diff_syntax_highlight;

        let semantic_ix = match semantic_mode {
            SemanticTokensMode::Combined => 0,
            SemanticTokensMode::Off => 1,
        };
        let semantic_ctrl = self.settings_choice(
            "editor-semantic-tokens",
            &[
                t(L10nKey::SettingsEditorSemanticTokensCombined),
                t(L10nKey::SettingsEditorSemanticTokensOff),
            ],
            semantic_ix,
            cx,
            |this, ix, _, cx| {
                let mode = if ix == 0 {
                    SemanticTokensMode::Combined
                } else {
                    SemanticTokensMode::Off
                };
                this.set_editor_semantic_tokens(mode, cx);
            },
        );
        let diff_hl_sw = self.settings_switch(
            "wt-editor-diff-syntax-highlight",
            diff_hl,
            cx,
            |this, on, _, cx| this.set_editor_diff_syntax_highlight(on, cx),
        );
        self.settings_group(
            Some(t(L10nKey::SettingsEditorGroupSyntax)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsEditorSemanticTokens),
                    t(L10nKey::SettingsEditorSemanticTokensDesc),
                    semantic_ctrl,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsEditorDiffSyntaxHighlight),
                    t(L10nKey::SettingsEditorDiffSyntaxHighlightDesc),
                    diff_hl_sw,
                    cx,
                ),
            ]
            .map(IntoElement::into_any_element),
            cx,
        )
    }

    fn render_editor_lsp_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let local_mode = cfg.lsp_local_mode;
        let remote_mode = cfg.lsp_remote_mode;
        let idle_secs = cfg.lsp_idle_shutdown_secs;

        let mode_labels = [
            t(L10nKey::SettingsEditorLspModeOnDemand),
            t(L10nKey::SettingsEditorLspModeAuto),
            t(L10nKey::SettingsEditorLspModeOff),
        ];
        let local_ctrl = self.settings_choice(
            "editor-lsp-local-mode",
            &mode_labels,
            activation_mode_index(local_mode),
            cx,
            |this, ix, _, cx| this.set_lsp_local_mode(activation_mode_from_index(ix), cx),
        );
        let remote_ctrl = self.settings_choice(
            "editor-lsp-remote-mode",
            &mode_labels,
            activation_mode_index(remote_mode),
            cx,
            |this, ix, _, cx| this.set_lsp_remote_mode(activation_mode_from_index(ix), cx),
        );

        let mut idle_labels: Vec<String> = LSP_IDLE_PRESETS
            .iter()
            .map(|&v| idle_shutdown_label(v))
            .collect();
        let idle_ix = match LSP_IDLE_PRESETS.iter().position(|&v| v == idle_secs) {
            Some(ix) => ix,
            None => {
                idle_labels.push(idle_shutdown_label(idle_secs));
                idle_labels.len() - 1
            }
        };
        let idle_refs: Vec<&str> = idle_labels.iter().map(String::as_str).collect();
        let idle_ctrl = self.settings_choice(
            "editor-lsp-idle-shutdown",
            &idle_refs,
            idle_ix,
            cx,
            |this, ix, _, cx| {
                if let Some(&secs) = LSP_IDLE_PRESETS.get(ix) {
                    this.set_lsp_idle_shutdown_secs(secs, cx);
                }
            },
        );

        let per_language = self.render_editor_per_language_selector(cx);

        self.settings_group(
            Some(t(L10nKey::SettingsEditorGroupLsp)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsEditorLspLocalMode),
                    t(L10nKey::SettingsEditorLspLocalModeDesc),
                    local_ctrl,
                    cx,
                )
                .into_any_element(),
                self.settings_row(
                    t(L10nKey::SettingsEditorLspRemoteMode),
                    t(L10nKey::SettingsEditorLspRemoteModeDesc),
                    remote_ctrl,
                    cx,
                )
                .into_any_element(),
                self.settings_row(
                    t(L10nKey::SettingsEditorLspIdleShutdown),
                    t(L10nKey::SettingsEditorLspIdleShutdownDesc),
                    idle_ctrl,
                    cx,
                )
                .into_any_element(),
                per_language,
            ],
            cx,
        )
    }

    fn render_editor_per_language_selector(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let selected_lang = self
            .active_settings()
            .map(|s| s.editor.selected_language.clone())
            .unwrap_or_else(|| COMMON_LSP_LANGUAGES[0].id.to_string());

        let lang_ix = COMMON_LSP_LANGUAGES
            .iter()
            .position(|l| l.id == selected_lang)
            .unwrap_or(0);
        let lang_id = COMMON_LSP_LANGUAGES[lang_ix].id;
        let lang_labels: Vec<&str> = COMMON_LSP_LANGUAGES
            .iter()
            .map(|l| l.display_name)
            .collect();

        let (candidates, lang_cfg) = {
            let cfg = cx.global::<Config>();
            (
                candidate_servers_for_language(lang_id, &cfg.lsp_servers),
                cfg.lsp_languages.get(lang_id).cloned().unwrap_or_default(),
            )
        };
        let default_primary = default_primary_server_for_language(lang_id);

        let lang_picker = self.settings_choice(
            "editor-lsp-lang-select",
            &lang_labels,
            lang_ix,
            cx,
            |this, ix, _, cx| {
                if let Some(lang) = COMMON_LSP_LANGUAGES.get(ix)
                    && let Some(s) = this.active_settings_mut()
                {
                    s.editor.selected_language = lang.id.to_string();
                    cx.notify();
                }
            },
        );

        // Primary server dropdown
        let mut primary_ids: Vec<Option<String>> = vec![None];
        let mut primary_labels: Vec<String> = vec![
            default_primary
                .map(|id| t_fmt(L10nKey::SettingsEditorServerDefault, &[("name", id)]))
                .unwrap_or_else(|| t(L10nKey::SettingsEditorLspNone).to_string()),
        ];
        for id in &candidates {
            if Some(id.as_str()) != default_primary {
                primary_ids.push(Some(id.clone()));
                primary_labels.push(id.clone());
            }
        }
        if let Some(ref cur) = lang_cfg.primary
            && Some(cur.as_str()) != default_primary
            && !primary_ids
                .iter()
                .any(|p| p.as_deref() == Some(cur.as_str()))
        {
            primary_ids.push(Some(cur.clone()));
            primary_labels.push(cur.clone());
        }
        let primary_ix = match lang_cfg.primary.as_deref() {
            None => 0,
            Some(p) if Some(p) == default_primary => 0,
            Some(p) => primary_ids
                .iter()
                .position(|opt| opt.as_deref() == Some(p))
                .unwrap_or(0),
        };
        let primary_refs: Vec<&str> = primary_labels.iter().map(String::as_str).collect();
        let primary_ids_clone = primary_ids.clone();
        let lang_for_primary = lang_id.to_string();
        let primary_ctrl = self.settings_choice(
            SharedString::from(format!("editor-lsp-primary-{lang_id}")),
            &primary_refs,
            primary_ix,
            cx,
            move |this, ix, _, cx| {
                let picked = primary_ids_clone.get(ix).cloned().flatten();
                this.set_lsp_language_primary(&lang_for_primary, picked, cx);
            },
        );

        // Additional servers selector (dropdown with checkmarks for multi-select)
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
        let additional_summary = if lang_cfg.additional.is_empty() {
            t(L10nKey::SettingsEditorLspNone).to_string()
        } else {
            lang_cfg.additional.join(", ")
        };
        let add_menu_id: SharedString = format!("editor-lsp-additional-{lang_id}").into();
        let additional_ctrl = if additional_candidates.is_empty() {
            div()
                .text_size(fs(12.))
                .text_color(tk.k45)
                .child(t(L10nKey::SettingsEditorLspNone))
                .into_any_element()
        } else {
            let entries: Vec<MenuEntry> = additional_candidates
                .iter()
                .map(|server_id| {
                    let active = lang_cfg.additional.iter().any(|s| s == server_id);
                    let lang_key = lang_id.to_string();
                    let sid = server_id.clone();
                    MenuEntry::item(server_id.clone(), active, move |this, _, cx| {
                        this.toggle_lsp_language_additional(&lang_key, &sid, cx);
                    })
                })
                .collect();
            self.settings_dropdown(add_menu_id, additional_summary, None, entries, cx)
        };

        // Preferred formatter dropdown
        let mut fmt_ids: Vec<Option<String>> = vec![None];
        let mut fmt_labels: Vec<String> =
            vec![t(L10nKey::SettingsEditorLspFormatterAuto).to_string()];
        for id in &candidates {
            fmt_ids.push(Some(id.clone()));
            fmt_labels.push(id.clone());
        }
        if let Some(ref cur) = lang_cfg.formatter
            && !fmt_ids.iter().any(|p| p.as_deref() == Some(cur.as_str()))
        {
            fmt_ids.push(Some(cur.clone()));
            fmt_labels.push(cur.clone());
        }
        let fmt_ix = match lang_cfg.formatter.as_deref() {
            None => 0,
            Some(f) => fmt_ids
                .iter()
                .position(|opt| opt.as_deref() == Some(f))
                .unwrap_or(0),
        };
        let fmt_refs: Vec<&str> = fmt_labels.iter().map(String::as_str).collect();
        let fmt_ids_clone = fmt_ids.clone();
        let lang_for_fmt = lang_id.to_string();
        let formatter_ctrl = self.settings_choice(
            SharedString::from(format!("editor-lsp-formatter-{lang_id}")),
            &fmt_refs,
            fmt_ix,
            cx,
            move |this, ix, _, cx| {
                let picked = fmt_ids_clone.get(ix).cloned().flatten();
                this.set_lsp_language_formatter(&lang_for_fmt, picked, cx);
            },
        );

        let sub_row = |label: &'static str, control: AnyElement| {
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(div().text_size(fs(12.5)).text_color(tk.k6).child(label))
                .child(control)
        };

        let header_row = self.settings_row(
            t(L10nKey::SettingsEditorLspLanguageServers),
            t(L10nKey::SettingsEditorLspLanguageServersDesc),
            lang_picker,
            cx,
        );

        let detail_panel = v_flex()
            .w_full()
            .mt(px(4.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(tk.k04)
            .gap(px(10.))
            .child(sub_row(t(L10nKey::SettingsEditorLspPrimary), primary_ctrl))
            .child(sub_row(
                t(L10nKey::SettingsEditorLspAdditional),
                additional_ctrl,
            ))
            .child(sub_row(
                t(L10nKey::SettingsEditorLspFormatter),
                formatter_ctrl,
            ));

        v_flex()
            .w_full()
            .gap(px(4.))
            .child(header_row)
            .child(detail_panel)
            .into_any_element()
    }

    fn render_editor_servers_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let (selected_host, binary_status) = self
            .active_settings()
            .map(|s| (s.editor.host, s.editor.binary_status.clone()))
            .unwrap_or_else(|| (HostId::LOCAL, BTreeMap::new()));

        let machines = self.agent_hooks_machines(cx);
        let offline = self.agent_hooks_offline_count(cx);
        let current_host_label = machines
            .iter()
            .find(|m| m.host == selected_host)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| t(L10nKey::AppAgentHooksThisComputer).to_string());
        let mut host_entries = vec![MenuEntry::Heading(
            t(L10nKey::SettingsConnectedMachines).into(),
        )];
        for m in &machines {
            let host = m.host;
            host_entries.push(MenuEntry::item(
                m.label.clone(),
                host == selected_host,
                move |this, _w, cx| this.select_editor_lsp_host(host, cx),
            ));
        }
        if offline > 0 {
            host_entries.push(MenuEntry::Separator);
            host_entries.push(MenuEntry::Note(
                t_plural(L10nKey::SettingsOfflineMachines, offline, &[]).into(),
            ));
        }
        let machine_icon = Icon::empty()
            .path(if selected_host.is_local() {
                "icons/settings/machine-local.svg"
            } else {
                "icons/settings/machine-remote.svg"
            })
            .size(px(14.))
            .text_color(tk.k6);
        let host_picker = self.settings_dropdown(
            "editor-lsp-host",
            current_host_label,
            Some(machine_icon.into_any_element()),
            host_entries,
            cx,
        );
        let host_row = self.settings_row(
            t(L10nKey::SettingsEditorServersInspectHost),
            t(L10nKey::SettingsEditorServersInspectHostDesc),
            host_picker,
            cx,
        );

        // Snapshot built-in and custom server rows before borrowing `cx` mutably.
        let server_rows: Vec<(
            String,
            String,
            bool,
            bool,
            String,
            Vec<String>,
            Option<&'static str>,
        )> = {
            let cfg = cx.global::<Config>();
            let mut rows: Vec<(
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
                    rows.push((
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
            rows
        };

        let add_btn = self.settings_button(
            "editor-lsp-add-server",
            t(L10nKey::SettingsEditorServerAdd),
            cx,
            |this, window, cx| this.open_add_lsp_server_dialog(window, cx),
        );

        let header_row = self.settings_row(
            t(L10nKey::SettingsEditorGroupServers),
            t(L10nKey::SettingsEditorServersDesc),
            add_btn.into_any_element(),
            cx,
        );

        let mut list = v_flex()
            .w_full()
            .mt(px(4.))
            .rounded(px(8.))
            .bg(tk.k04)
            .overflow_hidden();

        for (idx, (id, display_name, is_builtin, enabled, cmd, langs, override_badge)) in
            server_rows.into_iter().enumerate()
        {
            let installed = if cmd.is_empty() {
                None
            } else {
                binary_status.get(&cmd).copied()
            };

            let status_text = match installed {
                Some(true) => t(L10nKey::SettingsEditorServerInstalled),
                Some(false) => t(L10nKey::SettingsEditorServerNotFound),
                None => "",
            };
            let status_color = match installed {
                Some(true) => tk.ok,
                Some(false) => tk.k45,
                None => tk.k45,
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

            let id_for_toggle = id.clone();
            let toggle = kit::switch(SharedString::from(format!(
                "editor-lsp-server-enabled-{id}"
            )))
            .checked(enabled)
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                this.set_lsp_server_enabled(&id_for_toggle, *on, cx)
            }))
            .into_any_element();

            let id_for_edit = id.clone();
            let edit_btn = self.settings_button(
                SharedString::from(format!("editor-lsp-server-edit-{id}")),
                t(L10nKey::SettingsEditorServerEdit),
                cx,
                move |this, window, cx| this.open_edit_lsp_server_dialog(&id_for_edit, window, cx),
            );

            let delete_btn = (!is_builtin).then(|| {
                let id_for_delete = id.clone();
                self.settings_button(
                    SharedString::from(format!("editor-lsp-server-delete-{id}")),
                    t(L10nKey::SettingsEditorServerDelete),
                    cx,
                    move |this, _, cx| this.delete_custom_lsp_server(&id_for_delete, cx),
                )
            });

            let row = h_flex()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .gap(px(10.))
                .items_center()
                .justify_between()
                .when(idx > 0, |r| r.border_t_1().border_color(tk.k06))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap(px(8.))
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
                        .gap(px(6.))
                        .child(edit_btn)
                        .children(delete_btn)
                        .child(toggle),
                );
            list = list.child(row);
        }

        let open_config_btn = self.settings_button(
            "editor-open-config-json",
            t(L10nKey::SettingsEditorOpenConfigJson),
            cx,
            |this, window, cx| this.open_editor_config_json(window, cx),
        );
        let config_row = self.settings_row(
            t(L10nKey::SettingsEditorOpenConfigJson),
            t(L10nKey::SettingsEditorOpenConfigJsonDesc),
            open_config_btn.into_any_element(),
            cx,
        );

        self.settings_group(
            Some(t(L10nKey::SettingsEditorGroupServers)),
            None,
            [
                header_row.into_any_element(),
                host_row.into_any_element(),
                list.into_any_element(),
                config_row.into_any_element(),
            ],
            cx,
        )
    }

    pub(crate) fn render_editor_server_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.active_settings()?;
        let dlg = state.editor.server_dialog.as_ref()?;
        let tk = Tk::of(cx);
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
                .gap(px(6.))
                .child(
                    div()
                        .text_size(fs(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().muted_foreground)
                        .child(t(L10nKey::SettingsEditorServerFieldId)),
                )
                .child(
                    div()
                        .h(px(dialog::FIELD_H))
                        .px(px(10.))
                        .rounded(px(7.))
                        .bg(cx.theme().muted)
                        .flex()
                        .items_center()
                        .text_size(fs(13.))
                        .text_color(cx.theme().muted_foreground)
                        .child(id_val),
                )
                .into_any_element()
        } else {
            dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldId),
                Input::new(&dlg.id_input),
                cx,
            )
            .into_any_element()
        };

        let languages_input = dlg.languages_input.clone();
        let command_input = dlg.command_input.clone();
        let args_input = dlg.args_input.clone();
        let env_input = dlg.env_input.clone();
        let settings_input = dlg.settings_input.clone();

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
        let scope_ix = scope_options
            .iter()
            .position(|(sc, _)| *sc == current_scope)
            .unwrap_or(0);
        let scope_labels: Vec<&str> = scope_options.iter().map(|(_, l)| l.as_str()).collect();
        let scope_values: Vec<LspServerOverrideScope> =
            scope_options.iter().map(|(sc, _)| sc.clone()).collect();
        let scope_ctrl = self.settings_choice(
            "editor-lsp-dialog-scope",
            &scope_labels,
            scope_ix,
            cx,
            move |this, ix, window, cx| {
                if let Some(target_scope) = scope_values.get(ix).cloned() {
                    this.set_editor_server_dialog_scope(target_scope, window, cx);
                }
            },
        );

        let scope_field = v_flex()
            .gap(px(6.))
            .child(
                div()
                    .text_size(fs(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(t(L10nKey::SettingsEditorServerFieldScope)),
            )
            .child(scope_ctrl);

        let body = dialog::body()
            .child(id_field)
            .child(dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldLanguages),
                Input::new(&languages_input),
                cx,
            ))
            .child(scope_field)
            .child(dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldCommand),
                Input::new(&command_input),
                cx,
            ))
            .child(dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldArgs),
                Input::new(&args_input),
                cx,
            ))
            .child(dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldEnv),
                Input::new(&env_input),
                cx,
            ))
            .child(dialog::labelled(
                t(L10nKey::SettingsEditorServerFieldSettings),
                Input::new(&settings_input),
                cx,
            ))
            .when_some(error, |b, err| {
                b.child(div().text_size(fs(12.)).text_color(tk.danger).child(err))
            });

        let cancel_btn = dialog::button(
            "editor-lsp-dialog-cancel",
            t(L10nKey::Cancel),
            dialog::Tone::Secondary,
            true,
            dialog::popover_rungs(cx),
            cx,
            cx.listener(|this, _, window, cx| {
                this.cancel_editor_server_dialog(window, cx);
            }),
        );

        let save_btn = dialog::button(
            "editor-lsp-dialog-save",
            t(L10nKey::Save),
            dialog::Tone::Primary,
            true,
            dialog::popover_rungs(cx),
            cx,
            cx.listener(|this, _, window, cx| {
                this.save_editor_server_dialog(window, cx);
            }),
        );

        let card = dialog::card("editor-lsp-server-dialog", title, 460., cx)
            .child(dialog::header(title, cx))
            .child(body)
            .child(dialog::footer(cx).child(cancel_btn).child(save_btn));

        let scrim = div()
            .id("editor-lsp-server-dialog-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui_kit::black().opacity(0.35))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(64.))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.cancel_editor_server_dialog(window, cx);
                }),
            )
            .child(card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()));

        Some(scrim.into_any_element())
    }

    // ---- Config mutators ----

    /// What new files open with; files already open keep their own Wrap.
    pub(crate) fn set_editor_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.editor_soft_wrap = on);
    }

    pub(crate) fn set_editor_auto_save(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.editor_auto_save = on);
    }

    pub(crate) fn set_editor_format_on_save(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.editor_format_on_save = on);
    }

    pub(crate) fn set_editor_semantic_tokens(
        &mut self,
        mode: SemanticTokensMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.editor_semantic_tokens = mode);
    }

    pub(crate) fn set_editor_diff_syntax_highlight(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.editor_diff_syntax_highlight = on);
    }

    pub(crate) fn set_lsp_local_mode(&mut self, mode: LspActivationMode, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.lsp_local_mode = mode);
        cx.notify();
    }

    pub(crate) fn set_lsp_remote_mode(&mut self, mode: LspActivationMode, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.lsp_remote_mode = mode);
        cx.notify();
    }

    pub(crate) fn set_lsp_idle_shutdown_secs(&mut self, secs: Option<u64>, cx: &mut Context<Self>) {
        let sanitized = secs.filter(|&s| s > 0).map(|s| s.clamp(5, 3600));
        self.update_config(cx, |cfg| cfg.lsp_idle_shutdown_secs = sanitized);
    }

    pub(crate) fn set_lsp_language_primary(
        &mut self,
        language: &str,
        primary: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let lang = language.to_string();
        let default_primary = default_primary_server_for_language(&lang);
        let normalized = primary.filter(|p| Some(p.as_str()) != default_primary && !p.is_empty());
        self.update_config(cx, |cfg| {
            let entry = cfg.lsp_languages.entry(lang.clone()).or_default();
            entry.primary = normalized;
            if let Some(ref p) = entry.primary {
                entry.additional.retain(|s| s != p);
            }
            if entry.is_empty() {
                cfg.lsp_languages.remove(&lang);
            }
        });
    }

    pub(crate) fn toggle_lsp_language_additional(
        &mut self,
        language: &str,
        server_id: &str,
        cx: &mut Context<Self>,
    ) {
        let lang = language.to_string();
        let sid = server_id.to_string();
        self.update_config(cx, |cfg| {
            let entry = cfg.lsp_languages.entry(lang.clone()).or_default();
            if let Some(pos) = entry.additional.iter().position(|s| s == &sid) {
                entry.additional.remove(pos);
            } else {
                entry.additional.push(sid);
            }
            if entry.is_empty() {
                cfg.lsp_languages.remove(&lang);
            }
        });
    }

    pub(crate) fn set_lsp_language_formatter(
        &mut self,
        language: &str,
        formatter: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let lang = language.to_string();
        let normalized = formatter.filter(|s| !s.is_empty());
        self.update_config(cx, |cfg| {
            let entry = cfg.lsp_languages.entry(lang.clone()).or_default();
            entry.formatter = normalized;
            if entry.is_empty() {
                cfg.lsp_languages.remove(&lang);
            }
        });
    }

    pub(crate) fn set_lsp_server_enabled(
        &mut self,
        server_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let id = server_id.to_string();
        let is_builtin = builtin_lsp_preset(&id).is_some();
        self.update_config(cx, |cfg| {
            let entry = cfg.lsp_servers.entry(id.clone()).or_default();
            entry.enabled = enabled;
            // Remove redundant default override for built-in presets.
            if is_builtin && *entry == LspServerConfig::default() {
                cfg.lsp_servers.remove(&id);
            }
        });
    }

    pub(crate) fn upsert_lsp_server(
        &mut self,
        id: String,
        server_cfg: LspServerConfig,
        cx: &mut Context<Self>,
    ) {
        let is_builtin = builtin_lsp_preset(&id).is_some();
        self.update_config(cx, |cfg| {
            if is_builtin && server_cfg == LspServerConfig::default() {
                cfg.lsp_servers.remove(&id);
            } else {
                cfg.lsp_servers.insert(id, server_cfg);
            }
        });
        self.refresh_editor_server_binary_status(cx);
    }

    pub(crate) fn delete_custom_lsp_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        if builtin_lsp_preset(server_id).is_some() {
            return;
        }
        let id = server_id.to_string();
        self.update_config(cx, |cfg| {
            cfg.lsp_servers.remove(&id);
            // Clean up any per-language references to the deleted custom server.
            let mut empty_langs = Vec::new();
            for (lang, lcfg) in &mut cfg.lsp_languages {
                if lcfg.primary.as_deref() == Some(id.as_str()) {
                    lcfg.primary = None;
                }
                if lcfg.formatter.as_deref() == Some(id.as_str()) {
                    lcfg.formatter = None;
                }
                lcfg.additional.retain(|s| s != &id);
                if lcfg.is_empty() {
                    empty_langs.push(lang.clone());
                }
            }
            for lang in empty_langs {
                cfg.lsp_languages.remove(&lang);
            }
        });
        self.refresh_editor_server_binary_status(cx);
    }

    pub(crate) fn open_editor_config_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = CoreConfig::config_file_path() else {
            return;
        };
        if !path.exists() {
            let _ = cx.global::<Config>().try_save();
        }
        let Some(host) = HostRegistry::get(cx, HostId::LOCAL).filter(|h| h.is_connected()) else {
            return;
        };
        self.close_settings(window, cx);
        cx.emit(SettingsEvent::OpenFile(host, path));
    }

    // ---- Add / Edit Language Server dialog lifecycle ----

    fn selected_remote_host_option(&self, cx: &mut Context<Self>) -> Option<(HostId, String)> {
        let selected_host = self.active_settings().map(|s| s.editor.host)?;
        if selected_host.is_local() {
            return None;
        }
        let label = self
            .agent_hooks_machines(cx)
            .into_iter()
            .find(|m| m.host == selected_host)
            .map(|m| m.label)
            .unwrap_or_else(|| t(L10nKey::AppAgentHooksRemoteMachine).to_string());
        Some((selected_host, label))
    }

    pub(crate) fn open_add_lsp_server_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote_host_option = self.selected_remote_host_option(cx);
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
        if let Some(s) = self.active_settings_mut() {
            s.editor.server_dialog = Some(LspServerDialogState {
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
        }
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_edit_lsp_server_dialog(
        &mut self,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote_host_option = self.selected_remote_host_option(cx);
        let preset = builtin_lsp_preset(server_id);
        let entry = cx
            .global::<Config>()
            .lsp_servers
            .get(server_id)
            .cloned()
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
        if let Some(s) = self.active_settings_mut() {
            s.editor.server_dialog = Some(LspServerDialogState {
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
        }
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Switch the active override scope in the Add / Edit language server dialog,
    /// preserving edits made in the previous scope inside `working_cfg`.
    pub(crate) fn set_editor_server_dialog_scope(
        &mut self,
        new_scope: LspServerOverrideScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (old_scope, editing_id, cmd_raw, args_raw, env_raw, cmd_in, args_in, env_in) = {
            let Some(s) = self.active_settings() else {
                return false;
            };
            let Some(dlg) = s.editor.server_dialog.as_ref() else {
                return false;
            };
            if dlg.scope == new_scope {
                return true;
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
            let Some(s) = self.active_settings_mut() else {
                return false;
            };
            let Some(dlg) = s.editor.server_dialog.as_mut() else {
                return false;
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
                return false;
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
        true
    }

    pub(crate) fn cancel_editor_server_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = self.active_settings_mut() else {
            return false;
        };
        if s.editor.server_dialog.take().is_none() {
            return false;
        }
        let focus = s.focus_handle.clone();
        window.focus(&focus, cx);
        cx.notify();
        true
    }

    pub(crate) fn save_editor_server_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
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
            let Some(s) = self.active_settings() else {
                return false;
            };
            let Some(dlg) = s.editor.server_dialog.as_ref() else {
                return false;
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
            self.set_editor_server_dialog_error(
                t(L10nKey::SettingsEditorServerErrorIdRequired).to_string(),
                cx,
            );
            return false;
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
            self.set_editor_server_dialog_error(t(err_key).to_string(), cx);
            return false;
        }
        if !is_builtin && !has_any_command(&working_cfg) {
            self.set_editor_server_dialog_error(
                t(L10nKey::SettingsEditorServerErrorCommandRequired).to_string(),
                cx,
            );
            return false;
        }
        let parsed_settings = if settings_raw.is_empty() {
            None
        } else {
            match serde_json::from_str::<serde_json::Value>(&settings_raw) {
                Ok(v) => Some(v),
                Err(_) => {
                    self.set_editor_server_dialog_error(
                        t(L10nKey::SettingsEditorServerErrorInvalidJson).to_string(),
                        cx,
                    );
                    return false;
                }
            }
        };

        let existing = cx
            .global::<Config>()
            .lsp_servers
            .get(&id)
            .cloned()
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

        self.upsert_lsp_server(id, working_cfg, cx);
        if let Some(s) = self.active_settings_mut() {
            s.editor.server_dialog = None;
            let focus = s.focus_handle.clone();
            window.focus(&focus, cx);
        }
        cx.notify();
        true
    }

    fn set_editor_server_dialog_error(&mut self, msg: String, cx: &mut Context<Self>) {
        if let Some(s) = self.active_settings_mut()
            && let Some(dlg) = s.editor.server_dialog.as_mut()
        {
            dlg.error = Some(msg);
            cx.notify();
        }
    }
}

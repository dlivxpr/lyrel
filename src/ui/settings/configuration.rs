use super::*;
use lyrel_core::core::config::{FONT_SIZE_MAX, FONT_SIZE_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN};
use lyrel_ui_base::i18n::set_locale;
use std::sync::Arc;

impl SettingsWindow {
    fn set_ui_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        use lyrel_core::core::config::{UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN};
        let size = size.clamp(UI_FONT_SIZE_MIN, UI_FONT_SIZE_MAX);
        let cfg = cx.global_mut::<Config>();
        if cfg.ui_font_size == size {
            return;
        }
        cfg.ui_font_size = size;
        self.persist_settings_config(cx);
        gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(size));
        // Unlike the settings that only redraw the window they were changed
        // in, this one re-lays-out every open window, and each reads the new
        // rem from the global on its own next frame.
        cx.notify();
    }

    pub(crate) fn ui_font_size(&self, cx: &gpui_kit::App) -> f32 {
        cx.global::<Config>().ui_font_size
    }

    pub(crate) fn change_ui_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_ui_font_size(self.ui_font_size(cx) + delta, cx);
    }

    pub(crate) fn reset_ui_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_ui_font_size(Config::default().ui_font_size, cx);
    }

    fn set_editor_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        use lyrel_core::core::config::{EDITOR_FONT_SIZE_MAX, EDITOR_FONT_SIZE_MIN};
        let size = size.clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX);
        let cfg = cx.global_mut::<Config>();
        if cfg.editor_font_size == size {
            return;
        }
        cfg.editor_font_size = size;
        self.persist_settings_config(cx);
        gpui_kit::component::Theme::update(cx, |theme| theme.mono_font_size = px(size));
        cx.emit(SettingsEvent::ApplyTheme {
            persist: false,
            refresh_windows: true,
            rebuild_editor: true,
        });
        cx.notify();
    }

    pub(crate) fn editor_font_size(&self, cx: &gpui_kit::App) -> f32 {
        cx.global::<Config>().editor_font_size
    }

    pub(crate) fn change_editor_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_editor_font_size(self.editor_font_size(cx) + delta, cx);
    }

    pub(crate) fn reset_editor_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_editor_font_size(Config::default().editor_font_size, cx);
    }
    pub(crate) fn set_font_ligatures(&mut self, on: bool, cx: &mut Context<Self>) {
        let features = on.then(|| {
            lyrel_core::core::config::FontFeatures(Arc::new(vec![
                ("calt".to_string(), 1),
                ("liga".to_string(), 1),
            ]))
        });
        let cfg = cx.global_mut::<Config>();
        cfg.font_features = features;
        self.persist_settings_config(cx);
        cx.notify();
    }
    pub(crate) fn set_cursor_style(&mut self, style: CursorStyle, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.cursor_style = style);
    }

    pub(crate) fn set_prompt_cursor_style(
        &mut self,
        style: lyrel_core::core::config::PromptCursorStyle,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.prompt_cursor_style = style);
        cx.emit(SettingsEvent::TerminalCursorChanged {
            force_visible: false,
        });
    }

    pub(crate) fn set_terminal_force_theme_palette(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.terminal_force_theme_palette = on);
    }

    pub(crate) fn set_terminal_force_cursor_style(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.terminal_force_cursor_style = on);
        cx.emit(SettingsEvent::TerminalCursorChanged {
            force_visible: false,
        });
    }

    pub(crate) fn set_terminal_anchor(
        &mut self,
        anchor: lyrel_core::core::config::TerminalAnchor,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.terminal_anchor = anchor);
    }

    pub(crate) fn set_active_pane_edge_highlight(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.active_pane_edge_highlight = on);
    }

    pub(crate) fn set_active_pane_edge_color(
        &mut self,
        color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let normalized = color
            .as_deref()
            .and_then(lyrel_core::core::config::normalize_hex_color);
        self.update_config(cx, |cfg| cfg.active_pane_edge_color = normalized);
    }

    #[cfg(test)]
    pub(crate) fn set_active_pane_edge_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        let clamped = opacity.clamp(
            lyrel_core::core::config::ACTIVE_PANE_EDGE_OPACITY_MIN,
            lyrel_core::core::config::ACTIVE_PANE_EDGE_OPACITY_MAX,
        );
        self.update_config(cx, |cfg| cfg.active_pane_edge_opacity = clamped);
    }

    pub(crate) fn persist_settings_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<Config>().clone();
        let error = config.try_save().err().map(|error| error.to_string());
        if let Some(message) = &error {
            log::warn!("failed to save settings: {message}");
        }
        if let Some(s) = self.active_settings_mut() {
            if error.is_none() {
                s.saved_config = config;
            }
            s.save_error = error;
        }
        cx.notify();
    }

    pub(crate) fn discard_unsaved_settings(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self
            .active_settings()
            .filter(|s| s.save_error.is_some())
            .map(|s| s.saved_config.clone());
        if let Some(snapshot) = snapshot {
            cx.set_global(snapshot);
            crate::ui::motion::apply(cx);
            if let Some(s) = self.active_settings_mut() {
                s.save_error = None;
            }
            cx.emit(SettingsEvent::ApplyTheme {
                persist: false,
                refresh_windows: false,
                rebuild_editor: true,
            });
        }
    }

    pub(crate) fn update_config(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut Config),
    ) {
        mutate(cx.global_mut::<Config>());
        self.persist_settings_config(cx);
    }

    pub(crate) fn set_link_url(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.link_url = on);
    }

    pub(crate) fn set_external_link_policy(
        &mut self,
        policy: lyrel_core::core::config::ExternalLinkPolicy,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.external_link_policy = policy);
    }

    pub(crate) fn set_link_file_open(
        &mut self,
        mode: lyrel_core::core::config::LinkFileOpen,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.link_file_open = Some(mode));
    }

    pub(crate) fn set_ssh_loopback_forward(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.ssh_loopback_forward = on);
    }

    pub(crate) fn set_verify_host_keys(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.verify_host_keys = on);
    }

    pub(crate) fn set_ssh_warn_on_close(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.ssh_warn_on_close = on);
    }

    pub(crate) fn set_ssh_agent_status_authorized(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.ssh_agent_status_authorized = on);
        if on {
            self.refresh_ssh_agent_status(cx);
        } else if let Some(s) = self.active_settings_mut() {
            s.ssh.agent_probe_seq = s.ssh.agent_probe_seq.wrapping_add(1);
            s.ssh.agent_status = ssh::SshAgentViewState::Idle;
            cx.notify();
        }
    }

    pub(crate) fn refresh_ssh_agent_status(&mut self, cx: &mut Context<Self>) {
        if !cx.global::<Config>().ssh_agent_status_authorized {
            if let Some(s) = self.active_settings_mut() {
                s.ssh.agent_probe_seq = s.ssh.agent_probe_seq.wrapping_add(1);
                s.ssh.agent_status = ssh::SshAgentViewState::Idle;
            }
            cx.notify();
            return;
        }
        let seq = {
            let Some(s) = self.active_settings_mut() else {
                return;
            };
            s.ssh.agent_probe_seq = s.ssh.agent_probe_seq.wrapping_add(1);
            s.ssh.agent_status = ssh::SshAgentViewState::Loading;
            s.ssh.agent_probe_seq
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { lyrel_core::daemon::ssh::probe_ssh_agent_status_blocking() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !cx.global::<Config>().ssh_agent_status_authorized {
                    return;
                }
                if let Some(s) = this.active_settings_mut()
                    && s.ssh.agent_probe_seq == seq
                {
                    s.ssh.agent_status = ssh::SshAgentViewState::Ready(status);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(crate) fn set_check_for_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.check_for_updates = on);
    }

    pub(crate) fn set_auto_download_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.auto_download_updates = on);
    }

    /// Takes effect at next launch: `core::cli_install` runs once from `main`,
    /// before there is a window to flip this in. Turning it off does not remove
    /// a symlink already placed — the install is idempotent, not reversible.
    pub(crate) fn set_install_cli_on_path(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.install_cli_on_path = on);
    }

    pub(crate) fn set_dim_inactive_panes(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.dim_inactive_panes = on);
    }

    pub(crate) fn set_pane_density(
        &mut self,
        density: lyrel_core::core::config::PaneDensity,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.pane_density = density);
    }

    pub(crate) fn set_pane_header_visibility(
        &mut self,
        visibility: lyrel_core::core::config::PaneHeaderVisibility,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.pane_header_visibility = visibility);
    }

    pub(crate) fn set_fill_padding_with_program_colors(
        &mut self,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.fill_padding_with_program_colors = on);
    }

    /// Applies immediately, before the debounced config watcher sees the save:
    /// every open window shares one application-wide motion flag.
    pub(crate) fn set_motion_preference(
        &mut self,
        preference: MotionPreference,
        cx: &mut Context<Self>,
    ) {
        if cx.global::<Config>().motion_preference == preference {
            return;
        }
        cx.global_mut::<Config>().motion_preference = preference;
        crate::ui::motion::apply(cx);
        self.persist_settings_config(cx);
    }

    pub(crate) fn set_cursor_blink(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.cursor_blink = on);
        if !on {
            cx.emit(SettingsEvent::TerminalCursorChanged {
                force_visible: true,
            });
        }
    }

    pub(crate) fn set_scrollback_limit(&mut self, lines: usize, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.scrollback_limit = lines.clamp(100, lyrel_core::core::config::MAX_SCROLLBACK)
        });
    }

    pub(crate) fn set_new_tab_position(&mut self, pos: NewTabPosition, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.new_tab_position = pos);
    }

    pub(crate) fn set_confirm_close(
        &mut self,
        mode: lyrel_core::core::config::ConfirmClose,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.confirm_close = mode);
    }

    pub(crate) fn set_sidebar_auto_grouping(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.sidebar_auto_grouping = on);
    }
    pub(crate) fn set_notify_mode(
        &mut self,
        mode: lyrel_core::core::config::NotifyMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.notify_on_command_finish = mode);
    }

    pub(crate) fn set_notify_threshold(&mut self, secs: u64, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.notify_threshold_secs = secs.clamp(1, 3600));
    }

    /// One cell of the activity matrix: a channel on one activity row.
    /// Every row (`Running`, `Waiting`, `Ended`, `Failed`) owns all four
    /// channels (`Tab`, `Desktop`, `Sound`, `Badge`).
    pub(crate) fn set_activity_channel(
        &mut self,
        activity: lyrel_core::core::config::ActivityState,
        channel: ActivityChannel,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        use lyrel_core::core::config::ActivityState;
        self.update_config(cx, |cfg| {
            let row = |channels: &mut lyrel_core::core::config::ActivityChannels| match channel {
                ActivityChannel::Tab => channels.tab = on,
                ActivityChannel::Desktop => channels.desktop = on,
                ActivityChannel::Sound => channels.sound = on,
                ActivityChannel::Badge => channels.badge = on,
            };
            match activity {
                ActivityState::Running => match channel {
                    ActivityChannel::Tab => cfg.program_activity.running.tab = on,
                    ActivityChannel::Desktop => cfg.program_activity.running.desktop = on,
                    ActivityChannel::Sound => cfg.program_activity.running.sound = on,
                    ActivityChannel::Badge => cfg.program_activity.running.badge = on,
                },
                ActivityState::Waiting => row(&mut cfg.program_activity.waiting),
                ActivityState::Ended => row(&mut cfg.program_activity.ended),
                ActivityState::Failed => row(&mut cfg.program_activity.failed),
            }
        });
        // The system badge and sidebar tabs read this matrix; re-evaluate now
        // rather than waiting for the next reconcile tick.
        crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
        cx.refresh_windows();
    }

    pub(crate) fn set_notification_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        use lyrel_core::core::config::{NOTIFICATION_VOLUME_MAX, NOTIFICATION_VOLUME_MIN};
        let clamped = if volume.is_finite() {
            (volume.clamp(NOTIFICATION_VOLUME_MIN, NOTIFICATION_VOLUME_MAX) * 100.).round() / 100.
        } else {
            NOTIFICATION_VOLUME_MAX
        };
        self.update_config(cx, |cfg| cfg.notification_volume = clamped);
    }

    pub(crate) fn set_notification_position(
        &mut self,
        position: lyrel_core::core::config::NotificationPosition,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.notification_position = position);
        cx.refresh_windows();
    }

    pub(crate) fn set_animate_blocked_tabs(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.animate_blocked_tabs = on);
        cx.refresh_windows();
    }

    /// The terminal events' own desktop toggles — ordinary command results
    /// and explicit OSC notices stay separate by design.
    pub(crate) fn set_terminal_notification(
        &mut self,
        channel: TerminalNotificationChannel,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| match channel {
            TerminalNotificationChannel::CommandDesktop => {
                cfg.terminal_notifications.command_desktop = on;
            }
            TerminalNotificationChannel::OscDesktop => {
                cfg.terminal_notifications.osc_desktop = on;
            }
        });
    }

    pub(crate) fn set_bell_mode(
        &mut self,
        mode: lyrel_core::core::config::BellMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.bell = mode);
    }

    pub(crate) fn set_restore_session(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.restore_session = on);
    }

    /// Takes effect on the next pane: a shell is told where its history lives
    /// when it starts, and nothing can move it afterwards.
    pub(crate) fn set_per_pane_history(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.per_pane_history = on);
    }

    pub(crate) fn set_show_tray_icon(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.show_tray_icon = on);
    }

    /// Saved only: it is handed to the platform wrapper once, at launch, so
    /// it takes hold at the next one (see `platform_application` in main.rs).
    pub(crate) fn set_font_thicken(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.font_thicken = on);
    }

    pub(crate) fn set_macos_option_as_alt(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.macos_option_as_alt = on);
    }

    pub(crate) fn set_picker_ctrl_jk_navigation(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.picker_ctrl_jk_navigation = on);
        cx.emit(SettingsEvent::RebindKeymap);
    }

    pub(crate) fn set_mouse_hide_while_typing(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.mouse_hide_while_typing = on);
        crate::ui::theme::apply_cursor_hide_mode(cx);
    }

    pub(crate) fn set_focus_follows_mouse(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.focus_follows_mouse = on);
    }

    pub(crate) fn set_mouse_reporting(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.mouse_reporting = on);
    }

    pub(crate) fn set_mouse_scroll_multiplier(&mut self, mult: f32, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.mouse_scroll_multiplier = mult.clamp(0.1, 10.0)
        });
    }

    pub(crate) fn set_smooth_scroll(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.smooth_scroll = on);
    }

    /// Panes read the modifier off the global config as each wheel event
    /// arrives, so there is nothing to push at them here.
    pub(crate) fn set_mouse_zoom_modifier(
        &mut self,
        modifier: MouseZoomModifier,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.mouse_zoom_modifier = modifier);
    }

    pub(crate) fn set_clipboard_trim(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.clipboard_trim_trailing_spaces = on);
    }

    pub(crate) fn set_copy_on_select(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.copy_on_select = on);
    }

    pub(crate) fn set_smart_select(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.smart_select = on);
    }

    /// Hands the prompt to the shell's own line editor, or takes it back.
    ///
    /// Live panes carry a cached copy of the flag (see
    /// [`crate::legacy_terminal::view::TerminalView::prompt_editor`]), so the switch
    /// has to reach them: without this, only panes opened afterwards would
    /// change hands.
    pub(crate) fn set_prompt_editor(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.prompt_editor = on);
    }

    pub(crate) fn set_tab_completion(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.tab_completion = on);
    }

    pub(crate) fn set_history_search(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.history_search = on);
    }

    pub(crate) fn set_startup_mode(
        &mut self,
        mode: lyrel_core::core::config::StartupMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.startup_mode = mode);
    }

    pub(crate) fn set_remember_window_size(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.remember_window_size = on);
    }
    pub(crate) fn reset_settings_value(
        &mut self,
        title: L10nKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let defaults = Config::default();
        match title {
            L10nKey::SettingsDimInactivePanes => {
                self.set_dim_inactive_panes(defaults.dim_inactive_panes, cx)
            }
            L10nKey::SettingsPaneDensity => self.set_pane_density(defaults.pane_density, cx),
            L10nKey::SettingsPaneHeaderVisibility => {
                self.set_pane_header_visibility(defaults.pane_header_visibility, cx)
            }
            L10nKey::SettingsFillPaddingWithProgramColors => self
                .set_fill_padding_with_program_colors(
                    defaults.fill_padding_with_program_colors,
                    cx,
                ),
            L10nKey::SettingsMotionPreference => {
                self.set_motion_preference(defaults.motion_preference, cx)
            }
            L10nKey::SettingsCursorBlink => self.set_cursor_blink(defaults.cursor_blink, cx),
            L10nKey::SettingsCursorShape => self.set_cursor_style(defaults.cursor_style, cx),
            L10nKey::SettingsPromptCursorShape => {
                self.set_prompt_cursor_style(defaults.prompt_cursor_style, cx)
            }
            L10nKey::SettingsForceThemePalette => {
                self.set_terminal_force_theme_palette(defaults.terminal_force_theme_palette, cx)
            }
            L10nKey::SettingsForceCursorStyle => {
                self.set_terminal_force_cursor_style(defaults.terminal_force_cursor_style, cx)
            }
            L10nKey::SettingsTerminalAnchor => {
                self.set_terminal_anchor(defaults.terminal_anchor, cx)
            }
            L10nKey::SettingsActivePaneEdgeHighlight => {
                self.update_config(cx, |cfg| {
                    cfg.active_pane_edge_highlight = defaults.active_pane_edge_highlight;
                    cfg.active_pane_edge_color = defaults.active_pane_edge_color.clone();
                    cfg.active_pane_edge_opacity = defaults.active_pane_edge_opacity;
                });
            }
            L10nKey::SettingsScrollback => self.set_scrollback_limit(defaults.scrollback_limit, cx),
            L10nKey::SettingsNewTabPosition => {
                self.set_new_tab_position(defaults.new_tab_position, cx)
            }
            L10nKey::SettingsConfirmClose => self.set_confirm_close(defaults.confirm_close, cx),
            L10nKey::SettingsSidebarGrouping => {
                self.set_sidebar_auto_grouping(defaults.sidebar_auto_grouping, cx)
            }
            L10nKey::SettingsEditorGitGutter => {
                self.set_editor_git_gutter(defaults.editor_git_gutter, cx)
            }
            L10nKey::SettingsEditorSoftWrap => {
                self.set_editor_soft_wrap(defaults.editor_soft_wrap, cx)
            }
            L10nKey::SettingsEditorAutoSave => {
                self.set_editor_auto_save(defaults.editor_auto_save, cx)
            }
            L10nKey::SettingsEditorFormatOnSave => {
                self.set_editor_format_on_save(defaults.editor_format_on_save, cx)
            }
            L10nKey::SettingsEditorSemanticTokens => {
                self.set_editor_semantic_tokens(defaults.editor_semantic_tokens, cx)
            }
            L10nKey::SettingsEditorDiffSyntaxHighlight => {
                self.set_editor_diff_syntax_highlight(defaults.editor_diff_syntax_highlight, cx)
            }
            L10nKey::SettingsEditorLspLocalMode => {
                self.set_lsp_local_mode(defaults.lsp_local_mode, cx)
            }
            L10nKey::SettingsEditorLspRemoteMode => {
                self.set_lsp_remote_mode(defaults.lsp_remote_mode, cx)
            }
            L10nKey::SettingsEditorLspIdleShutdown => {
                self.set_lsp_idle_shutdown_secs(defaults.lsp_idle_shutdown_secs, cx)
            }
            L10nKey::SettingsEditorLspLanguageServers => {
                self.update_config(cx, |cfg| cfg.lsp_languages = defaults.lsp_languages.clone());
            }
            L10nKey::SettingsEditorGroupServers => {
                self.update_config(cx, |cfg| cfg.lsp_servers = defaults.lsp_servers.clone());
                self.refresh_editor_server_binary_status(cx);
            }
            L10nKey::SettingsNotifyOnCommandFinish => {
                self.set_notify_mode(defaults.notify_on_command_finish, cx)
            }
            L10nKey::SettingsNotifyThreshold => {
                self.set_notify_threshold(defaults.notify_threshold_secs, cx)
            }
            L10nKey::SettingsCommandDesktop => self.set_terminal_notification(
                TerminalNotificationChannel::CommandDesktop,
                defaults.terminal_notifications.command_desktop,
                cx,
            ),
            L10nKey::SettingsOscDesktop => self.set_terminal_notification(
                TerminalNotificationChannel::OscDesktop,
                defaults.terminal_notifications.osc_desktop,
                cx,
            ),
            L10nKey::SettingsProgramActivity => {
                self.update_config(cx, |cfg| cfg.program_activity = defaults.program_activity);
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                cx.refresh_windows();
            }
            L10nKey::ActivityRowRunning => {
                self.update_config(cx, |cfg| {
                    cfg.program_activity.running = defaults.program_activity.running
                });
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                cx.refresh_windows();
            }
            L10nKey::ActivityRowWaiting => {
                self.update_config(cx, |cfg| {
                    cfg.program_activity.waiting = defaults.program_activity.waiting
                });
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                cx.refresh_windows();
            }
            L10nKey::ActivityRowEnded => {
                self.update_config(cx, |cfg| {
                    cfg.program_activity.ended = defaults.program_activity.ended
                });
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                cx.refresh_windows();
            }
            L10nKey::ActivityRowFailed => {
                self.update_config(cx, |cfg| {
                    cfg.program_activity.failed = defaults.program_activity.failed
                });
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                cx.refresh_windows();
            }
            L10nKey::SettingsNotificationVolume => {
                self.set_notification_volume(defaults.notification_volume, cx)
            }
            L10nKey::SettingsNotificationPosition => {
                self.set_notification_position(defaults.notification_position, cx)
            }
            L10nKey::SettingsAnimateBlockedTabs => {
                self.set_animate_blocked_tabs(defaults.animate_blocked_tabs, cx)
            }
            L10nKey::SettingsTerminalBell => self.set_bell_mode(defaults.bell, cx),
            L10nKey::SettingsRestoreLastLayout => {
                self.set_restore_session(defaults.restore_session, cx)
            }
            L10nKey::SettingsPerPaneHistory => {
                self.set_per_pane_history(defaults.per_pane_history, cx)
            }
            L10nKey::SettingsShowTrayIcon => self.set_show_tray_icon(defaults.show_tray_icon, cx),
            L10nKey::SettingsOptionAsMeta => {
                self.set_macos_option_as_alt(defaults.macos_option_as_alt, cx)
            }
            L10nKey::SettingsPickerCtrlJkNavigation => {
                self.set_picker_ctrl_jk_navigation(defaults.picker_ctrl_jk_navigation, cx)
            }
            L10nKey::SettingsHideMouseWhileTyping => {
                self.set_mouse_hide_while_typing(defaults.mouse_hide_while_typing, cx)
            }
            L10nKey::SettingsFocusFollowsMouse => {
                self.set_focus_follows_mouse(defaults.focus_follows_mouse, cx)
            }
            L10nKey::SettingsReportMouseToApps => {
                self.set_mouse_reporting(defaults.mouse_reporting, cx)
            }
            L10nKey::SettingsScrollSpeed => {
                self.set_mouse_scroll_multiplier(defaults.mouse_scroll_multiplier, cx)
            }
            L10nKey::SettingsSmoothScroll => self.set_smooth_scroll(defaults.smooth_scroll, cx),
            L10nKey::SettingsMouseZoom => {
                self.set_mouse_zoom_modifier(defaults.mouse_zoom_modifier, cx)
            }
            L10nKey::SettingsTrimTrailingSpaces => {
                self.set_clipboard_trim(defaults.clipboard_trim_trailing_spaces, cx)
            }
            L10nKey::SettingsCopyOnSelect => self.set_copy_on_select(defaults.copy_on_select, cx),
            L10nKey::SettingsSmartSelection => self.set_smart_select(defaults.smart_select, cx),
            L10nKey::SettingsPromptEditor => self.set_prompt_editor(defaults.prompt_editor, cx),
            L10nKey::SettingsTabCompletion => self.set_tab_completion(defaults.tab_completion, cx),
            L10nKey::SettingsHistorySearch => self.set_history_search(defaults.history_search, cx),
            L10nKey::SettingsStartupWindow => self.set_startup_mode(defaults.startup_mode, cx),
            L10nKey::SettingsRememberWindowSize => {
                self.set_remember_window_size(defaults.remember_window_size, cx)
            }
            L10nKey::SettingsCheckUpdatesOnLaunch => {
                self.set_check_for_updates(defaults.check_for_updates, cx)
            }
            L10nKey::SettingsAutoDownload => {
                self.set_auto_download_updates(defaults.auto_download_updates, cx)
            }
            L10nKey::DetectUrls => self.set_link_url(defaults.link_url, cx),
            L10nKey::SettingsExternalLinkPolicy => {
                self.set_external_link_policy(defaults.external_link_policy, cx)
            }
            L10nKey::ForwardSshLoopbackLinks => {
                self.set_ssh_loopback_forward(defaults.ssh_loopback_forward, cx)
            }
            L10nKey::SettingsVerifyHostKeys => {
                self.set_verify_host_keys(defaults.verify_host_keys, cx)
            }
            L10nKey::WarnBeforeClosing => {
                self.set_ssh_warn_on_close(defaults.ssh_warn_on_close, cx)
            }
            L10nKey::SettingsLanguage => self.set_gui_language(
                Self::normalize_gui_language(&defaults.gui_language),
                window,
                cx,
            ),
            L10nKey::SettingsFontSize => self.reset_font_size(cx),
            L10nKey::SettingsUiFontSize => self.reset_ui_font_size(cx),
            L10nKey::SettingsLineHeight => self.reset_line_height(cx),
            L10nKey::SettingsFontFamily => {
                self.commit_font_family(defaults.font_family.clone(), cx)
            }
            L10nKey::SettingsBoldFont => self.commit_font_family_emphasis(
                true,
                crate::ui::settings::font_default_label().to_string(),
                cx,
            ),
            L10nKey::SettingsItalicFont => self.commit_font_family_emphasis(
                false,
                crate::ui::settings::font_default_label().to_string(),
                cx,
            ),
            L10nKey::SettingsUiFontFamily => self.commit_ui_font_family(
                crate::ui::settings::ui_font_default_label().to_string(),
                window,
                cx,
            ),
            L10nKey::SettingsEditorFontFamily => self.commit_editor_font_family(
                crate::ui::settings::ui_font_default_label().to_string(),
                window,
                cx,
            ),
            L10nKey::SettingsEditorFontSize => self.reset_editor_font_size(cx),
            L10nKey::SettingsSyncWithSystem => {
                self.set_theme_follow_system(defaults.theme_follow_system, window, cx)
            }
            L10nKey::SettingsLegiblePalette => {
                self.set_theme_legible_palette(defaults.theme_legible_palette, window, cx)
            }
            L10nKey::SettingsOpacity => {
                self.update_config(cx, |cfg| cfg.window_opacity = None);
                cx.emit(SettingsEvent::ApplyTheme {
                    persist: false,
                    refresh_windows: false,
                    rebuild_editor: true,
                });
            }
            L10nKey::SettingsBlur => {
                self.update_config(cx, |cfg| cfg.window_blur = None);
                cx.emit(SettingsEvent::ApplyTheme {
                    persist: false,
                    refresh_windows: false,
                    rebuild_editor: true,
                });
            }
            #[cfg(target_os = "windows")]
            L10nKey::SettingsBackdrop => {
                self.set_window_backdrop(defaults.window_backdrop, window, cx)
            }
            L10nKey::SettingsFontLigatures => self.set_font_ligatures(
                defaults
                    .font_features
                    .as_ref()
                    .is_some_and(|f| f.is_calt_enabled() == Some(true)),
                cx,
            ),
            L10nKey::OpenFilesWith => {
                self.update_config(cx, |cfg| cfg.link_file_open = defaults.link_file_open);
            }
            L10nKey::SettingsProgram => {
                self.update_config(cx, |cfg| cfg.shell = defaults.shell.clone())
            }
            L10nKey::SettingsArguments => self.update_config(cx, |cfg| {
                if let Some(shell) = &mut cfg.shell {
                    shell.args.clear();
                }
            }),
            L10nKey::SettingsStartIn => self.update_config(cx, |cfg| {
                cfg.working_directory.strategy = defaults.working_directory.strategy
            }),
            L10nKey::SettingsCustomPath => self.update_config(cx, |cfg| {
                cfg.working_directory.path = defaults.working_directory.path.clone()
            }),
            L10nKey::SettingsAppHttpProxy => {
                self.update_config(cx, |cfg| cfg.http_proxy = defaults.http_proxy.clone())
            }
            L10nKey::SettingsOpenFilesCommand => self.update_config(cx, |cfg| {
                cfg.link_file_command = defaults.link_file_command.clone()
            }),
            _ => return,
        }
        self.refresh_settings_controls(title, window, cx);
    }

    fn refresh_settings_controls(
        &mut self,
        title: L10nKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut subs = Vec::new();
        match title {
            L10nKey::SettingsProgram | L10nKey::SettingsArguments => {
                let (program, args, _) = self.build_shell_inputs(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.shell_program_input = program;
                    s.shell_args_input = args;
                }
            }
            L10nKey::SettingsCustomPath => {
                let value = cx.global::<Config>().working_directory.path.clone();
                if let Some(s) = self.active_settings() {
                    s.wd_path_input
                        .clone()
                        .update(cx, |s, cx| s.set_value(value, window, cx));
                }
            }
            L10nKey::SettingsOpenFilesCommand => {
                let value = self.build_link_file_command_input(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.link_file_command_input = value;
                }
            }
            L10nKey::SettingsAppHttpProxy => {
                let value = self.build_http_proxy_input(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.http_proxy_input = value;
                }
            }
            _ => {}
        }
        if let Some(s) = self.active_settings_mut() {
            s._subs.extend(subs);
        }
        cx.notify();
    }
    pub(crate) fn normalize_gui_language(code: &str) -> &'static str {
        lyrel_core::core::config::normalize_gui_language(code)
    }

    pub(crate) fn set_gui_language(
        &mut self,
        code: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = Self::normalize_gui_language(code);
        {
            let cfg = cx.global_mut::<Config>();
            cfg.gui_language = code.to_string();
        }
        set_locale(code);
        self.persist_settings_config(cx);
        // Menus and the explorer's context-menu wording move to the bridge,
        // which owns both surfaces; the window side only relabels its inputs.
        self.refresh_locale_state(window, cx);
        cx.emit(SettingsEvent::LocaleChanged);
    }
    pub(crate) fn commit_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        let cfg = cx.global_mut::<Config>();
        cfg.font_family = family;
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn commit_font_family_emphasis(
        &mut self,
        bold: bool,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let family = (name != crate::ui::settings::font_default_label()).then_some(name);
        let cfg = cx.global_mut::<Config>();
        if bold {
            cfg.font_family_bold = family;
        } else {
            cfg.font_family_italic = family;
        }
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn commit_ui_font_family(
        &mut self,
        name: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let family = (name != crate::ui::settings::ui_font_default_label()).then_some(name);
        let cfg = cx.global_mut::<Config>();
        if cfg.ui_font_family == family {
            return;
        }
        cfg.ui_font_family = family;
        self.persist_settings_config(cx);
        // The interface font changes the rem size, so every open window has
        // to re-lay-out, not just this one.
        cx.emit(SettingsEvent::ApplyTheme {
            persist: false,
            refresh_windows: true,
            rebuild_editor: true,
        });
        cx.notify();
    }

    pub(crate) fn commit_editor_font_family(
        &mut self,
        name: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let family = (name != crate::ui::settings::ui_font_default_label()).then_some(name);
        let cfg = cx.global_mut::<Config>();
        if cfg.editor_font_family == family {
            return;
        }
        cfg.editor_font_family = family;
        self.persist_settings_config(cx);
        cx.emit(SettingsEvent::ApplyTheme {
            persist: false,
            refresh_windows: true,
            rebuild_editor: true,
        });
        cx.notify();
    }
    pub(crate) fn change_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let size = (cx.global::<Config>().font_size + delta).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        self.update_config(cx, |cfg| cfg.font_size = size);
    }
    fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.font_size = Config::default().font_size);
    }
    pub(crate) fn change_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        let height =
            (cx.global::<Config>().line_height + delta).clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
        self.update_config(cx, |cfg| cfg.line_height = height);
    }
    fn reset_line_height(&mut self, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.line_height = Config::default().line_height);
    }
    pub(crate) fn set_editor_git_gutter(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == cx.global::<Config>().editor_git_gutter {
            return;
        }
        self.update_config(cx, |cfg| cfg.editor_git_gutter = on);
        cx.emit(SettingsEvent::EditorGitGutter(on));
    }
    pub(crate) fn restart_daemon(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SettingsEvent::RestartDaemon);
    }
}

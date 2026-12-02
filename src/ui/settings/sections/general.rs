//! The General page: the session the app opens on — workspace, editor and
//! tab-bar rows. Its editor group moved here from a module of its own, so the
//! page a row renders on is the module that owns it.
use super::kit::Tk;
use super::shell::MenuEntry;
use super::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use std::rc::Rc;

impl SettingsWindow {
    pub(crate) fn render_settings_general(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let current_lang = Self::normalize_gui_language(&cfg.gui_language);
        let language = self.settings_dropdown(
            "settings-language",
            t(lyrel_ui_base::i18n::language_mode_label(current_lang)),
            None,
            lyrel_ui_base::i18n::LANGUAGE_MODES
                .iter()
                .map(|&code| {
                    MenuEntry::item(
                        t(lyrel_ui_base::i18n::language_mode_label(code)),
                        code == current_lang,
                        move |this, window, cx| this.set_gui_language(code, window, cx),
                    )
                })
                .collect(),
            cx,
        );
        let mut first = vec![
            self.settings_row(
                t(L10nKey::SettingsLanguage),
                t(L10nKey::SettingsLanguageDesc),
                language,
                cx,
            )
            .into_any_element(),
        ];
        if cfg!(target_os = "macos") {
            let set_default = self
                .settings_button(
                    "set-default-terminal",
                    t(L10nKey::SettingsDefaultTerminalSet),
                    cx,
                    |_, window, cx| {
                        let message = match crate::core::default_terminal::set_as_default_terminal()
                        {
                            Ok(()) => t(L10nKey::SettingsDefaultTerminalSetSuccess).to_string(),
                            Err(error) => t_fmt(
                                L10nKey::SettingsDefaultTerminalSetFailed,
                                &[("error", &error)],
                            ),
                        };
                        window.notify_app(message, cx);
                    },
                )
                .into_any_element();
            first.push(
                self.settings_row(
                    t(L10nKey::SettingsDefaultTerminal),
                    t(L10nKey::SettingsDefaultTerminalDesc),
                    set_default,
                    cx,
                )
                .into_any_element(),
            );
        }

        let cfg = cx.global::<Config>();
        let startup_idx = match cfg.startup_mode {
            lyrel_core::core::config::StartupMode::Normal => 0,
            lyrel_core::core::config::StartupMode::Maximized => 1,
            lyrel_core::core::config::StartupMode::Fullscreen => 2,
        };
        let restore_session = cfg.restore_session;
        let remember_window_size = cfg.remember_window_size;
        let show_tray_icon = cfg.show_tray_icon;
        let notify_idx = match cfg.notify_on_command_finish {
            NotifyMode::Never => 0,
            NotifyMode::Unfocused => 1,
            NotifyMode::Always => 2,
        };
        // Exact-match highlight with a "Custom (Ns)" fallback: a hand-set 20s
        // used to light up "30s" (#550).
        let (threshold_sel, threshold_custom) = preset_choice(
            &NOTIFY_THRESHOLD_BUCKETS,
            cfg.notify_threshold_secs,
            |secs| format!("{secs}s"),
        );

        let startup = self.settings_choice(
            "wt-startup",
            &[
                t(L10nKey::SettingsStartupNormal),
                t(L10nKey::SettingsStartupMaximized),
                t(L10nKey::SettingsStartupFullscreen),
            ],
            startup_idx,
            cx,
            |this, ix, _w, cx| {
                let mode = match ix {
                    0 => lyrel_core::core::config::StartupMode::Normal,
                    1 => lyrel_core::core::config::StartupMode::Maximized,
                    _ => lyrel_core::core::config::StartupMode::Fullscreen,
                };
                this.set_startup_mode(mode, cx);
            },
        );
        let remember = self.settings_switch(
            "wt-remember-window",
            remember_window_size,
            cx,
            |this, on, _, cx| this.set_remember_window_size(on, cx),
        );
        let restore = self.settings_switch(
            "wt-restore-session",
            restore_session,
            cx,
            |this, on, _, cx| this.set_restore_session(on, cx),
        );
        let tray = self.settings_switch("wt-tray-icon", show_tray_icon, cx, |this, on, _, cx| {
            this.set_show_tray_icon(on, cx)
        });
        let notify = self.settings_choice(
            "wt-notify",
            &[
                t(L10nKey::NotifyModeNever),
                t(L10nKey::NotifyModeUnfocused),
                t(L10nKey::NotifyModeAlways),
            ],
            notify_idx,
            cx,
            |this, ix, _w, cx| {
                let mode = match ix {
                    0 => NotifyMode::Never,
                    1 => NotifyMode::Unfocused,
                    _ => NotifyMode::Always,
                };
                this.set_notify_mode(mode, cx);
            },
        );
        let threshold = self.settings_choice_valued(
            "wt-notify-threshold",
            &NOTIFY_THRESHOLD_LABELS,
            threshold_sel,
            threshold_custom,
            cx,
            |this, ix, _w, cx| {
                let secs = NOTIFY_THRESHOLD_BUCKETS
                    .get(ix)
                    .copied()
                    .unwrap_or(Config::default().notify_threshold_secs);
                this.set_notify_threshold(secs, cx);
            },
        );

        Self::settings_page([
            self.settings_group(None, None, first, cx),
            self.settings_group(
                Some(t(L10nKey::SettingsStartupRestore)),
                None,
                [
                    self.settings_row(
                        t(L10nKey::SettingsStartupWindow),
                        t(L10nKey::SettingsStartupWindowDesc),
                        startup,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsRememberWindowSize),
                        t(L10nKey::SettingsRememberWindowSizeDesc),
                        remember,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsRestoreLastLayout),
                        t(L10nKey::SettingsRestoreLastLayoutDesc),
                        restore,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsShowTrayIcon),
                        t(L10nKey::SettingsShowTrayIconDesc),
                        tray,
                        cx,
                    ),
                ]
                .map(IntoElement::into_any_element),
                cx,
            ),
            self.render_tabs_group(cx),
            self.settings_group(
                Some(t(L10nKey::SettingsNotifications)),
                None,
                [
                    self.settings_row(
                        t(L10nKey::SettingsNotifyOnCommandFinish),
                        t(L10nKey::SettingsNotifyOnCommandFinishDesc),
                        notify,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsNotifyThreshold),
                        t(L10nKey::SettingsNotifyThresholdDesc),
                        threshold,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsCommandDesktop),
                        t(L10nKey::SettingsCommandDesktopDesc),
                        {
                            let on = cx.global::<Config>().terminal_notifications.command_desktop;
                            self.settings_switch(
                                "settings-cmd-desktop",
                                on,
                                cx,
                                |this, on, _, cx| {
                                    this.set_terminal_notification(
                                        TerminalNotificationChannel::CommandDesktop,
                                        on,
                                        cx,
                                    )
                                },
                            )
                        },
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsOscDesktop),
                        t(L10nKey::SettingsOscDesktopDesc),
                        {
                            let on = cx.global::<Config>().terminal_notifications.osc_desktop;
                            self.settings_switch(
                                "settings-osc-desktop",
                                on,
                                cx,
                                |this, on, _, cx| {
                                    this.set_terminal_notification(
                                        TerminalNotificationChannel::OscDesktop,
                                        on,
                                        cx,
                                    )
                                },
                            )
                        },
                        cx,
                    ),
                ]
                .map(IntoElement::into_any_element),
                cx,
            ),
            self.settings_group(
                Some(t(L10nKey::SettingsProgramActivity)),
                Some(t(L10nKey::SettingsProgramActivityDesc).to_string()),
                [
                    self.activity_matrix_header(cx),
                    self.activity_row(
                        t(L10nKey::ActivityRowRunning),
                        t(L10nKey::ActivityRowRunningDesc),
                        lyrel_core::core::config::ActivityState::Running,
                        cx.global::<Config>()
                            .program_activity
                            .channels(lyrel_core::core::config::ActivityState::Running),
                        cx,
                    ),
                    self.activity_row(
                        t(L10nKey::ActivityRowWaiting),
                        t(L10nKey::ActivityRowWaitingDesc),
                        lyrel_core::core::config::ActivityState::Waiting,
                        cx.global::<Config>().program_activity.waiting,
                        cx,
                    ),
                    self.activity_row(
                        t(L10nKey::ActivityRowEnded),
                        t(L10nKey::ActivityRowEndedDesc),
                        lyrel_core::core::config::ActivityState::Ended,
                        cx.global::<Config>().program_activity.ended,
                        cx,
                    ),
                    self.activity_row(
                        t(L10nKey::ActivityRowFailed),
                        t(L10nKey::ActivityRowFailedDesc),
                        lyrel_core::core::config::ActivityState::Failed,
                        cx.global::<Config>().program_activity.failed,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsNotificationVolume),
                        t(L10nKey::SettingsNotificationVolumeDesc),
                        self.notification_volume_slider(cx),
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsNotificationPosition),
                        t(L10nKey::SettingsNotificationPositionDesc),
                        self.notification_position_grid(cx),
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsAnimateBlockedTabs),
                        t(L10nKey::SettingsAnimateBlockedTabsDesc),
                        {
                            let on = cx.global::<Config>().animate_blocked_tabs;
                            self.settings_switch(
                                "settings-animate-blocked-tabs",
                                on,
                                cx,
                                |this, on, _, cx| this.set_animate_blocked_tabs(on, cx),
                            )
                        },
                        cx,
                    )
                    .into_any_element(),
                ],
                cx,
            ),
        ])
    }

    /// The column heads over the activity matrix. They mirror the row's
    /// right-aligned control area, so each label sits over its switch column.
    fn activity_matrix_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let head = |key: L10nKey| {
            div()
                .w(px(56.))
                .flex()
                .justify_center()
                .text_xs()
                .text_color(Tk::of(&*cx).k5)
                .child(t(key))
        };
        h_flex()
            .w_full()
            .justify_end()
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(head(L10nKey::ActivityChannelTab))
                    .child(head(L10nKey::ActivityChannelDesktop))
                    .child(head(L10nKey::ActivityChannelSound))
                    .child(head(L10nKey::ActivityChannelBadge)),
            )
            .into_any_element()
    }

    /// One matrix row: the activity name as the row label, and all four
    /// channels (`Tab`, `Desktop`, `Sound`, `Badge`) as fixed-width switch
    /// cells with stable per-(row, channel) IDs.
    fn activity_row(
        &self,
        label: &str,
        desc: &str,
        activity: lyrel_core::core::config::ActivityState,
        channels: lyrel_core::core::config::ActivityChannels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use lyrel_core::core::config::ActivityState;
        let (tab_id, desktop_id, sound_id, badge_id) = match activity {
            ActivityState::Running => (
                "settings-activity-tab-running",
                "settings-activity-desktop-running",
                "settings-activity-sound-running",
                "settings-activity-badge-running",
            ),
            ActivityState::Waiting => (
                "settings-activity-tab-waiting",
                "settings-activity-desktop-waiting",
                "settings-activity-sound-waiting",
                "settings-activity-badge-waiting",
            ),
            ActivityState::Ended => (
                "settings-activity-tab-ended",
                "settings-activity-desktop-ended",
                "settings-activity-sound-ended",
                "settings-activity-badge-ended",
            ),
            ActivityState::Failed => (
                "settings-activity-tab-failed",
                "settings-activity-desktop-failed",
                "settings-activity-sound-failed",
                "settings-activity-badge-failed",
            ),
        };
        let mut cell = |channel: ActivityChannel, id: &'static str, on: bool| {
            div()
                .w(px(56.))
                .flex()
                .justify_center()
                .child(self.settings_switch(id, on, cx, move |this, on, _, cx| {
                    this.set_activity_channel(activity, channel, on, cx)
                }))
        };
        let controls = h_flex()
            .gap(px(4.))
            .child(cell(ActivityChannel::Tab, tab_id, channels.tab))
            .child(cell(ActivityChannel::Desktop, desktop_id, channels.desktop))
            .child(cell(ActivityChannel::Sound, sound_id, channels.sound))
            .child(cell(ActivityChannel::Badge, badge_id, channels.badge));
        self.settings_row(label, desc, controls.into_any_element(), cx)
            .into_any_element()
    }

    fn notification_volume_slider(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(&*cx);
        let volume = cx.global::<Config>().notification_volume.clamp(0.0, 1.0);
        let app = cx.entity().downgrade();
        let release_app = app.clone();
        kit::slider(
            "settings-notification-volume",
            volume,
            format!("{:.0}%", volume * 100.),
            &tk,
            Rc::new(move |f, _window, cx| {
                let v = (f.clamp(0.0, 1.0) * 100.).round() / 100.;
                cx.global_mut::<Config>().notification_volume = v;
                let _ = app.update(cx, |_, cx| cx.notify());
            }),
            Rc::new(move |_window, cx| {
                let _ = release_app.update(cx, |this, cx| this.persist_settings_config(cx));
            }),
        )
    }

    /// Compact 2x3 visual positioner for floating in-app notices.
    fn notification_position_grid(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::tooltip::Tooltip;
        use lyrel_core::core::config::NotificationPosition;

        let tk = Tk::of(&*cx);
        let accent = cx.theme().accent;
        let current = cx.global::<Config>().notification_position;

        let cell = |pos: NotificationPosition,
                    id: &'static str,
                    label_key: L10nKey,
                    cx: &mut Context<Self>| {
            let selected = current == pos;
            let tip: SharedString = t(label_key).into();
            let align = match pos {
                NotificationPosition::TopLeft => div().items_start().justify_start(),
                NotificationPosition::TopCenter => div().items_start().justify_center(),
                NotificationPosition::TopRight => div().items_start().justify_end(),
                NotificationPosition::BottomLeft => div().items_end().justify_start(),
                NotificationPosition::BottomCenter => div().items_end().justify_center(),
                NotificationPosition::BottomRight => div().items_end().justify_end(),
            };
            align
                .id(id)
                .test_support()
                .role(gpui_kit::Role::Button)
                .aria_label(tip.clone())
                .flex()
                .w(px(36.))
                .h(px(22.))
                .p(px(4.))
                .rounded(px(4.))
                .cursor_pointer()
                .bg(if selected { tk.k15 } else { tk.k08 })
                .border_1()
                .border_color(if selected { accent } else { tk.k15 })
                .hover(|s| s.bg(tk.k15))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_notification_position(pos, cx);
                }))
                .child(div().w(px(12.)).h(px(4.)).rounded(px(2.)).bg(if selected {
                    accent
                } else {
                    tk.k5
                }))
        };

        v_flex()
            .id("settings-notification-position-grid")
            .test_support()
            .gap(px(4.))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(cell(
                        NotificationPosition::TopLeft,
                        "settings-notify-pos-top-left",
                        L10nKey::NotificationPositionTopLeft,
                        cx,
                    ))
                    .child(cell(
                        NotificationPosition::TopCenter,
                        "settings-notify-pos-top-center",
                        L10nKey::NotificationPositionTopCenter,
                        cx,
                    ))
                    .child(cell(
                        NotificationPosition::TopRight,
                        "settings-notify-pos-top-right",
                        L10nKey::NotificationPositionTopRight,
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(cell(
                        NotificationPosition::BottomLeft,
                        "settings-notify-pos-bottom-left",
                        L10nKey::NotificationPositionBottomLeft,
                        cx,
                    ))
                    .child(cell(
                        NotificationPosition::BottomCenter,
                        "settings-notify-pos-bottom-center",
                        L10nKey::NotificationPositionBottomCenter,
                        cx,
                    ))
                    .child(cell(
                        NotificationPosition::BottomRight,
                        "settings-notify-pos-bottom-right",
                        L10nKey::NotificationPositionBottomRight,
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn render_tabs_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let new_tab_idx = match cfg.new_tab_position {
            NewTabPosition::AfterCurrent => 0,
            NewTabPosition::End => 1,
        };
        let sidebar_auto_grouping = cfg.sidebar_auto_grouping;
        let confirm_idx = match cfg.confirm_close {
            ConfirmClose::Never => 0,
            ConfirmClose::WhenBusy => 1,
            ConfirmClose::Always => 2,
        };
        let confirm = self.settings_choice(
            "wt-confirm-close",
            &[
                t(L10nKey::ConfirmCloseNever),
                t(L10nKey::ConfirmCloseWhenBusy),
                t(L10nKey::ConfirmCloseAlways),
            ],
            confirm_idx,
            cx,
            |this, ix, _w, cx| {
                let mode = match ix {
                    0 => ConfirmClose::Never,
                    1 => ConfirmClose::WhenBusy,
                    _ => ConfirmClose::Always,
                };
                this.set_confirm_close(mode, cx);
            },
        );
        let new_tab = self.settings_choice(
            "wt-new-tab-pos",
            &[t(L10nKey::SettingsAfterCurrent), t(L10nKey::SettingsAtEnd)],
            new_tab_idx,
            cx,
            |this, ix, _w, cx| {
                this.set_new_tab_position(
                    if ix == 0 {
                        NewTabPosition::AfterCurrent
                    } else {
                        NewTabPosition::End
                    },
                    cx,
                );
            },
        );
        let grouping = self.settings_switch(
            "wt-sidebar-auto-grouping",
            sidebar_auto_grouping,
            cx,
            |this, on, _, cx| this.set_sidebar_auto_grouping(on, cx),
        );
        self.settings_group(
            Some(t(L10nKey::SettingsTabs)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsNewTabPosition),
                    t(L10nKey::SettingsNewTabPositionDesc),
                    new_tab,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsSidebarGrouping),
                    t(L10nKey::SettingsSidebarGroupingDesc),
                    grouping,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsConfirmClose),
                    t(L10nKey::SettingsConfirmCloseDesc),
                    confirm,
                    cx,
                ),
            ]
            .map(IntoElement::into_any_element),
            cx,
        )
    }
}

//! 设置页「general」分组。

use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use lyrel_ui_base::i18n::t_fmt;

use super::*;

const NOTIFY_THRESHOLD_BUCKETS: [u64; 4] = [5, 10, 30, 60];
const NOTIFY_THRESHOLD_LABELS: [&str; 4] = ["5s", "10s", "30s", "1m"];

impl SettingsView {
    #[inline(never)]
    pub(super) fn render_sec_general(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let accent = cx.theme().accent;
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

        let lang_label = match cfg.gui_language.as_str() {
            "zh-CN" => t(L10nKey::SettingsLanguageChinese),
            "en" => t(L10nKey::SettingsLanguageEnglish),
            _ => t(L10nKey::SettingsLanguageSystem),
        };
        let startup_label = match cfg.startup_mode {
            StartupMode::Normal => t(L10nKey::SettingsStartupNormal),
            StartupMode::Maximized => t(L10nKey::SettingsStartupMaximized),
            StartupMode::Fullscreen => t(L10nKey::SettingsStartupFullscreen),
        };
        let new_tab_pos_label = match cfg.new_tab_position {
            NewTabPosition::AfterCurrent => t(L10nKey::SettingsAfterCurrent),
            NewTabPosition::End => t(L10nKey::SettingsAtEnd),
        };
        let confirm_close_label = match cfg.confirm_close {
            ConfirmClose::Never => t(L10nKey::ConfirmCloseNever),
            ConfirmClose::WhenBusy => t(L10nKey::ConfirmCloseWhenBusy),
            ConfirmClose::Always => t(L10nKey::ConfirmCloseAlways),
        };
        let notify_label = match cfg.notify_on_command_finish {
            NotifyMode::Never => t(L10nKey::NotifyModeNever),
            NotifyMode::Unfocused => t(L10nKey::NotifyModeUnfocused),
            NotifyMode::Always => t(L10nKey::NotifyModeAlways),
        };
        let threshold_sel = NOTIFY_THRESHOLD_BUCKETS
            .iter()
            .position(|&secs| secs == cfg.notify_threshold_secs);
        let threshold_label = match threshold_sel {
            Some(ix) => NOTIFY_THRESHOLD_LABELS[ix].to_string(),
            None => t_fmt(
                L10nKey::SettingsCustomValue,
                &[("value", &format!("{}s", cfg.notify_threshold_secs))],
            ),
        };

        let mut col = v_flex().w_full();

        // ── 语言 ─────────────────────────────────────────────────────────
        if show_row(
            t(L10nKey::SettingsLanguage),
            t(L10nKey::SettingsLanguageDesc),
            cfg.gui_language != defaults.gui_language,
        ) {
            let lang_items = [
                ("", L10nKey::SettingsLanguageSystem),
                ("zh-CN", L10nKey::SettingsLanguageChinese),
                ("en", L10nKey::SettingsLanguageEnglish),
            ]
            .into_iter()
            .map(|(code, label)| {
                let weak = entity_weak.clone();
                let current = match cfg.gui_language.as_str() {
                    "system" => "",
                    other => other,
                };
                DropdownItem::new(t(label), current == code, move |_, cx| {
                    let _ = weak.update(cx, |this, cx| this.set_language(code, cx));
                })
            })
            .collect();
            let lang_dropdown = self.dropdown("settings-lang-select", lang_label, lang_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsLanguage),
                t(L10nKey::SettingsLanguageDesc),
                lang_dropdown,
                cx,
            ));
        }

        // ── 设为默认终端（仅 macOS） ──────────────────────────────────────
        #[cfg(target_os = "macos")]
        if show_row(
            t(L10nKey::SettingsDefaultTerminal),
            t(L10nKey::SettingsDefaultTerminalDesc),
            false,
        ) {
            let weak = entity_weak.clone();
            let set_default = kit::button(
                "set-default-terminal",
                t(L10nKey::SettingsDefaultTerminalSet),
                kit::BtnKind::Secondary,
            )
            .on_click(move |_, _window, cx| {
                let message = match crate::core::default_terminal::set_as_default_terminal() {
                    Ok(()) => t(L10nKey::SettingsDefaultTerminalSetSuccess).to_string(),
                    Err(error) => t_fmt(
                        L10nKey::SettingsDefaultTerminalSetFailed,
                        &[("error", &error)],
                    ),
                };
                let _ = weak.update(cx, |this, cx| {
                    this.status_message = Some(message);
                    cx.notify();
                });
            });
            col = col.child(pref_row(
                t(L10nKey::SettingsDefaultTerminal),
                t(L10nKey::SettingsDefaultTerminalDesc),
                set_default,
                cx,
            ));
        }

        // ── 启动与恢复 ───────────────────────────────────────────────────
        let show_startup = show_row(
            t(L10nKey::SettingsStartupWindow),
            t(L10nKey::SettingsStartupWindowDesc),
            cfg.startup_mode != defaults.startup_mode,
        );
        let show_remember = show_row(
            t(L10nKey::SettingsRememberWindowSize),
            t(L10nKey::SettingsRememberWindowSizeDesc),
            cfg.remember_window_size != defaults.remember_window_size,
        );
        let show_restore = show_row(
            t(L10nKey::SettingsRestoreLastLayout),
            t(L10nKey::SettingsRestoreLastLayoutDesc),
            cfg.restore_session != defaults.restore_session,
        );
        let show_tray = show_row(
            t(L10nKey::SettingsShowTrayIcon),
            t(L10nKey::SettingsShowTrayIconDesc),
            cfg.show_tray_icon != defaults.show_tray_icon,
        );
        if show_startup || show_remember || show_restore || show_tray {
            col = col.child(section_heading(t(L10nKey::SettingsStartupRestore), cx));
        }
        if show_startup {
            let startup_items = [
                (StartupMode::Normal, L10nKey::SettingsStartupNormal),
                (StartupMode::Maximized, L10nKey::SettingsStartupMaximized),
                (StartupMode::Fullscreen, L10nKey::SettingsStartupFullscreen),
            ]
            .into_iter()
            .map(|(mode, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(label), cfg.startup_mode == mode, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.startup_mode = mode);
                    });
                })
            })
            .collect();
            let startup_dropdown =
                self.dropdown("settings-startup-select", startup_label, startup_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsStartupWindow),
                t(L10nKey::SettingsStartupWindowDesc),
                startup_dropdown,
                cx,
            ));
        }
        if show_remember {
            col = col.child(pref_row(
                t(L10nKey::SettingsRememberWindowSize),
                t(L10nKey::SettingsRememberWindowSizeDesc),
                toggle_cfg(
                    "settings-remember-window-size",
                    cfg.remember_window_size,
                    |c, v| c.remember_window_size = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_restore {
            col = col.child(pref_row(
                t(L10nKey::SettingsRestoreLastLayout),
                t(L10nKey::SettingsRestoreLastLayoutDesc),
                toggle_cfg(
                    "settings-restore-session",
                    cfg.restore_session,
                    |c, v| c.restore_session = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_tray {
            col = col.child(pref_row(
                t(L10nKey::SettingsShowTrayIcon),
                t(L10nKey::SettingsShowTrayIconDesc),
                toggle_cfg(
                    "settings-tray-icon",
                    cfg.show_tray_icon,
                    |c, v| c.show_tray_icon = v,
                    cx,
                ),
                cx,
            ));
        }

        // ── 标签页 ───────────────────────────────────────────────────────
        let show_new_tab = show_row(
            t(L10nKey::SettingsNewTabPosition),
            t(L10nKey::SettingsNewTabPositionDesc),
            cfg.new_tab_position != defaults.new_tab_position,
        );
        let show_grouping = show_row(
            t(L10nKey::SettingsSidebarGrouping),
            t(L10nKey::SettingsSidebarGroupingDesc),
            cfg.sidebar_auto_grouping != defaults.sidebar_auto_grouping,
        );
        let show_confirm = show_row(
            t(L10nKey::SettingsConfirmClose),
            t(L10nKey::SettingsConfirmCloseDesc),
            cfg.confirm_close != defaults.confirm_close,
        );
        if show_new_tab || show_grouping || show_confirm {
            col = col.child(section_heading(t(L10nKey::SettingsTabs), cx));
        }
        if show_new_tab {
            let pos_items = [
                (NewTabPosition::AfterCurrent, L10nKey::SettingsAfterCurrent),
                (NewTabPosition::End, L10nKey::SettingsAtEnd),
            ]
            .into_iter()
            .map(|(pos, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(label), cfg.new_tab_position == pos, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.new_tab_position = pos);
                    });
                })
            })
            .collect();
            let pos_dropdown =
                self.dropdown("settings-new-tab-pos", new_tab_pos_label, pos_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsNewTabPosition),
                t(L10nKey::SettingsNewTabPositionDesc),
                pos_dropdown,
                cx,
            ));
        }
        if show_grouping {
            col = col.child(pref_row(
                t(L10nKey::SettingsSidebarGrouping),
                t(L10nKey::SettingsSidebarGroupingDesc),
                toggle_cfg(
                    "settings-sidebar-grouping",
                    cfg.sidebar_auto_grouping,
                    |c, v| c.sidebar_auto_grouping = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_confirm {
            let confirm_items = [
                (ConfirmClose::Never, L10nKey::ConfirmCloseNever),
                (ConfirmClose::WhenBusy, L10nKey::ConfirmCloseWhenBusy),
                (ConfirmClose::Always, L10nKey::ConfirmCloseAlways),
            ]
            .into_iter()
            .map(|(mode, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(label), cfg.confirm_close == mode, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.confirm_close = mode);
                    });
                })
            })
            .collect();
            let confirm_dropdown = self.dropdown(
                "settings-confirm-close",
                confirm_close_label,
                confirm_items,
                cx,
            );
            col = col.child(pref_row(
                t(L10nKey::SettingsConfirmClose),
                t(L10nKey::SettingsConfirmCloseDesc),
                confirm_dropdown,
                cx,
            ));
        }

        // ── 通知 ─────────────────────────────────────────────────────────
        let show_notify_when = show_row(
            t(L10nKey::SettingsNotifyOnCommandFinish),
            t(L10nKey::SettingsNotifyOnCommandFinishDesc),
            cfg.notify_on_command_finish != defaults.notify_on_command_finish,
        );
        let show_threshold = show_row(
            t(L10nKey::SettingsNotifyThreshold),
            t(L10nKey::SettingsNotifyThresholdDesc),
            cfg.notify_threshold_secs != defaults.notify_threshold_secs,
        );
        let show_cmd_desktop = show_row(
            t(L10nKey::SettingsCommandDesktop),
            t(L10nKey::SettingsCommandDesktopDesc),
            cfg.terminal_notifications.command_desktop
                != defaults.terminal_notifications.command_desktop,
        );
        let show_osc_desktop = show_row(
            t(L10nKey::SettingsOscDesktop),
            t(L10nKey::SettingsOscDesktopDesc),
            cfg.terminal_notifications.osc_desktop != defaults.terminal_notifications.osc_desktop,
        );
        if show_notify_when || show_threshold || show_cmd_desktop || show_osc_desktop {
            col = col.child(section_heading(t(L10nKey::SettingsNotifications), cx));
        }
        if show_notify_when {
            let notify_items = [
                (NotifyMode::Never, L10nKey::NotifyModeNever),
                (NotifyMode::Unfocused, L10nKey::NotifyModeUnfocused),
                (NotifyMode::Always, L10nKey::NotifyModeAlways),
            ]
            .into_iter()
            .map(|(mode, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(
                    t(label),
                    cfg.notify_on_command_finish == mode,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.notify_on_command_finish = mode);
                        });
                    },
                )
            })
            .collect();
            let notify_dropdown =
                self.dropdown("settings-notify-when", notify_label, notify_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsNotifyOnCommandFinish),
                t(L10nKey::SettingsNotifyOnCommandFinishDesc),
                notify_dropdown,
                cx,
            ));
        }
        if show_threshold {
            let threshold_items = NOTIFY_THRESHOLD_BUCKETS
                .iter()
                .zip(NOTIFY_THRESHOLD_LABELS.iter())
                .enumerate()
                .map(|(ix, (&secs, &label))| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(label, threshold_sel == Some(ix), move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.notify_threshold_secs = secs.clamp(1, 3600);
                            });
                        });
                    })
                })
                .collect();
            let threshold_dropdown =
                self.dropdown("settings-min-dur", threshold_label, threshold_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsNotifyThreshold),
                t(L10nKey::SettingsNotifyThresholdDesc),
                threshold_dropdown,
                cx,
            ));
        }
        if show_cmd_desktop {
            col = col.child(pref_row(
                t(L10nKey::SettingsCommandDesktop),
                t(L10nKey::SettingsCommandDesktopDesc),
                toggle_cfg(
                    "settings-cmd-desktop",
                    cfg.terminal_notifications.command_desktop,
                    |c, v| c.terminal_notifications.command_desktop = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_osc_desktop {
            col = col.child(pref_row(
                t(L10nKey::SettingsOscDesktop),
                t(L10nKey::SettingsOscDesktopDesc),
                toggle_cfg(
                    "settings-osc-desktop",
                    cfg.terminal_notifications.osc_desktop,
                    |c, v| c.terminal_notifications.osc_desktop = v,
                    cx,
                ),
                cx,
            ));
        }

        // ── 程序活动 ─────────────────────────────────────────────────────
        let show_act_run = show_row(
            t(L10nKey::ActivityRowRunning),
            t(L10nKey::ActivityRowRunningDesc),
            cfg.program_activity.running != defaults.program_activity.running,
        );
        let show_act_wait = show_row(
            t(L10nKey::ActivityRowWaiting),
            t(L10nKey::ActivityRowWaitingDesc),
            cfg.program_activity.waiting != defaults.program_activity.waiting,
        );
        let show_act_end = show_row(
            t(L10nKey::ActivityRowEnded),
            t(L10nKey::ActivityRowEndedDesc),
            cfg.program_activity.ended != defaults.program_activity.ended,
        );
        let show_act_fail = show_row(
            t(L10nKey::ActivityRowFailed),
            t(L10nKey::ActivityRowFailedDesc),
            cfg.program_activity.failed != defaults.program_activity.failed,
        );
        let show_vol = show_row(
            t(L10nKey::SettingsNotificationVolume),
            t(L10nKey::SettingsNotificationVolumeDesc),
            (cfg.notification_volume - defaults.notification_volume).abs() > 0.01,
        );
        let show_pos = show_row(
            t(L10nKey::SettingsNotificationPosition),
            t(L10nKey::SettingsNotificationPositionDesc),
            cfg.notification_position != defaults.notification_position,
        );
        let show_animate = show_row(
            t(L10nKey::SettingsAnimateBlockedTabs),
            t(L10nKey::SettingsAnimateBlockedTabsDesc),
            cfg.animate_blocked_tabs != defaults.animate_blocked_tabs,
        );
        let any_matrix = show_act_run || show_act_wait || show_act_end || show_act_fail;
        if any_matrix || show_vol || show_pos || show_animate {
            col = col.child(section_heading_with_desc(
                t(L10nKey::SettingsProgramActivity),
                t(L10nKey::SettingsProgramActivityDesc),
                cx,
            ));
        }

        if any_matrix {
            let head = |key: L10nKey| {
                div()
                    .w(fs(56.))
                    .flex()
                    .justify_center()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(t(key))
            };
            let matrix_header = h_flex().w_full().justify_end().child(
                h_flex()
                    .gap(fs(4.))
                    .child(head(L10nKey::ActivityChannelTab))
                    .child(head(L10nKey::ActivityChannelDesktop))
                    .child(head(L10nKey::ActivityChannelSound))
                    .child(head(L10nKey::ActivityChannelBadge)),
            );
            col = col.child(matrix_header);
        }

        let cell = |sw: gpui_kit::AnyElement| div().w(fs(56.)).flex().justify_center().child(sw);
        if show_act_run {
            col = col.child(pref_row(
                t(L10nKey::ActivityRowRunning),
                t(L10nKey::ActivityRowRunningDesc),
                h_flex()
                    .gap(fs(4.))
                    .items_center()
                    .child(cell(toggle_cfg(
                        "act-run-tab",
                        cfg.program_activity.running.tab,
                        |c, v| c.program_activity.running.tab = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-run-desk",
                        cfg.program_activity.running.desktop,
                        |c, v| c.program_activity.running.desktop = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-run-snd",
                        cfg.program_activity.running.sound,
                        |c, v| c.program_activity.running.sound = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-run-bdg",
                        cfg.program_activity.running.badge,
                        |c, v| c.program_activity.running.badge = v,
                        cx,
                    ))),
                cx,
            ));
        }
        if show_act_wait {
            col = col.child(pref_row(
                t(L10nKey::ActivityRowWaiting),
                t(L10nKey::ActivityRowWaitingDesc),
                h_flex()
                    .gap(fs(4.))
                    .items_center()
                    .child(cell(toggle_cfg(
                        "act-wait-tab",
                        cfg.program_activity.waiting.tab,
                        |c, v| c.program_activity.waiting.tab = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-wait-desk",
                        cfg.program_activity.waiting.desktop,
                        |c, v| c.program_activity.waiting.desktop = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-wait-snd",
                        cfg.program_activity.waiting.sound,
                        |c, v| c.program_activity.waiting.sound = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-wait-bdg",
                        cfg.program_activity.waiting.badge,
                        |c, v| c.program_activity.waiting.badge = v,
                        cx,
                    ))),
                cx,
            ));
        }
        if show_act_end {
            col = col.child(pref_row(
                t(L10nKey::ActivityRowEnded),
                t(L10nKey::ActivityRowEndedDesc),
                h_flex()
                    .gap(fs(4.))
                    .items_center()
                    .child(cell(toggle_cfg(
                        "act-end-tab",
                        cfg.program_activity.ended.tab,
                        |c, v| c.program_activity.ended.tab = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-end-desk",
                        cfg.program_activity.ended.desktop,
                        |c, v| c.program_activity.ended.desktop = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-end-snd",
                        cfg.program_activity.ended.sound,
                        |c, v| c.program_activity.ended.sound = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-end-bdg",
                        cfg.program_activity.ended.badge,
                        |c, v| c.program_activity.ended.badge = v,
                        cx,
                    ))),
                cx,
            ));
        }
        if show_act_fail {
            col = col.child(pref_row(
                t(L10nKey::ActivityRowFailed),
                t(L10nKey::ActivityRowFailedDesc),
                h_flex()
                    .gap(fs(4.))
                    .items_center()
                    .child(cell(toggle_cfg(
                        "act-fail-tab",
                        cfg.program_activity.failed.tab,
                        |c, v| c.program_activity.failed.tab = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-fail-desk",
                        cfg.program_activity.failed.desktop,
                        |c, v| c.program_activity.failed.desktop = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-fail-snd",
                        cfg.program_activity.failed.sound,
                        |c, v| c.program_activity.failed.sound = v,
                        cx,
                    )))
                    .child(cell(toggle_cfg(
                        "act-fail-bdg",
                        cfg.program_activity.failed.badge,
                        |c, v| c.program_activity.failed.badge = v,
                        cx,
                    ))),
                cx,
            ));
        }

        if show_vol {
            let volume = cfg.notification_volume.clamp(0.0, 1.0);
            let drag_weak = entity_weak.clone();
            let release_weak = entity_weak.clone();
            let vol_slider = kit::slider(
                "settings-notification-volume",
                volume,
                format!("{:.0}%", volume * 100.),
                &tk,
                Rc::new(move |f, _window, cx| {
                    let v = (f.clamp(0.0, 1.0) * 100.).round() / 100.;
                    if cx.has_global::<Config>() {
                        cx.global_mut::<Config>().notification_volume = v;
                    }
                    let _ = drag_weak.update(cx, |_, cx| cx.notify());
                }),
                Rc::new(move |window, cx| {
                    let _ = release_weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.notification_volume = c.notification_volume.clamp(0.0, 1.0);
                        });
                    });
                }),
            );
            col = col.child(pref_row(
                t(L10nKey::SettingsNotificationVolume),
                t(L10nKey::SettingsNotificationVolumeDesc),
                vol_slider,
                cx,
            ));
        }

        if show_pos {
            let current = cfg.notification_position;
            let pos_cell = |pos: NotificationPosition, id: &'static str, label_key: L10nKey| {
                let selected = current == pos;
                let tip: SharedString = t(label_key).into();
                let weak = entity_weak.clone();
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
                    .w(fs(36.))
                    .h(fs(22.))
                    .p(fs(4.))
                    .rounded(fs(4.))
                    .cursor_pointer()
                    .bg(if selected { tk.k15 } else { tk.k08 })
                    .border_1()
                    .border_color(if selected { accent } else { tk.k15 })
                    .hover(move |s| s.bg(tk.k15))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.notification_position = pos);
                        });
                    })
                    .child(div().w(fs(12.)).h(fs(4.)).rounded(fs(2.)).bg(if selected {
                        accent
                    } else {
                        tk.k5
                    }))
            };
            let grid = v_flex()
                .id("settings-notification-position-grid")
                .test_support()
                .gap(fs(4.))
                .child(
                    h_flex()
                        .gap(fs(4.))
                        .child(pos_cell(
                            NotificationPosition::TopLeft,
                            "settings-notify-pos-top-left",
                            L10nKey::NotificationPositionTopLeft,
                        ))
                        .child(pos_cell(
                            NotificationPosition::TopCenter,
                            "settings-notify-pos-top-center",
                            L10nKey::NotificationPositionTopCenter,
                        ))
                        .child(pos_cell(
                            NotificationPosition::TopRight,
                            "settings-notify-pos-top-right",
                            L10nKey::NotificationPositionTopRight,
                        )),
                )
                .child(
                    h_flex()
                        .gap(fs(4.))
                        .child(pos_cell(
                            NotificationPosition::BottomLeft,
                            "settings-notify-pos-bottom-left",
                            L10nKey::NotificationPositionBottomLeft,
                        ))
                        .child(pos_cell(
                            NotificationPosition::BottomCenter,
                            "settings-notify-pos-bottom-center",
                            L10nKey::NotificationPositionBottomCenter,
                        ))
                        .child(pos_cell(
                            NotificationPosition::BottomRight,
                            "settings-notify-pos-bottom-right",
                            L10nKey::NotificationPositionBottomRight,
                        )),
                );
            col = col.child(pref_row(
                t(L10nKey::SettingsNotificationPosition),
                t(L10nKey::SettingsNotificationPositionDesc),
                grid,
                cx,
            ));
        }

        if show_animate {
            col = col.child(pref_row(
                t(L10nKey::SettingsAnimateBlockedTabs),
                t(L10nKey::SettingsAnimateBlockedTabsDesc),
                toggle_cfg(
                    "settings-animate-blocked",
                    cfg.animate_blocked_tabs,
                    |c, v| c.animate_blocked_tabs = v,
                    cx,
                ),
                cx,
            ));
        }

        col.into_any_element()
    }
}

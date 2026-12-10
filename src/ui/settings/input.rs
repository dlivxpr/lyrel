//! 设置页「input」分组。

use super::*;

impl SettingsView {
    #[inline(never)]
    pub(super) fn render_sec_input(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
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

        let mac = cfg!(target_os = "macos");
        let zoom_label = match (cfg.mouse_zoom_modifier, mac) {
            (MouseZoomModifier::Platform, true) => "⌘",
            (MouseZoomModifier::Ctrl, true) => "⌃",
            (MouseZoomModifier::Alt, true) => "⌥",
            (MouseZoomModifier::Platform | MouseZoomModifier::Ctrl, false) => "Ctrl",
            (MouseZoomModifier::Alt, false) => "Alt",
            (MouseZoomModifier::None, _) => t(L10nKey::SettingsMouseZoomOff),
        };

        let mut col = v_flex().w_full();

        // ── 快捷键入口 ───────────────────────────────────────────────────
        let kb_modified = !cfg.keybindings.is_empty()
            || cfg.keybinding_preset != defaults.keybinding_preset
            || cfg.prefix != defaults.prefix;
        if show_row(
            t(L10nKey::SettingsSearchKeybindingsTitle),
            t(L10nKey::SettingsKeybindingsIntroDesc),
            kb_modified,
        ) {
            let weak = entity_weak.clone();
            let edit_btn = kit::button(
                "open-keybindings",
                t(L10nKey::SettingsEditShortcuts),
                kit::BtnKind::Secondary,
            )
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_section(SettingsSection::Keybindings, cx);
                });
            });
            col = col.child(pref_row(
                t(L10nKey::SettingsSearchKeybindingsTitle),
                t(L10nKey::SettingsKeybindingsIntroDesc),
                edit_btn,
                cx,
            ));
        }

        // ── 选择与剪贴板 ─────────────────────────────────────────────────
        let show_smart = show_row(
            t(L10nKey::SettingsSmartSelection),
            t(L10nKey::SettingsSmartSelectionDesc),
            cfg.smart_select != defaults.smart_select,
        );
        let show_copy = show_row(
            t(L10nKey::SettingsCopyOnSelect),
            t(L10nKey::SettingsCopyOnSelectDesc),
            cfg.copy_on_select != defaults.copy_on_select,
        );
        let show_trim = show_row(
            t(L10nKey::SettingsTrimTrailingSpaces),
            t(L10nKey::SettingsTrimTrailingSpacesDesc),
            cfg.clipboard_trim_trailing_spaces != defaults.clipboard_trim_trailing_spaces,
        );
        if show_smart || show_copy || show_trim {
            col = col.child(section_heading(t(L10nKey::SettingsSelectionClipboard), cx));
        }
        if show_smart {
            col = col.child(pref_row(
                t(L10nKey::SettingsSmartSelection),
                t(L10nKey::SettingsSmartSelectionDesc),
                toggle_cfg(
                    "in-smart-select",
                    cfg.smart_select,
                    |c, v| c.smart_select = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_copy {
            col = col.child(pref_row(
                t(L10nKey::SettingsCopyOnSelect),
                t(L10nKey::SettingsCopyOnSelectDesc),
                toggle_cfg(
                    "in-copy-on-select",
                    cfg.copy_on_select,
                    |c, v| c.copy_on_select = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_trim {
            col = col.child(pref_row(
                t(L10nKey::SettingsTrimTrailingSpaces),
                t(L10nKey::SettingsTrimTrailingSpacesDesc),
                toggle_cfg(
                    "in-trim-spaces",
                    cfg.clipboard_trim_trailing_spaces,
                    |c, v| c.clipboard_trim_trailing_spaces = v,
                    cx,
                ),
                cx,
            ));
        }

        // ── 键盘 ─────────────────────────────────────────────────────────
        let show_ctrl_jk = show_row(
            t(L10nKey::SettingsPickerCtrlJkNavigation),
            t(L10nKey::SettingsPickerCtrlJkNavigationDesc),
            cfg.picker_ctrl_jk_navigation != defaults.picker_ctrl_jk_navigation,
        );
        let show_opt_alt = mac
            && show_row(
                t(L10nKey::SettingsOptionAsMeta),
                t(L10nKey::SettingsOptionAsMetaDesc),
                cfg.macos_option_as_alt != defaults.macos_option_as_alt,
            );
        if show_ctrl_jk || show_opt_alt {
            col = col.child(section_heading(t(L10nKey::SettingsKeyboard), cx));
        }
        if show_ctrl_jk {
            col = col.child(pref_row(
                t(L10nKey::SettingsPickerCtrlJkNavigation),
                t(L10nKey::SettingsPickerCtrlJkNavigationDesc),
                toggle_cfg(
                    "in-ctrl-jk",
                    cfg.picker_ctrl_jk_navigation,
                    |c, v| c.picker_ctrl_jk_navigation = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_opt_alt {
            col = col.child(pref_row(
                t(L10nKey::SettingsOptionAsMeta),
                t(L10nKey::SettingsOptionAsMetaDesc),
                toggle_cfg(
                    "in-option-as-alt",
                    cfg.macos_option_as_alt,
                    |c, v| c.macos_option_as_alt = v,
                    cx,
                ),
                cx,
            ));
        }

        // ── 鼠标 ─────────────────────────────────────────────────────────
        let show_ffm = show_row(
            t(L10nKey::SettingsFocusFollowsMouse),
            t(L10nKey::SettingsFocusFollowsMouseDesc),
            cfg.focus_follows_mouse != defaults.focus_follows_mouse,
        );
        let show_hide = show_row(
            t(L10nKey::SettingsHideMouseWhileTyping),
            t(L10nKey::SettingsHideMouseWhileTypingDesc),
            cfg.mouse_hide_while_typing != defaults.mouse_hide_while_typing,
        );
        let show_report = show_row(
            t(L10nKey::SettingsReportMouseToApps),
            t(L10nKey::SettingsReportMouseToAppsDesc),
            cfg.mouse_reporting != defaults.mouse_reporting,
        );
        let show_zoom = show_row(
            t(L10nKey::SettingsMouseZoom),
            t(L10nKey::SettingsMouseZoomDesc),
            cfg.mouse_zoom_modifier != defaults.mouse_zoom_modifier,
        );
        if show_ffm || show_hide || show_report || show_zoom {
            col = col.child(section_heading(t(L10nKey::SettingsMouse), cx));
        }
        if show_ffm {
            col = col.child(pref_row(
                t(L10nKey::SettingsFocusFollowsMouse),
                t(L10nKey::SettingsFocusFollowsMouseDesc),
                toggle_cfg(
                    "in-ffm",
                    cfg.focus_follows_mouse,
                    |c, v| c.focus_follows_mouse = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_hide {
            col = col.child(pref_row(
                t(L10nKey::SettingsHideMouseWhileTyping),
                t(L10nKey::SettingsHideMouseWhileTypingDesc),
                toggle_cfg(
                    "in-hide-mouse",
                    cfg.mouse_hide_while_typing,
                    |c, v| c.mouse_hide_while_typing = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_report {
            col = col.child(pref_row(
                t(L10nKey::SettingsReportMouseToApps),
                t(L10nKey::SettingsReportMouseToAppsDesc),
                toggle_cfg(
                    "in-mouse-report",
                    cfg.mouse_reporting,
                    |c, v| c.mouse_reporting = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_zoom {
            let zoom_options: Vec<(&str, MouseZoomModifier, bool)> = if mac {
                vec![
                    (
                        "⌘",
                        MouseZoomModifier::Platform,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::Platform,
                    ),
                    (
                        "⌃",
                        MouseZoomModifier::Ctrl,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::Ctrl,
                    ),
                    (
                        "⌥",
                        MouseZoomModifier::Alt,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::Alt,
                    ),
                    (
                        t(L10nKey::SettingsMouseZoomOff),
                        MouseZoomModifier::None,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::None,
                    ),
                ]
            } else {
                vec![
                    (
                        "Ctrl",
                        MouseZoomModifier::Platform,
                        matches!(
                            cfg.mouse_zoom_modifier,
                            MouseZoomModifier::Platform | MouseZoomModifier::Ctrl
                        ),
                    ),
                    (
                        "Alt",
                        MouseZoomModifier::Alt,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::Alt,
                    ),
                    (
                        t(L10nKey::SettingsMouseZoomOff),
                        MouseZoomModifier::None,
                        cfg.mouse_zoom_modifier == MouseZoomModifier::None,
                    ),
                ]
            };
            let zoom_items = zoom_options
                .into_iter()
                .map(|(label, modifier, checked)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(label, checked, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.mouse_zoom_modifier = modifier);
                        });
                    })
                })
                .collect();
            let zoom_dropdown = self.dropdown("settings-mouse-zoom", zoom_label, zoom_items, cx);
            col = col.child(pref_row(
                t(L10nKey::SettingsMouseZoom),
                t(L10nKey::SettingsMouseZoomDesc),
                zoom_dropdown,
                cx,
            ));
        }

        col.into_any_element()
    }
}

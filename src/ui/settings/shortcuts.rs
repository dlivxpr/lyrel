//! Keyboard shortcuts: every action in the palette's groups, each with its
//! keys as keycaps. Click the keys to record new ones; a chord another action
//! already has asks before it is taken over.

use super::kit::{BtnKind, Tk, fs};
use super::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;

mod editor;
pub(crate) use editor::ShortcutChange;
pub(super) use editor::ShortcutEditor;
pub(in crate::ui) use editor::{Capture, Commit, ShortcutRecorder};

#[cfg(test)]
mod tests;

impl SettingsWindow {
    pub(crate) fn render_settings_keybindings(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let Some(s) = self.active_settings() else {
            return div().into_any_element();
        };
        let search = s.shortcuts.search().clone();
        let query = search.read(cx).value().trim().to_lowercase();
        let recording = s
            .shortcuts
            .recording()
            .map(|(action, chords)| (action.to_string(), chords.to_vec()));
        let conflict = s
            .shortcuts
            .conflict()
            .map(|(action, spec, other)| (action.to_string(), spec.to_string(), other.to_string()));
        let note = s.shortcuts.note().map(str::to_string);

        let (preset, prefix, overridden) = {
            let cfg = cx.global::<Config>();
            let overridden: std::collections::HashSet<String> =
                cfg.keybindings.keys().cloned().collect();
            (
                cfg.keybinding_preset.clone(),
                cfg.prefix.clone(),
                overridden,
            )
        };
        let tmux = preset == "tmux";
        let changed = overridden.len();
        let effective = crate::ui::keymap::effective_chords(cx);

        // The toolbar: the filter, a way back from every change at once, and
        // the preset the whole table starts from.
        let presets = self.settings_choice(
            "kb-preset",
            &[t(L10nKey::SettingsDefault), "tmux"],
            usize::from(tmux),
            cx,
            |this, ix, _w, cx| {
                this.set_keybinding_preset(if ix == 0 { "default" } else { "tmux" }, cx)
            },
        );
        let toolbar =
            h_flex()
                .gap(px(12.))
                .items_center()
                .child(
                    kit::search_field(&search, &tk)
                        .h(px(28.))
                        .flex_1()
                        .max_w(px(300.)),
                )
                .child(div().flex_1())
                .when(changed > 0, |r| {
                    r.child(
                        kit::button(
                            "kb-restore-all",
                            t_plural(L10nKey::SettingsRestoreChanged, changed, &[]),
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.restore_default_keybindings_confirmed(cx)
                        })),
                    )
                })
                .child(presets);
        let hint = div()
            .text_size(fs(12.))
            .line_height(px(17.))
            .text_color(tk.k45)
            .child(if tmux {
                t(L10nKey::SettingsShortcutsHintTmux)
            } else {
                t(L10nKey::SettingsShortcutsHint)
            });
        let prefix_row = tmux.then(|| {
            h_flex()
                .gap(px(10.))
                .items_center()
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SettingsPrefix)),
                )
                .child(self.settings_choice(
                    "kb-prefix",
                    &["⌃B", "⌃A"],
                    usize::from(prefix == "ctrl-a"),
                    cx,
                    |this, ix, _w, cx| {
                        this.set_keybinding_prefix(if ix == 0 { "ctrl-b" } else { "ctrl-a" }, cx)
                    },
                ))
        });
        let intro = v_flex()
            .mt(px(-12.))
            .gap(px(10.))
            .child(toolbar)
            .child(hint)
            .children(prefix_row)
            .when_some(note, |v, note| {
                v.child(div().text_size(fs(12.)).text_color(tk.fg).child(note))
            })
            .into_any_element();

        let mut groups = vec![intro];
        if let Some((normalized, matches)) = crate::ui::keymap::lookup_bindings_by_key(&query, cx) {
            let keys_display = crate::ui::keymap::key_chords(&normalized)
                .into_iter()
                .map(|chord| chord.concat())
                .collect::<Vec<_>>()
                .join(&format!(" {} ", t(L10nKey::SettingsKeyThen)));
            if matches.is_empty() {
                groups.push(
                    div()
                        .text_color(tk.k35)
                        .child(t_fmt(
                            L10nKey::SettingsKeyLookupNoMatches,
                            &[("keys", &keys_display)],
                        ))
                        .into_any_element(),
                );
            } else {
                let effective_map: std::collections::HashMap<String, Vec<String>> =
                    effective.into_iter().collect();
                let mut section = v_flex()
                    .id("kb-key-lookup-results")
                    .test_support()
                    .gap(px(2.))
                    .child(
                        div()
                            .pb(px(6.))
                            .text_size(fs(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.heading)
                            .child(t_fmt(
                                L10nKey::SettingsKeyLookupHeading,
                                &[("keys", &keys_display)],
                            )),
                    );
                for entry in matches {
                    let (_, label) = crate::ui::keymap::action_entry(&entry.action);
                    let mut keys = effective_map
                        .get(&entry.action)
                        .cloned()
                        .unwrap_or_default();
                    if !keys
                        .iter()
                        .any(|k| crate::ui::keymap::same_chord(k, &entry.spec))
                    {
                        keys.push(entry.spec.clone());
                    }
                    let context_label = crate::ui::keymap::action_context_label(&entry.action);
                    section = section.child(self.render_shortcut_row(
                        entry.action,
                        keys,
                        label,
                        &recording,
                        &conflict,
                        &overridden,
                        Some((context_label, entry.winning)),
                        &tk,
                        cx,
                    ));
                }
                groups.push(section.into_any_element());
            }
            return Self::settings_page(groups);
        }

        // The rows, in the palette's groups.
        let mut grouped: Vec<(
            crate::ui::search::CommandGroup,
            Vec<(String, Vec<String>, String)>,
        )> = Vec::new();
        for (action, keys) in effective {
            let (group, label) = crate::ui::keymap::action_entry(&action);
            if !query.is_empty()
                && !keybinding_matches_query(&action, &query)
                && !label.to_lowercase().contains(&query)
            {
                continue;
            }
            match grouped.iter_mut().find(|(g, _)| *g == group) {
                Some((_, rows)) => rows.push((action, keys, label)),
                None => grouped.push((group, vec![(action, keys, label)])),
            }
        }
        grouped.sort_by_key(|(g, _)| {
            crate::ui::search::CommandGroup::ORDER
                .iter()
                .position(|o| o == g)
                .unwrap_or(usize::MAX)
        });

        let none = grouped.is_empty();
        for (group, rows) in grouped {
            let mut section = v_flex().child(
                div()
                    .pb(px(6.))
                    .text_size(fs(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tk.heading)
                    .child(group.title()),
            );
            for (action, keys, label) in rows {
                section = section.child(self.render_shortcut_row(
                    action,
                    keys,
                    label,
                    &recording,
                    &conflict,
                    &overridden,
                    None,
                    &tk,
                    cx,
                ));
            }
            groups.push(section.into_any_element());
        }
        if none {
            groups.push(
                div()
                    .text_color(tk.k35)
                    .child(t_fmt(L10nKey::SettingsNoActionsMatch, &[("query", &query)]))
                    .into_any_element(),
            );
        }
        Self::settings_page(groups)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_shortcut_row(
        &self,
        action: String,
        keys: Vec<String>,
        label: String,
        recording: &Option<(String, Vec<String>)>,
        conflict: &Option<(String, String, String)>,
        overridden: &std::collections::HashSet<String>,
        lookup_meta: Option<(String, bool)>,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = *tk;
        let is_recording = recording.as_ref().is_some_and(|(a, _)| *a == action);
        let conflict_here = conflict.as_ref().filter(|(a, _, _)| *a == action);
        let shown: Vec<String> = match (recording, conflict_here) {
            (Some((a, chords)), _) if *a == action => vec![chords.join(" ")]
                .into_iter()
                .filter(|c| !c.is_empty())
                .collect(),
            (_, Some((_, spec, _))) => vec![spec.clone()],
            _ => keys,
        };
        // "New Tab, ⌘T": the action and what it is bound to, the way
        // the row reads — a screen reader says ⌘ as "command".
        let a11y_keys = match shown.is_empty() {
            true => "—".to_string(),
            false => shown
                .iter()
                .map(|spec| crate::ui::keymap::key_tokens(spec).join(""))
                .collect::<Vec<_>>()
                .join(" "),
        };
        let a11y_name = format!("{label}, {a11y_keys}");
        let modified = overridden.contains(&action) && !is_recording;
        let is_winner = lookup_meta.as_ref().is_some_and(|(_, winning)| *winning);
        let ring = if is_recording {
            vec![kit::ring(tk.fg, 1., true)]
        } else if conflict_here.is_some() {
            vec![kit::ring(tk.warn, 1., true)]
        } else {
            Vec::new()
        };
        let hover_ring = if is_recording || conflict_here.is_some() {
            vec![kit::ring(tk.fg, 1., true)]
        } else {
            vec![kit::ring(tk.k15, 0.5, true)]
        };
        let record_action = action.clone();
        let keys_button = h_flex()
            .id(SharedString::from(format!("kb-{action}")))
            .role(gpui_kit::Role::Button)
            .aria_label(a11y_name)
            .h(px(26.))
            .min_w(px(72.))
            .pl(px(8.))
            .pr(px(4.))
            .gap(px(5.))
            .items_center()
            .justify_end()
            .rounded(px(6.))
            .cursor_pointer()
            .when(is_recording, |b| b.bg(tk.page))
            .shadow(ring)
            .hover(move |b| b.shadow(hover_ring.clone()))
            .when(is_recording && shown.is_empty(), |b| {
                b.child(
                    div()
                        .pr(px(2.))
                        .text_size(fs(12.))
                        .text_color(tk.k45)
                        .child(t(L10nKey::SettingsPressKeysShort)),
                )
            })
            .children(shown.iter().enumerate().map(|(n, spec)| {
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .when(n > 0, |d| {
                        d.child(div().text_size(fs(11.)).text_color(tk.k4).child("/"))
                    })
                    .child(Self::keycap_row(spec, &tk))
            }))
            .when(!is_recording && shown.is_empty(), |b| {
                b.child(
                    div()
                        .pr(px(4.))
                        .text_size(fs(12.))
                        .text_color(tk.k3)
                        .child("—"),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let already = this
                    .active_settings()
                    .and_then(|s| s.shortcuts.recording())
                    .is_some_and(|(action, _)| action == record_action);
                if already {
                    if let Some(s) = this.active_settings_mut() {
                        s.shortcuts.cancel_recording();
                    }
                    cx.notify();
                } else {
                    this.start_recording_key(record_action.clone(), window, cx)
                }
            }));
        let reset_action = action.clone();
        let winner_id = SharedString::from(format!("kb-key-winner-{action}"));
        let row_id = SharedString::from(format!("kb-key-row-{action}"));
        let (primary_bg, primary_fg) = {
            let theme = cx.theme();
            (theme.primary, theme.primary_foreground)
        };
        let row = h_flex()
            .h(px(34.))
            .px(px(8.))
            .gap(px(16.))
            .items_center()
            .justify_between()
            .rounded(px(7.))
            .when(conflict_here.is_none() && !is_winner, |r| {
                r.hover(move |s| s.bg(tk.k04))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(is_winner, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(label),
                    )
                    .when_some(lookup_meta.as_ref(), |r, (context_label, winning)| {
                        r.when(*winning, |r| {
                            r.child(
                                div()
                                    .id(winner_id.clone())
                                    .test_support()
                                    .flex_shrink_0()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(primary_bg)
                                    .text_size(fs(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(primary_fg)
                                    .child(t(L10nKey::SettingsKeyLookupWinner)),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(tk.k06)
                                .text_size(fs(11.))
                                .text_color(tk.k5)
                                .child(context_label.clone()),
                        )
                    })
                    .when(modified, |r| {
                        r.child(
                            div()
                                .id(SharedString::from(format!("reset-{action}")))
                                .flex_shrink_0()
                                .text_size(fs(11.5))
                                .text_color(tk.k4)
                                .cursor_pointer()
                                .hover(move |s| s.text_color(tk.fg))
                                .child(t(L10nKey::Reset))
                                .on_click(cx.listener(move |this, _, _w, cx| {
                                    this.reset_keybinding(reset_action.clone(), cx)
                                })),
                        )
                    }),
            )
            .child(keys_button);
        let conflict_line = conflict_here.map(|(_, spec, other)| {
            let keys = crate::ui::keymap::key_chords(spec)
                .into_iter()
                .map(|chord| chord.concat())
                .collect::<Vec<_>>()
                .join(&format!(" {} ", t(L10nKey::SettingsKeyThen)));
            let other = crate::ui::keymap::action_entry(other)
                .1
                .trim_end_matches('…')
                .to_string();
            h_flex()
                .px(px(8.))
                .pt(px(2.))
                .pb(px(10.))
                .gap(px(8.))
                .items_center()
                .text_size(fs(12.))
                .text_color(tk.k6)
                .child(
                    div()
                        .size(px(6.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(tk.warn),
                )
                .child(div().flex_1().min_w_0().child(t_fmt(
                    L10nKey::SettingsShortcutConflict,
                    &[("keys", &keys), ("action", &other)],
                )))
                .child(
                    kit::button(
                        "kb-conflict-replace",
                        t(L10nKey::SettingsReplace),
                        BtnKind::Primary,
                    )
                    .text_size(fs(12.))
                    .on_click(
                        cx.listener(|this, _, _w, cx| this.resolve_keybinding_conflict(true, cx)),
                    ),
                )
                .child(
                    kit::button("kb-conflict-cancel", t(L10nKey::Cancel), BtnKind::Secondary)
                        .text_size(fs(12.))
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.resolve_keybinding_conflict(false, cx)
                        })),
                )
        });
        let wrapper = v_flex()
            .mx(px(-8.))
            .rounded(px(7.))
            .when(conflict_line.is_some(), |d| d.bg(tk.k04))
            .when(is_winner && conflict_line.is_none(), |d| {
                d.bg(tk.k06).shadow(vec![kit::ring(primary_bg, 1., true)])
            })
            .child(row)
            .children(conflict_line);
        if lookup_meta.is_some() {
            wrapper.id(row_id).test_support().into_any_element()
        } else {
            wrapper.into_any_element()
        }
    }
}

use super::kit;
pub(crate) const RECORD_COMMIT_DELAY_MS: u64 = 650;

impl SettingsWindow {
    pub(crate) fn start_recording_key(
        &mut self,
        action: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_settings().is_none() {
            return;
        }
        let this = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, _window, cx| {
            let keystroke = ev.keystroke.clone();
            let _ = this.update(cx, |this, cx| this.on_record_key(&keystroke, cx));
            cx.stop_propagation();
        });
        if let Some(s) = self.active_settings_mut() {
            s.shortcuts.begin(action, intercept);
        }
        cx.notify();
    }

    fn on_record_key(&mut self, key: &gpui_kit::Keystroke, cx: &mut Context<Self>) {
        let Some(s) = self.active_settings_mut() else {
            return;
        };
        match s.shortcuts.capture(key) {
            Capture::Ignored => return,
            Capture::Changed => {}
            Capture::Edit(edit) => self.apply_shortcut_change(Some(edit), cx),
            Capture::Schedule(token) => {
                cx.spawn(async move |this, cx| {
                    smol::Timer::after(std::time::Duration::from_millis(RECORD_COMMIT_DELAY_MS))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let outcome = this
                            .active_settings_mut()
                            .map(|s| s.shortcuts.commit(token, cx));
                        match outcome {
                            Some(Commit::Edit(edit)) => this.apply_shortcut_change(Some(edit), cx),
                            Some(Commit::Conflict) => cx.notify(),
                            Some(Commit::Ignored) | None => {}
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn apply_shortcut_change(&mut self, edit: Option<ShortcutChange>, cx: &mut Context<Self>) {
        if let Some(edit) = edit {
            self.update_config(cx, |cfg| edit.apply(cfg));
            // The shell owns the app-wide keymap: settings only announces the
            // binding changed, and the bridge rebinds.
            cx.emit(SettingsEvent::RebindKeymap);
        }
        cx.notify();
    }

    pub(crate) fn resolve_keybinding_conflict(&mut self, replace: bool, cx: &mut Context<Self>) {
        let edit = self
            .active_settings_mut()
            .and_then(|s| s.shortcuts.resolve_conflict(replace, cx));
        self.apply_shortcut_change(edit, cx);
    }

    pub(crate) fn reset_keybinding(&mut self, action: String, cx: &mut Context<Self>) {
        let edit = self
            .active_settings_mut()
            .map(|s| s.shortcuts.reset(action));
        self.apply_shortcut_change(edit, cx);
    }

    pub(crate) fn restore_default_keybindings_confirmed(&mut self, cx: &mut Context<Self>) {
        let edit = self
            .active_settings_mut()
            .map(|s| s.shortcuts.restore_defaults());
        self.apply_shortcut_change(edit, cx);
    }

    pub(crate) fn set_keybinding_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        let edit = self
            .active_settings_mut()
            .map(|s| s.shortcuts.set_preset(preset));
        self.apply_shortcut_change(edit, cx);
    }

    pub(crate) fn set_keybinding_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let edit = self
            .active_settings_mut()
            .map(|s| s.shortcuts.set_prefix(prefix));
        self.apply_shortcut_change(edit, cx);
    }
}

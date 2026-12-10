//! 设置页「快捷键」子页（从「键盘与鼠标」进入，对应 main 的 `SettingsSection::Keybindings`）。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use lyrel_ui_base::i18n::{t_fmt, t_plural};

use super::*;
use crate::ui::keymap::{
    CommandGroup, action_context_label, action_entry, effective_bindings, key_tokens,
    lookup_bindings_by_key, rebind, same_chord, spec_from_keystroke,
};

const RECORD_COMMIT_DELAY_MS: u64 = 650;

#[derive(Clone, Debug)]
struct KeyConflict {
    action: String,
    spec: String,
    other: String,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
#[derive(Default)]
pub(super) struct State {
    search: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    recording_chords: Vec<String>,
    _intercept: Option<Subscription>,
    generation: u64,
    conflict: Option<KeyConflict>,
    note: Option<String>,
}

impl State {
    fn cancel_recording(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.recording_chords.clear();
        self._intercept = None;
    }
}

fn key_chords(spec: &str) -> Vec<Vec<String>> {
    spec.split_whitespace().map(key_tokens).collect()
}

fn keycap_row(spec: &str, tk: &Tk) -> gpui_kit::Div {
    let chords = key_chords(spec);
    h_flex()
        .flex_shrink_0()
        .gap(fs(5.))
        .items_center()
        .children(chords.into_iter().enumerate().map(|(i, chord)| {
            h_flex()
                .gap(fs(5.))
                .items_center()
                .when(i > 0, |d| {
                    d.child(
                        div()
                            .text_size(fs(11.))
                            .text_color(tk.k4)
                            .child(t(L10nKey::SettingsKeyThen)),
                    )
                })
                .child(
                    h_flex()
                        .gap(fs(2.))
                        .children(chord.into_iter().map(|key| kit::keycap(key, tk))),
                )
        }))
}

fn effective_chords_grouped(cx: &App) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut idx_map: HashMap<String, usize> = HashMap::new();
    for (action, key) in effective_bindings(cx) {
        let entry_idx = match idx_map.get(&action) {
            Some(&ix) => ix,
            None => {
                let ix = out.len();
                idx_map.insert(action.clone(), ix);
                out.push((action, Vec::new()));
                ix
            }
        };
        if !key.is_empty() && !out[entry_idx].1.iter().any(|k| k == &key) {
            out[entry_idx].1.push(key);
        }
    }
    out
}

impl SettingsView {
    fn ensure_kb_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(search) = &self.page_keybindings.search {
            return search.clone();
        }
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SettingsSearchShortcuts)));
        let sub = cx.subscribe_in(&search, window, |_, _, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.page_keybindings.search = Some(search.clone());
        self.page_keybindings._search_sub = Some(sub);
        search
    }

    fn kb_begin_recording(&mut self, action: String, window: &mut Window, cx: &mut Context<Self>) {
        self.page_keybindings.cancel_recording();
        self.page_keybindings.conflict = None;
        self.page_keybindings.note = None;
        self.recording_action = Some(action);

        let weak = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            let keystroke = ev.keystroke.clone();
            let _ = weak.update(cx, |this, cx| {
                this.kb_on_record_key(&keystroke, window, cx);
            });
            cx.stop_propagation();
        });
        self.page_keybindings._intercept = Some(intercept);
        if let Some(fh) = &self.focus {
            window.focus(fh, cx);
        }
        cx.notify();
    }

    fn kb_on_record_key(
        &mut self,
        key: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.recording_action.clone() else {
            self.page_keybindings.cancel_recording();
            return;
        };
        match key.key.as_str() {
            "escape" => {
                self.recording_action = None;
                self.page_keybindings.cancel_recording();
                cx.notify();
            }
            "backspace" | "delete" => {
                if self.page_keybindings.recording_chords.pop().is_some() {
                    if self.page_keybindings.recording_chords.is_empty() {
                        self.page_keybindings.generation =
                            self.page_keybindings.generation.wrapping_add(1);
                    } else {
                        self.kb_schedule_commit(cx);
                    }
                    cx.notify();
                } else {
                    self.recording_action = None;
                    self.page_keybindings.cancel_recording();
                    self.page_keybindings.note = None;
                    self.mutate_config(window, cx, move |c| {
                        c.keybindings
                            .insert(action, KeybindingOverride::Exact(Vec::new()));
                    });
                    rebind(cx);
                }
            }
            _ => {
                let Some(spec) = spec_from_keystroke(key) else {
                    return;
                };
                self.page_keybindings.recording_chords.push(spec);
                self.kb_schedule_commit(cx);
                cx.notify();
            }
        }
    }

    fn kb_schedule_commit(&mut self, cx: &mut Context<Self>) {
        self.page_keybindings.generation = self.page_keybindings.generation.wrapping_add(1);
        let generation = self.page_keybindings.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(RECORD_COMMIT_DELAY_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.kb_commit_recording(generation, cx);
            });
        })
        .detach();
    }

    fn kb_commit_recording(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.page_keybindings.generation != generation {
            return;
        }
        let Some(action) = self.recording_action.take() else {
            self.page_keybindings.cancel_recording();
            return;
        };
        let spec = self.page_keybindings.recording_chords.join(" ");
        self.page_keybindings.cancel_recording();
        if spec.is_empty() {
            cx.notify();
            return;
        }

        let conflict_other = effective_chords_grouped(cx)
            .into_iter()
            .find(|(a, chords)| *a != action && chords.iter().any(|k| same_chord(k, &spec)))
            .map(|(a, _)| a);
        if let Some(other) = conflict_other {
            self.page_keybindings.conflict = Some(KeyConflict {
                action,
                spec,
                other,
            });
            cx.notify();
            return;
        }

        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.keybindings
                    .insert(action, KeybindingOverride::Exact(vec![spec]));
                cfg.save();
            });
            let snapshot = cx.global::<Config>().clone();
            for (_, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |app, cx| app.apply_config(&snapshot, cx));
                }
            }
            cx.refresh_windows();
        }
        rebind(cx);
        cx.notify();
    }

    fn kb_resolve_conflict(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conflict) = self.page_keybindings.conflict.take() else {
            return;
        };
        if !replace {
            cx.notify();
            return;
        }
        let rest: Vec<String> = effective_chords_grouped(cx)
            .into_iter()
            .find(|(a, _)| a == &conflict.other)
            .map(|(_, chords)| {
                chords
                    .into_iter()
                    .filter(|k| !same_chord(k, &conflict.spec))
                    .collect()
            })
            .unwrap_or_default();
        self.page_keybindings.note = None;
        let other = conflict.other;
        let action = conflict.action;
        let spec = conflict.spec;
        self.mutate_config(window, cx, move |c| {
            c.keybindings.insert(other, KeybindingOverride::Exact(rest));
            c.keybindings
                .insert(action, KeybindingOverride::Exact(vec![spec]));
        });
        rebind(cx);
    }

    #[inline(never)]
    pub(super) fn render_sec_keybindings(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        // Keep local interceptor state in sync if Escape cleared `recording_action` externally.
        if self.recording_action.is_none() && self.page_keybindings._intercept.is_some() {
            self.page_keybindings.cancel_recording();
        }

        let tk = Tk::of(cx);
        let entity_weak = cx.entity().downgrade();
        let search = self.ensure_kb_search(window, cx);
        let local_query = search.read(cx).value().trim().to_ascii_lowercase();
        let effective_query = if !local_query.is_empty() {
            local_query.as_str()
        } else {
            query_lower
        };

        let recording = self
            .recording_action
            .clone()
            .map(|a| (a, self.page_keybindings.recording_chords.clone()));
        let conflict = self.page_keybindings.conflict.clone();
        let note = self.page_keybindings.note.clone();

        let overridden: HashSet<String> = cfg.keybindings.keys().cloned().collect();
        let changed = overridden.len();
        let tmux = cfg.keybinding_preset == "tmux";
        let prefix = cfg.prefix.as_str();
        let effective = effective_chords_grouped(cx);

        // ── 顶部工具栏：搜索 + 恢复默认 + 预设下拉 ───────────────────────
        let preset_label = if tmux {
            "tmux"
        } else {
            t(L10nKey::SettingsDefault)
        };
        let preset_items = [("default", t(L10nKey::SettingsDefault)), ("tmux", "tmux")]
            .into_iter()
            .map(|(value, label)| {
                let weak = entity_weak.clone();
                let checked = (value == "tmux") == tmux;
                DropdownItem::new(label, checked, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.recording_action = None;
                        this.page_keybindings.cancel_recording();
                        this.page_keybindings.conflict = None;
                        this.page_keybindings.note = None;
                        this.mutate_config(window, cx, |c| {
                            c.keybinding_preset = value.to_string();
                        });
                        rebind(cx);
                    });
                })
            })
            .collect();
        let preset_dropdown = self.dropdown("kb-preset", preset_label, preset_items, cx);

        let toolbar = h_flex()
            .gap(fs(12.))
            .items_center()
            .child(
                kit::search_field(&search, &tk)
                    .h(fs(28.))
                    .flex_1()
                    .max_w(fs(300.)),
            )
            .child(div().flex_1())
            .when(changed > 0, |r| {
                let weak = entity_weak.clone();
                r.child(
                    kit::button(
                        "kb-restore-all",
                        t_plural(L10nKey::SettingsRestoreChanged, changed, &[]),
                        kit::BtnKind::Link,
                    )
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.recording_action = None;
                            this.page_keybindings.cancel_recording();
                            this.page_keybindings.conflict = None;
                            this.page_keybindings.note = None;
                            this.mutate_config(window, cx, |c| c.keybindings.clear());
                            rebind(cx);
                        });
                    }),
                )
            })
            .child(preset_dropdown);

        let hint = div()
            .text_size(fs(12.))
            .line_height(fs(17.))
            .text_color(tk.k45)
            .child(if tmux {
                t(L10nKey::SettingsShortcutsHintTmux)
            } else {
                t(L10nKey::SettingsShortcutsHint)
            });

        let prefix_row = tmux.then(|| {
            let prefix_label = if prefix == "ctrl-a" { "⌃A" } else { "⌃B" };
            let prefix_items = [("ctrl-b", "⌃B"), ("ctrl-a", "⌃A")]
                .into_iter()
                .map(|(value, label)| {
                    let weak = entity_weak.clone();
                    let checked = (value == "ctrl-a") == (prefix == "ctrl-a");
                    DropdownItem::new(label, checked, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.prefix = value.to_string();
                            });
                            rebind(cx);
                        });
                    })
                })
                .collect();
            let prefix_dropdown = self.dropdown("kb-prefix", prefix_label, prefix_items, cx);
            h_flex()
                .gap(fs(10.))
                .items_center()
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SettingsPrefix)),
                )
                .child(prefix_dropdown)
        });

        let intro = v_flex()
            .mt(fs(-12.))
            .gap(fs(10.))
            .child(toolbar)
            .child(hint)
            .children(prefix_row)
            .when_some(note, |v, msg| {
                v.child(div().text_size(fs(12.)).text_color(tk.fg).child(msg))
            });

        let mut page = v_flex().w_full().gap(fs(28.)).child(intro);

        // ── 按键反查 ─────────────────────────────────────────────────────
        if let Some((normalized, matches)) = lookup_bindings_by_key(effective_query, cx) {
            let keys_display = key_chords(&normalized)
                .into_iter()
                .map(|chord| chord.concat())
                .collect::<Vec<_>>()
                .join(&format!(" {} ", t(L10nKey::SettingsKeyThen)));
            if matches.is_empty() {
                page = page.child(div().text_color(tk.k35).child(t_fmt(
                    L10nKey::SettingsKeyLookupNoMatches,
                    &[("keys", &keys_display)],
                )));
            } else {
                let effective_map: HashMap<String, Vec<String>> = effective.into_iter().collect();
                let mut section = v_flex()
                    .id("kb-key-lookup-results")
                    .test_support()
                    .w_full()
                    .gap(fs(2.))
                    .child(
                        div()
                            .pb(fs(6.))
                            .text_size(fs(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.heading)
                            .child(t_fmt(
                                L10nKey::SettingsKeyLookupHeading,
                                &[("keys", &keys_display)],
                            )),
                    );
                for entry in matches {
                    let (_, label) = action_entry(&entry.action);
                    let mut keys = effective_map
                        .get(&entry.action)
                        .cloned()
                        .unwrap_or_default();
                    if !keys.iter().any(|k| same_chord(k, &entry.spec)) {
                        keys.push(entry.spec.clone());
                    }
                    let context_label = action_context_label(&entry.action);
                    section = section.child(self.render_kb_row(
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
                page = page.child(section);
            }
            return page.into_any_element();
        }

        // ── 按命令分组整理快捷键列表 ─────────────────────────────────────
        let mut grouped: Vec<(CommandGroup, Vec<(String, Vec<String>, String)>)> = Vec::new();
        for (action, keys) in effective {
            let is_custom = overridden.contains(&action);
            if only_modified && !is_custom {
                continue;
            }
            let (group, label) = action_entry(&action);
            let group_label = group.label();
            if !effective_query.is_empty()
                && !label.to_ascii_lowercase().contains(effective_query)
                && !action.to_ascii_lowercase().contains(effective_query)
                && !group_label.to_ascii_lowercase().contains(effective_query)
                && !keys
                    .iter()
                    .any(|k| k.to_ascii_lowercase().contains(effective_query))
            {
                continue;
            }
            match grouped.iter_mut().find(|(g, _)| *g == group) {
                Some((_, rows)) => rows.push((action, keys, label)),
                None => grouped.push((group, vec![(action, keys, label)])),
            }
        }
        grouped.sort_by_key(|(g, _)| *g);

        let none = grouped.is_empty();

        for (group, rows) in grouped {
            let mut section = v_flex().w_full().child(
                div()
                    .pb(fs(6.))
                    .text_size(fs(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tk.heading)
                    .child(group.label()),
            );
            for (action, keys, label) in rows {
                section = section.child(self.render_kb_row(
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
            page = page.child(section);
        }

        if none {
            page = page.child(div().text_color(tk.k35).child(t_fmt(
                L10nKey::SettingsNoActionsMatch,
                &[("query", effective_query)],
            )));
        }

        page.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_kb_row(
        &self,
        action: String,
        keys: Vec<String>,
        label: String,
        recording: &Option<(String, Vec<String>)>,
        conflict: &Option<KeyConflict>,
        overridden: &HashSet<String>,
        lookup_meta: Option<(String, bool)>,
        tk: &Tk,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = *tk;
        let entity_weak = cx.entity().downgrade();
        let is_recording = recording.as_ref().is_some_and(|(a, _)| *a == action);
        let conflict_here = conflict.as_ref().filter(|c| c.action == action);
        let shown: Vec<String> = match (recording, conflict_here) {
            (Some((a, chords)), _) if *a == action => vec![chords.join(" ")]
                .into_iter()
                .filter(|c| !c.is_empty())
                .collect(),
            (_, Some(c)) => vec![c.spec.clone()],
            _ => keys,
        };
        let a11y_keys = if shown.is_empty() {
            "—".to_string()
        } else {
            shown
                .iter()
                .map(|spec| key_tokens(spec).join(""))
                .collect::<Vec<_>>()
                .join(" ")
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
            .test_support()
            .role(gpui_kit::Role::Button)
            .aria_label(a11y_name)
            .h(fs(26.))
            .min_w(fs(72.))
            .pl(fs(8.))
            .pr(fs(4.))
            .gap(fs(5.))
            .items_center()
            .justify_end()
            .rounded(fs(6.))
            .cursor_pointer()
            .when(is_recording, |b| b.bg(tk.page))
            .shadow(ring)
            .hover(move |b| b.shadow(hover_ring.clone()))
            .when(is_recording && shown.is_empty(), |b| {
                b.child(
                    div()
                        .pr(fs(2.))
                        .text_size(fs(12.))
                        .text_color(tk.k45)
                        .child(t(L10nKey::SettingsPressKeysShort)),
                )
            })
            .children(shown.iter().enumerate().map(|(n, spec)| {
                h_flex()
                    .gap(fs(5.))
                    .items_center()
                    .when(n > 0, |d| {
                        d.child(div().text_size(fs(11.)).text_color(tk.k4).child("/"))
                    })
                    .child(keycap_row(spec, &tk))
            }))
            .when(!is_recording && shown.is_empty(), |b| {
                b.child(
                    div()
                        .pr(fs(4.))
                        .text_size(fs(12.))
                        .text_color(tk.k3)
                        .child("—"),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.recording_action.as_deref() == Some(record_action.as_str()) {
                    this.recording_action = None;
                    this.page_keybindings.cancel_recording();
                    cx.notify();
                } else {
                    this.kb_begin_recording(record_action.clone(), window, cx);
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
            .h(fs(34.))
            .px(fs(8.))
            .gap(fs(16.))
            .items_center()
            .justify_between()
            .rounded(fs(7.))
            .when(conflict_here.is_none() && !is_winner, |r| {
                r.hover(move |s| s.bg(tk.k04))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(fs(8.))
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
                                    .px(fs(6.))
                                    .py(fs(1.))
                                    .rounded(fs(4.))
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
                                .px(fs(6.))
                                .py(fs(1.))
                                .rounded(fs(4.))
                                .bg(tk.k06)
                                .text_size(fs(11.))
                                .text_color(tk.k5)
                                .child(context_label.clone()),
                        )
                    })
                    .when(modified, |r| {
                        let weak = entity_weak.clone();
                        r.child(
                            div()
                                .id(SharedString::from(format!("reset-{action}")))
                                .flex_shrink_0()
                                .text_size(fs(11.5))
                                .text_color(tk.k4)
                                .cursor_pointer()
                                .hover(move |s| s.text_color(tk.fg))
                                .child(t(L10nKey::Reset))
                                .on_click(move |_, window, cx| {
                                    let key = reset_action.clone();
                                    let _ = weak.update(cx, |this, cx| {
                                        this.recording_action = None;
                                        this.page_keybindings.cancel_recording();
                                        this.page_keybindings.note = None;
                                        this.mutate_config(window, cx, move |c| {
                                            c.keybindings.remove(&key);
                                        });
                                        rebind(cx);
                                    });
                                }),
                        )
                    }),
            )
            .child(keys_button);

        let conflict_line = conflict_here.map(|c| {
            let keys_str = key_chords(&c.spec)
                .into_iter()
                .map(|chord| chord.concat())
                .collect::<Vec<_>>()
                .join(&format!(" {} ", t(L10nKey::SettingsKeyThen)));
            let other_label = action_entry(&c.other).1.trim_end_matches('…').to_string();
            let replace_weak = entity_weak.clone();
            let cancel_weak = entity_weak.clone();
            h_flex()
                .px(fs(8.))
                .pt(fs(2.))
                .pb(fs(10.))
                .gap(fs(8.))
                .items_center()
                .text_size(fs(12.))
                .text_color(tk.k6)
                .child(
                    div()
                        .size(fs(6.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(tk.warn),
                )
                .child(div().flex_1().min_w_0().child(t_fmt(
                    L10nKey::SettingsShortcutConflict,
                    &[("keys", &keys_str), ("action", &other_label)],
                )))
                .child(
                    kit::button(
                        "kb-conflict-replace",
                        t(L10nKey::SettingsReplace),
                        kit::BtnKind::Primary,
                    )
                    .text_size(fs(12.))
                    .on_click(move |_, window, cx| {
                        let _ = replace_weak.update(cx, |this, cx| {
                            this.kb_resolve_conflict(true, window, cx);
                        });
                    }),
                )
                .child(
                    kit::button(
                        "kb-conflict-cancel",
                        t(L10nKey::Cancel),
                        kit::BtnKind::Secondary,
                    )
                    .text_size(fs(12.))
                    .on_click(move |_, window, cx| {
                        let _ = cancel_weak.update(cx, |this, cx| {
                            this.kb_resolve_conflict(false, window, cx);
                        });
                    }),
                )
        });

        let wrapper = v_flex()
            .mx(fs(-8.))
            .rounded(fs(7.))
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

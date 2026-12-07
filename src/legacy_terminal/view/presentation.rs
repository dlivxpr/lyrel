//! Root composition keeps the same retained entity, focus path and overlay order.
//! Detailed frame painting remains TerminalElement's responsibility.

use super::*;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt;
use lyrel_ui_base::actions::{FindInTerminal, FindNext, FindPrevious};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.sync_frame_facts() {
            self.retry_grid_when_available(cx);
        }
        self.sync_search_presentation(cx);
        self.sync_composer(window, cx);
        if !self.sync_prompt_input() {
            self.retry_grid_when_available(cx);
        }
        let entity = cx.entity();
        let search_bar = self
            .search
            .session()
            .map(|s| self.render_search_bar(s, window, cx));

        let focused = self.focus_handle.is_focused(window);
        let input_bar = self
            .frame_input_active()
            .then(|| self.render_input_bar(focused, cx));
        let completion_menu = self
            .frame_input_active()
            .then(|| self.render_completion_menu(cx))
            .flatten();
        let reverse_search_menu = self
            .frame_input_active()
            .then(|| self.render_reverse_search_menu(cx))
            .flatten();
        let (composer_docked, composer_over) = match self.render_composer(window, cx) {
            Some((el, true)) => (Some(el), None),
            Some((el, false)) => (None, Some(el)),
            None => (None, None),
        };
        let integration_notice = self.render_integration_notice(cx);
        let remote_completion_notice = self.render_remote_completion_notice(cx);
        let remote_upload_notice = self.render_remote_upload_notice(cx);
        // Measure actual bottom overlays instead of guessing composer/menu heights.
        let first_bottom =
            2 + usize::from(composer_docked.is_some()) + usize::from(search_bar.is_some());
        let completion_ix = first_bottom + usize::from(input_bar.is_some());
        let reverse_ix = completion_ix + usize::from(completion_menu.is_some());
        let composer_ix = reverse_ix
            + usize::from(reverse_search_menu.is_some())
            + usize::from(integration_notice.is_some())
            + usize::from(remote_completion_notice.is_some())
            + usize::from(remote_upload_notice.is_some());
        let obstructions = [
            input_bar.is_some().then_some(first_bottom),
            completion_menu.is_some().then_some(completion_ix),
            reverse_search_menu.is_some().then_some(reverse_ix),
            composer_over.is_some().then_some(composer_ix),
        ];
        let reading_obstruction = self.reading_obstruction.clone();
        let reading = self.selection_scroll.reading.is_some();

        let return_live = self.selection_scroll.reading.as_ref().map(|_| {
            let rows =
                self.frame.display_offset + usize::from(self.selection_scroll.fraction() > 0.);
            let label = t_fmt(L10nKey::TerminalReturnLive, &[("rows", &rows.to_string())]);
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(self.grid_slack.max(self.reading_obstruction.get()))
                .pb_2()
                .px_2()
                .flex()
                .justify_center()
                .child(
                    Button::new("terminal-return-live")
                        .label(label.clone())
                        .tooltip(label)
                        .max_w_full()
                        .min_w_0()
                        .occlude()
                        .secondary()
                        .small()
                        .rounded(ButtonRounded::Large)
                        .track_focus(&self.reading_focus)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.jump_to_prompt();
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        })),
                )
        });
        let has_selection = self.any_selection();
        let menu_view = cx.entity();
        let (pad_x, pad_y) = active_grid_padding(cx);
        let padding_bg = self.program_padding_background(cx);

        div()
            .when(reading, |surface| {
                surface.on_children_prepainted(move |bounds, window, _| {
                    let Some(grid) = bounds.first() else {
                        return;
                    };
                    let occupied = obstructions
                        .iter()
                        .flatten()
                        .filter_map(|ix| bounds.get(*ix))
                        .map(|bounds| {
                            (grid.bottom() - bounds.top()).clamp(px(0.), grid.size.height)
                        })
                        .max()
                        .unwrap_or(px(0.));
                    if reading_obstruction.replace(occupied) != occupied {
                        window.refresh();
                    }
                })
            })
            .id("terminal-surface")
            .test_support()
            // The surface, not the grid inside it, is what carries the role:
            // a11y focus is only ever reported for a `div` that tracks a focus
            // handle *and* has a node of its own, so a terminal with no role
            // here is a window whose focused element is the window.
            .role(gpui_kit::Role::MultilineTextInput)
            .track_focus(&self.focus_handle)
            .key_context(self.key_context(cx))
            .size_full()
            .relative()
            // A column so the composer docks under the grid and takes its rows
            // from it: the grid's laid-out height is what sizes the pty.
            .flex()
            .flex_col()
            .overflow_hidden()
            .px(px(pad_x))
            .py(px(pad_y))
            .when_some(padding_bg, |surface, bg| surface.bg(bg))
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                    if window.default_prevented() {
                        return;
                    }
                    window.focus(&this.focus_handle, cx);
                }),
            )
            // Latch the context-menu verdict for this click. gpui-component's
            // `ContextMenu` element owns the right mouse-down that opens the
            // popup and hands the builder no event to inspect, so the modifiers
            // have to be recorded here. That element wraps this one, so its
            // listener actually fires *before* this one — harmless, because it
            // only builds the menu from a `window.defer` callback that runs
            // once the whole mouse dispatch has unwound.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.links
                        .record_menu_permission(this.mouse_mode(), ev.modifiers.shift);
                }),
            )
            .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().drag_border.opacity(0.12)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.drop_files(paths, cx);
            }))
            .drag_over::<lyrel_ui_base::file_drag::RemotePathDrag>(|s, _, _, cx| {
                s.bg(cx.theme().drag_border.opacity(0.12))
            })
            .on_drop(cx.listener(
                |this, drag: &lyrel_ui_base::file_drag::RemotePathDrag, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.drop_remote_path(drag, cx);
                },
            ))
            .on_action(cx.listener(|this, _: &CopyText, _w, cx| {
                this.copy_contextual(false, cx);
            }))
            .on_action(cx.listener(|this, _: &CutText, _w, cx| {
                this.cut_contextual(cx);
            }))
            .on_action(cx.listener(|this, _: &PasteText, _w, cx| this.paste_from_clipboard(cx)))
            .on_action(cx.listener(|this, _: &AlternatePaste, _w, cx| this.alternate_paste(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _w, cx| this.select_all_contextual(cx)))
            .on_action(cx.listener(|this, _: &UndoEdit, _w, cx| this.undo_edit(false, cx)))
            .on_action(cx.listener(|this, _: &RedoEdit, _w, cx| this.undo_edit(true, cx)))
            .on_action(
                cx.listener(|this, _: &FindInTerminal, window, cx| this.open_search(window, cx)),
            )
            // Off macOS these two live on F3 and Shift+F3, which is also where
            // PSReadLine keeps CharacterSearch and readline users put their
            // own widgets. With no find bar open there is no next match to
            // step to, so the keystroke is given back the way `EditorSave`
            // gives back Ctrl+S — otherwise the action swallows the key and
            // the shell never sees it (#834).
            .on_action(cx.listener(|this, _: &FindNext, _w, cx| {
                if !this.search.is_open() {
                    cx.propagate();
                    return;
                }
                this.step_match(Direction::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _w, cx| {
                if !this.search.is_open() {
                    cx.propagate();
                    return;
                }
                this.step_match(Direction::Left, cx);
            }))
            .on_action(cx.listener(|this, _: &ClearScrollback, _w, cx| this.clear_scrollback(cx)))
            .on_action(cx.listener(|this, _: &OpenLinkUnderPointer, window, cx| {
                this.open_menu_link(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenLinkWithDefaultApp, window, cx| {
                this.open_menu_link_with_default_app(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealLinkUnderPointer, window, cx| {
                this.reveal_menu_link(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyLinkPathUnderPointer, _w, cx| {
                this.copy_menu_link_path(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenLinkInBrowser, window, cx| {
                this.open_menu_in_browser(
                    lyrel_ui_base::web_preview::WebOpenDestination::Browser,
                    window,
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &OpenLinkInSystemBrowser, window, cx| {
                    this.open_menu_in_browser(
                        lyrel_ui_base::web_preview::WebOpenDestination::SystemBrowser,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(cx.listener(|this, _: &OpenLinkInEditor, _w, cx| {
                this.open_menu_link_in_editor(cx);
            }))
            .on_action(cx.listener(|this, _: &CopyLinkUrlUnderPointer, _w, cx| {
                this.copy_menu_link_url(cx);
            }))
            .on_action(cx.listener(|this, _: &InsertNewline, _w, cx| {
                this.insert_newline_action(cx);
            }))
            .on_action(cx.listener(|this, _: &InsertNewlineFallback, _w, cx| {
                this.insert_newline_fallback_action(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleComposer, window, cx| {
                this.toggle_composer(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RunReverseSearchSelection, _w, cx| {
                this.run_reverse_search_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &SendTab, window, cx| {
                if this.selection_scroll.reading.is_some() && this.focus_handle.is_focused(window) {
                    window.focus(&this.reading_focus, cx);
                } else if this.reading_focus.is_focused(window) {
                    window.focus(&this.focus_handle, cx);
                } else if this.key_flags().reports_events() && !this.input_active() {
                    cx.propagate();
                } else {
                    this.tab_pressed(true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SendBackTab, window, cx| {
                if this.reading_focus.is_focused(window) {
                    window.focus(&this.focus_handle, cx);
                } else if this.key_flags().reports_events() && !this.input_active() {
                    cx.propagate();
                } else {
                    this.tab_pressed(false, cx);
                }
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(TerminalElement::new(entity))
                    .children(return_live),
            )
            .children(composer_docked)
            .child(self.render_scrollbar(pad_y))
            .children(search_bar)
            .children(input_bar)
            .children(completion_menu)
            .children(reverse_search_menu)
            .children(integration_notice)
            .children(remote_completion_notice)
            .children(remote_upload_notice)
            .children(composer_over)
            .context_menu(move |menu, window, cx| {
                menus::append_terminal_menu(&menu_view, menu, has_selection, window, cx)
            })
    }
}

//! Window composition: one mount per capability, with shared chrome and overlay ordering.
use super::*;

impl LyrelApp {
    fn render_remote_workspace_strip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let status = self.remote_status(cx)?;
        let machine = self.remote_machine_label(cx);
        let message = status.strip_message(&machine)?;
        // While an install runs, the strip is that install's progress: the
        // refusal it is answering is no longer the news, and the button that
        // started it would only start a second one.
        let installing = self.remote_strip_progress(cx);
        let action = installing
            .is_none()
            .then(|| self.remote_strip_action(&status, cx))
            .flatten();
        let theme = cx.theme();
        let message = match installing {
            Some(phase) => format!(
                "{machine} — {}",
                crate::ui::remote_workspace::install_phase_caption(phase)
            ),
            None => message,
        };
        let bar = crate::ui::remote_workspace::status_card(cx)
            .occlude()
            .shadow_md()
            .child(
                crate::ui::remote_workspace::status_row()
                    .child(gpui_kit::component::Icon::new(
                        gpui_kit::component::IconName::Globe,
                    ))
                    .child(
                        crate::ui::remote_workspace::status_message(message)
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.foreground),
                    )
                    .when_some(action, |this, (label, action)| {
                        use gpui_kit::component::Sizable as _;
                        use gpui_kit::component::button::ButtonVariants as _;
                        this.child(
                            gpui_kit::component::button::Button::new("remote-status-action")
                                .flex_shrink_0()
                                .label(label)
                                .primary()
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run_strip_action(action.clone(), window, cx);
                                })),
                        )
                    }),
            )
            .when_some(installing, |this, phase| {
                this.child(crate::ui::remote_workspace::install_progress_bar(phase, cx))
            });
        Some(
            div()
                .absolute()
                .top_2()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(bar)
                .into_any_element(),
        )
    }

    fn render_remote_input_notice(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let live = (!self.tabs.is_empty())
            .then(|| self.remote_status(cx).and_then(|s| s.input_notice()))
            .flatten()
            .map(|notice| {
                let accent = cx.theme().warning;
                let snapshot = crate::ui::notice::NoticeExitSnapshot {
                    accent,
                    headline: notice.to_string(),
                    detail: None,
                };
                let build_live = move |entrance_gen: u64, cx: &mut Context<Self>| {
                    crate::ui::notice::pill(
                        ("remote-input-notice", entrance_gen as usize),
                        accent,
                        cx,
                    )
                    .child(notice)
                    .into_any_element()
                };
                (snapshot, build_live)
            });
        // The pill only. `body_area` anchors it, together with whatever else
        // is floating down there — see `ui::notice`.
        self.remote_input_notice.render(
            "remote-input-notice-exit",
            "remote-input-notice-exiting",
            live,
            window,
            cx,
        )
    }
}

impl LyrelApp {
    /// 唯一工作区组合入口；终端、文档、面板与内容浮层在此各挂载一次。
    /// 窗口级提示仍由 render 挂载，后续全局状态栏应与本区域并列。
    fn render_work_area(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.hide_inactive_browser_surfaces(cx);
        // The deck's overlay covers the terminal column. Its +N control and
        // capacity budget live in that local frame, but the fan itself is
        // window-centred, so hand the deck the column's window rectangle
        // before it renders. The canvas measurement alone is deferred and
        // would leave the first open frame guessing at the wrong size.
        if let Some(area) = self.pane_area.get() {
            self.parked_deck.update(cx, |deck, cx| {
                deck.set_content_bounds(area, cx);
            });
        }
        self.sync_parked_deck(window, cx);
        // A recognized tiled or PiP pane drag reveals the parking target for
        // as long as it is in flight — the affordance has to be findable
        // before the pointer reaches it, and it must exist with no pane
        // parked. The same read locks the title-bar move hit region, so a
        // release or a press up there cannot start moving the window.
        let dragging_pane = self.dragged_parking_pane(cx).is_some();
        self.parked_deck.update(cx, |deck, cx| {
            deck.set_drop_target(dragging_pane, cx);
        });
        let tab_landing = self.tab_landing(window, cx);
        // Membership diff for the sidebar's row/disclosure motion, run even
        // when the panel is shut so a change that lands hidden stays landed.
        self.observe_sidebar_motion(cx);
        self.reconcile_panel_slides(cx);
        self.observe_document_motion(window, cx);
        if cx.reduce_motion() {
            self.mod_hint_fade_generation = None;
        }
        let left_slide = self.panel_slide(crate::ui::panel_slide::PanelBoundary::Left);
        let right_slide = self.panel_slide(crate::ui::panel_slide::PanelBoundary::Right);
        let doc_slide = self.document_boundary_slide();
        let boundary_sliding = left_slide.is_some() || right_slide.is_some();
        let left_seam_px = self.sample_panel_boundary_width(
            crate::ui::panel_slide::PanelBoundary::Left,
            left_slide,
            window,
            cx,
        );
        let right_seam_px = self.sample_panel_boundary_width(
            crate::ui::panel_slide::PanelBoundary::Right,
            right_slide,
            window,
            cx,
        );
        let doc_seam_px = self.sample_document_boundary_width(doc_slide, window, cx);
        self.title_bridge_note_slide_offset(doc_slide, doc_seam_px, window, cx);
        self.advance_title_bridge(window, cx);
        let sidebar = (self.sidebar_open(cx) || left_slide.is_some())
            .then(|| self.tab_sidebar(window, cx).into_any_element());
        let ssh_leaf = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx));
        let ssh_status = self.render_ssh_status_strip(ssh_leaf.as_ref(), window, cx);
        let body = match self.tabs.get(self.tabs.active_index()) {
            None => self.render_home(cx).into_any_element(),
            Some(active_tab) => {
                let maximized = self.maximized.as_ref().filter(|leaf| {
                    active_tab.pane.leaves().iter().any(|slot| {
                        slot.entity_id() == leaf.entity_id() && !active_tab.is_parked_slot(slot, cx)
                    })
                });
                let cfg = cx.global::<Config>();
                let header_visibility = cfg.pane_header_visibility;
                let density = cfg.pane_density;
                let fill_padding_with_program_colors = cfg.fill_padding_with_program_colors;
                let dim_inactive_panes = cfg.dim_inactive_panes;
                match maximized {
                    Some(leaf) => div()
                        .id("pane-presentations")
                        .test_support()
                        .size_full()
                        .relative()
                        .overflow_hidden()
                        .child(Pane::leaf(PaneSlot::Ready(leaf.clone())).render(
                            &crate::ui::pane::PaneChrome {
                                dim_inactive: false,
                                active_edge_highlight:
                                    crate::ui::pane::resolve_active_pane_edge_highlight(
                                        cx.global::<Config>(),
                                        cx.theme(),
                                    ),
                                app: cx.entity().downgrade(),
                                lifted: None,
                                drag: self.pane_drag.clone(),
                                header_visibility,
                                density,
                                fill_padding_with_program_colors,
                                revealed_header: self.revealed_pane_header,
                                focus_revealed_header: self.pending_focus_pane_header,
                                pending_handoffs: self.pending_handoffs.clone(),
                            },
                            window,
                            cx,
                        ))
                        .into_any_element(),
                    None => {
                        let several = active_tab.pane.leaves().len() > 1;
                        let chrome = crate::ui::pane::PaneChrome {
                            dim_inactive: several && dim_inactive_panes,
                            active_edge_highlight:
                                crate::ui::pane::resolve_active_pane_edge_highlight(
                                    cx.global::<Config>(),
                                    cx.theme(),
                                ),
                            app: cx.entity().downgrade(),
                            lifted: crate::ui::pane_drag::lifted(&self.pane_drag),
                            drag: self.pane_drag.clone(),
                            header_visibility,
                            density,
                            fill_padding_with_program_colors,
                            revealed_header: self.revealed_pane_header,
                            focus_revealed_header: self.pending_focus_pane_header,
                            pending_handoffs: self.pending_handoffs.clone(),
                        };
                        let panes = active_tab.render_panes(&chrome, window, cx);
                        let all_parked = active_tab.pip_slot(cx).is_none()
                            && active_tab.focus_target(cx).is_none()
                            && active_tab.scoped_presentation().map_or_else(
                                || !active_tab.presentation().parked().is_empty(),
                                |presentation| !presentation.parked().is_empty(),
                            );
                        div()
                            .size_full()
                            .relative()
                            .child(panes)
                            .when(all_parked, |body| {
                                body.child(
                                    div()
                                        .id("parked-empty")
                                        .test_support()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap_3()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t(L10nKey::ParkedEmpty))
                                        .child(
                                            gpui_kit::component::button::Button::new(
                                                "parked-new-pane",
                                            )
                                            .label(t(L10nKey::AppMenuSplitRight))
                                            .on_click(
                                                |_, window, cx| {
                                                    window.dispatch_action(Box::new(SplitRight), cx)
                                                },
                                            ),
                                        ),
                                )
                            })
                            .into_any_element()
                    }
                }
            }
        };

        let body_area = div()
            .flex_1()
            .relative()
            .overflow_hidden()
            .child(
                gpui_kit::canvas(
                    {
                        let area = self.pane_area.clone();
                        move |bounds, _window, _cx| area.set(Some(bounds))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(body)
            .when_some(self.pane_landing(window, cx), |this, el| this.child(el))
            .when_some(tab_landing, |this, el| this.child(el))
            .when_some(self.render_remote_workspace_strip(cx), |this, el| {
                this.child(el)
            })
            // Both of these used to anchor themselves at `bottom_4` and centre
            // themselves, as siblings here — so a remote workspace whose ssh
            // link had also dropped drew them one on top of the other. One
            // anchor now, and it stacks. The ssh strip goes last because it is
            // the one carrying buttons.
            .when_some(
                crate::ui::notice::anchor(
                    [self.render_remote_input_notice(window, cx), ssh_status]
                        .into_iter()
                        .flatten()
                        .collect(),
                    cx.global::<Config>().notification_position,
                ),
                |this, el| this.child(el),
            );

        // One decision for the whole document surface. Docked, exactly one of
        // the two surfaces is drawn — a column has one child, and two `flex_1`
        // siblings would split it and fight — so `overlay_top` stops ordering a
        // pair and starts choosing between them. Filling, nothing changes: both
        // are rendered, ordered by `overlay_top`, and the front one wins on
        // paint order as it always has.
        let document_dock_px = self.document_dock_px(window, cx);
        let document_chrome = crate::ui::document_column::DocumentChrome::Dock;
        let (overlays, document_column) = match document_dock_px {
            Some(w) => {
                let render_w = match doc_slide {
                    Some(active) if !active.anchor_left => doc_seam_px.max(1.),
                    _ => w,
                };
                (
                    Vec::new(),
                    self.render_document_column(render_w, document_chrome, window, cx),
                )
            }
            None if self.active_browser_detail().is_some() => (
                self.render_browser_document(
                    crate::ui::document_column::DocumentChrome::Fill,
                    window,
                    cx,
                )
                .into_iter()
                .collect(),
                None,
            ),
            None => {
                // The fill overlay covers the body area, so its width — not
                // the window's — is what the paired/single-column decision
                // reads.
                let body_width = self.document_body_px(window, cx);
                let diff_overlay = self.render_diff_overlay(
                    crate::ui::document_column::DocumentChrome::Fill,
                    body_width,
                    window,
                    cx,
                );
                let github_document = self.render_github_detail_document(
                    crate::ui::document_column::DocumentChrome::Fill,
                    window,
                    cx,
                );
                let code_overlay = self.render_code_overlay(
                    crate::ui::document_column::DocumentChrome::Fill,
                    window,
                    cx,
                );
                // Every open document surface paints, the stack's bottom
                // first — code, then the detail over it, then the patch over
                // the detail — and the raised surface, which may sit anywhere
                // in that stack, paints last and wins on paint order the way
                // overlay_top always has.
                let front = self.document_front();
                let mut pair: Vec<(OverlayTop, Option<gpui_kit::AnyElement>)> = vec![
                    (OverlayTop::Code, code_overlay),
                    (OverlayTop::Github, github_document),
                    (OverlayTop::Diff, diff_overlay),
                ];
                if let Some(ix) = front.and_then(|surface| {
                    pair.iter().position(|(candidate, _)| *candidate == surface)
                }) {
                    let raised = pair.remove(ix);
                    pair.push(raised);
                }
                (
                    pair.into_iter()
                        .filter_map(|(surface, el)| {
                            el.map(|el| self.wrap_document_stack_surface(surface, el, window, cx))
                        })
                        .collect::<Vec<gpui_kit::AnyElement>>(),
                    None,
                )
            }
        };

        let right_panel = match right_slide {
            Some(_) => Some(self.render_right_panel_for_slide(window, cx)),
            None => self.render_right_panel(window, cx),
        };
        let can_split = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.detail_pane(window, cx))
            .is_some();
        // Use the same fit for painting and sampling the metrics capsule.
        let chrome_fit = self.titlebar_chrome_fit(window, cx);
        let top_chrome = WindowChrome::new(
            self.left_panel_open(cx),
            self.right_panel_open(cx),
            can_split,
            self.new_tab_button("titlebar-add", cx),
            self.render_park_entry(window, cx),
            self.render_titlebar_metrics(window, cx, chrome_fit),
            dragging_pane,
            cx,
            |command| {
                cx.listener(move |this, _, window, cx| match command {
                    ChromeCommand::ToggleLeftPanel => {
                        this.toggle_left_panel(cx);
                        this.focus_previous_content(window, cx);
                    }
                    ChromeCommand::ToggleSearch => match this.search.is_open() {
                        true => this.close_search(window, cx),
                        false => this.open_search_with_trigger(
                            SearchTab::All,
                            "",
                            crate::ui::search::SearchTrigger::TopBarPointer,
                            window,
                            cx,
                        ),
                    },
                    ChromeCommand::Split(axis) => this.split(axis, window, cx),
                    ChromeCommand::ToggleRightPanel => {
                        this.toggle_right_panel(cx);
                        this.focus_previous_content(window, cx);
                    }
                })
            },
        )
        .render(window, cx);
        let body_width = self.document_body_px(window, cx).max(0.);
        let (terminal_overlays, slide_overlays) = if doc_slide.is_some() {
            (Vec::new(), overlays)
        } else {
            (overlays, Vec::new())
        };
        let terminal_column = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .child(body_area)
            .children(terminal_overlays)
            .child(div().absolute().inset_0().child(self.parked_deck.clone()));
        let workspace_body = if let Some(active_doc_slide) = doc_slide {
            // While a document boundary slide is in flight, lay out the
            // terminal at its final width on frame 1 (at most 1 PTY resize)
            // and glide only the right-anchored visual seam clip.
            let settled_dock_w = document_dock_px.unwrap_or(0.);
            let anchor_left = active_doc_slide.anchor_left;
            let inner_doc = if let Some(column) = document_column {
                if anchor_left {
                    Some(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(px(settled_dock_w))
                            .child(column)
                            .into_any_element(),
                    )
                } else {
                    Some(div().size_full().child(column).into_any_element())
                }
            } else if !slide_overlays.is_empty() {
                if anchor_left {
                    Some(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(px(body_width))
                            .children(slide_overlays)
                            .into_any_element(),
                    )
                } else {
                    Some(
                        div()
                            .size_full()
                            .relative()
                            .children(slide_overlays)
                            .into_any_element(),
                    )
                }
            } else {
                None
            };
            let seam_clip = div()
                .id("document-boundary-slide")
                .test_support()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "document-boundary-slide".into())
                })
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .overflow_hidden()
                .w(px(doc_seam_px))
                .bg(crate::ui::theme::workspace_surface_color(cx))
                .when(doc_seam_px > 0.5 && doc_seam_px < body_width - 0.5, |el| {
                    el.border_l_1().border_color(cx.theme().sidebar_border)
                })
                .children(inner_doc);
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .relative()
                .flex()
                .flex_row()
                .child(terminal_column)
                .when(settled_dock_w > 0., |this| {
                    this.child(div().flex_none().w(px(settled_dock_w)).h_full())
                })
                .child(seam_clip)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .flex()
                .flex_row()
                .child(terminal_column)
                .when_some(document_column, |this, column| this.child(column))
                .into_any_element()
        };
        let bottom_row = if boundary_sliding {
            // A boundary slide pins the content at its final width — the width
            // the PTY was told on the toggle frame — and paints each panel as
            // an edge-anchored clip whose width is the travelling seam.
            let left_final = self.sidebar_final_px(window, cx);
            let right_final = self.right_panel_final_px(window, cx);
            let content_w =
                (window.viewport_size().width.as_f32() - left_final - right_final).max(0.);
            let content = div()
                .flex_none()
                .min_h_0()
                .h_full()
                .ml(px(left_final))
                .w(px(content_w))
                .flex()
                .flex_row()
                .child(workspace_body);
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .relative()
                .child(content)
                .when_some(sidebar, |this, sidebar| {
                    this.child(self.render_left_boundary(
                        left_slide,
                        left_seam_px,
                        sidebar,
                        window,
                        cx,
                    ))
                })
                .when_some(right_panel, |this, panel| {
                    this.child(self.render_right_boundary(
                        right_slide,
                        right_seam_px,
                        panel,
                        window,
                        cx,
                    ))
                })
        } else {
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_row()
                .when_some(sidebar, |this, sidebar| this.child(sidebar))
                .child(workspace_body)
                .when_some(right_panel, |this, panel| this.child(panel))
        };
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            // Keyboard capture follows focus ancestry, unlike the mouse capture
            // canvas: it must enclose both terminal and handle focus targets.
            .capture_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && (crate::ui::pane_drag::lifted(&this.pane_drag).is_some()
                            || this.reorder.borrow().is_some()
                            || this
                                .tabs
                                .get(this.tabs.active_index())
                                .is_some_and(|tab| tab.pip_interaction.has_gesture()))
                    {
                        // Escape cancels whichever drag is in flight — a pane
                        // hunting a landing or a terminal tab hunting a new
                        // order — and leaves nothing of it behind to land late.
                        this.cancel_pane_drag(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(top_chrome)
            .child(self.pane_drag_capture(cx))
            .child(bottom_row)
            .into_any_element()
    }
}

impl LyrelApp {
    /// The centered title-bar Park entry: the active tab's parked count, with
    /// the deck's downward fan as its surface. Hovering opens the fan without
    /// taking the keyboard; clicking focuses the deck for keyboard
    /// navigation; Escape hands focus back to whatever was focused before.
    /// `None` where there is no terminal tab to park panes in.
    fn render_park_entry(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(gpui_kit::AnyElement, f32)> {
        if self.tabs.is_empty() {
            return None;
        }
        use gpui_kit::component::button::ButtonVariants as _;
        let count = self.parked_deck.read(cx).parked_count();
        let width = crate::ui::window_chrome::PARK_ENTRY_W * (window.rem_size().as_f32() / 16.);
        let count_label = count.to_string();
        let badge = t_fmt(L10nKey::ParkedEntryCount, &[("count", &count_label)]);
        let entry = gpui_kit::component::button::Button::new("titlebar-park")
            .custom(crate::ui::window_chrome::chrome_tile_variant(cx))
            .h(gpui_kit::rems(2.))
            .w(px(width))
            .gap(gpui_kit::rems(6. / 16.))
            .items_center()
            .justify_center()
            .rounded_lg()
            .icon(
                gpui_kit::component::Icon::empty()
                    .path("icons/park.svg")
                    .size_4(),
            )
            .label(count_label)
            .when(count == 0, |entry| entry.tooltip(badge.clone()))
            .accessibility_label(badge)
            .when(count != 0, |entry| {
                entry.on_hover(cx.listener(|this, over: &bool, window, cx| {
                    this.parked_deck.update(cx, |deck, cx| {
                        if *over {
                            deck.show_for_pointer(cx);
                        } else {
                            deck.hide_for_pointer(window, cx);
                        }
                    });
                }))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.parked_deck
                    .update(cx, |deck, cx| deck.focus(None, window, cx));
            }));
        let entry = div()
            .relative()
            .w(px(width))
            .h(gpui_kit::rems(2.))
            .child(
                gpui_kit::canvas(
                    {
                        let cell = self.pane_ghost.park_entry_bounds_cell();
                        move |bounds, _window, _cx| cell.set(Some(bounds))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(entry)
            .into_any_element();
        Some((entry, width))
    }
}

impl LyrelApp {
    pub(super) fn render_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        #[cfg(test)]
        render_probe::record();
        let prof = crate::ui::perf::enabled().then(std::time::Instant::now);
        // Every window's root is this view, so setting the rem here is what
        // makes `ui_font_size` reach the whole interface — the rem ladder
        // (`text_sm`, `text_xs`, `rems(..)`) resolves against it, and the
        // terminal grid, sized in absolute px from `font_size`, does not move.
        window.set_rem_size(px(cx.global::<Config>().ui_font_size));
        self.claim_pending_tab(window, cx);
        self.claim_notification_source(window, cx);
        // Before anything asks where a tab is drawn: a tab that walked into a
        // pinned folder since the last frame is filed there on this one.
        self.settle_sidebar_groups(cx);
        self.tabs.touch_active();
        self.declare_displayed_panes(cx);
        self.acknowledge_viewed_program(window, cx);
        self.scm_sync_watchers(window, cx);
        self.editor_sync(window, cx);
        // Keeps looking for new listening ports on the pane in front, panel
        // open or not — a port that appears while the panel is shut is exactly
        // the one worth forwarding unasked.
        self.sync_port_watch(window, cx);
        // Keeps the Session History tool bound to the context pane's host and
        // directory while that tool is open.
        self.sync_session_history(window, cx);
        // Keeps one shared sampler alive for the title bar and the monitor.
        self.sync_host_metrics(window, cx);
        // Keeps the Lyrel component-usage sampler alive only while the
        // monitor's resource section is on screen.
        self.sync_lyrel_usage(window, cx);
        self.sync_host_procs(window, cx);
        self.sync_host_disk(window, cx);
        let lifted = crate::ui::pane_drag::lifted(&self.pane_drag).is_some();
        if (!window.is_window_active()
            || (lifted && (!cx.has_active_drag() || self.dragged_parking_pane(cx).is_none())))
            && (lifted
                || self
                    .tabs
                    .get(self.tabs.active_index())
                    .is_some_and(|tab| tab.pip_interaction.has_gesture()))
        {
            self.cancel_pane_drag(window, cx);
        }
        if cx.has_active_drag() {
            crate::ui::reorder::clear_pending(&self.reorder);
            crate::ui::pane_drag::clear_landing(&self.pane_drag);
        } else {
            // Taken first either way: this is what ends the drag, and the merge
            // below must not find the tab it just moved still in the air.
            let landed = crate::ui::reorder::take_landed(&self.reorder);
            if let Some((tab, zone)) = self.tab_merge.take() {
                self.merge_tab(tab, zone, window, cx);
            } else if let Some((tab, target)) = landed.regroup {
                // A drop into another group outranks the reordering the drag
                // did on its way out of the one it came from. The pointer
                // left that group; the shuffle it caused before leaving is
                // not what was being asked for.
                self.regroup_tab(tab, target, cx);
            } else if let Some(key) = landed.pin {
                // The same for a header let go above the divider: it was
                // carried there to be pinned, not to be reordered on the way.
                self.pin_auto_group(key, cx);
            } else if let Some(order) = landed.order {
                match landed.surface {
                    Some(crate::ui::reorder::Surface::PinnedGroups) => {
                        self.apply_pinned_order(&order, cx)
                    }
                    _ => self.apply_tab_order(&order, cx),
                }
            }
        }
        // Windows has no closed-hand cursor and gpui answers `ClosedHand` with
        // the plain arrow there, which would drop the grip's pointing hand the
        // instant the drag it advertised began.
        let held = if cfg!(target_os = "windows") {
            gpui_kit::CursorStyle::PointingHand
        } else {
            gpui_kit::CursorStyle::ClosedHand
        };
        if (self.reorder.borrow().is_some() || self.pane_drag.borrow().is_some())
            && cx.active_drag_cursor_style() != Some(held)
        {
            cx.set_active_drag_cursor_style(held, window);
        }
        let detach_caret = self.detach_caret(window, cx);
        let main_layout = self.render_work_area(window, cx);
        let status_bar = self.render_status_bar(window, cx);
        // Ordinary toasts sit at the content area's lower-right edge while a
        // web page is visible: clear of the WebView and above the global
        // status bar. This never hides the page (#403).
        self.apply_toast_clearance(window, cx);

        let window_bg = crate::ui::theme::workspace_background(cx);
        let bg_image = window_background_image_layer(cx);
        let settings_bg = crate::ui::theme::overlay_background(cx);

        let settings_overlay =
            (self.settings.is_some() && self.settings_window.is_none()).then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    // Opaque on purpose: the settings panel must never let the
                    // workspace translucency (window opacity / backdrop material)
                    // show through, even at window edges during a resize. The
                    // preset's gradient fill is preserved, just with alpha 1;
                    // `render_settings` repaints the theme image over it.
                    .bg(settings_bg)
                    .child(self.settings.as_ref().unwrap().clone())
            });

        let root = div()
            .id("lyrel-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(window_bg)
            .text_color(cx.theme().foreground)
            .capture_any_mouse_down(|_, window, _| {
                crate::ui::surface_coordinator::reclaim_native_window_focus(window);
            })
            .capture_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, _window, cx| {
                    if event.keystroke.key == "escape"
                        && let Some(tab_id) = this.active_browser_detail().map(str::to_string)
                        && this
                            .right_panel
                            .web_pages
                            .get(&tab_id)
                            .is_some_and(|page| page.picker_active)
                    {
                        this.browser_cancel_element_picker(&tab_id, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .when(self.workspace_input.is_some(), |root| {
                root.capture_key_down(cx.listener(Self::capture_workspace_key_down))
                    .capture_key_up(cx.listener(Self::capture_workspace_key_up))
                    .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                        this.workspace_input = None;
                    }))
            });
        let root = Self::bind_window_actions(root, cx);
        let root = root
            .children(bg_image)
            .child(
                div()
                    .id("workbench-content")
                    .test_support()
                    .flex()
                    .flex_col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(main_layout)
                    .when_some(detach_caret, |this, caret| this.child(caret))
                    .children(self.render_pane_ghost_layer(window, cx))
                    .when_some(self.render_title_bridge_layer(window, cx), |this, el| {
                        this.child(el)
                    })
                    .when_some(settings_overlay, |this, overlay| this.child(overlay))
                    .when_some(self.render_worktree_prompt_overlay(cx), |this, el| {
                        this.child(el)
                    })
                    .when_some(
                        self.render_worktree_removal_overlay(window, cx),
                        |this, el| this.child(el),
                    )
                    .when_some(self.render_ssh_prompt_overlay(window, cx), |this, el| {
                        this.child(el)
                    })
                    .children(self.render_switcher(window, cx))
                    .when_some(self.search.view(), |this, search| this.child(search))
                    .when_some(self.render_remote_dir_browser_overlay(cx), |this, el| {
                        this.child(el)
                    }),
            )
            .child(status_bar);
        let root = Self::with_editor_text_commands(root, cx);

        if let Some(start) = prof {
            crate::ui::perf::record("window", start.elapsed());
        }
        root
    }
}

// The output gate: a pane repaints on PTY output only while it is on screen.
// `LyrelApp::render` declares the active tab's panes displayed each frame and
// everything else hidden; a pane nobody has declared — or whose id nobody
// registered — must err toward displayed, because the failure direction that
// matters is a visible pane that stops repainting.
#[cfg(test)]
mod displayed_gpui_tests {
    use gpui_kit::TestAppContext;

    use crate::ui::app::test_window::harness_with_tabs;
    use lyrel_terminal::lifecycle::{declare_displayed, displayed_for_test};
    use lyrel_terminal::view::quiet_test_pane;

    fn pane_id(app: &super::LyrelApp, tab: usize) -> gpui_kit::EntityId {
        app.tabs[tab]
            .pane
            .first_leaf()
            .expect("tab has a pane")
            .entity_id()
    }

    #[gpui_kit::test]
    fn the_output_gate_follows_the_active_tab(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update_in(&mut vcx, |app, window, cx| {
            let (front, back) = (pane_id(app, 0), pane_id(app, 1));

            app.declare_displayed_panes(cx);
            assert_eq!(
                displayed_for_test(cx, front),
                Some(true),
                "the active tab's pane repaints on output"
            );
            assert_eq!(
                displayed_for_test(cx, back),
                Some(false),
                "a background tab's pane stays out of the frame loop"
            );

            app.activate(1, window, cx);
            app.declare_displayed_panes(cx);
            assert_eq!(displayed_for_test(cx, front), Some(false));
            assert_eq!(
                displayed_for_test(cx, back),
                Some(true),
                "switching tabs hands the frame loop to the new tab"
            );
        });
    }

    #[gpui_kit::test]
    fn a_pane_nobody_declared_counts_as_displayed(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let _orphan = app.update_in(&mut vcx, |app, window, cx| {
            // A pane that exists but sits in no tab — the shape of every
            // "path that never declares": it registers as displayed and a
            // declaration pass over the app's own tabs leaves it alone.
            let (view, stream) = quiet_test_pane(99, window, cx);
            let orphan = view.entity_id();
            assert_eq!(
                displayed_for_test(cx, orphan),
                Some(true),
                "a fresh pane defaults to displayed"
            );

            app.declare_displayed_panes(cx);
            assert_eq!(
                displayed_for_test(cx, orphan),
                Some(true),
                "declaring only speaks about panes the app holds"
            );

            // An id nobody registered is declared into the void, not
            // inserted: the registry only ever holds live panes' flags.
            let ghost = gpui_kit::EntityId::from(u64::MAX);
            declare_displayed(cx, [(ghost, false)]);
            assert_eq!(displayed_for_test(cx, ghost), None);

            (view, stream)
        });
    }

    #[gpui_kit::test]
    fn a_released_pane_leaves_the_registry(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let back = app.update_in(&mut vcx, |app, _window, _cx| {
            let back = pane_id(app, 1);
            app.tabs.remove(1);
            back
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(
                displayed_for_test(cx, back),
                None,
                "a closed pane's flag does not outlive it"
            );
        });
    }
}

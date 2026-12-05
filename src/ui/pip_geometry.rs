use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    tooltip::Tooltip,
};
use gpui_kit::{
    App, Bounds, EntityId, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    TestSupportExt as _, WeakEntity, Window, canvas, div, point, prelude::*, px, size,
};
use lyrel_core::core::machine::{PipGeometry, TabId};

use crate::ui::app::LyrelApp;
use crate::ui::pane::{Pane, PaneChrome, PaneSlot};
use lyrel_ui_base::i18n::{L10nKey, t};

/// Only the committed intent belongs to the daemon. Capture, measurements and
/// in-progress movement stay with this tab's client and never enter a snapshot.
#[derive(Default)]
pub(crate) struct PipInteraction {
    viewport: Cell<Option<Bounds<Pixels>>>,
    gesture: Cell<Option<Gesture>>,
}

impl PipInteraction {
    pub(crate) fn cancel(&self) {
        self.gesture.set(None);
    }

    pub(crate) fn dragged_pane(&self) -> Option<EntityId> {
        self.gesture
            .get()
            .filter(|gesture| !gesture.resize && gesture.dragged)
            .map(|gesture| gesture.pane)
    }

    pub(crate) fn has_gesture(&self) -> bool {
        self.gesture.get().is_some()
    }
}

#[derive(Clone, Copy)]
struct Gesture {
    pane: EntityId,
    start: Point<Pixels>,
    initial: Bounds<Pixels>,
    geometry: PipGeometry,
    resize: bool,
    dragged: bool,
}

pub(crate) fn resolve(intent: PipGeometry, viewport: Bounds<Pixels>, rem: f32) -> Bounds<Pixels> {
    // Reserve the entire shadow and the handle inside the content viewport.
    let inset = (rem * 2.)
        .min(viewport.size.width.as_f32() / 4.)
        .min(viewport.size.height.as_f32() / 4.);
    let width = (viewport.size.width.as_f32() - inset * 2.).max(1.);
    let height = (viewport.size.height.as_f32() - inset * 2.).max(1.);
    let w = (width * intent.width()).clamp((20. * rem).min(width), width);
    let h = (height * intent.height()).clamp((12. * rem).min(height), height);
    Bounds::new(
        viewport.origin
            + point(
                px(inset + (width - w) * intent.x()),
                px(inset + (height - h) * intent.y()),
            ),
        size(px(w), px(h)),
    )
}

fn changed(gesture: Gesture, at: Point<Pixels>, viewport: Bounds<Pixels>, rem: f32) -> PipGeometry {
    let delta = at - gesture.start;
    let mut bounds = gesture.initial;
    if gesture.resize {
        bounds.size.width += delta.x;
        bounds.size.height += delta.y;
    } else {
        bounds.origin += delta;
    }
    let inset = (rem * 2.)
        .min(viewport.size.width.as_f32() / 4.)
        .min(viewport.size.height.as_f32() / 4.);
    let width = (viewport.size.width.as_f32() - inset * 2.).max(1.);
    let height = (viewport.size.height.as_f32() - inset * 2.).max(1.);
    let w = bounds
        .size
        .width
        .as_f32()
        .clamp((20. * rem).min(width), width);
    let h = bounds
        .size
        .height
        .as_f32()
        .clamp((12. * rem).min(height), height);
    let x = ((bounds.origin.x - viewport.origin.x).as_f32() - inset) / (width - w).max(1.);
    let y = ((bounds.origin.y - viewport.origin.y).as_f32() - inset) / (height - h).max(1.);
    PipGeometry::new(x.clamp(0., 1.), y.clamp(0., 1.), w / width, h / height).unwrap_or_default()
}

fn control_focus(
    pane: EntityId,
    resize: bool,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::FocusHandle {
    window
        .use_keyed_state(
            (
                if resize {
                    "pip-resize-focus"
                } else {
                    "pip-move-focus"
                },
                pane.as_u64() as usize,
            ),
            cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        )
        .read(cx)
        .clone()
}

pub(crate) fn commit(
    app: &WeakEntity<LyrelApp>,
    tab_id: TabId,
    pane: EntityId,
    geometry: PipGeometry,
    cx: &mut App,
) {
    let _ = app.update(cx, |app, cx| {
        let Some(tab) = app.tabs.iter_mut().find(|tab| tab.id() == tab_id) else {
            return;
        };
        let changed = tab.commit_pip_geometry(pane, geometry, cx);
        if changed {
            app.save_session(cx);
            cx.notify();
        }
    });
}

pub(crate) fn render(
    slot: PaneSlot,
    tab_id: TabId,
    intent: Option<PipGeometry>,
    state: Rc<PipInteraction>,
    chrome: &PaneChrome,
    _window: &mut Window,
    _cx: &mut App,
) -> gpui_kit::AnyElement {
    PipViewport {
        slot,
        tab_id,
        intent,
        state,
        chrome: PaneChrome {
            dim_inactive: false,
            active_edge_highlight: None,
            app: chrome.app.clone(),
            lifted: None,
            drag: chrome.drag.clone(),
            header_visibility: chrome.header_visibility,
            density: chrome.density,
            fill_padding_with_program_colors: chrome.fill_padding_with_program_colors,
            revealed_header: chrome.revealed_header,
            focus_revealed_header: chrome.focus_revealed_header,
            pending_handoffs: chrome.pending_handoffs.clone(),
        },
    }
    .into_any_element()
}

/// Resolve against this frame's actual viewport before laying out the terminal.
/// A cached previous-frame size would briefly resize the PTY against stale
/// sidebar/window bounds and clip the shadow on the first frame after resize.
struct PipViewport {
    slot: PaneSlot,
    tab_id: TabId,
    intent: Option<PipGeometry>,
    state: Rc<PipInteraction>,
    chrome: PaneChrome,
}

impl gpui_kit::Element for PipViewport {
    type RequestLayoutState = gpui_kit::AnyElement;
    type PrepaintState = gpui_kit::AnyElement;

    fn id(&self) -> Option<gpui_kit::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, Self::RequestLayoutState) {
        let mut container = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element();
        let layout = container.request_layout(window, cx);
        (layout, container)
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.state.viewport.set(Some(bounds));
        let mut content = render_in_viewport(self, bounds, window, cx);
        content.prepaint_as_root(
            bounds.origin,
            size(
                gpui_kit::AvailableSpace::Definite(bounds.size.width),
                gpui_kit::AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        content
    }

    fn paint(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        content: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        content.paint(window, cx);
    }
}

fn render_in_viewport(
    pip: &PipViewport,
    viewport: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let PipViewport {
        slot,
        tab_id,
        intent,
        state,
        chrome,
    } = pip;
    let tab_id = *tab_id;
    let id = slot.entity_id();
    if !window.is_window_active()
        || state
            .gesture
            .get()
            .is_some_and(|gesture| gesture.pane != id)
    {
        state.cancel();
    }
    let app = chrome.app.clone();
    let rem = window.rem_size().as_f32();
    let intent = state
        .gesture
        .get()
        .map(|g| g.geometry)
        .or(*intent)
        .filter(|g| g.is_valid())
        .unwrap_or_default();
    let resolved = resolve(intent, viewport, rem);
    let local = resolved.origin - viewport.origin;
    let move_focus = control_focus(id, false, window, cx);
    let resize_focus = control_focus(id, true, window, cx);
    let measurement = canvas(|_, _, _| (), {
        let state = state.clone();
        let app = app.clone();
        let move_focus = move_focus.clone();
        let resize_focus = resize_focus.clone();
        move |_, _, window, _| {
            window.on_mouse_event({
                let state = state.clone();
                move |event: &MouseMoveEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let Some(mut gesture) = state.gesture.get() else {
                        return;
                    };
                    if event.pressed_button != Some(MouseButton::Left) {
                        state.gesture.set(None);
                        window.refresh();
                        return;
                    }
                    let Some(viewport) = state.viewport.get() else {
                        return;
                    };
                    let delta = event.position - gesture.start;
                    gesture.dragged |= delta.x.abs().max(delta.y.abs()) >= window.rem_size() / 4.;
                    gesture.geometry = changed(
                        gesture,
                        event.position,
                        viewport,
                        window.rem_size().as_f32(),
                    );
                    state.gesture.set(Some(gesture));
                    window.refresh();
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event({
                let state = state.clone();
                let app = app.clone();
                let move_focus = move_focus.clone();
                let resize_focus = resize_focus.clone();
                move |event: &MouseUpEvent, phase, window, cx| {
                    if !phase.capture() || event.button != MouseButton::Left {
                        return;
                    }
                    if let Some(gesture) = state.gesture.take() {
                        let geometry = state
                            .viewport
                            .get()
                            .map(|viewport| {
                                changed(
                                    gesture,
                                    event.position,
                                    viewport,
                                    window.rem_size().as_f32(),
                                )
                            })
                            .unwrap_or(gesture.geometry);
                        commit(&app, tab_id, id, geometry, cx);
                        if !gesture.dragged {
                            window.focus(
                                if gesture.resize {
                                    &resize_focus
                                } else {
                                    &move_focus
                                },
                                cx,
                            );
                        }
                        window.refresh();
                        cx.stop_propagation();
                    }
                }
            });
        }
    })
    .absolute()
    .size_full();
    let terminal_chrome = PaneChrome {
        dim_inactive: false,
        active_edge_highlight: None,
        app: app.clone(),
        lifted: None,
        drag: chrome.drag.clone(),
        header_visibility: chrome.header_visibility,
        density: chrome.density,
        fill_padding_with_program_colors: chrome.fill_padding_with_program_colors,
        revealed_header: chrome.revealed_header,
        focus_revealed_header: chrome.focus_revealed_header,
        pending_handoffs: chrome.pending_handoffs.clone(),
    };
    let clearance = (rem * 2.)
        .min(viewport.size.width.as_f32() / 4.)
        .min(viewport.size.height.as_f32() / 4.);
    let shadow = if cx.theme().shadow {
        vec![
            gpui_kit::BoxShadow::new(
                px(0.),
                px(clearance * 0.125),
                cx.theme().transparent.alpha(0.18),
            )
            .blur_radius(px(clearance * 0.5)),
        ]
    } else {
        Vec::new()
    };
    let title: gpui_kit::SharedString = match slot {
        PaneSlot::Ready(view) => view.read(cx).title.clone().into(),
        PaneSlot::Connecting(view) => view.read(cx).title(),
        PaneSlot::Next(_) => "Terminal".into(),
    };
    let mut header = div()
        .id(("pip-header", id.as_u64() as usize))
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .h(gpui_kit::rems(26. / 16.))
        .pr_1()
        .gap_1()
        .border_b(crate::ui::theme::hairline(window))
        .border_color(cx.theme().border)
        .text_color(cx.theme().muted_foreground)
        .text_size(gpui_kit::rems(11. / 16.));
    let mut resize_handle = None;
    let mut shell = div()
        .id(("pane-pip", id.as_u64() as usize))
        .test_support()
        .role(gpui_kit::Role::Group)
        .aria_label(t(L10nKey::PanePipTitle))
        .absolute()
        .left(local.x)
        .top(local.y)
        .w(resolved.size.width)
        .h(resolved.size.height)
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .shadow(shadow)
        .overflow_hidden()
        .occlude()
        .flex()
        .flex_col();
    for resize in [false, true] {
        let focus = if resize {
            resize_focus.clone()
        } else {
            move_focus.clone()
        };
        let name = if resize {
            L10nKey::PanePipResize
        } else {
            L10nKey::PanePipMove
        };
        let handle = div()
            .id((
                if resize { "pip-resize" } else { "pip-move" },
                id.as_u64() as usize,
            ))
            .test_support()
            .role(gpui_kit::Role::Button)
            .aria_label(t(name))
            .track_focus(&focus)
            .when(resize, |d| d.absolute().bg(cx.theme().muted))
            .text_color(cx.theme().muted_foreground)
            .hover(|s| s.bg(cx.theme().secondary))
            .focus_visible(|s| s.border_1().border_color(cx.theme().primary))
            .tooltip(move |window, cx| Tooltip::new(t(name)).build(window, cx))
            .cursor(if resize {
                gpui_kit::CursorStyle::ResizeUpLeftDownRight
            } else {
                gpui_kit::CursorStyle::OpenHand
            })
            .when(resize, |d| {
                d.right_0().bottom_0().size(gpui_kit::rems(1.5)).child("◢")
            })
            .when(!resize, |d| {
                d.flex_1()
                    .min_w_0()
                    .h_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(("pip-title", id.as_u64() as usize))
                            .test_support()
                            .role(gpui_kit::Role::Label)
                            .aria_label(title.clone())
                            .min_w_0()
                            .truncate()
                            .tooltip({
                                let title = title.clone();
                                move |window, cx| Tooltip::new(title.clone()).build(window, cx)
                            })
                            .child(title.clone()),
                    )
            })
            .on_a11y_action(gpui_kit::AccessibleAction::Click, {
                let focus = focus.clone();
                move |_, window, cx| window.focus(&focus, cx)
            })
            .on_mouse_down(MouseButton::Left, {
                let state = state.clone();
                move |event, window, cx| {
                    let Some(viewport) = state.viewport.get() else {
                        return;
                    };
                    state.gesture.set(Some(Gesture {
                        pane: id,
                        start: event.position,
                        initial: resolve(intent, viewport, window.rem_size().as_f32()),
                        geometry: intent,
                        resize,
                        dragged: false,
                    }));
                    window.refresh();
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .on_key_down({
                let state = state.clone();
                let app = app.clone();
                let slot = slot.clone();
                move |event: &KeyDownEvent, window, cx| {
                    let step = window.rem_size();
                    let delta = match event.keystroke.key.as_str() {
                        "left" => point(-step, px(0.)),
                        "right" => point(step, px(0.)),
                        "up" => point(px(0.), -step),
                        "down" => point(px(0.), step),
                        "escape" | "enter" => {
                            state.cancel();
                            window.focus(&slot.focus_handle(cx), cx);
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    let Some(viewport) = state.viewport.get() else {
                        return;
                    };
                    let bounds = resolve(intent, viewport, step.as_f32());
                    let geometry = changed(
                        Gesture {
                            pane: id,
                            start: point(px(0.), px(0.)),
                            initial: bounds,
                            geometry: intent,
                            resize,
                            dragged: false,
                        },
                        delta,
                        viewport,
                        step.as_f32(),
                    );
                    commit(&app, tab_id, id, geometry, cx);
                    cx.stop_propagation();
                }
            });
        if resize {
            resize_handle = Some(handle.into_any_element());
        } else {
            header = header.child(handle);
        }
    }
    for (key, name, glyph, park) in [
        ("pip-park", L10nKey::PanePark, "▁", true),
        ("pip-dock", L10nKey::PaneRestorePip, "◫", false),
    ] {
        header = header.child(
            Button::new((key, id.as_u64() as usize))
                .ghost()
                .xsmall()
                .flex_none()
                .size(gpui_kit::rems(1.25))
                .p_0()
                .accessibility_label(t(name))
                .tooltip(t(name))
                .child(glyph)
                .on_click({
                    let app = app.clone();
                    move |_, window, cx| {
                        let _ = app.update(cx, |app, cx| {
                            // Buttons act on this rendered PiP, never a stale terminal focus.
                            if !app.tabs.get(app.tabs.active_index()).is_some_and(|tab| {
                                tab.id() == tab_id
                                    && tab.pip_slot(cx).is_some_and(|pip| pip.entity_id() == id)
                            }) {
                                return;
                            }
                            if park {
                                app.park_pane(id, window, cx);
                            } else {
                                app.restore_pane_pip(window, cx);
                            }
                        });
                        cx.stop_propagation();
                    }
                }),
        );
    }
    shell = shell
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(Pane::leaf(slot.clone()).render(&terminal_chrome, window, cx)),
        )
        .children(resize_handle);
    div()
        .relative()
        .size_full()
        .child(measurement)
        .child(shell)
        .into_any_element()
}

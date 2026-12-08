//! 窗口级 48px 集成标题栏与常驻六按钮（严格对齐 main 基线视觉与交互）。

use std::sync::Arc;

use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, TitleBar, h_flex,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Axis, ClickEvent, Hsla, MouseButton, Pixels, Point, SharedString,
    TestSupportExt as _, Window, div, img, point, prelude::*, px, rems,
};

use lyrel_ui_base::actions::{
    SplitDown, SplitRight, ToggleLeftPanel, TogglePalette, ToggleRightPanel,
};
use lyrel_ui_base::i18n::{L10nKey, t};

pub(crate) const TITLE_BAR_HEIGHT: f32 = 48.;
pub(crate) const TITLE_BAR_BORDER: f32 = 1.;
const TITLE_STRIP_CENTRE: f32 = (TITLE_BAR_HEIGHT - TITLE_BAR_BORDER) / 2.;
const TRAFFIC_LIGHT_BUTTON_H: f32 = 14.;
const TRAFFIC_LIGHT_INSET: f32 = TITLE_STRIP_CENTRE - TRAFFIC_LIGHT_BUTTON_H / 2.;
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_W: f32 = 54.;
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_LEAD: f32 = TRAFFIC_LIGHT_INSET + TRAFFIC_LIGHTS_W + TRAFFIC_LIGHT_INSET;

pub(crate) const TILE_SIZE: f32 = 32.;
#[allow(dead_code)]
pub(crate) const TILE_GLYPH: f32 = 16.;
#[allow(dead_code)]
pub(crate) const TILE_SIZE_SM: f32 = 24.;
#[allow(dead_code)]
pub(crate) const TILE_SIZE_XS: f32 = 18.;
#[allow(dead_code)]
pub(crate) const TILE_GLYPH_XS: f32 = 11.;
#[allow(dead_code)]
pub(crate) const BUTTON_ICON_SCALE: f32 = 0.75;
pub(crate) const PARK_ENTRY_W: f32 = 56.;
pub(crate) const METRICS_GROUP_GAP_REM: f32 = 0.75;
const WINDOW_MARK_SIZE: f32 = 20.;
const TITLE_BAR_LEAD: f32 = if cfg!(target_os = "macos") {
    #[cfg(target_os = "macos")]
    {
        TRAFFIC_LIGHTS_LEAD
    }
    #[cfg(not(target_os = "macos"))]
    {
        12.
    }
} else {
    12.
};

#[allow(unused_imports)]
pub(crate) use lyrel_ui_base::display::CONTENT_INSET;

fn title_strip_rule_and_pad(rule: Pixels) -> (Pixels, Pixels) {
    let border = rule.min(px(TITLE_BAR_BORDER));
    (border, px(TITLE_BAR_BORDER - border.as_f32()))
}

pub(crate) trait TitleStripRow: Sized {
    fn title_strip_row(self, rule: Pixels, ink: gpui_kit::Hsla) -> Self;
}

impl<R: gpui_kit::Styled> TitleStripRow for R {
    fn title_strip_row(self, rule: Pixels, ink: gpui_kit::Hsla) -> Self {
        let (border, pad) = title_strip_rule_and_pad(rule);
        self.h(px(TITLE_BAR_HEIGHT))
            .items_center()
            .border_b(border)
            .border_color(ink)
            .pb(pad)
    }
}

pub(crate) fn traffic_light_position() -> Point<Pixels> {
    point(px(TRAFFIC_LIGHT_INSET), px(TRAFFIC_LIGHT_INSET))
}

pub(crate) fn window_controls_drawn(fullscreen: bool) -> bool {
    !cfg!(target_os = "macos") && !fullscreen
}

fn titlebar_group_width(rem_size: f32) -> f32 {
    (TILE_SIZE * 3. + 8.) * (rem_size / 16.)
}

fn titlebar_trailing_inset(fullscreen: bool) -> f32 {
    if cfg!(target_os = "macos") && fullscreen {
        0.75
    } else {
        0.25
    }
}

fn titlebar_native_controls_width(window: &Window) -> f32 {
    if !window_controls_drawn(window.is_fullscreen()) {
        return 0.;
    }
    let controls = window.window_controls();
    let count = 1 + u8::from(controls.minimize) + u8::from(controls.maximize);
    gpui_kit::component::TITLE_BAR_HEIGHT.as_f32() * f32::from(count)
}

struct WindowMoveArm {
    should_move: bool,
}

pub(crate) fn window_move_gesture(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let arm = window.use_keyed_state(key, cx, |_, _| WindowMoveArm { should_move: false });
    row.window_control_area(gpui_kit::WindowControlArea::Drag)
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui_kit::MouseDownEvent, _, _| {
                arm.should_move = true;
            }),
        )
        .on_mouse_down_out(
            window.listener_for(&arm, |arm, _: &gpui_kit::MouseDownEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_up(
            gpui_kit::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui_kit::MouseUpEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_up_out(
            gpui_kit::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui_kit::MouseUpEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_move(window.listener_for(
            &arm,
            move |arm, _: &gpui_kit::MouseMoveEvent, window, _| {
                if arm.should_move {
                    arm.should_move = false;
                    window.start_window_move();
                }
            },
        ))
}

fn title_bar_drag(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    window_move_gesture(row, key, window, cx).on_double_click(|_, window, _| {
        window.titlebar_double_click();
    })
}

pub(crate) fn app_logo(size_px: f32) -> impl IntoElement {
    static LOGO: std::sync::OnceLock<Arc<gpui_kit::Image>> = std::sync::OnceLock::new();
    let logo = LOGO
        .get_or_init(|| {
            Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                include_bytes!("../../assets/logo@256.png").to_vec(),
            ))
        })
        .clone();
    img(logo).size(rems(size_px / 16.)).flex_shrink_0()
}

pub(crate) fn chrome_tile_variant(cx: &App) -> ButtonCustomVariant {
    chrome_tile_variant_for(false, cx)
}

fn chrome_tile_variant_for(selected: bool, cx: &App) -> ButtonCustomVariant {
    let hover_bg: gpui_kit::Hsla = cx
        .try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| gpui_kit::rgb(s.sidebar.hover).into())
        .unwrap_or_else(|| cx.theme().muted);
    ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .foreground(if selected {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .hover(hover_bg)
        .active(cx.theme().sidebar_accent)
}

#[allow(dead_code)]
pub(crate) fn chrome_tile_sized(
    button: Button,
    tile: f32,
    glyph: f32,
    selected: bool,
    cx: &App,
) -> Button {
    button
        .custom(chrome_tile_variant_for(selected, cx))
        .selected(selected)
        .with_size(px(glyph / BUTTON_ICON_SCALE))
        .w(px(tile))
        .h(px(tile))
}

#[derive(Clone, Copy)]
pub(crate) enum ChromeCommand {
    ToggleLeftPanel,
    ToggleSearch,
    Split(Axis),
    ToggleRightPanel,
}

pub(crate) struct WindowChrome {
    left: AnyElement,
    right: AnyElement,
    metrics: Option<(AnyElement, f32)>,
    park: Option<(AnyElement, f32)>,
}

impl WindowChrome {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new<F>(
        left_open: bool,
        right_open: bool,
        can_split: bool,
        new_tab: impl IntoElement,
        park: Option<(AnyElement, f32)>,
        metrics: Option<(AnyElement, f32)>,
        cx: &App,
        on_command: impl Fn(ChromeCommand) -> F,
    ) -> Self
    where
        F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    {
        let tile = |button: Button| button.custom(chrome_tile_variant(cx)).size_8().rounded_lg();
        let group = || {
            h_flex()
                .occlude()
                .flex_none()
                .p_0p5()
                .gap_0p5()
                .rounded_lg()
                .bg(cx.theme().muted.opacity(0.5))
        };
        let left = group()
            .child(
                tile(
                    Button::new("titlebar-left-panel")
                        .icon(
                            Icon::empty()
                                .path(if left_open {
                                    "icons/panel-left.svg"
                                } else {
                                    "icons/panel-left-collapsed.svg"
                                })
                                .size_4(),
                        )
                        .aria_expanded(left_open),
                )
                .accessibility_label(t(if left_open {
                    L10nKey::TabTooltipHideSidebar
                } else {
                    L10nKey::TabTooltipShowSidebar
                }))
                .tooltip_with_action(
                    t(if left_open {
                        L10nKey::TabTooltipHideSidebar
                    } else {
                        L10nKey::TabTooltipShowSidebar
                    }),
                    &ToggleLeftPanel,
                    None,
                )
                .on_click(on_command(ChromeCommand::ToggleLeftPanel)),
            )
            .child(
                tile(
                    Button::new("titlebar-search")
                        .icon(Icon::empty().path("icons/command.svg").size_4()),
                )
                .accessibility_label(t(L10nKey::AppMenuSearchEverywhere))
                .tooltip_with_action(t(L10nKey::AppMenuSearchEverywhere), &TogglePalette, None)
                .on_click(on_command(ChromeCommand::ToggleSearch)),
            )
            .child(new_tab);

        let right = group()
            .child(
                tile(
                    Button::new("titlebar-split-right")
                        .icon(Icon::empty().path("icons/split-right.svg").size_4()),
                )
                .disabled(!can_split)
                .accessibility_label(t(L10nKey::AppMenuSplitRight))
                .tooltip_with_action(t(L10nKey::AppMenuSplitRight), &SplitRight, None)
                .on_click(on_command(ChromeCommand::Split(Axis::Horizontal))),
            )
            .child(
                tile(
                    Button::new("titlebar-split-down")
                        .icon(Icon::empty().path("icons/split-down.svg").size_4()),
                )
                .disabled(!can_split)
                .accessibility_label(t(L10nKey::AppMenuSplitDown))
                .tooltip_with_action(t(L10nKey::AppMenuSplitDown), &SplitDown, None)
                .on_click(on_command(ChromeCommand::Split(Axis::Vertical))),
            )
            .child(
                tile(
                    Button::new("titlebar-right-panel")
                        .icon(
                            Icon::empty()
                                .path(if right_open {
                                    "icons/panel-right.svg"
                                } else {
                                    "icons/panel-right-collapsed.svg"
                                })
                                .size_4(),
                        )
                        .aria_expanded(right_open),
                )
                .accessibility_label(t(if right_open {
                    L10nKey::TabTooltipHideDetailPanel
                } else {
                    L10nKey::TabTooltipShowDetailPanel
                }))
                .tooltip_with_action(
                    t(if right_open {
                        L10nKey::TabTooltipHideDetailPanel
                    } else {
                        L10nKey::TabTooltipShowDetailPanel
                    }),
                    &ToggleRightPanel,
                    None,
                )
                .on_click(on_command(ChromeCommand::ToggleRightPanel)),
            );

        Self {
            left: left.into_any_element(),
            right: right.into_any_element(),
            metrics,
            park,
        }
    }

    pub(crate) fn render(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let macos_fullscreen = cfg!(target_os = "macos") && window.is_fullscreen();
        let left_row = h_flex()
            .id("workbench-left-drag")
            .w_full()
            .min_w_0()
            .h(rems(3.))
            .flex_none()
            .border_b_1()
            .border_color(cx.theme().transparent)
            .pl(px(TITLE_BAR_LEAD))
            .when(macos_fullscreen, |row| row.pl_3())
            .pr_1()
            .gap_2()
            .child(app_logo(WINDOW_MARK_SIZE))
            .child(self.left);
        let left = title_bar_drag(left_row, "workbench-left-drag", window, cx)
            .test_support()
            .into_any_element();

        let trailing_inset = titlebar_trailing_inset(macos_fullscreen);
        let metrics_width = self.metrics.as_ref().map_or(0., |(_, width)| *width);
        let strip = h_flex()
            .w_full()
            .min_w_0()
            .h_full()
            .justify_end()
            .pr(rems(trailing_inset))
            .gap(rems(METRICS_GROUP_GAP_REM))
            .when_some(self.metrics, |strip, (metrics, _)| strip.child(metrics))
            .child(self.right);

        let controls_drawn = window_controls_drawn(window.is_fullscreen());
        let native_width = titlebar_native_controls_width(window);
        let rem_size = window.rem_size().as_f32();
        let right_width = titlebar_group_width(rem_size)
            + rem_size * trailing_inset
            + native_width
            + metrics_width;

        let right = if !macos_fullscreen && (controls_drawn || cfg!(target_os = "macos")) {
            TitleBar::new()
                .h(rems(3.))
                .pl_0()
                .bg(cx.theme().transparent)
                .border_color(cx.theme().transparent)
                .child(strip)
                .into_any_element()
        } else {
            let row = h_flex()
                .id("workbench-right-drag")
                .h(rems(3.))
                .flex_none()
                .w_full()
                .child(strip);
            title_bar_drag(row, "workbench-right-drag", window, cx).into_any_element()
        };

        let right = gpui_kit::div().flex_none().w(px(right_width)).child(right);
        let right = if self.park.is_some() {
            let gap = title_bar_drag(
                h_flex()
                    .id("workbench-right-gap-drag")
                    .flex_1()
                    .min_w_0()
                    .h(rems(3.)),
                "workbench-right-gap-drag",
                window,
                cx,
            )
            .test_support();
            h_flex().flex_1().min_w_0().child(gap).child(right)
        } else {
            right
        };

        h_flex()
            .id("shell-region-titlebar")
            .relative()
            .flex_none()
            .h(rems(3.))
            .w_full()
            .child(gpui_kit::div().flex_1().min_w_0().child(left))
            .when_some(self.park, |bar, (park, park_width)| {
                let row = gpui_kit::div()
                    .id("workbench-center-drag")
                    .flex_none()
                    .w(px(park_width))
                    .title_strip_row(px(TITLE_BAR_BORDER), cx.theme().transparent)
                    .items_center()
                    .justify_center()
                    .child(park);
                bar.child(row)
            })
            .child(right)
            .into_any_element()
    }
}

const SWITCH_CELL_W: f32 = 24.;
const SWITCH_CELL_H: f32 = 22.;
const SWITCH_FRAME_W: f32 = 14.;
const SWITCH_FRAME_H: f32 = 11.;
const SWITCH_EDGE: f32 = 2.;
const SWITCH_GAP: f32 = 2.;
const SWITCH_CELL_RADIUS: f32 = 5.;
const SWITCH_TRACK_RADIUS: f32 = 7.;

pub(crate) fn switch_ink(live: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    if live {
        theme.foreground
    } else {
        theme.muted_foreground
    }
}

fn switch_frame(ink: Hsla) -> gpui_kit::Div {
    div()
        .relative()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .border_1()
        .border_color(ink)
        .rounded(px(2.))
}

/// Dock: column beside the terminal.
pub(crate) fn glyph_dock(ink: Hsla) -> AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(4.))
                .w(px(1.))
                .bg(ink),
        )
        .into_any_element()
}

/// Fill: full workspace overlay.
pub(crate) fn glyph_fill(ink: Hsla) -> AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top(px(1.5))
                .bottom(px(1.5))
                .left(px(1.5))
                .right(px(1.5))
                .rounded(px(0.8))
                .bg(ink),
        )
        .into_any_element()
}

/// Split: two side-by-side frames.
pub(crate) fn glyph_split(ink: Hsla) -> AnyElement {
    h_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .gap(px(2.))
        .child(
            div()
                .flex_1()
                .h_full()
                .border_1()
                .border_color(ink)
                .rounded(px(1.5)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .border_1()
                .border_color(ink)
                .rounded(px(1.5)),
        )
        .into_any_element()
}

/// Unified: two stacked horizontal frames.
pub(crate) fn glyph_unified(ink: Hsla) -> AnyElement {
    v_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .gap(px(1.5))
        .child(
            div()
                .w_full()
                .flex_1()
                .border_1()
                .border_color(ink)
                .rounded(px(1.2)),
        )
        .child(
            div()
                .w_full()
                .flex_1()
                .border_1()
                .border_color(ink)
                .rounded(px(1.2)),
        )
        .into_any_element()
}

/// Content-aware: three structured horizontal bars of varying length.
pub(crate) fn glyph_content(ink: Hsla) -> AnyElement {
    v_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .justify_center()
        .gap(px(2.))
        .child(div().w(px(10.)).h(px(1.5)).rounded_full().bg(ink))
        .child(div().ml(px(3.)).w(px(9.)).h(px(1.5)).rounded_full().bg(ink))
        .child(div().w(px(7.)).h(px(1.5)).rounded_full().bg(ink))
        .into_any_element()
}

pub(crate) fn switch_track(
    id: impl Into<gpui_kit::ElementId>,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .flex_none()
        .items_center()
        .gap(px(SWITCH_GAP))
        .p(px(SWITCH_EDGE))
        .rounded(px(SWITCH_TRACK_RADIUS))
        .bg(theme.muted.opacity(0.65))
        .border_1()
        .border_color(theme.border.opacity(0.6))
}

pub(crate) fn switch_cell(
    id: impl Into<gpui_kit::ElementId>,
    active: bool,
    tooltip: SharedString,
    glyph: AnyElement,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(SWITCH_CELL_W))
        .h(px(SWITCH_CELL_H))
        .rounded(px(SWITCH_CELL_RADIUS))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(theme.background)
                .border_1()
                .border_color(theme.border.opacity(0.75))
        })
        .when(!active, |d| d.hover(|s| s.bg(theme.muted.opacity(0.5))))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(glyph)
        .into_any_element()
}

//! 窗口级标题栏与常驻六按钮；独立于标签导航和文档布局。

use std::sync::Arc;

use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, TitleBar, h_flex,
};
use gpui_kit::{
    AnyElement, App, Axis, ClickEvent, Pixels, Point, TestSupportExt as _, Window, img, point,
    prelude::*, px, rems,
};

use lyrel_ui_base::actions::{
    SplitDown, SplitRight, ToggleLeftPanel, TogglePalette, ToggleRightPanel,
};
use lyrel_ui_base::i18n::{L10nKey, t};

pub(crate) const TITLE_BAR_HEIGHT: f32 = 48.;

/// The rule every title-bar row carries along its bottom edge.
///
/// `TitleBar` itself draws one (`gpui-component`'s own `.border_b_1()`), and
/// taffy sizes a node by its border box, so the bar's content box is this one
/// point short of its height and `items_center` puts a tile's centre half a
/// point above the bar's middle. Every row that stands in for the title bar
/// has to carry the same point — in a transparent ink where the row shows no
/// rule of its own — or its tiles land half a point below the traffic lights
/// and below the strip they are meant to read as one line with: one device
/// pixel on a Retina panel, and visible precisely because the two are side by
/// side in the same band.
pub(crate) const TITLE_BAR_BORDER: f32 = 1.;

/// The line the traffic lights and every [`title_strip_row`]'s contents sit
/// on, from the top of the window's content.
///
/// The lights hang from a point, not a centre, so macOS gives this back through
/// `traffic_light_position` less half the system button's height.
const TITLE_STRIP_CENTRE: f32 = (TITLE_BAR_HEIGHT - TITLE_BAR_BORDER) / 2.;

pub(crate) fn title_strip_centre() -> gpui_kit::Pixels {
    gpui_kit::px(TITLE_STRIP_CENTRE)
}

/// Split the title bar's bottom edge between the rule a row draws and the
/// padding that stands in for the part of it the rule does not reach.
fn title_strip_rule_and_pad(rule: gpui_kit::Pixels) -> (gpui_kit::Pixels, gpui_kit::Pixels) {
    let border = rule.min(gpui_kit::px(TITLE_BAR_BORDER));
    (border, gpui_kit::px(TITLE_BAR_BORDER - border.as_f32()))
}

/// The centre of the box a row built by [`title_strip_row`] gives its contents:
/// the bar's height, less whatever its bottom edge spends on rule and padding.
#[cfg(test)]
fn title_strip_content_centre(rule: gpui_kit::Pixels) -> gpui_kit::Pixels {
    let (border, pad) = title_strip_rule_and_pad(rule);
    gpui_kit::px((TITLE_BAR_HEIGHT - border.as_f32() - pad.as_f32()) / 2.)
}

/// Give a row the title bar's geometry: its height, its vertical centring, and
/// a bottom edge that leaves the content box the height
/// [`title_strip_centre`] assumes.
///
/// A method rather than a function, because a row's own chain — its insets, its
/// tiles, its drag band — is what the file is about, and this is one more link in
/// it. Calling it mid-chain keeps the row readable instead of burying it in an
/// argument.
///
/// `rule` is the border the row wants. A row standing in for the title bar with
/// no visible rule passes [`TITLE_BAR_BORDER`] in a transparent ink, so the point
/// is spent on the box and not on the paint. A row that draws its own thinner
/// hairline keeps that hairline — it stays flush with the box's bottom edge
/// either way — and makes up the difference as padding, which is what keeps its
/// tiles on the same line as the lights over them.
pub(crate) trait TitleStripRow: Sized {
    fn title_strip_row(self, rule: gpui_kit::Pixels, ink: gpui_kit::Hsla) -> Self;
}

impl<R: gpui_kit::Styled> TitleStripRow for R {
    fn title_strip_row(self, rule: gpui_kit::Pixels, ink: gpui_kit::Hsla) -> Self {
        let (border, pad) = title_strip_rule_and_pad(rule);
        self.h(gpui_kit::px(TITLE_BAR_HEIGHT))
            .items_center()
            .border_b(border)
            .border_color(ink)
            .pb(pad)
    }
}

pub(crate) const TILE_SIZE: f32 = 32.;
pub(crate) const TILE_GLYPH: f32 = 16.;
/// A tile that sits in a body row rather than in chrome: the box shrinks to
/// the minimum hit target, but the glyph keeps the chrome size. An 11px glyph
/// here read as a disabled ornament next to 14px text, and put a second,
/// smaller folder in the same column as the panel's folder tab.
pub(crate) const TILE_SIZE_SM: f32 = 24.;
pub(crate) const TILE_GLYPH_SM: f32 = TILE_GLYPH;

/// The tile that lives *inside* a list row rather than beside one, for the
/// buttons a row reveals on hover.
///
/// A box below [`TILE_SIZE_SM`] because of width: three `TILE_SIZE_SM` squares
/// would eat 72 of the 236px a file name has to live in, where three of these
/// eat 54.
pub(crate) const TILE_SIZE_XS: f32 = 18.;
pub(crate) const TILE_GLYPH_XS: f32 = 11.;

const TILE_PAD: f32 = (TILE_SIZE - TILE_GLYPH) / 2.;

/// Horizontal inset between window-chrome content and the frame. Shared
/// through `lyrel-ui-base` so the editor's chromeless surfaces agree.
pub(crate) use lyrel_ui_base::display::CONTENT_INSET;

const TILE_EDGE_GAP: f32 = 5.;

pub(crate) fn tile_trailing_inset() -> f32 {
    (CONTENT_INSET - TILE_PAD).max(TILE_EDGE_GAP)
}

const TITLE_BAR_LEAD: f32 = if cfg!(target_os = "macos") {
    TRAFFIC_LIGHTS_LEAD
} else {
    12.
};

/// Where macOS puts the window's traffic lights over the tab strip: centred on
/// the row of chrome tiles they share the bar with. `x` matches `y`, as AppKit's
/// unified toolbar does (19 and 19 in a 52-point bar).
///
/// `y` is the gap between the window's top edge and the *top* of the button
/// frame, and macOS draws those buttons [`TRAFFIC_LIGHT_BUTTON_H`] tall — so the
/// lights' centre falls half that below it. Deriving the number from
/// [`crate::ui::window_chrome::title_strip_centre`], the line every title-bar row puts its
/// contents on, is what keeps the lights on the tile line: the value the 40-point bar needed was
/// rewritten by hand when the bar grew to 48, without the border in it, and left
/// the lights half a point — one device pixel on a Retina panel — below
/// everything beside them.
pub(crate) fn traffic_light_position() -> Point<Pixels> {
    point(px(TRAFFIC_LIGHT_INSET), px(TRAFFIC_LIGHT_INSET))
}

/// The height of AppKit's own standard-window-button frame, which is what the
/// lights are drawn inside. It does not move with the bar's height.
const TRAFFIC_LIGHT_BUTTON_H: f32 = 14.;

// The same content centre drives both the native buttons and the rows beside
// them. Keep the inset const so the leading reserve can follow it at compile
// time instead of maintaining a second copy of the bar's border arithmetic.
const TRAFFIC_LIGHT_INSET: f32 = TITLE_STRIP_CENTRE - TRAFFIC_LIGHT_BUTTON_H / 2.;

/// Close to zoom: three 14-point buttons on a 20-point pitch.
const TRAFFIC_LIGHTS_W: f32 = 54.;

/// The room the lights take at the bar's leading edge on macOS: their span,
/// with the inset they sit at on either side.
const TRAFFIC_LIGHTS_LEAD: f32 = TRAFFIC_LIGHT_INSET + TRAFFIC_LIGHTS_W + TRAFFIC_LIGHT_INSET;

const WINDOW_MARK_SIZE: f32 = 20.;

fn title_bar_drag(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    window_move_gesture(row, key, window, cx).on_double_click(|_, window, _| {
        window.titlebar_double_click();
    })
}

/// A title-bar row that is a window-move region unless a pane drag owns the
/// pointer. Locked, it keeps its identity, its tiles and its drag band for
/// layout — only the native caption area and the move gesture go away, and
/// they come back the frame the drag ends.
fn title_bar_row(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window_move_locked: bool,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    if window_move_locked {
        row
    } else {
        title_bar_drag(row, key, window, cx)
    }
}

struct WindowMoveArm {
    should_move: bool,
}

pub(crate) fn window_move_gesture(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    window_move_gesture_with(row, key, window, cx, gpui_kit::Window::start_window_move)
}

fn window_move_gesture_with(
    row: gpui_kit::Stateful<gpui_kit::Div>,
    key: &'static str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    start_move: impl Fn(&gpui_kit::Window) + 'static,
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
                    start_move(window);
                }
            },
        ))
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
    img(logo)
        .size(gpui_kit::rems(size_px / 16.))
        .flex_shrink_0()
}

fn window_mark() -> impl IntoElement {
    app_logo(WINDOW_MARK_SIZE)
}

/// Whether the title bar carries minimize, maximize and close right now.
///
/// Not in fullscreen. A fullscreen window has no caption: Windows clears
/// `WS_CAPTION` and answers `HTCLIENT` along the whole top edge, so the three
/// buttons would draw, light up under the pointer and do nothing when clicked.
/// The row they sit at the end of stays, because it is also the tab strip.
///
/// Never on macOS, which draws no buttons of its own: those are the system's
/// traffic lights, and the system hides them itself.
pub(crate) fn window_controls_drawn(fullscreen: bool) -> bool {
    !cfg!(target_os = "macos") && !fullscreen
}

/// The draggable band the title bar keeps when every command group and the
/// metrics strip are present. Narrow windows drop the strip, never this.
const TITLEBAR_DRAG_MIN_WIDTH: f32 = 40.;

/// Space between the resource capsule and the right command group, in rem.
pub(super) const METRICS_GROUP_GAP_REM: f32 = 0.75;

/// One command group's width: three `size_8` tiles plus its pad and gaps.
/// Every part is rem-based, so the group follows `ui_font_size`; the
/// metrics tiles do not.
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

/// Width required by the two command groups and the chosen optional content.
/// With Park present, each side must fit within its own half of the bar.
pub(super) fn titlebar_required_width(
    rem_size: f32,
    fullscreen: bool,
    controls_width: f32,
    park_width: f32,
    capsule_width: f32,
) -> f32 {
    let scale = rem_size / 16.;
    let lead = if cfg!(target_os = "macos") && fullscreen {
        12. * scale
    } else {
        TITLE_BAR_LEAD
    };
    let group = titlebar_group_width(rem_size);
    let left = lead + WINDOW_MARK_SIZE * scale + 12. * scale + group + TITLEBAR_DRAG_MIN_WIDTH;
    let right =
        group + rem_size * titlebar_trailing_inset(fullscreen) + controls_width + capsule_width;
    if park_width > 0. {
        park_width + 2. * (left.max(right) + CENTER_SLOT_GAP * scale)
    } else {
        left + right
    }
}

pub(super) fn titlebar_native_controls_width(window: &Window) -> f32 {
    if !window_controls_drawn(window.is_fullscreen()) {
        return 0.;
    }
    let controls = window.window_controls();
    let count = 1 + u8::from(controls.minimize) + u8::from(controls.maximize);
    gpui_kit::component::TITLE_BAR_HEIGHT.as_f32() * f32::from(count)
}

/// Width of the icon-and-count Park entry at the default 16px rem.
pub(crate) const PARK_ENTRY_W: f32 = 56.;
/// Breathing room the fit predicate keeps between the centered Park slot and
/// whichever side approaches it.
pub(crate) const CENTER_SLOT_GAP: f32 = 8.;

/// Which version of the metrics capsule fits beside the centered Park entry
/// and the fixed window controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitlebarFit {
    /// Readings and microcharts fit.
    Full,
    /// Only the readings fit.
    NoCharts,
    /// Even the compact capsule no longer fits: the top metrics hide.
    HiddenMetrics,
}

impl TitlebarFit {
    /// Whether the metrics capsule may paint its microcharts this frame.
    pub(crate) fn capsule_charts(self) -> bool {
        matches!(self, Self::Full)
    }
}

/// The narrowing decision shared by paint and sampling. Microcharts go first,
/// then the whole metrics capsule. Each capsule width includes its trailing gap.
/// Both widths are zero when metrics are disabled. The Park entry keeps its size
/// wherever a terminal tab exists.
pub(crate) fn titlebar_fit(
    viewport_width: f32,
    rem_size: f32,
    fullscreen: bool,
    controls_width: f32,
    park_shown: bool,
    capsule_full_w: f32,
    capsule_compact_w: f32,
) -> TitlebarFit {
    let park_width = if park_shown {
        PARK_ENTRY_W * (rem_size / 16.)
    } else {
        0.
    };
    let fits = |capsule| {
        viewport_width
            >= titlebar_required_width(rem_size, fullscreen, controls_width, park_width, capsule)
    };
    if fits(capsule_full_w) {
        TitlebarFit::Full
    } else if fits(capsule_compact_w) {
        TitlebarFit::NoCharts
    } else {
        TitlebarFit::HiddenMetrics
    }
}

pub(crate) fn chrome_tile_variant(cx: &gpui_kit::App) -> ButtonCustomVariant {
    chrome_tile_variant_for(false, cx)
}

fn chrome_tile_variant_for(selected: bool, cx: &gpui_kit::App) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        // Resting chrome is *not* body ink. `sidebar_foreground` is the rung a
        // tab title is written at, so a toolbar drawn in it made the two
        // controls at the top of the rail the darkest marks in the whole
        // sidebar — louder than the twenty rows they exist to act on, which is
        // the opposite of how a native sidebar ranks itself. One rung down puts
        // them level with the workspace chip beside them, and the hover fill
        // this variant already carries is what answers the pointer.
        .foreground(if selected {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        // `sidebar_accent` is the surface's *selected* step, and it was handed
        // to hover as well — so a hovered tile wore the fill of a selected one
        // and, with the right panel open, two tiles read as current at once.
        // Hover takes the step the palette derives for it. (A selected button
        // never renders the hover style, so this only reaches the rest.)
        .hover(
            gpui_kit::rgb(
                cx.global::<lyrel_ui_base::presets::Surfaces>()
                    .sidebar
                    .hover,
            )
            .into(),
        )
        .active(cx.theme().sidebar_accent)
}

pub(crate) const BUTTON_ICON_SCALE: f32 = 0.75;

pub(crate) fn chrome_tile(button: Button, selected: bool, cx: &gpui_kit::App) -> Button {
    chrome_tile_sized(button, TILE_SIZE, TILE_GLYPH, selected, cx)
}

pub(crate) fn chrome_tile_sized(
    button: Button,
    tile: f32,
    glyph: f32,
    selected: bool,
    cx: &gpui_kit::App,
) -> Button {
    button
        .custom(chrome_tile_variant_for(selected, cx))
        .selected(selected)
        .with_size(px(glyph / BUTTON_ICON_SCALE))
        .w(px(tile))
        .h(px(tile))
}

/// 工作台只接收语义意图，窗口 chrome 不持有工作台或标签页的可变访问权。
#[derive(Clone, Copy)]
pub(crate) enum ChromeCommand {
    ToggleLeftPanel,
    ToggleSearch,
    Split(Axis),
    ToggleRightPanel,
}

/// 常驻控件与原生窗口几何；拖动状态通过窗口内稳定 key 跨重绘保留。
pub(crate) struct WindowChrome {
    left: AnyElement,
    right: AnyElement,
    /// The shared host-metrics capsule (`element`, `width`) sitting left of
    /// the button group; `None` where the window must not show it.
    metrics: Option<(AnyElement, f32)>,
    /// The centered Park entry (`element`, `width`); `None` where there is
    /// no terminal tab to park panes in.
    park: Option<(AnyElement, f32)>,
    /// Whether a pane drag owns the pointer. The title bar then stops being a
    /// window-move region: the parking target hangs directly below its centre,
    /// and a release or a press up there must not be swallowed by the native
    /// caption hit test.
    window_move_locked: bool,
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
        window_move_locked: bool,
        cx: &App,
        on_command: impl Fn(ChromeCommand) -> F,
    ) -> Self
    where
        F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    {
        let tile = |button: Button| button.custom(chrome_tile_variant(cx)).size_8().rounded_lg();
        let group = || {
            h_flex()
                // 按钮区不能穿透到 TitleBar 的原生命中与按下拖动处理。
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
            window_move_locked,
        }
    }

    pub(crate) fn render(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let macos_fullscreen = cfg!(target_os = "macos") && window.is_fullscreen();
        let window_move_locked = self.window_move_locked;
        let left_row = h_flex()
            .id("workbench-left-drag")
            .w_full()
            .min_w_0()
            .h(rems(3.))
            .flex_none()
            .border_b_1()
            .border_color(cx.theme().transparent)
            // 仅窗口模式保留原生交通灯几何；全屏恢复产品控件的边距。
            .pl(px(TITLE_BAR_LEAD))
            .when(macos_fullscreen, |row| row.pl_3())
            .pr_1()
            .gap_2()
            .child(window_mark())
            .child(self.left);
        let left = title_bar_row(
            left_row,
            "workbench-left-drag",
            window_move_locked,
            window,
            cx,
        )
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
            // 全屏无原生控件；避免 TitleBar 内部的全屏占位挤出按钮组。
            let row = h_flex()
                .id("workbench-right-drag")
                .h(rems(3.))
                .flex_none()
                .w_full()
                .child(strip);
            title_bar_row(row, "workbench-right-drag", window_move_locked, window, cx)
                .into_any_element()
        };
        let right = gpui_kit::div().flex_none().w(px(right_width)).child(right);
        let right = if self.park.is_some() {
            // The centered Park entry leaves this side's flex reach blank
            // between the slot and the strip; the band is exactly that empty
            // reach. It carries the same native caption and move gesture as
            // the left half's row, and it ends where the strip begins, so the
            // capsule, the command tiles and the native controls keep their
            // own hit targets and the strip's own drag handling.
            let gap = title_bar_row(
                h_flex()
                    .id("workbench-right-gap-drag")
                    .flex_1()
                    .min_w_0()
                    .h(rems(3.)),
                "workbench-right-gap-drag",
                window_move_locked,
                window,
                cx,
            )
            .test_support();
            h_flex().flex_1().min_w_0().child(gap).child(right)
        } else {
            right
        };
        h_flex()
            .relative()
            .flex_none()
            .h(rems(3.))
            .w_full()
            .child(gpui_kit::div().flex_1().min_w_0().child(left))
            .when_some(self.park, |bar, (park, park_width)| {
                // The Park entry owns the geometric window centre: equal flex
                // zones on both sides keep its slot centred no matter how
                // wide either side's content runs, and the slot's own row
                // keeps the empty reach around the entry draggable.
                let row = gpui_kit::div()
                    .id("workbench-center-drag")
                    .flex_none()
                    .w(px(park_width))
                    // Same line as the rows either side: the entry must not
                    // ride half a point above the tiles it stands between.
                    .title_strip_row(px(TITLE_BAR_BORDER), cx.theme().transparent)
                    .items_center()
                    .justify_center()
                    .child(park);
                let center =
                    title_bar_row(row, "workbench-center-drag", window_move_locked, window, cx);
                bar.child(center)
            })
            .child(right)
            // While a pane drag owns the pointer, one occluding plate covers
            // the bar: `TitleBar`'s own caption hitbox and the rows' move
            // gestures are then behind the front hitbox, so the native hit
            // test reports no window-control area up here and no press can
            // arm a window move. It is rebuilt away the frame the drag ends,
            // which restores ordinary title-bar dragging.
            .when(window_move_locked, |bar| {
                bar.child(
                    gpui_kit::div()
                        .id("titlebar-drag-shield")
                        .test_support()
                        .absolute()
                        .inset_0()
                        .occlude(),
                )
            })
            .into_any_element()
    }
}


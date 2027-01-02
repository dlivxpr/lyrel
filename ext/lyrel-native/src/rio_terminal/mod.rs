//! `rio-vt`-backed client terminal emulator, zero-copy Kitty graphics overlay,
//! Kitty CSI-u keyboard encoding, and DEC 1004 focus reporting wrapped around
//! `nsh_base::Terminal` via `TerminalEmulatorFactory`.

pub mod emulator;
pub mod keys;

use std::rc::Rc;

use nsh_base::{
    Terminal as BaseTerminal, TerminalApi, TerminalEmulatorFactory, TerminalEvent, TerminalPalette,
    theme,
};
use nsh_core::element::{Os, Style, WheelDelta, measure_text};
use nsh_core::keymap::{OverFocused, When};
use nsh_core::platform::FontScaling;
use nsh_core::prelude::*;

pub use emulator::{GraphicsSceneSnapshot, RenderedImageSlice, RioEmulator, RioSurfaceBridge};
pub use keys::{KITTY_FLAG_REPORT_ALL_KEYS_AS_ESC, KittyKeyBinding, kitty_csi_u_bindings};

/// The props of [`RioTerminalSurface`], 1:1 compatible with `nsh/base`'s `TerminalProps`.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct RioTerminalSurfaceProps {
    /// How many lines scrolled off the top are kept (default 1000).
    #[prop(default = 1000)]
    pub scrollback: Prop<u32>,
    /// The font family (default the theme's `font-mono`, else the system's monospaced font).
    pub font_family: Prop<Option<SharedString>>,
    /// The font size, in points (default 13).
    #[prop(default = Points(13.0))]
    pub font_size: Prop<Points>,
    /// The height of a row, in points (default 18).
    #[prop(default = Points(18.0))]
    pub line_height: Prop<Points>,
    /// What screen readers say the terminal is.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// Blink the focused cursor unless the user prefers reduced motion.
    #[prop(default = true)]
    pub cursor_blink: Prop<bool>,
    /// Tailwind classes over the one-cell cursor (a foreground block while focused, an outline otherwise).
    pub cursor_class: Prop<Option<SharedString>>,
    /// The style of the cursor, over `cursorClass`.
    #[prop(default)]
    pub cursor_style: Prop<Style>,
    /// Send what an input method composes as it changes, not only what it commits (default false).
    #[prop(default)]
    pub send_composing: Prop<bool>,
    /// Show output without taking keyboard focus or reporting user input.
    #[prop(default)]
    pub read_only: Prop<bool>,
    /// Default text, background and ANSI colors.
    pub palette: Prop<Option<TerminalPalette>>,
}

/// The events of [`RioTerminalSurface`], 1:1 compatible with `nsh/base`'s `TerminalEvent`.
#[derive(Debug, Clone, PartialEq, Event)]
pub enum RioTerminalSurfaceEvent {
    /// Bytes for the program, as text: user input, mouse tracking, Kitty CSI-u keys, or DEC 1004 focus reports.
    #[args(data)]
    Data(SharedString),
    /// The terminal's size in cells changed (first once laid out).
    #[args(cols, rows)]
    Resize(u32, u32),
    /// The program set the title.
    #[args(title)]
    TitleChange(SharedString),
    /// The program rang the bell.
    Bell,
}

/// The imperative ref methods of [`RioTerminalSurface`], 1:1 compatible with `nsh/base`'s `TerminalRef`.
pub struct RioTerminalSurfaceApi {
    inner: ComponentRef<BaseTerminal>,
    scroll_offset_rows: Signal<f32>,
}

#[methods]
impl RioTerminalSurfaceApi {
    /// Shows `data`, the program's output.
    pub fn write(&self, data: String) {
        if let Some(api) = self.inner.api::<TerminalApi>() {
            api.write(data);
        }
    }

    /// Clears the screen and the scrollback, as a reset (`ESC c`) does.
    pub fn reset(&self) {
        self.scroll_offset_rows.set(0.0);
        if let Some(api) = self.inner.api::<TerminalApi>() {
            api.reset();
        }
    }

    /// The text of every line, scrollback and screen, one per line.
    pub fn text(&self) -> String {
        self.inner
            .api::<TerminalApi>()
            .map(|api| api.text())
            .unwrap_or_default()
    }

    /// Takes keyboard focus once the input is mounted and laid out. Ignored while read-only.
    pub fn focus(&self) {
        if let Some(api) = self.inner.api::<TerminalApi>() {
            api.focus();
        }
    }

    /// Forgets what was typed into the terminal's hidden input, as Enter does.
    pub fn clear_input(&self) {
        if let Some(api) = self.inner.api::<TerminalApi>() {
            api.clear_input();
        }
    }
}

/// Thin native wrapper over `nsh/base` `Terminal` injecting `RioEmulator` via
/// `TerminalEmulatorFactory`, adding a zero-copy `ImageSrc::rgba` Kitty/Sixel
/// graphics overlay, on-demand Kitty CSI-u keyboard encoding, and DEC 1004 focus reporting.
#[component(methods = RioTerminalSurfaceApi)]
pub fn RioTerminalSurface(
    props: RioTerminalSurfaceProps,
    cx: Scope<RioTerminalSurfaceEvent>,
) -> impl IntoElement {
    let bridge = RioSurfaceBridge::new();
    let factory_bridge = Rc::clone(&bridge);
    provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
        Box::new(RioEmulator::with_bridge(
            size,
            scrollback,
            Some(Rc::clone(&factory_bridge)),
        ))
    }));

    let inner: ComponentRef<BaseTerminal> = component_ref();
    let root_ref = element_ref();
    let focused = signal(false);
    let frame = signal(Bounds::<Points>::default());
    let scroll_offset_rows = bridge.scroll_offset_rows;

    cx.methods(RioTerminalSurfaceApi {
        inner,
        scroll_offset_rows,
    });

    // Track focus-in / focus-out across the inner Terminal sink and emit DEC 1004
    // focus sequences only when the program enabled mode 1004.
    {
        let focus_bridge = Rc::clone(&bridge);
        root_ref.on_focus_in(move || {
            focused.set(true);
            if !props.read_only.get_untracked() && focus_bridge.focus_reporting.get_untracked() {
                cx.emit(RioTerminalSurfaceEvent::Data("\x1b[I".into()));
            }
        });
        let blur_bridge = Rc::clone(&bridge);
        root_ref.on_focus_out(move || {
            focused.set(false);
            if !props.read_only.get_untracked() && blur_bridge.focus_reporting.get_untracked() {
                cx.emit(RioTerminalSurfaceEvent::Data("\x1b[O".into()));
            }
        });
    }

    // Compute exact cell width and row height matching `nsh_base::Terminal`'s own formula.
    let family = move || {
        props
            .font_family
            .get()
            .or_else(|| theme().font_mono.clone())
            .unwrap_or_else(|| "monospace".into())
    };
    let font = computed(move || {
        let scaling = if nsh_base::terminal::is_terminal() {
            FontScaling::NONE
        } else {
            nsh_core::element::font_scaling()
        };
        font_css(&family(), scaling.drawn(props.font_size.get()))
    });
    let cell_width = computed(move || measure_text(&font.get(), "0000000000") / 10.0);
    let lh = computed(move || {
        if nsh_base::terminal::is_terminal() {
            text_metrics("", "0").height
        } else {
            let grown = nsh_core::element::font_scaling().multiplier(props.font_size.get());
            props.line_height.get() * grown
        }
    });

    // Keep Crosswords cell metrics synchronized with measured font metrics.
    {
        let metrics_bridge = Rc::clone(&bridge);
        effect(move || {
            let cw = cell_width.get().0.round().max(1.0) as u32;
            let ch = lh.get().0.round().max(1.0) as u32;
            metrics_bridge.cell_metrics.set((cw, ch));
        });
    }

    // Mount incremental `over_focused` Kitty CSI-u key bindings only when focused,
    // writable, and the program negotiated non-zero Kitty keyboard flags.
    {
        let keys_bridge = Rc::clone(&bridge);
        effect(move || {
            let flags = keys_bridge.kitty_flags.get();
            if props.read_only.get() || !focused.get() || flags == 0 {
                return;
            }
            for binding in kitty_csi_u_bindings(flags, apple_keys()) {
                let seq = binding.sequence;
                let clears_input = binding.clears_input;
                on_key_with(
                    &binding.keystroke,
                    KeyOptions {
                        when: When::Always,
                        repeat: true,
                        over_focused: OverFocused::Always,
                        ..Default::default()
                    },
                    move |_| {
                        scroll_offset_rows.set(0.0);
                        cx.emit(RioTerminalSurfaceEvent::Data(seq.clone().into()));
                        if clears_input && let Some(api) = inner.api::<TerminalApi>() {
                            api.clear_input();
                        }
                    },
                );
            }
        });
    }

    let overlay_bridge = Rc::clone(&bridge);
    let wheel_bridge = Rc::clone(&bridge);

    let mut term = nsh_base::terminal()
        .component_ref(&inner)
        .flex_1()
        .min_h(px(0.0))
        .scrollback(props.scrollback)
        .font_family(props.font_family)
        .font_size(props.font_size)
        .line_height(props.line_height)
        .accessibility_label(props.accessibility_label)
        .cursor_blink(props.cursor_blink)
        .cursor_class(props.cursor_class)
        .send_composing(props.send_composing)
        .read_only(props.read_only)
        .palette(props.palette)
        .on_data(move |data: &SharedString| {
            scroll_offset_rows.set(0.0);
            cx.emit(RioTerminalSurfaceEvent::Data(data.clone()));
        })
        .on_resize(move |ev: &TerminalEvent| {
            if let TerminalEvent::Resize(cols, rows) = ev {
                cx.emit(RioTerminalSurfaceEvent::Resize(*cols, *rows));
            }
        })
        .on_title_change(move |title: &SharedString| {
            cx.emit(RioTerminalSurfaceEvent::TitleChange(title.clone()));
        })
        .on_bell(move || {
            cx.emit(RioTerminalSurfaceEvent::Bell);
        });
    term.__element().__props_mut().cursor_style = props.cursor_style;

    let graphics_overlay = view()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .pointer_events(PointerEvents::None)
        .child(dynamic(move || {
            let _rev = overlay_bridge.graphics_rev.get();
            let cw = cell_width.get().0;
            let row_h = lh.get().0;
            let bounds = frame.get();
            if cw <= 0.0
                || row_h <= 0.0
                || bounds.size.width.0 <= 0.0
                || bounds.size.height.0 <= 0.0
            {
                return Vec::<AnyElement>::new();
            }
            let scroll_rows = scroll_offset_rows.get().round().max(0.0) as usize;
            let scene = overlay_bridge.scene.borrow();
            if scene.is_empty() || scene.rows == 0 {
                return Vec::new();
            }
            let above = (bounds.size.height.0 - row_h * scene.rows as f32).max(0.0);
            let slices = scene.compute_overlays(cw, row_h, 0.0, above, scroll_rows);
            slices.into_iter().filter_map(render_image_slice).collect()
        }));

    view()
        .element_ref(&root_ref)
        .overflow_hidden()
        .on_press(move |_: &PressEvent| {
            if let Some(api) = inner.api::<TerminalApi>() {
                api.focus();
            }
        })
        .focusable(false)
        .child(
            view()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .on_layout(move |b: &Bounds<Points>| {
                    if frame.get_untracked() != *b {
                        frame.set(*b);
                    }
                })
                .on_wheel(move |e: &WheelEvent| {
                    if wheel_bridge.alt_screen.get_untracked() {
                        scroll_offset_rows.set(0.0);
                        return;
                    }
                    // When mouse tracking is active on the primary screen and Shift is NOT held,
                    // `nsh_base::Terminal` forwards wheel events to the PTY instead of scrolling
                    // local scrollback; avoid drifting `scroll_offset_rows`.
                    if wheel_bridge.mouse_tracking.get_untracked() && !e.modifiers.shift {
                        return;
                    }
                    let max_hist = wheel_bridge.history_size.get_untracked() as f32;
                    if max_hist <= 0.0 {
                        scroll_offset_rows.set(0.0);
                        return;
                    }
                    let row_h = lh.get_untracked().0.max(1.0);
                    let delta_rows = match (e.delta, os()) {
                        (WheelDelta::Lines(l), Os::Windows | Os::MacOs) => l.y,
                        (WheelDelta::Lines(l), _) => l.y * 3.0,
                        (WheelDelta::Points(p), _) => p.y.0 / row_h,
                    };
                    if delta_rows != 0.0 {
                        scroll_offset_rows.update(|off| {
                            *off = (*off - delta_rows).clamp(0.0, max_hist);
                        });
                    }
                })
                .child(term)
                .child(graphics_overlay),
        )
}

fn font_css(family: &str, size: Points) -> String {
    let families = nsh_core::css_font_families(family);
    format!(
        "{}px {}",
        size.0,
        if families.is_empty() {
            "monospace"
        } else {
            &families
        }
    )
}

fn render_image_slice(slice: RenderedImageSlice) -> Option<AnyElement> {
    let [u0, v0, u1, v1] = slice.source_rect;
    let du = u1 - u0;
    let dv = v1 - v0;
    if slice.width <= 0.0 || slice.height <= 0.0 || du <= 1e-6 || dv <= 1e-6 {
        return None;
    }
    let full_w = slice.width / du;
    let full_h = slice.height / dv;
    let img_left = -u0 * full_w;
    let img_top = -v0 * full_h;
    Some(
        view()
            .test_id("terminal-kitty-image")
            .absolute()
            .left(px(slice.x))
            .top(px(slice.y))
            .w(px(slice.width))
            .h(px(slice.height))
            .overflow_hidden()
            .pointer_events(PointerEvents::None)
            .child(
                image(slice.src)
                    .object_fit(ResizeMode::Stretch)
                    .absolute()
                    .left(px(img_left))
                    .top(px(img_top))
                    .w(px(full_w))
                    .h(px(full_h))
                    .pointer_events(PointerEvents::None),
            )
            .into_element(),
    )
}

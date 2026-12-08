use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Bounds, FontFallbacks, FontWeight, Hsla, IntoElement, Pixels, SharedString,
    StrikethroughStyle, Styled as _, TextAlign, TextRun, UnderlineStyle, Window,
    canvas as gpui_canvas, fill, font, point, px, quad, rgb, size,
};
use lyrel_wire::terminal::{Color, Cursor, Row, Size};

use super::graphics::Graphics;

pub(super) struct GridMetrics {
    pub(super) size: Size,
    pub(super) origin: gpui_kit::Point<Pixels>,
    pub(super) cell: gpui_kit::Size<Pixels>,
    pub(super) bounds: Bounds<Pixels>,
}

#[derive(Clone, Default)]
pub(super) struct GridOverlay {
    /// Selected cell spans in viewport coordinates: `(row, start_col, end_col_inclusive)`.
    pub(super) selection_spans: Vec<(usize, usize, usize)>,
    /// Find match spans in viewport coordinates: `(row, start_col, end_col_inclusive, is_active)`.
    pub(super) search_spans: Vec<(usize, usize, usize, bool)>,
    /// Hovered hyperlink span in viewport coordinates: `(row, start_col, end_col_inclusive)`.
    pub(super) hovered_link: Option<(usize, usize, usize)>,
    /// Active IME preedit text to paint at the cursor position.
    pub(super) marked_text: Option<String>,
}

pub(super) fn canvas(
    rows: Arc<[Row]>,
    cursor: Option<Cursor>,
    graphics: Option<(Arc<Graphics>, i64)>,
    overlay: GridOverlay,
    font_size: f32,
    focused: bool,
    cx: &App,
    resize: impl FnOnce(GridMetrics, Option<Bounds<Pixels>>, &mut Window, &mut App) + 'static,
    painted: impl FnOnce(&[Row]) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let bg = theme.background;
    let caret_color = theme.caret;
    let selection_color = theme.primary.opacity(0.28);
    let search_match_color = theme.warning.opacity(0.32);
    let search_active_color = theme.warning.opacity(0.68);
    let link_underline_color = theme.primary;
    let preedit_bg = theme.secondary;
    let ansi16 = cx
        .try_global::<lyrel_ui_base::palette::ActivePalette>()
        .map(|palette| *palette.ansi16());
    let cfg = cx.global::<lyrel_ui_base::config::Config>();
    let default_cursor_style = cfg.cursor_style;
    let mut font = font(cfg.font_family.clone());
    let fallbacks = fallback_chain(&cfg.font_family, &cfg.font_fallbacks);
    if !fallbacks.is_empty() {
        font.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    }
    let line_height = cfg.line_height.clamp(1.0, 2.2);
    let font_size = px(font_size);
    gpui_canvas(
        move |_, window, _| {
            let line = window.text_system().shape_line(
                "M".into(),
                font_size,
                &[TextRun {
                    len: 1,
                    font: font.clone(),
                    color: fg,
                    ..Default::default()
                }],
                None,
            );
            let cell = size(line.width().max(px(1.)), font_size * line_height);
            (font, cell)
        },
        move |bounds, (font, cell), window, cx| {
            let paint_start = std::time::Instant::now();
            let caret = cursor.map(|cursor| Bounds {
                origin: point(
                    bounds.origin.x + cell.width * f32::from(cursor.col),
                    bounds.origin.y + cell.height * f32::from(cursor.row),
                ),
                size: cell,
            });
            resize(
                GridMetrics {
                    size: Size {
                        cols: ((bounds.size.width / cell.width).floor() as u16).clamp(2, 400),
                        rows: ((bounds.size.height / cell.height).floor() as u16).clamp(1, 200),
                    },
                    origin: bounds.origin,
                    cell,
                    bounds,
                },
                caret,
                window,
                cx,
            );
            window.paint_quad(fill(bounds, bg));
            let paint_images = |z, window: &mut Window| {
                if let Some((graphics, history_end)) = &graphics {
                    graphics.paint(bounds, cell, *history_end, z, window);
                }
            };
            let below_background = i64::from(i32::MIN) / 2;
            paint_images(i64::from(i32::MIN)..below_background, window);
            for (row_ix, row) in rows.iter().enumerate() {
                let y = bounds.origin.y + cell.height * row_ix as f32;
                if y >= bounds.bottom() {
                    break;
                }
                for run in &row.runs {
                    let mut background = color(run.style.bg, bg, ansi16.as_ref());
                    if run.style.flags & 32 != 0 {
                        background = color(run.style.fg, fg, ansi16.as_ref());
                    }
                    let x = bounds.origin.x + cell.width * f32::from(run.column);
                    if background != bg {
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(x, y),
                                size: size(cell.width * run.cells.len() as f32, cell.height),
                            },
                            background,
                        ));
                    }
                }
            }
            paint_images(below_background..0, window);
            for &(row_ix, start_col, end_col, is_active) in &overlay.search_spans {
                let y = bounds.origin.y + cell.height * row_ix as f32;
                if y >= bounds.bottom() {
                    continue;
                }
                let cols = end_col.saturating_sub(start_col) + 1;
                let x = bounds.origin.x + cell.width * start_col as f32;
                window.paint_quad(fill(
                    Bounds {
                        origin: point(x, y),
                        size: size(cell.width * cols as f32, cell.height),
                    },
                    if is_active {
                        search_active_color
                    } else {
                        search_match_color
                    },
                ));
            }
            for &(row_ix, start_col, end_col) in &overlay.selection_spans {
                let y = bounds.origin.y + cell.height * row_ix as f32;
                if y >= bounds.bottom() {
                    continue;
                }
                let cols = end_col.saturating_sub(start_col) + 1;
                let x = bounds.origin.x + cell.width * start_col as f32;
                window.paint_quad(fill(
                    Bounds {
                        origin: point(x, y),
                        size: size(cell.width * cols as f32, cell.height),
                    },
                    selection_color,
                ));
            }
            let mut glyph_baseline = None;
            for (row_ix, row) in rows.iter().enumerate() {
                let y = bounds.origin.y + cell.height * row_ix as f32;
                if y >= bounds.bottom() {
                    break;
                }
                for run in &row.runs {
                    let flags = run.style.flags;
                    let mut foreground = if flags & 32 != 0 {
                        color(run.style.bg, bg, ansi16.as_ref())
                    } else {
                        color(run.style.fg, fg, ansi16.as_ref())
                    };
                    if flags & 2 != 0 {
                        foreground = foreground.opacity(0.65);
                    }
                    let x = bounds.origin.x + cell.width * f32::from(run.column);
                    if flags & 64 != 0 {
                        continue;
                    }
                    let mut font = font.clone();
                    if flags & 1 != 0 {
                        font.weight = FontWeight::BOLD;
                    }
                    if flags & 4 != 0 {
                        font.style = gpui_kit::FontStyle::Italic;
                    }
                    // Each cell is anchored independently. Empty entries are wide-glyph continuations.
                    for (column, text) in run.cells.iter().enumerate() {
                        if text.is_empty() || (text == " " && flags & (8 | 128 | 0xf00) == 0) {
                            continue;
                        }
                        if let Some(glyph) = graphics
                            .as_ref()
                            .and_then(|(graphics, _)| graphics.glyph(text.chars().next()?.into()))
                        {
                            let baseline = *glyph_baseline.get_or_insert_with(|| {
                                let text = window.text_system();
                                text.baseline_offset(
                                    text.resolve_font(&font),
                                    font_size,
                                    cell.height,
                                )
                            });
                            let span = if run.cells.get(column + 1).is_some_and(String::is_empty) {
                                2
                            } else {
                                1
                            };
                            lyrel_terminal::glyph::paint(
                                window,
                                Bounds::new(point(x + cell.width * column as f32, y), cell),
                                span,
                                baseline,
                                glyph,
                                foreground,
                            );
                            continue;
                        }
                        if text.chars().count() == 1
                            && let Some(ch) = text.chars().next()
                            && let Some(inks) = lyrel_terminal::boxdraw::glyph(
                                ch,
                                Bounds::new(point(x + cell.width * column as f32, y), cell),
                                window.scale_factor(),
                            )
                        {
                            for ink in inks {
                                match ink {
                                    lyrel_terminal::boxdraw::Ink::Rect(rect) => {
                                        window.paint_quad(fill(rect, foreground));
                                    }
                                    lyrel_terminal::boxdraw::Ink::Shade(rect, alpha) => {
                                        window.paint_quad(fill(rect, foreground.opacity(alpha)));
                                    }
                                    lyrel_terminal::boxdraw::Ink::Path(path) => {
                                        window.paint_path(path, foreground);
                                    }
                                }
                            }
                            continue;
                        }
                        let text: SharedString = text.clone().into();
                        let line = window.text_system().shape_line(
                            text.clone(),
                            font_size,
                            &[TextRun {
                                len: text.len(),
                                font: font.clone(),
                                color: foreground,
                                underline: (flags & (8 | 0xf00) != 0).then_some(UnderlineStyle {
                                    thickness: px(1.),
                                    color: None,
                                    wavy: flags & 512 != 0,
                                }),
                                strikethrough: (flags & 128 != 0).then_some(StrikethroughStyle {
                                    thickness: px(1.),
                                    color: None,
                                }),
                                ..Default::default()
                            }],
                            None,
                        );
                        let _ = line.paint(
                            point(x + cell.width * column as f32, y),
                            cell.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
            paint_images(0..i64::from(i32::MAX) + 1, window);
            if let Some((row_ix, start_col, end_col)) = overlay.hovered_link {
                let y = bounds.origin.y + cell.height * (row_ix as f32 + 1.0) - px(1.5);
                if y < bounds.bottom() {
                    let cols = end_col.saturating_sub(start_col) + 1;
                    let x = bounds.origin.x + cell.width * start_col as f32;
                    window.paint_quad(fill(
                        Bounds {
                            origin: point(x, y),
                            size: size(cell.width * cols as f32, px(1.0)),
                        },
                        link_underline_color,
                    ));
                }
            }
            if let Some(cursor) = cursor.filter(|cursor| cursor.visible) {
                let (x, y) = (
                    bounds.origin.x + cell.width * f32::from(cursor.col),
                    bounds.origin.y + cell.height * f32::from(cursor.row),
                );
                let effective_shape = if cursor.shape == 0 {
                    match default_cursor_style {
                        lyrel_foundation::core::config::CursorStyle::Block => 1,
                        lyrel_foundation::core::config::CursorStyle::Underline => 2,
                        lyrel_foundation::core::config::CursorStyle::Bar => 3,
                    }
                } else {
                    cursor.shape
                };
                let height: Pixels = if effective_shape == 2 {
                    px(2.)
                } else {
                    cell.height
                };
                let width: Pixels = if effective_shape == 3 {
                    px(2.)
                } else {
                    cell.width
                };
                let rect = Bounds {
                    origin: point(x, y + cell.height - height),
                    size: size(width, height),
                };
                if focused || effective_shape == 2 || effective_shape == 3 {
                    window.paint_quad(fill(rect, caret_color));
                } else {
                    window.paint_quad(quad(
                        rect,
                        gpui_kit::Corners::default(),
                        gpui_kit::transparent_black(),
                        gpui_kit::Edges::all(px(1.)),
                        caret_color,
                        gpui_kit::BorderStyle::Solid,
                    ));
                }
                if let Some(marked) = overlay.marked_text.as_deref().filter(|s| !s.is_empty()) {
                    let text: SharedString = marked.to_owned().into();
                    let line = window.text_system().shape_line(
                        text.clone(),
                        font_size,
                        &[TextRun {
                            len: text.len(),
                            font: font.clone(),
                            color: fg,
                            underline: Some(UnderlineStyle {
                                thickness: px(1.),
                                color: Some(caret_color),
                                wavy: false,
                            }),
                            ..Default::default()
                        }],
                        None,
                    );
                    let w = line.width().max(cell.width);
                    window.paint_quad(fill(
                        Bounds {
                            origin: point(x, y),
                            size: size(w, cell.height),
                        },
                        preedit_bg,
                    ));
                    let _ = line.paint(point(x, y), cell.height, TextAlign::Left, None, window, cx);
                }
            }
            painted(&rows);
            if lyrel_terminal::fps::enabled() {
                lyrel_terminal::fps::record(paint_start.elapsed());
            }
        },
    )
    .size_full()
    .flex_1()
    .min_h_0()
}

fn fallback_chain(family: &str, configured: &[String]) -> Vec<String> {
    let mut chain = configured.to_vec();
    let mut pin = |name: &str| {
        if family != name && !chain.iter().any(|f| f == name) {
            chain.push(name.to_string());
        }
    };
    for name in lyrel_foundation::core::config::platform_last_resort_fallbacks() {
        pin(name);
    }
    pin("Hack");
    chain
}

fn color(color: Color, default: Hsla, ansi16: Option<&[[u8; 3]; 16]>) -> Hsla {
    let index = match color {
        Color::Rgb(r, g, b) => return rgb(u32::from_be_bytes([0, r, g, b])).into(),
        Color::Named(16..=u8::MAX) => return default,
        Color::Named(index) | Color::Indexed(index) => index,
    };
    if let Some(palette) = ansi16
        && usize::from(index) < 16
    {
        let [r, g, b] = palette[usize::from(index)];
        return rgb(u32::from_be_bytes([0, r, g, b])).into();
    }
    let value = match index {
        0..=15 => [
            0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0,
            0x808080, 0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
        ][usize::from(index)],
        16..=231 => {
            let index = index - 16;
            let channel = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
            u32::from_be_bytes([
                0,
                channel(index / 36),
                channel(index / 6 % 6),
                channel(index % 6),
            ])
        }
        232..=255 => {
            let level = 8 + (index - 232) * 10;
            u32::from_be_bytes([0, level, level, level])
        }
    };
    rgb(value).into()
}

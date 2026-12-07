use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Bounds, FontWeight, Hsla, IntoElement, Pixels, SharedString, StrikethroughStyle,
    Styled as _, TextAlign, TextRun, UnderlineStyle, Window, canvas as gpui_canvas, fill, font,
    point, px, rgb, size,
};
use lyrel_wire::terminal::{Color, Cursor, Row, Size};

use super::graphics::Graphics;

pub(super) struct GridMetrics {
    pub(super) size: Size,
    pub(super) origin: gpui_kit::Point<Pixels>,
    pub(super) cell: gpui_kit::Size<Pixels>,
    pub(super) bounds: Bounds<Pixels>,
}

pub(super) fn canvas(
    rows: Arc<[Row]>,
    cursor: Option<Cursor>,
    graphics: Option<(Arc<Graphics>, i64)>,
    font_size: f32,
    cx: &App,
    resize: impl FnOnce(GridMetrics, Option<Bounds<Pixels>>, &mut Window, &mut App) + 'static,
    painted: impl FnOnce(&[Row]) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let bg = theme.background;
    let font = font(
        cx.global::<lyrel_ui_base::config::Config>()
            .font_family
            .clone(),
    );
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
            let cell = size(line.width().max(px(1.)), font_size * 1.25);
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
                    let mut background = color(run.style.bg, bg);
                    if run.style.flags & 32 != 0 {
                        background = color(run.style.fg, fg);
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
            let mut glyph_baseline = None;
            for (row_ix, row) in rows.iter().enumerate() {
                let y = bounds.origin.y + cell.height * row_ix as f32;
                if y >= bounds.bottom() {
                    break;
                }
                for run in &row.runs {
                    let flags = run.style.flags;
                    let mut foreground = if flags & 32 != 0 {
                        color(run.style.bg, bg)
                    } else {
                        color(run.style.fg, fg)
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
            if let Some(cursor) = cursor.filter(|cursor| cursor.visible) {
                let (x, y) = (
                    bounds.origin.x + cell.width * f32::from(cursor.col),
                    bounds.origin.y + cell.height * f32::from(cursor.row),
                );
                let height: Pixels = if cursor.shape == 2 {
                    px(2.)
                } else {
                    cell.height
                };
                let width: Pixels = if cursor.shape == 3 {
                    px(2.)
                } else {
                    cell.width
                };
                window.paint_quad(fill(
                    Bounds {
                        origin: point(x, y + cell.height - height),
                        size: size(width, height),
                    },
                    fg.opacity(0.45),
                ));
            }
            painted(&rows);
            if lyrel_terminal::fps::enabled() {
                lyrel_terminal::fps::record(paint_start.elapsed());
            }
        },
    )
    .flex_1()
    .min_h_0()
    .w_full()
}

fn color(color: Color, default: Hsla) -> Hsla {
    let index = match color {
        Color::Rgb(r, g, b) => return rgb(u32::from_be_bytes([0, r, g, b])).into(),
        Color::Named(16..=u8::MAX) => return default,
        Color::Named(index) | Color::Indexed(index) => index,
    };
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

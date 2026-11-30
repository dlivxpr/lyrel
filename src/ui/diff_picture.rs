//! Shared picture inspection for raster files and rendered content members.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Bounds, Context, Corners, Hsla, Pixels, RenderImage, TestSupportExt as _, Window,
    canvas, div, outline, point, prelude::*, px, size,
};
use image::{Frame, RgbaImage};
use lyrel_content_diff::picture::{
    ChangeRegion, Picture, PictureMagnitude, PictureSide, PictureStats, RasterFormat,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum VisualComparisonMode {
    #[default]
    SideBySide,
    Difference,
}

struct Preview {
    original: (u32, u32),
    format: RasterFormat,
    image: Arc<RenderImage>,
}

/// Immutable upload-ready data prepared off the UI thread. It consumes the
/// engine's RGBA allocation instead of retaining a duplicate of the picture.
pub(super) struct PicturePresentation {
    before: Option<Preview>,
    after: Option<Preview>,
    comparison: (u32, u32),
    stats: PictureStats,
    regions: Arc<[ChangeRegion]>,
    magnitude: PictureMagnitude,
    heatmap: Option<Arc<RenderImage>>,
}

impl PicturePresentation {
    pub(super) fn new(picture: Picture) -> Self {
        let comparison = picture.dimensions();
        let preview = |side: PictureSide| {
            let original = side.original_dimensions();
            let format = side.format();
            let mut rgba = side.into_rgba();
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2); // GPUI uploads BGRA8.
            }
            Preview {
                original,
                format,
                image: render_image(comparison, rgba),
            }
        };
        let heatmap = (!picture.heatmap.is_empty()).then(|| {
            // A grayscale data raster. Boost low deltas without thresholding
            // them, so imperceptible changes can still be located in this mode.
            let rgba = picture
                .heatmap
                .iter()
                .flat_map(|&delta| {
                    let intensity = (u16::from(delta) * 255).isqrt() as u8;
                    [intensity, intensity, intensity, 255]
                })
                .collect();
            render_image(comparison, rgba)
        });
        Self {
            before: picture.before.map(preview),
            after: picture.after.map(preview),
            comparison,
            stats: picture.stats,
            regions: picture.regions.into(),
            magnitude: picture.magnitude,
            heatmap,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        let sides = usize::from(self.before.is_some())
            + usize::from(self.after.is_some())
            + usize::from(self.heatmap.is_some());
        sides * self.comparison.0 as usize * self.comparison.1 as usize * 4
    }
}

fn render_image((width, height): (u32, u32), rgba: Vec<u8>) -> Arc<RenderImage> {
    let image = RgbaImage::from_raw(width, height, rgba).expect("normalized picture dimensions");
    Arc::new(RenderImage::new(vec![Frame::new(image)]))
}

/// Owns the inspection mode. Reusable for one picture in a virtual file row
/// or for the active member in a master-detail comparison.
pub(crate) struct PictureInspection {
    picture: Arc<PicturePresentation>,
    mode: VisualComparisonMode,
}

impl PictureInspection {
    pub(super) fn new(picture: Arc<PicturePresentation>) -> Self {
        Self {
            picture,
            mode: VisualComparisonMode::default(),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.picture.bytes()
    }

    fn mode_button(
        &self,
        mode: VisualComparisonMode,
        id: &'static str,
        label: L10nKey,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .ghost()
            .selected(self.mode == mode)
            .label(t(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.mode != mode {
                    this.mode = mode;
                    cx.notify();
                }
            }))
    }
}

impl Render for PictureInspection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let both = self.picture.before.is_some() && self.picture.after.is_some();
        let mut summary = v_flex().gap_1().min_w_0().text_sm();
        if both {
            let stats = self.picture.stats;
            summary = summary.child(div().text_color(cx.theme().muted_foreground).child(t_fmt(
                L10nKey::DiffPictureStats,
                &[
                    ("visible", &stats.visible.to_string()),
                    ("changed", &stats.changed.to_string()),
                    ("total", &stats.compared.to_string()),
                ],
            )));
        }
        let scaled = [&self.picture.before, &self.picture.after]
            .into_iter()
            .flatten()
            .any(|side| side.original != self.picture.comparison);
        if scaled {
            summary = summary.child(div().text_color(cx.theme().muted_foreground).child(t_fmt(
                L10nKey::DiffPictureComparisonSize,
                &[
                    ("width", &self.picture.comparison.0.to_string()),
                    ("height", &self.picture.comparison.1.to_string()),
                ],
            )));
        }
        let badge = div()
            .flex_shrink_0()
            .rounded_md()
            .px_2()
            .py_0p5()
            .text_xs()
            .bg(cx.theme().muted)
            .text_color(cx.theme().muted_foreground)
            .child(t(magnitude_key(self.picture.magnitude)));
        let body = match self.mode {
            VisualComparisonMode::Difference if both => self.render_heatmap(cx),
            _ => self.render_previews(cx),
        };
        v_flex()
            .id("diff-picture-inspection")
            .test_support()
            .w_full()
            .px_3()
            .py_2()
            .gap_2()
            .child(h_flex().flex_wrap().gap_2().child(badge).child(summary))
            .when(both, |outer| {
                outer.child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(self.mode_button(
                            VisualComparisonMode::SideBySide,
                            "diff-picture-side-by-side",
                            L10nKey::DiffPictureSideBySide,
                            cx,
                        ))
                        .child(self.mode_button(
                            VisualComparisonMode::Difference,
                            "diff-picture-difference",
                            L10nKey::DiffPictureDifference,
                            cx,
                        )),
                )
            })
            .child(body)
    }
}

impl PictureInspection {
    fn render_previews(&self, cx: &gpui_kit::App) -> AnyElement {
        let color = cx.theme().warning;
        let sides = [
            (
                self.picture.before.as_ref(),
                L10nKey::DiffPictureBefore,
                "diff-picture-before",
            ),
            (
                self.picture.after.as_ref(),
                L10nKey::DiffPictureAfter,
                "diff-picture-after",
            ),
        ];
        h_flex()
            .items_stretch()
            .w_full()
            .gap_2()
            .children(sides.into_iter().filter_map(|(side, label, id)| {
                let side = side?;
                let (width, height) = side.original;
                let label = t_fmt(
                    L10nKey::DiffPictureSideMetadata,
                    &[
                        ("side", &t(label)),
                        ("format", side.format.label()),
                        ("width", &width.to_string()),
                        ("height", &height.to_string()),
                    ],
                );
                Some(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(label.clone()),
                        )
                        .child(self.canvas_frame(id, label, &side.image, Some(color), cx)),
                )
            }))
            .into_any_element()
    }

    fn render_heatmap(&self, cx: &gpui_kit::App) -> AnyElement {
        let legend = if self.picture.heatmap.is_some() {
            L10nKey::DiffPictureHeatmapLegend
        } else {
            L10nKey::DiffPictureNoPixelChanges
        };
        let label = t(legend);
        v_flex()
            .gap_1()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .id("diff-picture-heatmap-label")
                    .aria_label(label)
                    .test_support()
                    .child(label),
            )
            .when_some(self.picture.heatmap.as_ref(), |body, image| {
                body.child(self.canvas_frame(
                    "diff-picture-heatmap",
                    label.to_string(),
                    image,
                    None,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn canvas_frame(
        &self,
        id: &'static str,
        label: String,
        image: &Arc<RenderImage>,
        outline_color: Option<Hsla>,
        cx: &gpui_kit::App,
    ) -> impl IntoElement {
        let image = image.clone();
        let regions = self.picture.regions.clone();
        let (width, height) = self.picture.comparison;
        div()
            .id(id)
            .aria_label(label)
            .test_support()
            .w_full()
            .h(gpui_kit::rems(18.))
            .overflow_hidden()
            .rounded_md()
            .bg(cx.theme().muted)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _cx| {
                        let scale = (bounds.size.width.as_f32() / width as f32)
                            .min(bounds.size.height.as_f32() / height as f32);
                        if scale <= 0. {
                            return;
                        }
                        let rendered = size(px(width as f32 * scale), px(height as f32 * scale));
                        let origin = point(
                            bounds.origin.x + (bounds.size.width - rendered.width) / 2.,
                            bounds.origin.y + (bounds.size.height - rendered.height) / 2.,
                        );
                        let image_bounds = Bounds::new(origin, rendered);
                        let _ = window.paint_image(
                            image_bounds,
                            image_bounds,
                            Corners::default(),
                            image,
                            0,
                            false,
                        );
                        if let Some(color) = outline_color {
                            for region in regions.iter() {
                                let bounds: Bounds<Pixels> = Bounds::new(
                                    origin
                                        + point(
                                            px(region.x as f32 * scale),
                                            px(region.y as f32 * scale),
                                        ),
                                    size(
                                        px(region.width as f32 * scale).max(px(1.)),
                                        px(region.height as f32 * scale).max(px(1.)),
                                    ),
                                );
                                window.paint_quad(outline(
                                    bounds,
                                    color,
                                    gpui_kit::BorderStyle::Solid,
                                ));
                            }
                        }
                    },
                )
                .size_full(),
            )
    }
}

fn magnitude_key(magnitude: PictureMagnitude) -> L10nKey {
    match magnitude {
        PictureMagnitude::Invisible => L10nKey::DiffPictureInvisible,
        PictureMagnitude::Imperceptible => L10nKey::DiffPictureImperceptible,
        PictureMagnitude::Artifacts => L10nKey::DiffPictureArtifacts,
        PictureMagnitude::Edited => L10nKey::DiffPictureEdited,
        PictureMagnitude::Redrawn => L10nKey::DiffPictureRedrawn,
        PictureMagnitude::Replaced => L10nKey::DiffPictureReplaced,
    }
}

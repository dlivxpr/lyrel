//! Shared picture inspection for raster files and rendered content members.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, Corners, Entity, FocusHandle, Hsla, MouseButton,
    Pixels, RenderImage, Subscription, TestSupportExt as _, Window, canvas, div, fill, outline,
    point, prelude::*, px, size,
};
use image::{Frame, RgbaImage};
use lyrel_content_diff::picture::animation::{
    Animation, AnimationSide, FramePosition, FrameRun, FrameStatus, MAX_FRAMES, Truncation,
};
use lyrel_content_diff::picture::{
    ChangeRegion, Picture, PictureMagnitude, PictureSide, PictureStats, RasterFormat,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum VisualComparisonMode {
    #[default]
    SideBySide,
    ChangedAreas,
    Difference,
    Blend,
    Swipe,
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

/// Upload-ready frames, built on the same worker as the still presentation.
pub(super) struct AnimationPresentation {
    before: Option<AnimationSide>,
    after: Option<AnimationSide>,
    steps: Vec<FramePresentation>,
    runs: Vec<FrameRun>,
    truncation: Option<Truncation>,
    bytes: usize,
}

struct FramePresentation {
    before: Option<FramePosition>,
    after: Option<FramePosition>,
    changed: bool,
    retimed: bool,
    picture: PicturePresentation,
}

impl AnimationPresentation {
    pub(super) fn new(animation: Animation) -> Self {
        let before = animation.before();
        let after = animation.after();
        let runs = animation.runs().to_vec();
        let truncation = animation.truncation();
        let mut bytes = 0;
        let steps = animation
            .into_steps()
            .into_iter()
            .map(|step| {
                let before = step.before();
                let after = step.after();
                let retimed = step.is_retimed();
                let changed = retimed || step.status() != FrameStatus::Unchanged;
                let picture = PicturePresentation::new(step.into_picture());
                bytes += picture.bytes();
                FramePresentation {
                    before,
                    after,
                    changed,
                    retimed,
                    picture,
                }
            })
            .collect();
        Self {
            before,
            after,
            steps,
            runs,
            truncation,
            bytes,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
}

enum Pictures {
    Still(Arc<PicturePresentation>),
    Animation(Arc<AnimationPresentation>),
}

/// One visual inspection surface for raster, SVG, PDF pages, glyphs and
/// animation frames. Single-picture consumers use the same constructor.
pub(crate) struct PictureInspection {
    pictures: Pictures,
    mode: VisualComparisonMode,
    region_ix: usize,
    frame_ix: usize,
    blend: Option<(Entity<SliderState>, Subscription)>,
    swipe: f32,
    swipe_focus: Option<FocusHandle>,
    swipe_bounds: Rc<Cell<Bounds<Pixels>>>,
    swiping: bool,
}

impl PictureInspection {
    pub(super) fn new(picture: Arc<PicturePresentation>) -> Self {
        Self::with_pictures(Pictures::Still(picture), 0)
    }

    pub(super) fn animated(animation: Arc<AnimationPresentation>) -> Self {
        let frame_ix = animation
            .steps
            .iter()
            .position(|step| step.changed)
            .unwrap_or(0);
        Self::with_pictures(Pictures::Animation(animation), frame_ix)
    }

    fn with_pictures(pictures: Pictures, frame_ix: usize) -> Self {
        Self {
            pictures,
            mode: VisualComparisonMode::default(),
            region_ix: 0,
            frame_ix,
            blend: None,
            swipe: 0.5,
            swipe_focus: None,
            swipe_bounds: Rc::new(Cell::new(Bounds::default())),
            swiping: false,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        match &self.pictures {
            Pictures::Still(picture) => picture.bytes(),
            Pictures::Animation(animation) => animation.bytes(),
        }
    }

    #[cfg(test)]
    pub(super) fn mode_for_test(&self) -> VisualComparisonMode {
        self.mode
    }

    #[cfg(test)]
    pub(super) fn set_mode_for_test(&mut self, mode: VisualComparisonMode) {
        self.mode = mode;
    }

    #[cfg(test)]
    pub(super) fn still_ptr_for_test(&self) -> Option<*const PicturePresentation> {
        match &self.pictures {
            Pictures::Still(picture) => Some(Arc::as_ptr(picture)),
            Pictures::Animation(_) => None,
        }
    }

    fn picture(&self) -> &PicturePresentation {
        match &self.pictures {
            Pictures::Still(picture) => picture,
            Pictures::Animation(animation) => &animation.steps[self.frame_ix].picture,
        }
    }

    fn mode_button(
        &self,
        mode: VisualComparisonMode,
        id: &'static str,
        label: L10nKey,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .ghost()
            .selected(self.mode == mode)
            .label(t(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.mode == mode {
                    return;
                }
                if mode == VisualComparisonMode::Blend && this.blend.is_none() {
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(0.)
                            .max(100.)
                            .step(1.)
                            .default_value(50.)
                    });
                    let subscription = cx.subscribe(&slider, |_, _, event: &SliderEvent, cx| {
                        if matches!(event, SliderEvent::Change(_)) {
                            cx.notify();
                        }
                    });
                    this.blend = Some((slider, subscription));
                }
                if mode == VisualComparisonMode::Swipe && this.swipe_focus.is_none() {
                    this.swipe_focus = Some(cx.focus_handle().tab_stop(true));
                }
                this.swiping = false;
                this.mode = mode;
                cx.notify();
            }))
    }

    fn frame_button(
        &self,
        id: &'static str,
        label: L10nKey,
        to: Option<usize>,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .ghost()
            .label(t(label))
            .disabled(to.is_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(to) = to {
                    this.frame_ix = to;
                    this.region_ix = 0;
                    cx.notify();
                }
            }))
    }

    fn render_animation(
        &self,
        animation: &AnimationPresentation,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let ix = self.frame_ix;
        let step = &animation.steps[ix];
        let run = &animation.runs[animation.runs.partition_point(|run| run.steps().end <= ix)];
        let status = match run.status() {
            FrameStatus::Unchanged => L10nKey::DiffAnimationUnchanged,
            FrameStatus::Changed => L10nKey::DiffAnimationChanged,
            FrameStatus::Inserted => L10nKey::DiffAnimationInserted,
            FrameStatus::Deleted => L10nKey::DiffAnimationDeleted,
        };
        let step_label = t_fmt(
            L10nKey::DiffAnimationStep,
            &[
                ("step", &(ix + 1).to_string()),
                ("total", &animation.steps.len().to_string()),
                ("status", &t(status)),
                ("run", &run.steps().len().to_string()),
            ],
        );
        let metadata = [
            (animation.before, L10nKey::DiffPictureBefore),
            (animation.after, L10nKey::DiffPictureAfter),
        ]
        .into_iter()
        .filter_map(|(side, label)| {
            side.map(|side| {
                t_fmt(
                    if side.is_animated() {
                        L10nKey::DiffAnimationSummary
                    } else {
                        L10nKey::DiffAnimationStill
                    },
                    &[
                        ("side", &t(label)),
                        ("frames", &side.frame_count().to_string()),
                        ("duration", &side.duration_ms().to_string()),
                    ],
                )
            })
        });
        let positions = [
            (step.before, L10nKey::DiffPictureBefore),
            (step.after, L10nKey::DiffPictureAfter),
        ]
        .into_iter()
        .filter_map(|(frame, label)| {
            frame.map(|frame| {
                t_fmt(
                    if frame.delay_ms().is_some() {
                        L10nKey::DiffAnimationFrame
                    } else {
                        L10nKey::DiffAnimationStill
                    },
                    &[
                        ("side", &t(label)),
                        ("frame", &(frame.index() + 1).to_string()),
                        ("duration", &frame.delay_ms().unwrap_or(0).to_string()),
                    ],
                )
            })
        });
        let previous_change = animation.steps[..ix].iter().rposition(|step| step.changed);
        let next_change = animation.steps[ix + 1..]
            .iter()
            .position(|step| step.changed)
            .map(|next| ix + 1 + next);
        v_flex()
            .gap_1()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(metadata.map(|label| div().child(label))),
            )
            .when_some(animation.truncation, |outer, reason| {
                let key = match reason {
                    Truncation::FrameLimit => L10nKey::DiffAnimationFrameLimit,
                    Truncation::PixelBudget => L10nKey::DiffAnimationPixelBudget,
                };
                let label = t_fmt(key, &[("limit", &MAX_FRAMES.to_string())]);
                outer.child(
                    div()
                        .id("diff-picture-animation-notice")
                        .aria_label(label.clone())
                        .test_support()
                        .text_color(cx.theme().warning)
                        .child(label),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .id("diff-picture-frame-step")
                            .aria_label(step_label.clone())
                            .test_support()
                            .text_color(cx.theme().foreground)
                            .child(step_label),
                    )
                    .children(positions.map(|label| div().child(label)))
                    .when(step.retimed, |line| {
                        line.child(div().child(t(L10nKey::DiffAnimationRetimed)))
                    }),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(self.frame_button(
                        "diff-picture-frame-first",
                        L10nKey::DiffAnimationFirst,
                        (ix != 0).then_some(0),
                        cx,
                    ))
                    .child(self.frame_button(
                        "diff-picture-frame-previous",
                        L10nKey::DiffAnimationPrevious,
                        ix.checked_sub(1),
                        cx,
                    ))
                    .child(self.frame_button(
                        "diff-picture-frame-next",
                        L10nKey::DiffAnimationNext,
                        (ix + 1 < animation.steps.len()).then_some(ix + 1),
                        cx,
                    ))
                    .child(self.frame_button(
                        "diff-picture-frame-previous-change",
                        L10nKey::DiffAnimationPreviousChange,
                        previous_change,
                        cx,
                    ))
                    .child(self.frame_button(
                        "diff-picture-frame-next-change",
                        L10nKey::DiffAnimationNextChange,
                        next_change,
                        cx,
                    )),
            )
    }
}

impl Render for PictureInspection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picture = self.picture();
        let both = picture.before.is_some() && picture.after.is_some();
        let mut summary = v_flex()
            .gap_1()
            .min_w_0()
            .text_sm()
            .text_color(cx.theme().muted_foreground);
        if picture.stats.compared != 0 {
            let stats = picture.stats;
            summary = summary.child(t_fmt(
                L10nKey::DiffPictureStats,
                &[
                    ("visible", &stats.visible.to_string()),
                    ("changed", &stats.changed.to_string()),
                    ("total", &stats.compared.to_string()),
                ],
            ));
        }
        if [&picture.before, &picture.after]
            .into_iter()
            .flatten()
            .any(|side| side.original != picture.comparison)
        {
            summary = summary.child(t_fmt(
                L10nKey::DiffPictureComparisonSize,
                &[
                    ("width", &picture.comparison.0.to_string()),
                    ("height", &picture.comparison.1.to_string()),
                ],
            ));
        }
        let badge = div()
            .flex_shrink_0()
            .rounded_md()
            .px_2()
            .py_0p5()
            .text_xs()
            .bg(cx.theme().muted)
            .text_color(cx.theme().muted_foreground)
            .child(t(magnitude_key(picture.magnitude)));
        let animation = match &self.pictures {
            Pictures::Animation(animation) => Some(animation.as_ref()),
            Pictures::Still(_) => None,
        };
        let modes = [
            (
                VisualComparisonMode::SideBySide,
                "diff-picture-side-by-side",
                L10nKey::DiffPictureSideBySide,
            ),
            (
                VisualComparisonMode::ChangedAreas,
                "diff-picture-changed-areas",
                L10nKey::DiffPictureChangedAreas,
            ),
            (
                VisualComparisonMode::Difference,
                "diff-picture-difference",
                L10nKey::DiffPictureDifference,
            ),
            (
                VisualComparisonMode::Blend,
                "diff-picture-blend",
                L10nKey::DiffPictureBlend,
            ),
            (
                VisualComparisonMode::Swipe,
                "diff-picture-swipe",
                L10nKey::DiffPictureSwipe,
            ),
        ];
        let body = match self.mode {
            VisualComparisonMode::SideBySide => render_previews(picture, None, cx),
            VisualComparisonMode::ChangedAreas => self.render_regions(picture, cx),
            VisualComparisonMode::Difference => render_heatmap(picture, both, cx),
            VisualComparisonMode::Blend => self.render_blend(picture, cx),
            VisualComparisonMode::Swipe => self.render_swipe(picture, cx),
        };
        v_flex()
            .id("diff-picture-inspection")
            .test_support()
            .w_full()
            .px_3()
            .py_2()
            .gap_2()
            .when_some(animation, |outer, animation| {
                outer.child(self.render_animation(animation, cx))
            })
            .child(h_flex().flex_wrap().gap_2().child(badge).child(summary))
            .when(both || animation.is_some(), |outer| {
                outer.child(
                    h_flex().flex_wrap().gap_1().children(
                        modes
                            .into_iter()
                            .map(|(mode, id, key)| self.mode_button(mode, id, key, cx)),
                    ),
                )
            })
            .child(body)
    }
}

impl PictureInspection {
    fn render_regions(&self, picture: &PicturePresentation, cx: &Context<Self>) -> AnyElement {
        let Some(&region) = picture.regions.get(self.region_ix) else {
            let key = if picture.before.is_none() || picture.after.is_none() {
                L10nKey::DiffPictureNoPair
            } else if picture.stats.changed == 0 {
                L10nKey::DiffPictureNoPixelChanges
            } else {
                L10nKey::DiffPictureNoRegions
            };
            return v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(key)),
                )
                .child(render_previews(picture, None, cx))
                .into_any_element();
        };
        let count = picture.regions.len();
        let label = t_fmt(
            L10nKey::DiffPictureRegion,
            &[
                ("region", &(self.region_ix + 1).to_string()),
                ("total", &count.to_string()),
                ("width", &region.width.to_string()),
                ("height", &region.height.to_string()),
            ],
        );
        let button = |id, key, to| {
            Button::new(id)
                .small()
                .ghost()
                .label(t(key))
                .disabled(Option::<usize>::is_none(&to))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(to) = to {
                        this.region_ix = to;
                        cx.notify();
                    }
                }))
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        div()
                            .id("diff-picture-region-position")
                            .aria_label(label.clone())
                            .test_support()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                    .child(button(
                        "diff-picture-region-previous",
                        L10nKey::DiffPicturePreviousRegion,
                        self.region_ix.checked_sub(1),
                    ))
                    .child(button(
                        "diff-picture-region-next",
                        L10nKey::DiffPictureNextRegion,
                        (self.region_ix + 1 < count).then_some(self.region_ix + 1),
                    )),
            )
            .child(render_previews(
                picture,
                Some(Crop::region(region, picture.comparison)),
                cx,
            ))
            .into_any_element()
    }

    fn render_blend(&self, picture: &PicturePresentation, cx: &Context<Self>) -> AnyElement {
        let (slider, _) = self
            .blend
            .as_ref()
            .expect("blend mode initializes the slider");
        let percent = slider.read(cx).value().start();
        let label = t_fmt(
            L10nKey::DiffPictureOpacity,
            &[("percent", &format!("{percent:.0}"))],
        );
        let crop = Crop::full(picture.comparison);
        let canvas = canvas_surface(cx)
            .relative()
            .id("diff-picture-blend-canvas")
            .test_support()
            .when_some(picture.before.as_ref(), |outer, side| {
                outer.child(div().absolute().inset_0().child(image_canvas(
                    &side.image,
                    crop,
                    &picture.regions,
                    None,
                )))
            })
            .when_some(picture.after.as_ref(), |outer, side| {
                outer.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(percent / 100.)
                        .child(image_canvas(&side.image, crop, &picture.regions, None)),
                )
            });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .id("diff-picture-blend-value")
                            .aria_label(label.clone())
                            .test_support()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .id("diff-picture-blend-slider")
                            .test_support()
                            .w_40()
                            .px_2()
                            .py_2()
                            .child(Slider::new(slider).accessibility_label(label).w_full()),
                    ),
            )
            .child(canvas)
            .into_any_element()
    }

    fn render_swipe(&self, picture: &PicturePresentation, cx: &Context<Self>) -> AnyElement {
        let focus = self
            .swipe_focus
            .as_ref()
            .expect("swipe mode initializes focus");
        let label = t_fmt(
            L10nKey::DiffPictureDivider,
            &[("percent", &format!("{:.0}", self.swipe * 100.))],
        );
        let before = picture.before.as_ref().map(|side| side.image.clone());
        let after = picture.after.as_ref().map(|side| side.image.clone());
        let geometry = self.swipe_bounds.clone();
        let crop = Crop::full(picture.comparison);
        let swipe = self.swipe;
        let line = cx.theme().foreground;
        let knob = cx.theme().background;
        let pointer = cx.listener(|this, event: &gpui_kit::MouseDownEvent, window, cx| {
            let bounds = this.swipe_bounds.get();
            if bounds.contains(&event.position) {
                if let Some(focus) = &this.swipe_focus {
                    window.focus(focus, cx);
                }
                this.swiping = true;
                this.update_swipe(event.position.x, cx);
                cx.stop_propagation();
            }
        });
        let release = |this: &mut Self,
                       event: &gpui_kit::MouseUpEvent,
                       _: &mut Window,
                       cx: &mut Context<Self>| {
            if this.swiping {
                this.swiping = false;
                this.update_swipe(event.position.x, cx);
                cx.stop_propagation();
            }
        };
        let move_pointer = cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _, cx| {
            if this.swiping {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.update_swipe(event.position.x, cx);
                } else {
                    this.swiping = false;
                }
            }
        });
        let keys = cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
            let value = match event.keystroke.key.as_str() {
                "left" => this.swipe - 0.05,
                "right" => this.swipe + 0.05,
                "home" => 0.,
                "end" => 1.,
                _ => return,
            };
            this.set_swipe(value, cx);
            cx.stop_propagation();
        });
        canvas_surface(cx)
            .id("diff-picture-swipe-canvas")
            .role(gpui_kit::Role::Slider)
            .aria_label(label)
            .aria_value(format!("{:.0}%", self.swipe * 100.))
            .test_support()
            .track_focus(focus)
            .border_1()
            .border_color(cx.theme().border)
            .focus_visible(|style| style.border_color(cx.theme().ring))
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, pointer)
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .on_mouse_up(MouseButton::Left, cx.listener(release))
            .on_mouse_move(move_pointer)
            .on_key_down(keys)
            .child(
                canvas(
                    move |bounds, _, _| {
                        let image = crop.fit(bounds).0;
                        geometry.set(image);
                        image
                    },
                    move |_, image, window, _| {
                        if image.size.width <= px(0.) {
                            return;
                        }
                        let x = image.left() + image.size.width * swipe;
                        if let Some(before) = before.filter(|_| swipe > 0.) {
                            let clip = Bounds::new(
                                image.origin,
                                size(x - image.left(), image.size.height),
                            );
                            window
                                .with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                                    paint_image(window, image, image, before)
                                });
                        }
                        if let Some(after) = after.filter(|_| swipe < 1.) {
                            let clip = Bounds::new(
                                point(x, image.top()),
                                size(image.right() - x, image.size.height),
                            );
                            window
                                .with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                                    paint_image(window, image, image, after)
                                });
                        }
                        let x = x.clamp(image.left(), (image.right() - px(1.)).max(image.left()));
                        window.paint_quad(fill(
                            Bounds::new(point(x, image.top()), size(px(1.), image.size.height)),
                            line,
                        ));
                        let unit = window.rem_size();
                        let grip = Bounds::new(
                            point(x - unit * 0.375, image.center().y - unit * 0.75),
                            size(unit * 0.75, unit * 1.5),
                        );
                        window.paint_quad(fill(grip, knob));
                        window.paint_quad(outline(grip, line, gpui_kit::BorderStyle::Solid));
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn update_swipe(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
        let bounds = self.swipe_bounds.get();
        if bounds.size.width > px(0.) {
            self.set_swipe((pointer_x - bounds.left()) / bounds.size.width, cx);
        }
    }

    fn set_swipe(&mut self, value: f32, cx: &mut Context<Self>) {
        let value = value.clamp(0., 1.);
        if self.swipe != value {
            self.swipe = value;
            cx.notify();
        }
    }
}

fn render_previews(picture: &PicturePresentation, crop: Option<Crop>, cx: &App) -> AnyElement {
    let (before_id, after_id) = if crop.is_some() {
        ("diff-picture-crop-before", "diff-picture-crop-after")
    } else {
        ("diff-picture-before", "diff-picture-after")
    };
    let (crop, outline_color) = (
        crop.unwrap_or(Crop::full(picture.comparison)),
        crop.is_none().then_some(cx.theme().warning),
    );
    let sides = [
        (
            picture.before.as_ref(),
            L10nKey::DiffPictureBefore,
            before_id,
        ),
        (picture.after.as_ref(), L10nKey::DiffPictureAfter, after_id),
    ];
    h_flex()
        .items_stretch()
        .w_full()
        .gap_2()
        .children(sides.into_iter().filter_map(|(side, key, id)| {
            let side = side?;
            let (width, height) = side.original;
            let label = t_fmt(
                L10nKey::DiffPictureSideMetadata,
                &[
                    ("side", &t(key)),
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
                    .child(
                        canvas_surface(cx)
                            .id(id)
                            .aria_label(label)
                            .test_support()
                            .child(image_canvas(
                                &side.image,
                                crop,
                                &picture.regions,
                                outline_color,
                            )),
                    ),
            )
        }))
        .into_any_element()
}

fn render_heatmap(picture: &PicturePresentation, both: bool, cx: &App) -> AnyElement {
    let legend = if picture.heatmap.is_some() {
        L10nKey::DiffPictureHeatmapLegend
    } else if both {
        L10nKey::DiffPictureNoPixelChanges
    } else {
        L10nKey::DiffPictureNoPair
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
        .when_some(picture.heatmap.as_ref(), |body, image| {
            body.child(
                canvas_surface(cx)
                    .id("diff-picture-heatmap")
                    .aria_label(label)
                    .test_support()
                    .child(image_canvas(
                        image,
                        Crop::full(picture.comparison),
                        &picture.regions,
                        None,
                    )),
            )
        })
        .into_any_element()
}

#[derive(Clone, Copy)]
struct Crop {
    dims: (u32, u32),
    origin: (u32, u32),
    size: (u32, u32),
}

impl Crop {
    fn full(dims: (u32, u32)) -> Self {
        Self {
            dims,
            origin: (0, 0),
            size: dims,
        }
    }

    fn region(region: ChangeRegion, dims: (u32, u32)) -> Self {
        let padding = (region.width.max(region.height) / 10).max(2);
        let left = region.x.saturating_sub(padding);
        let top = region.y.saturating_sub(padding);
        let right = (region.x + region.width + padding).min(dims.0);
        let bottom = (region.y + region.height + padding).min(dims.1);
        Self {
            dims,
            origin: (left, top),
            size: (right - left, bottom - top),
        }
    }

    /// The full image shares one transform in every mode. Clip its fitted
    /// subrectangle here so crop/zoom never backfills a new pixel buffer.
    fn fit(self, bounds: Bounds<Pixels>) -> (Bounds<Pixels>, Bounds<Pixels>, f32) {
        let scale = (bounds.size.width.as_f32() / self.size.0 as f32)
            .min(bounds.size.height.as_f32() / self.size.1 as f32);
        let crop_size = size(
            px(self.size.0 as f32 * scale),
            px(self.size.1 as f32 * scale),
        );
        let crop_origin = point(
            bounds.origin.x + (bounds.size.width - crop_size.width) / 2.,
            bounds.origin.y + (bounds.size.height - crop_size.height) / 2.,
        );
        let full_origin = crop_origin
            - point(
                px(self.origin.0 as f32 * scale),
                px(self.origin.1 as f32 * scale),
            );
        let full_size = size(
            px(self.dims.0 as f32 * scale),
            px(self.dims.1 as f32 * scale),
        );
        (
            Bounds::new(crop_origin, crop_size),
            Bounds::new(full_origin, full_size),
            scale,
        )
    }
}

fn canvas_surface(cx: &App) -> gpui_kit::Div {
    div()
        .w_full()
        .h(gpui_kit::rems(18.))
        .overflow_hidden()
        .rounded_md()
        .bg(cx.theme().muted)
}

fn paint_image(
    window: &mut Window,
    clip: Bounds<Pixels>,
    bounds: Bounds<Pixels>,
    image: Arc<RenderImage>,
) {
    let _ = window.paint_image(clip, bounds, Corners::default(), image, 0, false);
}

fn image_canvas(
    image: &Arc<RenderImage>,
    crop: Crop,
    regions: &Arc<[ChangeRegion]>,
    outline_color: Option<Hsla>,
) -> impl IntoElement {
    let image = image.clone();
    let regions = outline_color.map(|color| (regions.clone(), color));
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (clip, bounds, scale) = crop.fit(bounds);
            if scale <= 0. {
                return;
            }
            paint_image(window, clip, bounds, image);
            if let Some((regions, color)) = regions {
                for region in regions.iter() {
                    let shape = Bounds::new(
                        bounds.origin
                            + point(px(region.x as f32 * scale), px(region.y as f32 * scale)),
                        size(
                            px(region.width as f32 * scale).max(px(1.)),
                            px(region.height as f32 * scale).max(px(1.)),
                        ),
                    );
                    window.paint_quad(outline(shape, color, gpui_kit::BorderStyle::Solid));
                }
            }
        },
    )
    .size_full()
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

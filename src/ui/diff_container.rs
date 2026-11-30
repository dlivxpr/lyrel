//! Master–detail and Grid presentation shared by content containers.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyView, App, Context, ObjectFit, RenderImage, ScrollHandle, ScrollStrategy,
    SharedString, TestSupportExt as _, UniformListScrollHandle, Window, div, img, prelude::*,
    uniform_list,
};
use image::{Frame, ImageBuffer};
use lyrel_content_diff::non_text::{
    ContainerKind, ContentContainer, ContentDiff, ContentNotice, MemberMagnitude, MemberStatus,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

use super::diff_code::CodeDiff;
use super::diff_picture::{AnimationPresentation, PictureInspection, PicturePresentation};
use super::diff_rows::Side;

struct Member {
    id: SharedString,
    status: MemberStatus,
    magnitude: Option<MemberMagnitude>,
    thumbnail: Option<Arc<RenderImage>>,
    content: MemberInspection,
}

enum MemberInspection {
    Picture(Arc<PicturePresentation>),
    Animation(Arc<AnimationPresentation>),
    Code(Arc<CodeDiff>),
    Container(Arc<ContainerPresentation>),
    Notice(ContentNotice),
}

/// Prepared on the worker that compared the files. Convert each pixel buffer
/// once, and keep Grid thumbnails separate from the display-size pictures.
pub(super) struct ContainerPresentation {
    kind: ContainerKind,
    members: Vec<Member>,
    unchanged: usize,
    notices: Vec<ContentNotice>,
    bytes: usize,
    has_thumbnails: bool,
}

impl ContainerPresentation {
    pub(super) fn new(container: ContentContainer) -> Self {
        let mut bytes = 0;
        let mut has_thumbnails = false;
        let members = container
            .members
            .into_iter()
            .map(|member| {
                let mut thumbnail = None;
                let content = match member.content {
                    ContentDiff::Picture(picture) => {
                        let (width, height) = picture.dimensions();
                        if let Some(side) = picture.after().or(picture.before()) {
                            let source = ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                                width,
                                height,
                                side.rgba(),
                            )
                            .expect("normalized picture dimensions");
                            const EDGE: u32 = 192;
                            let factor = width.max(height).max(EDGE);
                            let mut small = image::imageops::thumbnail(
                                &source,
                                (width * EDGE / factor).max(1),
                                (height * EDGE / factor).max(1),
                            );
                            bytes += small.as_raw().len();
                            for pixel in small.pixels_mut() {
                                pixel.0.swap(0, 2);
                            }
                            thumbnail = Some(Arc::new(RenderImage::new(vec![Frame::new(small)])));
                            has_thumbnails = true;
                        }
                        let picture = PicturePresentation::new(*picture);
                        bytes += picture.bytes();
                        MemberInspection::Picture(Arc::new(picture))
                    }
                    ContentDiff::Animation(animation) => {
                        let presentation = AnimationPresentation::new(*animation);
                        bytes += presentation.bytes();
                        MemberInspection::Animation(Arc::new(presentation))
                    }
                    ContentDiff::Code(code) => {
                        MemberInspection::Code(Arc::new(CodeDiff::from_member(*code)))
                    }
                    ContentDiff::Container(container) => {
                        let presentation = Self::new(*container);
                        bytes += presentation.bytes;
                        MemberInspection::Container(Arc::new(presentation))
                    }
                    ContentDiff::Notice(notice) => MemberInspection::Notice(notice),
                };
                Member {
                    id: member.id.into(),
                    status: member.status,
                    magnitude: member.magnitude,
                    thumbnail,
                    content,
                }
            })
            .collect();
        Self {
            kind: container.kind,
            members,
            unchanged: container.unchanged,
            notices: container.notices,
            bytes,
            has_thumbnails,
        }
    }
}

pub(crate) struct ContainerInspection {
    presentation: Arc<ContainerPresentation>,
    selected: usize,
    grid: bool,
    detail: Option<AnyView>,
    sidebar_scroll: UniformListScrollHandle,
    detail_scroll: ScrollHandle,
}

impl ContainerInspection {
    pub(super) fn new(presentation: ContainerPresentation, cx: &mut Context<Self>) -> Self {
        Self::with_presentation(Arc::new(presentation), cx)
    }

    fn with_presentation(presentation: Arc<ContainerPresentation>, cx: &mut Context<Self>) -> Self {
        let mut inspection = Self {
            presentation,
            selected: 0,
            grid: false,
            detail: None,
            sidebar_scroll: UniformListScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
        };
        inspection.detail = inspection.create_detail(cx);
        inspection
    }

    pub(super) fn bytes(&self) -> usize {
        self.presentation.bytes
    }

    fn create_detail(&self, cx: &mut Context<Self>) -> Option<AnyView> {
        match &self.presentation.members.get(self.selected)?.content {
            MemberInspection::Picture(picture) => {
                Some(cx.new(|_| PictureInspection::new(picture.clone())).into())
            }
            MemberInspection::Animation(animation) => Some(
                cx.new(|_| PictureInspection::animated(animation.clone()))
                    .into(),
            ),
            MemberInspection::Container(container) => Some(
                cx.new(|cx| Self::with_presentation(container.clone(), cx))
                    .into(),
            ),
            _ => None,
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != index {
            self.selected = index;
            self.detail = self.create_detail(cx);
            self.detail_scroll.set_offset(Default::default());
        }
        if self.grid {
            self.grid = false;
            self.sidebar_scroll
                .scroll_to_item(index, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn render_member(&self, index: usize, cx: &mut Context<Self>) -> Button {
        let member = &self.presentation.members[index];
        let name = member_name(self.presentation.kind, &member.id);
        let status = t(status_key(member.status));
        let magnitude = member.magnitude.and_then(magnitude_key).map(t);
        let body = v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child(name.clone()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(status)
                    .when_some(magnitude, |row, magnitude| {
                        row.child(
                            div()
                                .rounded_md()
                                .px_1()
                                .bg(cx.theme().muted)
                                .child(magnitude),
                        )
                    }),
            );
        let mut button = Button::new(member.id.clone())
            .ghost()
            .small()
            .w_full()
            .selected(self.selected == index)
            .toggled(self.selected == index)
            .accessibility_label(name.clone())
            .tooltip(name)
            .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)));
        if self.grid {
            button = button.w(gpui_kit::rems(9.)).h(gpui_kit::rems(10.)).child(
                v_flex()
                    .size_full()
                    .gap_2()
                    .py_2()
                    .child(
                        div()
                            .h_24()
                            .w_full()
                            .bg(cx.theme().muted)
                            .rounded_md()
                            .when_some(member.thumbnail.clone(), |preview, image| {
                                preview.child(img(image).size_full().object_fit(ObjectFit::Contain))
                            }),
                    )
                    .child(body),
            );
        } else {
            button = button.h_12().child(body);
        }
        button
    }

    fn render_detail(&self, cx: &App) -> AnyElement {
        if let Some(detail) = &self.detail {
            return detail.clone().into_any_element();
        }
        match &self.presentation.members[self.selected].content {
            MemberInspection::Notice(notice) => render_notice(*notice, self.presentation.kind, cx),
            MemberInspection::Code(code) => {
                let code = code.clone();
                uniform_list(
                    "diff-container-code",
                    code.pairs().len(),
                    move |range, _, cx| {
                        range
                            .map(|index| {
                                let pair = code.pairs()[index];
                                let mut row = h_flex()
                                    .min_w_0()
                                    .h_5()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_sm();
                                for side in [Side::Old, Side::New] {
                                    let line = match side {
                                        Side::Old => pair.old,
                                        Side::New => pair.new,
                                    };
                                    let color = match side {
                                        Side::Old => cx.theme().danger,
                                        Side::New => cx.theme().success,
                                    };
                                    row = row.child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_2()
                                            .px_2()
                                            .when(code.changed(pair), |cell| cell.text_color(color))
                                            .when_some(line, |cell, line| {
                                                cell.child(
                                                    div()
                                                        .w_8()
                                                        .text_right()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child((line + 1).to_string()),
                                                )
                                                .child(div().flex_1().truncate().child(
                                                    SharedString::from(
                                                        code.line(side, line).to_owned(),
                                                    ),
                                                ))
                                            }),
                                    );
                                }
                                row
                            })
                            .collect()
                    },
                )
                .size_full()
                .into_any_element()
            }
            MemberInspection::Picture(_)
            | MemberInspection::Animation(_)
            | MemberInspection::Container(_) => unreachable!("entity-backed inspection"),
        }
    }
}

impl Render for ContainerInspection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presentation = &self.presentation;
        let summary = t_fmt(
            if presentation.kind == ContainerKind::Pdf {
                L10nKey::DiffContainerPdfSummary
            } else {
                L10nKey::DiffContainerSummary
            },
            &[
                ("changed", &presentation.members.len().to_string()),
                ("unchanged", &presentation.unchanged.to_string()),
            ],
        );
        let summary = SharedString::from(summary);
        let mut outer = v_flex()
            .id("diff-container-inspection")
            .test_support()
            .min_w_0()
            .w_full()
            .gap_2()
            .px_3()
            .py_2();
        if !presentation.members.is_empty()
            || presentation.notices.is_empty()
            || presentation.unchanged > 0
            || presentation.notices.contains(&ContentNotice::PdfPageLimit)
        {
            outer = outer.child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("diff-container-summary")
                            .test_support()
                            .aria_label(summary.clone())
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(summary),
                    )
                    .when(presentation.has_thumbnails, |bar| {
                        bar.child(
                            h_flex().gap_1().children(
                                [
                                    (
                                        false,
                                        "diff-container-list-toggle",
                                        L10nKey::DiffContainerList,
                                    ),
                                    (
                                        true,
                                        "diff-container-grid-toggle",
                                        L10nKey::DiffContainerGrid,
                                    ),
                                ]
                                .map(|(grid, id, label)| {
                                    Button::new(id)
                                        .small()
                                        .ghost()
                                        .selected(self.grid == grid)
                                        .label(t(label))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.grid = grid;
                                            cx.notify();
                                        }))
                                }),
                            ),
                        )
                    }),
            );
        }
        outer = outer.children(
            presentation
                .notices
                .iter()
                .map(|&notice| render_notice(notice, presentation.kind, cx)),
        );
        if presentation.members.is_empty() {
            return outer;
        }
        if self.grid {
            return outer.child(
                div()
                    .id("diff-container-grid")
                    .test_support()
                    .h_96()
                    .overflow_y_scroll()
                    .child(h_flex().flex_wrap().items_start().gap_2().p_1().children(
                        (0..presentation.members.len()).map(|index| self.render_member(index, cx)),
                    )),
            );
        }
        let entity = cx.entity();
        let count = presentation.members.len();
        outer.child(
            h_flex()
                .items_stretch()
                .h_96()
                .min_w_0()
                .child(
                    div()
                        .id("diff-container-members")
                        .test_support()
                        .w_48()
                        .flex_shrink_0()
                        .border_r_1()
                        .border_color(cx.theme().border)
                        .child(
                            uniform_list("diff-container-sidebar", count, move |range, _, cx| {
                                entity.update(cx, |this, cx| {
                                    range
                                        .map(|index| {
                                            div()
                                                .w_full()
                                                .p_1()
                                                .child(this.render_member(index, cx))
                                        })
                                        .collect()
                                })
                            })
                            .size_full()
                            .track_scroll(&self.sidebar_scroll),
                        ),
                )
                .child(
                    div()
                        .id("diff-container-detail")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .when(
                            !matches!(
                                presentation.members[self.selected].content,
                                MemberInspection::Code(_)
                            ),
                            |detail| detail.overflow_y_scroll().track_scroll(&self.detail_scroll),
                        )
                        .child(self.render_detail(cx)),
                ),
        )
    }
}

fn member_name(kind: ContainerKind, id: &SharedString) -> SharedString {
    match kind {
        ContainerKind::Members => id.clone(),
        ContainerKind::Pdf => t_fmt(L10nKey::DiffContainerPdfPage, &[("page", id.as_ref())]).into(),
    }
}

fn status_key(status: MemberStatus) -> L10nKey {
    match status {
        MemberStatus::Added => L10nKey::DiffContainerAdded,
        MemberStatus::Deleted => L10nKey::DiffContainerDeleted,
        MemberStatus::Modified => L10nKey::DiffContainerModified,
    }
}

fn magnitude_key(magnitude: MemberMagnitude) -> Option<L10nKey> {
    use lyrel_content_diff::picture::PictureMagnitude::*;
    match magnitude {
        MemberMagnitude::Code(code) => super::diff_overlay::magnitude_label(code),
        MemberMagnitude::Picture(picture) => Some(match picture {
            Invisible => L10nKey::DiffPictureInvisible,
            Imperceptible => L10nKey::DiffPictureImperceptible,
            Artifacts => L10nKey::DiffPictureArtifacts,
            Edited => L10nKey::DiffPictureEdited,
            Redrawn => L10nKey::DiffPictureRedrawn,
            Replaced => L10nKey::DiffPictureReplaced,
        }),
    }
}

pub(super) fn notice_key(notice: ContentNotice, kind: ContainerKind) -> L10nKey {
    match notice {
        ContentNotice::UnknownBinary => L10nKey::DiffContentUnknownBinary,
        ContentNotice::OverBudget => L10nKey::DiffContentOverBudget,
        ContentNotice::DecodeFailed => L10nKey::DiffPictureDecodeFailed,
        ContentNotice::IncompatibleSides if kind == ContainerKind::Pdf => {
            L10nKey::DiffContainerPdfIncompatible
        }
        ContentNotice::IncompatibleSides => L10nKey::DiffPictureIncompatible,
        ContentNotice::PdfLocked => L10nKey::DiffContainerPdfLocked,
        ContentNotice::PdfInvalid => L10nKey::DiffContainerPdfInvalid,
        ContentNotice::PdfPageLimit => L10nKey::DiffContainerPdfPageLimit,
        ContentNotice::PdfRenderLimit => L10nKey::DiffContainerPdfRenderLimit,
        ContentNotice::PdfPageUnavailable => L10nKey::DiffContainerPdfPageUnavailable,
    }
}

fn render_notice(notice: ContentNotice, kind: ContainerKind, cx: &App) -> AnyElement {
    let message = t(notice_key(notice, kind));
    div()
        .id(("diff-container-notice", notice as usize))
        .test_support()
        .aria_label(message)
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message)
        .into_any_element()
}

//! Master–detail and Grid presentation shared by content containers.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyView, App, Context, ListAlignment, ListState, ObjectFit, RenderImage,
    ScrollHandle, ScrollStrategy, SharedString, TestSupportExt as _, UniformListScrollHandle,
    Window, div, img, list, prelude::*, px, uniform_list,
};
use image::{Frame, ImageBuffer};
use lyrel_content_diff::non_text::{
    ContainerKind, ContentContainer, ContentDiff, ContentNotice, MemberMagnitude, MemberSizes,
    MemberStatus,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

use super::diff_code::CodeDiff;
use super::diff_highlight::{ContentDiffHighlights, highlight_content_file};
use super::diff_overlay::member_code_row;
use super::diff_picture::{AnimationPresentation, PictureInspection, PicturePresentation};
use super::diff_rows::Side;

struct Member {
    id: SharedString,
    status: MemberStatus,
    magnitude: Option<MemberMagnitude>,
    font_glyph: bool,
    thumbnail: Option<Arc<RenderImage>>,
    content: MemberInspection,
}

enum MemberInspection {
    Picture(Arc<PicturePresentation>),
    Animation(Arc<AnimationPresentation>),
    Code(
        Arc<CodeDiff>,
        Option<lyrel_content_diff::svg::SvgVisualFailure>,
        Option<Arc<PicturePresentation>>,
    ),
    Container(Arc<ContainerPresentation>),
    Notice(ContentNotice),
    Binary(MemberSizes),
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
    font_glyphs: usize,
}

impl ContainerPresentation {
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn new(container: ContentContainer) -> Self {
        let mut bytes = 0;
        let mut has_thumbnails = false;
        let mut font_glyphs = 0;
        let members = container
            .members
            .into_iter()
            .map(|member| {
                let id: SharedString = member.id.into();
                let font_glyph = container.kind == ContainerKind::Font
                    && matches!(
                        member.content,
                        ContentDiff::Picture(_)
                            | ContentDiff::Notice(ContentNotice::FontGlyphUnavailable)
                    );
                font_glyphs += usize::from(font_glyph);
                let mut thumbnail = None;
                let content = match member.content {
                    ContentDiff::Picture(picture) => {
                        let (width, height) = picture.dimensions();
                        let thumbnail_side = if font_glyph && member.status == MemberStatus::Deleted
                        {
                            picture.before()
                        } else {
                            picture.after().or(picture.before())
                        };
                        if let Some(side) =
                            thumbnail_side.filter(|_| container.kind != ContainerKind::Archive)
                        {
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
                    ContentDiff::Code(mut code) => {
                        let failure = code.svg_failure;
                        let visual = code.svg_visual.take().map(|picture| {
                            let picture = PicturePresentation::new(*picture);
                            bytes += picture.bytes();
                            Arc::new(picture)
                        });
                        let code = CodeDiff::from_member(*code);
                        bytes += code.text(Side::Old).len()
                            + code.text(Side::New).len()
                            + code.pairs().len() * 320;
                        MemberInspection::Code(Arc::new(code), failure, visual)
                    }
                    ContentDiff::Container(container) => {
                        let presentation = Self::new(*container);
                        bytes += presentation.bytes;
                        MemberInspection::Container(Arc::new(presentation))
                    }
                    ContentDiff::Binary(sizes) => MemberInspection::Binary(sizes),
                    ContentDiff::Notice(notice) => MemberInspection::Notice(notice),
                };
                Member {
                    id,
                    status: member.status,
                    magnitude: member.magnitude,
                    font_glyph,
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
            font_glyphs,
        }
    }
}

struct CodeInspection {
    path: SharedString,
    code: Arc<CodeDiff>,
    rows: ListState,
    svg_failure: Option<lyrel_content_diff::svg::SvgVisualFailure>,
    /// The rendered half of a dual SVG member and whether it is showing.
    visual: Option<(gpui_kit::Entity<PictureInspection>, bool)>,
    syntax: Option<(
        Arc<gpui_kit::component::highlighter::HighlightTheme>,
        Arc<ContentDiffHighlights>,
    )>,
}

impl Render for CodeInspection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &cx.theme().highlight_theme;
        let enabled = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .is_none_or(|cfg| cfg.editor_diff_syntax_highlight);
        let syntax = if enabled {
            if self
                .syntax
                .as_ref()
                .is_none_or(|(cached, _)| !Arc::ptr_eq(cached, theme))
            {
                self.syntax = Some((
                    theme.clone(),
                    Arc::new(highlight_content_file(
                        &self.path,
                        self.code.text(Side::Old),
                        self.code.text(Side::New),
                        theme,
                    )),
                ));
            }
            self.syntax.as_ref().map(|(_, syntax)| syntax.clone())
        } else {
            None
        };
        let code = self.code.clone();
        let show_visual = self
            .visual
            .as_ref()
            .is_some_and(|(_, show_visual)| *show_visual);
        v_flex()
            .id("diff-container-code")
            .test_support()
            .size_full()
            .when_some(self.svg_failure, |view, failure| {
                view.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(super::diff_overlay::svg_failure_key(failure))),
                )
            })
            .when(self.visual.is_some(), |view| {
                view.child(
                    h_flex().gap_1().px_2().py_1().children(
                        [
                            ("diff-member-svg-code", L10nKey::DiffSvgCode, false),
                            ("diff-member-svg-visual", L10nKey::DiffSvgVisual, true),
                        ]
                        .map(|(id, label, target)| {
                            Button::new(id)
                                .xsmall()
                                .ghost()
                                .label(t(label))
                                .selected(show_visual == target)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some((_, show_visual)) = &mut this.visual {
                                        *show_visual = target;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
                )
            })
            .child(if show_visual {
                let (inspection, _) = self.visual.as_ref().expect("a visual member");
                inspection.clone().into_any_element()
            } else {
                list(self.rows.clone(), move |index, _, cx| {
                    member_code_row(&code, index, syntax.clone(), cx).into_any_element()
                })
                .flex_1()
                .min_h_0()
                .w_full()
                .into_any_element()
            })
    }
}

pub(crate) struct ContainerInspection {
    presentation: Arc<ContainerPresentation>,
    parents: Vec<(Arc<ContainerPresentation>, usize)>,
    selected: usize,
    grid: bool,
    detail: Option<AnyView>,
    sidebar_scroll: UniformListScrollHandle,
    detail_scroll: ScrollHandle,
}

impl ContainerInspection {
    pub(super) fn with_presentation(
        presentation: Arc<ContainerPresentation>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut inspection = Self {
            presentation,
            parents: Vec::new(),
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
        self.parents
            .first()
            .map_or(self.presentation.bytes, |(root, _)| root.bytes)
    }

    fn create_detail(&self, cx: &mut Context<Self>) -> Option<AnyView> {
        let member = self.presentation.members.get(self.selected)?;
        match &member.content {
            MemberInspection::Picture(picture) => {
                Some(cx.new(|_| PictureInspection::new(picture.clone())).into())
            }
            MemberInspection::Animation(animation) => Some(
                cx.new(|_| PictureInspection::animated(animation.clone()))
                    .into(),
            ),
            MemberInspection::Code(code, failure, visual) => {
                let visual = visual
                    .clone()
                    .map(|picture| (cx.new(|_| PictureInspection::new(picture)), false));
                Some(
                    cx.new(|_| CodeInspection {
                        path: member.id.clone(),
                        code: code.clone(),
                        rows: ListState::new(code.pairs().len(), ListAlignment::Top, px(256.)),
                        svg_failure: *failure,
                        visual,
                        syntax: None,
                    })
                    .into(),
                )
            }
            _ => None,
        }
    }

    fn open_nested(&mut self, cx: &mut Context<Self>) {
        let MemberInspection::Container(nested) = &self.presentation.members[self.selected].content
        else {
            return;
        };
        let nested = nested.clone();
        let parent = std::mem::replace(&mut self.presentation, nested);
        self.parents.push((parent, self.selected));
        self.switch_container(0, cx);
    }

    fn close_nested(&mut self, cx: &mut Context<Self>) {
        if let Some((parent, selected)) = self.parents.pop() {
            self.presentation = parent;
            self.switch_container(selected, cx);
        }
    }

    fn switch_container(&mut self, selected: usize, cx: &mut Context<Self>) {
        self.selected = selected;
        self.grid = false;
        self.detail = self.create_detail(cx);
        self.sidebar_scroll = UniformListScrollHandle::new();
        self.sidebar_scroll
            .scroll_to_item(selected, ScrollStrategy::Center);
        self.detail_scroll.set_offset(Default::default());
        cx.notify();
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
        let name = member_name(self.presentation.kind, member);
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

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(detail) = &self.detail {
            return detail.clone().into_any_element();
        }
        match &self.presentation.members[self.selected].content {
            MemberInspection::Notice(notice) => render_notice(*notice, self.presentation.kind, cx),
            MemberInspection::Binary(sizes) => {
                let size = |bytes: Option<usize>| {
                    bytes.map_or_else(
                        || "—".into(),
                        |bytes| {
                            t_fmt(
                                L10nKey::DiffArchiveByteSize,
                                &[("bytes", &bytes.to_string())],
                            )
                        },
                    )
                };
                let summary: SharedString = t_fmt(
                    L10nKey::DiffArchiveBinary,
                    &[
                        ("before", &size(sizes.before)),
                        ("after", &size(sizes.after)),
                    ],
                )
                .into();
                div()
                    .id("diff-container-binary")
                    .test_support()
                    .aria_label(summary.clone())
                    .p_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(summary)
                    .into_any_element()
            }
            MemberInspection::Container(_) => Button::new("diff-container-open-nested")
                .small()
                .outline()
                .label(t(L10nKey::DiffArchiveOpenNested))
                .on_click(cx.listener(|this, _, _, cx| this.open_nested(cx)))
                .into_any_element(),
            MemberInspection::Code(..)
            | MemberInspection::Picture(_)
            | MemberInspection::Animation(_) => unreachable!("entity-backed inspection"),
        }
    }
}

impl Render for ContainerInspection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presentation = &self.presentation;
        let unchanged = presentation.unchanged.to_string();
        let changed = presentation.members.len();
        let summary = SharedString::from(match presentation.kind {
            ContainerKind::Font => t_fmt(
                L10nKey::DiffContainerFontSummary,
                &[
                    ("changed", &presentation.font_glyphs.to_string()),
                    ("unchanged", &unchanged),
                    (
                        "metadata",
                        &(changed - presentation.font_glyphs).to_string(),
                    ),
                ],
            ),
            kind => t_fmt(
                match kind {
                    ContainerKind::Pdf => L10nKey::DiffContainerPdfSummary,
                    ContainerKind::Archive => L10nKey::DiffArchiveSummary,
                    _ => L10nKey::DiffContainerSummary,
                },
                &[("changed", &changed.to_string()), ("unchanged", &unchanged)],
            ),
        });
        let mut outer = v_flex()
            .id("diff-container-inspection")
            .test_support()
            .min_w_0()
            .w_full()
            .gap_2()
            .px_3()
            .py_2();
        if let Some((parent, selected)) = self.parents.last() {
            outer = outer.child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(
                        Button::new("diff-container-close-nested")
                            .small()
                            .ghost()
                            .label(t(L10nKey::DiffArchiveBack))
                            .on_click(cx.listener(|this, _, _, cx| this.close_nested(cx))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(parent.members[*selected].id.clone()),
                    ),
            );
        }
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
                    .child(
                        h_flex().flex_wrap().items_start().gap_2().p_1().children(
                            presentation
                                .members
                                .iter()
                                .enumerate()
                                .filter(|&(_, member)| {
                                    presentation.kind != ContainerKind::Font || member.font_glyph
                                })
                                .map(|(index, _)| self.render_member(index, cx)),
                        ),
                    ),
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
                                MemberInspection::Code(..)
                            ),
                            |detail| detail.overflow_y_scroll().track_scroll(&self.detail_scroll),
                        )
                        .child(self.render_detail(cx)),
                ),
        )
    }
}

fn member_name(kind: ContainerKind, member: &Member) -> SharedString {
    let id = &member.id;
    match kind {
        ContainerKind::Members | ContainerKind::Archive => id.clone(),
        ContainerKind::Pdf => t_fmt(L10nKey::DiffContainerPdfPage, &[("page", id.as_ref())]).into(),
        ContainerKind::Font if !member.font_glyph => t_fmt(
            L10nKey::DiffContainerFontMetadata,
            &[("table", id.as_ref())],
        )
        .into(),
        ContainerKind::Font => {
            if let Some(index) = id.strip_prefix("gid/") {
                t_fmt(L10nKey::DiffContainerFontGlyphId, &[("id", index)]).into()
            } else if let Some(name) = id.strip_prefix("glyph/") {
                SharedString::from(name.to_owned())
            } else {
                id.clone()
            }
        }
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
        MemberMagnitude::Code(lyrel_content_diff::ChangeMagnitude::Edited) => {
            Some(L10nKey::DiffArchiveEdited)
        }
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
        ContentNotice::IncompatibleSides if kind == ContainerKind::Archive => {
            L10nKey::DiffArchiveIncompatible
        }
        ContentNotice::IncompatibleSides if kind == ContainerKind::Font => {
            L10nKey::DiffContainerFontIncompatible
        }
        ContentNotice::IncompatibleSides => L10nKey::DiffPictureIncompatible,
        ContentNotice::PdfLocked => L10nKey::DiffContainerPdfLocked,
        ContentNotice::PdfInvalid => L10nKey::DiffContainerPdfInvalid,
        ContentNotice::PdfPageLimit => L10nKey::DiffContainerPdfPageLimit,
        ContentNotice::PdfRenderLimit => L10nKey::DiffContainerPdfRenderLimit,
        ContentNotice::PdfPageUnavailable => L10nKey::DiffContainerPdfPageUnavailable,
        ContentNotice::ArchiveInvalid => L10nKey::DiffArchiveInvalid,
        ContentNotice::ArchiveUnsafePath => L10nKey::DiffArchiveUnsafePath,
        ContentNotice::ArchiveUnsupportedEntry => L10nKey::DiffArchiveUnsupportedEntry,
        ContentNotice::ArchiveDuplicatePath => L10nKey::DiffArchiveDuplicatePath,
        ContentNotice::ArchiveMemberLimit => L10nKey::DiffArchiveMemberLimit,
        ContentNotice::ArchiveCountLimit => L10nKey::DiffArchiveCountLimit,
        ContentNotice::ArchiveBytesLimit => L10nKey::DiffArchiveBytesLimit,
        ContentNotice::ArchiveDepthLimit => L10nKey::DiffArchiveDepthLimit,
        ContentNotice::ArchivePreviewLimit => L10nKey::DiffArchivePreviewLimit,
        ContentNotice::FontInvalid => L10nKey::DiffContainerFontInvalid,
        ContentNotice::FontGlyphLimit => L10nKey::DiffContainerFontGlyphLimit,
        ContentNotice::FontGlyphUnavailable => L10nKey::DiffContainerFontGlyphUnavailable,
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

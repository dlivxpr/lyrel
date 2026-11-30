//! In-memory inventory and recursive comparison. Each side spends one budget
//! across its archive tree, including the bytes of embedded archive members.

mod inventory;
mod zip;

use super::{
    ContainerKind, ContentCode, ContentContainer, ContentDiff, ContentMember, ContentNotice,
    MemberMagnitude, MemberSizes, MemberStatus, compare_pictures, font, pdf,
};
use crate::svg::SourceDiff;
use crate::{ChangeMagnitude, ContentError};
pub(super) use inventory::detect;
use inventory::{Budget, Format, read};

const MAX_DEPTH: u8 = 4;
const PREVIEW_WORK_BYTES: usize = 128 * 1024 * 1024;

pub(super) fn compare(before: &[u8], after: &[u8]) -> Option<ContentContainer> {
    let formats = [detect(before), detect(after)];
    if formats.iter().all(Option::is_none) {
        return None;
    }
    let mut preview_work = PREVIEW_WORK_BYTES;
    Some(compare_archives(
        [before, after],
        formats,
        &mut [Budget::new(), Budget::new()],
        &mut preview_work,
        1,
    ))
}

fn compare_archives(
    sides: [&[u8]; 2],
    formats: [Option<Format>; 2],
    budgets: &mut [Budget; 2],
    preview_work: &mut usize,
    depth: u8,
) -> ContentContainer {
    let rejected = |notice| {
        let mut container = ContentContainer::new(Vec::new(), 0).with_kind(ContainerKind::Archive);
        container.notices.push(notice);
        container.magnitude = Some(MemberMagnitude::Code(ChangeMagnitude::Edited));
        container
    };
    if depth > MAX_DEPTH {
        return rejected(ContentNotice::ArchiveDepthLimit);
    }
    let before = read(sides[0], formats[0], &mut budgets[0]);
    let after = read(sides[1], formats[1], &mut budgets[1]);
    let (before, after) = match (before, after) {
        (Ok(before), Ok(after)) => (before, after),
        (before, after) => {
            // An incomplete inventory cannot establish added or removed members.
            let mut container =
                ContentContainer::new(Vec::new(), 0).with_kind(ContainerKind::Archive);
            for notice in [before.err(), after.err()].into_iter().flatten() {
                if !container.notices.contains(&notice) {
                    container.notices.push(notice);
                }
            }
            container.magnitude = Some(MemberMagnitude::Code(ChangeMagnitude::Edited));
            return container;
        }
    };
    let mut before = before.into_iter().peekable();
    let mut after = after.into_iter().peekable();
    let mut members = Vec::new();
    let mut unchanged = 0;
    loop {
        use std::cmp::Ordering::*;
        let order = match (before.peek(), after.peek()) {
            (Some((old, _)), Some((new, _))) => old.cmp(new),
            (Some(_), None) => Less,
            (None, Some(_)) => Greater,
            (None, None) => break,
        };
        let (path, status, old, new) = match order {
            Less => {
                let (path, bytes) = before.next().unwrap();
                (path, MemberStatus::Deleted, Some(bytes), None)
            }
            Greater => {
                let (path, bytes) = after.next().unwrap();
                (path, MemberStatus::Added, None, Some(bytes))
            }
            Equal => {
                let (path, old) = before.next().unwrap();
                let (_, new) = after.next().unwrap();
                if old == new {
                    unchanged += 1;
                    continue;
                }
                (path, MemberStatus::Modified, Some(old), Some(new))
            }
        };
        let content = compare_member(&path, old, new, budgets, preview_work, depth);
        members.push(ContentMember::new(path, status, content));
    }
    let magnitude = if members.iter().all(|member| {
        matches!(member.content, ContentDiff::Container(_))
            && member.magnitude == Some(MemberMagnitude::Code(ChangeMagnitude::Unchanged))
            && member.status == MemberStatus::Modified
    }) {
        ChangeMagnitude::Unchanged
    } else {
        ChangeMagnitude::Edited
    };
    let mut container = ContentContainer::new(members, unchanged).with_kind(ContainerKind::Archive);
    container.magnitude = Some(MemberMagnitude::Code(magnitude));
    container
}

fn compare_member(
    path: &str,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
    budgets: &mut [Budget; 2],
    preview_work: &mut usize,
    depth: u8,
) -> ContentDiff {
    let old = before.as_deref().unwrap_or_default();
    let new = after.as_deref().unwrap_or_default();
    let formats = [detect(old), detect(new)];
    if formats.iter().any(Option::is_some) {
        return ContentDiff::Container(Box::new(compare_archives(
            [old, new],
            formats,
            budgets,
            preview_work,
            depth + 1,
        )));
    }
    let sizes = MemberSizes {
        before: before.as_ref().map(Vec::len),
        after: after.as_ref().map(Vec::len),
    };
    if *preview_work == 0 {
        return ContentDiff::Notice(ContentNotice::ArchivePreviewLimit);
    }
    // Containers recurse like nested archives, spending the same shared
    // preview budget as every other member.
    if pdf::is_pdf(old) || pdf::is_pdf(new) {
        let container = pdf::compare(before.unwrap_or_default(), after.unwrap_or_default());
        let cost = container_work(&container);
        return bounded_preview(
            ContentDiff::Container(Box::new(container)),
            cost,
            preview_work,
        );
    }
    if font::is_font(old) || font::is_font(new) {
        let container = font::compare(old, new);
        let cost = container_work(&container);
        return bounded_preview(
            ContentDiff::Container(Box::new(container)),
            cost,
            preview_work,
        );
    }
    // Size and frame metadata price the comparison before any pixel is
    // decoded; an over-budget member degrades without doing the work.
    if let Some(estimate) = crate::picture::estimate_work(old, new)
        && estimate > *preview_work
    {
        return ContentDiff::Notice(ContentNotice::ArchivePreviewLimit);
    }
    if let Some(content) = compare_pictures(old, new) {
        let cost = match &content {
            ContentDiff::Picture(picture) => picture_work(picture),
            ContentDiff::Animation(animation) => {
                animation.steps().iter().fold(0usize, |work, step| {
                    work.saturating_add(picture_work(step.picture()))
                })
            }
            _ => 8 * 1024 * 1024,
        };
        return bounded_preview(content, cost, preview_work);
    }
    compare_source(
        path,
        before.unwrap_or_default(),
        after.unwrap_or_default(),
        sizes,
        preview_work,
    )
}

fn compare_source(
    path: &str,
    before: Vec<u8>,
    after: Vec<u8>,
    sizes: MemberSizes,
    preview_work: &mut usize,
) -> ContentDiff {
    let budget_before = *preview_work;
    let (code, svg_failure, svg_visual, visual_cost) =
        match crate::svg::compare_source_within(path, path, before, after, Some(preview_work)) {
            Ok(SourceDiff::Code(code)) => (code, None, None, 0),
            Ok(SourceDiff::Svg(svg)) => {
                let (code, visual) = svg.into_parts();
                match visual {
                    // Markup and rendered pixels travel together, exactly
                    // like a top-level SVG comparison. The visual half was
                    // already charged to the budget before rendering.
                    Ok(picture) => {
                        let reserved = budget_before - *preview_work;
                        let cost = picture_work(&picture).saturating_sub(reserved);
                        (code, None, Some(Box::new(picture)), cost)
                    }
                    Err(failure) => {
                        *preview_work = preview_work.saturating_sub(8 * 1024 * 1024);
                        (code, Some(failure), None, 0)
                    }
                }
            }
            Err(ContentError::OverBudget(_) | ContentError::Unsupported | ContentError::Binary) => {
                return ContentDiff::Binary(sizes);
            }
        };
    let ([before, after], [minimal, full]) = code.into_parts();
    let bytes = before.len() + after.len();
    let lines = [before.as_str(), after.as_str()]
        .iter()
        .map(|source| source.split_inclusive('\n').count())
        .sum::<usize>();
    let operations = minimal.operations.len() + full.operations.len();
    let cost = bytes + lines * 160 + operations * 128 + visual_cost;
    let mut code = ContentCode::new(before, after, minimal, full);
    code.svg_failure = svg_failure;
    code.svg_visual = svg_visual;
    bounded_preview(ContentDiff::Code(Box::new(code)), cost, preview_work)
}

fn bounded_preview(content: ContentDiff, cost: usize, remaining: &mut usize) -> ContentDiff {
    if let Some(left) = remaining.checked_sub(cost) {
        *remaining = left;
        content
    } else {
        *remaining = 0;
        ContentDiff::Notice(ContentNotice::ArchivePreviewLimit)
    }
}

fn picture_work(picture: &crate::picture::Picture) -> usize {
    let (w, h) = picture.dimensions();
    let display = w as usize * h as usize * 4;
    [picture.before(), picture.after()]
        .into_iter()
        .flatten()
        .fold(display, |cost, side| {
            let (w, h) = side.original_dimensions();
            cost + display.max(w as usize * h as usize * 4)
        })
}

/// The retained presentation cost of a nested container, mirroring how the
/// member previews charge the shared archive budget.
fn container_work(container: &ContentContainer) -> usize {
    container.members.iter().fold(0usize, |work, member| {
        let member_work = match &member.content {
            ContentDiff::Picture(picture) => picture_work(picture),
            ContentDiff::Animation(animation) => {
                animation.steps().iter().fold(0usize, |work, step| {
                    work.saturating_add(picture_work(step.picture()))
                })
            }
            ContentDiff::Container(nested) => container_work(nested),
            ContentDiff::Code(code) => code.before.len() + code.after.len(),
            ContentDiff::Binary(_) | ContentDiff::Notice(_) => 0,
        };
        work.saturating_add(member_work)
    })
}

use std::sync::Arc;

use image::RgbaImage;
use lyrel_document::pdf::{LoadError, PdfDocument, PdfPageEquality, bounded_scale};
use lyrel_document::state::CancelToken;

use super::{
    ContainerKind, ContentContainer, ContentDiff, ContentMember, ContentNotice, MemberStatus,
};
use crate::picture::{MAX_PICTURE_BYTES, PictureInput, RasterFormat, compare_picture};

const MAX_PAGES: usize = 200;
const MAX_RASTERS: usize = 400;
const MAX_RASTER_PIXELS: usize = 24 * 1024 * 1024;
const DISPLAY_EDGE: f32 = 960.0;
const DISPLAY_SCALE: f32 = 2.0;

pub(super) fn is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

pub(super) fn compare<T: AsRef<[u8]> + Into<Vec<u8>>>(before: T, after: T) -> ContentContainer {
    let mut result = ContentContainer::new(Vec::new(), 0).with_kind(ContainerKind::Pdf);
    let load = |bytes: T| {
        if bytes.as_ref().is_empty() {
            return Ok((None, false));
        }
        if !is_pdf(bytes.as_ref()) {
            return Err(ContentNotice::IncompatibleSides);
        }
        if bytes.as_ref().len() > MAX_PICTURE_BYTES {
            return Err(ContentNotice::PdfRenderLimit);
        }
        PdfDocument::load_for_comparison(Arc::new(bytes.into()), MAX_PAGES)
            .map(|(doc, truncated)| (Some(doc), truncated))
            .map_err(|error| match error {
                LoadError::Locked => ContentNotice::PdfLocked,
                LoadError::Other(_) => ContentNotice::PdfInvalid,
            })
    };
    let identical = before.as_ref() == after.as_ref();
    let (before, old_truncated) = match load(before) {
        Ok(parsed) => parsed,
        Err(notice) => {
            result.notices.push(notice);
            return result;
        }
    };
    if identical {
        result.unchanged = before.as_ref().map_or(0, PdfDocument::page_count);
        if old_truncated {
            result.notices.push(ContentNotice::PdfPageLimit);
        }
        return result;
    }
    let (after, new_truncated) = match load(after) {
        Ok(parsed) => parsed,
        Err(notice) => {
            result.notices.push(notice);
            return result;
        }
    };
    if old_truncated || new_truncated {
        result.notices.push(ContentNotice::PdfPageLimit);
    }

    let old_count = before.as_ref().map_or(0, PdfDocument::page_count);
    let new_count = after.as_ref().map_or(0, PdfDocument::page_count);
    let mut equality = before
        .as_ref()
        .zip(after.as_ref())
        .map(|(a, b)| PdfPageEquality::new(a, b));
    let mut candidates = Vec::new();
    let mut remaining_rasters = 0;
    for index in 0..old_count.max(new_count) {
        if equality
            .as_mut()
            .is_some_and(|equal| equal.is_unchanged(index))
        {
            result.unchanged += 1;
            continue;
        }
        let old = before.as_ref().filter(|_| index < old_count);
        let new = after.as_ref().filter(|_| index < new_count);
        candidates.push((index, old, new));
        remaining_rasters += usize::from(old.is_some()) + usize::from(new.is_some());
    }

    let cancel = CancelToken::new();
    let mut pixels_left = MAX_RASTER_PIXELS;
    let mut renders_left = MAX_RASTERS;
    for (index, old, new) in candidates {
        let status = match (old, new) {
            (Some(_), Some(_)) => MemberStatus::Modified,
            (Some(_), None) => MemberStatus::Deleted,
            (None, Some(_)) => MemberStatus::Added,
            (None, None) => unreachable!("candidate has a page"),
        };
        let page_sizes = [
            old.and_then(|doc| doc.page_size(index)),
            new.and_then(|doc| doc.page_size(index)),
        ];
        let scale = display_scale(page_sizes, pixels_left / remaining_rasters);
        let sides = page_sizes.iter().flatten().count();
        remaining_rasters -= sides;
        let content = match scale {
            Some((scale, pixels)) if renders_left >= sides && pixels <= pixels_left => {
                renders_left -= sides;
                pixels_left -= pixels;
                let picture = render(old, index, scale, &cancel).and_then(|old| {
                    render(new, index, scale, &cancel).and_then(|new| {
                        compare_picture(old, new).map_err(|_| ContentNotice::PdfPageUnavailable)
                    })
                });
                match picture {
                    Ok(picture)
                        if status == MemberStatus::Modified
                            && picture.stats().changed == 0
                            && page_sizes[0] == page_sizes[1] =>
                    {
                        result.unchanged += 1;
                        continue;
                    }
                    Ok(picture) => ContentDiff::Picture(Box::new(picture)),
                    Err(notice) => ContentDiff::Notice(notice),
                }
            }
            _ => ContentDiff::Notice(ContentNotice::PdfRenderLimit),
        };
        if let ContentDiff::Notice(notice) = content {
            if !result.notices.contains(&notice) {
                result.notices.push(notice);
            }
            // A failed two-sided comparison is neither changed nor unchanged.
            // Presence still establishes an addition/deletion independently.
            if status == MemberStatus::Modified {
                continue;
            }
        }
        result
            .members
            .push(ContentMember::new((index + 1).to_string(), status, content));
    }
    result
}

fn display_scale(
    sizes: [Option<(f32, f32)>; 2],
    max_pixels_per_raster: usize,
) -> Option<(f32, usize)> {
    let mut scale = DISPLAY_SCALE;
    for &(width, height) in sizes.iter().flatten() {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        scale = scale
            .min(DISPLAY_EDGE / width.max(height))
            .min((max_pixels_per_raster as f32 / width / height).sqrt());
    }
    let mut total = 0;
    for &dimensions @ (width, height) in sizes.iter().flatten() {
        let scale = bounded_scale(dimensions, scale);
        // Match hayro's allocation math after the document's scale clamp.
        let (width, height) = ((width * scale) as usize, (height * scale) as usize);
        if width == 0 || height == 0 || width.max(height) > DISPLAY_EDGE as usize {
            return None;
        }
        let pixels = width * height;
        if pixels > max_pixels_per_raster {
            return None;
        }
        total += pixels;
    }
    Some((scale, total))
}

fn render(
    doc: Option<&PdfDocument>,
    index: usize,
    scale: f32,
    cancel: &CancelToken,
) -> Result<Option<PictureInput>, ContentNotice> {
    doc.map(|doc| {
        let page = doc
            .render_page(index, scale, cancel)
            .map_err(|_| ContentNotice::PdfPageUnavailable)?;
        let image = RgbaImage::from_raw(page.width, page.height, page.rgba)
            .ok_or(ContentNotice::PdfPageUnavailable)?;
        Ok(PictureInput::new(RasterFormat::Pdf, image))
    })
    .transpose()
}

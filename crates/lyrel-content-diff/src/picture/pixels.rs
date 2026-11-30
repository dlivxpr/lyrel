use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use image::{Rgba, RgbaImage};

use super::{
    ChangeRegion, MAX_COMPARISON_EDGE, PictureInput, PictureMagnitude, PictureSide, PictureStats,
};

const MAX_REGIONS: usize = 128;
// Differences smaller than about 4% of the weighted color range stay out of
// region boxes, but remain in the count and heatmap for close inspection.
const VISIBLE: u8 = 10;

pub(crate) fn comparison_dimensions(old: (u32, u32), new: (u32, u32)) -> (u32, u32) {
    let common = (old.0.min(new.0), old.1.min(new.1));
    fit(common, (MAX_COMPARISON_EDGE, MAX_COMPARISON_EDGE))
}

/// The canvas for a single-sided picture.
pub(crate) fn single_dimensions(size: (u32, u32)) -> (u32, u32) {
    fit(size, (MAX_COMPARISON_EDGE, MAX_COMPARISON_EDGE))
}

fn fit(size: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    if size.0 <= bounds.0 && size.1 <= bounds.1 {
        return size;
    }
    let (w, h) = size;
    let (max_w, max_h) = bounds;
    if w * max_h > h * max_w {
        (max_w, (h * max_w).div_ceil(w).min(max_h))
    } else {
        ((w * max_h).div_ceil(h).min(max_w), max_h)
    }
}

pub(super) fn normalize(input: PictureInput, canvas: (u32, u32)) -> PictureSide {
    let original = input.pixels.dimensions();
    let rgba = if original == canvas {
        input.pixels.into_raw()
    } else {
        let fitted = fit(original, canvas);
        let offset = ((canvas.0 - fitted.0) / 2, (canvas.1 - fitted.1) / 2);
        let mut output = RgbaImage::new(canvas.0, canvas.1);
        for y in 0..fitted.1 {
            for x in 0..fitted.0 {
                output.put_pixel(
                    x + offset.0,
                    y + offset.1,
                    sample(&input.pixels, fitted, x, y),
                );
            }
        }
        output.into_raw()
    };
    PictureSide {
        format: input.format,
        original,
        rgba,
    }
}

/// Area resampling in premultiplied RGBA without an intermediate full-size
/// float buffer. Integer overlap weights in each axis preserve coverage.
fn sample(source: &RgbaImage, target: (u32, u32), x: u32, y: u32) -> Rgba<u8> {
    let (width, height) = source.dimensions();
    let (tx, ty) = target;
    let (left, right) = (x * width, (x + 1) * width);
    let (top, bottom) = (y * height, (y + 1) * height);
    let mut alpha = 0u64;
    let mut color = [0u64; 3];
    for sy in top / ty..bottom.div_ceil(ty) {
        let wy = bottom.min((sy + 1) * ty) - top.max(sy * ty);
        for sx in left / tx..right.div_ceil(tx) {
            let wx = right.min((sx + 1) * tx) - left.max(sx * tx);
            let pixel = source.get_pixel(sx, sy).0;
            let weight = u64::from(wx * wy) * u64::from(pixel[3]);
            alpha += weight;
            for (channel, value) in color.iter_mut().zip(pixel) {
                *channel += weight * u64::from(value);
            }
        }
    }
    if alpha == 0 {
        return Rgba([0, 0, 0, 0]);
    }
    let area = u64::from(width * height);
    Rgba([
        ((color[0] + alpha / 2) / alpha) as u8,
        ((color[1] + alpha / 2) / alpha) as u8,
        ((color[2] + alpha / 2) / alpha) as u8,
        ((alpha + area / 2) / area) as u8,
    ])
}

pub(super) fn compare(
    old: &PictureSide,
    new: &PictureSide,
    (w, h): (u32, u32),
) -> (PictureStats, PictureMagnitude, Vec<ChangeRegion>, Vec<u8>) {
    if old.rgba == new.rgba {
        let stats = PictureStats {
            compared: w * h,
            changed: 0,
            visible: 0,
            region_count: 0,
        };
        return (stats, PictureMagnitude::Invisible, Vec::new(), Vec::new());
    }
    let pairs = old
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(new.rgba.as_chunks::<4>().0);
    compare_deltas(pairs.map(|(a, b)| distance(*a, *b)), (w, h))
}

pub(super) fn compare_to_empty(
    side: &PictureSide,
    dimensions: (u32, u32),
) -> (PictureStats, Vec<ChangeRegion>, Vec<u8>) {
    let deltas = side
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| distance(*pixel, [0; 4]));
    let (stats, _, regions, heatmap) = compare_deltas(deltas, dimensions);
    (stats, regions, heatmap)
}

fn compare_deltas(
    deltas: impl Iterator<Item = u8>,
    (w, h): (u32, u32),
) -> (PictureStats, PictureMagnitude, Vec<ChangeRegion>, Vec<u8>) {
    let mut stats = PictureStats {
        compared: w * h,
        changed: 0,
        visible: 0,
        region_count: 0,
    };
    let mut heatmap = Vec::with_capacity(stats.compared as usize);
    let mut visible_energy = 0u64;
    for delta in deltas {
        heatmap.push(delta);
        stats.changed += u32::from(delta != 0);
        if delta >= VISIBLE {
            stats.visible += 1;
            visible_energy += u64::from(delta);
        }
    }
    let (regions, region_count) = if stats.visible == 0 {
        (Vec::new(), 0)
    } else {
        regions(&heatmap, w, h)
    };
    stats.region_count = region_count;
    let fraction = f64::from(stats.visible) / f64::from(stats.compared);
    let mean = visible_energy as f64 / f64::from(stats.visible.max(1));
    let magnitude = match (stats.changed, stats.visible) {
        (0, _) => PictureMagnitude::Invisible,
        (_, 0) => PictureMagnitude::Imperceptible,
        _ if fraction >= 0.90 && mean >= 72.0 => PictureMagnitude::Replaced,
        _ if fraction >= 0.35 && mean >= 32.0 => PictureMagnitude::Redrawn,
        _ if fraction < 0.005 && mean < 24.0 => PictureMagnitude::Artifacts,
        _ => PictureMagnitude::Edited,
    };
    if stats.changed == 0 {
        heatmap = Vec::new();
    }
    (stats, magnitude, regions, heatmap)
}

/// Weighted sRGB error on both dark and light backdrops. Testing both avoids
/// dropping a transparency change because it happens to match one surface.
fn distance(a: [u8; 4], b: [u8; 4]) -> u8 {
    if a == b {
        return 0;
    }
    let mut energy = 0u32;
    let alpha = i32::from(a[3]) - i32::from(b[3]);
    let mut effective = false;
    for (ix, weight) in [3, 6, 2].into_iter().enumerate() {
        let black = i32::from(a[ix]) * i32::from(a[3]) - i32::from(b[ix]) * i32::from(b[3]);
        let diff = black
            .unsigned_abs()
            .max((black - alpha * 255).unsigned_abs());
        effective |= diff != 0;
        let delta = diff.div_ceil(255);
        energy += weight * delta * delta;
    }
    if effective {
        ((energy / 11).isqrt() as u8).max(1)
    } else {
        0
    }
}

fn regions(map: &[u8], width: u32, height: u32) -> (Vec<ChangeRegion>, u32) {
    let stride = width as usize;
    // One bit per pixel plus a queue of frontier positions. A position is
    // enqueued at most once, even on a checkerboard of disconnected regions.
    let mut seen = vec![false; map.len()];
    let mut frontier = VecDeque::new();
    let mut largest = BinaryHeap::with_capacity(MAX_REGIONS + 1);
    let mut total = 0;
    for (start, &delta) in map.iter().enumerate() {
        if delta < VISIBLE || seen[start] {
            continue;
        }
        seen[start] = true;
        frontier.push_back(start as u32);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        let mut pixels = 0;
        while let Some(at) = frontier.pop_front() {
            let (x, y) = (at % width, at / width);
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
            pixels += 1;
            let mut visit = |next: usize| {
                if map[next] >= VISIBLE && !seen[next] {
                    seen[next] = true;
                    frontier.push_back(next as u32);
                }
            };
            let at = at as usize;
            if x > 0 {
                visit(at - 1);
            }
            if x + 1 < width {
                visit(at + 1);
            }
            if y > 0 {
                visit(at - stride);
            }
            if y + 1 < height {
                visit(at + stride);
            }
        }
        let w = right - left + 1;
        let h = bottom - top + 1;
        let area = w * h;
        // Largest bounding regions first, then deterministic reading order.
        let rank = (area, pixels, Reverse(top), Reverse(left), w, h);
        total += 1;
        if largest.len() < MAX_REGIONS {
            largest.push(Reverse(rank));
        } else if let Some(mut smallest) = largest.peek_mut()
            && rank > smallest.0
        {
            *smallest = Reverse(rank);
        }
    }
    let regions = largest
        .into_sorted_vec()
        .into_iter()
        .map(
            |Reverse((_, pixels, Reverse(y), Reverse(x), width, height))| ChangeRegion {
                x,
                y,
                width,
                height,
                pixels,
            },
        )
        .collect();
    (regions, total)
}

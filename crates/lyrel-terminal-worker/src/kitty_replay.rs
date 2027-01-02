//! Kitty Graphics Protocol PNG replay serializer for full reconnect snapshots.
//!
//! Within a bounded `8 MiB` total encoded PNG byte budget (prioritizing active-viewport
//! images and newest transmissions), emits:
//! 1. `U=1` virtual-placement image transmissions (`a=t,f=100,t=d,i=...,q=2`) and virtual
//!    placement registrations (`a=p,U=1,i=...,p=...,c=...,r=...,q=2`) **before**
//!    `FormatOptions::snapshot()`.
//! 2. Direct placement image transmissions (if not already emitted) and positioned direct
//!    placements (`a=p,i=...,C=1,...,q=2`) **after** `FormatOptions::snapshot()`, restoring
//!    cursor position and `Mode::ORIGIN`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::ExtendedColorType;
use image::ImageEncoder as _;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use rio_graphics::GraphicData;
use rio_vt::ansi::graphics::{KittyPlacement, StoredImage, VirtualPlacement};
use rio_vt::ansi::kitty_virtual::{IncompletePlacement, PLACEHOLDER as KITTY_PLACEHOLDER};
use rio_vt::crosswords::grid::{Dimensions, Grid};
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::square::{ContentTag, Square};
use rio_vt::crosswords::{Crosswords, Mode};
use rio_vt::event::EventListener;

/// Default maximum total encoded PNG bytes emitted per full reconnect snapshot (`8 MiB`).
pub const DEFAULT_SNAPSHOT_IMAGE_BUDGET_BYTES: usize = 8 * 1024 * 1024;

/// Maximum base64 payload bytes per Kitty APC chunk (`4096` per Kitty Graphics Protocol spec).
const KITTY_BASE64_CHUNK_BYTES: usize = 4096;

/// Serialized Kitty image replay prefix/suffix segments around `FormatOptions::snapshot()`.
#[derive(Debug, Default)]
pub(crate) struct KittyReplayPlan {
    /// Emitted before `FormatOptions::snapshot()` while the receiver starts on the primary screen.
    pub(crate) prefix: Vec<u8>,
    /// Emitted after `FormatOptions::snapshot()` on the active screen.
    pub(crate) suffix: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum ScreenSlot {
    Active,
    Inactive,
}

#[derive(Debug)]
struct ImageCandidate<'a> {
    screen: ScreenSlot,
    image_id: u32,
    in_active_viewport: bool,
    stored: &'a StoredImage,
}

/// Builds the Kitty PNG image replay plan for a full reconnect snapshot (`max_history_lines: None`).
pub(crate) fn build_kitty_replay_plan<U: EventListener>(
    cw: &Crosswords<U>,
    budget_bytes: usize,
    scroll_region_top_1based: Option<usize>,
) -> KittyReplayPlan {
    if budget_bytes == 0 {
        return KittyReplayPlan::default();
    }

    let is_alt = cw.mode().contains(Mode::ALT_SCREEN);
    let screen_lines = cw.grid.screen_lines();
    let history_size = cw.grid.history_size();
    let lines_evicted = cw.grid.lines_evicted();
    let viewport_top_abs = (lines_evicted + history_size as u64) as i64;

    // 1. Collect active-viewport virtual image IDs by scanning ONLY visible uncompressed rows.
    let viewport_u1_ids = collect_viewport_virtual_image_ids(&cw.grid);

    // 2. Collect live active-screen virtual placements and viewport-visible direct placements.
    let mut active_u1_placements: Vec<&VirtualPlacement> = cw
        .graphics
        .kitty_virtual_placements
        .values()
        .filter(|vp| cw.graphics.kitty_images.contains_key(&vp.image_id))
        .collect();
    active_u1_placements.sort_by_key(|vp| (vp.image_id, vp.placement_id));

    let mut active_direct_placements: Vec<(&KittyPlacement, usize)> = cw
        .graphics
        .kitty_placements
        .values()
        .filter_map(|p| {
            if !cw.graphics.kitty_images.contains_key(&p.image_id) {
                return None;
            }
            let screen_row = p.dest_row - viewport_top_abs;
            if screen_row < 0 || screen_row >= screen_lines as i64 {
                return None;
            }
            Some((p, screen_row as usize))
        })
        .collect();
    active_direct_placements.sort_by_key(|(p, _)| (p.z_index, p.image_id, p.placement_id));

    // 3. If currently on alt screen, also check primary (inactive) screen's live `U=1` images.
    let mut inactive_u1_placements: Vec<&VirtualPlacement> = if is_alt {
        cw.graphics
            .kitty_inactive_screen
            .kitty_virtual_placements
            .values()
            .filter(|vp| {
                cw.graphics
                    .kitty_inactive_screen
                    .kitty_images
                    .contains_key(&vp.image_id)
            })
            .collect()
    } else {
        Vec::new()
    };
    inactive_u1_placements.sort_by_key(|vp| (vp.image_id, vp.placement_id));

    if active_u1_placements.is_empty()
        && active_direct_placements.is_empty()
        && inactive_u1_placements.is_empty()
    {
        return KittyReplayPlan::default();
    }

    // 4. Build deduplicated image candidate list prioritized by:
    //    active screen > active viewport > newest transmission_time > highest image_id.
    let mut candidate_map: HashMap<(ScreenSlot, u32), ImageCandidate<'_>> = HashMap::new();

    for vp in &active_u1_placements {
        if let Some(stored) = cw.graphics.kitty_images.get(&vp.image_id) {
            let in_vp = viewport_u1_ids.contains(&vp.image_id);
            candidate_map
                .entry((ScreenSlot::Active, vp.image_id))
                .and_modify(|c| c.in_active_viewport |= in_vp)
                .or_insert(ImageCandidate {
                    screen: ScreenSlot::Active,
                    image_id: vp.image_id,
                    in_active_viewport: in_vp,
                    stored,
                });
        }
    }

    for (p, _) in &active_direct_placements {
        if let Some(stored) = cw.graphics.kitty_images.get(&p.image_id) {
            candidate_map
                .entry((ScreenSlot::Active, p.image_id))
                .and_modify(|c| c.in_active_viewport = true)
                .or_insert(ImageCandidate {
                    screen: ScreenSlot::Active,
                    image_id: p.image_id,
                    in_active_viewport: true,
                    stored,
                });
        }
    }

    for vp in &inactive_u1_placements {
        if let Some(stored) = cw
            .graphics
            .kitty_inactive_screen
            .kitty_images
            .get(&vp.image_id)
        {
            candidate_map
                .entry((ScreenSlot::Inactive, vp.image_id))
                .or_insert(ImageCandidate {
                    screen: ScreenSlot::Inactive,
                    image_id: vp.image_id,
                    in_active_viewport: false,
                    stored,
                });
        }
    }

    let mut candidates: Vec<ImageCandidate<'_>> = candidate_map.into_values().collect();
    candidates.sort_by(|a, b| {
        let a_active = a.screen == ScreenSlot::Active;
        let b_active = b.screen == ScreenSlot::Active;
        b_active
            .cmp(&a_active)
            .then_with(|| b.in_active_viewport.cmp(&a.in_active_viewport))
            .then_with(|| b.stored.transmission_time.cmp(&a.stored.transmission_time))
            .then_with(|| b.image_id.cmp(&a.image_id))
    });

    // 5. Encode PNGs in priority order within `budget_bytes`.
    let mut encoded_pngs: HashMap<(ScreenSlot, u32), Vec<u8>> = HashMap::new();
    let mut used_png_bytes = 0usize;

    for cand in candidates {
        let Some(png) = encode_rgba_as_png(&cand.stored.data) else {
            continue;
        };
        if used_png_bytes.saturating_add(png.len()) <= budget_bytes {
            used_png_bytes = used_png_bytes.saturating_add(png.len());
            encoded_pngs.insert((cand.screen, cand.image_id), png);
        }
    }

    if encoded_pngs.is_empty() {
        return KittyReplayPlan::default();
    }

    let mut prefix = String::new();
    let mut transmitted_active: HashSet<u32> = HashSet::new();

    // 6. Emit `U=1` virtual-placement images & registrations BEFORE `FormatOptions::snapshot()`.
    if !is_alt {
        // Primary screen is active: emit active `U=1` directly on primary screen.
        emit_u1_group(
            &mut prefix,
            ScreenSlot::Active,
            &active_u1_placements,
            &encoded_pngs,
            &mut transmitted_active,
        );
    } else {
        // Primary screen is inactive: emit primary `U=1` first on primary screen.
        let mut transmitted_inactive = HashSet::new();
        emit_u1_group(
            &mut prefix,
            ScreenSlot::Inactive,
            &inactive_u1_placements,
            &encoded_pngs,
            &mut transmitted_inactive,
        );

        // Temporarily enter alt screen to register alt-screen `U=1` images & virtual
        // placements before `FormatOptions::snapshot()`, which switches back into alt
        // screen and swaps this kitty state directly back into active view.
        let has_alt_u1 = active_u1_placements
            .iter()
            .any(|vp| encoded_pngs.contains_key(&(ScreenSlot::Active, vp.image_id)));
        if has_alt_u1 {
            prefix.push_str("\x1b[?1049h");
            emit_u1_group(
                &mut prefix,
                ScreenSlot::Active,
                &active_u1_placements,
                &encoded_pngs,
                &mut transmitted_active,
            );
            prefix.push_str("\x1b[?1049l");
        }
    }

    // 7. Emit active-screen direct placements AFTER `FormatOptions::snapshot()`.
    let mut suffix = String::new();
    let included_direct: Vec<(&KittyPlacement, usize)> = active_direct_placements
        .into_iter()
        .filter(|(p, _)| encoded_pngs.contains_key(&(ScreenSlot::Active, p.image_id)))
        .collect();

    if !included_direct.is_empty() {
        let origin_active = cw.mode().contains(Mode::ORIGIN);
        if origin_active {
            suffix.push_str("\x1b[?6l");
        }

        for (placement, screen_row) in &included_direct {
            if transmitted_active.insert(placement.image_id)
                && let Some(png) = encoded_pngs.get(&(ScreenSlot::Active, placement.image_id))
            {
                emit_kitty_png_transmit(&mut suffix, placement.image_id, png);
            }
            let row_1 = screen_row.saturating_add(1);
            let col_1 = placement.dest_col.saturating_add(1);
            let _ = write!(suffix, "\x1b[{row_1};{col_1}H");
            emit_kitty_direct_placement(&mut suffix, placement);
        }

        // Restore exact cursor position and ORIGIN mode.
        let cursor_row_0 = cw.grid.cursor.pos.row.0.max(0) as usize;
        let cursor_col_0 = cw.grid.cursor.pos.col.0;
        if origin_active {
            suffix.push_str("\x1b[?6h");
            let top_0 = scroll_region_top_1based.unwrap_or(1).saturating_sub(1);
            let rel_row_1 = cursor_row_0.saturating_sub(top_0).saturating_add(1);
            let col_1 = cursor_col_0.saturating_add(1);
            let _ = write!(suffix, "\x1b[{rel_row_1};{col_1}H");
        } else {
            let row_1 = cursor_row_0.saturating_add(1);
            let col_1 = cursor_col_0.saturating_add(1);
            let _ = write!(suffix, "\x1b[{row_1};{col_1}H");
        }
    }

    KittyReplayPlan {
        prefix: prefix.into_bytes(),
        suffix: suffix.into_bytes(),
    }
}

fn collect_viewport_virtual_image_ids(grid: &Grid<Square>) -> HashSet<u32> {
    let mut ids = HashSet::new();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    for row_idx in 0..rows {
        let line = Line(row_idx as i32);
        if !grid.header(line).kitty_virtual_placeholder() {
            continue;
        }
        let row = grid.row(line);
        let limit = row.len().min(cols);
        for col in 0..limit {
            let sq = row[Column(col)];
            if sq.content_tag() != ContentTag::Codepoint || sq.c() != KITTY_PLACEHOLDER {
                continue;
            }
            let style = grid.style_of(&sq);
            let marks = if sq.has_grapheme() {
                grid.marks_at(Pos::new(line, Column(col)))
            } else {
                &[]
            };
            let run =
                IncompletePlacement::from_cell(style.fg, style.underline_color, marks).complete();
            if run.image_id != 0 {
                ids.insert(run.image_id);
            }
        }
    }
    ids
}

fn emit_u1_group(
    out: &mut String,
    screen: ScreenSlot,
    placements: &[&VirtualPlacement],
    encoded_pngs: &HashMap<(ScreenSlot, u32), Vec<u8>>,
    transmitted: &mut HashSet<u32>,
) {
    for vp in placements {
        let Some(png) = encoded_pngs.get(&(screen, vp.image_id)) else {
            continue;
        };
        if transmitted.insert(vp.image_id) {
            emit_kitty_png_transmit(out, vp.image_id, png);
        }
        emit_kitty_virtual_placement(out, vp);
    }
}

fn encode_rgba_as_png(data: &GraphicData) -> Option<Vec<u8>> {
    if data.width == 0 || data.height == 0 {
        return None;
    }
    let width = u32::try_from(data.width).ok()?;
    let height = u32::try_from(data.height).ok()?;
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    if data.pixels.len() != expected {
        return None;
    }
    let mut png = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Sub);
    encoder
        .write_image(&data.pixels, width, height, ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

fn emit_kitty_png_transmit(out: &mut String, image_id: u32, png: &[u8]) {
    let encoded = BASE64_STANDARD.encode(png);
    if encoded.len() <= KITTY_BASE64_CHUNK_BYTES {
        let _ = write!(out, "\x1b_Ga=t,f=100,t=d,i={image_id},q=2;{encoded}\x1b\\");
        return;
    }
    let bytes = encoded.as_bytes();
    let total_chunks = bytes.len().div_ceil(KITTY_BASE64_CHUNK_BYTES);
    for (idx, chunk) in bytes.chunks(KITTY_BASE64_CHUNK_BYTES).enumerate() {
        let chunk_str = std::str::from_utf8(chunk).unwrap_or("");
        let more = usize::from(idx + 1 < total_chunks);
        if idx == 0 {
            let _ = write!(
                out,
                "\x1b_Ga=t,f=100,t=d,i={image_id},q=2,m={more};{chunk_str}\x1b\\"
            );
        } else {
            let _ = write!(out, "\x1b_Gm={more};{chunk_str}\x1b\\");
        }
    }
}

fn emit_kitty_virtual_placement(out: &mut String, vp: &VirtualPlacement) {
    let _ = write!(out, "\x1b_Ga=p,U=1,i={}", vp.image_id);
    if vp.placement_id != 0 {
        let _ = write!(out, ",p={}", vp.placement_id);
    }
    if vp.columns > 0 {
        let _ = write!(out, ",c={}", vp.columns);
    }
    if vp.rows > 0 {
        let _ = write!(out, ",r={}", vp.rows);
    }
    if vp.x > 0 {
        let _ = write!(out, ",x={}", vp.x);
    }
    if vp.y > 0 {
        let _ = write!(out, ",y={}", vp.y);
    }
    if vp.width > 0 {
        let _ = write!(out, ",w={}", vp.width);
    }
    if vp.height > 0 {
        let _ = write!(out, ",h={}", vp.height);
    }
    out.push_str(",q=2\x1b\\");
}

fn emit_kitty_direct_placement(out: &mut String, p: &KittyPlacement) {
    let _ = write!(out, "\x1b_Ga=p,i={},C=1", p.image_id);
    if p.placement_id != 0 {
        let _ = write!(out, ",p={}", p.placement_id);
    }
    if p.requested_columns > 0 {
        let _ = write!(out, ",c={}", p.requested_columns);
    }
    if p.requested_rows > 0 {
        let _ = write!(out, ",r={}", p.requested_rows);
    }
    if p.source_x > 0 {
        let _ = write!(out, ",x={}", p.source_x);
    }
    if p.source_y > 0 {
        let _ = write!(out, ",y={}", p.source_y);
    }
    if p.source_width > 0 {
        let _ = write!(out, ",w={}", p.source_width);
    }
    if p.source_height > 0 {
        let _ = write!(out, ",h={}", p.source_height);
    }
    if p.cell_x_offset > 0 {
        let _ = write!(out, ",X={}", p.cell_x_offset);
    }
    if p.cell_y_offset > 0 {
        let _ = write!(out, ",Y={}", p.cell_y_offset);
    }
    if p.z_index != 0 {
        let _ = write!(out, ",z={}", p.z_index);
    }
    out.push_str(",q=2\x1b\\");
}

pub(crate) mod snapshot;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lyrel_wire::holder::CHECKPOINT_BYTES;
use lyrel_wire::terminal::{
    GlyphColors, GlyphLayout, ImageRef, Placement, ResourceContent, ResourceId, Row, Size,
    TerminalModes, ViewportResources,
};
use rio_graphics::glyph::glyph_registry::{GlyphRegistry, StoredPayload};
use rio_graphics::{ColorType, GraphicData, atlas_image_key};
use rio_vt::ansi::glyph_protocol::{GlyphPayload, RegisterError};
use rio_vt::ansi::graphics::{kitty_display_size, resolve_source_rect};
use rio_vt::ansi::kitty_graphics_protocol::{DeleteRequest, KittyGraphicsState, PlacementRequest};
use rio_vt::config::colors::ColorRgb;

use crate::screen::Terminal;

const CELL_WIDTH: usize = 8;
const CELL_HEIGHT: usize = 16;
pub(crate) const MAX_AUTO_ID_CHECKPOINT: u32 = 4096;

#[derive(Default)]
struct GraphicsScreen {
    data: BTreeMap<ResourceId, (u64, Arc<GraphicData>)>,
    placements: BTreeMap<(ResourceId, u32), (Placement, Option<[u32; 2]>)>,
    virtual_placements: BTreeSet<(ResourceId, u32)>,
    internal_placement: u32,
}

#[derive(Default)]
pub(crate) struct Images {
    active: GraphicsScreen,
    inactive: GraphicsScreen,
    glyphs: Option<GlyphRegistry>,
    pub(crate) chunks: KittyGraphicsState,
    pub(crate) sixel: Option<Box<rio_vt::ansi::sixel::Parser>>,
    pub(crate) palette: Option<Vec<ColorRgb>>,
    pub(crate) last_id: u64,
    clock: u64,
    bytes: usize,
    auto_ids: u32,
}

impl GraphicsScreen {
    fn remove(&mut self, id: ResourceId) -> usize {
        self.placements.retain(|(graphic, _), _| *graphic != id);
        self.virtual_placements
            .retain(|(graphic, _)| *graphic != id);
        self.data
            .remove(&id)
            .map_or(0, |(_, image)| image.pixels.len())
    }

    fn eviction(&self) -> Option<(bool, u64, ResourceId)> {
        self.data
            .iter()
            .map(|(id, (stamp, _))| {
                let visible = self
                    .placements
                    .range((*id, 0)..=(*id, u32::MAX))
                    .next()
                    .is_some()
                    || self
                        .virtual_placements
                        .range((*id, 0)..=(*id, u32::MAX))
                        .next()
                        .is_some();
                (visible, *stamp, *id)
            })
            .min()
    }
}

impl Images {
    pub(crate) fn swap_screen(&mut self) {
        std::mem::swap(&mut self.active, &mut self.inactive);
    }

    pub(crate) fn primary_placements(
        &mut self,
        alternate_active: bool,
    ) -> impl Iterator<Item = &mut Placement> {
        let screen = if alternate_active {
            &mut self.inactive
        } else {
            &mut self.active
        };
        screen
            .placements
            .values_mut()
            .map(|(placement, _)| placement)
    }

    pub(crate) fn clear_inactive(&mut self) {
        self.bytes -= self
            .inactive
            .data
            .values()
            .map(|(_, image)| image.pixels.len())
            .sum::<usize>();
        self.inactive = GraphicsScreen::default();
    }

    pub(crate) fn can_checkpoint(&self) -> bool {
        self.sixel.is_none() && self.auto_ids <= MAX_AUTO_ID_CHECKPOINT
    }

    pub(crate) fn store_kitty(&mut self, image: GraphicData) {
        if let Some(index) = (image.id.get() as u32).checked_sub(0x8000_0000) {
            self.auto_ids = self.auto_ids.max(index.saturating_add(1));
        }
        self.store(ResourceId::Kitty(image.id.get() as u32), image);
    }

    fn store(&mut self, id: ResourceId, image: GraphicData) -> bool {
        let len = image.pixels.len();
        if len > CHECKPOINT_BYTES {
            return false;
        }
        if let Some((_, old)) = self.active.data.remove(&id) {
            self.bytes -= old.pixels.len();
        }
        while self.bytes + len > CHECKPOINT_BYTES {
            match (self.active.eviction(), self.inactive.eviction()) {
                (Some(a), Some(b)) if a < b => self.bytes -= self.active.remove(a.2),
                (_, Some(b)) => self.bytes -= self.inactive.remove(b.2),
                (Some(a), None) => self.bytes -= self.active.remove(a.2),
                (None, None) => {
                    unreachable!("graphic byte accounting disagrees with stored images")
                }
            }
        }
        for (_, (placement, requested)) in
            self.active.placements.range_mut((id, 0)..=(id, u32::MAX))
        {
            if let Some([columns, rows]) = requested {
                [placement.columns, placement.rows] = footprint(
                    &image,
                    placement.source,
                    *columns,
                    *rows,
                    placement.pixel_offset,
                )
                .unwrap_or_default();
            }
        }
        self.clock += 1;
        self.bytes += len;
        self.active.data.insert(id, (self.clock, Arc::new(image)));
        true
    }

    pub(crate) fn has_glyph(&self, cp: u32) -> bool {
        self.glyphs
            .as_ref()
            .is_some_and(|registry| registry.contains(cp))
    }
    pub(crate) fn has_kitty(&self, id: u32) -> bool {
        self.active.data.contains_key(&ResourceId::Kitty(id))
    }
    pub(crate) fn kitty_by_number(&self, number: u32) -> Option<u32> {
        // The parser resolves placement image numbers; decoded images carry their assigned ID.
        self.has_kitty(number).then_some(number)
    }
    pub(crate) fn has_kitty_placement(&self, image: u32, placement: u32) -> bool {
        let key = (ResourceId::Kitty(image), placement);
        self.active.placements.contains_key(&key) || self.active.virtual_placements.contains(&key)
    }

    pub(crate) fn image(&self, image: ImageRef) -> Option<Arc<GraphicData>> {
        let (generation, data) = self.active.data.get(&image.resource)?;
        (*generation == image.generation).then(|| data.clone())
    }

    pub(crate) fn resource(&self, id: ResourceId) -> Option<ResourceContent> {
        if let ResourceId::Glyph(cp) = id {
            let glyph = self.glyphs.as_ref()?.get(cp)?;
            let (outlines, colors) = match &*glyph.payload {
                StoredPayload::Glyf { glyf } => (vec![glyf.clone()], None),
                StoredPayload::ColrV0 { glyphs, colr, cpal }
                | StoredPayload::ColrV1 { glyphs, colr, cpal } => (
                    glyphs.clone(),
                    Some(GlyphColors {
                        version: u8::from(matches!(&*glyph.payload, StoredPayload::ColrV1 { .. })),
                        colr: colr.clone(),
                        cpal: cpal.clone(),
                    }),
                ),
            };
            return Some(ResourceContent::Glyph {
                units_per_em: glyph.upm,
                width: glyph.width,
                layout: GlyphLayout {
                    advance: glyph.layout.aw,
                    height: glyph.layout.lh,
                    ymin: glyph.layout.ymin,
                    size: glyph.layout.size as u8,
                    align_horizontal: glyph.layout.align_h as u8,
                    align_vertical: glyph.layout.align_v as u8,
                    padding: glyph.layout.pad.map(f32::to_bits),
                },
                outlines,
                colors,
            });
        }
        let (_, image) = self.active.data.get(&id)?;
        Some(ResourceContent::Pixels {
            width: image.width,
            height: image.height,
            channels: match image.color_type {
                ColorType::Rgb => 3,
                ColorType::Rgba => 4,
            },
            bytes: image.pixels.clone(),
        })
    }

    pub(crate) fn viewport(&self, size: Size, start: u64, rows: &[Row]) -> ViewportResources {
        let start = start as i64;
        let end = start + i64::from(size.rows);
        let mut placements: Vec<_> = self
            .active
            .placements
            .values()
            .map(|(p, _)| p)
            .filter(|p| {
                p.rows != 0
                    && p.columns != 0
                    && p.row < end
                    && p.row + i64::from(p.rows) > start
                    && p.column < usize::from(size.cols)
            })
            .cloned()
            .collect();
        placements.sort_by_key(|p| (p.z, p.row, p.column, p.graphic, p.id));
        let images = placements
            .iter()
            .filter_map(|placement| {
                let (generation, _) = self.active.data.get(&placement.graphic)?;
                Some(ImageRef {
                    resource: placement.graphic,
                    generation: *generation,
                })
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let glyphs = self.glyphs.as_ref().map_or_else(Vec::new, |registry| {
            rows.iter()
                .flat_map(|row| &row.runs)
                .flat_map(|run| &run.cells)
                .flat_map(|cell| cell.chars())
                .map(u32::from)
                .filter(|cp| registry.contains(*cp))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        });
        ViewportResources {
            placements,
            glyphs,
            revision: None,
            images,
        }
    }

    pub(crate) fn register_glyph(
        &mut self,
        cp: u32,
        payload: GlyphPayload,
        width: u8,
        layout: rio_graphics::glyph_layout::GlyphLayout,
    ) -> Result<(), RegisterError> {
        let (stored, upm) = match payload {
            GlyphPayload::Glyf { glyf, upm } => {
                rio_graphics::glyph::glyf_decode::decode(&glyf)
                    .map_err(|_| RegisterError::MalformedPayload)?;
                (StoredPayload::Glyf { glyf }, upm)
            }
            GlyphPayload::ColrV0 { container, upm } => (
                StoredPayload::ColrV0 {
                    glyphs: container.glyphs,
                    colr: container.colr,
                    cpal: container.cpal,
                },
                upm,
            ),
            GlyphPayload::ColrV1 { container, upm } => (
                StoredPayload::ColrV1 {
                    glyphs: container.glyphs,
                    colr: container.colr,
                    cpal: container.cpal,
                },
                upm,
            ),
        };
        self.glyphs
            .get_or_insert_with(GlyphRegistry::new)
            .register(cp, stored, upm, width, layout)
            .map(|_| ())
            .map_err(|_| RegisterError::OutOfNamespace)
    }

    pub(crate) fn clear_glyph(&mut self, cp: Option<u32>) {
        if let Some(registry) = &mut self.glyphs {
            if let Some(cp) = cp {
                registry.clear_one(cp);
            } else {
                registry.clear_all();
            }
        }
    }
}

fn footprint(
    image: &GraphicData,
    source: [u32; 4],
    columns: u32,
    rows: u32,
    offset: [u32; 2],
) -> Option<[u32; 2]> {
    let [x, y, w, h] = source;
    let (_, _, w, h) = resolve_source_rect(x, y, w, h, image.width, image.height)?;
    let (w, h) = kitty_display_size(w, h, columns, rows, CELL_WIDTH, CELL_HEIGHT);
    Some([
        (w + offset[0] as usize).div_ceil(CELL_WIDTH) as u32,
        (h + offset[1] as usize).div_ceil(CELL_HEIGHT) as u32,
    ])
}

impl Terminal {
    pub(crate) fn place_kitty(&mut self, request: PlacementRequest) -> bool {
        let graphic = ResourceId::Kitty(request.image_id);
        let Some((_, image)) = self.graphics.active.data.get(&graphic) else {
            return false;
        };
        if request.virtual_placement {
            self.graphics
                .active
                .virtual_placements
                .insert((graphic, request.placement_id));
            return true;
        }
        let source = [request.x, request.y, request.width, request.height];
        let pixel_offset = [request.cell_x_offset, request.cell_y_offset];
        let Some([columns, rows]) =
            footprint(image, source, request.columns, request.rows, pixel_offset)
        else {
            return false;
        };
        let id = if request.placement_id == 0 {
            self.graphics.active.internal_placement += 1;
            u32::MAX - self.graphics.active.internal_placement
        } else {
            request.placement_id
        };
        let row = self.range().end as i64 + self.screen.caret.row as i64;
        let column = self.screen.caret.col;
        self.graphics.active.placements.insert(
            (graphic, id),
            (
                Placement {
                    graphic,
                    id,
                    row,
                    column,
                    columns,
                    rows,
                    source,
                    pixel_offset,
                    z: request.z_index,
                },
                Some([request.columns, request.rows]),
            ),
        );
        if request.cursor_movement == 0 {
            for _ in 1..rows.min(u32::from(self.size.rows)) {
                self.linefeed();
            }
            self.goto(
                self.screen.caret.row,
                column.saturating_add(columns as usize),
            );
        }
        true
    }

    pub(crate) fn delete_kitty(&mut self, request: DeleteRequest) {
        let chosen = ResourceId::Kitty(if request.image_number > 0 {
            request.image_number
        } else {
            request.image_id
        });
        let col = request.x.saturating_sub(1) as usize;
        let row = self.range().end as i64 + i64::from(request.y.saturating_sub(1));
        let cursor = (
            self.range().end as i64 + self.screen.caret.row as i64,
            self.screen.caret.col,
        );
        let delete_at = |p: &Placement, row: i64, col: usize| {
            p.row <= row
                && row < p.row + i64::from(p.rows)
                && p.column <= col
                && col < p.column + p.columns as usize
        };
        let mut removed = BTreeSet::new();
        let mode = request.action.to_ascii_lowercase();
        self.graphics
            .active
            .placements
            .retain(|(id, placement), (p, _)| {
                if !matches!(id, ResourceId::Kitty(_)) {
                    return true;
                }
                let erase = match mode {
                    b'a' => true,
                    b'i' | b'n' => {
                        *id == chosen
                            && (request.placement_id == 0 || request.placement_id == *placement)
                    }
                    b'p' => delete_at(p, row, col),
                    b'c' => delete_at(p, cursor.0, cursor.1),
                    b'q' => p.z == request.z_index && delete_at(p, row, col),
                    b'x' => p.column <= col && col < p.column + p.columns as usize,
                    b'y' => p.row <= row && row < p.row + i64::from(p.rows),
                    b'z' => p.z == request.z_index,
                    b'r' => {
                        *id >= ResourceId::Kitty(request.x) && *id <= ResourceId::Kitty(request.y)
                    }
                    _ => false,
                };
                if erase && request.delete_data {
                    removed.insert(*id);
                }
                !erase
            });
        self.graphics
            .active
            .virtual_placements
            .retain(|(id, placement)| {
                !(mode == b'a'
                    || matches!(mode, b'i' | b'n')
                        && *id == chosen
                        && (request.placement_id == 0 || request.placement_id == *placement))
            });
        if request.delete_data {
            match mode {
                b'a' => removed.extend(
                    self.graphics
                        .active
                        .data
                        .keys()
                        .filter(|id| matches!(id, ResourceId::Kitty(_))),
                ),
                b'i' | b'n' => {
                    removed.insert(chosen);
                }
                b'r' => removed.extend(
                    self.graphics
                        .active
                        .data
                        .range(
                            ResourceId::Kitty(request.x)
                                ..=ResourceId::Kitty(request.y.max(request.x)),
                        )
                        .map(|(id, _)| *id),
                ),
                _ => {}
            }
            for id in removed {
                self.graphics.bytes -= self.graphics.active.remove(id);
            }
        }
    }

    pub(crate) fn atlas_image(
        &mut self,
        image: GraphicData,
        palette: Option<Vec<ColorRgb>>,
        movement: Option<u8>,
    ) {
        let columns = image.width.div_ceil(CELL_WIDTH) as u32;
        let rows = image.height.div_ceil(CELL_HEIGHT) as u32;
        if columns == 0 || rows == 0 {
            return;
        }
        let size = [0, 0, image.width as u32, image.height as u32];
        let id = self.graphics.last_id + 1;
        let graphic = ResourceId::Atlas(atlas_image_key(id));
        if !self.graphics.store(graphic, image) {
            return;
        }
        self.graphics.last_id = id;
        let row = self.range().end as i64 + self.screen.caret.row as i64;
        let column = self.screen.caret.col;
        self.graphics.active.placements.insert(
            (graphic, 0),
            (
                Placement {
                    graphic,
                    id: 0,
                    row,
                    column,
                    columns,
                    rows,
                    source: size,
                    pixel_offset: [0; 2],
                    z: 0,
                },
                None,
            ),
        );
        if !self.modes.contains(TerminalModes::SIXEL_PRIV_PALETTE) {
            self.graphics.palette = palette;
        }
        if movement != Some(1) {
            for _ in 1..rows.min(u32::from(self.size.rows)) {
                self.linefeed();
            }
            if self
                .modes
                .contains(TerminalModes::SIXEL_CURSOR_TO_THE_RIGHT)
            {
                self.goto(
                    self.screen.caret.row,
                    column.saturating_add(columns as usize),
                );
            } else if movement.is_none() {
                self.linefeed();
                self.goto(self.screen.caret.row, 0);
            }
        }
    }
}

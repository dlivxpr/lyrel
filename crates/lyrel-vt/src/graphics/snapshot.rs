use std::borrow::Cow;

use lyrel_wire::terminal::{GlyphLayout, Placement, ResourceContent, ResourceId};
use rio_graphics::glyph_layout::{GlyphAlignH, GlyphAlignV, GlyphSize};
use rio_graphics::{GraphicId, glyph::glyph_registry::GLOSSARY_CAPACITY};
use serde::{Deserialize, Serialize};

use super::{
    ColorRgb, ColorType, GlyphRegistry, GraphicData, GraphicsScreen, Images, StoredPayload,
};

#[derive(Serialize, Deserialize)]
struct Graphics<'a> {
    active: Screen<'a>,
    inactive: Screen<'a>,
    glyphs: Vec<(u32, ResourceContent)>,
    palette: Option<Vec<[u8; 3]>>,
    last_id: u64,
    clock: u64,
    auto_ids: u32,
}

#[derive(Serialize, Deserialize)]
struct Screen<'a> {
    data: Vec<(ResourceId, u64, Image<'a>)>,
    placements: Vec<(Placement, Option<[u32; 2]>)>,
    virtual_placements: Vec<(ResourceId, u32)>,
    internal_placement: u32,
}

#[derive(Serialize, Deserialize)]
struct Image<'a> {
    id: u64,
    width: usize,
    height: usize,
    rgba: bool,
    opaque: bool,
    pixels: Cow<'a, [u8]>,
}

impl<'a> From<&'a GraphicsScreen> for Screen<'a> {
    fn from(value: &'a GraphicsScreen) -> Self {
        let data = value
            .data
            .iter()
            .map(|(&id, (stamp, image))| {
                (
                    id,
                    *stamp,
                    Image {
                        id: image.id.get(),
                        width: image.width,
                        height: image.height,
                        rgba: image.color_type == ColorType::Rgba,
                        opaque: image.is_opaque,
                        pixels: Cow::Borrowed(&image.pixels),
                    },
                )
            })
            .collect();
        Self {
            data,
            placements: value.placements.values().cloned().collect(),
            virtual_placements: value.virtual_placements.iter().copied().collect(),
            internal_placement: value.internal_placement,
        }
    }
}

impl Screen<'_> {
    fn restore(self, bytes: &mut usize) -> Option<GraphicsScreen> {
        let mut screen = GraphicsScreen {
            internal_placement: self.internal_placement,
            ..Default::default()
        };
        for (resource, stamp, image) in self.data {
            let len = image
                .width
                .checked_mul(image.height)?
                .checked_mul(if image.rgba { 4 } else { 3 })?;
            if len == 0 || len != image.pixels.len() || *bytes + len > super::CHECKPOINT_BYTES {
                return None;
            }
            *bytes += len;
            let image = GraphicData {
                id: GraphicId::new(image.id),
                width: image.width,
                height: image.height,
                color_type: if image.rgba {
                    ColorType::Rgba
                } else {
                    ColorType::Rgb
                },
                pixels: image.pixels.into_owned(),
                is_opaque: image.opaque,
                resize: None,
                display_width: None,
                display_height: None,
                transmit_time: rio_graphics::time::Instant::now(),
            };
            if screen
                .data
                .insert(resource, (stamp, image.into()))
                .is_some()
            {
                return None;
            }
        }
        for (place, requested) in self.placements {
            if place.row.checked_add(i64::from(place.rows)).is_none()
                || screen
                    .placements
                    .insert((place.graphic, place.id), (place, requested))
                    .is_some()
            {
                return None;
            }
        }
        screen.virtual_placements = self.virtual_placements.into_iter().collect();
        Some(screen)
    }
}

pub(crate) fn serialize<S: serde::Serializer>(
    images: &Images,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut glyphs = Vec::new();
    if let Some(registry) = &images.glyphs {
        let mut order: Vec<_> = (0..GLOSSARY_CAPACITY as u16)
            .filter_map(|index| {
                let cp = registry.cp_for_index(index)?;
                Some((registry.get(cp)?.insertion_id, cp))
            })
            .collect();
        order.sort_unstable();
        for (_, cp) in order {
            if let Some(glyph) = images.resource(ResourceId::Glyph(cp)) {
                glyphs.push((cp, glyph));
            }
        }
    }
    Graphics {
        active: (&images.active).into(),
        inactive: (&images.inactive).into(),
        glyphs,
        palette: images.palette.as_ref().map(|palette| {
            palette
                .iter()
                .map(|&ColorRgb { r, g, b }| [r, g, b])
                .collect()
        }),
        last_id: images.last_id,
        clock: images.clock,
        auto_ids: images.auto_ids,
    }
    .serialize(serializer)
}

pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Images, D::Error> {
    let graphics = Graphics::deserialize(deserializer)?;
    graphics
        .restore()
        .ok_or_else(|| serde::de::Error::custom("invalid terminal graphics state"))
}

impl Graphics<'_> {
    fn restore(self) -> Option<Images> {
        let mut bytes = 0;
        let active = self.active.restore(&mut bytes)?;
        let inactive = self.inactive.restore(&mut bytes)?;
        if self.glyphs.len() > GLOSSARY_CAPACITY || self.auto_ids > super::MAX_AUTO_ID_CHECKPOINT {
            return None;
        }
        let mut images = Images {
            active,
            inactive,
            bytes,
            last_id: self.last_id,
            clock: self.clock,
            palette: self.palette.map(|palette| {
                palette
                    .into_iter()
                    .map(|[r, g, b]| ColorRgb { r, g, b })
                    .collect()
            }),
            auto_ids: self.auto_ids,
            ..Default::default()
        };
        for _ in 0..self.auto_ids {
            rio_vt::ansi::kitty_graphics_protocol::parse(
                &[b"G", b"a=t,q=2,f=24,s=1,v=1", b"AAAA"],
                &mut images.chunks,
            )?;
        }
        for (cp, content) in self.glyphs {
            let ResourceContent::Glyph {
                units_per_em,
                width,
                layout,
                mut outlines,
                colors,
            } = content
            else {
                return None;
            };
            let payload = match colors {
                None if outlines.len() == 1 => StoredPayload::Glyf {
                    glyf: outlines.pop()?,
                },
                Some(colors) if colors.version == 0 => StoredPayload::ColrV0 {
                    glyphs: outlines,
                    colr: colors.colr,
                    cpal: colors.cpal,
                },
                Some(colors) if colors.version == 1 => StoredPayload::ColrV1 {
                    glyphs: outlines,
                    colr: colors.colr,
                    cpal: colors.cpal,
                },
                _ => return None,
            };
            let registry = images.glyphs.get_or_insert_with(GlyphRegistry::new);
            if registry.contains(cp) {
                return None;
            }
            registry
                .register(cp, payload, units_per_em, width, restore_layout(layout)?)
                .ok()?;
        }
        Some(images)
    }
}

fn restore_layout(layout: GlyphLayout) -> Option<rio_graphics::glyph_layout::GlyphLayout> {
    use GlyphAlignH as H;
    use GlyphAlignV as V;
    use GlyphSize as Z;
    Some(rio_graphics::glyph_layout::GlyphLayout {
        aw: layout.advance,
        lh: layout.height,
        ymin: layout.ymin,
        size: *[Z::Height, Z::Advance, Z::Contain, Z::Cover, Z::Stretch]
            .get(layout.size as usize)?,
        align_h: *[H::Start, H::Center, H::End].get(layout.align_horizontal as usize)?,
        align_v: *[V::Start, V::Center, V::End, V::Baseline].get(layout.align_vertical as usize)?,
        pad: layout.padding.map(f32::from_bits),
    })
}

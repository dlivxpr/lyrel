use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::{App, Bounds, Corners, Pixels, RenderImage, Size, Window, point, px, size};
use lyrel_client::TerminalClient;
use lyrel_terminal::glyph::GlyphView;
use lyrel_wire::terminal::{ImageRef, Placement, ResourceContent, ResourceId};
use rio_graphics::glyph::glyf_decode;
use rio_graphics::glyph_layout::{GlyphAlignH, GlyphAlignV, GlyphLayout, GlyphSize};
use smallvec::SmallVec;

struct Image {
    data: Arc<RenderImage>,
    width: u32,
    height: u32,
}

#[derive(Default)]
pub(super) struct Graphics {
    revision: Option<u64>,
    placements: Vec<Placement>,
    images: BTreeMap<ResourceId, Arc<Image>>,
    glyphs: BTreeMap<u32, Arc<GlyphView>>,
    generations: Vec<ImageRef>,
}

impl Graphics {
    pub(super) fn read(
        client: &mut TerminalClient,
        previous: Option<&Arc<Self>>,
        mut completed: Option<(ImageRef, ResourceContent)>,
    ) -> Arc<Self> {
        let resources = client.resources();
        let revision = resources.revision;
        let reuse = previous.filter(|old| revision.is_some() && old.revision == revision);
        if let Some(old) = reuse.filter(|old| {
            old.placements == resources.placements
                && old.generations == resources.images
                && old
                    .placements
                    .iter()
                    .all(|p| old.images.contains_key(&p.graphic))
                && resources.glyphs.len() == old.glyphs.len()
                && resources
                    .glyphs
                    .iter()
                    .all(|cp| old.glyphs.contains_key(cp))
        }) {
            return old.clone();
        }
        let placements = resources.placements.clone();
        let visible_glyphs = resources.glyphs.clone();
        let generations = resources.images.clone();
        let mut images = BTreeMap::new();
        for placement in &placements {
            let id = placement.graphic;
            if images.contains_key(&id) {
                continue;
            }
            let generation = generations
                .iter()
                .find(|image| image.resource == id)
                .copied();
            let image = if let Some(generation) = generation
                && let TerminalClient::Push(push) = client
            {
                let new = completed
                    .take_if(|(image, _)| *image == generation)
                    .and_then(|(_, data)| Image::from_content(data))
                    .map(Arc::new);
                let image = new
                    .or_else(|| {
                        previous
                            .filter(|old| old.generations.contains(&generation))
                            .and_then(|old| old.images.get(&id).cloned())
                    })
                    .or_else(|| {
                        push.with_local_image(generation, Image::from_mapping)
                            .ok()
                            .flatten()
                            .flatten()
                            .map(Arc::new)
                    });
                if image.is_none() {
                    let _ = push.start_image(generation);
                }
                image
            } else {
                reuse
                    .and_then(|old| old.images.get(&id).cloned())
                    .or_else(|| Image::read(client, id).map(Arc::new))
            };
            if let Some(image) = image {
                images.insert(id, image);
            }
        }
        let glyphs = visible_glyphs
            .into_iter()
            .filter_map(|cp| {
                let glyph = reuse
                    .and_then(|old| old.glyphs.get(&cp).cloned())
                    .or_else(|| registered_glyph(client, cp).map(Arc::new))?;
                Some((cp, glyph))
            })
            .collect();
        Arc::new(Self {
            revision,
            placements,
            images,
            glyphs,
            generations,
        })
    }

    pub(super) fn glyph(&self, cp: u32) -> Option<&GlyphView> {
        self.glyphs.get(&cp).map(Arc::as_ref)
    }

    pub(super) fn retire(&self, next: Option<&Self>, cx: &mut App) {
        for (&id, image) in &self.images {
            if !next
                .and_then(|next| next.images.get(&id))
                .is_some_and(|new| Arc::ptr_eq(image, new))
            {
                cx.drop_image(image.data.clone(), None);
            }
        }
    }

    pub(super) fn paint(
        &self,
        clip: Bounds<Pixels>,
        cell: Size<Pixels>,
        history_end: i64,
        z: Range<i64>,
        window: &mut Window,
    ) {
        for placement in &self.placements {
            if !z.contains(&i64::from(placement.z)) {
                continue;
            }
            let Some(image) = self.images.get(&placement.graphic) else {
                continue;
            };
            let [x, y, width, height] = placement.source;
            let crop_extent = |requested: u32, available: u32| {
                if requested == 0 {
                    available
                } else {
                    requested.min(available)
                }
            };
            let width = crop_extent(width, image.width.saturating_sub(x));
            let height = crop_extent(height, image.height.saturating_sub(y));
            if width == 0 || height == 0 {
                continue;
            }
            let [dx, dy] = placement.pixel_offset;
            let scale = window.scale_factor();
            let dx = px(dx as f32 / scale);
            let dy = px(dy as f32 / scale);
            let available_width = cell.width * placement.columns as f32 - dx;
            let available_height = cell.height * placement.rows as f32 - dy;
            let (sx, sy) = if matches!(placement.graphic, ResourceId::Kitty(_)) {
                let fit = (available_width / width as f32).min(available_height / height as f32);
                (fit, fit)
            } else {
                (
                    available_width / width as f32,
                    available_height / height as f32,
                )
            };
            if sx <= px(0.) || sy <= px(0.) {
                continue;
            }
            let origin = point(
                clip.origin.x + cell.width * placement.column as f32 + dx,
                clip.origin.y + cell.height * (placement.row - history_end) as f32 + dy,
            );
            let crop = Bounds::new(origin, size(sx * width as f32, sy * height as f32));
            let visible = crop.intersect(&clip);
            if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                continue;
            }
            let full = Bounds::new(
                point(origin.x - sx * x as f32, origin.y - sy * y as f32),
                size(sx * image.width as f32, sy * image.height as f32),
            );
            window.paint_layer(visible, |window| {
                let _ = window.paint_image(
                    visible,
                    full,
                    Corners::default(),
                    image.data.clone(),
                    0,
                    false,
                );
            });
        }
    }
}

impl Image {
    fn read(client: &mut TerminalClient, id: ResourceId) -> Option<Self> {
        Self::from_content(client.resource(id).ok()?)
    }

    fn from_mapping(header: lyrel_wire::push::ImageHeader, pixels: &[u8]) -> Option<Self> {
        let count = header.width.checked_mul(header.height)?;
        if count == 0 || count.checked_mul(header.channels.into())? != pixels.len() {
            return None;
        }
        let mut bytes = Vec::with_capacity(count.checked_mul(4)?);
        match header.channels {
            3 => {
                for &[r, g, b] in pixels.as_chunks::<3>().0 {
                    bytes.extend([b, g, r, 255]);
                }
            }
            4 => {
                for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
                    bytes.extend([b, g, r, a]);
                }
            }
            _ => return None,
        }
        Self::from_bgra(header.width, header.height, bytes)
    }

    fn from_content(content: ResourceContent) -> Option<Self> {
        let ResourceContent::Pixels {
            width,
            height,
            channels,
            mut bytes,
        } = content
        else {
            return None;
        };
        let pixels = width.checked_mul(height)?;
        if pixels == 0 || bytes.len() != pixels.checked_mul(channels.into())? {
            return None;
        }
        match channels {
            3 => {
                let mut rgba = Vec::with_capacity(pixels.checked_mul(4)?);
                for &[r, g, b] in bytes.as_chunks::<3>().0 {
                    rgba.extend([b, g, r, 255]);
                }
                bytes = rgba;
            }
            4 => {
                for pixel in bytes.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            _ => return None,
        }
        Self::from_bgra(width, height, bytes)
    }

    fn from_bgra(width: usize, height: usize, bytes: Vec<u8>) -> Option<Self> {
        let width = width.try_into().ok()?;
        let height = height.try_into().ok()?;
        let rgba = image::RgbaImage::from_raw(width, height, bytes)?;
        let data = RenderImage::new(SmallVec::from_elem(image::Frame::new(rgba), 1));
        Some(Self {
            data: Arc::new(data),
            width,
            height,
        })
    }
}

fn registered_glyph(client: &mut TerminalClient, cp: u32) -> Option<GlyphView> {
    let ResourceContent::Glyph {
        units_per_em,
        width,
        layout,
        outlines,
        colors: None,
    } = client.resource(ResourceId::Glyph(cp)).ok()?
    else {
        return None;
    };
    let outline = glyf_decode::decode(outlines.first()?).ok()?;
    Some(GlyphView {
        revision: 0,
        outline: Arc::new(outline),
        upm: units_per_em,
        width,
        layout: GlyphLayout {
            aw: layout.advance,
            lh: layout.height,
            ymin: layout.ymin,
            size: *[
                GlyphSize::Height,
                GlyphSize::Advance,
                GlyphSize::Contain,
                GlyphSize::Cover,
                GlyphSize::Stretch,
            ]
            .get(layout.size as usize)?,
            align_h: *[GlyphAlignH::Start, GlyphAlignH::Center, GlyphAlignH::End]
                .get(layout.align_horizontal as usize)?,
            align_v: *[
                GlyphAlignV::Start,
                GlyphAlignV::Center,
                GlyphAlignV::End,
                GlyphAlignV::Baseline,
            ]
            .get(layout.align_vertical as usize)?,
            pad: layout.padding.map(f32::from_bits),
        },
    })
}

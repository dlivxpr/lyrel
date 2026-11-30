use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use image::RgbaImage;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, Hinting, OutlineGlyphCollection, OutlinePen};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Transform};
use ttf_parser::{Face, GlyphId};

use crate::picture::{PictureInput, RasterFormat, compare_picture};

use super::{ContentDiff, ContentNotice};

const EDGE: u32 = 64;
const NOMINAL_EM: f32 = 48.0;
const MAX_OUTLINE_SCRATCH: usize = 512 * 1024;
const MAX_PATH_COMMANDS: usize = 24_000;
/// Per-side cumulative draw memory spent proving glyphs unchanged. The
/// 500-member output cap says nothing about this work: a full CJK font needs
/// a few hundred MiB, while 65,535 maximal glyphs would need ~32 GiB.
const MAX_FINGERPRINT_WORK: usize = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Metrics {
    pub(super) units_per_em: u16,
    advance_width: Option<u16>,
    left_bearing: Option<i16>,
    advance_height: Option<u16>,
    top_bearing: Option<i16>,
    vertical_origin: Option<i16>,
}

impl Metrics {
    pub(super) fn new(face: &Face<'_>, id: GlyphId) -> Self {
        Self {
            units_per_em: face.units_per_em(),
            advance_width: face.glyph_hor_advance(id),
            left_bearing: face.glyph_hor_side_bearing(id),
            advance_height: face.glyph_ver_advance(id),
            top_bearing: face.glyph_ver_side_bearing(id),
            vertical_origin: face.glyph_y_origin(id),
        }
    }

    pub(super) fn horizontal(self) -> Option<(Option<u16>, Option<i16>, Option<i16>)> {
        (self.advance_width.is_some() || self.left_bearing.is_some()).then_some((
            self.advance_width,
            self.left_bearing,
            None,
        ))
    }

    pub(super) fn vertical(self) -> Option<(Option<u16>, Option<i16>, Option<i16>)> {
        (self.advance_height.is_some()
            || self.top_bearing.is_some()
            || self.vertical_origin.is_some())
        .then_some((self.advance_height, self.top_bearing, self.vertical_origin))
    }
}

pub(super) struct Outlines<'a> {
    glyphs: OutlineGlyphCollection<'a>,
    scratch: Vec<u8>,
    fingerprint_work: usize,
}

impl<'a> Outlines<'a> {
    pub(super) fn new(glyphs: OutlineGlyphCollection<'a>) -> Self {
        Self {
            glyphs,
            scratch: Vec::new(),
            fingerprint_work: MAX_FINGERPRINT_WORK,
        }
    }

    fn draw(&mut self, id: GlyphId, pen: &mut impl OutlinePen) -> Option<()> {
        self.draw_metered(id, pen, false)
    }

    fn draw_metered(
        &mut self,
        id: GlyphId,
        pen: &mut impl OutlinePen,
        meter: bool,
    ) -> Option<()> {
        let Some(glyph) = self.glyphs.get(skrifa::GlyphId::new(u32::from(id.0))) else {
            // A glyph may be intentionally empty (for example a space).
            return self.glyphs.format().map(|_| ());
        };
        let bytes = glyph.draw_memory_size(Hinting::None);
        if bytes > MAX_OUTLINE_SCRATCH {
            return None;
        }
        if meter {
            // Charge the expansion before paying for it; an exhausted ledger
            // stops proof-of-unchanged work instead of degrading into the
            // changed-member path.
            if bytes > self.fingerprint_work {
                self.fingerprint_work = 0;
                return None;
            }
            self.fingerprint_work -= bytes;
        }
        if bytes > self.scratch.len() {
            self.scratch.resize(bytes, 0);
        }
        glyph
            .draw(
                DrawSettings::unhinted(Size::unscaled(), LocationRef::default())
                    .with_memory(Some(&mut self.scratch)),
                pen,
            )
            .ok()?;
        Some(())
    }

    pub(super) fn fingerprint(&mut self, id: GlyphId) -> Option<u64> {
        let mut pen = Fingerprint(DefaultHasher::new());
        self.draw_metered(id, &mut pen, true)?;
        Some(pen.0.finish())
    }

    /// The work ledger is spent: further fingerprints are refused.
    pub(super) fn fingerprint_work_exhausted(&self) -> bool {
        self.fingerprint_work == 0
    }

    fn path(&mut self, id: GlyphId) -> Option<Option<Path>> {
        let mut pen = PathPen::default();
        self.draw(id, &mut pen)?;
        (pen.1 <= MAX_PATH_COMMANDS).then(|| pen.0.finish())
    }
}

struct Fingerprint(DefaultHasher);

impl Fingerprint {
    fn command<const N: usize>(&mut self, verb: u8, coordinates: [f32; N]) {
        verb.hash(&mut self.0);
        for coordinate in coordinates {
            let bits = if coordinate == 0.0 {
                0
            } else {
                coordinate.to_bits()
            };
            bits.hash(&mut self.0);
        }
    }
}

impl OutlinePen for Fingerprint {
    fn move_to(&mut self, x: f32, y: f32) {
        self.command(0, [x, y]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.command(1, [x, y]);
    }
    fn quad_to(&mut self, x0: f32, y0: f32, x: f32, y: f32) {
        self.command(2, [x0, y0, x, y]);
    }
    fn curve_to(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) {
        self.command(3, [x0, y0, x1, y1, x, y]);
    }
    fn close(&mut self) {
        self.command(4, []);
    }
}

#[derive(Default)]
struct PathPen(PathBuilder, usize);

impl PathPen {
    fn push(&mut self, command: impl FnOnce(&mut PathBuilder)) {
        self.1 += 1;
        if self.1 <= MAX_PATH_COMMANDS {
            command(&mut self.0);
        }
    }
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.push(|path| path.move_to(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.push(|path| path.line_to(x, y));
    }
    fn quad_to(&mut self, x0: f32, y0: f32, x: f32, y: f32) {
        self.push(|path| path.quad_to(x0, y0, x, y));
    }
    fn curve_to(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) {
        self.push(|path| path.cubic_to(x0, y0, x1, y1, x, y));
    }
    fn close(&mut self) {
        self.push(PathBuilder::close);
    }
}

type Side<'a, 'font> = (&'a mut Outlines<'font>, (GlyphId, u16));

pub(super) fn compare(before: Option<Side<'_, '_>>, after: Option<Side<'_, '_>>) -> ContentDiff {
    match compare_paths(before, after) {
        Some(diff) => diff,
        None => ContentDiff::Notice(ContentNotice::FontGlyphUnavailable),
    }
}

fn scaled_path(side: Option<Side<'_, '_>>) -> Option<Option<(Path, f32)>> {
    match side {
        Some((outlines, (id, units_per_em))) => Some(
            outlines
                .path(id)?
                .map(|path| (path, NOMINAL_EM / f32::from(units_per_em))),
        ),
        None => Some(None),
    }
}

fn compare_paths(before: Option<Side<'_, '_>>, after: Option<Side<'_, '_>>) -> Option<ContentDiff> {
    let paths = [scaled_path(before)?, scaled_path(after)?];
    let mut bounds = paths.iter().flatten().map(|(path, scale)| {
        let bounds = path.bounds();
        Rect::from_ltrb(
            bounds.left() * scale,
            bounds.top() * scale,
            bounds.right() * scale,
            bounds.bottom() * scale,
        )
    });
    let (fit, dx, dy) = if let Some(first) = bounds.next() {
        let union = bounds.try_fold(first?, |union, next| union.join(&next?))?;
        let fit = ((EDGE as f32 - 8.0) / union.width().max(union.height())).min(1.0);
        (
            fit,
            (EDGE as f32 - (union.left() + union.right()) * fit) * 0.5,
            (EDGE as f32 + (union.top() + union.bottom()) * fit) * 0.5,
        )
    } else {
        (1.0, 0.0, 0.0)
    };
    // Both sides use a white proofing canvas for readable monochrome outlines
    // in any theme. A missing glyph leaves the canvas blank in every mode.
    let [before, after] = paths.map(|path| {
        let mut pixmap = Pixmap::new(EDGE, EDGE).expect("fixed glyph canvas");
        pixmap.fill(tiny_skia::Color::WHITE);
        if let Some((path, scale)) = path {
            let paint = Paint::default();
            let scale = scale * fit;
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::from_row(scale, 0.0, 0.0, -scale, dx, dy),
                None,
            );
        }
        let image = RgbaImage::from_raw(EDGE, EDGE, pixmap.take()).expect("fixed RGBA lengths");
        Some(PictureInput::new(RasterFormat::Font, image))
    });
    compare_picture(before, after)
        .ok()
        .map(|picture| ContentDiff::Picture(Box::new(picture)))
}

#[cfg(test)]
mod tests {
    use skrifa::{FontRef, MetadataProvider as _};

    use super::*;

    #[allow(dead_code)]
    mod fixture {
        include!("../../../tests/fixtures/font.rs");
    }

    fn outlines(bytes: &[u8]) -> Outlines<'_> {
        let font = FontRef::new(bytes).unwrap();
        Outlines::new(font.outline_glyphs())
    }

    #[test]
    fn the_fingerprint_ledger_bounds_proof_of_unchanged_work() {
        let bytes = fixture::truetype("Ledger", &[(65, 300, 600), (66, 300, 600)]);
        let mut metered = outlines(&bytes);
        assert!(metered.fingerprint(GlyphId(1)).is_some());
        assert!(!metered.fingerprint_work_exhausted());

        // A ledger smaller than one outline refuses the draw and reports
        // exhaustion instead of silently paying for the expansion.
        let mut metered = outlines(&bytes);
        metered.fingerprint_work = 1;
        assert!(metered.fingerprint(GlyphId(1)).is_none());
        assert!(metered.fingerprint_work_exhausted());
        assert!(metered.fingerprint(GlyphId(2)).is_none());
    }
}

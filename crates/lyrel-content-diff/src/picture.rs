//! Perceptual Picture comparisons shared by raster files and rendered members.

use image::{ImageFormat, RgbaImage};
use lyrel_document::image::{MAX_PIXELS, raster};
use serde::{Deserialize, Serialize};

pub mod animation;
mod pixels;

pub const MAX_PICTURE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_COMPARISON_EDGE: u32 = 4096;
pub const PICTURE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RasterFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Ico,
    Tiff,
    Svg,
    Pdf,
    Font,
}

impl RasterFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
            Self::Ico => "ICO",
            Self::Tiff => "TIFF",
            Self::Svg => "SVG",
            Self::Pdf => "PDF",
            Self::Font => "Font",
        }
    }
}

/// Only signatures owned by the still-raster decoder. Path names do not enter
/// this decision. SVG, PDF and glyph rasters use the decoded-pixel interface.
pub fn raster_format(bytes: &[u8]) -> Option<RasterFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => RasterFormat::Png,
        [0xff, 0xd8, 0xff, ..] => RasterFormat::Jpeg,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => RasterFormat::Gif,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => RasterFormat::WebP,
        [b'B', b'M', ..]
            if bytes.get(14..18).is_some_and(|dib| {
                matches!(
                    u32::from_le_bytes(dib.try_into().expect("four bytes")),
                    12 | 16 | 40 | 52 | 56 | 64 | 108 | 124
                )
            }) =>
        {
            RasterFormat::Bmp
        }
        [0, 0, 1, 0, ..] => RasterFormat::Ico,
        [b'I', b'I', 42 | 43, 0, ..] | [b'M', b'M', 0, 42 | 43, ..] => RasterFormat::Tiff,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PictureError {
    OverBudget,
    DecodeFailed,
    IncompatibleSides,
    MissingSides,
}

impl std::fmt::Display for PictureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OverBudget => "Image exceeds the comparison memory or dimension limit",
            Self::DecodeFailed => "Cannot decode image",
            Self::IncompatibleSides => "Only one version is a supported raster image",
            Self::MissingSides => "No raster image to compare",
        })
    }
}

impl std::error::Error for PictureError {}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureMagnitude {
    Invisible,
    Imperceptible,
    Artifacts,
    Edited,
    Redrawn,
    Replaced,
}

/// A caller-owned straight-alpha RGBA8 frame. The comparison takes ownership
/// of it to avoid copying pixels when the read dimensions already match.
pub struct PictureInput {
    format: RasterFormat,
    pixels: RgbaImage,
}

impl PictureInput {
    pub fn new(format: RasterFormat, pixels: RgbaImage) -> Self {
        Self { format, pixels }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct PictureStats {
    /// Pixels in the comparison canvas (zero for a one-sided preview).
    pub compared: u32,
    /// Pixels with any effective difference, including sub-threshold deltas.
    pub changed: u32,
    /// Pixels over the perceptual threshold, used for the region outlines.
    pub visible: u32,
    /// Number of connected visible regions, including those omitted from the list.
    pub region_count: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ChangeRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PictureSide {
    format: RasterFormat,
    original: (u32, u32),
    rgba: Vec<u8>,
}

impl PictureSide {
    pub fn format(&self) -> RasterFormat {
        self.format
    }

    pub fn original_dimensions(&self) -> (u32, u32) {
        self.original
    }

    /// Straight-alpha RGBA8 in the comparison canvas's dimensions.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Picture {
    pub version: u32,
    pub before: Option<PictureSide>,
    pub after: Option<PictureSide>,
    pub dimensions: (u32, u32),
    pub stats: PictureStats,
    pub regions: Vec<ChangeRegion>,
    pub magnitude: PictureMagnitude,
    /// Per-pixel difference intensity in comparison coordinates; empty for
    /// one-sided images and exact visual equality.
    pub heatmap: Vec<u8>,
}

impl Picture {
    pub fn before(&self) -> Option<&PictureSide> {
        self.before.as_ref()
    }

    pub fn after(&self) -> Option<&PictureSide> {
        self.after.as_ref()
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }

    pub fn stats(&self) -> PictureStats {
        self.stats
    }

    pub fn regions(&self) -> &[ChangeRegion] {
        &self.regions
    }

    pub fn magnitude(&self) -> PictureMagnitude {
        self.magnitude
    }

    pub fn heatmap(&self) -> &[u8] {
        &self.heatmap
    }
}

/// Compares a supported raster pair. Empty bytes stand for a missing Git side.
/// `Ok(None)` means neither side has a recognized raster signature, so the
/// caller can still try another format or decode text.
pub fn compare_rasters(before: &[u8], after: &[u8]) -> Result<Option<Picture>, PictureError> {
    let (old_format, new_format) = (raster_format(before), raster_format(after));
    if old_format.is_none() && new_format.is_none() {
        return Ok(None);
    }
    if (!before.is_empty() && old_format.is_none()) || (!after.is_empty() && new_format.is_none()) {
        return Err(PictureError::IncompatibleSides);
    }
    if before.len() > MAX_PICTURE_BYTES || after.len() > MAX_PICTURE_BYTES {
        return Err(PictureError::OverBudget);
    }
    let old = old_format
        .map(|format| decode(before, format))
        .transpose()?;
    // Decode identical inputs only once. Normalize once as well, then retain
    // both sides for the serializable Picture, with identical metadata.
    if before == after {
        let input = old.ok_or(PictureError::MissingSides)?;
        let canvas =
            pixels::comparison_dimensions(input.pixels.dimensions(), input.pixels.dimensions());
        let side = pixels::normalize(input, canvas);
        return Ok(Some(Picture {
            version: PICTURE_VERSION,
            before: Some(side.clone()),
            after: Some(side),
            dimensions: canvas,
            stats: PictureStats {
                compared: canvas.0 * canvas.1,
                changed: 0,
                visible: 0,
                region_count: 0,
            },
            regions: Vec::new(),
            magnitude: PictureMagnitude::Invisible,
            heatmap: Vec::new(),
        }));
    }
    let new = new_format.map(|format| decode(after, format)).transpose()?;
    compare_picture(old, new).map(Some)
}

fn decode(bytes: &[u8], format: RasterFormat) -> Result<PictureInput, PictureError> {
    let image_format = match format {
        RasterFormat::Png => ImageFormat::Png,
        RasterFormat::Jpeg => ImageFormat::Jpeg,
        RasterFormat::Gif => ImageFormat::Gif,
        RasterFormat::WebP => ImageFormat::WebP,
        RasterFormat::Bmp => ImageFormat::Bmp,
        RasterFormat::Ico => ImageFormat::Ico,
        RasterFormat::Tiff => ImageFormat::Tiff,
        _ => return Err(PictureError::DecodeFailed),
    };
    let pixels = raster::decode_first(bytes, image_format).map_err(|error| match error {
        raster::RasterError::OverBudget => PictureError::OverBudget,
        raster::RasterError::Invalid => PictureError::DecodeFailed,
    })?;
    Ok(PictureInput { format, pixels })
}

/// Normalizes both sides into one canvas without upscaling or stretching.
/// Regions and heatmap use that common coordinate space. Decoded inputs and
/// comparison work remain bounded independently of the encoded byte size.
pub fn compare_picture(
    before: Option<PictureInput>,
    after: Option<PictureInput>,
) -> Result<Picture, PictureError> {
    let dimensions = match (&before, &after) {
        (None, None) => return Err(PictureError::MissingSides),
        (Some(input), None) | (None, Some(input)) => {
            let size = checked_dimensions(input)?;
            pixels::comparison_dimensions(size, size)
        }
        (Some(old), Some(new)) => {
            pixels::comparison_dimensions(checked_dimensions(old)?, checked_dimensions(new)?)
        }
    };
    let before = before.map(|input| pixels::normalize(input, dimensions));
    let after = after.map(|input| pixels::normalize(input, dimensions));
    let (stats, magnitude, regions, heatmap) = match (&before, &after) {
        (Some(old), Some(new)) => pixels::compare(old, new, dimensions),
        _ => (
            PictureStats {
                compared: 0,
                changed: 0,
                visible: 0,
                region_count: 0,
            },
            PictureMagnitude::Replaced,
            Vec::new(),
            Vec::new(),
        ),
    };
    Ok(Picture {
        version: PICTURE_VERSION,
        before,
        after,
        dimensions,
        stats,
        regions,
        magnitude,
        heatmap,
    })
}

fn checked_dimensions(input: &PictureInput) -> Result<(u32, u32), PictureError> {
    let (width, height) = input.pixels.dimensions();
    if width == 0 || height == 0 {
        return Err(PictureError::DecodeFailed);
    }
    if width.max(height) > raster::MAX_DECODE_EDGE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(PictureError::OverBudget);
    }
    Ok((width, height))
}

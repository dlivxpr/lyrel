//! Bounded still-frame decode for desktop comparisons.

use std::io::Cursor;
use std::sync::Arc;

use ::image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, RgbaImage,
};

use super::{GifError, GifPlayback, MAX_PIXELS, TiffPageError, tiff};

/// The comparison cap is separate from decoder admission. A long, narrow
/// image may be admitted here and then scaled down for presentation.
pub const MAX_DECODE_EDGE: u32 = 8192;
const MAX_DECODER_BYTES: u64 = 96 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RasterError {
    OverBudget,
    Invalid,
}

pub fn decode_first(bytes: &[u8], format: ImageFormat) -> Result<RgbaImage, RasterError> {
    match format {
        ImageFormat::Gif => {
            let mut playback = GifPlayback::new(Arc::from(bytes)).map_err(gif_error)?;
            let (rgba, _) = playback
                .next_frame()
                .map_err(gif_error)?
                .ok_or(RasterError::Invalid)?;
            Ok(rgba)
        }
        ImageFormat::Tiff => tiff::decode_first(bytes).map_err(|error| match error {
            TiffPageError::Budget { .. } | TiffPageError::Dimensions { .. } => {
                RasterError::OverBudget
            }
            _ => RasterError::Invalid,
        }),
        ImageFormat::Png
        | ImageFormat::Jpeg
        | ImageFormat::WebP
        | ImageFormat::Bmp
        | ImageFormat::Ico => {
            let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_DECODE_EDGE);
            limits.max_image_height = Some(MAX_DECODE_EDGE);
            limits.max_alloc = Some(MAX_DECODER_BYTES);
            reader.limits(limits);
            let mut decoder = reader.into_decoder().map_err(image_error)?;
            let (width, height) = decoder.dimensions();
            let pixels = u64::from(width) * u64::from(height);
            if pixels == 0 {
                return Err(RasterError::Invalid);
            }
            // Account for the decoder's output plus conversion to RGBA8.
            let output = decoder.total_bytes();
            let conversion = if decoder.color_type() == ::image::ColorType::Rgba8 {
                0
            } else {
                pixels.saturating_mul(4)
            };
            if pixels > MAX_PIXELS || output.saturating_add(conversion) > MAX_DECODER_BYTES {
                return Err(RasterError::OverBudget);
            }
            let orientation = decoder.orientation().map_err(image_error)?;
            let mut decoded = DynamicImage::from_decoder(decoder).map_err(image_error)?;
            decoded.apply_orientation(orientation);
            Ok(decoded.into_rgba8())
        }
        _ => Err(RasterError::Invalid),
    }
}

fn gif_error(error: GifError) -> RasterError {
    match error {
        GifError::Budget { .. } => RasterError::OverBudget,
        _ => RasterError::Invalid,
    }
}

fn image_error(error: ImageError) -> RasterError {
    match error {
        ImageError::Limits(_) => RasterError::OverBudget,
        _ => RasterError::Invalid,
    }
}

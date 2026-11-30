//! Bounded, single-loop frame reads for visual comparison.

use std::io::Cursor;
use std::sync::Arc;

use ::image::{ImageFormat, RgbaImage};
use image_webp::{DecodingError, WebPDecoder};

use super::raster::{MAX_DECODE_EDGE, RasterError};
use super::{GifError, GifPlayback, MAX_PIXELS};

pub struct AnimationDecoder<'a> {
    decoder: Decoder<'a>,
    dimensions: (u32, u32),
    frame_count: usize,
    duration_ms: u64,
    frame_ix: usize,
}

enum Decoder<'a> {
    Gif {
        playback: Box<GifPlayback>,
        delays: Vec<u32>,
    },
    WebP(WebPDecoder<Cursor<&'a [u8]>>),
}

impl<'a> AnimationDecoder<'a> {
    /// Reads metadata for the whole loop, retaining GIF delays only for the
    /// requested prefix. No frame pixels are decoded here.
    pub fn open(
        bytes: &'a [u8],
        format: ImageFormat,
        frame_limit: usize,
    ) -> Result<Option<Self>, RasterError> {
        let (decoder, dimensions, frame_count, duration_ms) = match format {
            ImageFormat::Gif => {
                let mut options = gif::DecodeOptions::new();
                options.check_frame_consistency(true);
                options.skip_frame_decoding(true);
                let mut headers = options.read_info(bytes).map_err(|_| RasterError::Invalid)?;
                let dimensions = (u32::from(headers.width()), u32::from(headers.height()));
                let mut delays = Vec::new();
                let mut frame_count = 0;
                let mut duration_ms = 0;
                while let Some(frame) = headers
                    .next_frame_info()
                    .map_err(|_| RasterError::Invalid)?
                {
                    let delay = u32::from(frame.delay) * 10;
                    if frame_count < frame_limit {
                        delays.push(delay);
                    }
                    frame_count += 1;
                    duration_ms += u64::from(delay);
                }
                if frame_count <= 1 {
                    return Ok(None);
                }
                check_dimensions(dimensions)?;
                let playback = GifPlayback::new(Arc::from(bytes)).map_err(gif_error)?;
                (
                    Decoder::Gif {
                        playback: Box::new(playback),
                        delays,
                    },
                    dimensions,
                    frame_count,
                    duration_ms,
                )
            }
            ImageFormat::WebP => {
                let mut webp = WebPDecoder::new(Cursor::new(bytes)).map_err(webp_error)?;
                if !webp.is_animated() {
                    return Ok(None);
                }
                let dimensions = webp.dimensions();
                check_dimensions(dimensions)?;
                webp.set_memory_limit(96 * 1024 * 1024);
                let frame_count = webp.num_frames() as usize;
                let duration_ms = webp.loop_duration();
                (Decoder::WebP(webp), dimensions, frame_count, duration_ms)
            }
            _ => return Ok(None),
        };
        if frame_count == 0 {
            return Err(RasterError::Invalid);
        }
        Ok(Some(Self {
            decoder,
            dimensions,
            frame_count,
            duration_ms,
            frame_ix: 0,
        }))
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// Reads one fully composited frame along with its encoded delay.
    pub fn read_frame(&mut self) -> Result<(RgbaImage, u32), RasterError> {
        if self.frame_ix >= self.frame_count {
            return Err(RasterError::Invalid);
        }
        let frame = match &mut self.decoder {
            Decoder::Gif { playback, delays } => {
                let delay = *delays.get(self.frame_ix).ok_or(RasterError::Invalid)?;
                let (pixels, _) = playback
                    .next_frame()
                    .map_err(gif_error)?
                    .ok_or(RasterError::Invalid)?;
                (pixels, delay)
            }
            Decoder::WebP(webp) => {
                let (width, height) = self.dimensions;
                let pixel_count = width as usize * height as usize;
                let output = webp.output_buffer_size().ok_or(RasterError::OverBudget)?;
                let mut rgba = vec![0; pixel_count * 4];
                // image-webp 0.2.4 panics on crafted ANMF+ALPH+VP8 input
                // (image-rs/image-webp#182, unfixed in the locked release).
                // Contain it here so one malicious file degrades to an error
                // instead of killing the calling Host worker. The decoder is
                // dropped on this path, so its poisoned state is never reused.
                let delay = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    webp.read_frame(&mut rgba[..output])
                }))
                .map_err(|_| RasterError::Invalid)?
                .map_err(webp_error)?;
                if !webp.has_alpha() {
                    for ix in (0..pixel_count).rev() {
                        let src = ix * 3;
                        let dst = ix * 4;
                        rgba.copy_within(src..src + 3, dst);
                        rgba[dst + 3] = 255;
                    }
                }
                (
                    RgbaImage::from_raw(width, height, rgba).ok_or(RasterError::Invalid)?,
                    delay,
                )
            }
        };
        self.frame_ix += 1;
        Ok(frame)
    }
}

fn check_dimensions((width, height): (u32, u32)) -> Result<(), RasterError> {
    if width == 0 || height == 0 {
        return Err(RasterError::Invalid);
    }
    if width.max(height) > MAX_DECODE_EDGE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(RasterError::OverBudget);
    }
    Ok(())
}

fn gif_error(error: GifError) -> RasterError {
    match error {
        GifError::Budget { .. } => RasterError::OverBudget,
        _ => RasterError::Invalid,
    }
}

fn webp_error(error: DecodingError) -> RasterError {
    match error {
        DecodingError::MemoryLimitExceeded | DecodingError::ImageTooLarge => {
            RasterError::OverBudget
        }
        _ => RasterError::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Crafted animated WebP attached to image-rs/image-webp#182: an ANMF
    /// frame whose ALPH subchunk precedes a zero-sized VP8 payload panics
    /// image-webp 0.2.4 (the locked version) inside `read_frame`. The decode
    /// boundary must contain that panic and report an invalid raster so one
    /// malicious file cannot take down a Host worker.
    #[test]
    fn a_panicking_webp_frame_decode_is_an_error_not_a_panic() {
        let bytes = include_bytes!("fixtures/anmf-alph-zero-vp8.webp");
        let mut decoder = AnimationDecoder::open(bytes, ImageFormat::WebP, 8)
            .expect("the container header parses")
            .expect("the file is animated");
        assert!(decoder.read_frame().is_err());
    }
}

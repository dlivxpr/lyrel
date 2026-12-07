//! Clipboard image paste staging & Windows BMP->PNG transcoding plus
//! terminal paste actions.

use std::io::Cursor;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gpui_kit::{ImageFormat, actions};

actions!(lyrel_terminal, [PasteText, CopySelection, ClearScrollback]);

/// Transcodes a clipboard image (including Windows BMP/DIB screenshots) to PNG
/// and stages it to a temporary `.png` file so terminal/agent inputs can attach
/// the staged path.
pub fn stage_clipboard_image(bytes: &[u8], format: ImageFormat) -> Result<PathBuf> {
    let png_bytes = match format {
        ImageFormat::Png => bytes.to_vec(),
        _ => {
            let decoded = image::load_from_memory(bytes)
                .context("failed to decode clipboard image for PNG staging")?;
            let mut out = Cursor::new(Vec::new());
            decoded
                .write_to(&mut out, image::ImageFormat::Png)
                .context("failed to encode clipboard image as PNG")?;
            out.into_inner()
        }
    };
    let dir = std::env::temp_dir().join("lyrel-clipboard");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("paste-{}.png", uuid::Uuid::new_v4()));
    std::fs::write(&path, png_bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_bmp_clipboard_image_as_png_file() {
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut bmp = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let staged = stage_clipboard_image(&bmp.into_inner(), ImageFormat::Bmp).unwrap();
        assert_eq!(staged.extension().and_then(|e| e.to_str()), Some("png"));
        let raw = std::fs::read(&staged).unwrap();
        assert_eq!(&raw[..4], b"\x89PNG");
        let _ = std::fs::remove_file(staged);
    }
}

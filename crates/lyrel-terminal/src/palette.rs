//! Pure terminal color helpers (`Rgb`, `hsla_to_rgb`) without `rio-vt` or `lyrel-core`.

use gpui_kit::Hsla;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

pub fn hsla_to_rgb(c: Hsla) -> Rgb {
    let rgba = c.to_rgb();
    Rgb {
        r: (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        g: (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        b: (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    }
}

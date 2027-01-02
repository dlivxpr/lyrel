//! Terminal color palette representation, tolerant CSS/wire color parsing, and
//! conversion into `rio-vt`'s `config::colors::term::List` for instant `OSC 10/11/12` replies.

use rio_vt::config::colors::term::{DIM_FACTOR, List as RioColorList};
use rio_vt::config::colors::{ColorRgb, NamedColor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 24-bit sRGB color triple (`0..=255`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
}

impl RgbColor {
    /// Constructs a new `RgbColor`.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Converts to `rio-vt`'s [`ColorRgb`].
    pub const fn to_rio(self) -> ColorRgb {
        ColorRgb {
            r: self.r,
            g: self.g,
            b: self.b,
        }
    }
}

/// Synchronized default terminal palette applied via `Crosswords::set_default_colors`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPaletteSpec {
    /// Default foreground color (answers `OSC 10 ; ?`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<RgbColor>,
    /// Default background color (answers `OSC 11 ; ?`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<RgbColor>,
    /// Default cursor color (answers `OSC 12 ; ?`; falls back to `foreground` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<RgbColor>,
    /// Optional 16-entry ANSI palette (`0..=15`, normal then bright).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ansi: Vec<Option<RgbColor>>,
}

impl TerminalPaletteSpec {
    /// High-contrast dark default palette used before any client syncs its live theme.
    ///
    /// Matches Lyrel's dark theme semantic tokens (`background: #000000`, `foreground: #fafafa`).
    pub fn default_dark() -> Self {
        Self {
            foreground: Some(RgbColor::new(0xfa, 0xfa, 0xfa)),
            background: Some(RgbColor::new(0x00, 0x00, 0x00)),
            cursor: Some(RgbColor::new(0xfa, 0xfa, 0xfa)),
            ansi: vec![
                Some(RgbColor::new(0x18, 0x18, 0x18)), // 0 black
                Some(RgbColor::new(0xc4, 0x4a, 0x4a)), // 1 red
                Some(RgbColor::new(0x6c, 0xb1, 0x7b)), // 2 green
                Some(RgbColor::new(0xc0, 0x96, 0x64)), // 3 yellow
                Some(RgbColor::new(0x5c, 0xaa, 0xf6)), // 4 blue
                Some(RgbColor::new(0xa8, 0x90, 0xd5)), // 5 magenta
                Some(RgbColor::new(0x7c, 0xcb, 0xa0)), // 6 cyan
                Some(RgbColor::new(0xfa, 0xfa, 0xfa)), // 7 white
                Some(RgbColor::new(0xa1, 0xa1, 0xaa)), // 8 bright black
                Some(RgbColor::new(0xd8, 0x84, 0x7b)), // 9 bright red
                Some(RgbColor::new(0x4a, 0xde, 0x80)), // 10 bright green
                Some(RgbColor::new(0xc0, 0x96, 0x64)), // 11 bright yellow
                Some(RgbColor::new(0x5c, 0xaa, 0xf6)), // 12 bright blue
                Some(RgbColor::new(0xa8, 0x90, 0xd5)), // 13 bright magenta
                Some(RgbColor::new(0x7c, 0xcb, 0xa0)), // 14 bright cyan
                Some(RgbColor::new(0xfa, 0xfa, 0xfa)), // 15 bright white
            ],
        }
    }

    /// Parses a flexible JSON `defaultColors` payload from `TerminalClientMessage::Palette`
    /// or `create_terminal_request`.
    ///
    /// Supports NSH `TerminalPalette` (`{ foreground, background, cursor, ansi: [...] }`),
    /// Paseo/xterm.js `ITheme` (`black`, `red`, ..., `brightWhite`), and CSS color formats
    /// (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`,
    /// `rgb:rrrr/gggg/bbbb`, `{ r, g, b }`).
    pub fn from_wire_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let foreground = obj.get("foreground").and_then(parse_color_value);
        let background = obj.get("background").and_then(parse_color_value);
        let cursor = obj
            .get("cursor")
            .or_else(|| obj.get("cursorColor"))
            .and_then(parse_color_value);

        let mut ansi: Vec<Option<RgbColor>> = Vec::new();
        if let Some(arr) = obj
            .get("ansi")
            .or_else(|| obj.get("palette"))
            .and_then(Value::as_array)
        {
            ansi = arr.iter().take(16).map(parse_color_value).collect();
        }

        const XTERM_NAMES: [&str; 16] = [
            "black",
            "red",
            "green",
            "yellow",
            "blue",
            "magenta",
            "cyan",
            "white",
            "brightBlack",
            "brightRed",
            "brightGreen",
            "brightYellow",
            "brightBlue",
            "brightMagenta",
            "brightCyan",
            "brightWhite",
        ];
        for (idx, key) in XTERM_NAMES.iter().enumerate() {
            if let Some(color) = obj.get(*key).and_then(parse_color_value) {
                if ansi.len() <= idx {
                    ansi.resize(idx + 1, None);
                }
                if ansi[idx].is_none() {
                    ansi[idx] = Some(color);
                }
            }
        }

        let has_any = foreground.is_some()
            || background.is_some()
            || cursor.is_some()
            || ansi.iter().any(Option::is_some);
        if !has_any {
            return None;
        }
        Some(Self {
            foreground,
            background,
            cursor,
            ansi,
        })
    }

    /// Builds a full `rio-vt` `term::List` (269 entries) and resolved default cursor RGB color,
    /// overlaying any specified colors on top of [`TerminalPaletteSpec::default_dark`].
    pub fn to_rio_color_list(&self) -> (RioColorList, ColorRgb) {
        let base = Self::default_dark();
        let mut list = RioColorList::default();

        let fg = self.foreground.or(base.foreground).unwrap().to_rio();
        let bg = self.background.or(base.background).unwrap().to_rio();
        let cursor = self
            .cursor
            .or(self.foreground)
            .or(base.cursor)
            .unwrap()
            .to_rio();

        const NORMAL_AND_DIM: [(NamedColor, NamedColor); 8] = [
            (NamedColor::Black, NamedColor::DimBlack),
            (NamedColor::Red, NamedColor::DimRed),
            (NamedColor::Green, NamedColor::DimGreen),
            (NamedColor::Yellow, NamedColor::DimYellow),
            (NamedColor::Blue, NamedColor::DimBlue),
            (NamedColor::Magenta, NamedColor::DimMagenta),
            (NamedColor::Cyan, NamedColor::DimCyan),
            (NamedColor::White, NamedColor::DimWhite),
        ];
        const BRIGHT: [NamedColor; 8] = [
            NamedColor::LightBlack,
            NamedColor::LightRed,
            NamedColor::LightGreen,
            NamedColor::LightYellow,
            NamedColor::LightBlue,
            NamedColor::LightMagenta,
            NamedColor::LightCyan,
            NamedColor::LightWhite,
        ];

        for (idx, (normal, dim)) in NORMAL_AND_DIM.iter().enumerate() {
            let color = self
                .ansi
                .get(idx)
                .copied()
                .flatten()
                .or_else(|| base.ansi.get(idx).copied().flatten())
                .unwrap()
                .to_rio();
            list[*normal] = color.to_arr();
            list[*dim] = (color * DIM_FACTOR).to_arr();
        }
        for (offset, bright) in BRIGHT.iter().enumerate() {
            let idx = 8 + offset;
            let color = self
                .ansi
                .get(idx)
                .copied()
                .flatten()
                .or_else(|| base.ansi.get(idx).copied().flatten())
                .unwrap()
                .to_rio();
            list[*bright] = color.to_arr();
        }

        list[NamedColor::Foreground] = fg.to_arr();
        list[NamedColor::LightForeground] = fg.to_arr();
        list[NamedColor::DimForeground] = (fg * DIM_FACTOR).to_arr();
        list[NamedColor::Background] = bg.to_arr();
        list[NamedColor::Cursor] = cursor.to_arr();

        (list, cursor)
    }
}

/// Parses a CSS/X11/JSON color value into an [`RgbColor`].
pub fn parse_color_value(value: &Value) -> Option<RgbColor> {
    if let Some(s) = value.as_str() {
        return parse_color_str(s);
    }
    let obj = value.as_object()?;
    let r = parse_channel(obj.get("r")?)?;
    let g = parse_channel(obj.get("g")?)?;
    let b = parse_channel(obj.get("b")?)?;
    Some(RgbColor::new(r, g, b))
}

/// Parses a color string (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`,
/// `hsl(...)`, `hsla(...)`, or `rgb:rrrr/gggg/bbbb`) into [`RgbColor`].
pub fn parse_color_str(raw: &str) -> Option<RgbColor> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(x11) = s.strip_prefix("rgb:").or_else(|| s.strip_prefix("RGB:")) {
        return parse_x11_rgb(x11);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return parse_css_rgb(inner);
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return parse_css_hsl(inner);
    }
    None
}

fn parse_channel(val: &Value) -> Option<u8> {
    if let Some(n) = val.as_u64() {
        return u8::try_from(n).ok();
    }
    let f = val.as_f64()?;
    if !f.is_finite() || f < 0.0 {
        return None;
    }
    if f <= 1.0 {
        Some((f * 255.0).round().clamp(0.0, 255.0) as u8)
    } else if f <= 255.0 {
        Some(f.round().clamp(0.0, 255.0) as u8)
    } else {
        None
    }
}

fn parse_hex(hex: &str) -> Option<RgbColor> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 | 4 => {
            let r = hex_nibble(bytes[0])?;
            let g = hex_nibble(bytes[1])?;
            let b = hex_nibble(bytes[2])?;
            if bytes.len() == 4 {
                let _ = hex_nibble(bytes[3])?;
            }
            Some(RgbColor::new(r * 17, g * 17, b * 17))
        }
        6 | 8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            if bytes.len() == 8 {
                let _ = u8::from_str_radix(&hex[6..8], 16).ok()?;
            }
            Some(RgbColor::new(r, g, b))
        }
        _ => None,
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_x11_rgb(spec: &str) -> Option<RgbColor> {
    let mut parts = spec.split('/');
    let r = parse_x11_component(parts.next()?)?;
    let g = parse_x11_component(parts.next()?)?;
    let b = parse_x11_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(RgbColor::new(r, g, b))
}

fn parse_x11_component(comp: &str) -> Option<u8> {
    let c = comp.trim();
    match c.len() {
        1 => Some(hex_nibble(c.as_bytes()[0])? * 17),
        2 => u8::from_str_radix(c, 16).ok(),
        3 => {
            let v = u16::from_str_radix(c, 16).ok()?;
            Some(((v as u32 * 255 + 2047) / 4095) as u8)
        }
        4 => {
            let v = u16::from_str_radix(c, 16).ok()?;
            Some((v >> 8) as u8)
        }
        _ => None,
    }
}

fn parse_css_rgb(inner: &str) -> Option<RgbColor> {
    let head = inner.split('/').next().unwrap_or(inner);
    let parts: Vec<&str> = head
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let parse_comp = |s: &str| -> Option<u8> {
        if let Some(pct) = s.strip_suffix('%') {
            let p: f64 = pct.parse().ok()?;
            return Some((p / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        let v: f64 = s.parse().ok()?;
        Some(v.round().clamp(0.0, 255.0) as u8)
    };
    Some(RgbColor::new(
        parse_comp(parts[0])?,
        parse_comp(parts[1])?,
        parse_comp(parts[2])?,
    ))
}

fn parse_css_hsl(inner: &str) -> Option<RgbColor> {
    let head = inner.split('/').next().unwrap_or(inner);
    let parts: Vec<&str> = head
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let h_raw = parts[0].strip_suffix("deg").unwrap_or(parts[0]);
    let h: f64 = h_raw.parse::<f64>().ok()?.rem_euclid(360.0);
    let s: f64 = parts[1].strip_suffix('%')?.parse::<f64>().ok()? / 100.0;
    let l: f64 = parts[2].strip_suffix('%')?.parse::<f64>().ok()? / 100.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);

    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Some(RgbColor::new(
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_hex_rgba_rgb_hsl_x11_and_wire_palette_formats() {
        assert_eq!(parse_color_str("#fff"), Some(RgbColor::new(255, 255, 255)));
        assert_eq!(
            parse_color_str("#1a1a1eff"),
            Some(RgbColor::new(0x1a, 0x1a, 0x1e))
        );
        assert_eq!(
            parse_color_str("rgb(32, 116, 74)"),
            Some(RgbColor::new(32, 116, 74))
        );
        assert_eq!(
            parse_color_str("rgba(250 250 250 / 0.9)"),
            Some(RgbColor::new(250, 250, 250))
        );
        assert_eq!(
            parse_color_str("rgb:1212/3434/5656"),
            Some(RgbColor::new(0x12, 0x34, 0x56))
        );
        assert_eq!(
            parse_color_str("hsl(0, 100%, 50%)"),
            Some(RgbColor::new(255, 0, 0))
        );

        let wire = json!({
            "foreground": "#1a1a1eff",
            "background": "#ffffffff",
            "ansi": ["#1a1a1e", "#b04138"]
        });
        let parsed = TerminalPaletteSpec::from_wire_value(&wire).expect("palette parsed");
        assert_eq!(parsed.foreground, Some(RgbColor::new(0x1a, 0x1a, 0x1e)));
        assert_eq!(parsed.background, Some(RgbColor::new(0xff, 0xff, 0xff)));
        assert_eq!(parsed.ansi.len(), 2);
        let (list, cursor) = parsed.to_rio_color_list();
        assert_eq!(
            ColorRgb::from_color_arr(list[NamedColor::Background]),
            ColorRgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(
            cursor,
            ColorRgb {
                r: 0x1a,
                g: 0x1a,
                b: 0x1e
            }
        );
    }
}

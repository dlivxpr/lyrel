//! Theme-derived syntax highlighting palettes and optional per-token overrides.
//!
//! Every built-in and user-imported Lyrel theme derives all 41 `gpui-kit`
//! syntax capture slots from its own 16-color ANSI palette, foreground, muted
//! ink, and accent — floored through Lyrel's readability contrast helper so
//! both dark and light themes stay legible on the editor surface and floating
//! overlays. Theme authors can optionally override any slot's color, font
//! style, or font weight via the YAML `syntax` map.

use std::collections::BTreeMap;

use gpui_kit::component::highlighter::SyntaxColors;
use serde::Deserialize;

use crate::presets::{self, Theme};

/// All 41 syntax capture names recognized by `gpui-kit`'s `SyntaxColors`.
pub const SYNTAX_SLOTS: [&str; 41] = [
    "attribute",
    "boolean",
    "comment",
    "comment.doc",
    "constant",
    "constructor",
    "embedded",
    "emphasis",
    "emphasis.strong",
    "enum",
    "function",
    "hint",
    "keyword",
    "label",
    "link_text",
    "link_uri",
    "number",
    "operator",
    "predictive",
    "preproc",
    "primary",
    "property",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.list_marker",
    "punctuation.special",
    "string",
    "string.escape",
    "string.regex",
    "string.special",
    "string.special.symbol",
    "tag",
    "tag.doctype",
    "text.code.span",
    "text.literal",
    "title",
    "type",
    "variable",
    "variable.special",
    "variant",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxFontStyle {
    Normal,
    Italic,
    Underline,
}

impl SyntaxFontStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Italic => "italic",
            Self::Underline => "underline",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "normal" => Ok(Self::Normal),
            "italic" => Ok(Self::Italic),
            "underline" => Ok(Self::Underline),
            other => Err(format!(
                "invalid syntax font_style '{other}' (expected normal, italic, or underline)"
            )),
        }
    }
}

/// Per-token style for a syntax capture slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SyntaxTokenStyle {
    pub color: Option<u32>,
    pub font_style: Option<SyntaxFontStyle>,
    /// Numeric font weight (`100..=900` in steps of `100`), matching
    /// `gpui-kit`'s `FontWeightContent`.
    pub font_weight: Option<u16>,
}

impl SyntaxTokenStyle {
    pub const fn color(color: u32) -> Self {
        Self {
            color: Some(color),
            font_style: None,
            font_weight: None,
        }
    }

    pub const fn with_font_style(mut self, style: SyntaxFontStyle) -> Self {
        self.font_style = Some(style);
        self
    }

    pub const fn with_font_weight(mut self, weight: u16) -> Self {
        self.font_weight = Some(weight);
        self
    }

    /// Overlay `override_style` on top of `self`, preserving derived attributes
    /// that the override leaves unset.
    pub fn merged_with(self, override_style: Self) -> Self {
        Self {
            color: override_style.color.or(self.color),
            font_style: override_style.font_style.or(self.font_style),
            font_weight: override_style.font_weight.or(self.font_weight),
        }
    }
}

/// Complete resolved syntax palette for a Lyrel [`Theme`], covering all 41
/// `gpui-kit` highlight capture slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxPalette {
    slots: BTreeMap<&'static str, SyntaxTokenStyle>,
}

impl SyntaxPalette {
    /// Look up a resolved token style by canonical capture name (accepting
    /// `comment_doc` as an alias for `comment.doc`).
    pub fn get(&self, name: &str) -> Option<SyntaxTokenStyle> {
        let key = normalize_slot_name(name);
        self.slots.get(key).copied()
    }

    /// Look up the resolved RGB hex color (`0xRRGGBB`) for a capture slot.
    pub fn color(&self, name: &str) -> Option<u32> {
        self.get(name).and_then(|s| s.color)
    }

    /// Iterate over all resolved `(slot_name, style)` pairs in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, SyntaxTokenStyle)> + '_ {
        self.slots.iter().map(|(&k, &v)| (k, v))
    }

    /// Convert this palette into `gpui-kit`'s [`SyntaxColors`].
    ///
    /// Constructed via `serde_json::from_value` because `gpui-kit`'s
    /// `ThemeStyle` has private fields when `tree-sitter` is enabled and
    /// `#[non_exhaustive]` public fields when disabled; JSON deserialization
    /// works identically under both feature sets.
    pub fn to_syntax_colors(&self) -> SyntaxColors {
        let mut map = serde_json::Map::with_capacity(self.slots.len());
        for (&slot, style) in &self.slots {
            let mut entry = serde_json::Map::new();
            if let Some(c) = style.color {
                entry.insert(
                    "color".to_string(),
                    serde_json::Value::String(format!("#{:06x}", c & 0xff_ffff)),
                );
            }
            if let Some(fs) = style.font_style {
                entry.insert(
                    "font_style".to_string(),
                    serde_json::Value::String(fs.as_str().to_string()),
                );
            }
            if let Some(fw) = style.font_weight {
                entry.insert(
                    "font_weight".to_string(),
                    serde_json::Value::Number(serde_json::Number::from(fw)),
                );
            }
            // `gpui-kit`'s `SyntaxColors::comment_doc` field lacks a serde
            // rename to `"comment.doc"`, so serialize it under `"comment_doc"`
            // while `SyntaxColors::style("comment.doc")` reads `self.comment_doc`.
            let json_key = if slot == "comment.doc" {
                "comment_doc"
            } else {
                slot
            };
            map.insert(json_key.to_string(), serde_json::Value::Object(entry));
        }
        serde_json::from_value(serde_json::Value::Object(map))
            .expect("derived SyntaxPalette always serializes to valid gpui-kit SyntaxColors")
    }
}

/// Normalize a capture slot alias to its canonical `SYNTAX_SLOTS` name.
pub(crate) fn normalize_slot_name(name: &str) -> &str {
    match name.trim() {
        "comment_doc" => "comment.doc",
        other => other,
    }
}

/// Derive the full 41-slot syntax palette from `theme`'s ANSI palette,
/// foreground, muted ink, and accent, then apply any optional `theme.syntax`
/// overrides on top.
pub fn derive_syntax_palette(theme: &Theme) -> SyntaxPalette {
    let m = theme.neutrals();
    let fg = m.foreground;
    let muted = m.muted_foreground;
    let accent = m.accent_ink;

    // ANSI normal (1..=6) and bright (9..=14) inks cleared to `TEXT_FLOOR`
    // across every neutral surface (window/editor, sidebar, rail, popover).
    let red = theme.ansi_ink(1);
    let green = theme.ansi_ink(2);
    let yellow = theme.ansi_ink(3);
    let blue = theme.ansi_ink(4);
    let magenta = theme.ansi_ink(5);
    let cyan = theme.ansi_ink(6);

    let bright_red = theme.ansi_ink(9);
    let bright_green = theme.ansi_ink(10);
    let bright_yellow = theme.ansi_ink(11);
    let bright_blue = theme.ansi_ink(12);
    let bright_magenta = theme.ansi_ink(13);
    let bright_cyan = theme.ansi_ink(14);

    let comment_doc = theme.clear_text_ink(presets::mix(muted, theme.ansi_seed_pub(6), 0.25));
    let punctuation = theme.clear_text_ink(presets::mix(fg, muted, 0.35));
    let punctuation_bracket = theme.clear_text_ink(presets::mix(fg, muted, 0.25));
    let punctuation_delimiter = theme.clear_text_ink(presets::mix(fg, muted, 0.45));
    let variable = theme.clear_text_ink(presets::mix(fg, accent, 0.6));

    let mut slots = BTreeMap::from([
        ("attribute", SyntaxTokenStyle::color(bright_yellow)),
        ("boolean", SyntaxTokenStyle::color(bright_red)),
        (
            "comment",
            SyntaxTokenStyle::color(muted).with_font_style(SyntaxFontStyle::Italic),
        ),
        (
            "comment.doc",
            SyntaxTokenStyle::color(comment_doc).with_font_style(SyntaxFontStyle::Italic),
        ),
        ("constant", SyntaxTokenStyle::color(bright_yellow)),
        ("constructor", SyntaxTokenStyle::color(bright_blue)),
        ("embedded", SyntaxTokenStyle::color(fg)),
        (
            "emphasis",
            SyntaxTokenStyle::color(fg).with_font_style(SyntaxFontStyle::Italic),
        ),
        (
            "emphasis.strong",
            SyntaxTokenStyle::color(fg).with_font_weight(700),
        ),
        ("enum", SyntaxTokenStyle::color(yellow)),
        ("function", SyntaxTokenStyle::color(blue)),
        ("hint", SyntaxTokenStyle::color(muted)),
        ("keyword", SyntaxTokenStyle::color(magenta)),
        ("label", SyntaxTokenStyle::color(bright_magenta)),
        ("link_text", SyntaxTokenStyle::color(accent)),
        (
            "link_uri",
            SyntaxTokenStyle::color(cyan).with_font_style(SyntaxFontStyle::Italic),
        ),
        ("number", SyntaxTokenStyle::color(bright_red)),
        ("operator", SyntaxTokenStyle::color(cyan)),
        (
            "predictive",
            SyntaxTokenStyle::color(muted).with_font_style(SyntaxFontStyle::Italic),
        ),
        ("preproc", SyntaxTokenStyle::color(bright_magenta)),
        ("primary", SyntaxTokenStyle::color(fg)),
        ("property", SyntaxTokenStyle::color(cyan)),
        ("punctuation", SyntaxTokenStyle::color(punctuation)),
        (
            "punctuation.bracket",
            SyntaxTokenStyle::color(punctuation_bracket),
        ),
        (
            "punctuation.delimiter",
            SyntaxTokenStyle::color(punctuation_delimiter),
        ),
        ("punctuation.list_marker", SyntaxTokenStyle::color(accent)),
        ("punctuation.special", SyntaxTokenStyle::color(bright_cyan)),
        ("string", SyntaxTokenStyle::color(green)),
        ("string.escape", SyntaxTokenStyle::color(cyan)),
        ("string.regex", SyntaxTokenStyle::color(bright_green)),
        ("string.special", SyntaxTokenStyle::color(bright_cyan)),
        ("string.special.symbol", SyntaxTokenStyle::color(cyan)),
        ("tag", SyntaxTokenStyle::color(red)),
        ("tag.doctype", SyntaxTokenStyle::color(magenta)),
        ("text.code.span", SyntaxTokenStyle::color(bright_green)),
        ("text.literal", SyntaxTokenStyle::color(green)),
        (
            "title",
            SyntaxTokenStyle::color(accent).with_font_weight(700),
        ),
        ("type", SyntaxTokenStyle::color(yellow)),
        ("variable", SyntaxTokenStyle::color(variable)),
        ("variable.special", SyntaxTokenStyle::color(red)),
        ("variant", SyntaxTokenStyle::color(bright_yellow)),
    ]);

    debug_assert_eq!(slots.len(), SYNTAX_SLOTS.len());

    if let Some(overrides) = &theme.syntax {
        for (raw_name, &override_style) in overrides {
            let key = normalize_slot_name(raw_name);
            if let Some(entry) = slots.get_mut(key) {
                *entry = entry.merged_with(override_style);
            }
        }
    }

    SyntaxPalette { slots }
}

/// YAML deserialization representation for a single `syntax.<token>` entry:
/// either a hex color shorthand (`"#ff79c6"`) or a structured table with
/// optional `color`, `font_style`, and `font_weight`.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum SyntaxTokenFile {
    Color(String),
    Style {
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        font_style: Option<String>,
        #[serde(default)]
        font_weight: Option<FontWeightFile>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum FontWeightFile {
    Numeric(u16),
    Named(String),
}

fn parse_font_weight(w: FontWeightFile) -> Result<u16, String> {
    match w {
        FontWeightFile::Numeric(n) => match n {
            100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900 => Ok(n),
            other => Err(format!(
                "invalid syntax font_weight {other} (expected 100..=900 in steps of 100)"
            )),
        },
        FontWeightFile::Named(s) => match s.trim().to_ascii_lowercase().as_str() {
            "thin" => Ok(100),
            "extralight" | "extra_light" | "extra-light" => Ok(200),
            "light" => Ok(300),
            "normal" | "regular" => Ok(400),
            "medium" => Ok(500),
            "semibold" | "semi_bold" | "semi-bold" => Ok(600),
            "bold" => Ok(700),
            "extrabold" | "extra_bold" | "extra-bold" => Ok(800),
            "black" => Ok(900),
            other => Err(format!(
                "invalid syntax font_weight '{other}' (expected 100..=900 or named weight)"
            )),
        },
    }
}

pub(crate) fn parse_syntax_overrides(
    raw: BTreeMap<String, SyntaxTokenFile>,
) -> Result<BTreeMap<String, SyntaxTokenStyle>, String> {
    let mut out = BTreeMap::new();
    for (name, entry) in raw {
        let canonical = normalize_slot_name(&name).to_string();
        let style = match entry {
            SyntaxTokenFile::Color(hex) => SyntaxTokenStyle {
                color: Some(presets::parse_hex_pub(&hex)?),
                font_style: None,
                font_weight: None,
            },
            SyntaxTokenFile::Style {
                color,
                font_style,
                font_weight,
            } => SyntaxTokenStyle {
                color: color.as_deref().map(presets::parse_hex_pub).transpose()?,
                font_style: font_style
                    .as_deref()
                    .map(SyntaxFontStyle::parse)
                    .transpose()?,
                font_weight: font_weight.map(parse_font_weight).transpose()?,
            },
        };
        out.insert(canonical, style);
    }
    Ok(out)
}

pub(crate) fn format_syntax_yaml(out: &mut String, syntax: &BTreeMap<String, SyntaxTokenStyle>) {
    if syntax.is_empty() {
        return;
    }
    out.push_str("syntax:\n");
    for (slot, style) in syntax {
        if let (Some(c), None, None) = (style.color, style.font_style, style.font_weight) {
            out.push_str(&format!("  {slot}: \"#{:06x}\"\n", c & 0xff_ffff));
        } else {
            out.push_str(&format!("  {slot}:\n"));
            if let Some(c) = style.color {
                out.push_str(&format!("    color: \"#{:06x}\"\n", c & 0xff_ffff));
            }
            if let Some(fs) = style.font_style {
                out.push_str(&format!("    font_style: {}\n", fs.as_str()));
            }
            if let Some(fw) = style.font_weight {
                out.push_str(&format!("    font_weight: {fw}\n"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use gpui_kit::{FontStyle as GpuiFontStyle, FontWeight, Hsla, TestAppContext};
    use tempfile::TempDir;

    use super::*;
    use crate::config::Config;
    use crate::presentation;
    use crate::presets::{self, Theme};

    fn pack_hsla(c: Hsla) -> u32 {
        let [r, g, b] = crate::palette::hsla_to_rgb(c);
        (r as u32) << 16 | (g as u32) << 8 | b as u32
    }

    fn channel_dist(a: u32, b: u32) -> u32 {
        let d = |sh: u32| (a >> sh & 0xff).abs_diff(b >> sh & 0xff);
        d(16).max(d(8)).max(d(0))
    }

    #[test]
    fn all_41_slots_resolve_through_gpui_kit_syntax_colors() {
        for theme in presets::builtins() {
            let palette = theme.derive_syntax_palette();
            let syntax = palette.to_syntax_colors();

            assert_eq!(palette.iter().count(), SYNTAX_SLOTS.len());
            for slot in SYNTAX_SLOTS {
                let expected = palette
                    .get(slot)
                    .unwrap_or_else(|| panic!("{}: missing slot {slot}", theme.id));
                let resolved = syntax.style(slot).unwrap_or_else(|| {
                    panic!("{}: SyntaxColors::style({slot:?}) was None", theme.id)
                });
                let resolved_color = resolved.color.unwrap_or_else(|| {
                    panic!("{}: SyntaxColors::style({slot:?}) had no color", theme.id)
                });
                let expected_color = expected
                    .color
                    .unwrap_or_else(|| panic!("{}: derived slot {slot} had no color", theme.id));
                assert!(
                    channel_dist(pack_hsla(resolved_color), expected_color) <= 1,
                    "{}/{slot}: expected #{expected_color:06x}, got #{:06x}",
                    theme.id,
                    pack_hsla(resolved_color),
                );
            }

            assert_ne!(
                palette.color("variable"),
                palette.color("primary"),
                "{}: variables should be distinguishable from plain text",
                theme.id
            );

            // Specifically verify `comment.doc` carries its own distinct derived
            // color rather than silently falling back to `comment`.
            let comment_color = palette.color("comment").unwrap();
            let doc_color = palette.color("comment.doc").unwrap();
            let resolved_doc = syntax.style("comment.doc").unwrap().color.unwrap();
            assert!(
                channel_dist(pack_hsla(resolved_doc), doc_color) <= 1,
                "{}: comment.doc did not deserialize into SyntaxColors.comment_doc",
                theme.id
            );
            assert_ne!(
                comment_color, doc_color,
                "{}: comment.doc should be tinted apart from plain comment",
                theme.id
            );
        }
    }

    #[test]
    fn distinct_dark_and_light_presets_produce_distinct_syntax_palettes() {
        let builtins = presets::builtins();
        let dark_themes: Vec<&Theme> = builtins.iter().filter(|t| t.dark).collect();
        let light_themes: Vec<&Theme> = builtins.iter().filter(|t| !t.dark).collect();
        assert!(dark_themes.len() >= 2, "expected multiple dark builtins");
        assert!(light_themes.len() >= 2, "expected multiple light builtins");

        let signature = |t: &Theme| {
            let p = t.derive_syntax_palette();
            (
                p.color("keyword"),
                p.color("string"),
                p.color("function"),
                p.color("type"),
                p.color("comment"),
            )
        };

        let dark_sigs: HashSet<_> = dark_themes.iter().map(|t| signature(t)).collect();
        assert_eq!(
            dark_sigs.len(),
            dark_themes.len(),
            "every built-in dark preset must derive its own distinct syntax palette"
        );

        let light_sigs: HashSet<_> = light_themes.iter().map(|t| signature(t)).collect();
        assert_eq!(
            light_sigs.len(),
            light_themes.len(),
            "every built-in light preset must derive its own distinct syntax palette"
        );
    }

    #[test]
    fn all_builtin_derived_syntax_colors_satisfy_contrast_floor() {
        const FLOOR: f32 = 4.5 - 0.01;
        for theme in presets::builtins() {
            let m = theme.neutrals();
            let palette = theme.derive_syntax_palette();
            for (slot, style) in palette.iter() {
                let ink = style
                    .color
                    .unwrap_or_else(|| panic!("{}/{slot}: missing derived color", theme.id));
                for (surface_name, surface) in [
                    ("editor/window", m.background),
                    ("sidebar", m.sidebar),
                    ("popover", m.popover),
                ] {
                    let ratio = presets::contrast(ink, surface);
                    assert!(
                        ratio >= FLOOR,
                        "{}/{slot} on {surface_name}: ink #{ink:06x} on #{surface:06x} has contrast {ratio:.2} < 4.5",
                        theme.id
                    );
                }
            }
        }
    }

    #[test]
    fn custom_yaml_and_iterm_themes_without_syntax_derive_contrast_verified_palettes() {
        let dir = TempDir::new().unwrap();

        // A custom YAML theme with intentionally low-contrast ANSI colors to
        // prove the contrast floor rescues derived syntax tokens automatically.
        let yaml_path = dir.path().join("custom_low_contrast.yaml");
        std::fs::write(
            &yaml_path,
            r##"name: "Custom Low Contrast"
background: "#181a20"
foreground: "#e2e6f0"
accent: "#5b8af5"
ansi:
  normal: ["#181a20", "#4a2024", "#1f4228", "#473b18", "#1d2f5c", "#3d2254", "#19434a", "#a0a8b8"]
  bright: ["#303644", "#59282c", "#265232", "#594b1f", "#243b73", "#4d2b69", "#1f545c", "#f0f4ff"]
"##,
        )
        .unwrap();

        let iterm_path = dir.path().join("custom_iterm.itermcolors");
        std::fs::write(
            &iterm_path,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Background Color</key><dict><key>Red Component</key><real>0.96</real><key>Green Component</key><real>0.95</real><key>Blue Component</key><real>0.91</real></dict>
  <key>Foreground Color</key><dict><key>Red Component</key><real>0.15</real><key>Green Component</key><real>0.16</real><key>Blue Component</key><real>0.18</real></dict>
  <key>Ansi 0 Color</key><dict><key>Red Component</key><real>0.15</real><key>Green Component</key><real>0.16</real><key>Blue Component</key><real>0.18</real></dict>
  <key>Ansi 1 Color</key><dict><key>Red Component</key><real>0.85</real><key>Green Component</key><real>0.40</real><key>Blue Component</key><real>0.40</real></dict>
  <key>Ansi 2 Color</key><dict><key>Red Component</key><real>0.45</real><key>Green Component</key><real>0.80</real><key>Blue Component</key><real>0.45</real></dict>
  <key>Ansi 3 Color</key><dict><key>Red Component</key><real>0.85</real><key>Green Component</key><real>0.75</real><key>Blue Component</key><real>0.30</real></dict>
  <key>Ansi 4 Color</key><dict><key>Red Component</key><real>0.35</real><key>Green Component</key><real>0.55</real><key>Blue Component</key><real>0.90</real></dict>
  <key>Ansi 5 Color</key><dict><key>Red Component</key><real>0.75</real><key>Green Component</key><real>0.45</real><key>Blue Component</key><real>0.85</real></dict>
  <key>Ansi 6 Color</key><dict><key>Red Component</key><real>0.30</real><key>Green Component</key><real>0.75</real><key>Blue Component</key><real>0.80</real></dict>
  <key>Ansi 7 Color</key><dict><key>Red Component</key><real>0.60</real><key>Green Component</key><real>0.60</real><key>Blue Component</key><real>0.60</real></dict>
  <key>Ansi 8 Color</key><dict><key>Red Component</key><real>0.40</real><key>Green Component</key><real>0.40</real><key>Blue Component</key><real>0.40</real></dict>
  <key>Ansi 9 Color</key><dict><key>Red Component</key><real>0.90</real><key>Green Component</key><real>0.45</real><key>Blue Component</key><real>0.45</real></dict>
  <key>Ansi 10 Color</key><dict><key>Red Component</key><real>0.50</real><key>Green Component</key><real>0.85</real><key>Blue Component</key><real>0.50</real></dict>
  <key>Ansi 11 Color</key><dict><key>Red Component</key><real>0.90</real><key>Green Component</key><real>0.80</real><key>Blue Component</key><real>0.35</real></dict>
  <key>Ansi 12 Color</key><dict><key>Red Component</key><real>0.40</real><key>Green Component</key><real>0.60</real><key>Blue Component</key><real>0.95</real></dict>
  <key>Ansi 13 Color</key><dict><key>Red Component</key><real>0.80</real><key>Green Component</key><real>0.50</real><key>Blue Component</key><real>0.90</real></dict>
  <key>Ansi 14 Color</key><dict><key>Red Component</key><real>0.35</real><key>Green Component</key><real>0.80</real><key>Blue Component</key><real>0.85</real></dict>
  <key>Ansi 15 Color</key><dict><key>Red Component</key><real>0.80</real><key>Green Component</key><real>0.80</real><key>Blue Component</key><real>0.80</real></dict>
</dict>
</plist>
"#,
        )
        .unwrap();

        let yaml_theme = presets::load_yaml_theme(&yaml_path).unwrap();
        let iterm_theme = presets::load_iterm_theme(&iterm_path).unwrap();

        for t in [&yaml_theme, &iterm_theme] {
            assert!(t.syntax.is_none());
            let bg = t.background_color();
            let palette = t.derive_syntax_palette();
            assert_eq!(palette.iter().count(), SYNTAX_SLOTS.len());
            for (slot, style) in palette.iter() {
                let ink = style.color.unwrap();
                let ratio = presets::contrast(ink, bg);
                assert!(
                    ratio >= 4.5 - 0.01,
                    "{}/{slot}: #{ink:06x} on #{bg:06x} only {ratio:.2}:1",
                    t.id
                );
            }
        }
    }

    #[test]
    fn yaml_syntax_overrides_apply_on_top_of_derived_defaults_and_round_trip() {
        let dir = TempDir::new().unwrap();

        let yaml = r##"name: "Syntax Override Test"
background: "#1e1e2e"
foreground: "#cdd6f4"
accent: "#89b4fa"
ansi:
  normal: ["#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de"]
  bright: ["#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8"]
syntax:
  keyword: "#ff55aa"
  comment:
    color: "#8892b0"
  comment_doc:
    color: "#64ffda"
    font_style: normal
  function:
    font_weight: bold
  emphasis.strong:
    color: "#ffffff"
    font_weight: 800
"##;
        let path = dir.path().join("syntax_override_test.yaml");
        std::fs::write(&path, yaml).unwrap();

        let theme = presets::load_yaml_theme(&path).unwrap();
        assert_eq!(theme.id, "syntax_override_test");

        let mut without_overrides = theme.clone();
        without_overrides.syntax = None;
        let derived = without_overrides.derive_syntax_palette();
        let overridden = theme.derive_syntax_palette();

        // Overridden hex shorthand replaces derived keyword color.
        assert_eq!(overridden.color("keyword"), Some(0xff55aa));
        assert_ne!(derived.color("keyword"), Some(0xff55aa));

        // Partial override on `comment` replaces color while keeping derived italic.
        let comment = overridden.get("comment").unwrap();
        assert_eq!(comment.color, Some(0x8892b0));
        assert_eq!(comment.font_style, Some(SyntaxFontStyle::Italic));

        // `comment_doc` alias normalizes to `comment.doc` and overrides style.
        let doc = overridden.get("comment.doc").unwrap();
        assert_eq!(doc.color, Some(0x64ffda));
        assert_eq!(doc.font_style, Some(SyntaxFontStyle::Normal));

        // `function` overrides weight only, keeping derived color.
        let func = overridden.get("function").unwrap();
        assert_eq!(func.color, derived.color("function"));
        assert_eq!(func.font_weight, Some(700));

        // Unspecified slots stay identical to derived defaults.
        assert_eq!(overridden.get("string"), derived.get("string"));
        assert_eq!(overridden.get("type"), derived.get("type"));

        // Verify gpui-kit SyntaxColors reflects overrides accurately.
        let sc = theme.syntax_colors();
        let kw_style = sc.style("keyword").unwrap();
        assert!(channel_dist(pack_hsla(kw_style.color.unwrap()), 0xff55aa) <= 1);
        let fn_style = sc.style("function").unwrap();
        assert_eq!(fn_style.font_weight, Some(FontWeight::BOLD));
        let comment_style = sc.style("comment").unwrap();
        assert_eq!(comment_style.font_style, Some(GpuiFontStyle::Italic));
        let doc_style = sc.style("comment.doc").unwrap();
        assert_eq!(doc_style.font_style, Some(GpuiFontStyle::Normal));
        assert!(channel_dist(pack_hsla(doc_style.color.unwrap()), 0x64ffda) <= 1);

        // Round-trip through `to_yaml` -> `load_yaml_theme`.
        let serialized = presets::to_yaml(&theme);
        assert!(serialized.contains("syntax:\n"));
        assert!(serialized.contains("comment.doc:"));
        let rt_path = dir.path().join("syntax_override_rt.yaml");
        std::fs::write(&rt_path, &serialized).unwrap();
        let rt = presets::load_yaml_theme(&rt_path).unwrap();
        assert_eq!(rt.syntax, theme.syntax);
        assert_eq!(rt.derive_syntax_palette(), theme.derive_syntax_palette());

        // Themes without syntax overrides omit `syntax:` in `to_yaml`.
        assert!(!presets::to_yaml(&without_overrides).contains("syntax:"));

        // Invalid syntax override values fail with a clear error.
        let bad_path = dir.path().join("bad_syntax.yaml");
        std::fs::write(
            &bad_path,
            r##"name: "Bad Syntax"
background: "#1e1e2e"
foreground: "#cdd6f4"
accent: "#89b4fa"
ansi:
  normal: ["#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de"]
  bright: ["#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8"]
syntax:
  keyword:
    font_weight: 450
"##,
        )
        .unwrap();
        assert!(presets::load_yaml_theme(&bad_path).is_err());
    }

    #[gpui_kit::test]
    fn install_preset_theme_updates_highlight_theme_syntax_colors(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(Config::default());

            let builtins = presets::builtins();
            let dracula = builtins.iter().find(|t| t.id == "dracula").unwrap().clone();
            let nord = builtins.iter().find(|t| t.id == "nord").unwrap().clone();
            let light = builtins.iter().find(|t| t.id == "light").unwrap().clone();
            let one_light = builtins
                .iter()
                .find(|t| t.id == "one_light")
                .unwrap()
                .clone();

            presentation::install_preset_theme(None, cx, &dracula, false);
            let dracula_kw = gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("keyword")
                .and_then(|s| s.color)
                .map(pack_hsla)
                .unwrap();

            presentation::install_preset_theme(None, cx, &nord, false);
            let nord_kw = gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("keyword")
                .and_then(|s| s.color)
                .map(pack_hsla)
                .unwrap();
            assert_ne!(
                dracula_kw, nord_kw,
                "switching dark presets must update highlight_theme syntax colors"
            );

            presentation::install_preset_theme(None, cx, &light, false);
            let light_str = gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("string")
                .and_then(|s| s.color)
                .map(pack_hsla)
                .unwrap();

            presentation::install_preset_theme(None, cx, &one_light, false);
            let one_light_str = gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("string")
                .and_then(|s| s.color)
                .map(pack_hsla)
                .unwrap();
            assert_ne!(
                light_str, one_light_str,
                "switching light presets must update highlight_theme syntax colors"
            );

            // Custom syntax override flows through `install_preset_theme` into
            // `Theme::global(cx).highlight_theme.style.syntax`.
            let mut custom = dracula;
            custom.syntax = Some(BTreeMap::from([(
                "keyword".to_string(),
                SyntaxTokenStyle::color(0x12ab34),
            )]));
            presentation::install_preset_theme(None, cx, &custom, false);
            let custom_kw = gpui_kit::component::Theme::global(cx)
                .highlight_theme
                .style
                .syntax
                .style("keyword")
                .and_then(|s| s.color)
                .map(pack_hsla)
                .unwrap();
            assert!(
                channel_dist(custom_kw, 0x12ab34) <= 1,
                "expected overridden keyword #12ab34, got #{custom_kw:06x}"
            );
        });
    }
}

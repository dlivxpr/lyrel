//! Offscreen deterministic PNG renderer for `lyrel shot [--layout <name>] [--out <path>]`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lyrel_wire::layout::{
    ComponentMount, LayoutSlot, RegionSize, ShellLayout, ShellRegionId, validate_layout_str,
};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::ShotArgs;

pub(super) fn execute(args: ShotArgs) -> Result<Outcome> {
    if args.width < 160 || args.height < 120 || args.width > 4096 || args.height > 4096 {
        bail!(
            "invalid screenshot dimensions {}x{} (supported: 160..=4096 x 120..=4096)",
            args.width,
            args.height
        );
    }

    // Prefer delegating to sibling desktop `lyrel-app --shot` so screenshots reflect
    // live `ShellLayoutRuntime` + `WindowPluginRuntime` composition; fall back cleanly
    // to the deterministic layout renderer in headless/CLI-only environments.
    if let Some(outcome) = try_delegate_to_desktop_app(&args) {
        return Ok(outcome);
    }

    let (layout, source_desc) = resolve_layout(args.layout.as_deref(), args.config_dir.as_deref())?;
    let rgba = render_shell_layout_rgba(&layout, args.width, args.height);
    let png_bytes = encode_rgba_png(args.width, args.height, &rgba);

    if let Some(parent) = args.out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating parent directory {}", parent.display()))?;
        }
    }
    std::fs::write(&args.out, &png_bytes)
        .with_context(|| format!("writing PNG screenshot to {}", args.out.display()))?;

    let human = format!(
        "Captured {} ({}x{}, {} bytes, layout={} from {source_desc})\n",
        args.out.display(),
        args.width,
        args.height,
        png_bytes.len(),
        layout.name
    );
    let json_val = json!({
        "out": args.out.display().to_string(),
        "width": args.width,
        "height": args.height,
        "bytes": png_bytes.len(),
        "layout": layout.name,
        "source": source_desc,
        "renderer": "cli-fallback",
        "deterministic": true,
    });
    report(human, json_val)
}

fn try_delegate_to_desktop_app(args: &ShotArgs) -> Option<Outcome> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let bin_name = if cfg!(windows) {
        "lyrel-app.exe"
    } else {
        "lyrel-app"
    };
    let desktop_bin = dir.join(bin_name);
    if !desktop_bin.is_file() {
        return None;
    }

    let mut cmd = std::process::Command::new(&desktop_bin);
    cmd.arg("--shot")
        .arg("--out")
        .arg(&args.out)
        .arg("--width")
        .arg(args.width.to_string())
        .arg("--height")
        .arg(args.height.to_string());
    if let Some(layout) = &args.layout {
        cmd.arg("--layout").arg(layout);
    }
    if let Some(cfg) = &args.config_dir {
        cmd.arg("--config-dir").arg(cfg);
    }

    let output = cmd.output().ok()?;
    if !output.status.success() || !args.out.is_file() {
        return None;
    }
    let json_val: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let layout = json_val
        .get("layout")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default");
    let source = json_val
        .get("source")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("lyrel-app");
    let bytes = json_val
        .get("bytes")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let human = format!(
        "Captured {} ({}x{}, {} bytes, layout={} from {source} via lyrel-app)\n",
        args.out.display(),
        args.width,
        args.height,
        bytes,
        layout
    );
    report(human, json_val).ok()
}

fn load_validated_layout(path: &Path) -> Result<(ShellLayout, String)> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading layout {}", path.display()))?;
    let (parsed, report) = validate_layout_str(&raw);
    let layout = parsed.ok_or_else(|| {
        anyhow::anyhow!(
            "invalid layout {}: {:?}",
            path.display(),
            report.diagnostics
        )
    })?;
    Ok((layout, path.display().to_string()))
}

fn resolve_layout(name: Option<&str>, config_dir: Option<&Path>) -> Result<(ShellLayout, String)> {
    let base_dir = config_dir
        .map(Path::to_path_buf)
        .or_else(lyrel_foundation::core::config::config_dir_path);

    if let Some(spec) = name {
        let as_path = PathBuf::from(spec);
        if as_path.is_file() {
            return load_validated_layout(&as_path);
        }
        if spec == "default" {
            if let Some(dir) = &base_dir {
                let candidate = dir.join("layouts").join("default.json");
                if candidate.is_file() {
                    return load_validated_layout(&candidate);
                }
            }
            return Ok((ShellLayout::builtin_default(), "builtin:default".to_owned()));
        }
        let dir = base_dir.ok_or_else(|| {
            anyhow::anyhow!(
                "unable to locate config directory for layout {spec:?}; pass --config-dir"
            )
        })?;
        let candidate = dir.join("layouts").join(format!("{spec}.json"));
        return load_validated_layout(&candidate);
    }

    if let Some(dir) = &base_dir {
        let candidate = dir.join("layouts").join("default.json");
        if candidate.is_file()
            && let Ok(loaded) = load_validated_layout(&candidate)
        {
            return Ok(loaded);
        }
    }
    Ok((ShellLayout::builtin_default(), "builtin:default".to_owned()))
}

struct Framebuffer {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

impl Framebuffer {
    fn new(w: u32, h: u32, bg: [u8; 4]) -> Self {
        let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize * h as usize) {
            rgba.extend_from_slice(&bg);
        }
        Self { w, h, rgba }
    }

    fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        let x_end = x.saturating_add(w).min(self.w);
        let y_end = y.saturating_add(h).min(self.h);
        for py in y..y_end {
            let row = (py as usize) * (self.w as usize) * 4;
            for px in x..x_end {
                let idx = row + (px as usize) * 4;
                self.rgba[idx..idx + 4].copy_from_slice(&color);
            }
        }
    }

    fn stroke_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        if w == 0 || h == 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h.saturating_sub(1), w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w.saturating_sub(1), y, 1, h, color);
    }
}

fn resolve_px(size: Option<&RegionSize>, fallback: u32, max_bound: u32) -> u32 {
    let Some(size) = size else {
        return fallback.min(max_bound);
    };
    let mut px = size.px.unwrap_or(fallback as f32);
    if let Some(min_px) = size.min_px {
        px = px.max(min_px);
    }
    if let Some(max_px) = size.max_px {
        px = px.min(max_px);
    }
    (px.round() as u32).min(max_bound)
}

/// Deterministically rasterize the top-level declarative `ShellLayout` regions
/// and mounted native/plugin slots into an RGBA framebuffer.
fn render_shell_layout_rgba(layout: &ShellLayout, width: u32, height: u32) -> Vec<u8> {
    let bg = [0x14, 0x16, 0x1B, 0xFF];
    let border = [0x2C, 0x31, 0x3C, 0xFF];
    let mut fb = Framebuffer::new(width, height, bg);

    let title_spec = layout.region(ShellRegionId::Titlebar);
    let title_h = if title_spec.visible {
        resolve_px(title_spec.size.as_ref(), 36, height / 4)
    } else {
        0
    };

    let status_spec = layout.region(ShellRegionId::Statusbar);
    let status_h = if status_spec.visible {
        resolve_px(status_spec.size.as_ref(), 24, height / 6)
    } else {
        0
    };

    let body_y = title_h;
    let body_h = height.saturating_sub(title_h + status_h);

    if title_h > 0 {
        fb.fill_rect(0, 0, width, title_h, [0x1C, 0x20, 0x28, 0xFF]);
        fb.stroke_rect(0, 0, width, title_h, border);
        draw_slot_pills(
            &mut fb,
            12,
            8,
            width.saturating_sub(24),
            title_h.saturating_sub(16),
            &title_spec.slots,
            true,
        );
    }

    if status_h > 0 {
        let sy = height.saturating_sub(status_h);
        fb.fill_rect(0, sy, width, status_h, [0x18, 0x1C, 0x24, 0xFF]);
        fb.stroke_rect(0, sy, width, status_h, border);
        draw_slot_pills(
            &mut fb,
            8,
            sy + 4,
            width.saturating_sub(16),
            status_h.saturating_sub(8),
            &status_spec.slots,
            true,
        );
    }

    let sidebar_spec = layout.region(ShellRegionId::Sidebar);
    let sidebar_w = if sidebar_spec.visible {
        resolve_px(sidebar_spec.size.as_ref(), 240, width / 3)
    } else {
        0
    };

    let right_spec = layout.region(ShellRegionId::RightPanel);
    let right_w = if right_spec.visible {
        resolve_px(right_spec.size.as_ref(), 320, width / 3)
    } else {
        0
    };

    let canvas_w = width.saturating_sub(sidebar_w + right_w);

    if sidebar_w > 0 {
        fb.fill_rect(0, body_y, sidebar_w, body_h, [0x18, 0x1B, 0x22, 0xFF]);
        fb.stroke_rect(0, body_y, sidebar_w, body_h, border);
        draw_slot_pills(
            &mut fb,
            10,
            body_y + 10,
            sidebar_w.saturating_sub(20),
            body_h.saturating_sub(20),
            &sidebar_spec.slots,
            false,
        );
    }

    if canvas_w > 0 {
        fb.fill_rect(
            sidebar_w,
            body_y,
            canvas_w,
            body_h,
            [0x11, 0x13, 0x18, 0xFF],
        );
        fb.stroke_rect(sidebar_w, body_y, canvas_w, body_h, border);
        let canvas_spec = layout.region(ShellRegionId::Canvas);
        draw_slot_pills(
            &mut fb,
            sidebar_w + 16,
            body_y + 16,
            canvas_w.saturating_sub(32),
            body_h.saturating_sub(32),
            &canvas_spec.slots,
            false,
        );
    }

    if right_w > 0 {
        let rx = sidebar_w + canvas_w;
        fb.fill_rect(rx, body_y, right_w, body_h, [0x19, 0x1D, 0x25, 0xFF]);
        fb.stroke_rect(rx, body_y, right_w, body_h, border);
        draw_slot_pills(
            &mut fb,
            rx + 10,
            body_y + 10,
            right_w.saturating_sub(20),
            body_h.saturating_sub(20),
            &right_spec.slots,
            false,
        );
    }

    fb.rgba
}

fn draw_slot_pills(
    fb: &mut Framebuffer,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    slots: &[LayoutSlot],
    horizontal: bool,
) {
    let visible: Vec<_> = slots.iter().filter(|s| s.visible).collect();
    if visible.is_empty() || w < 8 || h < 6 {
        return;
    }
    let gap = 6u32;
    let count = visible.len() as u32;
    for (idx, slot) in visible.iter().enumerate() {
        let color = match slot.parsed_component() {
            Some(ComponentMount::Plugin { .. }) => [0x7C, 0x4D, 0x99, 0xFF],
            _ => [0x2B, 0x5B, 0x84, 0xFF],
        };
        let border = [0x6B, 0x8A, 0xA8, 0xFF];
        if horizontal {
            let slot_w = (w.saturating_sub(gap * (count - 1))) / count;
            let sx = x + (idx as u32) * (slot_w + gap);
            fb.fill_rect(sx, y, slot_w.max(4), h, color);
            fb.stroke_rect(sx, y, slot_w.max(4), h, border);
        } else {
            let slot_h = ((h.saturating_sub(gap * (count - 1))) / count)
                .min(48)
                .max(8);
            let sy = y + (idx as u32) * (slot_h + gap);
            if sy + slot_h <= y + h {
                fb.fill_rect(x, sy, w, slot_h, color);
                fb.stroke_rect(x, sy, w, slot_h, border);
            }
        }
    }
}

/// Standards-compliant, zero-dependency, 100% deterministic RGBA PNG encoder
/// using RFC 1950 zlib wrapper + RFC 1951 stored deflate blocks.
fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // PNG signature
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    // IHDR chunk: width, height, bit_depth=8, color_type=6 (RGBA), comp=0, filter=0, interlace=0
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // Raw filtered scanlines (filter byte 0 = None per row)
    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in 0..(height as usize) {
        raw.push(0u8);
        let start = row * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    let zlib = zlib_stored(&raw);
    write_png_chunk(&mut out, b"IDAT", &zlib);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + (data.len() / 65535 + 1) * 5 + 6);
    // Zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (FCHECK valid, no dict)
    out.push(0x78);
    out.push(0x01);

    let mut offset = 0usize;
    while offset < data.len() || (data.is_empty() && offset == 0) {
        let remaining = data.len() - offset;
        let len = remaining.min(65535);
        let is_final = offset + len >= data.len();
        out.push(if is_final { 0x01 } else { 0x00 });
        let len16 = len as u16;
        out.extend_from_slice(&len16.to_le_bytes());
        out.extend_from_slice(&(!len16).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
        if data.is_empty() {
            break;
        }
    }

    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

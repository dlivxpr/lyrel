//! Declarative top-level window shell layout loading, `--safe-mode` bypass,
//! `recovery-state.json` persistence, and unrebindable `Ctrl+Alt+Shift+Esc`
//! escape hatch runtime state.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{App, Global, Keystroke};
use lyrel_wire::layout::{
    LayoutDiagnostic, RegionSize, SHELL_LAYOUT_SCHEMA_VERSION, ShellLayout, validate_layout_str,
};
use serde::{Deserialize, Serialize};

/// Independent recovery state file written by `--safe-mode` and
/// `Ctrl+Alt+Shift+Esc`. User `config.json` and `layouts/*.json` are never
/// modified during recovery.
pub const RECOVERY_STATE_FILE: &str = "recovery-state.json";

/// Subdirectory under the Lyrel config directory holding declarative top-level
/// window layouts (`~/.config/lyrel/layouts/*.json`).
pub const LAYOUTS_DIR_NAME: &str = "layouts";

/// Why the window entered Safe Mode / compiled-in default layout recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryTrigger {
    CliSafeMode,
    HotkeyEscapeHatch,
}

impl RecoveryTrigger {
    pub const fn banner_summary(self) -> &'static str {
        match self {
            Self::CliSafeMode => {
                "Safe Mode active (--safe-mode): compiled-in default layout mounted; user layouts and plugins were skipped and user config was not modified."
            }
            Self::HotkeyEscapeHatch => {
                "Safe Mode active (Ctrl+Alt+Shift+Esc): switched to compiled-in default layout; window plugins unloaded, attached terminals preserved, user config untouched."
            }
        }
    }
}

/// Persisted contents of `<config_dir>/recovery-state.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryState {
    pub schema_version: u32,
    pub safe_mode: bool,
    pub trigger: RecoveryTrigger,
    pub active_layout: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_layout: Option<String>,
    pub recorded_at_unix_ms: u64,
    pub user_config_modified: bool,
}

/// Callback invoked when the unrebindable `Ctrl+Alt+Shift+Esc` escape hatch
/// fires. M3b (`#620`) registers its window-half Luau VM cancellation & unload
/// handler through this hook.
pub type EscapeHatchHook = Arc<dyn Fn(RecoveryTrigger) + Send + Sync>;

/// Returns `true` strictly for the unrebindable `Ctrl+Alt+Shift+Esc` escape
/// hatch chord at the root GPUI window key-dispatch layer.
pub fn is_escape_hatch_keystroke(keystroke: &Keystroke) -> bool {
    keystroke.key.eq_ignore_ascii_case("escape")
        && keystroke.modifiers.control
        && keystroke.modifiers.alt
        && keystroke.modifiers.shift
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.function
}

/// Process-wide declarative shell layout & Safe Mode state held as a GPUI Global.
pub struct ShellLayoutRuntime {
    config_dir: PathBuf,
    #[cfg_attr(not(test), allow(dead_code))]
    safe_mode_boot: bool,
    active_layout: ShellLayout,
    safe_mode_trigger: Option<RecoveryTrigger>,
    fallback_diagnostics: Vec<LayoutDiagnostic>,
    fallback_source: Option<PathBuf>,
    #[cfg_attr(not(test), allow(dead_code))]
    user_layouts_loaded: bool,
    user_plugins_skipped: bool,
    escape_hooks: Vec<EscapeHatchHook>,
}

impl Global for ShellLayoutRuntime {}

impl ShellLayoutRuntime {
    /// Install into GPUI `App` using the process's active config directory.
    /// Must be called after `apply_config_dir_arg` and before reading any
    /// user layout or plugin.
    pub fn install(cx: &mut App, safe_mode_boot: bool) {
        let config_dir =
            lyrel_foundation::core::config::config_dir_path().unwrap_or_else(|| PathBuf::from("."));
        let runtime = Self::load_for_dir(config_dir, safe_mode_boot);
        cx.set_global(runtime);
    }

    /// Install an isolated runtime rooted at `config_dir` (used in tests and
    /// isolated harnesses).
    #[cfg(test)]
    pub fn install_for_dir(cx: &mut App, config_dir: PathBuf, safe_mode_boot: bool) {
        let runtime = Self::load_for_dir(config_dir, safe_mode_boot);
        cx.set_global(runtime);
    }

    /// Default in-memory runtime for existing GPUI tests that do not care about
    /// custom disk layouts.
    pub fn builtin_for_tests() -> Self {
        let config_dir = lyrel_foundation::core::config::config_dir_path()
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-shell-layout-test"));
        Self {
            config_dir,
            safe_mode_boot: false,
            active_layout: ShellLayout::builtin_default(),
            safe_mode_trigger: None,
            fallback_diagnostics: Vec::new(),
            fallback_source: None,
            user_layouts_loaded: false,
            user_plugins_skipped: false,
            escape_hooks: Vec::new(),
        }
    }

    /// Load declarative layout state for `config_dir`.
    ///
    /// When `safe_mode_boot` is `true`, this returns immediately with the
    /// compiled-in default layout, skips touching `<config_dir>/layouts/` and
    /// `<config_dir>/plugins/`, and records `recovery-state.json` without
    /// modifying user configuration.
    pub fn load_for_dir(config_dir: PathBuf, safe_mode_boot: bool) -> Self {
        if safe_mode_boot {
            let layout = ShellLayout::builtin_default();
            let recovery = build_recovery_state(RecoveryTrigger::CliSafeMode, &layout.name, None);
            if let Err(err) = write_recovery_state(&config_dir, &recovery) {
                log::warn!(
                    "failed to write {}: {err}",
                    config_dir.join(RECOVERY_STATE_FILE).display()
                );
            }
            return Self {
                config_dir,
                safe_mode_boot: true,
                active_layout: layout,
                safe_mode_trigger: Some(RecoveryTrigger::CliSafeMode),
                fallback_diagnostics: Vec::new(),
                fallback_source: None,
                user_layouts_loaded: false,
                user_plugins_skipped: true,
                escape_hooks: Vec::new(),
            };
        }

        let Some(candidate) = discover_layout_file(&config_dir) else {
            return Self {
                config_dir,
                safe_mode_boot: false,
                active_layout: ShellLayout::builtin_default(),
                safe_mode_trigger: None,
                fallback_diagnostics: Vec::new(),
                fallback_source: None,
                user_layouts_loaded: false,
                user_plugins_skipped: false,
                escape_hooks: Vec::new(),
            };
        };

        match std::fs::read_to_string(&candidate) {
            Ok(raw) => {
                let (parsed, report) = validate_layout_str(&raw);
                if let Some(layout) = parsed {
                    Self {
                        config_dir,
                        safe_mode_boot: false,
                        active_layout: layout,
                        safe_mode_trigger: None,
                        fallback_diagnostics: Vec::new(),
                        fallback_source: None,
                        user_layouts_loaded: true,
                        user_plugins_skipped: false,
                        escape_hooks: Vec::new(),
                    }
                } else {
                    for diag in &report.diagnostics {
                        log::warn!(
                            "layout {} invalid [{} at {}]: {}",
                            candidate.display(),
                            diag.code,
                            diag.path,
                            diag.message
                        );
                    }
                    Self {
                        config_dir,
                        safe_mode_boot: false,
                        active_layout: ShellLayout::builtin_default(),
                        safe_mode_trigger: None,
                        fallback_diagnostics: report.diagnostics,
                        fallback_source: Some(candidate),
                        user_layouts_loaded: false,
                        user_plugins_skipped: false,
                        escape_hooks: Vec::new(),
                    }
                }
            }
            Err(err) => {
                let diag = LayoutDiagnostic {
                    code: "E_IO".to_owned(),
                    severity: lyrel_wire::layout::DiagnosticSeverity::Error,
                    path: "/".to_owned(),
                    message: format!("failed to read {}: {err}", candidate.display()),
                };
                log::warn!("layout {} unreadable: {err}", candidate.display());
                Self {
                    config_dir,
                    safe_mode_boot: false,
                    active_layout: ShellLayout::builtin_default(),
                    safe_mode_trigger: None,
                    fallback_diagnostics: vec![diag],
                    fallback_source: Some(candidate),
                    user_layouts_loaded: false,
                    user_plugins_skipped: false,
                    escape_hooks: Vec::new(),
                }
            }
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn active_layout(&self) -> &ShellLayout {
        &self.active_layout
    }

    #[cfg(test)]
    pub fn safe_mode_boot(&self) -> bool {
        self.safe_mode_boot
    }

    pub fn safe_mode_trigger(&self) -> Option<RecoveryTrigger> {
        self.safe_mode_trigger
    }

    pub fn is_safe_mode(&self) -> bool {
        self.safe_mode_trigger.is_some()
    }

    pub fn fallback_diagnostics(&self) -> &[LayoutDiagnostic] {
        &self.fallback_diagnostics
    }

    pub fn fallback_source(&self) -> Option<&Path> {
        self.fallback_source.as_deref()
    }

    #[cfg(test)]
    pub fn user_layouts_loaded(&self) -> bool {
        self.user_layouts_loaded
    }

    /// Whether `~/.config/lyrel/plugins/` may be loaded. Always `false` in
    /// `--safe-mode` or after `Ctrl+Alt+Shift+Esc` fires. Consumed by M3b
    /// (`#620`) before mounting window plugins.
    #[allow(dead_code)]
    pub fn allow_user_plugins(&self) -> bool {
        !self.user_plugins_skipped && self.safe_mode_trigger.is_none()
    }

    /// Register a teardown hook invoked synchronously when `Ctrl+Alt+Shift+Esc`
    /// triggers (consumed by M3b `#620` to cancel/unload window Luau VMs).
    #[allow(dead_code)]
    pub fn register_escape_hook(&mut self, hook: EscapeHatchHook) {
        self.escape_hooks.push(hook);
    }

    /// Hot-switch to the compiled-in default layout, invoke registered VM
    /// teardown hooks, and write `recovery-state.json` without modifying any
    /// user configuration files.
    pub fn trigger_escape_hatch(&mut self) -> RecoveryState {
        let previous_layout = Some(self.active_layout.name.clone());
        let hooks = self.escape_hooks.clone();
        for hook in hooks {
            hook(RecoveryTrigger::HotkeyEscapeHatch);
        }

        let default_layout = ShellLayout::builtin_default();
        self.active_layout = default_layout;
        self.safe_mode_trigger = Some(RecoveryTrigger::HotkeyEscapeHatch);
        self.fallback_diagnostics.clear();
        self.fallback_source = None;
        self.user_layouts_loaded = false;
        self.user_plugins_skipped = true;

        let recovery = build_recovery_state(
            RecoveryTrigger::HotkeyEscapeHatch,
            &self.active_layout.name,
            previous_layout,
        );
        if let Err(err) = write_recovery_state(&self.config_dir, &recovery) {
            log::warn!(
                "failed to write {}: {err}",
                self.config_dir.join(RECOVERY_STATE_FILE).display()
            );
        }
        recovery
    }
}

pub fn apply_region_size_width(size: Option<&RegionSize>, fallback_px: f32) -> f32 {
    let Some(size) = size else {
        return fallback_px;
    };
    let mut width = size.px.unwrap_or(fallback_px);
    if let Some(min_px) = size.min_px {
        width = width.max(min_px);
    }
    if let Some(max_px) = size.max_px {
        width = width.min(max_px);
    }
    width
}

fn discover_layout_file(config_dir: &Path) -> Option<PathBuf> {
    let layouts_dir = config_dir.join(LAYOUTS_DIR_NAME);
    let entries = std::fs::read_dir(&layouts_dir).ok()?;
    let mut json_files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    if json_files.is_empty() {
        return None;
    }
    json_files.sort();
    if let Some(default_path) = json_files.iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("default.json"))
    }) {
        return Some(default_path.clone());
    }
    json_files.into_iter().next()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn build_recovery_state(
    trigger: RecoveryTrigger,
    active_layout: &str,
    previous_layout: Option<String>,
) -> RecoveryState {
    RecoveryState {
        schema_version: SHELL_LAYOUT_SCHEMA_VERSION,
        safe_mode: true,
        trigger,
        active_layout: active_layout.to_owned(),
        previous_layout,
        recorded_at_unix_ms: now_unix_ms(),
        user_config_modified: false,
    }
}

pub fn write_recovery_state(config_dir: &Path, state: &RecoveryState) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(config_dir)?;
    let path = config_dir.join(RECOVERY_STATE_FILE);
    let json = serde_json::to_string_pretty(state)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    std::fs::write(&path, json)?;
    Ok(path)
}

/// Options for `lyrel-app --shot --out <path> [--layout <name>]` offscreen composition capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffscreenShotOptions {
    pub out: PathBuf,
    pub layout: Option<String>,
    pub width: u32,
    pub height: u32,
    pub config_dir: Option<PathBuf>,
    pub safe_mode: bool,
}

/// Structured report emitted by `lyrel-app --shot` on stdout.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OffscreenShotReport {
    pub out: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub layout: String,
    pub source: String,
    pub rendered_plugin_slots: Vec<String>,
    pub renderer: String,
    pub deterministic: bool,
}

/// Instantiate real `ShellLayoutRuntime` + `WindowPluginHost` composition and
/// render the resolved shell regions and mounted `window.luau` plugin slots to
/// a deterministic offscreen PNG.
pub fn render_offscreen_shot(opts: &OffscreenShotOptions) -> anyhow::Result<OffscreenShotReport> {
    use lyrel_luau::manifest::PLUGINS_DIR_NAME;
    use lyrel_luau::window::{FrameBudget, WindowPluginHost};
    use lyrel_wire::layout::{ComponentMount, LayoutSlot, ShellRegionId, validate_layout_str};

    if opts.width < 160 || opts.height < 120 || opts.width > 4096 || opts.height > 4096 {
        anyhow::bail!(
            "invalid screenshot dimensions {}x{} (supported: 160..=4096 x 120..=4096)",
            opts.width,
            opts.height
        );
    }

    let config_dir = opts
        .config_dir
        .clone()
        .or_else(lyrel_foundation::core::config::config_dir_path)
        .unwrap_or_else(|| PathBuf::from("."));

    // 1. Resolve layout through real `ShellLayoutRuntime` semantics (or explicit `--layout`).
    let (layout, source_desc) = if let Some(spec) = opts.layout.as_deref() {
        let as_path = PathBuf::from(spec);
        if as_path.is_file() {
            let raw = std::fs::read_to_string(&as_path)?;
            let (parsed, report) = validate_layout_str(&raw);
            let layout = parsed.ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid layout {}: {:?}",
                    as_path.display(),
                    report.diagnostics
                )
            })?;
            (layout, as_path.display().to_string())
        } else if spec == "default" {
            let candidate = config_dir.join(LAYOUTS_DIR_NAME).join("default.json");
            if !opts.safe_mode && candidate.is_file() {
                let raw = std::fs::read_to_string(&candidate)?;
                let (parsed, report) = validate_layout_str(&raw);
                let layout = parsed.ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid layout {}: {:?}",
                        candidate.display(),
                        report.diagnostics
                    )
                })?;
                (layout, candidate.display().to_string())
            } else {
                (ShellLayout::builtin_default(), "builtin:default".to_owned())
            }
        } else {
            let candidate = config_dir
                .join(LAYOUTS_DIR_NAME)
                .join(format!("{spec}.json"));
            let raw = std::fs::read_to_string(&candidate)?;
            let (parsed, report) = validate_layout_str(&raw);
            let layout = parsed.ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid layout {}: {:?}",
                    candidate.display(),
                    report.diagnostics
                )
            })?;
            (layout, candidate.display().to_string())
        }
    } else {
        let rt = ShellLayoutRuntime::load_for_dir(config_dir.clone(), opts.safe_mode);
        let src = rt
            .fallback_source()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| format!("runtime:{}", rt.active_layout().name));
        (rt.active_layout().clone(), src)
    };

    // 2. Instantiate real `WindowPluginHost` wired to the real `WindowRpcHandler`
    //    and evaluate every visible `plugin:<plugin_id>:<panel_id>` slot.
    let snapshot = std::sync::Arc::new(std::sync::Mutex::new(
        crate::ui::window_plugins::ShellRpcSnapshot {
            active_layout: layout.clone(),
            safe_mode: opts.safe_mode,
        },
    ));
    let rpc = Some(crate::ui::window_plugins::build_window_rpc_handler(
        snapshot,
    ));
    let plugins_dir = config_dir.join(PLUGINS_DIR_NAME);
    let mut plugin_host = if !opts.safe_mode && plugins_dir.is_dir() {
        WindowPluginHost::load_from_dir(&plugins_dir, rpc)
    } else {
        WindowPluginHost::new(rpc)
    };

    let mut budget = FrameBudget::new();
    let mut rendered_plugin_slots = Vec::new();
    let mut plugin_rendered_ok = std::collections::HashSet::new();
    for region_id in [
        ShellRegionId::Titlebar,
        ShellRegionId::Sidebar,
        ShellRegionId::Canvas,
        ShellRegionId::RightPanel,
        ShellRegionId::Statusbar,
    ] {
        for (slot, plugin_id, panel_id) in layout.region(region_id).visible_plugin_slots() {
            if let Ok(panel) = plugin_host.render_panel(&plugin_id, &mut budget) {
                plugin_rendered_ok.insert(slot.id.clone());
                rendered_plugin_slots.push(format!("{plugin_id}:{panel_id}={}", panel.title));
            }
        }
    }

    // 3. Deterministically rasterize the composed regions & plugin slots into RGBA PNG.
    let mut rgba = vec![0u8; (opts.width as usize) * (opts.height as usize) * 4];
    let fill_rect = |buf: &mut [u8], x: u32, y: u32, w: u32, h: u32, color: [u8; 4]| {
        let xe = x.saturating_add(w).min(opts.width);
        let ye = y.saturating_add(h).min(opts.height);
        for py in y..ye {
            let row = (py as usize) * (opts.width as usize) * 4;
            for px in x..xe {
                let idx = row + (px as usize) * 4;
                buf[idx..idx + 4].copy_from_slice(&color);
            }
        }
    };
    let draw_slots =
        |buf: &mut [u8], x: u32, y: u32, w: u32, h: u32, slots: &[LayoutSlot], horizontal: bool| {
            let visible: Vec<_> = slots.iter().filter(|s| s.visible).collect();
            if visible.is_empty() || w < 8 || h < 6 {
                return;
            }
            let gap = 6u32;
            let count = visible.len() as u32;
            for (idx, slot) in visible.iter().enumerate() {
                let color = match slot.parsed_component() {
                    Some(ComponentMount::Plugin { .. }) => {
                        if plugin_rendered_ok.contains(&slot.id) {
                            [0x3E, 0x8E, 0x62, 0xFF] // live rendered window.luau plugin
                        } else {
                            [0x7C, 0x4D, 0x99, 0xFF] // reserved/unavailable plugin slot
                        }
                    }
                    _ => [0x2B, 0x5B, 0x84, 0xFF],
                };
                if horizontal {
                    let slot_w = (w.saturating_sub(gap * (count - 1))) / count;
                    let sx = x + (idx as u32) * (slot_w + gap);
                    fill_rect(buf, sx, y, slot_w.max(4), h, color);
                } else {
                    let slot_h = ((h.saturating_sub(gap * (count - 1))) / count)
                        .min(48)
                        .max(8);
                    let sy = y + (idx as u32) * (slot_h + gap);
                    if sy + slot_h <= y + h {
                        fill_rect(buf, x, sy, w, slot_h, color);
                    }
                }
            }
        };

    fill_rect(
        &mut rgba,
        0,
        0,
        opts.width,
        opts.height,
        [0x14, 0x16, 0x1B, 0xFF],
    );

    let title = layout.region(ShellRegionId::Titlebar);
    let title_h = if title.visible {
        (apply_region_size_width(title.size.as_ref(), 36.0).round() as u32).min(opts.height / 4)
    } else {
        0
    };
    let status = layout.region(ShellRegionId::Statusbar);
    let status_h = if status.visible {
        (apply_region_size_width(status.size.as_ref(), 24.0).round() as u32).min(opts.height / 6)
    } else {
        0
    };
    let body_y = title_h;
    let body_h = opts.height.saturating_sub(title_h + status_h);

    if title_h > 0 {
        fill_rect(
            &mut rgba,
            0,
            0,
            opts.width,
            title_h,
            [0x1C, 0x20, 0x28, 0xFF],
        );
        draw_slots(
            &mut rgba,
            12,
            8,
            opts.width.saturating_sub(24),
            title_h.saturating_sub(16),
            &title.slots,
            true,
        );
    }
    if status_h > 0 {
        let sy = opts.height.saturating_sub(status_h);
        fill_rect(
            &mut rgba,
            0,
            sy,
            opts.width,
            status_h,
            [0x18, 0x1C, 0x24, 0xFF],
        );
        draw_slots(
            &mut rgba,
            8,
            sy + 4,
            opts.width.saturating_sub(16),
            status_h.saturating_sub(8),
            &status.slots,
            true,
        );
    }

    let sidebar = layout.region(ShellRegionId::Sidebar);
    let sidebar_w = if sidebar.visible {
        (apply_region_size_width(sidebar.size.as_ref(), 240.0).round() as u32).min(opts.width / 3)
    } else {
        0
    };
    let right = layout.region(ShellRegionId::RightPanel);
    let right_w = if right.visible {
        (apply_region_size_width(right.size.as_ref(), 320.0).round() as u32).min(opts.width / 3)
    } else {
        0
    };
    let canvas_w = opts.width.saturating_sub(sidebar_w + right_w);

    if sidebar_w > 0 {
        fill_rect(
            &mut rgba,
            0,
            body_y,
            sidebar_w,
            body_h,
            [0x18, 0x1B, 0x22, 0xFF],
        );
        draw_slots(
            &mut rgba,
            10,
            body_y + 10,
            sidebar_w.saturating_sub(20),
            body_h.saturating_sub(20),
            &sidebar.slots,
            false,
        );
    }
    if canvas_w > 0 {
        fill_rect(
            &mut rgba,
            sidebar_w,
            body_y,
            canvas_w,
            body_h,
            [0x11, 0x13, 0x18, 0xFF],
        );
        let canvas = layout.region(ShellRegionId::Canvas);
        draw_slots(
            &mut rgba,
            sidebar_w + 16,
            body_y + 16,
            canvas_w.saturating_sub(32),
            body_h.saturating_sub(32),
            &canvas.slots,
            false,
        );
    }
    if right_w > 0 {
        let rx = sidebar_w + canvas_w;
        fill_rect(
            &mut rgba,
            rx,
            body_y,
            right_w,
            body_h,
            [0x19, 0x1D, 0x25, 0xFF],
        );
        draw_slots(
            &mut rgba,
            rx + 10,
            body_y + 10,
            right_w.saturating_sub(20),
            body_h.saturating_sub(20),
            &right.slots,
            false,
        );
    }

    if let Some(parent) = opts.out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let img = image::RgbaImage::from_raw(opts.width, opts.height, rgba)
        .ok_or_else(|| anyhow::anyhow!("failed to construct RGBA image buffer"))?;
    img.save_with_format(&opts.out, image::ImageFormat::Png)?;
    let bytes = std::fs::metadata(&opts.out)?.len() as usize;

    Ok(OffscreenShotReport {
        out: opts.out.display().to_string(),
        width: opts.width,
        height: opts.height,
        bytes,
        layout: layout.name,
        source: source_desc,
        rendered_plugin_slots,
        renderer: "lyrel-app".to_owned(),
        deterministic: true,
    })
}

#[cfg(test)]
mod offscreen_shot_tests {
    use super::*;

    #[test]
    fn offscreen_shot_composes_shell_layout_and_live_window_plugin_to_png() {
        let cfg = tempfile::tempdir().unwrap();
        let layouts_dir = cfg.path().join("layouts");
        std::fs::create_dir_all(&layouts_dir).unwrap();
        let mut custom = ShellLayout::builtin_default();
        custom.name = "shot-with-plugin".to_owned();
        custom
            .regions
            .sidebar
            .slots
            .push(lyrel_wire::layout::LayoutSlot {
                id: "badge-slot".to_owned(),
                component: "plugin:shot-badge:main".to_owned(),
                order: 10,
                visible: true,
                size: None,
            });
        std::fs::write(
            layouts_dir.join("default.json"),
            serde_json::to_string_pretty(&custom).unwrap(),
        )
        .unwrap();

        let pdir = cfg.path().join("plugins").join("shot-badge");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
id = "shot-badge"
name = "Shot Badge"
version = "1.0.0"
api_version = 1

[capabilities]
window_panels = true
rpc_methods = ["shell.status"]
"#,
        )
        .unwrap();
        std::fs::write(
            pdir.join("window.luau"),
            r#"--!strict
local M = {}
function M.render_panel(): { title: string, body: string }
    local st = lyrel.rpc.call("shell.status", {})
    return { title = "Shot " .. tostring(st.layout), body = "ready" }
end
return M
"#,
        )
        .unwrap();

        let out = cfg.path().join("capture.png");
        let report = render_offscreen_shot(&OffscreenShotOptions {
            out: out.clone(),
            layout: None,
            width: 640,
            height: 400,
            config_dir: Some(cfg.path().to_path_buf()),
            safe_mode: false,
        })
        .expect("render offscreen shot");

        assert_eq!(report.renderer, "lyrel-app");
        assert_eq!(report.layout, "shot-with-plugin");
        assert_eq!(
            report.rendered_plugin_slots,
            vec!["shot-badge:main=Shot shot-with-plugin".to_owned()]
        );
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }
}

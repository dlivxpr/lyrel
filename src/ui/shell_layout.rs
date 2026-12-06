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
        let config_dir = lyrel_core::core::config::config_dir_path()
            .unwrap_or_else(|| PathBuf::from("."));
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
        let config_dir = lyrel_core::core::config::config_dir_path()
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

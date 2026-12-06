//! Fail-closed `plugin.toml` capability manifest parsing, validation, and
//! plugin directory discovery (`~/.config/lyrel/plugins/`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Current plugin manifest API version.
pub const PLUGIN_API_VERSION: u32 = 1;

/// Subdirectory under `<config_dir>` containing user Dual-Half Luau plugins.
pub const PLUGINS_DIR_NAME: &str = "plugins";

/// Manifest filename inside each plugin directory.
pub const PLUGIN_MANIFEST_FILE: &str = "plugin.toml";

/// Default host-half script filename.
pub const DEFAULT_HOST_SCRIPT: &str = "host.luau";

/// Default window-half script filename.
pub const DEFAULT_WINDOW_SCRIPT: &str = "window.luau";

/// Fail-closed capability declarations in `plugin.toml`.
///
/// Every capability defaults to disabled / empty. Any host or RPC operation not
/// explicitly granted here is denied fail-closed at runtime.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCapabilities {
    /// Allow `host.luau` to emit cross-client reconstructible Host Blocks.
    #[serde(default)]
    pub host_blocks: bool,
    /// Allow `host.luau` to register custom Command Lenses into `CommandLensRegistry`.
    #[serde(default)]
    pub command_lenses: bool,
    /// Allow `window.luau` to mount declarative window panels.
    #[serde(default)]
    pub window_panels: bool,
    /// Allowed filesystem read path prefixes for `host.luau` (empty = denied).
    #[serde(default)]
    pub fs_read: Vec<String>,
    /// Allowed filesystem write path prefixes for `host.luau` (empty = denied).
    #[serde(default)]
    pub fs_write: Vec<String>,
    /// Allowed network hosts for `host.luau` (empty = denied).
    #[serde(default)]
    pub network: Vec<String>,
    /// Allowed process executable basenames for `host.luau` (empty = denied).
    #[serde(default)]
    pub process_exec: Vec<String>,
    /// Allowed message-passing RPC methods for `window.luau` (empty = denied).
    #[serde(default)]
    pub rpc_methods: Vec<String>,
}

/// Optional script entrypoint overrides in `plugin.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEntrypoints {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub window: Option<String>,
}

/// Parsed `plugin.toml` manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api_version: u32,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub capabilities: PluginCapabilities,
    #[serde(default)]
    pub entry: PluginEntrypoints,
}

impl PluginManifest {
    pub fn host_script_name(&self) -> &str {
        self.entry.host.as_deref().unwrap_or(DEFAULT_HOST_SCRIPT)
    }

    pub fn window_script_name(&self) -> &str {
        self.entry
            .window
            .as_deref()
            .unwrap_or(DEFAULT_WINDOW_SCRIPT)
    }
}

/// Severity for offline manifest/script validation diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// Structured diagnostic emitted by manifest/script validation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDiagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub message: String,
}

/// Discovered plugin directory on disk with parsed manifest and resolved script paths.
#[derive(Clone, Debug)]
pub struct DiscoveredPlugin {
    pub dir: PathBuf,
    pub manifest: PluginManifest,
    pub host_script: Option<PathBuf>,
    pub window_script: Option<PathBuf>,
}

/// Parse and validate a `plugin.toml` string, returning the manifest or structured diagnostics.
pub fn parse_manifest(raw: &str) -> Result<PluginManifest, Vec<PluginDiagnostic>> {
    let manifest: PluginManifest = toml::from_str(raw).map_err(|err| {
        vec![PluginDiagnostic {
            code: "E_MANIFEST_PARSE".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: err.span().map(|s| byte_offset_to_line(raw, s.start)),
            message: format!("invalid plugin.toml: {err}"),
        }]
    })?;

    let mut diags = Vec::new();
    if !is_valid_plugin_id(&manifest.id) {
        diags.push(PluginDiagnostic {
            code: "E_MANIFEST_ID".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: format!(
                "plugin id {:?} must be non-empty ASCII lowercase alphanumeric, '-', '_' or '.'",
                manifest.id
            ),
        });
    }
    if manifest.name.trim().is_empty() {
        diags.push(PluginDiagnostic {
            code: "E_MANIFEST_NAME".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: "plugin name must not be empty".to_owned(),
        });
    }
    if manifest.version.trim().is_empty() {
        diags.push(PluginDiagnostic {
            code: "E_MANIFEST_VERSION".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: "plugin version must not be empty".to_owned(),
        });
    }
    if manifest.api_version != PLUGIN_API_VERSION {
        diags.push(PluginDiagnostic {
            code: "E_MANIFEST_API_VERSION".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: format!(
                "unsupported api_version {} (expected {PLUGIN_API_VERSION})",
                manifest.api_version
            ),
        });
    }

    for (field, entries) in [
        ("capabilities.fs_read", &manifest.capabilities.fs_read),
        ("capabilities.fs_write", &manifest.capabilities.fs_write),
        ("capabilities.network", &manifest.capabilities.network),
        (
            "capabilities.process_exec",
            &manifest.capabilities.process_exec,
        ),
        (
            "capabilities.rpc_methods",
            &manifest.capabilities.rpc_methods,
        ),
    ] {
        for entry in entries {
            if entry.trim().is_empty() {
                diags.push(PluginDiagnostic {
                    code: "E_MANIFEST_CAPABILITY".to_owned(),
                    severity: DiagnosticSeverity::Error,
                    file: PLUGIN_MANIFEST_FILE.to_owned(),
                    line: None,
                    message: format!("{field} contains an empty entry"),
                });
            }
        }
    }

    for (field, script) in [
        ("entry.host", manifest.entry.host.as_deref()),
        ("entry.window", manifest.entry.window.as_deref()),
    ] {
        if let Some(rel) = script {
            if !is_safe_relative_script(rel) {
                diags.push(PluginDiagnostic {
                    code: "E_MANIFEST_ENTRY_PATH".to_owned(),
                    severity: DiagnosticSeverity::Error,
                    file: PLUGIN_MANIFEST_FILE.to_owned(),
                    line: None,
                    message: format!(
                        "{field} path {rel:?} must be a relative .luau file inside the plugin directory"
                    ),
                });
            }
        }
    }

    if diags.is_empty() {
        Ok(manifest)
    } else {
        Err(diags)
    }
}

/// Discover all valid plugin directories inside `<plugins_root>` (typically
/// `~/.config/lyrel/plugins/`). Invalid plugin directories are returned in the
/// error list so one bad plugin never prevents others from loading.
pub fn discover_plugins(
    plugins_root: &Path,
) -> (Vec<DiscoveredPlugin>, Vec<(PathBuf, Vec<PluginDiagnostic>)>) {
    let mut discovered = Vec::new();
    let mut errors = Vec::new();
    let Ok(entries) = std::fs::read_dir(plugins_root) else {
        return (discovered, errors);
    };

    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        match load_discovered_plugin(&dir) {
            Ok(plugin) => discovered.push(plugin),
            Err(diags) => errors.push((dir, diags)),
        }
    }
    (discovered, errors)
}

/// Load a single plugin directory's manifest and resolve its host/window scripts.
pub fn load_discovered_plugin(dir: &Path) -> Result<DiscoveredPlugin, Vec<PluginDiagnostic>> {
    let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);
    let raw = std::fs::read_to_string(&manifest_path).map_err(|err| {
        vec![PluginDiagnostic {
            code: "E_MANIFEST_MISSING".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: format!("failed to read {}: {err}", manifest_path.display()),
        }]
    })?;
    let manifest = parse_manifest(&raw)?;
    let host_path = dir.join(manifest.host_script_name());
    let window_path = dir.join(manifest.window_script_name());
    let host_script = host_path.is_file().then_some(host_path);
    let window_script = window_path.is_file().then_some(window_path);
    Ok(DiscoveredPlugin {
        dir: dir.to_path_buf(),
        manifest,
        host_script,
        window_script,
    })
}

fn is_valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
        && !id.starts_with('.')
}

fn is_safe_relative_script(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute() || !rel.ends_with(".luau") {
        return false;
    }
    !p.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    })
}

pub(crate) fn byte_offset_to_line(src: &str, offset: usize) -> usize {
    let clamped = offset.min(src.len());
    src[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
}

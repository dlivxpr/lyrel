//! Structured Editor & LSP configuration types and built-in language server presets.
//!
//! Pure data and helpers live here in `lyrel-foundation` (GPUI-free) so both
//! the Settings UI (`src/ui/settings/`) and the editor LSP engine
//! (`crates/lyrel-workbench-editor/src/lsp/`) share a single source of truth.
//!
//! **Security boundary**: executable commands, arguments, and environment
//! variables are stored and read exclusively from global user configuration
//! (`config.json`), never from repository/workspace files.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::host::HostId;

fn default_true() -> bool {
    true
}

/// Stable host key used for host-scoped LSP overrides and workspace opt-ins.
pub fn lsp_host_key(host: HostId) -> String {
    if host.is_local() {
        "local".to_owned()
    } else {
        format!("host-{}", host.0)
    }
}

/// How LSP semantic tokens interact with syntax highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticTokensMode {
    /// Layer LSP semantic tokens on top of Tree-sitter / TextMate syntax
    /// highlighting so syntax colors stay instant while typing and semantic
    /// refinements arrive asynchronously.
    #[default]
    Combined,
    /// Disable LSP semantic token highlighting.
    Off,
}

/// Global default activation policy for language servers in local or remote
/// workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LspActivationMode {
    /// Do not start language servers until the user explicitly opts in for the
    /// current workspace (persisted in `Config::lsp_workspace_opt_in`).
    #[default]
    OnDemand,
    /// Automatically start language servers when opening supported files.
    Auto,
    /// Never start language servers.
    Off,
}

/// Scope-specific command, argument, and environment overrides for an LSP server.
///
/// Applied on top of [`LspServerConfig`]'s base fields when launching or
/// inspecting the server on a matching host scope (local, remote, or a specific
/// remote host key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LspServerHostOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl LspServerHostOverride {
    pub fn is_empty(&self) -> bool {
        self.command.as_deref().is_none_or(|c| c.trim().is_empty())
            && self.args.is_none()
            && self.env.is_empty()
    }

    pub fn normalize(&mut self) {
        self.command = self
            .command
            .take()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        self.env.retain(|k, _| !k.trim().is_empty());
    }
}

/// User-defined language server entry or override for a built-in preset.
///
/// Stored strictly in global `config.json` (`lsp_servers`), never read from
/// repository files.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LspServerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initialization_options: Option<serde_json::Value>,
    /// Overrides applied only when running on `LocalHost`.
    #[serde(default, skip_serializing_if = "LspServerHostOverride::is_empty")]
    pub local: LspServerHostOverride,
    /// Overrides applied when running on remote hosts (unless overridden per host).
    #[serde(default, skip_serializing_if = "LspServerHostOverride::is_empty")]
    pub remote: LspServerHostOverride,
    /// Per-remote-host overrides keyed by [`lsp_host_key`] (e.g. `"host-42"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hosts: BTreeMap<String, LspServerHostOverride>,
}

impl Default for LspServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            languages: Vec::new(),
            command: None,
            args: None,
            env: BTreeMap::new(),
            settings: None,
            initialization_options: None,
            local: LspServerHostOverride::default(),
            remote: LspServerHostOverride::default(),
            hosts: BTreeMap::new(),
        }
    }
}

impl LspServerConfig {
    /// Resolve the effective command override for `host`.
    ///
    /// Precedence:
    /// - Local host: `local.command` -> base `command`.
    /// - Remote host: `hosts[host_key].command` -> `remote.command` -> base `command`.
    pub fn effective_command(&self, host: HostId) -> Option<&str> {
        fn non_empty(opt: Option<&str>) -> Option<&str> {
            opt.map(str::trim).filter(|s| !s.is_empty())
        }
        if host.is_local() {
            non_empty(self.local.command.as_deref()).or_else(|| non_empty(self.command.as_deref()))
        } else {
            let key = lsp_host_key(host);
            self.hosts
                .get(&key)
                .and_then(|ov| non_empty(ov.command.as_deref()))
                .or_else(|| non_empty(self.remote.command.as_deref()))
                .or_else(|| non_empty(self.command.as_deref()))
        }
    }

    /// Resolve the effective argument override for `host`.
    ///
    /// Precedence:
    /// - Local host: `local.args` -> base `args`.
    /// - Remote host: `hosts[host_key].args` -> `remote.args` -> base `args`.
    pub fn effective_args(&self, host: HostId) -> Option<&[String]> {
        if host.is_local() {
            self.local.args.as_deref().or(self.args.as_deref())
        } else {
            let key = lsp_host_key(host);
            self.hosts
                .get(&key)
                .and_then(|ov| ov.args.as_deref())
                .or(self.remote.args.as_deref())
                .or(self.args.as_deref())
        }
    }

    /// Resolve the effective environment map for `host` by layering overrides on
    /// top of base `env` (more specific scopes win on key collisions).
    pub fn effective_env(&self, host: HostId) -> BTreeMap<String, String> {
        let mut merged = self.env.clone();
        if host.is_local() {
            for (k, v) in &self.local.env {
                merged.insert(k.clone(), v.clone());
            }
        } else {
            for (k, v) in &self.remote.env {
                merged.insert(k.clone(), v.clone());
            }
            let key = lsp_host_key(host);
            if let Some(ov) = self.hosts.get(&key) {
                for (k, v) in &ov.env {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }
        merged
    }
}

/// Per-language server routing preferences stored in `Config::lsp_languages`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LspLanguageConfig {
    /// Preferred primary server id (e.g. `"pyright"`, `"basedpyright"`, `"vtsls"`).
    /// When `None`, the built-in default primary server for the language is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    /// Additional complementary server ids (e.g. `["ruff"]` or `["eslint"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<String>,
    /// Explicit formatter server id when formatting should be routed to a
    /// specific server (e.g. `"biome"` or `"ruff"`). When `None`, formatting
    /// falls back to the first capable active server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formatter: Option<String>,
}

impl LspLanguageConfig {
    pub fn is_empty(&self) -> bool {
        self.primary.is_none() && self.additional.is_empty() && self.formatter.is_none()
    }
}

/// Normalize a `(host_key, workspace_root)` pair into a stable persistence key
/// for `Config::lsp_workspace_opt_in`.
pub fn lsp_workspace_key(host_key: &str, workspace_root: &str) -> String {
    let host = host_key.trim();
    let host = if host.is_empty() { "local" } else { host };
    let normalized = normalize_workspace_root(workspace_root);
    format!("{host}::{normalized}")
}

fn normalize_workspace_root(workspace_root: &str) -> String {
    let trimmed = workspace_root.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut path = trimmed.replace('\\', "/");
    // Preserve Unix root `/` and Windows drive root `C:/`.
    while path.len() > 1 && path.ends_with('/') {
        let bytes = path.as_bytes();
        if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            break;
        }
        path.pop();
    }
    path
}

/// Built-in metadata for a standard stdio language server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinLspPreset {
    /// Stable identifier used in `lsp_servers` and `lsp_languages`.
    pub id: &'static str,
    /// Human-readable display name.
    pub display_name: &'static str,
    /// Default executable name searched on the host's `PATH`.
    pub command: &'static str,
    /// Default arguments passed to `command`.
    pub default_args: &'static [&'static str],
    /// Editor language ids handled by this server.
    pub languages: &'static [&'static str],
    /// Project root markers checked from nearest directory upward.
    pub root_markers: &'static [&'static str],
    /// Outer workspace markers that win over nearer `root_markers` (e.g. Cargo/Go workspaces).
    pub outer_markers: &'static [&'static str],
    /// Whether this preset is an auxiliary linter/formatter server (e.g. `ruff`,
    /// `eslint`, `biome`) rather than a primary language server.
    pub auxiliary: bool,
    /// Default JSON settings sent for `workspace/configuration`.
    pub default_settings_json: &'static str,
    /// Optional section extracted from `default_settings_json` for `initializationOptions`.
    pub init_section: Option<&'static str>,
}

/// Expanded catalog of built-in stdio language server presets.
pub const BUILTIN_LSP_PRESETS: &[BuiltinLspPreset] = &[
    BuiltinLspPreset {
        id: "rust-analyzer",
        display_name: "rust-analyzer",
        command: "rust-analyzer",
        default_args: &[],
        languages: &["rust"],
        root_markers: &["Cargo.toml"],
        outer_markers: &["Cargo.toml#workspace"],
        auxiliary: false,
        default_settings_json: r#"{ "rust-analyzer": { "checkOnSave": true, "check": { "command": "check" } } }"#,
        init_section: Some("rust-analyzer"),
    },
    BuiltinLspPreset {
        id: "typescript-language-server",
        display_name: "TypeScript Language Server",
        command: "typescript-language-server",
        default_args: &["--stdio"],
        languages: &["typescript", "tsx", "javascript"],
        root_markers: &["tsconfig.json", "jsconfig.json", "package.json"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "vtsls",
        display_name: "vtsls",
        command: "vtsls",
        default_args: &["--stdio"],
        languages: &["typescript", "tsx", "javascript"],
        root_markers: &["tsconfig.json", "jsconfig.json", "package.json"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "eslint",
        display_name: "ESLint",
        command: "vscode-eslint-language-server",
        default_args: &["--stdio"],
        languages: &["typescript", "tsx", "javascript"],
        root_markers: &[
            "eslint.config.js",
            "eslint.config.mjs",
            "eslint.config.cjs",
            ".eslintrc.json",
            ".eslintrc.js",
            "package.json",
        ],
        outer_markers: &[],
        auxiliary: true,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "biome",
        display_name: "Biome",
        command: "biome",
        default_args: &["lsp-proxy"],
        languages: &["typescript", "tsx", "javascript", "json", "css"],
        root_markers: &["biome.json", "biome.jsonc", "package.json"],
        outer_markers: &[],
        auxiliary: true,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "pyright",
        display_name: "Pyright",
        command: "pyright-langserver",
        default_args: &["--stdio"],
        languages: &["python"],
        root_markers: &[
            "pyproject.toml",
            "pyrightconfig.json",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: r#"{ "python": { "analysis": { "autoSearchPaths": true, "useLibraryCodeForTypes": true } } }"#,
        init_section: None,
    },
    BuiltinLspPreset {
        id: "basedpyright",
        display_name: "BasedPyright",
        command: "basedpyright-langserver",
        default_args: &["--stdio"],
        languages: &["python"],
        root_markers: &[
            "pyproject.toml",
            "pyrightconfig.json",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: r#"{ "basedpyright": { "analysis": { "autoSearchPaths": true, "useLibraryCodeForTypes": true } } }"#,
        init_section: None,
    },
    BuiltinLspPreset {
        id: "pylsp",
        display_name: "Python LSP Server (pylsp)",
        command: "pylsp",
        default_args: &[],
        languages: &["python"],
        root_markers: &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "ruff",
        display_name: "Ruff",
        command: "ruff",
        default_args: &["server"],
        languages: &["python"],
        root_markers: &["pyproject.toml", "ruff.toml", ".ruff.toml"],
        outer_markers: &[],
        auxiliary: true,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "gopls",
        display_name: "gopls",
        command: "gopls",
        default_args: &[],
        languages: &["go"],
        root_markers: &["go.mod"],
        outer_markers: &["go.work"],
        auxiliary: false,
        default_settings_json: r#"{ "gopls": {} }"#,
        init_section: Some("gopls"),
    },
    BuiltinLspPreset {
        id: "clangd",
        display_name: "clangd",
        command: "clangd",
        default_args: &[],
        languages: &["c", "cpp"],
        root_markers: &["compile_commands.json", "compile_flags.txt", ".clangd"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "vscode-json-language-server",
        display_name: "JSON Language Server",
        command: "vscode-json-language-server",
        default_args: &["--stdio"],
        languages: &["json"],
        root_markers: &["package.json"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "yaml-language-server",
        display_name: "YAML Language Server",
        command: "yaml-language-server",
        default_args: &["--stdio"],
        languages: &["yaml"],
        root_markers: &[],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "taplo",
        display_name: "Taplo",
        command: "taplo",
        default_args: &["lsp", "stdio"],
        languages: &["toml"],
        root_markers: &["taplo.toml", ".taplo.toml", "Cargo.toml", "pyproject.toml"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "vscode-html-language-server",
        display_name: "HTML Language Server",
        command: "vscode-html-language-server",
        default_args: &["--stdio"],
        languages: &["html"],
        root_markers: &["package.json"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "vscode-css-language-server",
        display_name: "CSS Language Server",
        command: "vscode-css-language-server",
        default_args: &["--stdio"],
        languages: &["css"],
        root_markers: &["package.json"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "bash-language-server",
        display_name: "Bash Language Server",
        command: "bash-language-server",
        default_args: &["start"],
        languages: &["bash"],
        root_markers: &[],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "lua-language-server",
        display_name: "Lua Language Server",
        command: "lua-language-server",
        default_args: &[],
        languages: &["lua"],
        root_markers: &[".luarc.json", ".luarc.jsonc", ".stylua.toml"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
    BuiltinLspPreset {
        id: "zls",
        display_name: "ZLS",
        command: "zls",
        default_args: &[],
        languages: &["zig"],
        root_markers: &["build.zig", "build.zig.zon"],
        outer_markers: &[],
        auxiliary: false,
        default_settings_json: "{}",
        init_section: None,
    },
];

/// Common languages surfaced in the Editor (Settings) per-language server selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommonLspLanguage {
    pub id: &'static str,
    pub display_name: &'static str,
    pub default_primary: &'static str,
}

pub const COMMON_LSP_LANGUAGES: &[CommonLspLanguage] = &[
    CommonLspLanguage {
        id: "rust",
        display_name: "Rust",
        default_primary: "rust-analyzer",
    },
    CommonLspLanguage {
        id: "typescript",
        display_name: "TypeScript",
        default_primary: "typescript-language-server",
    },
    CommonLspLanguage {
        id: "javascript",
        display_name: "JavaScript",
        default_primary: "typescript-language-server",
    },
    CommonLspLanguage {
        id: "python",
        display_name: "Python",
        default_primary: "pyright",
    },
    CommonLspLanguage {
        id: "go",
        display_name: "Go",
        default_primary: "gopls",
    },
    CommonLspLanguage {
        id: "c",
        display_name: "C",
        default_primary: "clangd",
    },
    CommonLspLanguage {
        id: "cpp",
        display_name: "C++",
        default_primary: "clangd",
    },
    CommonLspLanguage {
        id: "json",
        display_name: "JSON",
        default_primary: "vscode-json-language-server",
    },
    CommonLspLanguage {
        id: "yaml",
        display_name: "YAML",
        default_primary: "yaml-language-server",
    },
    CommonLspLanguage {
        id: "toml",
        display_name: "TOML",
        default_primary: "taplo",
    },
    CommonLspLanguage {
        id: "html",
        display_name: "HTML",
        default_primary: "vscode-html-language-server",
    },
    CommonLspLanguage {
        id: "css",
        display_name: "CSS",
        default_primary: "vscode-css-language-server",
    },
    CommonLspLanguage {
        id: "bash",
        display_name: "Bash / Shell",
        default_primary: "bash-language-server",
    },
    CommonLspLanguage {
        id: "lua",
        display_name: "Lua",
        default_primary: "lua-language-server",
    },
    CommonLspLanguage {
        id: "zig",
        display_name: "Zig",
        default_primary: "zls",
    },
];

pub fn builtin_lsp_preset(id: &str) -> Option<&'static BuiltinLspPreset> {
    BUILTIN_LSP_PRESETS.iter().find(|preset| preset.id == id)
}

pub fn default_primary_server_for_language(language: &str) -> Option<&'static str> {
    if let Some(common) = COMMON_LSP_LANGUAGES.iter().find(|lang| lang.id == language) {
        return Some(common.default_primary);
    }
    BUILTIN_LSP_PRESETS
        .iter()
        .find(|preset| !preset.auxiliary && preset.languages.contains(&language))
        .map(|preset| preset.id)
}

pub fn presets_for_language(language: &str) -> Vec<&'static BuiltinLspPreset> {
    BUILTIN_LSP_PRESETS
        .iter()
        .filter(|preset| preset.languages.contains(&language))
        .collect()
}

/// Candidate server ids for `language`, combining matching built-in presets and
/// user-defined entries in `lsp_servers` (preserving order without duplicates).
pub fn candidate_servers_for_language(
    language: &str,
    servers: &BTreeMap<String, LspServerConfig>,
) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for preset in BUILTIN_LSP_PRESETS {
        let override_langs = servers
            .get(preset.id)
            .filter(|cfg| !cfg.languages.is_empty())
            .map(|cfg| cfg.languages.as_slice());
        let matches = match override_langs {
            Some(langs) => langs.iter().any(|l| l == language),
            None => preset.languages.contains(&language),
        };
        if matches {
            ids.push(preset.id.to_string());
        }
    }
    for (id, cfg) in servers {
        if builtin_lsp_preset(id).is_some() {
            continue;
        }
        if cfg.languages.iter().any(|l| l == language) && !ids.iter().any(|existing| existing == id)
        {
            ids.push(id.clone());
        }
    }
    ids
}

/// Check whether `command` resolves to an executable file on the local host's
/// `PATH` (or directly if `command` contains a path separator).
pub fn resolve_local_command_on_path(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let path = PathBuf::from(command);
    if path.components().count() > 1 {
        return path.is_file().then_some(path);
    }
    let path_var = std::env::var_os("PATH")?;
    let pathext: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| ext.to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(command);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) {
            for ext in &pathext {
                let with_ext = dir.join(format!("{command}{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

//! Which language servers serve which files, where to find them on a [`Host`],
//! and which directory each server should treat as the project root.
//!
//! Effective server specifications are derived exclusively from the built-in
//! preset catalog (`BUILTIN_LSP_PRESETS`) combined with the user's global
//! `Config` (`lsp_servers` and `lsp_languages`). Repository files are **never**
//! read for executable commands, arguments, or environment variables.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use lyrel_foundation::core::config::Config;
use lyrel_foundation::core::lsp::{
    BUILTIN_LSP_PRESETS, BuiltinLspPreset, LspServerConfig, builtin_lsp_preset,
    default_primary_server_for_language,
};
use lyrel_host::{Host, HostId};

/// Markers every server falls back on when its own are nowhere to be found.
const FALLBACK_MARKERS: &[&str] = &[".git", ".hg", ".jj"];

/// Upper bound on a root-marker file read (e.g. `Cargo.toml` checked for
/// `[workspace]`).
const MARKER_READ_LIMIT: u64 = 128 * 1024;

/// Effective runtime specification for one language server, merged from a
/// built-in preset (if any) and the user's global `Config::lsp_servers`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveServerSpec {
    /// Stable server identifier (e.g. `"rust-analyzer"`, `"pyright"`, `"ruff"`,
    /// or a user-defined custom server id).
    pub id: String,
    /// Human-readable label shown in the status bar and popover menu.
    pub display_name: String,
    /// Executable program name or path resolved on the target [`Host`].
    pub command: String,
    /// Arguments passed to `command`.
    pub args: Vec<String>,
    /// Extra environment variables passed to `command`.
    pub env: BTreeMap<String, String>,
    /// Editor language ids this server handles.
    pub languages: Vec<String>,
    /// Files or directories whose presence marks a project root, nearest first.
    pub root_markers: Vec<String>,
    /// Outer workspace markers that win over a nearer `root_markers` entry.
    pub outer_markers: Vec<String>,
    /// Settings object answered for `workspace/configuration` and sent via
    /// `workspace/didChangeConfiguration`.
    pub settings: serde_json::Value,
    /// Value sent as `initializationOptions` in `initialize`.
    pub initialization_options: serde_json::Value,
}

impl EffectiveServerSpec {
    pub fn from_preset(
        preset: &BuiltinLspPreset,
        override_cfg: Option<&LspServerConfig>,
    ) -> Option<Self> {
        Self::from_preset_for_host(preset, override_cfg, HostId::LOCAL)
    }

    pub fn from_preset_for_host(
        preset: &BuiltinLspPreset,
        override_cfg: Option<&LspServerConfig>,
        host: HostId,
    ) -> Option<Self> {
        if override_cfg.is_some_and(|c| !c.enabled) {
            return None;
        }
        let command = override_cfg
            .and_then(|c| c.effective_command(host))
            .unwrap_or(preset.command)
            .to_owned();
        if command.is_empty() {
            return None;
        }
        let args = override_cfg
            .and_then(|c| c.effective_args(host))
            .map(|a| a.to_vec())
            .unwrap_or_else(|| {
                preset
                    .default_args
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            });
        let env = override_cfg
            .map(|c| c.effective_env(host))
            .unwrap_or_default();
        let languages = override_cfg
            .filter(|c| !c.languages.is_empty())
            .map(|c| c.languages.clone())
            .unwrap_or_else(|| preset.languages.iter().map(|s| (*s).to_owned()).collect());
        let default_settings: serde_json::Value =
            serde_json::from_str(preset.default_settings_json)
                .unwrap_or_else(|_| serde_json::json!({}));
        let settings = override_cfg
            .and_then(|c| c.settings.clone())
            .unwrap_or(default_settings);
        let initialization_options = override_cfg
            .and_then(|c| c.initialization_options.clone())
            .unwrap_or_else(|| match preset.init_section {
                Some(section) => configuration_item(&settings, Some(section)),
                None => serde_json::Value::Null,
            });
        Some(Self {
            id: preset.id.to_owned(),
            display_name: preset.display_name.to_owned(),
            command,
            args,
            env,
            languages,
            root_markers: preset
                .root_markers
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            outer_markers: preset
                .outer_markers
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            settings,
            initialization_options,
        })
    }

    pub fn from_custom(id: &str, cfg: &LspServerConfig) -> Option<Self> {
        Self::from_custom_for_host(id, cfg, HostId::LOCAL)
    }

    pub fn from_custom_for_host(id: &str, cfg: &LspServerConfig, host: HostId) -> Option<Self> {
        if !cfg.enabled {
            return None;
        }
        let command = cfg.effective_command(host)?;
        let settings = cfg
            .settings
            .clone()
            .unwrap_or_else(|| serde_json::json!({}));
        let initialization_options = cfg
            .initialization_options
            .clone()
            .unwrap_or(serde_json::Value::Null);
        Some(Self {
            id: id.to_owned(),
            display_name: id.to_owned(),
            command: command.to_owned(),
            args: cfg
                .effective_args(host)
                .map(|a| a.to_vec())
                .unwrap_or_default(),
            env: cfg.effective_env(host),
            languages: cfg.languages.clone(),
            root_markers: Vec::new(),
            outer_markers: Vec::new(),
            settings,
            initialization_options,
        })
    }
}

/// Resolve a single server id against built-in presets and global `Config` for
/// the local host. Returns `None` when disabled, unknown, or missing a command.
pub fn effective_server_spec(id: &str, cfg: &Config) -> Option<EffectiveServerSpec> {
    effective_server_spec_for_host(id, HostId::LOCAL, cfg)
}

/// Resolve a single server id against built-in presets and global `Config` for
/// `host`. Returns `None` when disabled, unknown, or missing a command.
pub fn effective_server_spec_for_host(
    id: &str,
    host: HostId,
    cfg: &Config,
) -> Option<EffectiveServerSpec> {
    let override_cfg = cfg.lsp_servers.get(id);
    if let Some(preset) = builtin_lsp_preset(id) {
        EffectiveServerSpec::from_preset_for_host(preset, override_cfg, host)
    } else {
        override_cfg.and_then(|c| EffectiveServerSpec::from_custom_for_host(id, c, host))
    }
}

/// The ordered list of enabled language servers configured for `language` on
/// the local host.
pub fn effective_servers_for_language(language: &str, cfg: &Config) -> Vec<EffectiveServerSpec> {
    effective_servers_for_language_on_host(language, HostId::LOCAL, cfg)
}

/// The ordered list of enabled language servers configured for `language` on
/// `host`.
///
/// Order:
/// 1. Configured `lsp_languages[language].primary`, or the built-in default
///    primary server for `language` (falling back to the first enabled custom
///    server declaring `language` when no built-in primary exists).
/// 2. Configured `lsp_languages[language].additional` in declared order.
/// 3. Configured `lsp_languages[language].formatter` if not already included.
pub fn effective_servers_for_language_on_host(
    language: &str,
    host: HostId,
    cfg: &Config,
) -> Vec<EffectiveServerSpec> {
    let lang_cfg = cfg.lsp_languages.get(language);
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_id = |id: String| {
        if !id.is_empty() && seen.insert(id.clone()) {
            ids.push(id);
        }
    };

    if let Some(primary) = lang_cfg.and_then(|l| l.primary.as_deref()) {
        push_id(primary.to_owned());
    } else if let Some(default_primary) = default_primary_server_for_language(language) {
        push_id(default_primary.to_owned());
    } else {
        // Check if a built-in preset was overridden to cover this language,
        // or a user-defined custom server covers it.
        if let Some(id) = first_custom_or_overridden_server(language, cfg) {
            push_id(id);
        }
    }

    if let Some(lang_cfg) = lang_cfg {
        for extra in &lang_cfg.additional {
            push_id(extra.clone());
        }
        if let Some(formatter) = lang_cfg.formatter.as_deref() {
            push_id(formatter.to_owned());
        }
    }

    ids.into_iter()
        .filter_map(|id| effective_server_spec_for_host(&id, host, cfg))
        .collect()
}

fn first_custom_or_overridden_server(language: &str, cfg: &Config) -> Option<String> {
    for preset in BUILTIN_LSP_PRESETS {
        if let Some(override_cfg) = cfg.lsp_servers.get(preset.id)
            && override_cfg.enabled
            && override_cfg.languages.iter().any(|l| l == language)
        {
            return Some(preset.id.to_owned());
        }
    }
    for (id, server_cfg) in &cfg.lsp_servers {
        if builtin_lsp_preset(id).is_some() {
            continue;
        }
        if server_cfg.enabled && server_cfg.languages.iter().any(|l| l == language) {
            return Some(id.clone());
        }
    }
    None
}

/// One item of a `workspace/configuration` answer: the part of `settings`
/// under the dotted `section`, or all of it when none is named. A section
/// lyrel sets nothing for gets an empty object rather than `null` — several
/// servers read fields off the answer and fail on a null.
pub fn configuration_item(
    settings: &serde_json::Value,
    section: Option<&str>,
) -> serde_json::Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else {
        return settings.clone();
    };
    section
        .split('.')
        .try_fold(settings, |value, key| value.get(key))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

/// The `languageId` a server expects in `didOpen`, which is finer-grained
/// than the editor's highlighting language: JSX and TSX are their own ids.
pub fn language_id(path: &Path, language: &str) -> &'static str {
    let ext = path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match (language, ext.as_str()) {
        ("javascript", "jsx") => "javascriptreact",
        ("tsx", _) => "typescriptreact",
        ("typescript", _) => "typescript",
        ("javascript", _) => "javascript",
        ("rust", _) => "rust",
        ("python", _) => "python",
        ("go", _) => "go",
        ("c", _) => "c",
        ("cpp", _) => "cpp",
        ("json", _) => "json",
        ("yaml", _) => "yaml",
        ("toml", _) => "toml",
        ("html", _) => "html",
        ("css", _) => "css",
        ("bash" | "sh" | "shell", _) => "shellscript",
        ("lua", _) => "lua",
        ("zig", _) => "zig",
        _ => "plaintext",
    }
}

/// Resolve `spec.command` on `host` (must be called off the UI thread).
pub fn resolve_on_host(host: &dyn Host, spec: &EffectiveServerSpec) -> io::Result<Option<PathBuf>> {
    host.resolve_executable(&spec.command)
}

/// Host-separator-aware parent directory computation.
///
/// Necessary because a Windows desktop client may hold Unix remote paths
/// (`/home/user/repo/src/lib.rs`) whose separator is `'/'`, and vice versa.
pub fn host_parent(path: &Path, separator: char) -> Option<PathBuf> {
    if separator == std::path::MAIN_SEPARATOR {
        return path.parent().map(Path::to_path_buf);
    }
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(separator);
    if trimmed.is_empty() {
        return None;
    }
    let idx = trimmed.rfind(separator)?;
    if idx == 0 {
        return Some(PathBuf::from(separator.to_string()));
    }
    let prefix = &trimmed[..idx];
    // Preserve Windows drive roots like `C:\` when parsed on Unix.
    if separator == '\\' && prefix.len() == 2 && prefix.as_bytes()[1] == b':' {
        return Some(PathBuf::from(format!("{prefix}\\")));
    }
    Some(PathBuf::from(prefix))
}

/// Host-separator-aware path join.
pub fn host_join(dir: &Path, child: &str, separator: char) -> PathBuf {
    if separator == std::path::MAIN_SEPARATOR {
        return dir.join(child);
    }
    let base = dir.to_string_lossy();
    if base.ends_with(separator) {
        PathBuf::from(format!("{base}{child}"))
    } else {
        PathBuf::from(format!("{base}{separator}{child}"))
    }
}

/// Ancestors of `dir` (inclusive), walking up using `separator`.
fn host_ancestors(dir: &Path, separator: char) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = Some(dir.to_path_buf());
    while let Some(p) = current {
        let next = host_parent(&p, separator);
        let is_root = next.as_deref() == Some(p.as_path()) || next.is_none();
        out.push(p);
        if is_root {
            break;
        }
        current = next;
    }
    out
}

fn is_host_fs_root(path: &Path, separator: char) -> bool {
    let s = path.to_string_lossy();
    if separator == '/' {
        s == "/"
    } else {
        let trimmed = s.trim_end_matches(['\\', '/']);
        trimmed.is_empty()
            || (trimmed.len() == 2
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':')
    }
}

fn path_starts_with(path: &Path, prefix: &Path, separator: char) -> bool {
    if separator == std::path::MAIN_SEPARATOR {
        return path.starts_with(prefix);
    }
    let p = path.to_string_lossy();
    let pre = prefix.to_string_lossy();
    let pre_trimmed = pre.trim_end_matches(separator);
    if pre_trimmed.is_empty() {
        return p.starts_with(separator);
    }
    p == pre_trimmed || p.starts_with(pre_trimmed) && p[pre_trimmed.len()..].starts_with(separator)
}

/// The directory a server should open as the project that contains `file`,
/// discovered strictly through [`Host`] operations (must run off the UI thread).
///
/// The nearest ancestor holding one of `spec.root_markers` wins; above it,
/// the furthest ancestor holding an `spec.outer_markers` entry wins over that
/// (e.g. a `Cargo.toml` with `[workspace]` above a member crate). Without any
/// marker, a version-control root (`.git`, `.hg`, `.jj`) is chosen, and
/// without that the file's own directory. The home directory and the
/// filesystem root are never chosen.
pub fn find_root_on_host(
    host: &dyn Host,
    file: &Path,
    spec: &EffectiveServerSpec,
    home: Option<&Path>,
) -> PathBuf {
    let sep = host.separator();
    let dir = host_parent(file, sep).unwrap_or_else(|| file.to_path_buf());
    let too_broad = |p: &Path| is_host_fs_root(p, sep) || home.is_some_and(|h| h == p);
    let ancestors: Vec<PathBuf> = host_ancestors(&dir, sep)
        .into_iter()
        .filter(|p| !too_broad(p))
        .collect();

    let nearest = ancestors.iter().find(|p| {
        spec.root_markers
            .iter()
            .any(|m| has_marker_on_host(host, p, m, sep))
    });
    let outer = ancestors.iter().rev().find(|p| {
        spec.outer_markers
            .iter()
            .any(|m| has_marker_on_host(host, p, m, sep))
    });
    let chosen = match (nearest, outer) {
        // Only an outer marker that actually encloses the nearest root counts.
        (Some(near), Some(out)) if path_starts_with(near, out, sep) => Some(out),
        (Some(near), _) => Some(near),
        (None, Some(out)) => Some(out),
        (None, None) => ancestors.iter().find(|p| {
            FALLBACK_MARKERS
                .iter()
                .any(|m| host.exists(&host_join(p, m, sep)))
        }),
    };
    chosen.cloned().unwrap_or(dir)
}

/// `name` exists in `dir` on `host`. `Cargo.toml#workspace` asks for a
/// `Cargo.toml` with a `[workspace]` table in it.
fn has_marker_on_host(host: &dyn Host, dir: &Path, marker: &str, separator: char) -> bool {
    match marker.split_once('#') {
        Some((file, table)) => {
            let needle = format!("[{table}]");
            host.read_file(&host_join(dir, file, separator), MARKER_READ_LIMIT)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .is_some_and(|text| text.lines().any(|line| line.trim() == needle))
        }
        None => host.exists(&host_join(dir, marker, separator)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_foundation::core::lsp::LspLanguageConfig;

    fn local_host() -> lyrel_host::SharedHost {
        lyrel_host::local::new()
    }

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        for f in files {
            let p = dir.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            if f.ends_with('/') {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                let body = if f.ends_with("ws/Cargo.toml") {
                    "[workspace]\nmembers = [\"crates/*\"]\n"
                } else {
                    "[package]\nname = \"x\"\n"
                };
                std::fs::write(&p, body).unwrap();
            }
        }
        dir
    }

    fn default_spec(lang: &str) -> EffectiveServerSpec {
        let cfg = Config::default();
        effective_servers_for_language(lang, &cfg)
            .into_iter()
            .next()
            .unwrap()
    }

    #[test]
    fn a_member_crate_opens_as_its_cargo_workspace() {
        let t = tree(&[
            "ws/Cargo.toml",
            "ws/crates/a/Cargo.toml",
            "ws/crates/a/src/lib.rs",
        ]);
        let host = local_host();
        let root = find_root_on_host(
            host.as_ref(),
            &t.path().join("ws/crates/a/src/lib.rs"),
            &default_spec("rust"),
            None,
        );
        assert_eq!(root, t.path().join("ws"));
    }

    #[test]
    fn a_crate_outside_any_workspace_is_its_own_root() {
        let t = tree(&["solo/Cargo.toml", "solo/src/main.rs"]);
        let host = local_host();
        let root = find_root_on_host(
            host.as_ref(),
            &t.path().join("solo/src/main.rs"),
            &default_spec("rust"),
            None,
        );
        assert_eq!(root, t.path().join("solo"));
    }

    #[test]
    fn the_nearest_package_json_wins_for_typescript() {
        let t = tree(&[
            "repo/package.json",
            "repo/web/package.json",
            "repo/web/src/a.ts",
        ]);
        let host = local_host();
        let root = find_root_on_host(
            host.as_ref(),
            &t.path().join("repo/web/src/a.ts"),
            &default_spec("typescript"),
            None,
        );
        assert_eq!(root, t.path().join("repo/web"));
    }

    #[test]
    fn a_go_work_above_the_module_wins() {
        let t = tree(&["w/go.work", "w/svc/go.mod", "w/svc/main.go"]);
        let host = local_host();
        assert_eq!(
            find_root_on_host(
                host.as_ref(),
                &t.path().join("w/svc/main.go"),
                &default_spec("go"),
                None
            ),
            t.path().join("w")
        );
    }

    #[test]
    fn without_markers_the_repository_and_then_the_folder_are_used() {
        let t = tree(&["repo/.git/", "repo/tools/x.py", "loose/y.py"]);
        let host = local_host();
        let py = default_spec("python");
        assert_eq!(
            find_root_on_host(host.as_ref(), &t.path().join("repo/tools/x.py"), &py, None),
            t.path().join("repo")
        );
        assert_eq!(
            find_root_on_host(host.as_ref(), &t.path().join("loose/y.py"), &py, None),
            t.path().join("loose")
        );
    }

    #[test]
    fn home_is_never_a_root_even_with_a_dotfiles_repository() {
        let t = tree(&["home/.git/", "home/notes/n.py"]);
        let home = t.path().join("home");
        let host = local_host();
        let py = default_spec("python");
        assert_eq!(
            find_root_on_host(host.as_ref(), &home.join("notes/n.py"), &py, Some(&home)),
            home.join("notes")
        );
    }

    #[test]
    fn language_ids_cover_common_languages_and_jsx_tsx() {
        assert_eq!(
            language_id(Path::new("a.jsx"), "javascript"),
            "javascriptreact"
        );
        assert_eq!(language_id(Path::new("a.js"), "javascript"), "javascript");
        assert_eq!(language_id(Path::new("a.tsx"), "tsx"), "typescriptreact");
        assert_eq!(language_id(Path::new("a.rs"), "rust"), "rust");
        assert_eq!(language_id(Path::new("a.sh"), "bash"), "shellscript");
        assert_eq!(language_id(Path::new("a.zig"), "zig"), "zig");
        assert_eq!(language_id(Path::new("a.lua"), "lua"), "lua");
    }

    #[test]
    fn configuration_answers_by_section_and_never_with_null() {
        let ra = default_spec("rust");
        assert_eq!(
            configuration_item(&ra.settings, Some("rust-analyzer"))["checkOnSave"],
            serde_json::json!(true)
        );
        assert_eq!(
            configuration_item(&ra.settings, Some("rust-analyzer.check.command")),
            serde_json::json!("check")
        );
        assert_eq!(
            configuration_item(&ra.settings, Some("editor")),
            serde_json::json!({})
        );
        assert_eq!(configuration_item(&ra.settings, None), ra.settings);
        assert_eq!(
            ra.initialization_options["checkOnSave"],
            serde_json::json!(true)
        );
        let cfg = Config::default();
        for preset in BUILTIN_LSP_PRESETS {
            let spec = effective_server_spec(preset.id, &cfg).unwrap();
            assert!(spec.settings.is_object(), "{} settings parse", spec.id);
        }
    }

    #[test]
    fn effective_servers_respect_primary_additional_formatter_and_disabled() {
        let mut cfg = Config::default();
        cfg.lsp_languages.insert(
            "python".into(),
            LspLanguageConfig {
                primary: Some("basedpyright".into()),
                additional: vec!["ruff".into()],
                formatter: Some("ruff".into()),
            },
        );
        let specs = effective_servers_for_language("python", &cfg);
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["basedpyright", "ruff"]);

        // Disabling ruff removes it from effective specs.
        cfg.lsp_servers.insert(
            "ruff".into(),
            LspServerConfig {
                enabled: false,
                ..Default::default()
            },
        );
        let specs = effective_servers_for_language("python", &cfg);
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["basedpyright"]);

        // Custom server for a language without built-in preset.
        cfg.lsp_servers.insert(
            "nixd".into(),
            LspServerConfig {
                enabled: true,
                languages: vec!["nix".into()],
                command: Some("nixd".into()),
                args: Some(vec!["--inlay-hints=false".into()]),
                ..Default::default()
            },
        );
        let specs = effective_servers_for_language("nix", &cfg);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "nixd");
        assert_eq!(specs[0].command, "nixd");
        assert_eq!(specs[0].args, vec!["--inlay-hints=false"]);
    }

    #[test]
    fn effective_server_spec_for_host_resolves_local_remote_and_per_host_overrides() {
        use lyrel_foundation::core::config::{LspServerHostOverride, lsp_host_key};

        let mut cfg = Config::default();
        cfg.lsp_servers.insert(
            "rust-analyzer".into(),
            LspServerConfig {
                enabled: true,
                env: BTreeMap::from([("BASE".into(), "1".into())]),
                local: LspServerHostOverride {
                    command: Some(r"C:\Users\dev\.cargo\bin\rust-analyzer.exe".into()),
                    args: Some(vec!["--local".into()]),
                    env: BTreeMap::from([("SIDE".into(), "local".into())]),
                },
                remote: LspServerHostOverride {
                    command: Some("/opt/rust/bin/rust-analyzer".into()),
                    args: Some(vec!["--remote".into()]),
                    env: BTreeMap::from([("SIDE".into(), "remote".into())]),
                },
                hosts: BTreeMap::from([(
                    lsp_host_key(HostId(99)),
                    LspServerHostOverride {
                        command: Some("/srv/special/rust-analyzer".into()),
                        args: None,
                        env: BTreeMap::from([("SIDE".into(), "host99".into())]),
                    },
                )]),
                ..Default::default()
            },
        );

        let local = effective_server_spec_for_host("rust-analyzer", HostId::LOCAL, &cfg).unwrap();
        assert_eq!(local.command, r"C:\Users\dev\.cargo\bin\rust-analyzer.exe");
        assert_eq!(local.args, vec!["--local"]);
        assert_eq!(local.env.get("SIDE").map(String::as_str), Some("local"));
        assert_eq!(local.env.get("BASE").map(String::as_str), Some("1"));

        let generic_remote =
            effective_server_spec_for_host("rust-analyzer", HostId(42), &cfg).unwrap();
        assert_eq!(generic_remote.command, "/opt/rust/bin/rust-analyzer");
        assert_eq!(generic_remote.args, vec!["--remote"]);
        assert_eq!(
            generic_remote.env.get("SIDE").map(String::as_str),
            Some("remote")
        );

        let special_remote =
            effective_server_spec_for_host("rust-analyzer", HostId(99), &cfg).unwrap();
        assert_eq!(special_remote.command, "/srv/special/rust-analyzer");
        assert_eq!(special_remote.args, vec!["--remote"]);
        assert_eq!(
            special_remote.env.get("SIDE").map(String::as_str),
            Some("host99")
        );

        // When only a local override is set on a built-in preset, remote hosts fall back to preset default.
        let mut local_only_cfg = Config::default();
        local_only_cfg.lsp_servers.insert(
            "rust-analyzer".into(),
            LspServerConfig {
                enabled: true,
                local: LspServerHostOverride {
                    command: Some(r"C:\tools\rust-analyzer.exe".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let remote_default =
            effective_server_spec_for_host("rust-analyzer", HostId(55), &local_only_cfg).unwrap();
        assert_eq!(remote_default.command, "rust-analyzer");
    }
}

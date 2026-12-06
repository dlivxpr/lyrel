//! Offline `lyrel plugin check <dir>` validator for `plugin.toml` manifests and
//! Luau `--!strict` scripts.

use std::path::Path;

use mlua::Lua;
use serde::{Deserialize, Serialize};

use crate::manifest::{
    DiagnosticSeverity, PLUGIN_MANIFEST_FILE, PluginDiagnostic, PluginManifest, parse_manifest,
};

/// Structured offline validation report for a plugin directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCheckReport {
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u32>,
    pub has_host_script: bool,
    pub has_window_script: bool,
    pub diagnostics: Vec<PluginDiagnostic>,
}

/// Validate a plugin directory offline:
/// 1. Parse and validate `plugin.toml` (fail-closed capability manifest).
/// 2. Verify at least one of `host.luau` / `window.luau` exists.
/// 3. Verify every script starts with `--!strict`.
/// 4. Compile every script through vendored Luau to catch syntax/compiler errors.
/// 5. Enforce window-half zero-I/O static lints (no `io.`, `os.`, `lyrel.fs`, `lyrel.net`, `lyrel.process`).
/// 6. Verify host-half capability declarations match script API usage.
pub fn check_plugin_dir(dir: &Path) -> PluginCheckReport {
    let mut diagnostics = Vec::new();
    let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);

    let raw_manifest = match std::fs::read_to_string(&manifest_path) {
        Ok(raw) => raw,
        Err(err) => {
            diagnostics.push(PluginDiagnostic {
                code: "E_MANIFEST_MISSING".to_owned(),
                severity: DiagnosticSeverity::Error,
                file: PLUGIN_MANIFEST_FILE.to_owned(),
                line: None,
                message: format!("failed to read {}: {err}", manifest_path.display()),
            });
            return PluginCheckReport {
                valid: false,
                plugin_id: None,
                api_version: None,
                has_host_script: false,
                has_window_script: false,
                diagnostics,
            };
        }
    };

    let manifest = match parse_manifest(&raw_manifest) {
        Ok(m) => m,
        Err(manifest_diags) => {
            diagnostics.extend(manifest_diags);
            return PluginCheckReport {
                valid: false,
                plugin_id: None,
                api_version: None,
                has_host_script: false,
                has_window_script: false,
                diagnostics,
            };
        }
    };

    let host_name = manifest.host_script_name().to_owned();
    let window_name = manifest.window_script_name().to_owned();
    let host_path = dir.join(&host_name);
    let window_path = dir.join(&window_name);
    let has_host_script = host_path.is_file();
    let has_window_script = window_path.is_file();

    if !has_host_script && !has_window_script {
        diagnostics.push(PluginDiagnostic {
            code: "E_NO_ENTRYPOINTS".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: PLUGIN_MANIFEST_FILE.to_owned(),
            line: None,
            message: format!(
                "plugin directory must contain at least one script ({host_name} or {window_name})"
            ),
        });
    }

    if has_host_script {
        validate_script(&host_path, &host_name, ScriptHalf::Host, &manifest, &mut diagnostics);
    }
    if has_window_script {
        validate_script(
            &window_path,
            &window_name,
            ScriptHalf::Window,
            &manifest,
            &mut diagnostics,
        );
    }

    let valid = !diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error);

    PluginCheckReport {
        valid,
        plugin_id: Some(manifest.id),
        api_version: Some(manifest.api_version),
        has_host_script,
        has_window_script,
        diagnostics,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptHalf {
    Host,
    Window,
}

fn validate_script(
    path: &Path,
    rel_name: &str,
    half: ScriptHalf,
    manifest: &PluginManifest,
    diagnostics: &mut Vec<PluginDiagnostic>,
) {
    let source = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(err) => {
            diagnostics.push(PluginDiagnostic {
                code: "E_SCRIPT_IO".to_owned(),
                severity: DiagnosticSeverity::Error,
                file: rel_name.to_owned(),
                line: None,
                message: format!("failed to read {rel_name}: {err}"),
            });
            return;
        }
    };

    // 1. Require `--!strict` directive at the top of the file (ignoring leading blank lines / BOM).
    let trimmed_start = source.trim_start_matches('\u{feff}');
    let first_non_empty = trimmed_start
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if first_non_empty != "--!strict" {
        diagnostics.push(PluginDiagnostic {
            code: "E_STRICT_MISSING".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: rel_name.to_owned(),
            line: Some(1),
            message: format!(
                "{rel_name} must begin with `--!strict` directive (found {:?})",
                first_non_empty
            ),
        });
    }

    // 2. Compile with vendored Luau compiler (syntax & chunk compilation without executing).
    let lua = Lua::new();
    if let Err(err) = lua.load(&source).set_name(rel_name).into_function() {
        diagnostics.push(PluginDiagnostic {
            code: "E_LUAU_SYNTAX".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: rel_name.to_owned(),
            line: extract_luau_error_line(&err.to_string()),
            message: format!("Luau compile error: {err}"),
        });
    }

    // 3. Static half-specific lints.
    match half {
        ScriptHalf::Window => {
            let forbidden_tokens = [
                ("lyrel.fs", "window.luau must not access direct filesystem APIs"),
                ("lyrel.net", "window.luau must not access direct network APIs"),
                ("lyrel.process", "window.luau must not spawn processes"),
                ("io.", "window.luau has no direct Lua io library"),
                ("os.execute", "window.luau has no direct Lua os.execute"),
                ("os.remove", "window.luau has no direct Lua os.remove"),
                ("loadfile", "window.luau cannot load files directly"),
                ("dofile", "window.luau cannot execute files directly"),
            ];
            for (idx, line) in source.lines().enumerate() {
                let code_part = strip_line_comment(line);
                for (token, reason) in forbidden_tokens {
                    if code_part.contains(token) {
                        diagnostics.push(PluginDiagnostic {
                            code: "E_WINDOW_FORBIDDEN_IO".to_owned(),
                            severity: DiagnosticSeverity::Error,
                            file: rel_name.to_owned(),
                            line: Some(idx + 1),
                            message: format!("forbidden token `{token}`: {reason}"),
                        });
                    }
                }
            }
        }
        ScriptHalf::Host => {
            let checks = [
                (
                    "lyrel.emit_block",
                    manifest.capabilities.host_blocks,
                    "capabilities.host_blocks = true",
                ),
                (
                    "lyrel.register_lens",
                    manifest.capabilities.command_lenses,
                    "capabilities.command_lenses = true",
                ),
                (
                    "lyrel.fs.read",
                    !manifest.capabilities.fs_read.is_empty(),
                    "capabilities.fs_read",
                ),
                (
                    "lyrel.fs.write",
                    !manifest.capabilities.fs_write.is_empty(),
                    "capabilities.fs_write",
                ),
                (
                    "lyrel.net.",
                    !manifest.capabilities.network.is_empty(),
                    "capabilities.network",
                ),
                (
                    "lyrel.process.",
                    !manifest.capabilities.process_exec.is_empty(),
                    "capabilities.process_exec",
                ),
            ];
            for (idx, line) in source.lines().enumerate() {
                let code_part = strip_line_comment(line);
                for (token, permitted, cap_name) in checks {
                    if code_part.contains(token) && !permitted {
                        diagnostics.push(PluginDiagnostic {
                            code: "W_CAPABILITY_UNDECLARED".to_owned(),
                            severity: DiagnosticSeverity::Warning,
                            file: rel_name.to_owned(),
                            line: Some(idx + 1),
                            message: format!(
                                "`{token}` is called but `{cap_name}` is not declared in plugin.toml (will be denied fail-closed at runtime)"
                            ),
                        });
                    }
                }
            }
        }
    }
}

fn strip_line_comment(line: &str) -> &str {
    match line.find("--") {
        Some(pos) => &line[..pos],
        None => line,
    }
}

fn extract_luau_error_line(msg: &str) -> Option<usize> {
    // Luau errors typically format as `[string "host.luau"]:3: ...`
    let after_colon = msg.split("]:").nth(1)?;
    let num_str = after_colon.split(':').next()?.trim();
    num_str.parse::<usize>().ok()
}

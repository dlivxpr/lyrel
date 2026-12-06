//! Offline `lyrel plugin check <dir>` validator for `plugin.toml` manifests and
//! Luau `--!strict` scripts.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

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
        validate_script(
            &host_path,
            &host_name,
            ScriptHalf::Host,
            &manifest,
            &mut diagnostics,
        );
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

    // 3. Offline `--!strict` static checks (undeclared globals & missing type annotations)
    //    plus optional `luau-analyze` invocation when available on PATH.
    lint_strict_mode(&source, rel_name, diagnostics);
    run_optional_luau_analyze(path, rel_name, diagnostics);

    // 4. Static half-specific lints.
    match half {
        ScriptHalf::Window => {
            let forbidden_tokens = [
                (
                    "lyrel.fs",
                    "window.luau must not access direct filesystem APIs",
                ),
                (
                    "lyrel.net",
                    "window.luau must not access direct network APIs",
                ),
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

fn is_luau_builtin_or_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "lyrel"
            | "tostring"
            | "tonumber"
            | "type"
            | "typeof"
            | "pairs"
            | "ipairs"
            | "next"
            | "pcall"
            | "xpcall"
            | "error"
            | "assert"
            | "select"
            | "unpack"
            | "string"
            | "table"
            | "math"
            | "bit32"
            | "utf8"
            | "os"
            | "io"
            | "coroutine"
            | "buffer"
            | "print"
            | "require"
            | "setmetatable"
            | "getmetatable"
            | "rawequal"
            | "rawget"
            | "rawset"
            | "rawlen"
            | "newproxy"
            | "_G"
            | "_VERSION"
            | "_"
            | "self"
            | "and"
            | "break"
            | "continue"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "export"
            | "false"
            | "for"
            | "function"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn collect_declared_locals(source: &str) -> HashSet<String> {
    let mut locals = HashSet::new();
    for line in source.lines() {
        let code = strip_line_comment(line).trim();
        if let Some(rest) = code.strip_prefix("local function ") {
            if let Some(name) = rest.split('(').next().map(str::trim)
                && !name.is_empty()
            {
                locals.insert(name.to_owned());
            }
        } else if let Some(rest) = code.strip_prefix("local ") {
            let lhs = rest.split('=').next().unwrap_or(rest);
            for part in lhs.split(',') {
                let name = part.split(':').next().unwrap_or(part).trim();
                if !name.is_empty()
                    && name.bytes().next().is_some_and(is_ident_start)
                    && name.bytes().all(is_ident_continue)
                {
                    locals.insert(name.to_owned());
                }
            }
        } else if let Some(rest) = code.strip_prefix("for ") {
            let lhs = rest
                .split(" in ")
                .next()
                .and_then(|s| s.split('=').next())
                .unwrap_or("");
            for part in lhs.split(',') {
                let name = part.split(':').next().unwrap_or(part).trim();
                if !name.is_empty()
                    && name.bytes().next().is_some_and(is_ident_start)
                    && name.bytes().all(is_ident_continue)
                {
                    locals.insert(name.to_owned());
                }
            }
        }
        // Collect function parameter names on any `function ...(...)` header.
        if let Some(fn_pos) = code.find("function")
            && let Some(open) = code[fn_pos..].find('(')
            && let Some(close) = code[fn_pos + open + 1..].find(')')
        {
            let params = &code[fn_pos + open + 1..fn_pos + open + 1 + close];
            for param in params.split(',') {
                let name = param.split(':').next().unwrap_or(param).trim();
                if !name.is_empty()
                    && name != "..."
                    && name.bytes().next().is_some_and(is_ident_start)
                    && name.bytes().all(is_ident_continue)
                {
                    locals.insert(name.to_owned());
                }
            }
        }
    }
    locals
}

fn lint_strict_mode(source: &str, rel_name: &str, diagnostics: &mut Vec<PluginDiagnostic>) {
    let locals = collect_declared_locals(source);
    let mut brace_depth: usize = 0;

    for (idx, line) in source.lines().enumerate() {
        let code = strip_line_comment(line).trim();
        if code.is_empty() {
            continue;
        }
        let line_no = idx + 1;

        // 1. Check function parameter type annotations under `--!strict`.
        if (code.starts_with("function ") || code.starts_with("local function "))
            && let Some(open) = code.find('(')
            && let Some(close) = code[open + 1..].find(')')
        {
            let params = code[open + 1..open + 1 + close].trim();
            if !params.is_empty() {
                for param in params.split(',') {
                    let p = param.trim();
                    if p.is_empty() || p == "self" || p == "..." || p.contains(':') {
                        continue;
                    }
                    diagnostics.push(PluginDiagnostic {
                        code: "W_STRICT_MISSING_TYPE".to_owned(),
                        severity: DiagnosticSeverity::Warning,
                        file: rel_name.to_owned(),
                        line: Some(line_no),
                        message: format!(
                            "parameter `{p}` lacks an explicit `--!strict` type annotation"
                        ),
                    });
                }
            }
        }

        // 2. Detect bare undeclared global assignment at statement level (outside table literals).
        if brace_depth == 0
            && !code.starts_with("local ")
            && !code.starts_with("return ")
            && !code.starts_with("if ")
            && !code.starts_with("elseif ")
            && !code.starts_with("for ")
            && !code.starts_with("while ")
            && !code.starts_with("type ")
            && !code.starts_with("export ")
            && let Some((lhs, rhs)) = code.split_once('=')
            && !rhs.starts_with('=')
            && !lhs.ends_with(['~', '<', '>', '!', '+', '-', '*', '/', '.'])
        {
            let target = lhs.trim();
            if !target.is_empty()
                && target.bytes().next().is_some_and(is_ident_start)
                && target.bytes().all(is_ident_continue)
                && !locals.contains(target)
                && !is_luau_builtin_or_keyword(target)
            {
                diagnostics.push(PluginDiagnostic {
                    code: "E_STRICT_UNDECLARED_GLOBAL".to_owned(),
                    severity: DiagnosticSeverity::Error,
                    file: rel_name.to_owned(),
                    line: Some(line_no),
                    message: format!(
                        "undeclared global assignment `{target}` is forbidden under `--!strict`; declare with `local`"
                    ),
                });
            }
        }

        // 3. Detect bare undeclared global function calls (`ident(` not preceded by `.` / `:`).
        let bytes = code.as_bytes();
        let mut i = 0;
        let mut in_string: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = in_string {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == q {
                    in_string = None;
                }
                i += 1;
                continue;
            }
            if b == b'"' || b == b'\'' {
                in_string = Some(b);
                i += 1;
                continue;
            }
            if is_ident_start(b) {
                let start = i;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                let ident = &code[start..i];
                let prev_non_ws = code[..start].trim_end().as_bytes().last().copied();
                let next_non_ws = code[i..].trim_start().as_bytes().first().copied();
                if next_non_ws == Some(b'(')
                    && !matches!(prev_non_ws, Some(b'.' | b':'))
                    && !code[..start].trim_end().ends_with("function")
                    && !locals.contains(ident)
                    && !is_luau_builtin_or_keyword(ident)
                {
                    diagnostics.push(PluginDiagnostic {
                        code: "E_STRICT_UNDECLARED_GLOBAL".to_owned(),
                        severity: DiagnosticSeverity::Error,
                        file: rel_name.to_owned(),
                        line: Some(line_no),
                        message: format!("call to undeclared global `{ident}` under `--!strict`"),
                    });
                }
                continue;
            }
            i += 1;
        }

        // Update brace depth tracking for table literals on subsequent lines.
        let mut in_str: Option<u8> = None;
        let mut j = 0;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = in_str {
                if b == b'\\' {
                    j += 2;
                    continue;
                }
                if b == q {
                    in_str = None;
                }
            } else if b == b'"' || b == b'\'' {
                in_str = Some(b);
            } else if b == b'{' {
                brace_depth += 1;
            } else if b == b'}' {
                brace_depth = brace_depth.saturating_sub(1);
            }
            j += 1;
        }
    }
}

fn run_optional_luau_analyze(path: &Path, rel_name: &str, diagnostics: &mut Vec<PluginDiagnostic>) {
    let Ok(output) = Command::new("luau-analyze").arg(path).output() else {
        // `luau-analyze` is optional; built-in offline strict lints already ran.
        return;
    };
    if output.status.success() {
        return;
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let mut emitted = false;
    for raw_line in combined.lines().map(str::trim).filter(|l| !l.is_empty()) {
        emitted = true;
        diagnostics.push(PluginDiagnostic {
            code: "E_LUAU_ANALYZE".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: rel_name.to_owned(),
            line: extract_analyze_line(raw_line),
            message: raw_line.to_owned(),
        });
    }
    if !emitted {
        diagnostics.push(PluginDiagnostic {
            code: "E_LUAU_ANALYZE".to_owned(),
            severity: DiagnosticSeverity::Error,
            file: rel_name.to_owned(),
            line: None,
            message: format!("luau-analyze exited with status {}", output.status),
        });
    }
}

fn extract_analyze_line(line: &str) -> Option<usize> {
    // Typical `luau-analyze` format: `path.luau(12,5): TypeError: ...`
    let open = line.find('(')?;
    let rest = &line[open + 1..];
    let num = rest.split([',', ')']).next()?.trim();
    num.parse::<usize>().ok()
}

fn extract_luau_error_line(msg: &str) -> Option<usize> {
    // Luau errors typically format as `[string "host.luau"]:3: ...`
    let after_colon = msg.split("]:").nth(1)?;
    let num_str = after_colon.split(':').next()?.trim();
    num_str.parse::<usize>().ok()
}

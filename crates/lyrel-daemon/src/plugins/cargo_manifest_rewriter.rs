//! Rewrites relative `path = "..."` dependency entries inside copied plugin `Cargo.toml`
//! manifests so staged/installed plugins build deterministically from their original workspace.

use std::fs;
use std::path::Path;

use crate::plugins::{PluginRuntimeError, PluginRuntimeErrorCode};

fn to_toml_forward_slash_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    stripped.replace('\\', "/")
}

fn strip_toml_comment_outside_quotes(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_double = false;
    let mut in_single = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => return &line[..i],
                _ => {}
            }
        }
        i += 1;
    }
    line
}

fn is_cargo_dependency_section(section: &str) -> bool {
    let s = section.trim();
    if matches!(
        s,
        "dependencies" | "dev-dependencies" | "build-dependencies" | "workspace.dependencies"
    ) {
        return true;
    }
    if s.starts_with("dependencies.")
        || s.starts_with("dev-dependencies.")
        || s.starts_with("build-dependencies.")
        || s.starts_with("workspace.dependencies.")
        || s.starts_with("patch.")
    {
        return true;
    }
    if s.starts_with("target.") {
        return s.ends_with(".dependencies")
            || s.ends_with(".dev-dependencies")
            || s.ends_with(".build-dependencies")
            || s.contains(".dependencies.")
            || s.contains(".dev-dependencies.")
            || s.contains(".build-dependencies.");
    }
    false
}

fn parse_toml_string_literal(s: &str, open_idx: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let quote = *bytes.get(open_idx)?;
    if quote == b'\'' {
        // Basic literal string `'...'` (skip multiline `'''` to be conservative).
        if bytes.get(open_idx + 1) == Some(&b'\'') {
            return None;
        }
        let rest = &s[open_idx + 1..];
        let close_rel = rest.find('\'')?;
        let val = rest[..close_rel].to_string();
        return Some((val, open_idx + 1 + close_rel + 1));
    }
    if quote == b'"' {
        // Basic string `"..."` (skip multiline `"""`).
        if bytes.get(open_idx + 1) == Some(&b'"') {
            return None;
        }
        let mut out = String::new();
        let mut i = open_idx + 1;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' {
                let next = *bytes.get(i + 1)?;
                match next {
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => {
                        out.push('\\');
                        out.push(next as char);
                    }
                }
                i += 2;
                continue;
            }
            if b == b'"' {
                return Some((out, i + 1));
            }
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn rewrite_cargo_toml_line(
    body: &str,
    source_root: &Path,
    dest_dir: &Path,
) -> Result<Option<String>, PluginRuntimeError> {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut changed = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'#' {
            out.push_str(&body[i..]);
            break;
        }
        if b == b'"' || b == b'\'' {
            if let Some((_, end_idx)) = parse_toml_string_literal(body, i) {
                out.push_str(&body[i..end_idx]);
                i = end_idx;
                continue;
            }
            let ch = body[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let at_boundary = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'{' | b',' | b'.');
        if at_boundary && body[i..].starts_with("path") {
            let after_key = i + 4;
            let next_ok = bytes
                .get(after_key)
                .map(|c| matches!(c, b' ' | b'\t' | b'='))
                .unwrap_or(false);
            if next_ok {
                let mut eq_idx = after_key;
                while eq_idx < bytes.len() && matches!(bytes[eq_idx], b' ' | b'\t') {
                    eq_idx += 1;
                }
                if bytes.get(eq_idx) == Some(&b'=') {
                    let mut val_idx = eq_idx + 1;
                    while val_idx < bytes.len() && matches!(bytes[val_idx], b' ' | b'\t') {
                        val_idx += 1;
                    }
                    if let Some((raw_rel, end_idx)) = parse_toml_string_literal(body, val_idx) {
                        let rel_path = Path::new(&raw_rel);
                        if !raw_rel.is_empty()
                            && rel_path.is_relative()
                            && !dest_dir.join(rel_path).exists()
                        {
                            let candidate = source_root.join(rel_path);
                            if candidate.exists() {
                                let canonical_target = fs::canonicalize(&candidate).map_err(|e| {
                                    PluginRuntimeError::new(
                                        PluginRuntimeErrorCode::InvalidPath,
                                        format!(
                                            "failed to canonicalize Cargo path dependency '{}': {e}",
                                            candidate.display()
                                        ),
                                    )
                                })?;
                                let abs_forward = to_toml_forward_slash_path(&canonical_target)
                                    .replace('"', "\\\"");
                                out.push_str(&body[i..val_idx]);
                                out.push('"');
                                out.push_str(&abs_forward);
                                out.push('"');
                                i = end_idx;
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        let ch = body[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    if changed { Ok(Some(out)) } else { Ok(None) }
}

/// Rewrites broken relative `path = "..."` Cargo dependencies inside a copied
/// plugin's `Cargo.toml` to canonical forward-slash absolute paths resolved
/// against the original `source_root` (never modifying `source_root`).
pub(super) fn rewrite_copied_cargo_manifest_paths(
    source_root: &Path,
    dest_dir: &Path,
) -> Result<(), PluginRuntimeError> {
    let dest_cargo = dest_dir.join("Cargo.toml");
    if !dest_cargo.is_file() {
        return Ok(());
    }
    let content = fs::read_to_string(&dest_cargo).map_err(|e| {
        PluginRuntimeError::new(
            PluginRuntimeErrorCode::StorageError,
            format!(
                "failed to read copied Cargo.toml '{}': {e}",
                dest_cargo.display()
            ),
        )
    })?;

    let mut out = String::with_capacity(content.len());
    let mut modified = false;
    let mut in_deps_section = false;

    for raw_line in content.split_inclusive('\n') {
        let (body, ending) = if let Some(stripped) = raw_line.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = raw_line.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (raw_line, "")
        };

        let no_comment = strip_toml_comment_outside_quotes(body).trim();
        if no_comment.starts_with('[') && !no_comment.starts_with("[[") && no_comment.ends_with(']')
        {
            let inner = &no_comment[1..no_comment.len() - 1];
            in_deps_section = is_cargo_dependency_section(inner);
            out.push_str(raw_line);
            continue;
        }

        if in_deps_section
            && let Some(rewritten) = rewrite_cargo_toml_line(body, source_root, dest_dir)?
        {
            out.push_str(&rewritten);
            out.push_str(ending);
            modified = true;
            continue;
        }
        out.push_str(raw_line);
    }

    if modified {
        fs::write(&dest_cargo, out).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!("failed to write Cargo.toml '{}': {e}", dest_cargo.display()),
            )
        })?;
    }
    Ok(())
}

//! Host-separator-aware path helpers.
//!
//! `std::path::Path` parses separators and prefixes according to the OS the
//! binary was compiled for — so on macOS or Linux, `Path::new(r"C:\work\a.rs")`
//! is treated as a single relative filename with no parent and no components,
//! and on Windows, `Path::new("/home/u/a.rs")` is rewritten or compared with
//! Windows rules.
//!
//! Every function here takes the owning [`super::Host`]'s separator (`'\\'` for
//! Windows hosts, `'/'` for POSIX hosts) and operates purely on string syntax,
//! so a macOS client talking to a Windows remote `lyrel-runtime` (or vice versa)
//! gets identical path semantics regardless of the desktop OS.

use std::path::{Path, PathBuf};

/// Whether `sep` represents Windows path rules.
#[inline]
pub fn is_windows_sep(sep: char) -> bool {
    sep == '\\'
}

/// Whether `c` is a path separator on a host whose native separator is `sep`.
///
/// Windows hosts recognize both `/` and `\`; POSIX hosts recognize only `/`.
#[inline]
pub fn is_sep(c: char, sep: char) -> bool {
    c == '/' || (sep == '\\' && c == '\\')
}

/// Whether `path` begins with a Windows drive prefix like `C:` (ASCII letter + `:`).
#[inline]
pub fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Whether `path` begins with a Windows UNC prefix (`\\server\share` or `//server/share`).
fn windows_unc_root_len(path: &str) -> Option<usize> {
    let bytes = path.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let is_unc = (bytes[0] == b'\\' && bytes[1] == b'\\') || (bytes[0] == b'/' && bytes[1] == b'/');
    if !is_unc {
        return None;
    }
    let rest = &path[2..];
    let server_end = rest.find(['/', '\\'])?;
    if server_end == 0 {
        return None;
    }
    let after_server = &rest[server_end + 1..];
    if after_server.is_empty() {
        return Some(2 + server_end);
    }
    let share_end = after_server.find(['/', '\\']).unwrap_or(after_server.len());
    if share_end == 0 {
        return Some(2 + server_end);
    }
    Some(2 + server_end + 1 + share_end)
}

/// Whether `path` is absolute according to `sep`.
pub fn is_absolute_str(path: &str, sep: char) -> bool {
    if is_windows_sep(sep) {
        let mut chars = path.chars();
        let drive = matches!(
            (chars.next(), chars.next(), chars.next()),
            (Some(a), Some(':'), Some('\\' | '/')) if a.is_ascii_alphabetic()
        );
        drive || path.starts_with("\\\\") || path.starts_with('\\') || path.starts_with('/')
    } else {
        path.starts_with('/')
    }
}

/// Whether `path` is absolute according to `sep`.
pub fn is_absolute(path: &Path, sep: char) -> bool {
    is_absolute_str(&path.to_string_lossy(), sep)
}

/// Detect whether a remote path string uses Windows (`'\\'`) or POSIX (`'/'`) syntax.
///
/// Used by transports such as `SftpHost` that do not receive an explicit OS/separator
/// handshake field from the far server.
pub fn detect_separator(path: &str) -> char {
    if has_windows_drive_prefix(path)
        || path.starts_with("\\\\")
        || (!path.starts_with('/') && path.contains('\\'))
    {
        '\\'
    } else {
        '/'
    }
}

/// Join `name` onto `dir` using `sep`.
///
/// Matches `std::path::Path::join` semantics for the target host:
/// - Empty `name` returns `dir` unchanged.
/// - An absolute `name` replaces `dir` (and a Windows root-relative `\foo` or `/foo`
///   keeps `dir`'s drive prefix when `dir` has one).
/// - Otherwise appends `sep` if `dir` is non-empty and does not already end with a
///   separator, then appends `name`.
pub fn join(dir: &Path, name: &str, sep: char) -> PathBuf {
    if name.is_empty() {
        return dir.to_path_buf();
    }
    if is_windows_sep(sep) {
        // Full drive-rooted (`C:\...`, `C:/...`) or UNC (`\\...`, `//...`) replaces `dir`.
        let mut chars = name.chars();
        let has_drive_root = matches!(
            (chars.next(), chars.next(), chars.next()),
            (Some(a), Some(':'), Some('\\' | '/')) if a.is_ascii_alphabetic()
        );
        if has_drive_root || name.starts_with("\\\\") || name.starts_with("//") {
            return PathBuf::from(name);
        }
        // Root-relative (`\foo` or `/foo`) replaces the path portion, keeping `dir`'s drive.
        if name.starts_with('\\') || name.starts_with('/') {
            let dir_str = dir.to_string_lossy();
            if has_windows_drive_prefix(&dir_str) {
                return PathBuf::from(format!("{}{name}", &dir_str[..2]));
            }
            return PathBuf::from(name);
        }
    } else if name.starts_with('/') {
        return PathBuf::from(name);
    }

    let mut s = dir.to_string_lossy().into_owned();
    if !s.is_empty() && !s.ends_with(sep) && !s.ends_with('/') {
        s.push(sep);
    }
    s.push_str(name);
    PathBuf::from(s)
}

/// Parent directory of `path` using the owning host's separator rules.
///
/// Never interprets remote paths with local-OS `std::path::Path::parent`.
pub fn parent(path: &Path, sep: char) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    let windows = is_windows_sep(sep);
    let trimmed = raw.trim_end_matches(|c| is_sep(c, sep));
    if trimmed.is_empty() {
        return None;
    }
    if windows {
        // Bare drive (`C:`) or drive root (`C:\` trimmed to `C:`) has no parent.
        if trimmed.len() == 2 && has_windows_drive_prefix(trimmed) {
            return None;
        }
        // UNC root (`\\server\share`) has no parent.
        if let Some(unc_root) = windows_unc_root_len(trimmed) {
            if trimmed.len() <= unc_root {
                return None;
            }
            let idx = trimmed.rfind(|c| is_sep(c, sep))?;
            if idx <= unc_root {
                return Some(PathBuf::from(&trimmed[..unc_root]));
            }
            return Some(PathBuf::from(&trimmed[..idx]));
        }
    }
    let idx = trimmed.rfind(|c| is_sep(c, sep))?;
    let drive_root = windows && idx == 2 && has_windows_drive_prefix(trimmed);
    let end = if idx == 0 || drive_root { idx + 1 } else { idx };
    Some(PathBuf::from(&trimmed[..end]))
}

/// All ancestor directories of `path`, starting with `path` itself and walking
/// up via [`parent`] until reaching the host root.
pub fn ancestors(path: &Path, sep: char) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = Some(path.to_path_buf());
    while let Some(dir) = current {
        let next = parent(&dir, sep);
        out.push(dir);
        current = next;
    }
    out
}

/// Final non-empty path component of `path` using `sep`, or `None` for roots
/// (`/`, `C:\`, `C:`, `\\server\share`) and empty paths.
pub fn file_name(path: &Path, sep: char) -> Option<String> {
    let raw = path.to_string_lossy();
    let windows = is_windows_sep(sep);
    let trimmed = raw.trim_end_matches(|c| is_sep(c, sep));
    if trimmed.is_empty() {
        return None;
    }
    if windows {
        if trimmed.len() == 2 && has_windows_drive_prefix(trimmed) {
            return None;
        }
        if let Some(unc_root) = windows_unc_root_len(trimmed)
            && trimmed.len() <= unc_root
        {
            return None;
        }
    }
    let name = match trimmed.rfind(|c| is_sep(c, sep)) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    };
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name.to_string())
    }
}

/// Split `path` into display/navigation segments using `sep`.
///
/// Leading roots (`/`, `C:`, `\\server\share`) are omitted from the returned
/// segment list; only normal path components are returned.
pub fn segments(path: &Path, sep: char) -> Vec<String> {
    let raw = path.to_string_lossy();
    let windows = is_windows_sep(sep);
    let body = if windows {
        if let Some(unc_root) = windows_unc_root_len(&raw) {
            &raw[unc_root..]
        } else if has_windows_drive_prefix(&raw) {
            &raw[2..]
        } else {
            &raw
        }
    } else {
        &raw
    };
    body.split(|c| is_sep(c, sep))
        .filter(|s| !s.is_empty() && *s != ".")
        .map(str::to_string)
        .collect()
}

/// Strip `base` from `path` using `sep` rules and return the relative path
/// normalized with `/` separators (suitable for git paths, `.editorconfig`
/// globs, and breadcrumb segments).
///
/// On Windows hosts (`sep == '\\'`), `/` and `\` are treated equivalently and
/// ASCII case is folded for prefix comparison (preserving the original casing
/// of the returned relative suffix).
pub fn strip_prefix_slash(path: &Path, base: &Path, sep: char) -> Option<String> {
    let p_raw = path.to_string_lossy();
    let b_raw = base.to_string_lossy();
    let windows = is_windows_sep(sep);

    if windows {
        let p_norm = p_raw.replace('\\', "/");
        let b_norm = b_raw.replace('\\', "/");
        let b_trimmed = b_norm.trim_end_matches('/');
        let p_trimmed = p_norm.trim_end_matches('/');

        let p_lower = p_trimmed.to_ascii_lowercase();
        let b_lower = b_trimmed.to_ascii_lowercase();

        if p_lower == b_lower {
            return Some(String::new());
        }
        if !p_lower.starts_with(&b_lower) {
            return None;
        }
        let boundary = b_lower.len();
        if !p_trimmed[boundary..].starts_with('/') {
            return None;
        }
        let rest = p_trimmed[boundary + 1..].trim_start_matches('/');
        Some(rest.to_string())
    } else {
        let b_trimmed = b_raw.trim_end_matches('/');
        let p_trimmed = p_raw.trim_end_matches('/');
        if b_trimmed.is_empty() {
            // `base` is `/`
            if b_raw.starts_with('/') && p_raw.starts_with('/') {
                return Some(p_trimmed.trim_start_matches('/').to_string());
            }
            return None;
        }
        if p_trimmed == b_trimmed {
            return Some(String::new());
        }
        let rest = p_trimmed.strip_prefix(b_trimmed)?;
        let rest = rest.strip_prefix('/')?;
        Some(rest.trim_start_matches('/').to_string())
    }
}

/// Resolve a relative (or absolute) link target `rel` against `base_dir` using
/// `sep`, collapsing `.` and `..` components cleanly without relying on the
/// client OS's `std::path::Path`.
pub fn resolve_relative(base_dir: &Path, rel: &str, sep: char) -> PathBuf {
    let windows = is_windows_sep(sep);
    let combined = join(base_dir, rel, sep);
    let raw = combined.to_string_lossy();

    // Extract root prefix so `..` never pops past it.
    let (prefix, rest) = if windows {
        if let Some(unc_root) = windows_unc_root_len(&raw) {
            let root = raw[..unc_root].replace('/', "\\");
            (format!("{root}\\"), &raw[unc_root..])
        } else if has_windows_drive_prefix(&raw) {
            let drive = &raw[..2];
            let after = &raw[2..];
            if after.starts_with('\\') || after.starts_with('/') {
                (format!("{drive}\\"), &after[1..])
            } else {
                (drive.to_string(), after)
            }
        } else if raw.starts_with('\\') || raw.starts_with('/') {
            ("\\".to_string(), &raw[1..])
        } else {
            (String::new(), raw.as_ref())
        }
    } else if let Some(after) = raw.strip_prefix('/') {
        ("/".to_string(), after)
    } else {
        (String::new(), raw.as_ref())
    };

    let mut stack: Vec<&str> = Vec::new();
    for part in rest.split(|c| is_sep(c, sep)) {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(&last) = stack.last() {
                    if last != ".." {
                        stack.pop();
                    } else if prefix.is_empty() {
                        stack.push("..");
                    }
                } else if prefix.is_empty() {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }

    let joined = stack.join(&sep.to_string());
    if prefix.is_empty() {
        PathBuf::from(joined)
    } else if joined.is_empty() {
        // UNC root `\\server\share\` -> `\\server\share`
        if windows && prefix.starts_with("\\\\") && prefix.ends_with('\\') {
            PathBuf::from(&prefix[..prefix.len() - 1])
        } else {
            PathBuf::from(prefix)
        }
    } else {
        PathBuf::from(format!("{prefix}{joined}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_replaces_base_when_joining_absolute_path() {
        // POSIX
        assert_eq!(
            join(Path::new("/home/me/proj"), "/etc/hosts", '/'),
            PathBuf::from("/etc/hosts")
        );
        assert_eq!(
            join(Path::new("/home/me"), "src/lib.rs", '/'),
            PathBuf::from("/home/me/src/lib.rs")
        );
        assert_eq!(
            join(Path::new("/home/me"), "", '/'),
            PathBuf::from("/home/me")
        );

        // Windows remote paths (works identically on macOS/Linux clients)
        assert_eq!(
            join(Path::new(r"C:\work\proj"), r"D:\other\file.rs", '\\'),
            PathBuf::from(r"D:\other\file.rs")
        );
        assert_eq!(
            join(Path::new(r"C:\work\proj"), "D:/other/file.rs", '\\'),
            PathBuf::from("D:/other/file.rs")
        );
        assert_eq!(
            join(Path::new(r"C:\work\proj"), r"\\server\share\a.txt", '\\'),
            PathBuf::from(r"\\server\share\a.txt")
        );
        assert_eq!(
            join(Path::new(r"C:\work\proj"), r"\Windows\System32", '\\'),
            PathBuf::from(r"C:\Windows\System32")
        );
        assert_eq!(
            join(Path::new(r"C:\work\proj"), "src", '\\'),
            PathBuf::from(r"C:\work\proj\src")
        );
    }

    #[test]
    fn parent_and_ancestors_handle_windows_and_posix_paths() {
        let win_file = Path::new(r"C:\work\proj\src\lib.rs");
        assert_eq!(
            parent(win_file, '\\'),
            Some(PathBuf::from(r"C:\work\proj\src"))
        );
        assert_eq!(
            ancestors(win_file, '\\'),
            vec![
                PathBuf::from(r"C:\work\proj\src\lib.rs"),
                PathBuf::from(r"C:\work\proj\src"),
                PathBuf::from(r"C:\work\proj"),
                PathBuf::from(r"C:\work"),
                PathBuf::from(r"C:\"),
            ]
        );
        assert_eq!(parent(Path::new(r"C:\"), '\\'), None);
        assert_eq!(parent(Path::new("C:"), '\\'), None);

        // UNC
        assert_eq!(
            parent(Path::new(r"\\srv\share\dir\file.rs"), '\\'),
            Some(PathBuf::from(r"\\srv\share\dir"))
        );
        assert_eq!(
            parent(Path::new(r"\\srv\share\dir"), '\\'),
            Some(PathBuf::from(r"\\srv\share"))
        );
        assert_eq!(parent(Path::new(r"\\srv\share"), '\\'), None);

        // POSIX
        assert_eq!(
            ancestors(Path::new("/a/b/c.rs"), '/'),
            vec![
                PathBuf::from("/a/b/c.rs"),
                PathBuf::from("/a/b"),
                PathBuf::from("/a"),
                PathBuf::from("/"),
            ]
        );
        // Backslash is an ordinary filename character on POSIX.
        assert_eq!(
            parent(Path::new(r"/tmp/a\b.rs"), '/'),
            Some(PathBuf::from("/tmp"))
        );
    }

    #[test]
    fn file_name_and_segments_respect_host_separator() {
        assert_eq!(
            file_name(Path::new(r"C:\work\proj\src\lib.rs"), '\\'),
            Some("lib.rs".into())
        );
        assert_eq!(file_name(Path::new(r"C:\"), '\\'), None);
        assert_eq!(file_name(Path::new(r"\\srv\share"), '\\'), None);
        assert_eq!(
            segments(Path::new(r"C:\work\proj\src\lib.rs"), '\\'),
            vec!["work", "proj", "src", "lib.rs"]
        );
        assert_eq!(
            segments(Path::new("/work/proj/src/lib.rs"), '/'),
            vec!["work", "proj", "src", "lib.rs"]
        );
    }

    #[test]
    fn strip_prefix_slash_handles_windows_backslashes_and_case() {
        assert_eq!(
            strip_prefix_slash(
                Path::new(r"C:\work\proj\src\lib.rs"),
                Path::new(r"c:/work/proj"),
                '\\'
            ),
            Some("src/lib.rs".into())
        );
        assert_eq!(
            strip_prefix_slash(
                Path::new(r"C:\work\proj2\src\lib.rs"),
                Path::new(r"C:\work\proj"),
                '\\'
            ),
            None
        );
        assert_eq!(
            strip_prefix_slash(
                Path::new("/work/proj/src/lib.rs"),
                Path::new("/work/proj"),
                '/'
            ),
            Some("src/lib.rs".into())
        );
        assert_eq!(
            strip_prefix_slash(Path::new("/work/proj/src/lib.rs"), Path::new("/"), '/'),
            Some("work/proj/src/lib.rs".into())
        );
    }

    #[test]
    fn resolve_relative_collapses_dot_segments_for_windows_and_posix() {
        assert_eq!(
            resolve_relative(Path::new(r"C:\work\proj\docs"), "../src/lib.rs", '\\'),
            PathBuf::from(r"C:\work\proj\src\lib.rs")
        );
        assert_eq!(
            resolve_relative(Path::new(r"C:\work\proj\docs"), "./guide.md", '\\'),
            PathBuf::from(r"C:\work\proj\docs\guide.md")
        );
        assert_eq!(
            resolve_relative(Path::new("/work/proj/docs"), "../src/lib.rs", '/'),
            PathBuf::from("/work/proj/src/lib.rs")
        );
    }

    #[test]
    fn detect_separator_recognizes_windows_and_posix_paths() {
        assert_eq!(detect_separator(r"C:\Users\dev"), '\\');
        assert_eq!(detect_separator("C:/Users/dev"), '\\');
        assert_eq!(detect_separator(r"\\server\share\dir"), '\\');
        assert_eq!(detect_separator(r"work\proj"), '\\');
        assert_eq!(detect_separator("/home/dev/proj"), '/');
        assert_eq!(detect_separator("/"), '/');
    }
}

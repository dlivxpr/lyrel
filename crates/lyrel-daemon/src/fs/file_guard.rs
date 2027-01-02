//! Path safety boundary guarding `$LYREL_HOME` daemon state, blanket-banned secrets,
//! `client-keypair.json*` prefixes, traversal segments, and symlink escapes.

use std::path::{Component, Path, PathBuf};

/// Stable error message returned when a client attempts to access protected daemon state.
pub const DAEMON_STATE_ACCESS_MESSAGE: &str = "Access to Lyrel daemon state is not allowed";

/// Stable error code for refused sensitive paths.
pub const CODE_PATH_FORBIDDEN: &str = "path_forbidden";

/// Maximum accepted single filename length in UTF-8 bytes (`255`).
pub const MAX_FILE_NAME_BYTES: usize = 255;

/// User-content directories under `$LYREL_HOME` readable by scoped principals.
const USER_CONTENT_DIRECTORIES: [&str; 6] = [
    "uploads",
    "lyrel-attachments",
    "desktop-attachments",
    "plans",
    "workspaces",
    "worktrees",
];

/// Top-level secret directories under `$LYREL_HOME` refused for every client (including owners).
const SECRET_TOP_LEVEL_DIRECTORIES: [&str; 1] = ["terminal-worker"];

/// Top-level secret filename prefixes under `$LYREL_HOME` refused for every client.
const SECRET_TOP_LEVEL_PREFIXES: [&str; 8] = [
    "local-credential",
    "daemon-keypair.json",
    "client-keypair.json",
    "hub-relationship",
    "hub-credentials.json",
    "hub-cli-auth.json",
    "hosts.json",
    "push-tokens.json",
];

/// Guards daemon state and secret files against client file operations.
#[derive(Debug, Clone)]
pub struct DaemonStateGuard {
    lyrel_home: PathBuf,
}

impl DaemonStateGuard {
    /// Creates a guard anchored to `lyrel_home` (`$LYREL_HOME`).
    pub fn new(lyrel_home: PathBuf) -> Self {
        Self { lyrel_home }
    }

    /// Returns the configured `$LYREL_HOME` directory.
    pub fn lyrel_home(&self) -> &Path {
        &self.lyrel_home
    }

    /// Returns `true` if accessing `relative_path` relative to `base` must be refused.
    ///
    /// Hard-rejects:
    /// - NUL bytes, backslashes in relative paths, or `..` traversal components.
    /// - Any path whose final component matches `client-keypair.json*` (even outside `$LYREL_HOME`).
    /// - Any blanket-banned secret path inside `$LYREL_HOME` (even for owners).
    /// - Non-user-content paths inside `$LYREL_HOME` when `can_access_daemon_state == false`.
    pub fn is_refused(
        &self,
        base: &Path,
        relative_path: Option<&str>,
        can_access_daemon_state: bool,
    ) -> bool {
        let candidate = match relative_path {
            None | Some("") | Some(".") => base.to_path_buf(),
            Some(rel) => {
                if has_forbidden_raw_syntax(rel) {
                    return true;
                }
                base.join(rel)
            }
        };
        self.is_path_refused(&candidate, can_access_daemon_state)
    }

    /// Returns `true` if accessing `target` (absolute or relative) must be refused.
    pub fn is_path_refused(&self, target: &Path, can_access_daemon_state: bool) -> bool {
        if let Some(raw) = target.to_str()
            && raw.contains('\0')
        {
            return true;
        }
        if target
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return true;
        }

        // Canonicalize target (or its deepest existing ancestor) to defeat symlink escapes.
        let resolved_target = resolve_best_effort(target);

        // Hard-reject `client-keypair.json*` anywhere on disk (including dot-prefixed temp copies).
        if is_client_keypair_name(&resolved_target) || is_client_keypair_name(target) {
            return true;
        }

        // Defeat dangling symlinks pointing at `$LYREL_HOME` secrets, `client-keypair.json*`, or `..`.
        if let Ok(link_target) = std::fs::read_link(target) {
            let resolved_link = if link_target.is_absolute() {
                resolve_best_effort(&link_target)
            } else if let Some(parent) = target.parent() {
                resolve_best_effort(&parent.join(&link_target))
            } else {
                link_target.clone()
            };
            if link_target
                .components()
                .any(|c| matches!(c, Component::ParentDir))
                || is_client_keypair_name(&resolved_link)
                || is_client_keypair_name(&link_target)
            {
                // Still inspect whether the resolved link target hits `$LYREL_HOME`.
                let resolved_home = resolve_best_effort(&self.lyrel_home);
                if let Some(rel) = relative_inside_root(&resolved_home, &resolved_link) {
                    if is_blanket_banned_secret(&rel)
                        || (!can_access_daemon_state && !is_inside_user_content_dir(&rel))
                    {
                        return true;
                    }
                } else if is_client_keypair_name(&resolved_link)
                    || is_client_keypair_name(&link_target)
                {
                    return true;
                }
            } else {
                let resolved_home = resolve_best_effort(&self.lyrel_home);
                if let Some(rel) = relative_inside_root(&resolved_home, &resolved_link)
                    && (is_blanket_banned_secret(&rel)
                        || (!can_access_daemon_state && !is_inside_user_content_dir(&rel)))
                {
                    return true;
                }
            }
        }

        let resolved_home = resolve_best_effort(&self.lyrel_home);
        let Some(rel_to_home) = relative_inside_root(&resolved_home, &resolved_target) else {
            return false;
        };

        if is_blanket_banned_secret(&rel_to_home) {
            return true;
        }
        if can_access_daemon_state {
            return false;
        }
        !is_inside_user_content_dir(&rel_to_home)
    }

    /// Checks whether `target` resolves strictly inside `root` (defeating symlinks and traversal)
    /// and is NOT refused by this guard.
    pub fn is_allowed_inside_root(
        &self,
        root: &Path,
        target: &Path,
        can_access_daemon_state: bool,
    ) -> bool {
        let resolved_root = resolve_best_effort(root);
        let resolved_target = resolve_best_effort(target);
        if relative_inside_root(&resolved_root, &resolved_target).is_none() {
            return false;
        }
        !self.is_path_refused(&resolved_target, can_access_daemon_state)
    }
}

/// Validates a single upload/create file name (length `<= 255B`, no separators, traversal, NUL,
/// `client-keypair.json*`, or secret prefix).
pub fn validate_safe_file_name(name: &str) -> Result<String, &'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Invalid file name");
    }
    if trimmed.len() > MAX_FILE_NAME_BYTES {
        return Err("File name exceeds maximum length of 255 bytes");
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("File name must not contain path separators or NUL bytes");
    }
    if is_client_keypair_name(Path::new(trimmed)) || is_blanket_banned_secret(trimmed) {
        return Err(DAEMON_STATE_ACCESS_MESSAGE);
    }
    Ok(trimmed.to_owned())
}

/// Returns `true` if `rel` contains NUL bytes, backslashes, or `..` traversal segments.
pub fn has_forbidden_relative_syntax(rel: &str) -> bool {
    has_forbidden_raw_syntax(rel)
}

/// Returns `true` if `path` exists as a symlink or (on Windows) a reparse point / junction.
pub fn is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Resolves a path by canonicalizing its deepest existing ancestor and re-appending remaining parts.
pub fn resolve_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return normalize_verbatim_prefix(canon);
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            break;
        }
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            let mut out = normalize_verbatim_prefix(canon_parent);
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Strips Windows `\\?\` extended-length prefix for consistent path comparisons.
fn normalize_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with("UNC\\")
        {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn has_forbidden_raw_syntax(rel: &str) -> bool {
    if rel.contains('\0') || rel.contains('\\') {
        return true;
    }
    rel.split('/').any(|seg| seg == "..")
}

fn is_client_keypair_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    let normalized = lower.strip_prefix('.').unwrap_or(&lower);
    normalized.starts_with("client-keypair.json")
}

fn is_blanket_banned_secret(relative_to_home: &str) -> bool {
    let first = relative_to_home
        .split(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if first.is_empty() {
        return false;
    }
    if SECRET_TOP_LEVEL_DIRECTORIES.contains(&first.as_str()) {
        return true;
    }
    let normalized = first.strip_prefix('.').unwrap_or(&first);
    if normalized.starts_with("hosts-") {
        return true;
    }
    SECRET_TOP_LEVEL_PREFIXES
        .iter()
        .any(|prefix| normalized == *prefix || normalized.starts_with(&format!("{prefix}.")))
}

fn is_inside_user_content_dir(relative_to_home: &str) -> bool {
    let first = relative_to_home
        .split(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    USER_CONTENT_DIRECTORIES.contains(&first.as_str())
}

/// Returns the forward-slash relative path of `target` inside `root`, or `None` if outside.
pub fn relative_inside_root(root: &Path, target: &Path) -> Option<String> {
    let rel = if cfg!(windows) {
        let root_str = root
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let target_raw = target.to_string_lossy().replace('/', "\\");
        let target_str = target_raw.to_ascii_lowercase();
        let root_norm = root_str.trim_end_matches('\\');
        if target_str == root_norm {
            return Some(String::new());
        }
        let prefix_len = root_norm.len();
        if !target_str.starts_with(root_norm) {
            return None;
        }
        let after = target_raw.get(prefix_len..)?;
        if !after.starts_with('\\') {
            return None;
        }
        after.trim_start_matches('\\').replace('\\', "/")
    } else {
        target
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/")
    };
    Some(rel)
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn relative_inside_root_handles_windows_mixed_slashes() {
        use super::{Path, relative_inside_root};

        let root = Path::new(r"C:\Temp\demo-repo");
        let target = Path::new("C:/Temp/demo-repo/src/index.ts");
        assert_eq!(
            relative_inside_root(root, target).as_deref(),
            Some("src/index.ts")
        );
    }
}

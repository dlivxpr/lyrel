//! Watched-file filtering, LSP dynamic watcher registration parsing, and
//! cross-platform glob matching for `workspace/didChangeWatchedFiles`.

use std::path::{Path, PathBuf};

use lsp_types::{FileChangeType, FileSystemWatcher, GlobPattern, RelativePattern, WatchKind};

use super::uri_to_path_for_host;

/// Classification of a file-system change for `workspace/didChangeWatchedFiles`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WatchedFileChangeKind {
    Created,
    Changed,
    Deleted,
}

impl WatchedFileChangeKind {
    pub fn to_lsp(self) -> FileChangeType {
        match self {
            Self::Created => FileChangeType::CREATED,
            Self::Changed => FileChangeType::CHANGED,
            Self::Deleted => FileChangeType::DELETED,
        }
    }

    fn matches_watch_kind(self, mask: WatchKind) -> bool {
        match self {
            Self::Created => mask.contains(WatchKind::Create),
            Self::Changed => mask.contains(WatchKind::Change),
            Self::Deleted => mask.contains(WatchKind::Delete),
        }
    }
}

/// One observed file-system change on a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WatchedFileEvent {
    pub path: PathBuf,
    pub kind: WatchedFileChangeKind,
}

/// A dynamically registered `workspace/didChangeWatchedFiles` watcher from a
/// language server's `client/registerCapability` request.
#[derive(Clone, Debug)]
pub(crate) struct RegisteredWatcher {
    base: Option<PathBuf>,
    pattern: String,
    kind: WatchKind,
}

impl RegisteredWatcher {
    pub(crate) fn from_lsp(watcher: FileSystemWatcher, separator: char) -> Self {
        let kind = watcher.kind.unwrap_or_else(WatchKind::all);
        let (base, pattern) = match watcher.glob_pattern {
            GlobPattern::String(pat) => (None, pat),
            GlobPattern::Relative(RelativePattern { base_uri, pattern }) => {
                let uri = match base_uri {
                    lsp_types::OneOf::Left(folder) => folder.uri,
                    lsp_types::OneOf::Right(uri) => uri,
                };
                (uri_to_path_for_host(&uri, separator), pattern)
            }
        };
        Self {
            base,
            pattern,
            kind,
        }
    }

    pub(crate) fn matches(
        &self,
        path: &Path,
        event_kind: WatchedFileChangeKind,
        server_root: &Path,
        separator: char,
    ) -> bool {
        if !event_kind.matches_watch_kind(self.kind) {
            return false;
        }
        let base = self.base.as_deref().unwrap_or(server_root);
        let candidate = if let Some(rel) = strip_host_prefix(path, base, separator) {
            rel
        } else if self.base.is_some() {
            return false;
        } else {
            normalize_slashes(path)
        };
        let pattern = self.pattern.replace('\\', "/");
        if glob_match(&pattern, &candidate) {
            return true;
        }
        // Full-path fallback for absolute glob patterns (e.g. `/repo/**/*.rs`).
        if self.base.is_none() {
            let full = normalize_slashes(path);
            if glob_match(&pattern, &full) {
                return true;
            }
        }
        false
    }
}

/// Returns `true` for noisy paths that should not be forwarded to language
/// servers (such as `.git/objects/...`, `.git/logs/...`, `node_modules/...`,
/// editor swap files), while preserving branch-switch markers like `.git/HEAD`,
/// `.git/index`, and `.git/refs/...`.
pub fn should_ignore_watched_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let segments: Vec<&str> = raw.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return true;
    }
    for (i, seg) in segments.iter().enumerate() {
        if *seg == ".git" {
            let next = segments.get(i + 1).copied();
            return match next {
                None => false,
                Some("HEAD" | "index" | "refs" | "packed-refs" | "MERGE_HEAD" | "REBASE_HEAD") => {
                    false
                }
                Some(_) => true,
            };
        }
        if matches!(*seg, "node_modules" | ".hg" | ".svn") {
            return true;
        }
    }
    if let Some(name) = segments.last().copied()
        && (matches!(name, ".DS_Store" | "Thumbs.db")
            || name.ends_with(".swp")
            || name.ends_with(".swo")
            || name.ends_with('~'))
    {
        return true;
    }
    false
}

/// Whether `path` lies inside (or equals) `root` on a host using `separator`.
pub(crate) fn path_under_root(path: &Path, root: &Path, separator: char) -> bool {
    strip_host_prefix(path, root, separator).is_some()
}

fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn strip_host_prefix(path: &Path, root: &Path, separator: char) -> Option<String> {
    let p = normalize_slashes(path);
    let r = normalize_slashes(root);
    let r_trimmed = r.trim_end_matches('/');
    if separator == '\\' {
        let p_low = p.to_ascii_lowercase();
        let r_low = r_trimmed.to_ascii_lowercase();
        if p_low == r_low {
            return Some(String::new());
        }
        if p_low.starts_with(&r_low) && p.as_bytes().get(r_trimmed.len()) == Some(&b'/') {
            return Some(p[r_trimmed.len() + 1..].to_owned());
        }
        return None;
    }
    if p == r_trimmed {
        return Some(String::new());
    }
    if r_trimmed.is_empty() && p.starts_with('/') {
        return Some(p[1..].to_owned());
    }
    p.strip_prefix(r_trimmed)
        .and_then(|rest| rest.strip_prefix('/'))
        .map(str::to_owned)
}

/// Lightweight LSP glob matcher supporting `**`, `*`, `?`, and single-level
/// `{a,b}` brace alternation over `/`-normalized paths.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    // Expand first `{a,b,...}` brace group if present.
    if let Some(open) = pattern.find('{')
        && let Some(rel_close) = pattern[open + 1..].find('}')
    {
        let close = open + 1 + rel_close;
        let prefix = &pattern[..open];
        let suffix = &pattern[close + 1..];
        return pattern[open + 1..close]
            .split(',')
            .any(|alt| glob_match(&format!("{prefix}{alt}{suffix}"), text));
    }
    glob_match_bytes(pattern.as_bytes(), text.as_bytes())
}

fn glob_match_bytes(pat: &[u8], txt: &[u8]) -> bool {
    if pat.is_empty() {
        return txt.is_empty();
    }
    if pat.starts_with(b"**/") {
        // `**/` matches zero or more path segments.
        if glob_match_bytes(&pat[3..], txt) {
            return true;
        }
        for (i, &b) in txt.iter().enumerate() {
            if b == b'/' && glob_match_bytes(&pat[3..], &txt[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    if pat == b"**" {
        return true;
    }
    if pat.starts_with(b"**") {
        for i in 0..=txt.len() {
            if glob_match_bytes(&pat[2..], &txt[i..]) {
                return true;
            }
        }
        return false;
    }
    match pat[0] {
        b'*' => {
            // `*` matches any number of non-`/` bytes.
            for i in 0..=txt.len() {
                if glob_match_bytes(&pat[1..], &txt[i..]) {
                    return true;
                }
                if i < txt.len() && txt[i] == b'/' {
                    break;
                }
            }
            false
        }
        b'?' => !txt.is_empty() && txt[0] != b'/' && glob_match_bytes(&pat[1..], &txt[1..]),
        b => !txt.is_empty() && txt[0] == b && glob_match_bytes(&pat[1..], &txt[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_git_internals_are_ignored_while_branch_switch_markers_pass() {
        assert!(should_ignore_watched_path(Path::new(
            "/repo/.git/objects/ab/cdef"
        )));
        assert!(should_ignore_watched_path(Path::new(
            "/repo/.git/logs/HEAD"
        )));
        assert!(should_ignore_watched_path(Path::new(
            "/repo/.git/index.lock"
        )));
        assert!(should_ignore_watched_path(Path::new(
            "/repo/node_modules/pkg/index.js"
        )));
        assert!(should_ignore_watched_path(Path::new("/repo/.DS_Store")));
        assert!(should_ignore_watched_path(Path::new("/repo/foo.rs.swp")));

        assert!(!should_ignore_watched_path(Path::new("/repo/.git/HEAD")));
        assert!(!should_ignore_watched_path(Path::new("/repo/.git/index")));
        assert!(!should_ignore_watched_path(Path::new(
            "/repo/.git/refs/heads/main"
        )));
        assert!(!should_ignore_watched_path(Path::new("/repo/src/lib.rs")));
    }

    #[test]
    fn glob_matcher_handles_double_star_wildcards_and_braces() {
        assert!(glob_match("**/*.rs", "src/lib.rs"));
        assert!(glob_match("**/*.rs", "lib.rs"));
        assert!(!glob_match("**/*.rs", "src/lib.ts"));
        assert!(glob_match("**/Cargo.{toml,lock}", "Cargo.toml"));
        assert!(glob_match("**/Cargo.{toml,lock}", "crates/a/Cargo.lock"));
        assert!(!glob_match("*.rs", "src/lib.rs"));
        assert!(glob_match("src/?.rs", "src/a.rs"));
    }

    #[test]
    fn registered_watcher_respects_pattern_and_watch_kind() {
        let watcher = RegisteredWatcher::from_lsp(
            FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/*.rs".into()),
                kind: Some(WatchKind::Create | WatchKind::Delete),
            },
            '/',
        );
        let root = Path::new("/repo");
        assert!(watcher.matches(
            Path::new("/repo/src/main.rs"),
            WatchedFileChangeKind::Created,
            root,
            '/'
        ));
        assert!(!watcher.matches(
            Path::new("/repo/src/main.rs"),
            WatchedFileChangeKind::Changed,
            root,
            '/'
        ));
        assert!(watcher.matches(
            Path::new("/repo/src/main.rs"),
            WatchedFileChangeKind::Deleted,
            root,
            '/'
        ));
        assert!(!watcher.matches(
            Path::new("/repo/README.md"),
            WatchedFileChangeKind::Created,
            root,
            '/'
        ));
    }
}

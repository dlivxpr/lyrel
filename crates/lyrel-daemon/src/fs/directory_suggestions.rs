//! Workspace directory suggestions separating **Discovery** (filtered candidates) from
//! **Retrieval** (exact caller-named paths inside root).
//!
//! Budgets match Paseo `v0.22.4` (`30 / 100 / 12 / 20_000 / 5s`). On Windows, parent-directory
//! mtime/ctime cache validation is explicitly disabled because child edits do not reliably bump
//! directory metadata timestamps.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::file_guard::{DaemonStateGuard, relative_inside_root, resolve_best_effort};

/// Default result count returned when callers omit `limit`.
pub const DEFAULT_LIMIT: usize = 30;
/// Hard maximum result count per query.
pub const MAX_LIMIT: usize = 100;
/// Default recursion depth budget for discovery walks.
pub const DEFAULT_MAX_DEPTH: usize = 12;
/// Default maximum directory entries scanned per discovery query.
pub const DEFAULT_MAX_ENTRIES_SCANNED: usize = 20_000;
/// Default search deadline in milliseconds (`5s`).
pub const DEFAULT_SEARCH_DEADLINE_MS: u64 = 5_000;
/// TTL for short-lived directory listing cache (`8s`).
pub const DIRECTORY_LIST_CACHE_TTL_MS: u64 = 8_000;
/// Maximum cached directories.
pub const DIRECTORY_LIST_CACHE_MAX_DIRECTORIES: usize = 4_000;
/// Maximum total cached child entries across all directories.
pub const DIRECTORY_LIST_CACHE_MAX_CHILDREN: usize = 200_000;

/// Windows does not reliably bump parent directory mtime/ctime on child changes, so metadata
/// cannot safely validate a cross-request listing cache on Windows.
pub const CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA: bool = !cfg!(windows);

/// Whitelisted hidden directories traversed during Discovery (matching Paseo + `.lyrel`).
pub const WORKSPACE_SEARCH_HIDDEN_DIRECTORIES: [&str; 9] = [
    ".agents",
    ".claude",
    ".codex",
    ".cursor",
    ".github",
    ".lyrel",
    ".opencode",
    ".paseo",
    ".vscode",
];

/// Hard-excluded directory names skipped during Discovery.
pub const IGNORED_DIRECTORY_NAMES: [&str; 12] = [
    "node_modules",
    "venv",
    "env",
    "virtualenv",
    "dist",
    "build",
    "target",
    "out",
    "coverage",
    "vendor",
    "__pycache__",
    ".git",
];

/// Entry kind returned by [`search_directory_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuggestionKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
}

/// One path suggestion entry returned to callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectorySuggestionEntry {
    /// Forward-slash relative path inside `root`.
    pub path: String,
    /// File or directory kind.
    pub kind: SuggestionKind,
}

/// Options controlling [`search_directory_entries`].
#[derive(Debug, Clone)]
pub struct SearchDirectoryEntriesOptions {
    /// Workspace root directory.
    pub root: PathBuf,
    /// Search term or exact relative path.
    pub query: String,
    /// Whether to include files in results.
    pub include_files: bool,
    /// Whether to include directories in results.
    pub include_directories: bool,
    /// Whether Discovery skips patterns listed in `.gitignore`.
    pub respect_git_ignore: bool,
    /// Maximum returned entries (clamped to `1..=MAX_LIMIT`, default `30`).
    pub limit: Option<usize>,
    /// Maximum traversal depth (default `12`).
    pub max_depth: Option<usize>,
    /// Maximum entries inspected before stopping Discovery (default `20_000`).
    pub max_entries_scanned: Option<usize>,
    /// Wall-clock search deadline in milliseconds (default `5_000`).
    pub deadline_ms: Option<u64>,
}

impl Default for SearchDirectoryEntriesOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            query: String::new(),
            include_files: true,
            include_directories: true,
            respect_git_ignore: true,
            limit: None,
            max_depth: None,
            max_entries_scanned: None,
            deadline_ms: None,
        }
    }
}

#[derive(Clone)]
struct CachedListing {
    expires_at: Instant,
    modified: Option<SystemTime>,
    entries: Vec<(String, SuggestionKind)>,
}

static DIR_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedListing>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Runs a path suggestion query separating **Retrieval** (exact existing path inside root, no
/// ignore/hidden filtering) from **Discovery** (ranked candidate walk filtering ignores & hidden).
///
/// Both modes hard-enforce `root` containment and [`DaemonStateGuard`] secret denial.
pub fn search_directory_entries(
    options: &SearchDirectoryEntriesOptions,
    guard: &DaemonStateGuard,
) -> Vec<DirectorySuggestionEntry> {
    let Ok(canon_root) = fs::canonicalize(&options.root) else {
        return Vec::new();
    };
    if !canon_root.is_dir() {
        return Vec::new();
    }
    let root = resolve_best_effort(&canon_root);
    let raw_query = options.query.trim();
    // Normalize Windows backslash separators so `@src\index.ts` matches `src/index.ts`.
    let normalized_query = raw_query.replace('\\', "/");
    let query = normalized_query.as_str();

    // 1. Retrieval path: caller named an exact relative path. Apply NO ignore/hidden filtering;
    //    only enforce root containment and DaemonStateGuard secret denial.
    if !query.is_empty() {
        if let Some(exact) = try_exact_retrieval(&root, query, options, guard) {
            return vec![exact];
        }
        // Reject traversal queries outright without walking.
        if query.contains("..") || query.contains('\0') {
            return Vec::new();
        }
    }

    // 2. Discovery path: bounded BFS walk applying hard excludes, dot-dir whitelist, and .gitignore.
    let limit = options.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let max_depth = options.max_depth.unwrap_or(DEFAULT_MAX_DEPTH);
    let max_scanned = options
        .max_entries_scanned
        .unwrap_or(DEFAULT_MAX_ENTRIES_SCANNED);
    let deadline = Instant::now()
        + Duration::from_millis(options.deadline_ms.unwrap_or(DEFAULT_SEARCH_DEADLINE_MS));

    let ignored_names: HashSet<&'static str> = IGNORED_DIRECTORY_NAMES.iter().copied().collect();
    let hidden_whitelist: HashSet<&'static str> = WORKSPACE_SEARCH_HIDDEN_DIRECTORIES
        .iter()
        .copied()
        .collect();
    let gitignore_rules = if options.respect_git_ignore {
        load_simple_gitignore_rules(&root)
    } else {
        Vec::new()
    };

    let query_lower = query.to_ascii_lowercase();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    visited_dirs.insert(root.clone());

    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
    queue.push_back((root.clone(), String::new(), 0));

    let mut scanned = 0usize;
    let mut matches: Vec<(u8, usize, usize, DirectorySuggestionEntry)> = Vec::new();

    while let Some((dir_path, rel_dir, depth)) = queue.pop_front() {
        if Instant::now() >= deadline || scanned >= max_scanned {
            break;
        }
        if depth > max_depth {
            continue;
        }

        let children = read_dir_cached(&dir_path);
        for (name, kind) in children {
            if Instant::now() >= deadline || scanned >= max_scanned {
                break;
            }
            scanned += 1;

            let lower = name.to_ascii_lowercase();
            // Always hard-reject client-keypair.json* even inside workspace root.
            if lower.starts_with("client-keypair.json") || lower.starts_with(".client-keypair.json")
            {
                continue;
            }

            if kind == SuggestionKind::Directory {
                if ignored_names.contains(lower.as_str()) {
                    continue;
                }
                if name.starts_with('.') && !hidden_whitelist.contains(lower.as_str()) {
                    continue;
                }
            } else if name.starts_with('.')
                && ((rel_dir.is_empty() && name == ".gitignore")
                    || !rel_dir
                        .split('/')
                        .next()
                        .is_some_and(|top| hidden_whitelist.contains(top)))
            {
                continue;
            }

            let rel_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };

            if options.respect_git_ignore && is_simple_gitignored(&rel_path, kind, &gitignore_rules)
            {
                continue;
            }

            let full = dir_path.join(&name);
            if !guard.is_allowed_inside_root(&root, &full, false) {
                continue;
            }

            let include_kind = match kind {
                SuggestionKind::File => options.include_files,
                SuggestionKind::Directory => options.include_directories,
            };
            if include_kind {
                if query_lower.is_empty() {
                    matches.push((
                        0,
                        0,
                        depth,
                        DirectorySuggestionEntry {
                            path: rel_path.clone(),
                            kind,
                        },
                    ));
                } else if let Some((tier, spread)) = match_rank(&rel_path, &name, &query_lower) {
                    matches.push((
                        tier,
                        spread,
                        depth,
                        DirectorySuggestionEntry {
                            path: rel_path.clone(),
                            kind,
                        },
                    ));
                }
            }

            if kind == SuggestionKind::Directory && depth < max_depth {
                let resolved_child = resolve_best_effort(&full);
                if visited_dirs.insert(resolved_child.clone()) {
                    queue.push_back((resolved_child, rel_path, depth + 1));
                }
            }
        }
    }

    matches.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.path.cmp(&b.3.path))
    });
    matches
        .into_iter()
        .take(limit)
        .map(|(_, _, _, e)| e)
        .collect()
}

fn try_exact_retrieval(
    root: &Path,
    query: &str,
    options: &SearchDirectoryEntriesOptions,
    guard: &DaemonStateGuard,
) -> Option<DirectorySuggestionEntry> {
    if query.contains("..") || query.contains('\\') || query.contains('\0') {
        return None;
    }
    let normalized_query = query.trim_start_matches("./").trim_end_matches('/');
    if normalized_query.is_empty() {
        return None;
    }
    let candidate = root.join(normalized_query);
    if !guard.is_allowed_inside_root(root, &candidate, false) {
        return None;
    }
    let meta = fs::metadata(&candidate).ok()?;
    let kind = if meta.is_dir() {
        SuggestionKind::Directory
    } else if meta.is_file() {
        SuggestionKind::File
    } else {
        return None;
    };
    let include_kind = match kind {
        SuggestionKind::File => options.include_files,
        SuggestionKind::Directory => options.include_directories,
    };
    if !include_kind {
        return None;
    }
    let resolved = resolve_best_effort(&candidate);
    let rel = relative_inside_root(root, &resolved)?;
    Some(DirectorySuggestionEntry { path: rel, kind })
}

fn fuzzy_subsequence_spread(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let mut needle_chars = needle.chars();
    let mut target = needle_chars.next()?;
    let mut first_idx = None;
    for (idx, ch) in haystack.chars().enumerate() {
        if ch == target {
            if first_idx.is_none() {
                first_idx = Some(idx);
            }
            match needle_chars.next() {
                Some(next) => target = next,
                None => return Some(idx.saturating_sub(first_idx.unwrap_or(0))),
            }
        }
    }
    None
}

fn match_rank(rel_path: &str, name: &str, query_lower: &str) -> Option<(u8, usize)> {
    let name_lower = name.to_ascii_lowercase();
    let rel_lower = rel_path.to_ascii_lowercase();
    if name_lower == query_lower {
        Some((0, 0))
    } else if name_lower.starts_with(query_lower) {
        Some((1, 0))
    } else if name_lower.contains(query_lower) {
        Some((2, name_lower.find(query_lower).unwrap_or(0)))
    } else if rel_lower.contains(query_lower) {
        Some((3, rel_lower.find(query_lower).unwrap_or(0)))
    } else if let Some(spread) = fuzzy_subsequence_spread(&name_lower, query_lower) {
        Some((4, spread))
    } else {
        fuzzy_subsequence_spread(&rel_lower, query_lower).map(|spread| (5, spread))
    }
}

fn read_dir_cached(dir: &Path) -> Vec<(String, SuggestionKind)> {
    let now = Instant::now();
    if CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA {
        let modified = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
        if let Ok(cache) = DIR_CACHE.lock()
            && let Some(entry) = cache.get(dir)
            && entry.expires_at > now
            && entry.modified == modified
        {
            return entry.entries.clone();
        }
    }

    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        let Ok(ft) = item.file_type() else {
            continue;
        };
        let kind = if ft.is_dir() {
            SuggestionKind::Directory
        } else if ft.is_file() {
            SuggestionKind::File
        } else if ft.is_symlink() {
            match fs::metadata(item.path()) {
                Ok(m) if m.is_dir() => SuggestionKind::Directory,
                Ok(m) if m.is_file() => SuggestionKind::File,
                _ => continue,
            }
        } else {
            continue;
        };
        out.push((name, kind));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));

    if CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA {
        let modified = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
        if let Ok(mut cache) = DIR_CACHE.lock() {
            let total_children: usize = cache.values().map(|v| v.entries.len() + 1).sum();
            if cache.len() >= DIRECTORY_LIST_CACHE_MAX_DIRECTORIES
                || total_children >= DIRECTORY_LIST_CACHE_MAX_CHILDREN
            {
                cache.clear();
            }
            cache.insert(
                dir.to_path_buf(),
                CachedListing {
                    expires_at: now + Duration::from_millis(DIRECTORY_LIST_CACHE_TTL_MS),
                    modified,
                    entries: out.clone(),
                },
            );
        }
    }
    out
}

fn load_simple_gitignore_rules(root: &Path) -> Vec<String> {
    let Ok(content) = fs::read_to_string(root.join(".gitignore")) else {
        return Vec::new();
    };
    content
        .lines()
        .map(|l| l.trim().replace('\\', "/"))
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .collect()
}

fn is_simple_gitignored(rel_path: &str, kind: SuggestionKind, rules: &[String]) -> bool {
    let first_segment = rel_path.split('/').next().unwrap_or(rel_path);
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    for rule in rules {
        let dir_only = rule.ends_with('/');
        let pat = rule.trim_start_matches('/').trim_end_matches('/');
        if pat.is_empty() {
            continue;
        }
        if dir_only
            && kind != SuggestionKind::Directory
            && !rel_path.starts_with(&format!("{pat}/"))
        {
            continue;
        }
        if let Some(ext_pat) = pat.strip_prefix("**/") {
            if let Some(ext) = ext_pat.strip_prefix("*.") {
                if file_name.ends_with(&format!(".{ext}")) {
                    return true;
                }
            } else if rel_path == ext_pat
                || rel_path.ends_with(&format!("/{ext_pat}"))
                || file_name == ext_pat
            {
                return true;
            }
            continue;
        }
        if let Some(prefix) = pat.strip_suffix("/**") {
            if rel_path == prefix || rel_path.starts_with(&format!("{prefix}/")) {
                return true;
            }
            continue;
        }
        if let Some(prefix) = pat.strip_suffix("/*") {
            if let Some(rest) = rel_path.strip_prefix(&format!("{prefix}/"))
                && !rest.contains('/')
            {
                return true;
            }
            continue;
        }
        if rel_path == pat
            || rel_path.starts_with(&format!("{pat}/"))
            || first_segment == pat
            || (!pat.contains('/') && file_name == pat)
        {
            return true;
        }
        if let Some(ext) = pat.strip_prefix("*.")
            && file_name.ends_with(&format!(".{ext}"))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_backslash_query_matches_relative_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("index.ts"), "export const x = 1;").unwrap();

        let guard = DaemonStateGuard::new(tmp.path().join(".lyrel-state"));
        let opts = SearchDirectoryEntriesOptions {
            root: tmp.path().to_path_buf(),
            query: r"src\index.ts".to_string(),
            include_files: true,
            include_directories: false,
            ..Default::default()
        };
        let results = search_directory_entries(&opts, &guard);
        assert!(
            results.iter().any(|r| r.path == "src/index.ts"),
            "expected src/index.ts in results, got {results:?}"
        );
    }

    #[test]
    fn fuzzy_recursive_walker_finds_deep_files_and_respects_gitignore() {
        let tmp = tempfile::tempdir().unwrap();
        let deep_dir = tmp
            .path()
            .join("packages")
            .join("app")
            .join("src")
            .join("editor");
        let ignored_dir = tmp.path().join("generated").join("out");
        std::fs::create_dir_all(&deep_dir).unwrap();
        std::fs::create_dir_all(&ignored_dir).unwrap();
        std::fs::write(deep_dir.join("EditorPanel.tsx"), "export {};\n").unwrap();
        std::fs::write(deep_dir.join("debug.log"), "noise").unwrap();
        std::fs::write(deep_dir.join("scratch.tmp"), "noise").unwrap();
        std::fs::write(ignored_dir.join("bundle.js"), "ignored").unwrap();
        std::fs::write(
            tmp.path().join(".gitignore"),
            "*.log\n**/*.tmp\ngenerated/**\n",
        )
        .unwrap();

        let guard = DaemonStateGuard::new(tmp.path().join(".lyrel-state"));
        let fuzzy = search_directory_entries(
            &SearchDirectoryEntriesOptions {
                root: tmp.path().to_path_buf(),
                query: "edpnl".to_string(),
                include_files: true,
                include_directories: false,
                respect_git_ignore: true,
                ..Default::default()
            },
            &guard,
        );
        assert!(
            fuzzy
                .iter()
                .any(|r| r.path == "packages/app/src/editor/EditorPanel.tsx"),
            "expected fuzzy match for deep EditorPanel.tsx, got {fuzzy:?}"
        );

        let all = search_directory_entries(
            &SearchDirectoryEntriesOptions {
                root: tmp.path().to_path_buf(),
                query: String::new(),
                include_files: true,
                include_directories: true,
                respect_git_ignore: true,
                limit: Some(100),
                ..Default::default()
            },
            &guard,
        );
        let paths: Vec<&str> = all.iter().map(|e| e.path.as_str()).collect();
        assert!(
            !paths.iter().any(|p| p.ends_with(".log")),
            "paths={paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.ends_with(".tmp")),
            "paths={paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.contains("generated")),
            "paths={paths:?}"
        );

        // Traversal query rejected cleanly.
        let trav = search_directory_entries(
            &SearchDirectoryEntriesOptions {
                root: tmp.path().to_path_buf(),
                query: r"..\outside".to_string(),
                ..Default::default()
            },
            &guard,
        );
        assert!(trav.is_empty());
    }
}

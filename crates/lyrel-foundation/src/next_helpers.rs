//! Versioned Windows Next helper directory resolution and retired-directory cleanup.
//!
//! Packaged Windows builds deploy `lyrel-runtime.exe` and `lyrel-holder.exe`
//! into `<install_dir>/server/next/<version-or-build-id>/` so in-place upgrades
//! can lay down a new generation while live `lyrel-holder.exe` processes remain
//! running and image-locked in an earlier generation's directory.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Top-level managed server directory under the installation root.
pub const SERVER_DIR: &str = "server";
/// Subdirectory under `server/` that holds Next helper generations.
pub const NEXT_SUBDIR: &str = "next";
/// Base executable name for the Next runtime binary.
pub const RUNTIME_BIN: &str = "lyrel-runtime";
/// Base executable name for the Next holder binary.
pub const HOLDER_BIN: &str = "lyrel-holder";

/// Result of attempting to reclaim retired `server/next/<old-version>/` directories.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReclaimReport {
    /// Retired versioned directories successfully deleted.
    pub reclaimed: Vec<PathBuf>,
    /// Retired versioned directories skipped because a running process still
    /// holds a file lock (e.g. `ERROR_SHARING_VIOLATION` on a live `lyrel-holder.exe`).
    pub still_in_use: Vec<PathBuf>,
}

/// Returns `<install_dir>/server/next`.
pub fn next_helpers_root(install_dir: &Path) -> PathBuf {
    install_dir.join(SERVER_DIR).join(NEXT_SUBDIR)
}

/// Returns `<install_dir>/server/next/<version_or_build_id>`.
pub fn versioned_dir(install_dir: &Path, version_or_build_id: &str) -> PathBuf {
    next_helpers_root(install_dir).join(version_or_build_id)
}

fn bin_name(base: &str) -> String {
    format!("{base}{}", std::env::consts::EXE_SUFFIX)
}

/// Resolves `(lyrel-runtime, lyrel-holder)` under `<install_dir>/server/next/`.
///
/// Resolution order:
/// 1. Exact versioned directory `<install_dir>/server/next/<preferred_version>/`
///    when `preferred_version` is provided and contains both executables.
/// 2. Highest versioned subdirectory under `<install_dir>/server/next/` that
///    contains both executables (semver-aware ordering with lexicographic tie-break).
/// 3. Legacy flat `<install_dir>/server/next/` fallback during transition.
pub fn resolve_helpers(
    install_dir: &Path,
    preferred_version: Option<&str>,
) -> Option<(PathBuf, PathBuf)> {
    let root = next_helpers_root(install_dir);
    if !root.is_dir() {
        return None;
    }
    let runtime_name = bin_name(RUNTIME_BIN);
    let holder_name = bin_name(HOLDER_BIN);

    if let Some(version) = preferred_version.filter(|v| !v.is_empty()) {
        let dir = root.join(version);
        if is_plain_dir(&dir) {
            let runtime = dir.join(&runtime_name);
            let holder = dir.join(&holder_name);
            if runtime.is_file() && holder.is_file() {
                return Some((runtime, holder));
            }
        }
    }

    let mut candidates = versioned_subdirs(&root);
    candidates.sort_by(|a, b| compare_version_names(&b.0, &a.0));
    for (_, dir) in candidates {
        let runtime = dir.join(&runtime_name);
        let holder = dir.join(&holder_name);
        if runtime.is_file() && holder.is_file() {
            return Some((runtime, holder));
        }
    }

    let flat_runtime = root.join(&runtime_name);
    let flat_holder = root.join(&holder_name);
    if flat_runtime.is_file() && flat_holder.is_file() {
        return Some((flat_runtime, flat_holder));
    }

    None
}

/// Resolves `lyrel-runtime` under `<install_dir>/server/next/`, preferring
/// `preferred_version`, then the highest versioned directory, then legacy flat.
pub fn resolve_runtime(install_dir: &Path, preferred_version: Option<&str>) -> Option<PathBuf> {
    let root = next_helpers_root(install_dir);
    if !root.is_dir() {
        return None;
    }
    let runtime_name = bin_name(RUNTIME_BIN);

    if let Some(version) = preferred_version.filter(|v| !v.is_empty()) {
        let dir = root.join(version);
        if is_plain_dir(&dir) {
            let runtime = dir.join(&runtime_name);
            if runtime.is_file() {
                return Some(runtime);
            }
        }
    }

    let mut candidates = versioned_subdirs(&root);
    candidates.sort_by(|a, b| compare_version_names(&b.0, &a.0));
    for (_, dir) in candidates {
        let runtime = dir.join(&runtime_name);
        if runtime.is_file() {
            return Some(runtime);
        }
    }

    let flat_runtime = root.join(&runtime_name);
    if flat_runtime.is_file() {
        return Some(flat_runtime);
    }

    None
}

/// Best-effort startup cleanup of retired `<install_dir>/server/next/<old-version>/`
/// directories once their old-generation processes have exited.
///
/// Directories whose files are still locked by a live `lyrel-holder.exe`
/// (`ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`) are left intact and
/// reported in `ReclaimReport::still_in_use`.
pub fn reclaim_retired_dirs(install_dir: &Path, active_version: &str) -> ReclaimReport {
    let mut report = ReclaimReport::default();
    let root = next_helpers_root(install_dir);
    if !is_plain_dir(&root) {
        return report;
    }
    for (name, dir) in versioned_subdirs(&root) {
        if name == active_version {
            continue;
        }
        match fs::remove_dir_all(&dir) {
            Ok(()) => report.reclaimed.push(dir),
            Err(error) if is_in_use_error(&error) => report.still_in_use.push(dir),
            Err(_) => {
                // Best-effort cleanup: leave unexpected filesystem errors alone
                // rather than blocking startup.
                report.still_in_use.push(dir);
            }
        }
    }
    report
}

fn is_in_use_error(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32),
        // ERROR_LOCK_VIOLATION (33), ERROR_DIR_NOT_EMPTY (145)
        matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

fn is_plain_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    true
}

fn versioned_subdirs(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if is_plain_dir(&path) {
            out.push((name, path));
        }
    }
    out
}

fn parse_semver_core(name: &str) -> Option<(u64, u64, u64)> {
    let core = name.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn compare_version_names(a: &str, b: &str) -> Ordering {
    match (parse_semver_core(a), parse_semver_core(b)) {
        (Some(va), Some(vb)) => va.cmp(&vb).then_with(|| a.cmp(b)),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_helper_pair(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(bin_name(RUNTIME_BIN)), b"runtime").unwrap();
        fs::write(dir.join(bin_name(HOLDER_BIN)), b"holder").unwrap();
    }

    #[test]
    fn resolves_preferred_versioned_directory_first() {
        let root = tempfile::tempdir().unwrap();
        write_helper_pair(&versioned_dir(root.path(), "0.5.6"));
        write_helper_pair(&versioned_dir(root.path(), "0.5.10"));
        write_helper_pair(&next_helpers_root(root.path()));

        let (rt, holder) = resolve_helpers(root.path(), Some("0.5.6")).unwrap();
        assert_eq!(rt, versioned_dir(root.path(), "0.5.6").join(bin_name(RUNTIME_BIN)));
        assert_eq!(holder, versioned_dir(root.path(), "0.5.6").join(bin_name(HOLDER_BIN)));

        // Without preferred version, picks highest semver (0.5.10 > 0.5.6).
        let (rt_latest, _) = resolve_helpers(root.path(), None).unwrap();
        assert_eq!(
            rt_latest,
            versioned_dir(root.path(), "0.5.10").join(bin_name(RUNTIME_BIN))
        );
        assert_eq!(
            resolve_runtime(root.path(), None).unwrap(),
            versioned_dir(root.path(), "0.5.10").join(bin_name(RUNTIME_BIN))
        );
    }

    #[test]
    fn falls_back_to_flat_directory_during_transition() {
        let root = tempfile::tempdir().unwrap();
        write_helper_pair(&next_helpers_root(root.path()));

        let (rt, holder) = resolve_helpers(root.path(), Some("0.6.0")).unwrap();
        assert_eq!(rt, next_helpers_root(root.path()).join(bin_name(RUNTIME_BIN)));
        assert_eq!(holder, next_helpers_root(root.path()).join(bin_name(HOLDER_BIN)));
        assert_eq!(
            resolve_runtime(root.path(), Some("0.6.0")).unwrap(),
            next_helpers_root(root.path()).join(bin_name(RUNTIME_BIN))
        );
    }

    #[test]
    fn skips_incomplete_versioned_directory_and_picks_complete_one() {
        let root = tempfile::tempdir().unwrap();
        let incomplete = versioned_dir(root.path(), "0.6.0");
        fs::create_dir_all(&incomplete).unwrap();
        fs::write(incomplete.join(bin_name(RUNTIME_BIN)), b"runtime").unwrap();
        write_helper_pair(&versioned_dir(root.path(), "0.5.6"));

        let (rt, holder) = resolve_helpers(root.path(), Some("0.6.0")).unwrap();
        assert_eq!(rt, versioned_dir(root.path(), "0.5.6").join(bin_name(RUNTIME_BIN)));
        assert_eq!(holder, versioned_dir(root.path(), "0.5.6").join(bin_name(HOLDER_BIN)));
    }

    #[test]
    fn reclaims_retired_versioned_directories_while_keeping_active() {
        let root = tempfile::tempdir().unwrap();
        let old_dir = versioned_dir(root.path(), "0.5.5");
        let active_dir = versioned_dir(root.path(), "0.5.6");
        write_helper_pair(&old_dir);
        write_helper_pair(&active_dir);

        let report = reclaim_retired_dirs(root.path(), "0.5.6");
        assert_eq!(report.reclaimed, vec![old_dir.clone()]);
        assert!(report.still_in_use.is_empty());
        assert!(!old_dir.exists());
        assert!(active_dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn reclaim_tolerates_locked_retired_holder_and_cleans_up_after_release() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let locked_dir = versioned_dir(root.path(), "0.5.4");
        let exited_dir = versioned_dir(root.path(), "0.5.5");
        let active_dir = versioned_dir(root.path(), "0.5.6");
        write_helper_pair(&locked_dir);
        write_helper_pair(&exited_dir);
        write_helper_pair(&active_dir);

        // Hold an exclusive handle on the retired holder to simulate a live
        // running `lyrel-holder.exe` image lock (ERROR_SHARING_VIOLATION).
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(locked_dir.join(bin_name(HOLDER_BIN)))
            .unwrap();

        let first = reclaim_retired_dirs(root.path(), "0.5.6");
        assert_eq!(first.reclaimed, vec![exited_dir.clone()]);
        assert_eq!(first.still_in_use, vec![locked_dir.clone()]);
        assert!(!exited_dir.exists());
        assert!(locked_dir.exists());
        assert!(active_dir.exists());

        // Once the old-generation process exits, the next startup reclaims it.
        drop(lock);
        let second = reclaim_retired_dirs(root.path(), "0.5.6");
        assert_eq!(second.reclaimed, vec![locked_dir.clone()]);
        assert!(second.still_in_use.is_empty());
        assert!(!locked_dir.exists());
        assert!(active_dir.exists());
    }
}

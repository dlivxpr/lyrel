//! Versioned Windows runtime helper directory resolution, runtime state path
//! helpers, canonical environment variable names, and retired-directory cleanup.
//!
//! Packaged Windows builds deploy `lyrel-runtime.exe` and `lyrel-holder.exe`
//! into `<install_dir>/runtime/<version-or-build-id>/` so in-place upgrades
//! can lay down a new generation while live `lyrel-holder.exe` processes remain
//! running and image-locked in an earlier generation's directory.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Top-level versioned runtime helper directory under the installation root
/// (`<install_dir>/runtime/<version>/`).
pub const RUNTIME_DIR: &str = "runtime";
/// Subdirectory under the Lyrel config directory that holds local runtime state
/// (`<config_dir>/runtime`).
pub const RUNTIME_STATE_SUBDIR: &str = "runtime";
/// Base executable name for the runtime binary.
pub const RUNTIME_BIN: &str = "lyrel-runtime";
/// Base executable name for the holder binary.
pub const HOLDER_BIN: &str = "lyrel-holder";

/// Environment variable overriding the local runtime state directory.
pub const ENV_RUNTIME_STATE_DIR: &str = "LYREL_RUNTIME_STATE_DIR";
/// Environment variable overriding the local runtime host identifier.
pub const ENV_RUNTIME_HOST_ID: &str = "LYREL_RUNTIME_HOST_ID";
/// Environment variable pointing to a managed SSH runtime specification (JSON or `@path`).
pub const ENV_RUNTIME_SSH_SPEC: &str = "LYREL_RUNTIME_SSH_SPEC";
/// Environment variable prefix for named remote machine runtime directories (`LYREL_RUNTIME_MACHINE_DIR_<NAME>`).
pub const ENV_RUNTIME_MACHINE_DIR_PREFIX: &str = "LYREL_RUNTIME_MACHINE_DIR_";
/// Environment variable enabling disk-backed history for CLI terminal opens.
pub const ENV_RUNTIME_DISK_HISTORY: &str = "LYREL_RUNTIME_DISK_HISTORY";
/// Environment variable enabling runtime transfer trace logging.
pub const ENV_RUNTIME_TRANSFER_TRACE: &str = "LYREL_RUNTIME_TRANSFER_TRACE";

/// Managed-probe stdout markers shared between `lyrel-runtime --managed-probe`
/// and `lyrel-host::install::RuntimeDeployer`.
pub const PROBE_READY: &str = "lyrel-runtime: ready";
pub const PROBE_OFFLINE: &str = "lyrel-runtime: offline";
pub const PROBE_TRANSFERRING: &str = "lyrel-runtime: transferring";

/// Returns `<config_dir>/runtime`.
pub fn runtime_state_dir_for_config(config_dir: &Path) -> PathBuf {
    config_dir.join(RUNTIME_STATE_SUBDIR)
}

/// Resolves the local runtime state directory (`$LYREL_RUNTIME_STATE_DIR` or
/// `<config_dir>/runtime`).
pub fn runtime_state_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_RUNTIME_STATE_DIR)
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    crate::core::config::config_dir_path().map(|dir| runtime_state_dir_for_config(&dir))
}

/// Result of attempting to reclaim retired `runtime/<old-version>/` directories.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReclaimReport {
    /// Retired versioned directories successfully deleted.
    pub reclaimed: Vec<PathBuf>,
    /// Retired versioned directories skipped because a running process still
    /// holds a file lock (e.g. `ERROR_SHARING_VIOLATION` on a live `lyrel-holder.exe`).
    pub still_in_use: Vec<PathBuf>,
}

/// Returns `<install_dir>/runtime`.
pub fn runtime_helpers_root(install_dir: &Path) -> PathBuf {
    install_dir.join(RUNTIME_DIR)
}

/// Returns `<install_dir>/runtime/<version_or_build_id>`.
pub fn versioned_dir(install_dir: &Path, version_or_build_id: &str) -> PathBuf {
    runtime_helpers_root(install_dir).join(version_or_build_id)
}

fn bin_name(base: &str) -> String {
    format!("{base}{}", std::env::consts::EXE_SUFFIX)
}

fn resolve_in_runtime_root<T>(
    install_dir: &Path,
    preferred_version: Option<&str>,
    mut probe: impl FnMut(&Path) -> Option<T>,
) -> Option<T> {
    let root = runtime_helpers_root(install_dir);
    if !root.is_dir() {
        return None;
    }

    if let Some(version) = preferred_version.filter(|v| !v.is_empty()) {
        let dir = root.join(version);
        if is_plain_dir(&dir)
            && let Some(found) = probe(&dir)
        {
            return Some(found);
        }
    }

    let mut candidates = versioned_subdirs(&root);
    candidates.sort_by(|a, b| compare_version_names(&b.0, &a.0));
    for (_, dir) in candidates {
        if let Some(found) = probe(&dir) {
            return Some(found);
        }
    }

    probe(&root)
}

/// Resolves `(lyrel-runtime, lyrel-holder)` under `<install_dir>/runtime/`.
///
/// Resolution order:
/// 1. Exact versioned directory `<install_dir>/runtime/<preferred_version>/`
///    when `preferred_version` is provided and contains both executables.
/// 2. Highest versioned subdirectory under `<install_dir>/runtime/` that
///    contains both executables (semver-aware ordering with lexicographic tie-break).
/// 3. Flat `<install_dir>/runtime/` fallback.
pub fn resolve_helpers(
    install_dir: &Path,
    preferred_version: Option<&str>,
) -> Option<(PathBuf, PathBuf)> {
    let runtime_name = bin_name(RUNTIME_BIN);
    let holder_name = bin_name(HOLDER_BIN);
    resolve_in_runtime_root(install_dir, preferred_version, |dir| {
        let runtime = dir.join(&runtime_name);
        let holder = dir.join(&holder_name);
        (runtime.is_file() && holder.is_file()).then_some((runtime, holder))
    })
}

/// Resolves `lyrel-runtime` under `<install_dir>/runtime/`, preferring
/// `preferred_version`, then the highest versioned directory, then flat.
pub fn resolve_runtime(install_dir: &Path, preferred_version: Option<&str>) -> Option<PathBuf> {
    let runtime_name = bin_name(RUNTIME_BIN);
    resolve_in_runtime_root(install_dir, preferred_version, |dir| {
        let runtime = dir.join(&runtime_name);
        runtime.is_file().then_some(runtime)
    })
}

/// Best-effort startup cleanup of retired `<install_dir>/runtime/<old-version>/`
/// directories once their old-generation processes have exited.
///
/// Directories whose files are still locked by a live `lyrel-holder.exe`
/// (`ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`) are left intact and
/// reported in `ReclaimReport::still_in_use`.
pub fn reclaim_retired_dirs(install_dir: &Path, active_version: &str) -> ReclaimReport {
    let mut report = ReclaimReport::default();
    let root = runtime_helpers_root(install_dir);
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
    let is_dir = meta.is_dir() && !meta.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        is_dir && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        is_dir
    }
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
        write_helper_pair(&runtime_helpers_root(root.path()));

        let (rt, holder) = resolve_helpers(root.path(), Some("0.5.6")).unwrap();
        assert_eq!(
            rt,
            versioned_dir(root.path(), "0.5.6").join(bin_name(RUNTIME_BIN))
        );
        assert_eq!(
            holder,
            versioned_dir(root.path(), "0.5.6").join(bin_name(HOLDER_BIN))
        );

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
        write_helper_pair(&runtime_helpers_root(root.path()));

        let (rt, holder) = resolve_helpers(root.path(), Some("0.6.0")).unwrap();
        assert_eq!(
            rt,
            runtime_helpers_root(root.path()).join(bin_name(RUNTIME_BIN))
        );
        assert_eq!(
            holder,
            runtime_helpers_root(root.path()).join(bin_name(HOLDER_BIN))
        );
        assert_eq!(
            resolve_runtime(root.path(), Some("0.6.0")).unwrap(),
            runtime_helpers_root(root.path()).join(bin_name(RUNTIME_BIN))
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
        assert_eq!(
            rt,
            versioned_dir(root.path(), "0.5.6").join(bin_name(RUNTIME_BIN))
        );
        assert_eq!(
            holder,
            versioned_dir(root.path(), "0.5.6").join(bin_name(HOLDER_BIN))
        );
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

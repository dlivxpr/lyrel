//! Self-copy of the worker executable and `shell-integration/` assets into
//! `$LYREL_HOME/terminal-worker/<version>-<hash>/`.
//!
//! Running from a versioned copy ensures the original installation path is never locked
//! (enabling `keepTerminals` across upgrades on Windows as well as POSIX).
//! Stale copies are removed exclusively by the daemon/reaper based on active record references;
//! a worker never deletes its own copy directory.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, ensure_private_file, remove_file_with_retry};

/// Directory name reserved for shell integration assets bundled beside the worker binary.
pub const SHELL_INTEGRATION_DIR_NAME: &str = "shell-integration";

/// Reserved subdirectories under `$LYREL_HOME/terminal-worker/` that are never treated as copies.
const RESERVED_SUBDIRS: &[&str] = &["records", "sock"];

/// Errors raised while self-copying or reaping stale versioned worker directories.
#[derive(Debug, Error)]
pub enum SelfCopyError {
    /// Underlying filesystem error.
    #[error("self-copy IO error: {0}")]
    Io(#[from] io::Error),
    /// Atomic removal error during cleanup.
    #[error("self-copy cleanup error: {0}")]
    Atomic(#[from] crate::atomic_fs::AtomicFsError),
}

/// Outcome of preparing a versioned self-copy directory for launching a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCopyResult {
    /// Directory `$LYREL_HOME/terminal-worker/<version>-<hash>`.
    pub copy_dir: PathBuf,
    /// Path to the copied executable inside `copy_dir`.
    pub executable_path: PathBuf,
    /// Path to `copy_dir/shell-integration` if shell integration assets were copied.
    pub shell_integration_dir: Option<PathBuf>,
    /// Always `true` when running from the versioned copy directory.
    pub copied: bool,
    /// `<version>-<hash>` directory name.
    pub version_hash: String,
}

/// Root terminal worker directory (`$LYREL_HOME/terminal-worker`).
pub fn terminal_worker_root(home: &Path) -> PathBuf {
    home.join("terminal-worker")
}

/// Computes the first `hex_len` lowercase hex characters of a file's SHA-256 digest.
pub fn file_sha256_prefix(path: &Path, hex_len: usize) -> Result<String, SelfCopyError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex.truncate(hex_len.min(hex.len()));
    Ok(hex)
}

/// Copies `source_exe` (and optional `shell_integration_src` directory) into
/// `$LYREL_HOME/terminal-worker/<version>-<hash>/`.
///
/// If `shell_integration_src` is `None`, checks `<source_exe_dir>/shell-integration` automatically.
pub fn ensure_self_copy(
    home: &Path,
    source_exe: &Path,
    version: &str,
    shell_integration_src: Option<&Path>,
) -> Result<SelfCopyResult, SelfCopyError> {
    let safe_version: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let hash = file_sha256_prefix(source_exe, 12)?;
    let version_hash = format!("{safe_version}-{hash}");
    let root = terminal_worker_root(home);
    let copy_dir = root.join(&version_hash);
    ensure_private_dir(&copy_dir)?;

    let exe_name = source_exe
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source_exe has no filename"))?;
    let dest_exe = copy_dir.join(exe_name);

    // If source already points at the exact destination path, avoid copying onto itself.
    let same_path = match (fs::canonicalize(source_exe), fs::canonicalize(&dest_exe)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same_path && !dest_exe.exists() {
        let tmp_exe = copy_dir.join(format!(".{}.tmp", Uuid::new_v4().simple()));
        fs::copy(source_exe, &tmp_exe)?;
        set_executable_permissions(&tmp_exe)?;
        match fs::rename(&tmp_exe, &dest_exe) {
            Ok(()) => {}
            Err(err) => {
                // Another concurrent launcher may have populated `dest_exe` already.
                let _ = remove_file_with_retry(&tmp_exe);
                if !dest_exe.exists() {
                    return Err(SelfCopyError::Io(err));
                }
            }
        }
    }

    let discovered_si = shell_integration_src.map(PathBuf::from).or_else(|| {
        source_exe
            .parent()
            .map(|p| p.join(SHELL_INTEGRATION_DIR_NAME))
            .filter(|p| p.is_dir())
    });

    let shell_integration_dir = if let Some(src_si) = discovered_si.filter(|p| p.is_dir()) {
        let dest_si = copy_dir.join(SHELL_INTEGRATION_DIR_NAME);
        copy_dir_recursive(&src_si, &dest_si)?;
        Some(dest_si)
    } else {
        None
    };

    Ok(SelfCopyResult {
        copy_dir,
        executable_path: dest_exe,
        shell_integration_dir,
        copied: true,
        version_hash,
    })
}

/// Removes stale `<version>-<hash>` self-copy directories not referenced by any surviving record.
///
/// Called exclusively by the daemon/reaper — never by the worker process itself.
pub fn reap_stale_self_copies(
    home: &Path,
    referenced_copy_dirs: &[PathBuf],
) -> Result<Vec<PathBuf>, SelfCopyError> {
    let root = terminal_worker_root(home);
    let entries = match fs::read_dir(&root) {
        Ok(rd) => rd,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(SelfCopyError::Io(err)),
    };

    let keep_canonical: BTreeSet<PathBuf> = referenced_copy_dirs
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let keep_names: BTreeSet<String> = referenced_copy_dirs
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();

    let mut removed = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if RESERVED_SUBDIRS.contains(&name.as_str()) {
            continue;
        }
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if keep_canonical.contains(&canon) || keep_names.contains(&name) {
            continue;
        }
        fs::remove_dir_all(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), SelfCopyError> {
    ensure_private_dir(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            // Never copy symlinks out of shell-integration into private worker storage.
            continue;
        }
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() && !dst_path.exists() {
            let tmp = dst.join(format!(".{}.tmp", Uuid::new_v4().simple()));
            fs::copy(&src_path, &tmp)?;
            let _ = ensure_private_file(&tmp);
            match fs::rename(&tmp, &dst_path) {
                Ok(()) => {}
                Err(err) => {
                    let _ = remove_file_with_retry(&tmp);
                    if !dst_path.exists() {
                        return Err(SelfCopyError::Io(err));
                    }
                }
            }
        }
    }
    Ok(())
}

fn set_executable_permissions(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        let _ = ensure_private_file(path);
    }
    Ok(())
}

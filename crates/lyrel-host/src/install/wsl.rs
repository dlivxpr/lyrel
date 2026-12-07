//! WSL distribution validation and bundled musl Next archive discovery.
//!
//! When deploying `lyrel-runtime + lyrel-holder` into a WSL Linux distribution
//! (or any offline Linux host), Lyrel ships the musl archive and `checksums.txt`
//! beside the desktop executable under `server/` (or in `LYREL_BUNDLED_SERVER_DIR`).

use std::io;
use std::path::{Path, PathBuf};

use super::{InstallError, LoadedBinary, ServerBinarySource};

pub const WSL_EXE: &str = "wsl.exe";
const MAX_DISTRO_NAME: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DistroNameError {
    Empty,
    LeadingDash(String),
    Control(String),
    TooLong(usize),
}

impl std::fmt::Display for DistroNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "a WSL distribution name cannot be empty"),
            Self::LeadingDash(name) => write!(
                f,
                "{name:?} cannot be a WSL distribution name: a leading `-` would be read as an option"
            ),
            Self::Control(name) => write!(
                f,
                "{name:?} cannot be a WSL distribution name: it contains a control character"
            ),
            Self::TooLong(len) => write!(f, "a WSL distribution name of {len} bytes is not real"),
        }
    }
}

impl std::error::Error for DistroNameError {}

impl From<DistroNameError> for io::Error {
    fn from(e: DistroNameError) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, e.to_string())
    }
}

pub fn validate_distro(name: &str) -> Result<(), DistroNameError> {
    if name.is_empty() {
        return Err(DistroNameError::Empty);
    }
    if name.len() > MAX_DISTRO_NAME {
        return Err(DistroNameError::TooLong(name.len()));
    }
    if name.starts_with('-') {
        return Err(DistroNameError::LeadingDash(name.to_string()));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(DistroNameError::Control(name.to_string()));
    }
    Ok(())
}

pub fn wsl_args(distro: &str, argv: &[&str]) -> Vec<String> {
    let mut args = vec!["-d".to_string(), distro.to_string()];
    args.push(if argv.is_empty() { "--" } else { "--exec" }.to_string());
    args.extend(argv.iter().map(|a| (*a).to_string()));
    args
}

pub fn host_label(distro: &str) -> String {
    format!("wsl:{distro}")
}

/// Discovers bundled musl `lyrel-next-*.zip` archives shipped beside the
/// desktop executable (e.g. `server/` next to `lyrel-app.exe`) or in
/// `LYREL_BUNDLED_SERVER_DIR` for offline WSL injection.
#[derive(Debug, Clone)]
pub struct BundledNextBinary {
    roots: Vec<PathBuf>,
}

impl BundledNextBinary {
    pub fn in_dirs(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    pub fn discover() -> Self {
        let mut roots = Vec::new();
        if let Ok(explicit) = std::env::var("LYREL_BUNDLED_SERVER_DIR")
            && !explicit.is_empty()
        {
            roots.push(PathBuf::from(explicit));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            roots.push(dir.join("server"));
            roots.push(dir.to_path_buf());
        }
        Self { roots }
    }

    pub fn locate(&self, asset: &str) -> Option<PathBuf> {
        for root in &self.roots {
            let candidate = root.join(asset);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
}

impl ServerBinarySource for BundledNextBinary {
    fn load(&self, _version: &str, asset: &'static str) -> Result<LoadedBinary, InstallError> {
        let path = self.locate(asset).ok_or_else(|| InstallError::Download {
            url: asset.to_string(),
            reason: format!("bundled Next archive `{asset}` not found"),
        })?;
        let bytes = std::fs::read(&path).map_err(|err| InstallError::Download {
            url: path.display().to_string(),
            reason: err.to_string(),
        })?;
        Ok(LoadedBinary {
            bytes,
            origin: path.display().to_string(),
        })
    }
}

#[allow(dead_code)]
fn _assert_path(_: &Path) {}

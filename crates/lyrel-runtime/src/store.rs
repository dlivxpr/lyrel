use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::local::Entry;
use lyrel_wire::terminal::STATE_VERSION;

pub(crate) const CATALOG: &str = "terminal-catalog-v1.json";

#[cfg(windows)]
mod windows;

#[derive(Serialize, Deserialize)]
pub(crate) struct Catalog {
    pub(crate) version: u16,
    pub(crate) owner: Uuid,
    pub(crate) entries: Vec<Entry>,
}

impl Catalog {
    pub(crate) fn load(dir: &Path) -> Result<Self> {
        let catalog = read(dir, CATALOG)?.unwrap_or_else(|| Self {
            version: STATE_VERSION,
            owner: Uuid::new_v4(),
            entries: Vec::new(),
        });
        if catalog.version != STATE_VERSION {
            bail!("unsupported terminal state version")
        }
        Ok(catalog)
    }
}

pub(crate) fn lock(dir: &Path) -> Result<File> {
    #[cfg(unix)]
    if !dir.exists() {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
    }
    #[cfg(windows)]
    if !dir.exists() {
        windows::create_private(dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = std::fs::metadata(dir)?;
        // SAFETY: geteuid reads the process identity and does not dereference memory.
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o077 != 0
        {
            bail!(
                "Next state directory must be private (mode 0700): {}",
                dir.display()
            );
        }
    }
    #[cfg(windows)]
    windows::check_private(dir)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("terminal-runtime-v1.lock"))?;
    lock.try_lock()
        .context("another Next Runtime owns this state directory")?;
    Ok(lock)
}

pub(crate) fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>> {
    match std::fs::read(dir.join(name)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn write(dir: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

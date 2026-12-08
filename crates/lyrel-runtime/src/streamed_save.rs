use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};

use anyhow::{Context, Result, bail, ensure};
use lyrel_wire::file::{Baseline, Host, Reply, Target, Version};
use lyrel_wire::push::{BULK_ACK_BYTES, MAX_STREAMED_FILE, RUNTIME_STAGING_BYTES};
use lyrel_wire::terminal::ClientResponse;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::Runtime;

pub(crate) struct Upload {
    permit: Permit,
    pub(crate) id: Uuid,
    path: PathBuf,
    stage: NamedTempFile,
    baseline: Baseline,
    candidate: Version,
    digest: Sha256,
    received: u64,
    last_ack: u64,
}

struct Permit {
    runtime: Arc<Runtime>,
    bytes: usize,
    operation: Option<Uuid>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(id) = self.operation {
            self.runtime.saves.lock().unwrap().end_stream(id);
        }
        self.runtime
            .staged_bytes
            .fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl Upload {
    pub(crate) fn start(
        runtime: &Arc<Runtime>,
        id: Uuid,
        target: Target,
        baseline: Baseline,
        candidate: Version,
    ) -> Result<Self> {
        ensure!(
            matches!(target.host, Host::Runtime),
            "streamed saves require a Runtime document"
        );
        let requested = usize::try_from(candidate.len)?;
        ensure!(
            requested <= MAX_STREAMED_FILE,
            "streamed document exceeds the save limit"
        );
        ensure!(
            !runtime.transferred.load(Ordering::Acquire)
                && !runtime.stopping.load(Ordering::Acquire),
            "The file writer moved to the current Runtime"
        );
        let previous = runtime
            .staged_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current
                    .checked_add(requested)
                    .filter(|sum| *sum <= RUNTIME_STAGING_BYTES)
            })
            .map_err(|_| anyhow::anyhow!("Runtime streamed save budget exhausted"))?;
        let mut permit = Permit {
            runtime: runtime.clone(),
            bytes: requested,
            operation: None,
        };
        runtime
            .staged_peak
            .fetch_max(previous + requested, Ordering::Relaxed);
        if std::env::var_os(lyrel_foundation::runtime_helpers::ENV_RUNTIME_TRANSFER_TRACE).is_some()
        {
            let peak = runtime.staged_peak.load(Ordering::Acquire);
            eprintln!("streamed_save_runtime_staged_peak={peak}");
        }
        let path = PathBuf::from(&target.path);
        ensure!(path.is_absolute(), "document needs an absolute path");
        let path = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => path,
            Err(error) => return Err(error.into()),
        };
        let stage = NamedTempFile::new_in(path.parent().context("missing document parent")?)?;
        runtime.saves.lock().unwrap().begin_stream(
            &runtime.root,
            id,
            &target,
            baseline,
            candidate,
        )?;
        permit.operation = Some(id);
        Ok(Self {
            permit,
            id,
            path,
            stage,
            baseline,
            candidate,
            digest: Sha256::new(),
            received: 0,
            last_ack: 0,
        })
    }

    pub(crate) fn receive(&mut self, payload: &[u8]) -> Result<Option<u64>> {
        ensure!(
            !payload.is_empty() && self.received + payload.len() as u64 <= self.candidate.len,
            "bulk payload exceeded the declared file length"
        );
        self.stage.write_all(payload)?;
        self.digest.update(payload);
        self.received += payload.len() as u64;
        if self.received - self.last_ack >= BULK_ACK_BYTES as u64 {
            self.last_ack = self.received;
            return Ok(Some(self.received));
        }
        Ok(None)
    }

    pub(crate) fn finish(self) -> Result<Receiver<ClientResponse>> {
        let runtime = self.permit.runtime.clone();
        let (send, receive) = mpsc::sync_channel(1);
        runtime.operations.fetch_add(1, Ordering::AcqRel);
        let worker = std::thread::Builder::new()
            .name("streamed-document-commit".into())
            .spawn(move || {
                let runtime = self.permit.runtime.clone();
                let outcome = self
                    .commit()
                    .map(ClientResponse::File)
                    .unwrap_or_else(|error| {
                        Runtime::error("StreamedSaveFailed", format!("{error:#}"))
                    });
                let _ = send.send(outcome);
                runtime.operations.fetch_sub(1, Ordering::AcqRel);
            });
        if let Err(error) = worker {
            runtime.operations.fetch_sub(1, Ordering::AcqRel);
            return Err(error.into());
        }
        Ok(receive)
    }

    fn commit(self) -> Result<Reply> {
        let runtime = &self.permit.runtime;
        let _preparation = runtime
            .preparing
            .try_read()
            .map_err(|_| anyhow::anyhow!("Runtime is preparing a transfer"))?;
        ensure!(
            !runtime.transferred.load(Ordering::Acquire)
                && !runtime.stopping.load(Ordering::Acquire),
            "The file writer moved to the current Runtime"
        );
        if self.received != self.candidate.len
            || <[u8; 32]>::from(self.digest.finalize()) != self.candidate.sha256
        {
            runtime
                .saves
                .lock()
                .unwrap()
                .discard_stream(&runtime.root, self.id)?;
            bail!("streamed file length or digest mismatch");
        }
        let existing = match OpenOptions::new().read(true).write(true).open(&self.path) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(file) = &existing {
            file.lock()?;
            ensure!(
                file.metadata()?.is_file(),
                "document target is not a regular file"
            );
        }
        let matches = match (self.baseline, &existing) {
            (Baseline::Overwrite, _) | (Baseline::Missing, None) => true,
            (Baseline::Version(expected), Some(file)) => {
                file.metadata()?.len() == expected.len && version(file)? == expected
            }
            _ => false,
        };
        if !matches {
            runtime
                .saves
                .lock()
                .unwrap()
                .discard_stream(&runtime.root, self.id)?;
            return Ok(Reply::Conflict);
        }
        if let Some(file) = &existing {
            self.stage
                .as_file()
                .set_permissions(file.metadata()?.permissions())?;
        }
        self.stage.as_file().sync_all()?;
        // MoveFileExW cannot replace this destination while its prior handle is open.
        // The outstanding receipt still serializes saves through this Runtime.
        #[cfg(windows)]
        drop(existing);
        if self.baseline == Baseline::Missing {
            if let Err(error) = self.stage.persist_noclobber(&self.path) {
                if error.error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error.error.into());
                }
                runtime
                    .saves
                    .lock()
                    .unwrap()
                    .discard_stream(&runtime.root, self.id)?;
                return Ok(Reply::Conflict);
            }
        } else {
            self.stage
                .persist(&self.path)
                .map_err(|error| error.error)?;
        }
        #[cfg(unix)]
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(Reply::Saved(self.candidate))
    }
}

pub(crate) fn observed_version(path: &Path) -> Result<Option<Version>> {
    match File::open(path) {
        Ok(file) => Ok(Some(version(&file)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn version(mut file: &File) -> io::Result<Version> {
    let mut buffer = [0; 32 * 1024];
    let mut digest = Sha256::new();
    let mut len = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        len += read as u64;
    }
    Ok(Version {
        len,
        sha256: digest.finalize().into(),
    })
}

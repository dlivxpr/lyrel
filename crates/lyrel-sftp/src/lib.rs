//! Best-effort conditional writes over the negotiated SFTP v3 extensions.
use std::io;

use anyhow::{Context, Result, bail};
use lyrel_foundation::host::{DocumentVersion, DocumentWrite, MTime, WriteBaseline};
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{FileAttributes, OpenFlags, Packet, StatusCode},
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use uuid::Uuid;

const CHUNK: u32 = 32 * 1024;
const POSIX_RENAME: &str = "posix-rename@openssh.com";
const HARDLINK: &str = "hardlink@openssh.com";
const FSYNC: &str = "fsync@openssh.com";

pub struct Session {
    raw: RawSftpSession,
    replace: bool,
    create: bool,
    sync: bool,
}

/// The writer has entered the publish phase but did not get a confirmation.
#[derive(Debug)]
pub struct OutcomeUnknown;

impl std::fmt::Display for OutcomeUnknown {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("SFTP commit confirmation lost; reread the target before retrying")
    }
}

impl std::error::Error for OutcomeUnknown {}

fn status_is(error: &Error, code: StatusCode) -> bool {
    matches!(error, Error::Status(status) if status.status_code == code)
}

fn time(attrs: &FileAttributes) -> Option<MTime> {
    attrs.mtime.map(|secs| MTime {
        secs: secs.into(),
        nanos: 0,
    })
}

fn unsupported(message: &'static str) -> anyhow::Error {
    io::Error::new(io::ErrorKind::Unsupported, message).into()
}

fn strings(parts: &[&str]) -> Vec<u8> {
    let mut buffer = Vec::new();
    for part in parts {
        buffer.extend_from_slice(&(part.len() as u32).to_be_bytes());
        buffer.extend_from_slice(part.as_bytes());
    }
    buffer
}

impl Session {
    pub async fn open(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> Result<Self> {
        let raw = RawSftpSession::new(stream);
        let version = raw.init().await?;
        let supported = |key| {
            version
                .extensions
                .get(key)
                .is_some_and(|version| version == "1")
        };
        Ok(Self {
            raw,
            replace: supported(POSIX_RENAME),
            create: supported(HARDLINK),
            sync: supported(FSYNC),
        })
    }

    async fn canonical(&self, path: &str) -> Result<String> {
        let mut reply = self.raw.realpath(path).await?.files;
        let first = reply.pop().context("SFTP realpath returned no path")?;
        if !reply.is_empty() {
            bail!("SFTP realpath returned multiple paths");
        }
        Ok(first.filename)
    }

    async fn attrs(&self, path: &str) -> Result<Option<FileAttributes>> {
        match self.raw.lstat(path).await {
            Ok(attrs) => Ok(Some(attrs.attrs)),
            Err(error) if status_is(&error, StatusCode::NoSuchFile) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn read(&self, path: &str, max: u64) -> Result<Option<Vec<u8>>> {
        let handle = match self
            .raw
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await
        {
            Ok(handle) => handle.handle,
            Err(error) if status_is(&error, StatusCode::NoSuchFile) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let result = async {
            let mut output = Vec::new();
            self.scan(&handle, max, |bytes| output.extend_from_slice(bytes))
                .await?;
            Ok(Some(output))
        }
        .await;
        let _ = self.raw.close(handle).await;
        result
    }

    async fn scan(&self, handle: &str, max: u64, mut feed: impl FnMut(&[u8])) -> Result<u64> {
        let mut count = 0;
        loop {
            let request = max
                .saturating_sub(count)
                .saturating_add(1)
                .min(u64::from(CHUNK)) as u32;
            match self.raw.read(handle, count, request).await {
                Ok(data) => {
                    if data.data.is_empty() {
                        bail!("SFTP supplied an empty read without EOF");
                    }
                    count += data.data.len() as u64;
                    if count > max {
                        return Err(io::Error::new(
                            io::ErrorKind::FileTooLarge,
                            "SFTP document exceeds size limit",
                        )
                        .into());
                    }
                    feed(&data.data);
                }
                Err(error) if status_is(&error, StatusCode::Eof) => return Ok(count),
                Err(error) => return Err(error.into()),
            }
        }
    }

    async fn version_matches(&self, path: &str, expected: DocumentVersion) -> Result<bool> {
        let handle = self
            .raw
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await?
            .handle;
        let result = async {
            let metadata = self.raw.fstat(&handle).await?.attrs;
            if metadata
                .size
                .is_some_and(|size| size != expected.byte_len())
            {
                return Ok(false);
            }
            let mut digest = Sha256::new();
            match self
                .scan(&handle, expected.byte_len(), |bytes| digest.update(bytes))
                .await
            {
                Ok(len) => {
                    Ok(DocumentVersion::from_digest(len, digest.finalize().into()) == expected)
                }
                Err(error)
                    if error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|err| err.kind() == io::ErrorKind::FileTooLarge) =>
                {
                    Ok(false)
                }
                Err(error) => Err(error),
            }
        }
        .await;
        let _ = self.raw.close(handle).await;
        result
    }

    async fn fill(&self, handle: &str, bytes: &[u8]) -> Result<()> {
        let mut offset = 0;
        for chunk in bytes.chunks(CHUNK as usize) {
            self.raw.write(handle, offset, chunk.to_vec()).await?;
            offset += chunk.len() as u64;
        }
        if self.sync {
            self.extension(FSYNC, &[handle]).await?;
        }
        Ok(())
    }

    async fn extension(&self, name: &str, paths: &[&str]) -> Result<()> {
        match self.raw.extended(name, strings(paths)).await? {
            Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
            Packet::Status(status) => Err(Error::Status(status).into()),
            _ => bail!("unexpected SFTP extension response"),
        }
    }

    pub async fn write(
        &self,
        path: &str,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> Result<DocumentWrite> {
        let version = DocumentVersion::of_bytes(bytes);
        if baseline == WriteBaseline::Overwrite {
            let handle = self
                .raw
                .open(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                    FileAttributes::empty(),
                )
                .await
                .map_err(|error| -> anyhow::Error {
                    if matches!(error, Error::Status(_)) {
                        error.into()
                    } else {
                        OutcomeUnknown.into()
                    }
                })?
                .handle;
            let result = self.fill(&handle, bytes).await;
            let close = self.raw.close(&handle).await;
            if result.is_err() || close.is_err() {
                return Err(OutcomeUnknown.into());
            }
            return Ok(DocumentWrite::Saved {
                version,
                mtime: None,
            });
        }

        let original = self
            .attrs(path)
            .await
            .context("cannot validate SFTP target; use Save As or explicit overwrite")?;
        let (target, attrs) = match (baseline, original) {
            (WriteBaseline::Version(_), None) => {
                return Ok(DocumentWrite::Conflict { mtime: None });
            }
            (WriteBaseline::Missing, Some(attrs)) => {
                return Ok(DocumentWrite::Conflict {
                    mtime: time(&attrs),
                });
            }
            (WriteBaseline::Version(_), Some(_)) if !self.replace => {
                return Err(unsupported(
                    "SFTP atomic replacement is unavailable; use Save As or explicit overwrite",
                ));
            }
            (WriteBaseline::Missing, None) if !self.create => {
                return Err(unsupported(
                    "SFTP exclusive publication is unavailable; use another Save As location or explicit overwrite",
                ));
            }
            (WriteBaseline::Version(_), Some(_)) => {
                let target = self.canonical(path).await?;
                let attrs = self
                    .attrs(&target)
                    .await?
                    .context("SFTP symlink target is unavailable")?;
                let mode = attrs.permissions.filter(|mode| mode & 0o170000 == 0o100000);
                if mode.is_none()
                    || attrs.uid.is_none()
                    || attrs.gid.is_none()
                    || mode.is_some_and(|mode| mode & 0o222 == 0)
                {
                    return Err(unsupported(
                        "SFTP cannot preserve file ownership or mode; use Save As or explicit overwrite",
                    ));
                }
                (target, Some(attrs))
            }
            (WriteBaseline::Missing, None) => (path.to_owned(), None),
            (WriteBaseline::Overwrite, _) => unreachable!(),
        };
        let parent = target.rsplit_once('/').map_or(".", |(parent, _)| parent);
        let temp = format!("{parent}/.lyrel-save-{}", Uuid::new_v4());
        let mut initial = FileAttributes::empty();
        initial.permissions = Some(0o600);
        let handle = self
            .raw
            .open(
                &temp,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                initial,
            )
            .await?
            .handle;
        let prepared = self.fill(&handle, bytes).await;
        let closed = self.raw.close(&handle).await;
        let result = async {
            prepared?;
            closed?;
            if let (WriteBaseline::Version(expected), Some(attrs)) = (baseline, attrs.as_ref()) {
                let stage = self.attrs(&temp).await?.context("SFTP lost the staged file")?;
                let mut preserved = FileAttributes::empty();
                if stage.uid != attrs.uid || stage.gid != attrs.gid {
                    preserved.uid = attrs.uid;
                    preserved.gid = attrs.gid;
                }
                preserved.permissions = attrs.permissions.map(|mode| mode & 0o7777);
                self.raw.setstat(&temp, preserved).await.context("SFTP cannot preserve ownership or mode; use Save As or explicit overwrite")?;
                let stage = self.attrs(&temp).await?.context("SFTP lost the staged file")?;
                if stage.uid != attrs.uid || stage.gid != attrs.gid || stage.permissions != attrs.permissions {
                    return Err(unsupported("SFTP did not preserve ownership and mode; use Save As or explicit overwrite"));
                }
                if self.canonical(path).await? != target || !self.version_matches(&target, expected).await
                    .context("cannot reread SFTP baseline; use Save As or explicit overwrite")? {
                    return Ok(DocumentWrite::Conflict { mtime: time(attrs) });
                }
                if let Err(error) = self.extension(POSIX_RENAME, &[&temp, &target]).await {
                    if error.downcast_ref::<Error>().is_some_and(|error| matches!(error, Error::Status(_))) {
                        return Err(error.context("SFTP server refused atomic replacement; use Save As or explicit overwrite"));
                    }
                    return Err(OutcomeUnknown.into());
                }
            } else if let Err(error) = self.extension(HARDLINK, &[&temp, &target]).await {
                if error.downcast_ref::<Error>().is_some_and(|error| matches!(error, Error::Status(_))) {
                    if let Some(attrs) = self.attrs(&target).await? {
                        return Ok(DocumentWrite::Conflict { mtime: time(&attrs) });
                    }
                    return Err(error.context("SFTP server refused exclusive publication"));
                }
                return Err(OutcomeUnknown.into());
            }
            Ok(DocumentWrite::Saved { version, mtime: None })
        }.await;
        let _ = self.raw.remove(&temp).await;
        result
    }
}

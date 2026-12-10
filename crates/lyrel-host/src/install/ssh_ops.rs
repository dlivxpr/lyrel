//! [`RemoteOps`] implementation backed directly by `russh::client::Handle` and
//! `russh_sftp::client::RawSftpSession` (zero dependency on the desktop shell
//! or daemon crates).

use std::sync::Arc;
use std::time::Duration;

use russh::ChannelMsg;
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::runtime::Handle as TokioHandle;

use super::{ExecOutput, RemoteOps, RemoteStat, windows_host};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const UPLOAD_CHUNK: usize = 32 * 1024;

/// Concrete SSH + SFTP [`RemoteOps`] over a `russh::client::Handle<H>`.
pub struct SshRemoteOps<H: russh::client::Handler + 'static> {
    handle: Arc<russh::client::Handle<H>>,
    runtime: TokioHandle,
    sftp: RawSftpSession,
}

impl<H: russh::client::Handler + 'static> SshRemoteOps<H> {
    pub fn open(
        handle: Arc<russh::client::Handle<H>>,
        runtime: TokioHandle,
    ) -> Result<Self, String> {
        let sftp = runtime.block_on(async {
            let channel = handle
                .channel_open_session()
                .await
                .map_err(|e| format!("open SFTP channel: {e}"))?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| format!("request SFTP subsystem: {e}"))?;
            let raw = RawSftpSession::new(channel.into_stream());
            raw.init()
                .await
                .map_err(|e| format!("init SFTP session: {e}"))?;
            Ok::<_, String>(raw)
        })?;
        Ok(Self {
            handle,
            runtime,
            sftp,
        })
    }

    async fn exec_cmd(&self, cmd: &str) -> Result<ExecOutput, String> {
        let mut channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("open SSH exec channel: {e}"))?;
        channel
            .exec(true, cmd)
            .await
            .map_err(|e| format!("SSH exec: {e}"))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut status = None;
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(ExecOutput {
            status,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

fn is_not_found(err: &SftpError) -> bool {
    matches!(err, SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

impl<H: russh::client::Handler + 'static> RemoteOps for SshRemoteOps<H> {
    fn home_dir(&self) -> Result<String, String> {
        self.runtime.block_on(async {
            let mut files = self
                .sftp
                .realpath(".")
                .await
                .map_err(|e| format!("SFTP realpath(.): {e}"))?
                .files;
            let path = files
                .pop()
                .map(|f| f.filename)
                .ok_or_else(|| "SFTP realpath(.) returned no path".to_string())?;
            if path.starts_with('/') {
                Ok(path)
            } else {
                Err(format!("remote home {path:?} is not absolute"))
            }
        })
    }

    fn run(&self, cmd: &str) -> Result<ExecOutput, String> {
        self.runtime.block_on(async {
            match tokio::time::timeout(COMMAND_TIMEOUT, self.exec_cmd(cmd)).await {
                Ok(result) => result,
                Err(_) => Err(format!(
                    "the remote did not finish `{}` within {COMMAND_TIMEOUT:?}",
                    windows_host::label(cmd)
                )),
            }
        })
    }

    fn spawn_detached(&self, cmd: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            match tokio::time::timeout(LAUNCH_TIMEOUT, self.exec_cmd(cmd)).await {
                Ok(Ok(out)) if out.success() => Ok(()),
                Ok(Ok(out)) => Err(format!(
                    "remote refused Next Runtime launch: {}",
                    out.failure_reason()
                )),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(format!(
                    "remote did not accept Next Runtime launch within {LAUNCH_TIMEOUT:?}"
                )),
            }
        })
    }

    fn stat(&self, path: &str) -> Result<Option<RemoteStat>, String> {
        self.runtime.block_on(async {
            match self.sftp.stat(path).await {
                Ok(attrs) => {
                    let perms = attrs.attrs.permissions.unwrap_or(0);
                    Ok(Some(RemoteStat {
                        size: attrs.attrs.size.unwrap_or(0),
                        mode: perms,
                        is_dir: (perms & 0o170000) == 0o040000,
                    }))
                }
                Err(e) if is_not_found(&e) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
    }

    fn mkdir(&self, path: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            match self.sftp.mkdir(path, FileAttributes::empty()).await {
                Ok(_) => Ok(()),
                Err(e) => match self.sftp.stat(path).await {
                    Ok(attrs) if (attrs.attrs.permissions.unwrap_or(0) & 0o170000) == 0o040000 => {
                        Ok(())
                    }
                    _ => Err(e.to_string()),
                },
            }
        })
    }

    fn chmod(&self, path: &str, mode: u32) -> Result<(), String> {
        self.runtime.block_on(async {
            let mut attrs = FileAttributes::empty();
            attrs.permissions = Some(mode);
            self.sftp
                .setstat(path, attrs)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn put(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.put_with_progress(path, bytes, &|_| {})
    }

    fn put_with_progress(
        &self,
        path: &str,
        bytes: &[u8],
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<(), String> {
        self.runtime.block_on(async {
            let handle = self
                .sftp
                .open(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                    FileAttributes::empty(),
                )
                .await
                .map_err(|e| e.to_string())?
                .handle;
            let mut offset = 0u64;
            for chunk in bytes.chunks(UPLOAD_CHUNK) {
                if let Err(e) = self.sftp.write(&handle, offset, chunk.to_vec()).await {
                    let _ = self.sftp.close(handle).await;
                    return Err(e.to_string());
                }
                offset += chunk.len() as u64;
                on_progress(offset);
            }
            self.sftp.close(handle).await.map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            self.sftp
                .rename(from, to)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn remove_file(&self, path: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            self.sftp.remove(path).await.map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>, String> {
        self.runtime.block_on(async {
            let handle = match self.sftp.opendir(path).await {
                Ok(h) => h.handle,
                Err(e) if is_not_found(&e) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            let mut names = Vec::new();
            loop {
                match self.sftp.readdir(&handle).await {
                    Ok(batch) => {
                        for entry in batch.files {
                            if entry.filename != "." && entry.filename != ".." {
                                names.push(entry.filename);
                            }
                        }
                    }
                    Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
                    Err(e) => {
                        let _ = self.sftp.close(handle).await;
                        return Err(e.to_string());
                    }
                }
            }
            let _ = self.sftp.close(handle).await;
            Ok(Some(names))
        })
    }
}

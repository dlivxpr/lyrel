//! Reconciles an unconfirmed document write before submitting another one.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, Mux};
use lyrel_wire::file::{Baseline, Host, Reply, Request, Target, Version};
use lyrel_wire::push::{CONTROL, Command as PushCommand};
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use uuid::Uuid;

use crate::dial;

#[derive(Clone, Copy)]
struct Pending {
    id: Uuid,
    baseline: Baseline,
    candidate: Version,
}

/// The desktop editor's handle for a host served by the current local Runtime.
pub struct FileWriter {
    state: PathBuf,
    host: Host,
    pending: Mutex<HashMap<String, Pending>>,
}

impl FileWriter {
    pub fn new(state: PathBuf, host: Host) -> Self {
        Self {
            state,
            host,
            pending: Mutex::default(),
        }
    }

    pub fn save(
        &self,
        path: String,
        mut baseline: Baseline,
        bytes: &[u8],
        best_effort: bool,
    ) -> Result<Reply> {
        let target = Target {
            host: self.host.clone(),
            path,
        };
        let candidate = Version::of(bytes);
        let mut pending = self.pending.lock().unwrap();
        if let Some(previous) = pending.get(&target.path).copied() {
            let reply = self.reconcile(&target, previous)?;
            if reply == Reply::Unresolved {
                return Ok(reply);
            }
            pending.remove(&target.path);
            match reply {
                Reply::Saved(version) if version == candidate => return Ok(Reply::Saved(version)),
                Reply::Saved(version) if baseline == previous.baseline => {
                    baseline = Baseline::Version(version);
                }
                Reply::Saved(_) | Reply::Conflict => return Ok(Reply::Conflict),
                Reply::Unchanged => {}
                _ => bail!("unexpected document reconciliation result"),
            }
        }
        if let Host::Bare(host) = &self.host
            && matches!(baseline, Baseline::Version(_))
        {
            if !best_effort {
                bail!(
                    "Best-effort SFTP saves are disabled for this host. Enable them, use Save As, or explicitly overwrite"
                );
            }
            self.request(Request::SetSftpPolicy {
                host: host.clone(),
                best_effort,
            })?;
        }
        let id = Uuid::new_v4();
        let mut wire = self.connect()?;
        let previous = Pending {
            id,
            baseline,
            candidate,
        };
        pending.insert(target.path.clone(), previous);
        let request = ClientRequest::File(Request::Save {
            id,
            target: target.clone(),
            baseline,
            bytes: bytes.to_vec(),
        });
        let response = wire
            .send(CONTROL, &PushCommand::Request(request))
            .map_err(anyhow::Error::from)
            .and_then(|()| super::Client::receive(&mut wire));
        let reply = match response {
            Ok(ClientResponse::File(Reply::Saved(version))) => {
                self.acknowledge(id).map(|()| Reply::Saved(version))
            }
            Ok(ClientResponse::File(Reply::Conflict)) => Ok(Reply::Conflict),
            Ok(ClientResponse::Error { code, message }) => {
                pending.remove(&target.path);
                bail!("{code}: {message}");
            }
            _ => self.reconcile(&target, previous),
        }?;
        if reply != Reply::Unresolved {
            pending.remove(&target.path);
        }
        Ok(reply)
    }

    fn connect(&self) -> Result<Mux> {
        dial(&Endpoint::push_runtime(&self.state)?)
    }

    fn request(&self, request: Request) -> Result<Reply> {
        let mut wire = self.connect()?;
        wire.send(CONTROL, &PushCommand::Request(ClientRequest::File(request)))?;
        match super::Client::receive(&mut wire)? {
            ClientResponse::File(reply) => Ok(reply),
            _ => bail!("unexpected document writer reply"),
        }
    }

    fn reconcile(&self, target: &Target, pending: Pending) -> Result<Reply> {
        let reply = self
            .request(Request::Reconcile {
                id: pending.id,
                target: target.clone(),
            })
            .context("The save confirmation is still unavailable. Reconnect before saving again")?;
        let reply = if reply == Reply::Unresolved {
            // The request may have ended before the writer could record it,
            // or after an acknowledgement retired it. Verify the actual file.
            match self.request(Request::Read(target.clone())) {
                Ok(Reply::Read { bytes: Some(bytes) }) => {
                    let observed = Version::of(&bytes);
                    if observed == pending.candidate {
                        Reply::Saved(observed)
                    } else if pending.baseline == Baseline::Version(observed) {
                        Reply::Unchanged
                    } else {
                        Reply::Conflict
                    }
                }
                Ok(Reply::Read { bytes: None }) if pending.baseline == Baseline::Missing => {
                    Reply::Unchanged
                }
                Ok(Reply::Read { bytes: None }) => Reply::Conflict,
                _ => Reply::Unresolved,
            }
        } else {
            reply
        };
        if reply != Reply::Unresolved {
            self.acknowledge(pending.id)?;
        }
        Ok(reply)
    }

    fn acknowledge(&self, id: Uuid) -> Result<()> {
        if self.request(Request::Acknowledge { id })? != Reply::Acknowledged {
            bail!("unexpected document acknowledgement");
        }
        Ok(())
    }
}

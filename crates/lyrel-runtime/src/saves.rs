use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_foundation::host::{DocumentVersion, DocumentWrite, WriteBaseline, local::LocalHost};
use lyrel_wire::file::{
    BEST_EFFORT, Baseline, Host, MAX_DOCUMENT, Reply, Request, Target, Version,
};
use lyrel_wire::terminal::{ClientResponse, SshHost};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Runtime, ssh, store};

const STORE: &str = "document-writer-v1.json";
const PENDING_LIMIT: usize = 1024;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Saves {
    policy: HashSet<String>,
    pending: HashMap<Uuid, Pending>,
    #[serde(skip)]
    active_streams: HashSet<Uuid>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    target: [u8; 32],
    baseline: Baseline,
    candidate: Version,
}

impl Saves {
    pub(crate) fn begin_stream(
        &mut self,
        root: &Path,
        id: Uuid,
        target: &Target,
        baseline: Baseline,
        candidate: Version,
    ) -> Result<()> {
        validate(target)?;
        let key = target_key(target)?;
        if self.pending.contains_key(&id) || self.pending.values().any(|entry| entry.target == key)
        {
            bail!("Reconcile the previous save before submitting a streamed write");
        }
        if self.pending.len() >= PENDING_LIMIT {
            bail!("Too many unresolved document saves");
        }
        self.pending.insert(
            id,
            Pending {
                target: key,
                baseline,
                candidate,
            },
        );
        if let Err(error) = store::write(root, STORE, self) {
            self.pending.remove(&id);
            return Err(error);
        }
        self.active_streams.insert(id);
        Ok(())
    }

    pub(crate) fn discard_stream(&mut self, root: &Path, id: Uuid) -> Result<()> {
        self.remove(root, id)
    }

    pub(crate) fn end_stream(&mut self, id: Uuid) {
        self.active_streams.remove(&id);
    }
}

impl Runtime {
    pub(crate) fn file(&self, request: Request) -> Result<ClientResponse> {
        let mut saves = self.saves.lock().unwrap();
        if self.transferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            bail!("The file writer moved to the current Runtime");
        }
        Ok(ClientResponse::File(saves.handle(&self.root, request)?))
    }
}

impl Saves {
    pub(crate) fn load(state: &Path) -> Result<Self> {
        Ok(store::read(state, STORE)?.unwrap_or_default())
    }

    fn handle(&mut self, state: &Path, request: Request) -> Result<Reply> {
        match request {
            Request::SetSftpPolicy { host, best_effort } => {
                let key = host_key(&host)?;
                let changed = if best_effort {
                    self.policy.insert(key.clone())
                } else {
                    self.policy.remove(&key)
                };
                if changed && let Err(error) = store::write(state, STORE, self) {
                    if !best_effort {
                        self.policy.insert(key);
                    } else {
                        self.policy.remove(&key);
                    }
                    return Err(error);
                }
                Ok(Reply::Policy {
                    best_effort,
                    disclosure: BEST_EFFORT.into(),
                })
            }
            Request::Read(target) => Ok(Reply::Read {
                bytes: read(&target)?,
            }),
            Request::Reconcile { id, target } => {
                let Some(pending) = self.pending.get(&id) else {
                    return Ok(Reply::Unresolved);
                };
                if pending.target != target_key(&target)? {
                    bail!("save operation belongs to a different document");
                }
                if self.active_streams.contains(&id) {
                    return Ok(Reply::Unresolved);
                }
                Ok(reconcile(pending, &target))
            }
            Request::ReconcileStream {
                id,
                target,
                baseline,
                candidate,
            } => {
                validate(&target)?;
                if target.host != Host::Runtime {
                    bail!("streamed saves require a Runtime document");
                }
                let expected = Pending {
                    target: target_key(&target)?,
                    baseline,
                    candidate,
                };
                if let Some(recorded) = self.pending.get(&id) {
                    if recorded.target != expected.target
                        || recorded.baseline != baseline
                        || recorded.candidate != candidate
                    {
                        bail!("save operation ID was reused with different contents");
                    }
                    if self.active_streams.contains(&id) {
                        return Ok(Reply::Unresolved);
                    }
                }
                Ok(reconcile(&expected, &target))
            }
            Request::Acknowledge { id } => {
                if self.active_streams.contains(&id) {
                    return Ok(Reply::Unresolved);
                }
                self.remove(state, id)?;
                Ok(Reply::Acknowledged)
            }
            Request::Save {
                id,
                target,
                baseline,
                bytes,
            } => {
                validate(&target)?;
                if bytes.len() > MAX_DOCUMENT {
                    bail!("document exceeds the {MAX_DOCUMENT}-byte save limit");
                }
                let key = target_key(&target)?;
                let candidate = Version::of(&bytes);
                if let Some(pending) = self.pending.get(&id) {
                    if pending.target != key
                        || pending.candidate != candidate
                        || pending.baseline != baseline
                    {
                        bail!("save operation ID was reused with different contents");
                    }
                    if self.active_streams.contains(&id) {
                        return Ok(Reply::Unresolved);
                    }
                    return Ok(reconcile(pending, &target));
                }
                if self.pending.values().any(|pending| pending.target == key) {
                    bail!(
                        "Reconcile the previous save of this document before submitting another write"
                    );
                }
                if let Host::Bare(host) = &target.host
                    && matches!(baseline, Baseline::Version(_))
                    && !self.policy.contains(&host_key(host)?)
                {
                    bail!(
                        "Best-effort SFTP saves are disabled for this host. Enable them, use Save As, or explicitly overwrite"
                    );
                }
                if self.pending.len() >= PENDING_LIMIT {
                    bail!(
                        "Too many unresolved document saves. Reconcile outstanding saves before writing"
                    );
                }
                self.pending.insert(
                    id,
                    Pending {
                        target: key,
                        baseline,
                        candidate,
                    },
                );
                if let Err(error) = store::write(state, STORE, self) {
                    self.pending.remove(&id);
                    return Err(error);
                }
                let outcome = write(&target, &bytes, baseline);
                match outcome {
                    Ok(DocumentWrite::Saved { .. }) => Ok(Reply::Saved(candidate)),
                    Ok(DocumentWrite::Conflict { .. }) => {
                        self.remove(state, id)?;
                        Ok(Reply::Conflict)
                    }
                    Err(error)
                        if matches!(target.host, Host::Runtime)
                            || error.is::<lyrel_sftp::OutcomeUnknown>() =>
                    {
                        Ok(Reply::Unresolved)
                    }
                    Err(error) => {
                        self.remove(state, id)?;
                        Err(error)
                    }
                }
            }
        }
    }

    fn remove(&mut self, state: &Path, id: Uuid) -> Result<()> {
        if let Some(receipt) = self.pending.remove(&id)
            && let Err(error) = store::write(state, STORE, self)
        {
            self.pending.insert(id, receipt);
            return Err(error);
        }
        Ok(())
    }
}

fn validate(target: &Target) -> Result<()> {
    if target.path.is_empty()
        || target.path.contains('\0')
        || matches!(target.host, Host::Runtime) && !Path::new(&target.path).is_absolute()
    {
        bail!("document needs a valid path on its host");
    }
    Ok(())
}

fn host_key(host: &SshHost) -> Result<String> {
    Ok(serde_json::to_string(&(&host.host, host.port, &host.user))?)
}

fn target_key(target: &Target) -> Result<[u8; 32]> {
    let host = match &target.host {
        Host::Runtime => None,
        Host::Bare(host) => Some(host_key(host)?),
    };
    Ok(Sha256::digest(serde_json::to_vec(&(host, &target.path))?).into())
}

fn reconcile(pending: &Pending, target: &Target) -> Reply {
    let observed = match target.host {
        Host::Runtime => crate::streamed_save::observed_version(Path::new(&target.path)),
        Host::Bare(_) => read(target).map(|observed| observed.as_deref().map(Version::of)),
    };
    match observed {
        Ok(Some(version)) if version == pending.candidate => Reply::Saved(version),
        Ok(None) if pending.baseline == Baseline::Missing => Reply::Unchanged,
        Ok(Some(observed)) if pending.baseline == Baseline::Version(observed) => Reply::Unchanged,
        Ok(_) => Reply::Conflict,
        Err(_) => Reply::Unresolved,
    }
}

async fn open_sftp(connection: &russh::client::Handle<ssh::Verify>) -> Result<lyrel_sftp::Session> {
    let mut channel = connection.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    ssh::accepted(&mut channel, "SFTP subsystem").await?;
    lyrel_sftp::Session::open(channel.into_stream()).await
}

fn read(target: &Target) -> Result<Option<Vec<u8>>> {
    validate(target)?;
    match &target.host {
        Host::Runtime => {
            match LocalHost::new().read_file(Path::new(&target.path), MAX_DOCUMENT as u64) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            }
        }
        Host::Bare(host) => ssh::reactor()?.block_on(async {
            let connection = ssh::connect(host.clone()).await?;
            let sftp = open_sftp(&connection).await?;
            sftp.read(&target.path, MAX_DOCUMENT as u64).await
        }),
    }
}

fn write(target: &Target, bytes: &[u8], baseline: Baseline) -> Result<DocumentWrite> {
    let baseline = match baseline {
        Baseline::Missing => WriteBaseline::Missing,
        Baseline::Overwrite => WriteBaseline::Overwrite,
        Baseline::Version(version) => {
            WriteBaseline::Version(DocumentVersion::from_digest(version.len, version.sha256))
        }
    };
    match &target.host {
        Host::Runtime => LocalHost::new()
            .write_document(Path::new(&target.path), bytes, baseline)
            .map_err(|error| error.into()),
        Host::Bare(host) => ssh::reactor()?
            .block_on(async {
                let connection = ssh::connect(host.clone()).await?;
                let sftp = open_sftp(&connection).await?;
                match tokio::time::timeout(
                    Duration::from_secs(30),
                    sftp.write(&target.path, bytes, baseline),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(lyrel_sftp::OutcomeUnknown.into()),
                }
            })
            .context("SFTP save failed"),
    }
}

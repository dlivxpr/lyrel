use std::collections::HashMap;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, bail};
use gpui_kit::{App, Entity, Global, WeakEntity, Window, WindowId};
use lyrel_core::host::{DocumentVersion, DocumentWrite, HostId, WriteBaseline};
use lyrel_wire::file::{Baseline, Host, Reply, Request, Target, Version};
use lyrel_wire::push::MAX_STREAMED_FILE;
use lyrel_workbench_editor::code_editor::DocumentWriter;
use smol::channel::{Receiver, Sender, bounded};
use uuid::Uuid;

use super::{Command, NextTerminal, Route};

pub(super) struct Save {
    pub(super) id: Uuid,
    pub(super) target: Target,
    pub(super) baseline: Baseline,
    pub(super) candidate: Version,
    pub(super) source: Box<dyn Read + Send>,
    pub(super) done: Sender<SaveOutcome>,
}

impl Save {
    pub(super) fn submit(
        commands: &Sender<Command>,
        id: Uuid,
        target: Target,
        baseline: Baseline,
        candidate: Version,
        source: impl Read + Send + 'static,
    ) -> Result<Receiver<SaveOutcome>> {
        let (done, outcome) = bounded(1);
        commands
            .try_send(Command::Save(Self {
                id,
                target,
                baseline,
                candidate,
                source: Box::new(source),
                done,
            }))
            .map_err(|_| anyhow::anyhow!("The managed terminal is unavailable or busy"))?;
        Ok(outcome)
    }

    pub(super) fn reject(self, message: &str) {
        let _ = self.done.try_send(SaveOutcome::Rejected(message.into()));
    }
}

pub(super) struct SaveReceipt {
    pub(super) reply: Reply,
    #[cfg(feature = "test-support")]
    pub(super) peak_in_flight: usize,
}

pub(super) enum SaveOutcome {
    Finished(SaveReceipt),
    Rejected(String),
    Unconfirmed(anyhow::Error),
}

#[derive(Clone, Copy)]
struct Pending {
    id: Uuid,
    baseline: Baseline,
    candidate: Version,
}

type PendingSaves = Arc<Mutex<HashMap<String, Pending>>>;

#[derive(Default)]
struct DocumentRoutes {
    endpoints: HashMap<(WindowId, HostId), Vec<WeakEntity<NextTerminal>>>,
    // The operation ID outlives either attachment if a window closes or reconnects.
    pending: HashMap<HostId, PendingSaves>,
}

impl Global for DocumentRoutes {}

pub(in crate::ui) fn register_document_route(
    host: HostId,
    view: &Entity<NextTerminal>,
    window: &Window,
    cx: &mut App,
) {
    let route = &view.read(cx).route;
    #[cfg(feature = "test-support")]
    let fixture = matches!(route, Route::Fixture { .. });
    #[cfg(not(feature = "test-support"))]
    let fixture = false;
    if !matches!(route, Route::Managed { .. }) && !fixture {
        return;
    }
    let key = (window.window_handle().window_id(), host);
    let weak = view.downgrade();
    cx.default_global::<DocumentRoutes>()
        .endpoints
        .entry(key)
        .or_default()
        .push(weak);
    let id = view.entity_id();
    view.update(cx, |_, cx| {
        cx.on_release(move |_, cx| {
            let routes = cx.default_global::<DocumentRoutes>();
            if let Some(endpoints) = routes.endpoints.get_mut(&key) {
                endpoints.retain(|view| view.entity_id() != id);
                if endpoints.is_empty() {
                    routes.endpoints.remove(&key);
                }
            }
        })
        .detach();
    });
    cx.default_global::<DocumentRoutes>()
        .pending
        .entry(host)
        .or_default();
}

pub(in crate::ui) fn document_writer(
    host: HostId,
    window: &Window,
    cx: &App,
) -> Option<DocumentWriter> {
    let routes = cx.try_global::<DocumentRoutes>()?;
    let pending = routes.pending.get(&host)?.clone();
    let commands = routes
        .endpoints
        .get(&(window.window_handle().window_id(), host))
        .into_iter()
        .flatten()
        .filter_map(WeakEntity::upgrade)
        .map(|view| {
            let view = view.read(cx);
            (
                (
                    view.connected,
                    view.focus.is_focused(window),
                    view.controller(),
                ),
                view.commands.clone(),
            )
        })
        .max_by_key(|(priority, _)| *priority)
        .map(|(_, sender)| sender);
    Some(Arc::new(move |host, path, bytes, baseline| {
        let Some(commands) = &commands else {
            // An unconfirmed write must be reconciled before another transport
            // can replace the same file. Other files retain normal Host writes.
            let key = path.to_string_lossy();
            let pending = pending.lock().unwrap();
            if pending.contains_key(key.as_ref()) {
                return Err(io::Error::other(
                    "Reconnect the managed terminal to confirm the previous save",
                ));
            }
            return host.write_document(path, &bytes, baseline);
        };
        write_document(commands, &pending, path, bytes, baseline).map_err(io::Error::other)
    }))
}

fn file_request(commands: &Sender<Command>, request: Request) -> Result<Reply> {
    let (done, outcome) = bounded(1);
    commands
        .try_send(Command::FileRequest { request, done })
        .map_err(|_| anyhow::anyhow!("The managed terminal is unavailable or busy"))?;
    outcome
        .recv_blocking()
        .context("The managed terminal disconnected")?
}

fn acknowledge(commands: &Sender<Command>, id: Uuid) -> Result<()> {
    if file_request(commands, Request::Acknowledge { id })? != Reply::Acknowledged {
        bail!("The Runtime did not acknowledge the save receipt");
    }
    Ok(())
}

fn write_document(
    commands: &Sender<Command>,
    pending: &PendingSaves,
    path: &Path,
    bytes: Vec<u8>,
    baseline: WriteBaseline,
) -> Result<DocumentWrite> {
    if bytes.len() > MAX_STREAMED_FILE {
        bail!("The document exceeds the managed file save limit");
    }
    let path = path
        .to_str()
        .context("The managed document path is not UTF-8")?;
    let target = Target {
        host: Host::Runtime,
        path: path.into(),
    };
    let candidate = Version::of(&bytes);
    let mut baseline = match baseline {
        WriteBaseline::Version(version) => Baseline::Version(Version {
            len: version.byte_len(),
            sha256: version.sha256(),
        }),
        WriteBaseline::Missing => Baseline::Missing,
        WriteBaseline::Overwrite => Baseline::Overwrite,
    };
    let mut pending = pending.lock().unwrap();
    if let Some(previous) = pending.get(path).copied() {
        let reply = file_request(
            commands,
            Request::ReconcileStream {
                id: previous.id,
                target: target.clone(),
                baseline: previous.baseline,
                candidate: previous.candidate,
            },
        )?;
        if reply == Reply::Unresolved {
            bail!("The previous save has not been confirmed. Reconnect and try again");
        }
        acknowledge(commands, previous.id)?;
        pending.remove(path);
        match reply {
            Reply::Saved(version) if version == candidate => return Ok(saved(version)),
            Reply::Saved(version) if baseline == previous.baseline => {
                baseline = Baseline::Version(version);
            }
            Reply::Saved(_) | Reply::Conflict => return Ok(conflict()),
            Reply::Unchanged => {}
            _ => bail!("The Runtime returned an unexpected reconciliation result"),
        }
    }
    let id = Uuid::new_v4();
    let outcome = Save::submit(
        commands,
        id,
        target,
        baseline,
        candidate,
        Cursor::new(bytes),
    )?;
    pending.insert(
        path.into(),
        Pending {
            id,
            baseline,
            candidate,
        },
    );
    match outcome
        .recv_blocking()
        .context("The save confirmation was lost")?
    {
        SaveOutcome::Finished(receipt) => match receipt.reply {
            Reply::Saved(version) if version == candidate => {
                if acknowledge(commands, id).is_ok() {
                    pending.remove(path);
                }
                Ok(saved(version))
            }
            Reply::Conflict => {
                pending.remove(path);
                Ok(conflict())
            }
            _ => bail!("The Runtime returned an unexpected streamed save receipt"),
        },
        SaveOutcome::Rejected(error) => {
            pending.remove(path);
            bail!("{error}");
        }
        SaveOutcome::Unconfirmed(error) => Err(error),
    }
}

fn saved(version: Version) -> DocumentWrite {
    DocumentWrite::Saved {
        version: DocumentVersion::from_digest(version.len, version.sha256),
        mtime: None,
    }
}

fn conflict() -> DocumentWrite {
    DocumentWrite::Conflict { mtime: None }
}

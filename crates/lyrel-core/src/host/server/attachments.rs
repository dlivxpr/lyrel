//! Connection identity and the single attachment/GUI handover authority.
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::core::machine::{self, Attachment, MachineStore};
use crate::daemon::control::{
    ControlEvent, ControlHello, ControlServerMsg, LinkShutdown, WorkspaceId,
};

use super::output::Sink;

#[derive(Default)]
pub struct AttachRegistry {
    live: Mutex<Vec<Live>>,
    guis: Mutex<Vec<GuiLive>>,
    /// Control links that consume agent preview requests (#393). Separate
    /// from `guis`: the desktop's remote link wants previews but must not
    /// make a remote `GuiOpen` believe this machine runs a GUI.
    previews: Mutex<Vec<PreviewLive>>,
    handover: Mutex<()>,
}

struct Live {
    workspace: String,
    conn: u64,
    token: String,
    hostname: String,
    sink: Arc<Sink>,
    shutdown: Arc<dyn LinkShutdown>,
    dedicated: bool,
}

struct Evicted {
    hostname: String,
    sink: Arc<Sink>,
    shutdown: Arc<dyn LinkShutdown>,
    dedicated: bool,
}

struct GuiLive {
    conn: u64,
    sink: Arc<Sink>,
}

struct PreviewLive {
    conn: u64,
    html: bool,
}

impl AttachRegistry {
    fn handover(&self) -> std::sync::MutexGuard<'_, ()> {
        self.handover.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn holder(&self, workspace: &str) -> Option<(String, String)> {
        self.locked()
            .iter()
            .find(|l| l.workspace == workspace)
            .map(|l| (l.token.clone(), l.hostname.clone()))
    }

    pub fn len(&self) -> usize {
        self.locked().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn register_gui(&self, conn: u64, sink: Arc<Sink>) {
        let mut guis = self.guis.lock().unwrap_or_else(|e| e.into_inner());
        guis.retain(|gui| gui.conn != conn);
        guis.push(GuiLive { conn, sink });
    }

    fn unregister_gui(&self, conn: u64) {
        self.guis
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|gui| gui.conn != conn);
    }

    fn register_preview(&self, conn: u64, html: bool) {
        let mut previews = self.previews.lock().unwrap_or_else(|e| e.into_inner());
        previews.retain(|preview| preview.conn != conn);
        previews.push(PreviewLive { conn, html });
    }

    fn unregister_preview(&self, conn: u64) {
        self.previews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|preview| preview.conn != conn);
    }

    /// Hands one agent-requested preview to the one control link that both
    /// holds the owning workspace and said it consumes previews (#393). The
    /// workspace's current `Live.conn` is the authority: an unclaimed
    /// workspace, or one held by a link that never negotiated `preview`,
    /// has no target and receives nothing. Never broadcast the URL or the
    /// screenshot directory to unrelated GUIs.
    fn preview_open(
        &self,
        workspace: &str,
        pane: u64,
        url: &str,
        file: Option<&str>,
        scratch: &str,
    ) -> bool {
        let Some((conn, sink)) = self
            .locked()
            .iter()
            .find(|live| live.workspace == workspace)
            .map(|live| (live.conn, Arc::clone(&live.sink)))
        else {
            return false;
        };
        let preview_caps = self
            .previews
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|preview| preview.conn == conn)
            .map(|preview| preview.html);
        let Some(accepts_html) = preview_caps else {
            return false;
        };
        if file.is_some() && !accepts_html {
            return false;
        }
        let event = ControlServerMsg::Event(ControlEvent::PreviewOpen {
            workspace: workspace.to_string(),
            pane,
            url: url.to_string(),
            scratch: scratch.to_string(),
            file: file.map(str::to_string),
        });
        if sink.send_sync(&event).is_ok() {
            true
        } else {
            self.unregister_preview(conn);
            false
        }
    }

    fn open_gui(
        &self,
        path: Option<String>,
        workspace: Option<WorkspaceId>,
        machine: Option<String>,
    ) -> bool {
        // The newest GUI connection belongs to the most recently started app
        // process. Window recency is resolved inside that process, where GPUI
        // owns the authoritative focus state.
        loop {
            let target = self
                .guis
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last()
                .map(|gui| (gui.conn, Arc::clone(&gui.sink)));
            let Some((conn, sink)) = target else {
                return false;
            };
            let event = ControlServerMsg::Event(ControlEvent::GuiOpen {
                path: path.clone(),
                workspace,
                machine: machine.clone(),
            });
            if sink.send_sync(&event).is_ok() {
                return true;
            }
            self.unregister_gui(conn);
        }
    }

    fn claim(
        &self,
        workspace: &str,
        conn: u64,
        holder: &Holder,
        dedicated: bool,
    ) -> Option<Evicted> {
        let mut live = self.locked();
        let evicted = match live.iter().position(|l| l.workspace == workspace) {
            Some(i) if live[i].conn == conn => {
                live[i].token = holder.token.clone();
                None
            }
            Some(i) => {
                let old = live.remove(i);
                Some(Evicted {
                    hostname: old.hostname,
                    sink: old.sink,
                    shutdown: old.shutdown,
                    dedicated: old.dedicated,
                })
            }
            None => None,
        };
        if !live.iter().any(|l| l.workspace == workspace) {
            live.push(Live {
                workspace: workspace.to_string(),
                conn,
                token: holder.token.clone(),
                hostname: holder.hostname.clone(),
                sink: Arc::clone(&holder.sink),
                shutdown: Arc::clone(&holder.shutdown),
                dedicated,
            });
        }
        evicted
    }

    fn forget_workspace(&self, workspace: &str) {
        self.locked().retain(|l| l.workspace != workspace);
    }

    fn release(&self, workspace: &str, conn: u64) -> bool {
        let mut live = self.locked();
        let before = live.len();
        live.retain(|l| !(l.workspace == workspace && l.conn == conn));
        live.len() != before
    }

    fn release_conn(&self, conn: u64) -> Vec<String> {
        let mut live = self.locked();
        let mut released = Vec::new();
        live.retain(|l| {
            if l.conn == conn {
                released.push(l.workspace.clone());
                false
            } else {
                true
            }
        });
        released
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, Vec<Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Holder {
    token: String,
    hostname: String,
    sink: Arc<Sink>,
    shutdown: Arc<dyn LinkShutdown>,
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

/// One negotiated peer identity, shared by handshake attachment and requests.
/// No request can mutate either attachment table outside the handover policy.
pub(super) struct ConnectionIdentity {
    id: u64,
    holder: Holder,
    registry: Arc<AttachRegistry>,
}

impl ConnectionIdentity {
    pub(super) fn new(
        hello: &ControlHello,
        sink: &Arc<Sink>,
        shutdown: &Arc<dyn LinkShutdown>,
        registry: Arc<AttachRegistry>,
    ) -> Self {
        Self {
            id: NEXT_CONN.fetch_add(1, Ordering::Relaxed),
            holder: Holder {
                token: hello.client_token.clone(),
                hostname: hello.client_hostname.clone(),
                sink: Arc::clone(sink),
                shutdown: Arc::clone(shutdown),
            },
            registry,
        }
    }

    pub(super) fn register_gui(&self) {
        self.registry
            .register_gui(self.id, Arc::clone(&self.holder.sink));
    }

    pub(super) fn unregister_gui(&self) {
        self.registry.unregister_gui(self.id);
    }

    pub(super) fn register_preview(&self, html: bool) {
        self.registry.register_preview(self.id, html);
    }

    pub(super) fn unregister_preview(&self) {
        self.registry.unregister_preview(self.id);
    }

    pub(super) fn preview_open(
        &self,
        workspace: &str,
        pane: u64,
        url: &str,
        file: Option<&str>,
        scratch: &str,
    ) -> bool {
        self.registry
            .preview_open(workspace, pane, url, file, scratch)
    }

    pub(super) fn open_gui(
        &self,
        path: Option<String>,
        workspace: Option<WorkspaceId>,
        machine: Option<String>,
    ) -> bool {
        self.registry.open_gui(path, workspace, machine)
    }

    pub(super) fn attach(
        &self,
        machine: Option<&MachineStore>,
        workspace: &str,
        dedicated: bool,
    ) -> io::Result<Option<String>> {
        if machine.is_none() {
            return Err(io::Error::other(
                "this server does not serve the machine tree",
            ));
        }
        let tree_id: Option<crate::core::session::WorkspaceId> = workspace.parse().ok();
        let (displaced, evicted) = {
            let _handover = self.registry.handover();
            let attachment =
                Attachment::new(self.holder.token.clone(), self.holder.hostname.clone());
            let displaced = match (machine, tree_id) {
                (Some(machine), Some(id)) => machine.attach(id, attachment),
                _ => None,
            };
            let evicted = self
                .registry
                .claim(workspace, self.id, &self.holder, dedicated);
            (displaced, evicted)
        };

        if let Some(evicted) = evicted {
            log::info!(
                "workspace {workspace} taken over by {} from {}",
                self.holder.hostname,
                evicted.hostname
            );
            let notice = ControlEvent::Preempted {
                workspace: workspace.to_string(),
                by: self.holder.hostname.clone(),
            };
            if let Err(e) = evicted.sink.send_sync(&ControlServerMsg::Event(notice)) {
                log::debug!("could not tell the displaced session about {workspace}: {e}");
            }
            if evicted.dedicated {
                let _ = evicted.shutdown.shutdown_link();
            }
        }

        Ok(displaced
            .filter(|a| a.token != self.holder.token)
            .map(|a| a.hostname))
    }

    pub(super) fn detach(
        &self,
        machine: Option<&MachineStore>,
        workspace: &str,
    ) -> io::Result<bool> {
        if machine.is_none() {
            return Err(io::Error::other(
                "this server does not serve the machine tree",
            ));
        }
        let _handover = self.registry.handover();
        let released = self.registry.release(workspace, self.id);
        let forgotten = match (machine, workspace.parse().ok()) {
            (Some(machine), Some(id)) => machine.detach(id, &self.holder.token),
            _ => false,
        };
        Ok(released || forgotten)
    }

    pub(super) fn remove_workspace(
        &self,
        machine: &MachineStore,
        workspace: WorkspaceId,
        origin: Option<machine::SubscriberId>,
    ) -> io::Result<Vec<u64>> {
        let _handover = self.registry.handover();
        let panes = machine.workspace_delete(workspace, origin)?;
        self.registry.forget_workspace(&workspace.to_string());
        Ok(panes)
    }

    pub(super) fn release_all(&self, machine: Option<&MachineStore>) {
        let _handover = self.registry.handover();
        let released = self.registry.release_conn(self.id);
        for workspace in released {
            if let (Some(machine), Some(id)) = (machine, workspace.parse().ok()) {
                machine.detach(id, &self.holder.token);
            }
        }
    }
}

#[cfg(test)]
mod gui_registry_tests {
    use super::*;
    use std::io::{Cursor, Write};

    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn gui_open_is_delivered_only_while_a_gui_is_registered() {
        let registry = AttachRegistry::default();
        assert!(!registry.open_gui(Some("/work".into()), None, None));

        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Sink::new(SharedWriter(Arc::clone(&bytes))));
        registry.register_gui(7, sink);
        assert!(registry.open_gui(Some("/work".into()), None, None));

        let frame = bytes.lock().unwrap().clone();
        assert_eq!(
            ControlServerMsg::read(&mut Cursor::new(frame)).unwrap(),
            ControlServerMsg::Event(ControlEvent::GuiOpen {
                path: Some("/work".into()),
                workspace: None,
                machine: None,
            })
        );

        registry.unregister_gui(7);
        assert!(!registry.open_gui(None, None, None));
    }

    struct NoShutdown;

    impl LinkShutdown for NoShutdown {
        fn shutdown_link(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn holder(sink: Arc<Sink>) -> Holder {
        Holder {
            token: "token".into(),
            hostname: "desktop".into(),
            sink,
            shutdown: Arc::new(NoShutdown),
        }
    }

    #[test]
    fn previews_reach_only_the_preview_consumer_holding_the_workspace() {
        let registry = AttachRegistry::default();
        let preview_bytes = Arc::new(Mutex::new(Vec::new()));
        let bystander_bytes = Arc::new(Mutex::new(Vec::<u8>::new()));
        let plain_bytes = Arc::new(Mutex::new(Vec::new()));
        let preview_sink = Arc::new(Sink::new(SharedWriter(Arc::clone(&preview_bytes))));
        let plain_sink = Arc::new(Sink::new(SharedWriter(Arc::clone(&plain_bytes))));
        registry.register_preview(7, true);
        registry.register_preview(9, true);
        registry.register_gui(8, Arc::clone(&plain_sink));

        let workspace = WorkspaceId::new();
        let open = |registry: &AttachRegistry| {
            registry.preview_open(
                &workspace.to_string(),
                42,
                "http://localhost:5173",
                None,
                "/tmp/lyrel/previews",
            )
        };

        assert!(!open(&registry), "an unclaimed workspace has no target");
        assert!(
            preview_bytes.lock().unwrap().is_empty(),
            "nothing is broadcast before a holder exists"
        );

        // A link that holds the workspace without negotiating preview is not
        // a target, and neither is a preview consumer elsewhere.
        registry.claim(&workspace.to_string(), 8, &holder(plain_sink), false);
        assert!(!open(&registry), "held by a non-consumer");
        assert!(
            bystander_bytes.lock().unwrap().is_empty(),
            "another workspace's consumer never sees the URL or scratch path"
        );

        // The preview consumer claims the workspace: the event goes to that
        // exact holder and nowhere else.
        registry.claim(
            &workspace.to_string(),
            7,
            &holder(Arc::clone(&preview_sink)),
            false,
        );
        assert!(open(&registry), "the consuming holder is the target");
        let frame = preview_bytes.lock().unwrap().clone();
        assert_eq!(
            ControlServerMsg::read(&mut Cursor::new(frame)).unwrap(),
            ControlServerMsg::Event(ControlEvent::PreviewOpen {
                workspace: workspace.to_string(),
                pane: 42,
                url: "http://localhost:5173".into(),
                scratch: "/tmp/lyrel/previews".into(),
                file: None,
            })
        );
        assert!(
            bystander_bytes.lock().unwrap().is_empty(),
            "a preview consumer that does not hold the workspace gets nothing"
        );

        // A preview consumer without `preview_html` receives URL previews
        // but refuses HTML file previews.
        registry.register_preview(7, false);
        assert!(
            open(&registry),
            "URL previews still reach legacy preview links"
        );
        assert!(
            !registry.preview_open(
                &workspace.to_string(),
                42,
                "",
                Some("/workspace/index.html"),
                "/tmp/lyrel/previews",
            ),
            "HTML file previews require preview_html == true"
        );

        registry.unregister_preview(7);
        assert!(
            !open(&registry),
            "a holder without preview registration has no target"
        );
        assert!(
            registry.open_gui(None, None, None),
            "GUI registration is separate"
        );
    }

    #[test]
    fn gui_open_carries_the_workspace_the_caller_named() {
        let registry = AttachRegistry::default();
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Sink::new(SharedWriter(Arc::clone(&bytes))));
        registry.register_gui(7, sink);

        let made = WorkspaceId::new();
        assert!(registry.open_gui(None, Some(made), None));

        let frame = bytes.lock().unwrap().clone();
        assert_eq!(
            ControlServerMsg::read(&mut Cursor::new(frame)).unwrap(),
            ControlServerMsg::Event(ControlEvent::GuiOpen {
                path: None,
                workspace: Some(made),
                machine: None,
            }),
            "the GUI has to be told which workspace, not left to guess a window"
        );
    }

    #[test]
    fn gui_open_carries_remote_machine_and_workspace_to_local_gui() {
        let registry = AttachRegistry::default();
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Sink::new(SharedWriter(Arc::clone(&bytes))));
        registry.register_gui(7, sink);

        let remote_ws = WorkspaceId::new();
        assert!(registry.open_gui(None, Some(remote_ws), Some("me@build-box:22".into())));

        let frame = bytes.lock().unwrap().clone();
        assert_eq!(
            ControlServerMsg::read(&mut Cursor::new(frame)).unwrap(),
            ControlServerMsg::Event(ControlEvent::GuiOpen {
                path: None,
                workspace: Some(remote_ws),
                machine: Some("me@build-box:22".into()),
            }),
        );
    }
}

#[cfg(all(test, unix))]
mod tests;

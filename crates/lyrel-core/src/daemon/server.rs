use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::core::machine::MachineStore;
use crate::daemon::pane::DaemonPane;
use crate::daemon::pane::subscriptions::capacity::GraphicsCapacityLease;
use crate::daemon::protocol::{ClientMsg, DaemonMsg, DaemonVersion, RemoteKind};
use crate::daemon::ssh::SshConnection;
use crate::daemon::transport::{self, Stream};

#[path = "graphics_session.rs"]
mod graphics_session;

const ATTACH_TICKET_TTL: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_ATTACH_TICKETS: usize = 1024;

struct IssuedAttachTicket {
    pane_id: u64,
    issued_at: std::time::Instant,
}

struct Registry {
    panes: Mutex<HashMap<u64, Arc<DaemonPane>>>,
    reopen_successors: Mutex<HashMap<u64, u64>>,
    tickets: Mutex<HashMap<String, IssuedAttachTicket>>,
    next_id: AtomicU64,
}

impl Registry {
    fn new() -> Self {
        Self {
            panes: Mutex::new(HashMap::new()),
            reopen_successors: Mutex::new(HashMap::new()),
            tickets: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }

    fn issue_attach_tickets(
        &self,
        pane_ids: &[u64],
    ) -> Vec<crate::daemon::control::PaneAttachTicket> {
        let now = std::time::Instant::now();
        let mut tickets = self.tickets.lock().unwrap();
        tickets
            .retain(|_, entry| now.saturating_duration_since(entry.issued_at) < ATTACH_TICKET_TTL);
        let mut out = Vec::with_capacity(pane_ids.len());
        for &pane_id in pane_ids {
            if let Some(pane) = self.get(pane_id) {
                let (current_seq, oldest_seq, has_controller, size) = pane.attach_ticket_info();
                if tickets.len() >= MAX_ATTACH_TICKETS {
                    // Evict oldest entry to keep store strictly bounded.
                    if let Some(oldest_key) = tickets
                        .iter()
                        .min_by_key(|(_, entry)| entry.issued_at)
                        .map(|(k, _)| k.clone())
                    {
                        tickets.remove(&oldest_key);
                    }
                }
                let token = uuid::Uuid::new_v4().to_string();
                tickets.insert(
                    token.clone(),
                    IssuedAttachTicket {
                        pane_id,
                        issued_at: now,
                    },
                );
                out.push(crate::daemon::control::PaneAttachTicket {
                    pane_id,
                    ticket: Some(token),
                    current_seq,
                    oldest_seq,
                    has_controller,
                    size: Some(size),
                });
            } else {
                out.push(crate::daemon::control::PaneAttachTicket {
                    pane_id,
                    ticket: None,
                    current_seq: 0,
                    oldest_seq: 0,
                    has_controller: false,
                    size: None,
                });
            }
        }
        out
    }

    fn redeem_attach_ticket(&self, token: &str, pane_id: u64) -> bool {
        let now = std::time::Instant::now();
        let mut tickets = self.tickets.lock().unwrap();
        tickets
            .retain(|_, entry| now.saturating_duration_since(entry.issued_at) < ATTACH_TICKET_TTL);
        match tickets.get(token) {
            Some(entry) if entry.pane_id == pane_id => {
                tickets.remove(token);
                true
            }
            _ => false,
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Resume naming panes where the previous image left off.
    ///
    /// Reusing a number would be worse than skipping one: a client that
    /// reconnects after a handoff is still holding the old ids, and an `Attach`
    /// for one of them has to find the pane it means or nothing at all.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn claim_ids_past(&self, next: u64) {
        self.next_id.fetch_max(next, Ordering::Relaxed);
    }

    fn seed_ids_past(&self, machine: &crate::core::machine::Machine) {
        let max = machine
            .panes
            .iter()
            .map(|p| p.id)
            .chain(
                machine
                    .workspaces
                    .iter()
                    .flat_map(|w| w.tabs.iter())
                    .flat_map(|t| t.root.pane_ids()),
            )
            .max()
            .unwrap_or(0);
        let next = max.saturating_add(1);
        let before = self.next_id.fetch_max(next, Ordering::Relaxed);
        if next > before {
            log::info!("pane ids start at {next} (the tree names panes up to {max})");
        }
    }

    fn insert(&self, pane: Arc<DaemonPane>) {
        self.panes.lock().unwrap().insert(pane.id, pane);
    }

    fn get(&self, id: u64) -> Option<Arc<DaemonPane>> {
        self.panes.lock().unwrap().get(&id).cloned()
    }

    fn spawn_successor(
        &self,
        predecessor: Option<u64>,
        reopen_retry_only: bool,
        spawn: impl FnOnce() -> anyhow::Result<Arc<DaemonPane>>,
    ) -> anyhow::Result<(Arc<DaemonPane>, bool)> {
        if let Some(predecessor) = predecessor {
            // Serialize creation and publication so dropping Spawned cannot
            // separate a live pane from its predecessor. Never hold this lock
            // across a client round trip.
            let mut successors = self.reopen_successors.lock().unwrap();
            if pending_reopen_predecessor(predecessor) {
                if let Some(pane) = successors.get(&predecessor).and_then(|id| self.get(*id))
                    && pane.alive()
                {
                    return Ok((pane, true));
                }
                let pane = spawn()?;
                if pane.alive() {
                    self.insert(pane.clone());
                    successors.insert(predecessor, pane.id);
                }
                return Ok((pane, true));
            }
        }
        anyhow::ensure!(
            !reopen_retry_only,
            "no accepted tab reopen for the SSH pane; close the failed pane and reconnect to the recorded host"
        );
        spawn().map(|pane| (pane, false))
    }

    fn remove(&self, id: u64) -> Option<Arc<DaemonPane>> {
        let mut successors = self.reopen_successors.lock().unwrap();
        let pane = self.panes.lock().unwrap().remove(&id);
        successors.retain(|_, successor| *successor != id);
        pane
    }

    fn remove_pending_reopen(&self, predecessor: u64) -> Option<Arc<DaemonPane>> {
        let mut successors = self.reopen_successors.lock().unwrap();
        let next = successors.remove(&predecessor)?;
        // A replaced pane already belongs to the layout in its own right.
        if crate::core::machine::observed_store().is_some_and(|store| store.pane(next).is_some()) {
            return None;
        }
        self.panes.lock().unwrap().remove(&next)
    }

    fn drain_and_kill(&self) {
        let panes: Vec<Arc<DaemonPane>> = {
            let mut guard = self.panes.lock().unwrap();
            guard.drain().map(|(_, p)| p).collect()
        };
        for pane in panes {
            pane.kill();
        }
    }

    fn all(&self) -> Vec<Arc<DaemonPane>> {
        self.panes.lock().unwrap().values().cloned().collect()
    }

    fn ids(&self) -> std::collections::HashSet<u64> {
        self.panes.lock().unwrap().keys().copied().collect()
    }

    fn list(&self) -> Vec<crate::daemon::protocol::PaneInfo> {
        // Keep ownership, not the registry lock, while probing the OS. Pane
        // creation/exit can proceed; this has never promised an atomic view.
        let panes = self.all();
        let request = crate::daemon::pane::facts::MetadataRequest::default();
        panes
            .iter()
            .map(|pane| pane.info_for_request(&request))
            .collect()
    }
}

impl crate::host::server::PaneDirectory for Registry {
    fn pane_count(&self) -> u64 {
        self.panes.lock().unwrap().len() as u64
    }

    fn panes(&self) -> Vec<crate::daemon::protocol::PaneInfo> {
        self.list()
    }

    fn pane_procs(&self, pane_id: u64) -> crate::daemon::protocol::PaneProcs {
        self.get(pane_id).map(|p| p.procs()).unwrap_or_default()
    }

    fn pane_end_process_plan(
        &self,
        pane_id: u64,
        pid: u32,
        started: Option<u64>,
    ) -> Result<crate::daemon::protocol::EndProcessPlan, String> {
        let pane = self
            .get(pane_id)
            .ok_or_else(|| format!("no such pane {pane_id}"))?;
        pane.end_process_plan(pid, started)
    }

    fn pane_end_process(
        &self,
        pane_id: u64,
        scope: &[crate::daemon::protocol::ProcIdentity],
    ) -> Vec<crate::daemon::protocol::EndProcessOutcome> {
        self.get(pane_id)
            .map(|p| p.end_process(scope))
            .unwrap_or_default()
    }

    fn save_pane_scrollback(&self, pane_id: u64) -> std::io::Result<()> {
        save_pane_scrollback(self, pane_id)
    }

    fn stop_hibernated_pane(&self, pane_id: u64) {
        stop_hibernated_pane(self, pane_id);
    }

    fn hibernate_pane(&self, pane_id: u64) {
        hibernate_pane(self, pane_id);
    }

    fn close_pane(&self, pane_id: u64) {
        kill_pane(self, pane_id);
    }

    fn agent_states(&self) -> Vec<crate::daemon::control::PaneAgentState> {
        let panes: Vec<Arc<DaemonPane>> = self.panes.lock().unwrap().values().cloned().collect();
        let mut states: Vec<_> = panes.iter().filter_map(|p| p.agent_state()).collect();
        states.sort_by_key(|s| s.pane_id);
        states
    }

    fn issue_attach_tickets(
        &self,
        pane_ids: &[u64],
    ) -> Vec<crate::daemon::control::PaneAttachTicket> {
        Registry::issue_attach_tickets(self, pane_ids)
    }
}

fn spawn_agent_event_poll(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("lyrel-agent-events".into())
        .spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                for pane in registry.all() {
                    pane.poll_agent_events();
                }
            }
        });
    if let Err(error) = spawned {
        log::warn!("could not start native agent event observation: {error}");
    }
}

const ORPHAN_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(600);

fn spawn_orphan_sweep(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("lyrel-orphan-sweep".into())
        .spawn(move || {
            let mut previous: std::collections::HashSet<u64> = std::collections::HashSet::new();
            loop {
                std::thread::sleep(ORPHAN_SWEEP_INTERVAL);
                let Some(store) = crate::core::machine::observed_store() else {
                    continue;
                };
                let machine = store.machine();
                let referenced: std::collections::HashSet<u64> = machine
                    .workspaces
                    .iter()
                    .flat_map(|w| {
                        w.tabs
                            .iter()
                            .flat_map(|t| t.root.pane_ids())
                            .chain(w.pending_closes.iter().flat_map(|p| p.pane_ids.clone()))
                    })
                    .collect();
                let orphans: std::collections::HashSet<u64> = registry
                    .all()
                    .into_iter()
                    .filter(|pane| pane.alive() && !referenced.contains(&pane.id))
                    .map(|pane| pane.id)
                    .collect();
                for id in orphans.intersection(&previous) {
                    log::info!(
                        "pane {id} is running but no workspace tree references it \
                         (kept; the sweep only reports — see spawn_orphan_sweep)"
                    );
                }
                previous = orphans;
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start the orphan-pane sweep: {e}");
    }
}

/// Pane ids that something can still ask to see again: every pane a workspace
/// tree names, plus every pane this daemon is running.
///
/// The registry half matters for a pane spawned since the tree was last
/// written — without it a sweep landing in that window would delete the
/// snapshot of a pane that is very much alive, and the writer would put it
/// back seconds later.
fn restorable_pane_ids(registry: &Registry) -> std::collections::HashSet<u64> {
    let mut ids = registry.ids();
    if let Some(store) = crate::core::machine::observed_store() {
        let machine = store.machine();
        ids.extend(
            machine
                .workspaces
                .iter()
                .flat_map(|w| w.tabs.iter())
                .flat_map(|t| t.root.pane_ids()),
        );
        // A live, recently closed, or reserved reopen layout owns these
        // pane records. Accepted layouts still name the predecessors until
        // their successor panes are registered by PaneReplace.
        ids.extend(machine.panes.iter().map(|p| p.id));
    }
    ids
}

/// Keep each pane's stored screen roughly current, and collect what no pane
/// can be asked about any more.
///
/// Only panes whose ring has moved are written, so an idle machine does no IO
/// at all, and the busy pane that most needs a fresh copy is the one that gets
/// it.
///
/// The two sweeps ride along here rather than at startup because this is where
/// the question they ask can be answered: by now the registry holds this
/// daemon's panes and the windows have had time to put their trees back. Both
/// take the same set, because a pane whose screen is still worth restoring is
/// exactly a pane whose commands are still worth carrying.
fn flush_dirty_snapshots_with<F>(
    panes: &[Arc<DaemonPane>],
    marks: &mut HashMap<u64, u64>,
    mut save: F,
) where
    F: FnMut(u64, &[crate::daemon::scrollback::Segment], Option<&str>) -> std::io::Result<()>,
{
    for pane in panes {
        let mark = pane.scrollback_mark();
        if marks.get(&pane.id) == Some(&mark) {
            continue;
        }
        if pane.is_cleanly_reclaimed() {
            marks.insert(pane.id, mark);
            continue;
        }
        let (segments, title, mark) = pane.scrollback_snapshot();
        match save(pane.id, &segments, title.as_deref()) {
            Ok(()) => {
                pane.note_scrollback_saved(mark);
                marks.insert(pane.id, mark);
            }
            Err(e) => {
                log::warn!("could not save pane {}'s scrollback: {e}", pane.id);
            }
        }
    }
}

fn spawn_pending_close_reaper(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("lyrel-pending-close".into())
        .spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let Some(store) = crate::core::machine::observed_store() else {
                    continue;
                };
                let expired = store.expire_pending_closes(
                    crate::core::machine::unix_now(),
                    std::time::Instant::now(),
                );
                for pane in expired.hibernated {
                    hibernate_pane(&registry, pane);
                }
                for pane in expired.killed {
                    kill_pane(&registry, pane);
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start the pending-close reaper: {e}");
    }
}

fn spawn_snapshot_keeper(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("lyrel-scrollback".into())
        .spawn(move || {
            let mut marks: HashMap<u64, u64> = HashMap::new();
            loop {
                std::thread::sleep(crate::daemon::scrollback::SNAPSHOT_INTERVAL);
                let panes = registry.all();
                flush_dirty_snapshots_with(&panes, &mut marks, crate::daemon::scrollback::save);
                // Before the sweep, so a closed tab that has aged out takes its
                // screens with it on this pass rather than the next.
                if let Some(store) = crate::core::machine::observed_store() {
                    let now = crate::core::machine::unix_now();
                    for pane in store.expire_closed_tabs(now) {
                        kill_pane(&registry, pane);
                    }
                }
                let restorable = restorable_pane_ids(&registry);
                crate::daemon::scrollback::sweep(&restorable);
                crate::daemon::history::sweep(&restorable);
                crate::daemon::resume::sweep(&restorable);
                marks.retain(|id, _| registry.get(*id).is_some());
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start the scrollback writer: {e}");
    }
}

/// Write every pane's screen one last time, on the way out of a shutdown this
/// process was told about.
///
/// The periodic writer covers the deaths nobody gets to prepare for; this
/// covers the ones we do, and makes the copy exact rather than up to
/// [`SNAPSHOT_INTERVAL`](crate::daemon::scrollback::SNAPSHOT_INTERVAL) stale.
fn store_scrollback_now(registry: &Registry) {
    for pane in registry.all() {
        let (segments, title, _) = pane.scrollback_snapshot();
        if let Err(e) = crate::daemon::scrollback::save(pane.id, &segments, title.as_deref()) {
            log::warn!(
                "could not save pane {}'s scrollback on shutdown: {e}",
                pane.id
            );
        }
    }
}

/// Turn a client's restore request into the screen its new pane opens with.
///
/// Ordinary restores consume the stored copy. A reopened tab's predecessor
/// remains the durable fallback until PaneReplace transfers its layout slot
/// to the successor, after which the normal sweep can reclaim the old copy.
fn restored_screen(
    request: crate::daemon::protocol::RestoreFrom,
) -> Option<crate::daemon::pane::Restore> {
    let (segments, title) = crate::daemon::scrollback::load(request.pane_id)?;
    if !pending_reopen_predecessor(request.pane_id) {
        crate::daemon::scrollback::forget(request.pane_id);
    }
    if !crate::daemon::pane::has_restorable_output(&segments) {
        return None;
    }
    log::info!(
        "pane {} is gone; its last screen is restored into a fresh pane",
        request.pane_id
    );
    Some(crate::daemon::pane::Restore {
        segments,
        banner: request.banner,
        title,
    })
}

fn pending_reopen_predecessor(pane: u64) -> bool {
    crate::core::machine::observed_store()
        .and_then(|store| store.pane(pane))
        .is_some_and(|pane| pane.reopening)
}

/// Close a pane for good: stop it, drop it from the registry, and drop the copy
/// of its screen.
///
/// A stored screen exists so a pane can survive a death nobody chose. A pane
/// the user closed is not that; keeping its output on disk afterwards would
/// only be a way for it to turn up in some later restore.
fn kill_pane(registry: &Registry, pane_id: u64) {
    if let Some(pane) = registry.remove_pending_reopen(pane_id) {
        pane.kill();
        crate::daemon::scrollback::forget(pane.id);
        crate::daemon::resume::forget(pane.id);
    }
    if let Some(pane) = registry.remove(pane_id) {
        pane.kill();
    }
    crate::daemon::scrollback::forget(pane_id);
    crate::daemon::resume::forget(pane_id);
}

/// Phase 1 of two-phase hibernation: persist a pane's terminal history while
/// leaving the pane registered and its process running.
fn save_pane_scrollback(registry: &Registry, pane_id: u64) -> std::io::Result<()> {
    let Some(pane) = registry.get(pane_id) else {
        return Ok(());
    };
    let (segments, title, _) = pane.scrollback_snapshot();
    crate::daemon::scrollback::save(pane_id, &segments, title.as_deref())
}

/// Phase 2 of two-phase hibernation: stop a pane whose history was already
/// saved in phase 1, keeping its stored screen on disk for wake.
fn stop_hibernated_pane(registry: &Registry, pane_id: u64) {
    if let Some(pane) = registry.remove_pending_reopen(pane_id) {
        pane.kill();
        crate::daemon::scrollback::forget(pane.id);
    }
    if let Some(pane) = registry.remove(pane_id) {
        pane.kill();
    }
}

/// Stop a pane whose tab is going to sleep, keeping its screen.
///
/// [`kill_pane`] with the other half of the bargain: the screen is written one
/// last time, exactly, and left on disk rather than dropped, so the pane that
/// wakes in this one's place opens showing it — the same restore a daemon that
/// died unannounced gets, asked for the same way. The tree still names this
/// pane, which is what keeps the sweeps off the file until then.
fn hibernate_pane(registry: &Registry, pane_id: u64) {
    if let Some(pane) = registry.remove_pending_reopen(pane_id) {
        pane.kill();
        crate::daemon::scrollback::forget(pane.id);
    }
    let Some(pane) = registry.remove(pane_id) else {
        return;
    };
    let (segments, title, _) = pane.scrollback_snapshot();
    if let Err(e) = crate::daemon::scrollback::save(pane_id, &segments, title.as_deref()) {
        log::warn!("could not save pane {pane_id}'s scrollback: {e}");
    }
    pane.kill();
}

fn ssh_connection_for(
    registry: &Registry,
    pane_id: u64,
) -> Result<Arc<crate::daemon::ssh::SshConnection>, String> {
    let pane = registry
        .get(pane_id)
        .ok_or_else(|| format!("no such pane {pane_id}"))?;
    pane.ssh_connection().ok_or_else(|| {
        "pane has no native SSH connection (SFTP needs a native-SSH pane)".to_string()
    })
}

/// `eprintln!` for a process that may have no standard error.
///
/// A daemon started through the Windows clean-parent path (see
/// `daemon::spawn::windows`) has NULL standard handles: naming a logical parent
/// makes handle inheritance follow *that* process, so lyrel cannot hand the
/// child a `NUL` handle the way the ordinary `Stdio::null()` path does. On
/// Windows a failed write to stderr makes `eprintln!` panic, which would kill
/// the daemon before it serves anything. These notes are diagnostics for
/// someone running the daemon in a terminal; dropping them is the right
/// outcome when nobody is there to read them.
macro_rules! startup_note {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

pub fn run_daemon() -> anyhow::Result<()> {
    #[cfg(unix)]
    raise_open_file_limit();
    let result = run_daemon_inner();
    if let Err(e) = &result {
        log::error!("daemon exited with error: {e:#}");
    }
    result
}

/// Windows headless-server entry point. Only this binary accepts the flat
/// Windows SSH server distribution layout.
#[cfg(windows)]
pub fn run_windows_server_daemon() -> anyhow::Result<()> {
    crate::daemon::conpty::select_server_runtime()?;
    run_daemon()
}

/// A GUI-launched macOS process commonly inherits a 256-descriptor soft
/// limit. Each pane and desktop/phone connection owns several descriptors;
/// around fifty tabs can leave accept() enough room for a socket but not
/// try_clone(), so existing screens work while new input connections get EOF.
/// Do this before opening services, including when adopting a live handoff.
#[cfg(unix)]
fn raise_open_file_limit() {
    const TARGET: libc::rlim_t = 4096;
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } != 0 {
        log::warn!(
            "could not read the open-file limit: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let before = limits.rlim_cur;
    let target = TARGET.min(limits.rlim_max);
    if before < target {
        // Preserve the hard limit and never lower an already larger soft
        // limit. A finite target also avoids macOS rejecting RLIM_INFINITY.
        limits.rlim_cur = target;
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) } != 0 {
            log::warn!(
                "could not raise the open-file limit from {before} to {target}: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        log::info!(
            "open-file soft limit raised from {before} to {target}; hard limit={}",
            limits.rlim_max
        );
    }
    if limits.rlim_cur < TARGET {
        log::warn!(
            "open-file limit is only {}; many panes may exhaust it (hard limit={})",
            limits.rlim_cur,
            limits.rlim_max
        );
    }
}

fn run_daemon_inner() -> anyhow::Result<()> {
    // First, before a handoff is adopted: the re-exec keeps every inherited
    // descriptor open, and adopting one marks it close-on-exec again.
    #[cfg(target_os = "macos")]
    crate::daemon::responsibility::disclaim_inherited();

    if let Err(e) = crate::core::logfile::capture_stderr() {
        log::warn!("could not capture daemon stderr: {e}");
    }
    log::info!("daemon starting; version={}", env!("CARGO_PKG_VERSION"));

    #[cfg(unix)]
    if let Some(inheritance) = crate::daemon::handoff::requested() {
        return run_adopting(inheritance);
    }

    // Before either endpoint, and before the machine tree is opened. Whoever
    // holds this is the server; everyone else stands down while it lives.
    //
    // The endpoints cannot decide this between themselves. They are bound in
    // sequence, so a second server can take one of them in the window before
    // the first takes the other, and the two then serve half a machine each —
    // panes on one socket, an empty pane registry answering the machine tree on
    // the other. That is how a workspace switch came to rebuild live sessions:
    // no error anywhere, just every pane reading as dead. See `singleton`.
    let _seat = match crate::daemon::singleton::claim() {
        crate::daemon::singleton::Claim::Held(seat) => Some(seat),
        crate::daemon::singleton::Claim::Taken => {
            log::info!("another server already serves this config dir; exiting");
            startup_note!("lyrel-server: another server already serves this config dir; exiting");
            return Ok(());
        }
        crate::daemon::singleton::Claim::Unavailable(why) => {
            log::warn!("starting without the single-server lock: {why}");
            startup_note!("lyrel-server: starting without the single-server lock ({why})");
            None
        }
    };

    #[cfg(unix)]
    let machine = MachineStore::shared()?;

    let registry = Arc::new(Registry::new());

    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        let mut services = machine_services(machine.clone());
        #[cfg(windows)]
        let mut services = control_services();
        services.panes = Some(registry.clone());
        match crate::host::server::spawn_control_listener_with(
            crate::host::local::shared(),
            services,
        ) {
            Ok(path) => startup_note!("lyrel-server: control socket at {}", path.display()),
            // Someone else already answers there. That is the ordinary local
            // shape: the GUI hosts the control listener and this process was
            // started only to own the panes. Carry on.
            //
            // Ask rather than read the errno. `bind_control_socket` clears an
            // ordinary leftover socket itself, but a path it cannot clear — a
            // directory in the way, a file owned by someone else — comes back
            // `AddrInUse` in the same words a live server does.
            Err(e) if crate::host::server::control_endpoint_answers() => {
                startup_note!(
                    "lyrel-server: control listener unavailable ({e}); \
                     another server is answering there, so serving panes only"
                );
            }
            // Nothing is answering, and this process cannot answer either. Do
            // not stay alive: a running daemon holds the single-server lock, so
            // every later `--daemon` stands down at once and every client probe
            // of the control socket fails, forever. That pair is exactly the
            // "started but nothing was answering after 15s" a remote install
            // reports — with the reason, right here, thrown away. Exiting
            // releases the lock and hands the reason to whoever launched us.
            Err(e) => {
                startup_note!("lyrel-server: control listener unavailable: {e}");
                return Err(e.into());
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    log::info!("no control listener on this platform; serving panes only");

    run_with(registry, _seat.is_some())
}

/// Come up as the far side of a handoff: the panes are already running, and
/// this image only has to recognise them.
///
/// The seat is adopted rather than claimed — the lock is held by this process,
/// which is the process that held it before the exec. Claiming would ask the
/// kernel for a lock our own descriptor already has, be refused, and take the
/// "another server is already serving" exit, which would leave the machine with
/// no daemon and a set of orphaned shells nobody can reach.
#[cfg(unix)]
fn run_adopting(inheritance: crate::daemon::handoff::Inheritance) -> anyhow::Result<()> {
    let _seat = inheritance
        .seat_fd
        .map(|fd| unsafe { crate::daemon::singleton::adopt(fd) });
    if _seat.is_none() {
        startup_note!("lyrel-server: handed over without a seat descriptor; serving unprotected");
    }

    let machine = match inheritance.machine_writer_fd {
        // SAFETY: Handoff transfers the still-locked store descriptor to this image.
        Some(fd) => unsafe { MachineStore::adopt_writer(fd) }?,
        None => MachineStore::shared()?,
    };

    let registry = Arc::new(Registry::new());

    match crate::daemon::handoff::adopt(inheritance.blob_fd) {
        Some(adopted) => {
            registry.claim_ids_past(adopted.next_pane_id);
            let mut kept = 0usize;
            for carried in adopted.panes {
                let id = carried.id;
                let on_dead = reaper(registry.clone(), id);
                match crate::daemon::pane::DaemonPane::adopt(carried, on_dead) {
                    Ok(pane) => {
                        registry.insert(pane);
                        kept += 1;
                    }
                    // The shell is alive and this image cannot speak to its pty.
                    // Saying so is all that can be done: the descriptor closes
                    // when this process eventually exits, and the shell gets the
                    // hangup it would have got from an ordinary restart.
                    Err(e) => log::error!("pane {id} could not be adopted: {e}"),
                }
            }
            let mut successors = registry.reopen_successors.lock().unwrap();
            successors.extend(
                adopted
                    .reopen_successors
                    .into_iter()
                    .filter(|&(_, id)| registry.get(id).is_some_and(|pane| pane.alive())),
            );
            startup_note!("lyrel-server: adopted {kept} pane(s) from the previous build");
        }
        // The blob is a file this process wrote and unlinked moments ago, so
        // this is a bug rather than an accident. The shells are the cost: their
        // ptys are still open here, held by descriptors nothing can now name,
        // which leaves them running with no reader — #42's stranded sessions,
        // arrived at from the other direction. They are released when this
        // daemon exits, so a restart clears it; there is nothing safe to close
        // in the meantime, because which descriptors they were is exactly what
        // was lost.
        None => startup_note!(
            "lyrel-server: the handoff blob was unreadable; the previous build's panes are lost"
        ),
    }

    {
        let mut services = machine_services(machine.clone());
        services.panes = Some(registry.clone());
        match crate::host::server::spawn_control_listener_with(
            crate::host::local::shared(),
            services,
        ) {
            Ok(path) => startup_note!("lyrel-server: control socket at {}", path.display()),
            Err(e) => startup_note!("lyrel-server: control listener unavailable: {e}"),
        }
    }

    run_with(registry, _seat.is_some())
}

/// Become `exe` in place, keeping every pane that can survive the crossing.
///
/// Returns the reason it did not happen; on success there is no return, because
/// by then this program has been replaced by the one it was asked to become.
#[cfg(unix)]
fn hand_over(registry: &Registry, exe: &std::path::Path) -> anyhow::Error {
    // Before anything is given up: the native-SSH panes below are hung up on
    // the promise that this process is about to stop existing, and an exec
    // that was never going to work must not collect on it. `execve` can still
    // fail after this — a wrong architecture, a permission the metadata does
    // not show — but the everyday failures, a path that is not there or not a
    // program, are caught while everything is still intact.
    match std::fs::metadata(exe) {
        Err(e) => return anyhow::anyhow!("cannot become {}: {e}", exe.display()),
        Ok(meta) => {
            use std::os::unix::fs::PermissionsExt as _;
            if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                return anyhow::anyhow!("cannot become {}: not an executable file", exe.display());
            }
        }
    }

    // Keep an accepted successor and the registry snapshot consistent, up to
    // the exec itself. A native SSH channel cannot be carried across it.
    let mut successors = registry.reopen_successors.lock().unwrap();
    let mut carried = Vec::new();
    for pane in registry.all() {
        match pane.carry() {
            Some(c) => carried.push(c),
            None => {
                // A native-SSH pane's session is cipher state in this process's
                // memory; the socket would cross and nothing able to speak on
                // it would. Hanging it up here means the far end sees a close
                // rather than a connection that has stopped answering.
                log::info!("pane {} cannot cross a handoff; closing it", pane.id);
                registry.panes.lock().unwrap().remove(&pane.id);
                successors.retain(|_, successor| *successor != pane.id);
                pane.kill();
                crate::daemon::scrollback::forget(pane.id);
            }
        }
    }

    // The tree is what the window rebuilds itself from when it reconnects, and
    // the reconnect happens milliseconds from now.
    let machine = crate::core::machine::observed_store();
    if let Some(store) = &machine {
        store.flush();
    }

    crate::daemon::handoff::take_over(
        exe,
        carried,
        registry.alloc_id(),
        &successors,
        crate::daemon::singleton::held_fd(),
        machine.as_deref().and_then(MachineStore::writer_fd),
    )
}

#[cfg(not(unix))]
fn hand_over(_registry: &Registry, _exe: &std::path::Path) -> anyhow::Error {
    anyhow::anyhow!(
        "this platform has no way to replace a running program while keeping its \
         open consoles, so the daemon has to be stopped and started"
    )
}

/// What a pane does to the registry when its shell dies.
fn reaper(registry: Arc<Registry>, id: u64) -> impl FnOnce() + Send + 'static {
    move || {
        std::thread::Builder::new()
            .name("lyrel-daemon-pane-reap".to_string())
            .spawn(move || {
                registry.remove(id);
            })
            .ok();
    }
}

pub fn control_services() -> crate::host::server::Services {
    match MachineStore::shared() {
        Ok(machine) => machine_services(machine),
        Err(e) => {
            startup_note!("no machine tree ({e}); serving Host operations only");
            crate::host::server::Services::none()
        }
    }
}

fn machine_services(machine: Arc<MachineStore>) -> crate::host::server::Services {
    startup_note!("machine tree at {}", machine.path().display());
    crate::core::machine::publish_observations(&machine);
    crate::host::server::Services::with_machine(machine)
}

/// `alone` says this process holds the single-server seat. It decides how the
/// endpoint left by whoever was here before may be dealt with — see
/// [`transport::clear_endpoint_before_bind`].
fn run_with(registry: Arc<Registry>, alone: bool) -> anyhow::Result<()> {
    crate::daemon::control::server_started();

    transport::clear_endpoint_before_bind(alone)?;

    let listener = transport::bind()?;
    log::info!("daemon listening on {}", transport::endpoint_display());

    crate::daemon::pidfile::write_current();

    #[cfg(unix)]
    serve_sigterm(registry.clone());

    if let Some(store) = crate::core::machine::observed_store() {
        registry.seed_ids_past(&store.machine());
        let probe = registry.clone();
        store.set_liveness_probe(Arc::new(move |id| {
            probe.get(id).is_some_and(|pane| pane.alive())
        }));
    }

    spawn_orphan_sweep(registry.clone());
    spawn_agent_event_poll(registry.clone());
    // No sweeping here, deliberately — of either kind. Startup is the one
    // moment this process knows least: it owns no panes yet, and the windows
    // that know which of a dead daemon's files are still wanted cannot say so
    // until the endpoint below is listening. Answering "is anyone going to ask
    // for this?" here answers it when nobody can — and the answer deletes. A
    // tree that failed to parse makes it worse, because `read_machine`
    // quarantines it and hands back an empty `Machine`, so one bad file would
    // take every pane's screen and every pane's history with it.
    //
    // History was swept here until it was noticed that a restore carries the
    // dead pane's commands to its successor (`history::carry`, at the top of
    // the `Spawn` handler): sweeping before the window can ask deletes the very
    // file the request is about. Same shape as the scrollback bug, one file
    // over.
    //
    // Both sweeps run on the writer's tick instead, with the registry filled in
    // and the tree caught up. That is soon enough: nothing here is serving a
    // request in the meantime, and a daemon killed outright left its files for
    // exactly this pass to collect.
    spawn_snapshot_keeper(registry.clone());
    spawn_pending_close_reaper(registry.clone());

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                transport::tune(&stream);
                let registry = registry.clone();
                std::thread::Builder::new()
                    .name("lyrel-daemon-conn".to_string())
                    .spawn(move || {
                        crate::core::threads::promote_to_user_interactive();
                        if let Err(e) = handle_conn(stream, registry) {
                            log::debug!("connection ended: {e}");
                        }
                    })
                    .ok();
            }
            Err(e) => log::warn!("accept failed: {e}"),
        }
    }

    Ok(())
}

#[cfg(unix)]
fn serve_sigterm(registry: Arc<Registry>) {
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        if libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
            log::warn!("could not block SIGTERM; keeping default termination");
            return;
        }
        set
    };
    std::thread::Builder::new()
        .name("lyrel-daemon-sigterm".to_string())
        .spawn(move || {
            let mut sig: libc::c_int = 0;
            if unsafe { libc::sigwait(&set, &mut sig) } == 0 {
                log::info!("daemon shutting down on SIGTERM");
                // Ahead of the kill: `drain_and_kill` hangs up every pty, and a
                // pane whose shell has already been reaped has nothing left to
                // photograph.
                store_scrollback_now(&registry);
                registry.drain_and_kill();
                on_shutdown();
                exit_now();
            }
        })
        .ok();
}

fn on_shutdown() {
    if let Some(store) = crate::core::machine::observed_store() {
        store.flush();
    }
    transport::remove_stale_endpoint();
    #[cfg(windows)]
    crate::host::server::remove_control_endpoint();
    // The pidfile stays. Once the endpoint above is unlinked it is the only
    // name anything has for this process, and the process is not gone yet —
    // a stalled exit after this point used to leave a daemon holding the
    // singleton lock with no pidfile, which `spawn::stop` and
    // `ensure_running` could then never find or reap: every later launch
    // stood down against a server serving nobody (#653). A pidfile that
    // outlives a clean exit is already handled — `recorded_daemon_is_dead`
    // reads a dead pid as stale, and `reap_recorded_daemon` deletes the file
    // once the process is confirmed gone.
}

/// Ends the daemon immediately, skipping libc `exit`'s atexit handlers and
/// static destructors. Those run while this process's other threads — the
/// accept loop, the control listeners — are still live, and a finalizer that
/// blocks on anything one of them holds never returns: the daemon then
/// lingers with its endpoint already unlinked but the singleton lock still
/// held (#653). Everything that must reach disk is flushed explicitly in
/// `on_shutdown`, so nothing is owed to the handlers being skipped.
fn exit_now() -> ! {
    log::info!("daemon exiting; code=0");
    log::logger().flush();
    #[cfg(unix)]
    unsafe {
        libc::_exit(0)
    }
    #[cfg(not(unix))]
    std::process::exit(0)
}

fn handle_conn(stream: Stream, registry: Arc<Registry>) -> anyhow::Result<()> {
    let mut read_stream = stream;

    transport::authenticate(&mut read_stream)?;

    let write_stream = read_stream.try_clone()?;

    let (first_kind, first_payload) = crate::daemon::protocol::read_frame(&mut read_stream)?;
    if first_kind == crate::daemon::router::ROUTE_KIND {
        drop(write_stream);
        let header = crate::daemon::router::RouteHeader::decode(&first_payload)?;
        return Ok(crate::daemon::router::RemoteRouter::route(
            read_stream,
            &header,
        )?);
    }

    let mut first = ClientMsg::from_frame(first_kind, first_payload)?;
    let negotiated = if let ClientMsg::Negotiate { protocol } = &first {
        let mut w = &write_stream;
        DaemonMsg::Version(DaemonVersion::current()).encode(&mut w)?;
        if *protocol != crate::daemon::protocol::PROTOCOL_VERSION {
            return Ok(());
        }
        first = ClientMsg::read(&mut read_stream)?;
        true
    } else {
        false
    };
    let mut graphics_capacity = None;
    let mut pane_colors = false;
    let mut glyph_state = false;
    let mut glyph_render = false;
    let mut program_status = false;
    let mut viewport_attach = false;
    let mut multi_client = false;
    loop {
        match first {
            ClientMsg::GraphicsCapacity {
                encoded_bytes,
                decoded_bytes,
                offers,
            } => {
                if !negotiated {
                    DaemonMsg::Error(
                        "pane protocol handshake required before graphics capacity".into(),
                    )
                    .encode(&mut &write_stream)?;
                    return Ok(());
                }
                graphics_capacity = Some((encoded_bytes, decoded_bytes, offers));
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribePaneColors => {
                if !negotiated {
                    DaemonMsg::Error("pane protocol handshake required before pane colours".into())
                        .encode(&mut &write_stream)?;
                    return Ok(());
                }
                pane_colors = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribeGlyphState => {
                if !negotiated {
                    DaemonMsg::Error("pane protocol handshake required before glyph state".into())
                        .encode(&mut &write_stream)?;
                    return Ok(());
                }
                glyph_state = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribeGlyphRender => {
                if !negotiated {
                    DaemonMsg::Error(
                        "pane protocol handshake required before glyph render opt-in".into(),
                    )
                    .encode(&mut &write_stream)?;
                    return Ok(());
                }
                glyph_render = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribeProgramStatus => {
                if !negotiated {
                    DaemonMsg::Error(
                        "pane protocol handshake required before program status".into(),
                    )
                    .encode(&mut &write_stream)?;
                    return Ok(());
                }
                program_status = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribeViewportAttach => {
                if !negotiated {
                    DaemonMsg::Error(
                        "pane protocol handshake required before viewport attach".into(),
                    )
                    .encode(&mut &write_stream)?;
                    return Ok(());
                }
                viewport_attach = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            ClientMsg::SubscribeMultiClient => {
                if !negotiated {
                    DaemonMsg::Error(
                        "pane protocol handshake required before multi-client subscription".into(),
                    )
                    .encode(&mut &write_stream)?;
                    return Ok(());
                }
                multi_client = true;
                first = ClientMsg::read(&mut read_stream)?;
            }
            other => {
                first = other;
                break;
            }
        }
    }
    let graphics_offers = graphics_capacity.is_some_and(|capacity| capacity.2);
    let graphics_capacity = graphics_capacity.map(|capacity| (capacity.0, capacity.1));
    if matches!(
        &first,
        ClientMsg::Spawn { .. }
            | ClientMsg::SpawnNativeSsh { .. }
            | ClientMsg::Attach { .. }
            | ClientMsg::Observe { .. }
            | ClientMsg::ObserveSince { .. }
    ) && negotiated
        && graphics_capacity.is_none()
    {
        DaemonMsg::Error("finite graphics capacity required before opening a pane session".into())
            .encode(&mut &write_stream)?;
        return Ok(());
    }
    if !negotiated
        && matches!(
            &first,
            ClientMsg::Spawn { .. }
                | ClientMsg::SpawnNativeSsh { .. }
                | ClientMsg::Attach { .. }
                | ClientMsg::Observe { .. }
                | ClientMsg::ObserveSince { .. }
                | ClientMsg::ObserveWithReplayEnd { .. }
        )
    {
        let mut w = &write_stream;
        DaemonMsg::Error(format!(
            "pane protocol v{} handshake required; update lyrel to match lyrel-server",
            crate::daemon::protocol::PROTOCOL_VERSION
        ))
        .encode(&mut w)?;
        return Ok(());
    }
    match first {
        ClientMsg::Spawn {
            cwd,
            size,
            shell,
            owner,
            workspace,
            restore,
            allow_remote_clipboard_write,
            await_claim,
        } => {
            let predecessor = restore.as_ref().map(|r| r.pane_id);
            let (pane, tree_owned) = registry.spawn_successor(predecessor, false, || {
                let id = registry.alloc_id();
                if let Some(dead) = predecessor {
                    // Set up the new shell's history file before launching it.
                    crate::daemon::history::carry(dead, id);
                }
                let resume_plan = predecessor
                    .map(|dead| crate::daemon::resume::prepare_restore_execution(dead, cwd.as_deref()))
                    .unwrap_or(crate::daemon::resume::RestoreResumePlan::NormalShell);
                let restore = restore.and_then(restored_screen);
                log::info!(
                    "pane {id} spawn requested; restore_from={predecessor:?} screen_restored={}",
                    restore.is_some()
                );
                DaemonPane::spawn_with_resume(
                    id,
                    crate::daemon::pane::PaneSpawnSpec { cwd, size, shell },
                    owner,
                    workspace,
                    restore,
                    resume_plan,
                    allow_remote_clipboard_write,
                    reaper(registry.clone(), id),
                )
            }).inspect_err(|error| {
                log::error!("pane spawn failed: {error}");
                let _ = DaemonMsg::Error(error.to_string()).encode(&mut &write_stream);
            })?;
            let id = pane.id;
            let Some(_graphics_lease) =
                GraphicsCapacityLease::reserve(&pane, graphics_capacity.unwrap(), &write_stream)?
            else {
                if !tree_owned {
                    pane.kill();
                }
                return Ok(());
            };
            log::info!("pane {id} spawned");
            publish_spawn_with_glyphs(
                pane,
                read_stream,
                write_stream,
                registry,
                await_claim,
                !tree_owned,
                PublishOptions {
                    allow_remote_clipboard_write,
                    graphics_endpoint: graphics_offers.then_some(_graphics_lease.endpoint()),
                    pane_colors,
                    glyph_state,
                    glyph_render,
                    program_status,
                    viewport_attach,
                    multi_client,
                    since_seq: None,
                },
            )
        }

        ClientMsg::SpawnNativeSsh {
            cwd,
            size,
            spec,
            restore,
            reopen_retry,
        } => {
            let allow_remote_clipboard_write = spec.remote_clipboard_write;
            // A far-host path that only travels as a `PathBuf`: taken as the
            // text it was sent as, never resolved against this machine. One
            // that is not UTF-8 could only reach the far shell mangled, so it
            // is dropped and the shell starts where it would have anyway.
            let remote_start_dir = cwd.and_then(|p| p.into_os_string().into_string().ok());
            let predecessor = restore.as_ref().map(|request| request.pane_id);
            let (pane, tree_owned) = registry
                .spawn_successor(predecessor, reopen_retry, || {
                    let id = registry.alloc_id();
                    DaemonPane::spawn_native_ssh(
                        id,
                        size,
                        spec,
                        remote_start_dir,
                        restore.and_then(restored_screen),
                        reaper(registry.clone(), id),
                    )
                })
                .inspect_err(|error| {
                    log::error!("native SSH pane spawn failed: {error}");
                    let _ = DaemonMsg::Error(format!("native ssh spawn failed: {error}"))
                        .encode(&mut &write_stream);
                })?;
            let Some(_graphics_lease) =
                GraphicsCapacityLease::reserve(&pane, graphics_capacity.unwrap(), &write_stream)?
            else {
                if !tree_owned {
                    pane.kill();
                }
                return Ok(());
            };
            let id = pane.id;
            log::info!("native SSH pane {id} available");
            if !tree_owned {
                registry.insert(pane.clone());
            }
            {
                let mut w = &write_stream;
                DaemonMsg::Spawned { pane_id: id }.encode(&mut w)?;
            }
            stream_pane(
                pane,
                id,
                read_stream,
                write_stream,
                registry,
                PublishOptions {
                    allow_remote_clipboard_write,
                    graphics_endpoint: graphics_offers.then_some(_graphics_lease.endpoint()),
                    pane_colors,
                    glyph_state,
                    glyph_render,
                    program_status,
                    viewport_attach,
                    multi_client,
                    since_seq: None,
                },
            )
        }

        ClientMsg::Attach {
            pane_id,
            size: _,
            allow_remote_clipboard_write,
        } => match registry.get(pane_id) {
            Some(pane) => {
                let Some(_graphics_lease) = GraphicsCapacityLease::reserve(
                    &pane,
                    graphics_capacity.unwrap(),
                    &write_stream,
                )?
                else {
                    return Ok(());
                };
                stream_pane_with_attach(
                    pane,
                    pane_id,
                    read_stream,
                    write_stream,
                    registry,
                    PublishOptions {
                        allow_remote_clipboard_write,
                        graphics_endpoint: graphics_offers.then_some(_graphics_lease.endpoint()),
                        pane_colors,
                        glyph_state,
                        glyph_render,
                        program_status,
                        viewport_attach,
                        multi_client,
                        since_seq: None,
                    },
                )
            }
            None => {
                let mut w = write_stream;
                DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?;
                Ok(())
            }
        },

        ClientMsg::ObserveSince {
            pane_id,
            size: _,
            since_seq,
            ticket,
        } => {
            if let Some(token) = ticket
                && !registry.redeem_attach_ticket(&token, pane_id)
            {
                let mut w = write_stream;
                DaemonMsg::Error(format!(
                    "invalid or expired attach ticket for pane {pane_id}"
                ))
                .encode(&mut w)?;
                return Ok(());
            }
            match registry.get(pane_id) {
                Some(pane) => {
                    let Some(lease) = GraphicsCapacityLease::reserve(
                        &pane,
                        graphics_capacity.unwrap(),
                        &write_stream,
                    )?
                    else {
                        return Ok(());
                    };
                    stream_observer(
                        pane,
                        read_stream,
                        write_stream,
                        registry,
                        PublishOptions {
                            allow_remote_clipboard_write: false,
                            graphics_endpoint: graphics_offers.then_some(lease.endpoint()),
                            pane_colors,
                            glyph_state,
                            glyph_render,
                            program_status,
                            viewport_attach: true,
                            multi_client: true,
                            since_seq,
                        },
                        false,
                    )
                }
                None => {
                    let mut w = write_stream;
                    DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?;
                    Ok(())
                }
            }
        }

        // The size is accepted but deliberately not applied: an observer is
        // read-only, and resizing the pty for it would reflow the grid under
        // the controller. The replay tells the observer the pane's real size;
        // the field stays on the wire so a future observer-side viewport does
        // not need another message kind.
        request @ (ClientMsg::Observe { pane_id, size: _ }
        | ClientMsg::ObserveWithReplayEnd { pane_id }) => match registry.get(pane_id) {
            Some(pane) => {
                let replay_end = matches!(request, ClientMsg::ObserveWithReplayEnd { .. });
                let graphics_lease = if replay_end {
                    None
                } else {
                    let Some(lease) = GraphicsCapacityLease::reserve(
                        &pane,
                        graphics_capacity.unwrap(),
                        &write_stream,
                    )?
                    else {
                        return Ok(());
                    };
                    Some(lease)
                };
                stream_observer(
                    pane,
                    read_stream,
                    write_stream,
                    registry,
                    PublishOptions {
                        allow_remote_clipboard_write: false,
                        graphics_endpoint: graphics_lease
                            .as_ref()
                            .filter(|_| graphics_offers)
                            .map(GraphicsCapacityLease::endpoint),
                        pane_colors,
                        glyph_state,
                        glyph_render: false,
                        program_status,
                        viewport_attach,
                        multi_client,
                        since_seq: None,
                    },
                    replay_end,
                )
            }
            None => {
                let mut w = write_stream;
                DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?;
                Ok(())
            }
        },

        ClientMsg::List => {
            let mut w = write_stream;
            DaemonMsg::PaneList(registry.list()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::Version => {
            let mut w = write_stream;
            DaemonMsg::Version(DaemonVersion::current()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::Shutdown => {
            log::info!("daemon shutting down on client request");
            // This is the path a restart takes, so it is the one that decides
            // whether panes come back showing anything. Ahead of the kill:
            // `drain_and_kill` hangs up every pty, and a pane whose shell has
            // been reaped has nothing left to photograph.
            store_scrollback_now(&registry);
            registry.drain_and_kill();
            // The ConPTY hosts (OpenConsole.exe) are this process's children,
            // not the shells', so the per-pane kill never reaches them — and
            // exiting right away would leave them holding the installed
            // OpenConsole.exe image open while an updater tries to replace it.
            // Reap everything still below us and wait for the images to be
            // released before the endpoint disappears, because the endpoint
            // going away is what tells `spawn::stop` the shutdown is complete.
            #[cfg(windows)]
            crate::daemon::winproc::reap_descendants_of(
                std::process::id(),
                std::time::Duration::from_secs(3),
            );
            on_shutdown();
            exit_now();
        }

        ClientMsg::Kill { pane_id } => {
            kill_pane(&registry, pane_id);
            Ok(())
        }

        ClientMsg::Handoff { exe } => {
            let mut w = write_stream;
            // Only ever returns having failed: a handoff that works replaces
            // this program mid-call, and there is nobody left to write a reply.
            let failure = hand_over(&registry, &exe);
            log::error!("handoff to {} did not happen: {failure}", exe.display());
            DaemonMsg::Error(failure.to_string()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::EnsureLoopbackForward(req) => {
            let mut w = write_stream;
            let Some(pane) = registry.get(req.pane_id) else {
                DaemonMsg::Error(format!("no such pane {}", req.pane_id)).encode(&mut w)?;
                return Ok(());
            };
            let Some(remote) = pane.remote_context() else {
                DaemonMsg::Error("pane has no ssh remote context".to_string()).encode(&mut w)?;
                return Ok(());
            };
            let result = if remote.kind == RemoteKind::NativeSsh {
                match pane.ssh_connection() {
                    Some(conn) => crate::daemon::ssh::SshManager::global()
                        .ensure_loopback_forward(
                            req.pane_id,
                            conn,
                            &remote.target,
                            &req.remote_host,
                            req.remote_port,
                        )
                        .map_err(|e| e.to_string()),
                    None => Err("native ssh connection is not ready".to_string()),
                }
            } else {
                Err("pane is not a native ssh session".to_string())
            };
            match result {
                Ok(forward) => DaemonMsg::LoopbackForward(forward).encode(&mut w)?,
                Err(e) => DaemonMsg::Error(format!("forward failed: {e}")).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::ListKnownHosts => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::known_hosts::list();
            DaemonMsg::KnownHostsList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::TestSsh { spec } => {
            let mut w = write_stream;
            let report = crate::daemon::ssh::SshManager::global().test_connection(&spec);
            DaemonMsg::SshTestResult(report).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::DeleteKnownHost(id) => {
            let mut w = write_stream;
            let _ = crate::daemon::ssh::known_hosts::delete(&id);
            let list = crate::daemon::ssh::known_hosts::list();
            DaemonMsg::KnownHostsList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SftpList { pane_id, path } => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, pane_id) {
                Ok(conn) => {
                    match crate::daemon::ssh::sftp::SftpManager::global().list(&conn, &path) {
                        Ok(entries) => DaemonMsg::SftpEntries(entries).encode(&mut w)?,
                        Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
                    }
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::AddForward { pane_id, rule } => {
            let mut w = write_stream;
            match forward_pane_connection(&registry, pane_id) {
                Ok(conn) => {
                    let list =
                        crate::daemon::ssh::SshManager::global().add_forward(pane_id, conn, &rule);
                    DaemonMsg::ForwardList(list).encode(&mut w)?;
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpOp { pane_id, op } => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, pane_id) {
                Ok(conn) => {
                    let result = crate::daemon::ssh::sftp::SftpManager::global().op(&conn, &op);
                    DaemonMsg::SftpOpResult(result).encode(&mut w)?;
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpTransferStart(spec) => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, spec.pane_id) {
                Ok(conn) => {
                    match crate::daemon::ssh::sftp::SftpManager::global()
                        .start_transfer(&conn, spec)
                    {
                        Ok(job_id) => DaemonMsg::SftpTransferStarted { job_id }.encode(&mut w)?,
                        Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
                    }
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpTransferCancel { job_id } => {
            let mut w = write_stream;
            let jobs = crate::daemon::ssh::sftp::SftpManager::global().cancel(job_id);
            DaemonMsg::SftpTransferProgress(jobs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SftpTransferList { pane_id } => {
            let mut w = write_stream;
            let jobs = crate::daemon::ssh::sftp::SftpManager::global().list_jobs(pane_id);
            DaemonMsg::SftpTransferProgress(jobs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::RemoveForward {
            pane_id,
            forward_id,
        } => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::SshManager::global().remove_forward(pane_id, forward_id);
            DaemonMsg::ForwardList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SetForwardEnabled {
            pane_id,
            forward_id,
            enabled,
        } => {
            let mut w = write_stream;
            // Only switching on needs the connection; switching off has to
            // work on a pane whose connection is already gone.
            let conn = match forward_pane_connection(&registry, pane_id) {
                Ok(conn) => Some(conn),
                Err(e) if enabled => {
                    DaemonMsg::Error(e).encode(&mut w)?;
                    return Ok(());
                }
                Err(_) => None,
            };
            match crate::daemon::ssh::SshManager::global()
                .set_forward_enabled(pane_id, conn, forward_id, enabled)
            {
                Ok(list) => DaemonMsg::ForwardList(list).encode(&mut w)?,
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::QueryProcs { pane_id } => {
            let mut w = write_stream;
            let procs = registry.get(pane_id).map(|p| p.procs()).unwrap_or_default();
            DaemonMsg::Procs(procs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SendInput { pane_id, bytes } => {
            let mut w = write_stream;
            match registry.get(pane_id) {
                Some(pane) if pane.alive() => {
                    pane.write_input(&bytes);
                    DaemonMsg::InputAck { pane_id }.encode(&mut w)?;
                }
                Some(_) => {
                    DaemonMsg::Error(format!("pane {pane_id} is not running")).encode(&mut w)?
                }
                None => DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::AgentEvent {
            pane_id,
            pid,
            event,
        } => {
            let mut w = write_stream;
            let applied = match registry.get(pane_id) {
                Some(pane) => pane.report_agent_event(pid, &event),
                None => Err(format!("no such pane {pane_id}")),
            };
            match applied {
                Ok(()) => DaemonMsg::InputAck { pane_id }.encode(&mut w)?,
                Err(message) => DaemonMsg::Error(message).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::ListForwards { pane_id } => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::SshManager::global().list_forwards(pane_id);
            DaemonMsg::ForwardList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::OnWorkspace(req) => {
            let mut w = write_stream;
            crate::daemon::ssh::workspace::handle(&req).encode(&mut w)?;
            Ok(())
        }

        other => {
            log::debug!("unexpected opening message: {other:?}");
            Ok(())
        }
    }
}

fn forward_pane_connection(
    registry: &Registry,
    pane_id: u64,
) -> Result<Arc<SshConnection>, String> {
    let pane = registry
        .get(pane_id)
        .ok_or_else(|| format!("no such pane {pane_id}"))?;
    pane.ssh_connection()
        .ok_or_else(|| "pane is not a ready native-ssh session".to_string())
}

/// A published id is not an ownership transfer: the caller may have closed its
/// window before reading it. Only a matching Attach on this Spawn connection
/// claims the new pane. Every earlier exit removes exactly this provisional id.
struct UnclaimedSpawn {
    pane: Arc<DaemonPane>,
    registry: Arc<Registry>,
    claimed: bool,
}

impl Drop for UnclaimedSpawn {
    fn drop(&mut self) {
        if !self.claimed {
            self.registry.remove(self.pane.id);
            self.pane.kill();
        }
    }
}

/// The per-connection projection flags every publish/stream entry takes:
/// the remote-clipboard relay, the graphics offload endpoint lease, and the
/// feature opt-ins the client negotiated in its hello. Bundled so the stream
/// entry points stay within the argument lint.
#[derive(Default)]
struct PublishOptions {
    allow_remote_clipboard_write: bool,
    graphics_endpoint: Option<u64>,
    pane_colors: bool,
    glyph_state: bool,
    glyph_render: bool,
    program_status: bool,
    viewport_attach: bool,
    multi_client: bool,
    since_seq: Option<u64>,
}

fn publish_spawn_with_glyphs(
    pane: Arc<DaemonPane>,
    mut read_stream: Stream,
    mut write_stream: Stream,
    registry: Arc<Registry>,
    await_claim: bool,
    provisional: bool,
    options: PublishOptions,
) -> anyhow::Result<()> {
    let PublishOptions {
        allow_remote_clipboard_write,
        graphics_endpoint,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
        since_seq: _,
    } = options;
    let id = pane.id;
    let mut claim = provisional.then(|| UnclaimedSpawn {
        pane: pane.clone(),
        registry: registry.clone(),
        claimed: false,
    });
    if await_claim {
        DaemonMsg::Spawned { pane_id: id }.encode(&mut write_stream)?;
        match ClientMsg::read(&mut read_stream)? {
            ClientMsg::Attach { pane_id, size, .. } if pane_id == id => pane.resize(size),
            _ => return Ok(()),
        }
    }
    if let Some(endpoint) = graphics_endpoint {
        return graphics_session::run(
            pane,
            read_stream,
            write_stream,
            registry,
            endpoint,
            graphics_session::SessionParams {
                observer: false,
                allow_clipboard: allow_remote_clipboard_write,
                ready: (!await_claim).then_some(DaemonMsg::Spawned { pane_id: id }),
                claim,
                pane_colors,
                glyph_state,
                glyph_render,
                program_status,
                viewport_attach,
                multi_client,
                since_seq: None,
            },
        );
    }
    // Attach the subscriber before publishing. If a short-lived child already
    // exited, replay still carries its final output/code, but it must not be
    // resurrected in the persistent registry. Unclaimed panes never enter
    // handoff snapshots while their ownership connection is still pending.
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let features = crate::daemon::pane::AttachFeatures {
        allow_remote_clipboard_write,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
    };
    let (epoch, conn_id, owned_gate) = if multi_client {
        let gate = Arc::new(crate::daemon::pane::subscriptions::OutputGate::new());
        let (epoch, conn_id) = pane.attach_with_conn(tx, Some(gate.clone()), features);
        (epoch, Some(conn_id), Some(gate))
    } else {
        (pane.attach_with_features(tx, features), None, None)
    };
    if pane.alive() {
        registry.insert(pane.clone());
    }
    // Without a claim round-trip, Spawned is the caller's readiness barrier:
    // another connection may address this pane as soon as it receives the id.
    if !await_claim {
        DaemonMsg::Spawned { pane_id: id }.encode(&mut write_stream)?;
    }
    if let Some(claim) = &mut claim {
        claim.claimed = true;
    }
    if let (Some(conn_id), Some(gate)) = (conn_id, owned_gate) {
        return run_multi_client_stream(
            pane,
            id,
            conn_id,
            rx,
            read_stream,
            write_stream,
            gate,
            registry,
        );
    }
    run_stream(pane, id, epoch, rx, read_stream, write_stream, registry)
}

fn stream_pane_with_attach(
    pane: Arc<DaemonPane>,
    id: u64,
    read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
    options: PublishOptions,
) -> anyhow::Result<()> {
    let PublishOptions {
        allow_remote_clipboard_write,
        graphics_endpoint,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
        since_seq: _,
    } = options;
    if let Some(endpoint) = graphics_endpoint {
        return graphics_session::run(
            pane,
            read_stream,
            write_stream,
            registry,
            endpoint,
            graphics_session::SessionParams {
                observer: false,
                allow_clipboard: allow_remote_clipboard_write,
                ready: None,
                claim: None,
                pane_colors,
                glyph_state,
                glyph_render,
                program_status,
                viewport_attach,
                multi_client,
                since_seq: None,
            },
        );
    }
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let features = crate::daemon::pane::AttachFeatures {
        allow_remote_clipboard_write,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
    };
    if multi_client {
        let gate = Arc::new(crate::daemon::pane::subscriptions::OutputGate::new());
        let (_epoch, conn_id) = pane.attach_with_conn(tx, Some(gate.clone()), features);
        return run_multi_client_stream(
            pane,
            id,
            conn_id,
            rx,
            read_stream,
            write_stream,
            gate,
            registry,
        );
    }
    let epoch = pane.attach_with_features(tx, features);
    run_stream(pane, id, epoch, rx, read_stream, write_stream, registry)
}

fn stream_pane(
    pane: Arc<DaemonPane>,
    id: u64,
    read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
    options: PublishOptions,
) -> anyhow::Result<()> {
    let PublishOptions {
        allow_remote_clipboard_write,
        graphics_endpoint,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
        since_seq: _,
    } = options;
    if let Some(endpoint) = graphics_endpoint {
        return graphics_session::run(
            pane,
            read_stream,
            write_stream,
            registry,
            endpoint,
            graphics_session::SessionParams {
                observer: false,
                allow_clipboard: allow_remote_clipboard_write,
                ready: None,
                claim: None,
                pane_colors,
                glyph_state,
                glyph_render,
                program_status,
                viewport_attach,
                multi_client,
                since_seq: None,
            },
        );
    }
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let features = crate::daemon::pane::AttachFeatures {
        allow_remote_clipboard_write,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
    };
    if multi_client {
        let gate = Arc::new(crate::daemon::pane::subscriptions::OutputGate::new());
        let (_epoch, conn_id) = pane.attach_with_conn(tx, Some(gate.clone()), features);
        return run_multi_client_stream(
            pane,
            id,
            conn_id,
            rx,
            read_stream,
            write_stream,
            gate,
            registry,
        );
    }
    let epoch = pane.attach_with_features(tx, features);
    run_stream(pane, id, epoch, rx, read_stream, write_stream, registry)
}

// Winsock shutdown does not reliably cancel a receive already in progress on
// another cloned handle. A bounded wait lets ownership loss retire that reader
// and its capacity lease even when the peer keeps its socket object alive.
const INPUT_RETIRE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

fn read_active_input<R: std::io::Read>(
    stream: &mut R,
    pending: &mut Vec<u8>,
    active: impl Fn() -> bool,
) -> std::io::Result<Option<ClientMsg>> {
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if !active() {
            return Ok(None);
        }
        if let Some((kind, payload)) = crate::daemon::protocol::take_frame(pending)? {
            return ClientMsg::from_frame(kind, payload).map(Some);
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
        // Keep the partial header/payload across timeout. Retrying read_exact
        // from a new frame would interpret its remaining bytes as a new header.
    }
}

fn stream_observer(
    pane: Arc<DaemonPane>,
    mut read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
    options: PublishOptions,
    replay_end: bool,
) -> anyhow::Result<()> {
    let PublishOptions {
        graphics_endpoint,
        pane_colors,
        glyph_state,
        glyph_render,
        program_status,
        viewport_attach,
        multi_client,
        since_seq,
        ..
    } = options;
    if let Some(endpoint) = graphics_endpoint {
        return graphics_session::run(
            pane,
            read_stream,
            write_stream,
            registry,
            endpoint,
            graphics_session::SessionParams {
                observer: true,
                allow_clipboard: false,
                ready: None,
                claim: None,
                pane_colors,
                glyph_state,
                glyph_render: if multi_client { glyph_render } else { false },
                program_status,
                viewport_attach,
                multi_client,
                since_seq,
            },
        );
    }
    read_stream.set_read_timeout(Some(INPUT_RETIRE_WAIT))?;
    // The pane holds the channel's only sender, and refusals go through it,
    // so an observer the pane drops at its budget loses its stream: the writer
    // runs dry and shuts the read below down, rather than the client sitting
    // on a connection nothing will ever be sent down again.
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let gate = Arc::new(crate::daemon::pane::subscriptions::OutputGate::new());
    let features = crate::daemon::pane::ObserveFeatures {
        pane_colors,
        glyph_state,
        glyph_render: if multi_client { glyph_render } else { false },
        program_status,
        replay_end,
        viewport_attach,
        multi_client,
        since_seq,
    };
    if multi_client {
        let pane_id = pane.id;
        let (_observer_id, conn_id) = pane.observe_with_conn(tx, gate.clone(), features);
        return run_multi_client_stream(
            pane,
            pane_id,
            conn_id,
            rx,
            read_stream,
            write_stream,
            gate,
            registry,
        );
    }
    let observer_id = pane.observe_with_features(tx, gate.clone(), features);
    let writer = spawn_writer(rx, write_stream, gate);

    observe_loop(
        &mut read_stream,
        || !writer.is_finished(),
        |msg| pane.tell_observer(observer_id, msg),
        |before_seq, max_bytes| pane.send_observer_history_page(observer_id, before_seq, max_bytes),
    );

    pane.unobserve(observer_id);
    let _ = writer.join();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_multi_client_stream(
    pane: Arc<DaemonPane>,
    id: u64,
    conn_id: u64,
    rx: Receiver<DaemonMsg>,
    mut read_stream: Stream,
    write_stream: Stream,
    gate: Arc<crate::daemon::pane::subscriptions::OutputGate>,
    registry: Arc<Registry>,
) -> anyhow::Result<()> {
    use crate::daemon::pane::SessionRole;

    if let Err(error) = read_stream.set_read_timeout(Some(INPUT_RETIRE_WAIT)) {
        pane.detach_conn(conn_id);
        return Err(error.into());
    }
    let writer = spawn_writer(rx, write_stream, gate);

    let mut killed = false;
    let mut pending: Vec<u8> = Vec::new();
    'conn: while let Ok(Some(msg)) = read_active_input(&mut read_stream, &mut pending, || {
        !writer.is_finished() && pane.role_of_conn(conn_id).is_some()
    }) {
        match msg {
            ClientMsg::TakeControl {
                allow_remote_clipboard_write,
            } => {
                if pane
                    .take_control_by_conn(conn_id, allow_remote_clipboard_write)
                    .is_none()
                {
                    break 'conn;
                }
            }
            ClientMsg::Input(bytes) => match pane.role_of_conn(conn_id) {
                Some(SessionRole::Controller(_)) => pane.write_input(&bytes),
                Some(SessionRole::Observer(obs_id)) => {
                    if !pane.tell_observer(
                        obs_id,
                        DaemonMsg::Error(
                            "this connection is a read-only observer; take control to write".into(),
                        ),
                    ) {
                        break 'conn;
                    }
                }
                None => break 'conn,
            },
            ClientMsg::Resize(size) => match pane.role_of_conn(conn_id) {
                Some(SessionRole::Controller(_)) => pane.resize(size),
                Some(SessionRole::Observer(obs_id)) => {
                    if !pane.tell_observer(
                        obs_id,
                        DaemonMsg::Error(
                            "this connection is a read-only observer; take control to resize"
                                .into(),
                        ),
                    ) {
                        break 'conn;
                    }
                }
                None => break 'conn,
            },
            ClientMsg::ClearPresentation { history } => match pane.role_of_conn(conn_id) {
                Some(SessionRole::Controller(_)) => pane.clear_presentation(history),
                Some(SessionRole::Observer(obs_id)) => {
                    if !pane.tell_observer(
                        obs_id,
                        DaemonMsg::Error(
                            "this connection is a read-only observer; take control to write".into(),
                        ),
                    ) {
                        break 'conn;
                    }
                }
                None => break 'conn,
            },
            ClientMsg::HistoryPageRequest {
                before_seq,
                max_bytes,
            } => match pane.role_of_conn(conn_id) {
                Some(SessionRole::Controller(epoch)) => {
                    pane.send_history_page(epoch, before_seq, max_bytes);
                }
                Some(SessionRole::Observer(obs_id)) => {
                    if !pane.send_observer_history_page(obs_id, before_seq, max_bytes) {
                        break 'conn;
                    }
                }
                None => break 'conn,
            },
            ClientMsg::GlyphQueryResult { token, cp, system } => {
                if let Some(SessionRole::Controller(epoch)) = pane.role_of_conn(conn_id) {
                    pane.answer_glyph_query(epoch, token, cp, system);
                }
            }
            ClientMsg::AuthResponse {
                request_id,
                response,
            } => {
                if matches!(pane.role_of_conn(conn_id), Some(SessionRole::Controller(_))) {
                    pane.deliver_auth_response(request_id, response);
                }
            }
            ClientMsg::Detach => break 'conn,
            ClientMsg::Kill { pane_id } => match pane.role_of_conn(conn_id) {
                Some(SessionRole::Controller(_)) => {
                    if pane_id == id {
                        killed = true;
                        break 'conn;
                    }
                    kill_pane(&registry, pane_id);
                }
                Some(SessionRole::Observer(obs_id)) => {
                    if !pane.tell_observer(
                        obs_id,
                        DaemonMsg::Error(
                            "this connection is a read-only observer; take control to kill".into(),
                        ),
                    ) {
                        break 'conn;
                    }
                }
                None => break 'conn,
            },
            _ => {}
        }
    }

    let reclaimable = pane.detach_conn(conn_id);
    let _ = writer.join();

    if killed {
        kill_pane(&registry, id);
    } else if reclaimable {
        registry.remove(id);
    }
    Ok(())
}

fn observe_loop<R: std::io::Read>(
    read_stream: &mut R,
    active: impl Fn() -> bool,
    mut refuse: impl FnMut(DaemonMsg) -> bool,
    mut history_page: impl FnMut(u64, u32) -> bool,
) {
    let mut pending = Vec::new();
    while let Ok(Some(message)) = read_active_input(read_stream, &mut pending, &active) {
        match message {
            ClientMsg::Input(_) | ClientMsg::Resize(_) | ClientMsg::ClearPresentation { .. } => {
                if !refuse(DaemonMsg::Error(
                    "this connection is a read-only observer; attach to write".to_string(),
                )) {
                    break;
                }
            }
            ClientMsg::HistoryPageRequest {
                before_seq,
                max_bytes,
            } => {
                if !history_page(before_seq, max_bytes) {
                    break;
                }
            }
            ClientMsg::Detach => break,
            _ => {}
        }
    }
}

fn run_stream(
    pane: Arc<DaemonPane>,
    id: u64,
    epoch: u64,
    rx: Receiver<DaemonMsg>,
    mut read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
) -> anyhow::Result<()> {
    if let Err(error) = read_stream.set_read_timeout(Some(INPUT_RETIRE_WAIT)) {
        pane.detach(epoch);
        return Err(error.into());
    }
    // Ownership is checked after each bounded read as well as before applying
    // input, so Windows cannot leave a displaced reader and lease parked.
    let writer = spawn_writer(rx, write_stream, pane.gate());

    let mut killed = false;
    let mut pending: Vec<u8> = Vec::new();
    'conn: while let Ok(Some(msg)) =
        read_active_input(&mut read_stream, &mut pending, || pane.controls(epoch))
    {
        match msg {
            ClientMsg::Input(bytes) => {
                if !pane.controls(epoch) {
                    break 'conn;
                }
                pane.write_input(&bytes);
            }
            ClientMsg::ClearPresentation { history } => {
                if !pane.controls(epoch) {
                    break 'conn;
                }
                pane.clear_presentation(history);
            }
            ClientMsg::Resize(size) => {
                if !pane.controls(epoch) {
                    break 'conn;
                }
                pane.resize(size);
            }
            ClientMsg::GlyphQueryResult { token, cp, system } => {
                if !pane.controls(epoch) {
                    break 'conn;
                }
                pane.answer_glyph_query(epoch, token, cp, system);
            }
            ClientMsg::HistoryPageRequest {
                before_seq,
                max_bytes,
            } => {
                if !pane.controls(epoch) {
                    break 'conn;
                }
                pane.send_history_page(epoch, before_seq, max_bytes);
            }
            ClientMsg::AuthResponse {
                request_id,
                response,
            } => pane.deliver_auth_response(request_id, response),
            ClientMsg::Detach => break 'conn,
            ClientMsg::Kill { pane_id } => {
                if pane_id == id {
                    killed = true;
                    break 'conn;
                }
                kill_pane(&registry, pane_id);
            }
            _ => {}
        }
    }

    // Asked after the loop, before detach clears the seat: whoever no longer
    // holds the epoch was preempted rather than having hung up on their own.
    let displaced = !pane.controls(epoch);
    let reclaimable = pane.detach(epoch);
    if displaced {
        let _ = read_stream.shutdown(std::net::Shutdown::Both);
    }
    let _ = writer.join();

    if killed {
        kill_pane(&registry, id);
    } else if reclaimable {
        registry.remove(id);
    }
    Ok(())
}

const OUTPUT_COALESCE_CAP: usize = 256 * 1024;

pub(crate) fn spawn_writer(
    rx: Receiver<DaemonMsg>,
    mut write_stream: Stream,
    gate: Arc<crate::daemon::pane::subscriptions::OutputGate>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("lyrel-daemon-writer".to_string())
        .spawn(move || {
            crate::core::threads::promote_to_user_interactive();
            let mut carried: Option<DaemonMsg> = None;
            loop {
                let msg = match carried.take() {
                    Some(m) => m,
                    None => match rx.recv() {
                        Ok(m) => m,
                        Err(_) => break,
                    },
                };
                let msg = if let DaemonMsg::Output(mut buf) = msg {
                    while buf.len() < OUTPUT_COALESCE_CAP {
                        match rx.try_recv() {
                            Ok(DaemonMsg::Output(more)) => buf.extend_from_slice(&more),
                            Ok(other) => {
                                carried = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    DaemonMsg::Output(buf)
                } else {
                    msg
                };
                let drained = crate::daemon::pane::subscriptions::gated_len(&msg);
                let write_ok = msg.encode(&mut write_stream).is_ok();
                if drained > 0 {
                    gate.sub(drained);
                }
                if !write_ok {
                    break;
                }
                let _ = write_stream.flush();
            }
            // End both directions after channel closure or a write failure.
            // Close Write first so the peer observes orderly EOF immediately
            // even on XNU/macOS where Shutdown::Read waits in sorflush() for
            // any active soreceive() to release SB_LOCK; then close Read to
            // unblock or retire the local reader.
            let _ = write_stream.shutdown(std::net::Shutdown::Write);
            let _ = write_stream.shutdown(std::net::Shutdown::Read);
        })
        .expect("spawn daemon writer thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_id_is_monotonic_from_one() {
        let reg = Registry::new();
        assert_eq!(reg.alloc_id(), 1);
        assert_eq!(reg.alloc_id(), 2);
        assert_eq!(reg.alloc_id(), 3);
    }

    #[test]
    fn pane_ids_never_alias_what_the_persisted_tree_references() {
        use crate::core::machine::{MachineStore, PaneSeed};
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join("machine.json"));
        let ws = store.workspace_create(None, None, None).unwrap();
        store
            .tab_create(ws.id, None, PaneSeed::bare(7), None, None)
            .unwrap();

        let reg = Registry::new();
        reg.seed_ids_past(&store.machine());
        assert_eq!(reg.alloc_id(), 8, "past the highest id the tree names");

        reg.seed_ids_past(&store.machine());
        assert_eq!(reg.alloc_id(), 9);
    }

    #[test]
    fn a_tree_naming_the_maximum_pane_id_does_not_panic_the_seed() {
        use crate::core::machine::{Machine, PaneRecord};
        let reg = Registry::new();
        reg.seed_ids_past(&Machine {
            workspaces: Vec::new(),
            panes: vec![PaneRecord::new(u64::MAX)],
        });
        assert_eq!(reg.alloc_id(), u64::MAX);
    }

    #[test]
    fn empty_registry_get_remove_list_are_empty() {
        let reg = Registry::new();
        assert!(reg.get(1).is_none());
        assert!(reg.remove(1).is_none());
        assert!(reg.list().is_empty());
    }

    #[test]
    fn an_empty_registry_serves_empty_aggregates() {
        use crate::host::server::PaneDirectory as _;
        let reg = Registry::new();
        assert_eq!(reg.pane_count(), 0);
        assert!(reg.agent_states().is_empty());
    }

    #[test]
    fn the_observer_loop_refuses_writes_and_honors_detach() {
        let size = crate::daemon::protocol::WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 17,
        };
        let mut wire = Vec::new();
        ClientMsg::Input(b"echo hijack\r".to_vec())
            .encode(&mut wire)
            .unwrap();
        ClientMsg::Resize(size).encode(&mut wire).unwrap();
        ClientMsg::ClearPresentation { history: true }
            .encode(&mut wire)
            .unwrap();
        ClientMsg::QueryProcs { pane_id: 1 }
            .encode(&mut wire)
            .unwrap();
        ClientMsg::Detach.encode(&mut wire).unwrap();
        ClientMsg::Input(b"too late".to_vec())
            .encode(&mut wire)
            .unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        observe_loop(
            &mut std::io::Cursor::new(wire),
            || true,
            |m| tx.send(m).is_ok(),
            |_, _| true,
        );
        drop(tx);

        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer's Input must be answered with an Error, not forwarded"
        );
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer's Resize must be answered with an Error, not applied"
        );
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer cannot clear the controller's presentation or history"
        );
        assert!(
            rx.try_recv().is_err(),
            "Detach ends the loop; frames after it are never read"
        );
    }

    #[test]
    fn the_observer_loop_ends_at_stream_eof() {
        let (tx, rx) = std::sync::mpsc::channel();
        observe_loop(
            &mut std::io::Cursor::new(Vec::<u8>::new()),
            || true,
            |m| tx.send(m).is_ok(),
            |_, _| true,
        );
        drop(tx);
        assert!(rx.try_recv().is_err());
    }

    #[cfg(unix)]
    mod conn {
        use super::super::{
            INPUT_RETIRE_WAIT, OUTPUT_COALESCE_CAP, Registry, handle_conn, spawn_writer,
        };
        use crate::daemon::protocol::{ClientMsg, DaemonMsg, WinSize};
        use std::os::unix::net::UnixStream;
        use std::sync::{Arc, mpsc};
        use std::thread;

        const SIZE: WinSize = WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 17,
        };

        fn serve() -> (UnixStream, thread::JoinHandle<()>) {
            let (client, server) = UnixStream::pair().unwrap();
            let reg = Arc::new(Registry::new());
            let h = thread::spawn(move || {
                let _ = handle_conn(server, reg);
            });
            (client, h)
        }

        #[test]
        fn list_on_empty_registry_replies_with_empty_pane_list() {
            let (mut client, h) = serve();
            ClientMsg::List.encode(&mut client).unwrap();
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::PaneList(vec![])
            );
            h.join().unwrap();
        }

        #[test]
        fn attach_to_missing_pane_reports_error() {
            let (mut client, h) = serve();
            crate::daemon::protocol::negotiate_pane(&mut client).unwrap();
            ClientMsg::Attach {
                pane_id: 999,
                size: SIZE,
                allow_remote_clipboard_write: false,
            }
            .encode(&mut client)
            .unwrap();
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Error(msg) => assert!(msg.contains("999"), "error names the id"),
                other => panic!("expected Error, got {other:?}"),
            }
            h.join().unwrap();
        }

        #[test]
        fn observe_of_a_missing_pane_reports_error() {
            let (mut client, h) = serve();
            crate::daemon::protocol::negotiate_pane(&mut client).unwrap();
            ClientMsg::Observe {
                pane_id: 999,
                size: SIZE,
            }
            .encode(&mut client)
            .unwrap();
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Error(msg) => assert!(msg.contains("999"), "error names the id"),
                other => panic!("expected Error, got {other:?}"),
            }
            h.join().unwrap();
        }

        #[test]
        fn kill_unknown_pane_closes_without_reply() {
            let (mut client, h) = serve();
            ClientMsg::Kill { pane_id: 123 }
                .encode(&mut client)
                .unwrap();
            assert!(DaemonMsg::read(&mut client).is_err());
            h.join().unwrap();
        }

        #[test]
        fn unexpected_opening_message_is_ignored_and_closed() {
            let (mut client, h) = serve();
            ClientMsg::Resize(SIZE).encode(&mut client).unwrap();
            assert!(DaemonMsg::read(&mut client).is_err());
            h.join().unwrap();
        }

        #[test]
        fn spawn_writer_frames_messages_then_exits_on_channel_close() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            tx.send(DaemonMsg::Output(b"hi".to_vec())).unwrap();
            tx.send(DaemonMsg::Exited { code: Some(0) }).unwrap();
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"hi".to_vec())
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Exited { code: Some(0) }
            );

            drop(tx);
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_coalesces_queued_outputs_into_one_frame() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            tx.send(DaemonMsg::Output(b"one".to_vec())).unwrap();
            tx.send(DaemonMsg::Output(b"two".to_vec())).unwrap();
            tx.send(DaemonMsg::Output(b"three".to_vec())).unwrap();
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"onetwothree".to_vec()),
                "queued Outputs must merge into one frame, bytes in send order"
            );
            assert!(DaemonMsg::read(&mut client).is_err());
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_splits_output_backlog_at_the_coalesce_cap() {
            const CHUNK: usize = 64 * 1024;
            let chunks: Vec<Vec<u8>> = (0u8..6).map(|i| vec![i; CHUNK]).collect();
            let expected: Vec<u8> = chunks.concat();

            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            for chunk in &chunks {
                tx.send(DaemonMsg::Output(chunk.clone())).unwrap();
            }
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            let mut frames: Vec<Vec<u8>> = Vec::new();
            loop {
                match DaemonMsg::read(&mut client) {
                    Ok(DaemonMsg::Output(bytes)) => frames.push(bytes),
                    Ok(other) => panic!("expected only Output frames, got {other:?}"),
                    Err(_) => break,
                }
            }
            writer.join().unwrap();

            assert!(
                frames.len() >= 2,
                "a backlog over the cap must be split into multiple frames, got {}",
                frames.len()
            );
            for frame in &frames {
                assert!(
                    frame.len() <= OUTPUT_COALESCE_CAP + CHUNK,
                    "frame of {} bytes exceeds the cap by more than one message",
                    frame.len()
                );
            }
            assert_eq!(frames.concat(), expected, "no bytes lost or reordered");
        }

        #[test]
        fn spawn_writer_does_not_coalesce_outputs_across_a_non_output_message() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            tx.send(DaemonMsg::Output(b"before".to_vec())).unwrap();
            tx.send(DaemonMsg::Exited { code: Some(0) }).unwrap();
            tx.send(DaemonMsg::Output(b"after".to_vec())).unwrap();
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"before".to_vec()),
                "the first Output must not absorb bytes from beyond the Exited"
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Exited { code: Some(0) },
                "the interrupting message keeps its place in the sequence"
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"after".to_vec())
            );
            assert!(DaemonMsg::read(&mut client).is_err());
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_exits_on_write_failure_while_sender_is_alive() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let (client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            drop(client);

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !writer.is_finished() && std::time::Instant::now() < deadline {
                let _ = tx.send(DaemonMsg::Output(b"into the void".to_vec()));
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                writer.is_finished(),
                "writer must exit once the socket write fails, without waiting for channel close"
            );
            writer.join().unwrap();
            drop(tx);
        }

        #[test]
        fn a_closed_writer_channel_wakes_the_controller_parked_in_read() {
            let (client, server) = UnixStream::pair().unwrap();
            let mut reader = server.try_clone().expect("clone the read half");
            // Match run_stream's bounded read timeout: on XNU/macOS,
            // shutdown(SHUT_RD) waits in sorflush() for an active soreceive()
            // to release SB_LOCK before marking the socket cantrcvmore.
            reader
                .set_read_timeout(Some(INPUT_RETIRE_WAIT))
                .expect("set bounded read timeout");
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let writer = spawn_writer(
                rx,
                server,
                Arc::new(crate::daemon::pane::subscriptions::OutputGate::new()),
            );

            // Exactly where run_stream sits between frames.
            let parked = thread::spawn(move || {
                let mut buf = [0u8; 64];
                loop {
                    match std::io::Read::read(&mut reader, &mut buf) {
                        Ok(n) => return Some(n),
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock
                                    | std::io::ErrorKind::TimedOut
                                    | std::io::ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => return None,
                    }
                }
            });

            // A handover: the pane seats a new controller and drops this one's
            // Sender. Nothing else happens — no poll, no timeout.
            drop(tx);

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !parked.is_finished() && std::time::Instant::now() < deadline {
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                parked.is_finished(),
                "a displaced controller must be woken by the writer's shutdown; \
                 if this hangs, run_stream is back to polling for the handover"
            );
            assert_eq!(
                parked.join().unwrap(),
                Some(0),
                "the woken read must report EOF, not a partial frame"
            );
            writer.join().unwrap();
            drop(client);
        }
    }
}

#[cfg(test)]
mod spawn_claim_tests {
    use super::*;
    use crate::daemon::protocol::WinSize;

    const SIZE: WinSize = WinSize {
        cols: 80,
        rows: 24,
        cell_w: 8,
        cell_h: 17,
    };

    fn pin_config_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-covtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        crate::core::config::set_config_dir(dir.clone());
        dir
    }

    fn pair() -> (Stream, Stream) {
        #[cfg(unix)]
        {
            std::os::unix::net::UnixStream::pair().unwrap()
        }
        #[cfg(windows)]
        {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, _) = listener.accept().unwrap();
            (client, server)
        }
    }

    fn pane(id: u64) -> Arc<DaemonPane> {
        let directory = pin_config_dir();
        DaemonPane::spawn(
            id,
            crate::daemon::pane::PaneSpawnSpec {
                cwd: Some(directory),
                size: SIZE,
                shell: Some(crate::daemon::protocol::ShellSpec {
                    program: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
                    args: if cfg!(windows) {
                        vec!["/d".into()]
                    } else {
                        vec![]
                    },
                    args_are_lyrel_defaults: false,
                }),
            },
            None,
            None,
            None,
            false,
            || {},
        )
        .expect("a real PTY-backed pane")
    }

    #[test]
    fn an_unclaimed_spawn_is_reclaimed_at_every_disconnect_boundary() {
        for phase in 0..3 {
            let registry = Arc::new(Registry::new());
            let provisional = pane(71);
            let unrelated = pane(72);
            registry.insert(unrelated.clone());
            let (mut client, server) = pair();
            if phase == 0 {
                client.shutdown(std::net::Shutdown::Both).unwrap();
            }
            let worker = {
                let registry = registry.clone();
                let provisional = provisional.clone();
                std::thread::spawn(move || {
                    publish_spawn_with_glyphs(
                        provisional,
                        server.try_clone().unwrap(),
                        server,
                        registry,
                        true,
                        true,
                        PublishOptions {
                            allow_remote_clipboard_write: false,
                            graphics_endpoint: None,
                            pane_colors: false,
                            glyph_state: false,
                            glyph_render: false,
                            program_status: false,
                            viewport_attach: false,
                            ..Default::default()
                        },
                    )
                })
            };
            if phase == 1 {
                // Publication may have succeeded in the kernel, but nobody
                // consumed the result or claimed the pane.
                let mut prefix = [0u8; 1];
                std::io::Read::read_exact(&mut client, &mut prefix).unwrap();
                assert!(
                    registry.get(71).is_none(),
                    "unclaimed panes must not enter handoff state"
                );
                client.shutdown(std::net::Shutdown::Both).unwrap();
            } else if phase == 2 {
                assert_eq!(
                    DaemonMsg::read(&mut client).unwrap(),
                    DaemonMsg::Spawned { pane_id: 71 }
                );
                assert!(registry.get(71).is_none());
                client.shutdown(std::net::Shutdown::Both).unwrap();
            }
            let _ = worker.join().unwrap();
            assert!(registry.get(71).is_none(), "phase {phase} left an orphan");
            assert!(registry.get(72).is_some(), "only the new pane is reclaimed");
            unrelated.kill();
        }
    }

    #[test]
    fn a_spawn_claim_cannot_name_another_pane() {
        let registry = Arc::new(Registry::new());
        let provisional = pane(73);
        let unrelated = pane(74);
        registry.insert(unrelated.clone());
        let (mut client, server) = pair();
        let worker = {
            let registry = registry.clone();
            std::thread::spawn(move || {
                publish_spawn_with_glyphs(
                    provisional,
                    server.try_clone().unwrap(),
                    server,
                    registry,
                    true,
                    true,
                    PublishOptions {
                        allow_remote_clipboard_write: false,
                        graphics_endpoint: None,
                        pane_colors: false,
                        glyph_state: false,
                        glyph_render: false,
                        program_status: false,
                        viewport_attach: false,
                        ..Default::default()
                    },
                )
            })
        };
        assert_eq!(
            DaemonMsg::read(&mut client).unwrap(),
            DaemonMsg::Spawned { pane_id: 73 }
        );
        ClientMsg::Attach {
            pane_id: 74,
            size: SIZE,
            allow_remote_clipboard_write: false,
        }
        .encode(&mut client)
        .unwrap();
        worker.join().unwrap().unwrap();
        assert!(registry.get(73).is_none());
        assert!(registry.get(74).is_some());
        unrelated.kill();
    }

    #[test]
    fn a_claimed_spawn_keeps_the_existing_persistent_detach_contract() {
        let registry = Arc::new(Registry::new());
        let provisional = pane(75);
        let (mut client, server) = pair();
        let worker = {
            let registry = registry.clone();
            let provisional = provisional.clone();
            std::thread::spawn(move || {
                publish_spawn_with_glyphs(
                    provisional,
                    server.try_clone().unwrap(),
                    server,
                    registry,
                    true,
                    true,
                    PublishOptions {
                        allow_remote_clipboard_write: false,
                        graphics_endpoint: None,
                        pane_colors: false,
                        glyph_state: false,
                        glyph_render: false,
                        program_status: false,
                        viewport_attach: false,
                        ..Default::default()
                    },
                )
            })
        };
        assert_eq!(
            DaemonMsg::read(&mut client).unwrap(),
            DaemonMsg::Spawned { pane_id: 75 }
        );
        ClientMsg::Attach {
            pane_id: 75,
            size: SIZE,
            allow_remote_clipboard_write: false,
        }
        .encode(&mut client)
        .unwrap();
        ClientMsg::Detach.encode(&mut client).unwrap();
        // Drain the real replay so the production writer can finish.
        while DaemonMsg::read(&mut client).is_ok() {}
        worker.join().unwrap().unwrap();
        assert!(
            registry.get(75).is_some(),
            "a landed pane remains persistent"
        );
        provisional.kill();
    }

    #[test]
    fn a_pane_that_exits_before_claim_replays_its_tail_without_being_registered() {
        let directory = pin_config_dir();
        let shell = crate::daemon::protocol::ShellSpec {
            program: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
            args: if cfg!(windows) {
                vec![
                    "/d".into(),
                    "/c".into(),
                    "echo claim-tail&&exit /b 7".into(),
                ]
            } else {
                vec!["-c".into(), "printf claim-tail; exit 7".into()]
            },
            args_are_lyrel_defaults: false,
        };
        let pane = DaemonPane::spawn(
            76,
            crate::daemon::pane::PaneSpawnSpec {
                cwd: Some(directory),
                size: SIZE,
                shell: Some(shell),
            },
            None,
            None,
            None,
            false,
            || {},
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while pane.alive() {
            assert!(
                std::time::Instant::now() < deadline,
                "one-shot child did not exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let registry = Arc::new(Registry::new());
        let (mut client, server) = pair();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let registry_task = registry.clone();
        let worker = std::thread::spawn(move || {
            publish_spawn_with_glyphs(
                pane,
                server.try_clone().unwrap(),
                server,
                registry_task,
                true,
                true,
                PublishOptions {
                    allow_remote_clipboard_write: false,
                    graphics_endpoint: None,
                    pane_colors: false,
                    glyph_state: false,
                    glyph_render: false,
                    program_status: false,
                    viewport_attach: false,
                    ..Default::default()
                },
            )
        });
        assert_eq!(
            DaemonMsg::read(&mut client).unwrap(),
            DaemonMsg::Spawned { pane_id: 76 }
        );
        ClientMsg::Attach {
            pane_id: 76,
            size: SIZE,
            allow_remote_clipboard_write: false,
        }
        .encode(&mut client)
        .unwrap();
        let mut output = Vec::new();
        let code = loop {
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => output.extend(bytes),
                DaemonMsg::Exited { code } => break code,
                _ => {}
            }
        };
        ClientMsg::Detach.encode(&mut client).unwrap();
        while DaemonMsg::read(&mut client).is_ok() {}
        worker.join().unwrap().unwrap();
        assert_eq!(code, Some(7));
        assert!(
            output
                .windows(b"claim-tail".len())
                .any(|bytes| bytes == b"claim-tail")
        );
        assert!(
            registry.get(76).is_none(),
            "an exited provisional pane was resurrected"
        );
    }

    #[test]
    fn scheduled_snapshot_marks_generation_saved_only_after_write_succeeds() {
        let p = pane(77);
        let panes = vec![Arc::clone(&p)];
        let mut marks = HashMap::new();
        let mut attempts = 0usize;

        // First pass fails: mark must NOT be recorded so the pane stays dirty.
        flush_dirty_snapshots_with(&panes, &mut marks, |id, _, _| {
            assert_eq!(id, 77);
            attempts += 1;
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated snapshot write fault",
            ))
        });
        assert_eq!(attempts, 1);
        assert!(
            !marks.contains_key(&77),
            "a failed scheduled write must leave the pane dirty for retry"
        );

        // Second pass retries because the generation was not marked saved.
        flush_dirty_snapshots_with(&panes, &mut marks, |id, _, _| {
            assert_eq!(id, 77);
            attempts += 1;
            Ok(())
        });
        assert_eq!(attempts, 2);
        let saved_mark = marks
            .get(&77)
            .copied()
            .expect("successful write must record the saved generation");
        assert_eq!(saved_mark, p.scrollback_mark());

        // Third pass with unchanged generation skips writing.
        flush_dirty_snapshots_with(&panes, &mut marks, |_, _, _| {
            attempts += 1;
            Ok(())
        });
        assert_eq!(
            attempts, 2,
            "an unchanged saved generation must not be written again"
        );
        p.kill();
    }
}

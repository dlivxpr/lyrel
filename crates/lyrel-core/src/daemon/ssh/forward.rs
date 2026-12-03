use std::collections::HashMap;
use std::io;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::core::session::WorkspaceId;
use crate::daemon::protocol::{
    ForwardState, ForwardStatus, LoopbackForward, ManagedForward, NativeSshSpec, SshForwardKind,
    SshForwardRule,
};

use super::session::SshConnection;
use super::{ConnectionKey, SshManager};

async fn accept_retrying(listener: &TcpListener) -> Option<(TcpStream, std::net::SocketAddr)> {
    let mut failures = 0u32;
    loop {
        match listener.accept().await {
            Ok(pair) => return Some(pair),
            Err(_) if failures >= 10 => return None,
            Err(_) => {
                failures += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50 << failures.min(5))).await;
            }
        }
    }
}

pub(super) async fn bridge<A, B>(a: A, b: B) -> io::Result<()>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut ar, mut aw) = tokio::io::split(a);
    let (mut br, mut bw) = tokio::io::split(b);

    let a_to_b = async {
        tokio::io::copy(&mut ar, &mut bw).await?;
        bw.shutdown().await
    };
    let b_to_a = async {
        tokio::io::copy(&mut br, &mut aw).await?;
        aw.shutdown().await
    };

    tokio::try_join!(a_to_b, b_to_a)?;
    Ok(())
}

pub(super) async fn socks5_negotiate<S>(s: &mut S) -> io::Result<(String, u16)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    if head[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported SOCKS version (only SOCKS5 is accepted)",
        ));
    }
    let nmethods = head[1] as usize;
    let mut methods = vec![0u8; nmethods];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        let _ = s.write_all(&[0x05, 0xFF]).await;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SOCKS5 client offered no no-auth method",
        ));
    }
    s.write_all(&[0x05, 0x00]).await?;

    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SOCKS5 request had wrong version",
        ));
    }
    if req[1] != 0x01 {
        socks5_reply(s, 0x07).await?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SOCKS5 command not supported (only CONNECT)",
        ));
    }
    let host = match req[3] {
        0x01 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            Ipv4Addr::from(a).to_string()
        }
        0x04 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a).await?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            s.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            s.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "SOCKS5 domain not UTF-8")
            })?
        }
        other => {
            socks5_reply(s, 0x08).await?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("SOCKS5 unsupported address type {other}"),
            ));
        }
    };
    let mut port = [0u8; 2];
    s.read_exact(&mut port).await?;
    Ok((host, u16::from_be_bytes(port)))
}

pub(super) async fn socks5_reply<S>(s: &mut S, rep: u8) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    s.write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
}

#[derive(Clone, Default)]
pub struct RemoteForwardTable {
    inner: Arc<Mutex<HashMap<(String, u16), (String, u16)>>>,
}

impl RemoteForwardTable {
    pub(super) fn register(
        &self,
        bind_host: &str,
        bind_port: u16,
        target_host: &str,
        target_port: u16,
    ) -> bool {
        match self
            .inner
            .lock()
            .unwrap()
            .entry((bind_host.to_string(), bind_port))
        {
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((target_host.to_string(), target_port));
                true
            }
        }
    }

    pub(super) fn unregister(&self, bind_host: &str, bind_port: u16) {
        self.inner
            .lock()
            .unwrap()
            .remove(&(bind_host.to_string(), bind_port));
    }

    pub(super) fn rekey(&self, bind_host: &str, from_port: u16, to_port: u16) {
        let mut map = self.inner.lock().unwrap();
        if let Some(target) = map.remove(&(bind_host.to_string(), from_port)) {
            map.insert((bind_host.to_string(), to_port), target);
        }
    }

    pub(super) fn lookup(
        &self,
        connected_address: &str,
        connected_port: u16,
    ) -> Option<(String, u16)> {
        let map = self.inner.lock().unwrap();
        if let Some(t) = map.get(&(connected_address.to_string(), connected_port)) {
            return Some(t.clone());
        }
        let mut same_port = map.iter().filter(|((_, p), _)| *p == connected_port);
        match (same_port.next(), same_port.next()) {
            (Some((_, t)), None) => Some(t.clone()),
            _ => None,
        }
    }
}

enum ForwardCancel {
    Task(JoinHandle<()>),
    Remote {
        conn: Weak<SshConnection>,
        bind_host: String,
        bind_port: u16,
        watcher: JoinHandle<()>,
    },
    None,
}

/// A forward's live lifecycle state, shared with the accept loop or carrier
/// watcher that owns the underlying listener.
type SharedState = Arc<Mutex<ForwardState>>;

/// Why a forward's accept loop stopped.
enum LoopExit {
    /// `accept()` failed over and over: the listening socket is no longer
    /// usable, so nothing can even reach the forward any more.
    ListenerLost,
    /// The SSH transport went away unexpectedly. The local listener is dropped
    /// so its port is released and the forward waits to recover on reconnect.
    ConnectionLost,
}

fn loop_exit_state(exit: LoopExit) -> ForwardState {
    match exit {
        LoopExit::ListenerLost => ForwardState::Ended {
            reason: "stopped: the listening socket closed".to_string(),
        },
        LoopExit::ConnectionLost => ForwardState::WaitingToReconnect,
    }
}

/// Project structured [`ForwardState`] onto the legacy two-variant
/// [`ForwardStatus`] so older peers still decode frames cleanly.
fn status_from_state(state: &ForwardState) -> ForwardStatus {
    match state {
        ForwardState::Active => ForwardStatus::Listening,
        ForwardState::WaitingToReconnect => {
            ForwardStatus::Error("waiting to reconnect".to_string())
        }
        ForwardState::PortConflict {
            requested_port,
            reason,
        } => ForwardStatus::Error(format!("port {requested_port} is occupied: {reason}")),
        ForwardState::Disabled => ForwardStatus::Error("disabled".to_string()),
        ForwardState::Ended { reason } => ForwardStatus::Error(if reason.is_empty() {
            "ended".to_string()
        } else {
            reason.clone()
        }),
    }
}

fn bind_error(state: &SharedState) -> Option<String> {
    match &*state.lock().unwrap() {
        ForwardState::Active => None,
        other => match status_from_state(other) {
            ForwardStatus::Error(e) => Some(e),
            ForwardStatus::Listening => None,
        },
    }
}

fn disabled_state() -> SharedState {
    Arc::new(Mutex::new(ForwardState::Disabled))
}

async fn wait_for_dead(dead_rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *dead_rx.borrow() {
        return;
    }
    loop {
        match dead_rx.changed().await {
            Ok(()) if *dead_rx.borrow() => return,
            Ok(()) => continue,
            Err(_) => return,
        }
    }
}

enum StartOutcome {
    Active {
        bound_port: u16,
        state: SharedState,
        cancel: ForwardCancel,
    },
    PortConflict {
        requested_port: u16,
        reason: String,
    },
    Failed {
        reason: String,
    },
}

/// Whether two forwards would want the same listening socket: the same port,
/// on the same side of the connection. Local and dynamic forwards both listen
/// here; a remote forward listens on the far host.
fn same_socket(a: SshForwardKind, a_port: u16, b: SshForwardKind, b_port: u16) -> bool {
    let far = |k| k == SshForwardKind::Remote;
    a_port != 0 && a_port == b_port && far(a) == far(b)
}

/// Record 1: the forward's rule definition and persistence/ownership intent.
struct ForwardRuleRecord {
    id: u64,
    kind: SshForwardKind,
    bind_host: String,
    /// The port the rule asked for, which `bound_port` is not when that was 0
    /// and the OS picked one. Switching the forward back on asks again for
    /// this, not for whatever it happened to get last time.
    requested_port: u16,
    /// The last successfully bound port so reconnect recovery tries the
    /// original port first (even if the rule initially requested 0).
    original_port: u16,
    target_host: String,
    target_port: u16,
    description: Option<String>,
    auto_local: bool,
    /// Switched off: the entry, and the rule in it, stay listed, but nothing
    /// is bound and `cancel` is `None`.
    enabled: bool,
    /// `true` for explicitly saved host profile rules; `false` for temporary
    /// session forwards.
    saved: bool,
}

/// Record 2: the SSH carrier backing (or that last backed) this forward.
#[derive(Clone)]
struct ForwardCarrier {
    host_key: ConnectionKey,
    generation: u64,
    conn: Weak<SshConnection>,
}

impl ForwardCarrier {
    fn new(conn: &Arc<SshConnection>) -> Self {
        Self {
            host_key: conn.key().clone(),
            generation: conn.generation(),
            conn: Arc::downgrade(conn),
        }
    }

    fn is_alive(&self) -> bool {
        self.conn.upgrade().is_some_and(|c| c.is_alive())
    }
}

/// Record 3: the live listener runtime and its real observed state.
struct ForwardListener {
    bound_port: u16,
    state: SharedState,
    cancel: ForwardCancel,
}

struct ForwardEntry {
    rule: ForwardRuleRecord,
    carrier: Option<ForwardCarrier>,
    listener: ForwardListener,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ForwardOwner {
    Pane(u64),
    Workspace(WorkspaceId),
}

impl ForwardEntry {
    /// Observe the real current state: if the listener still says `Active` but
    /// its carrier has already died, transition immediately to
    /// `WaitingToReconnect` so a caller never sees stale `Listening`.
    fn live_state(&self) -> ForwardState {
        let mut st = self.listener.state.lock().unwrap();
        if *st == ForwardState::Active && self.carrier.as_ref().is_some_and(|c| !c.is_alive()) {
            *st = ForwardState::WaitingToReconnect;
        }
        st.clone()
    }

    fn to_managed(&self, pane_id: u64) -> ManagedForward {
        let state = self.live_state();
        let status = status_from_state(&state);
        ManagedForward {
            id: self.rule.id,
            pane_id,
            kind: self.rule.kind,
            bind_host: self.rule.bind_host.clone(),
            bind_port: self.listener.bound_port,
            target_host: self.rule.target_host.clone(),
            target_port: self.rule.target_port,
            description: self.rule.description.clone(),
            status,
            enabled: self.rule.enabled,
            state: Some(state),
            saved: self.rule.saved,
        }
    }

    fn rule(&self) -> SshForwardRule {
        SshForwardRule {
            kind: self.rule.kind,
            bind_host: self.rule.bind_host.clone(),
            bind_port: self.rule.requested_port,
            target_host: self.rule.target_host.clone(),
            target_port: self.rule.target_port,
            description: self.rule.description.clone(),
            enabled: self.rule.enabled,
            saved: self.rule.saved,
        }
    }

    fn recovery_port(&self) -> u16 {
        if self.rule.original_port != 0 {
            self.rule.original_port
        } else {
            self.rule.requested_port
        }
    }

    fn matches_saved_rule(&self, rule: &SshForwardRule) -> bool {
        self.rule.saved == rule.saved
            && self.rule.kind == rule.kind
            && self.rule.bind_host == rule.bind_host
            && self.rule.requested_port == rule.bind_port
            && self.rule.target_host == rule.target_host
            && self.rule.target_port == rule.target_port
            && self.rule.description == rule.description
    }
}

#[derive(Default)]
pub struct SshForwardRegistry {
    owners: Mutex<HashMap<ForwardOwner, Vec<ForwardEntry>>>,
    next_id: AtomicU64,
}

impl SshForwardRegistry {
    pub async fn establish(
        &self,
        pane_id: u64,
        conn: Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> ManagedForward {
        self.establish_owned(&ForwardOwner::Pane(pane_id), pane_id, conn, rule)
            .await
    }

    pub fn list(&self, pane_id: u64) -> Vec<ManagedForward> {
        self.list_owned(&ForwardOwner::Pane(pane_id), pane_id)
    }

    pub async fn remove(&self, pane_id: u64, forward_id: u64) -> Vec<ManagedForward> {
        self.remove_owned(&ForwardOwner::Pane(pane_id), pane_id, forward_id)
            .await
    }

    pub async fn set_enabled(
        &self,
        pane_id: u64,
        conn: Option<Arc<SshConnection>>,
        forward_id: u64,
        enabled: bool,
    ) -> Result<Vec<ManagedForward>, String> {
        self.set_enabled_owned(
            &ForwardOwner::Pane(pane_id),
            pane_id,
            conn,
            forward_id,
            enabled,
        )
        .await
    }

    pub async fn teardown_pane(&self, pane_id: u64) {
        self.teardown_owned(&ForwardOwner::Pane(pane_id)).await;
    }

    pub async fn establish_workspace(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        conn: Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> ManagedForward {
        self.establish_owned(&ForwardOwner::Workspace(workspace), view_pane, conn, rule)
            .await
    }

    pub fn list_workspace(&self, workspace: WorkspaceId, view_pane: u64) -> Vec<ManagedForward> {
        self.list_owned(&ForwardOwner::Workspace(workspace), view_pane)
    }

    pub async fn remove_workspace(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        forward_id: u64,
    ) -> Vec<ManagedForward> {
        self.remove_owned(&ForwardOwner::Workspace(workspace), view_pane, forward_id)
            .await
    }

    pub async fn set_enabled_workspace(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        conn: Option<Arc<SshConnection>>,
        forward_id: u64,
        enabled: bool,
    ) -> Result<Vec<ManagedForward>, String> {
        self.set_enabled_owned(
            &ForwardOwner::Workspace(workspace),
            view_pane,
            conn,
            forward_id,
            enabled,
        )
        .await
    }

    pub async fn teardown_workspace(&self, workspace: WorkspaceId) {
        self.teardown_owned(&ForwardOwner::Workspace(workspace))
            .await;
    }

    /// Deliberately disconnect `host_key`: cancel all active listeners for that
    /// host and end temporary forwards so they never return on the next
    /// connection. Saved rules stop listening without entering
    /// `WaitingToReconnect`; on the next connection, only saved and enabled
    /// rules auto-start.
    pub async fn disconnect_host(&self, host_key: &ConnectionKey) {
        let mut to_cancel = Vec::new();
        {
            let mut owners = self.owners.lock().unwrap();
            for entries in owners.values_mut() {
                let mut i = 0;
                while i < entries.len() {
                    let belongs = entries[i]
                        .carrier
                        .as_ref()
                        .is_some_and(|c| &c.host_key == host_key);
                    if !belongs {
                        i += 1;
                        continue;
                    }
                    if !entries[i].rule.saved {
                        let entry = entries.remove(i);
                        *entry.listener.state.lock().unwrap() = ForwardState::Ended {
                            reason: "disconnected".to_string(),
                        };
                        to_cancel.push(entry.listener.cancel);
                    } else {
                        let entry = &mut entries[i];
                        let cancel =
                            std::mem::replace(&mut entry.listener.cancel, ForwardCancel::None);
                        to_cancel.push(cancel);
                        *entry.listener.state.lock().unwrap() = if entry.rule.enabled {
                            ForwardState::Ended {
                                reason: "disconnected".to_string(),
                            }
                        } else {
                            ForwardState::Disabled
                        };
                        if let Some(carrier) = entry.carrier.as_mut() {
                            carrier.conn = Weak::new();
                            carrier.generation = 0;
                        }
                        i += 1;
                    }
                }
            }
            owners.retain(|_, entries| !entries.is_empty());
        }
        for cancel in to_cancel {
            Self::cancel(cancel).await;
        }
    }

    /// Apply saved rules for `owner` when a connection opens. Only rules with
    /// `enabled == true` are bound; disabled rules are registered off without
    /// binding any port. Existing recovered entries matching a rule are reused
    /// instead of duplicated.
    pub async fn apply_saved_rules(
        &self,
        owner: &ForwardOwner,
        view_pane: u64,
        conn: &Arc<SshConnection>,
        rules: &[SshForwardRule],
    ) {
        for rule in rules {
            let existing = {
                let owners = self.owners.lock().unwrap();
                owners.get(owner).and_then(|entries| {
                    entries
                        .iter()
                        .find(|e| e.matches_saved_rule(rule))
                        .map(|e| (e.rule.id, e.live_state()))
                })
            };
            match existing {
                Some((id, state)) => {
                    if rule.enabled {
                        if !matches!(state, ForwardState::Active) {
                            let _ = self
                                .set_enabled_owned(owner, view_pane, Some(conn.clone()), id, true)
                                .await;
                        }
                    } else if !matches!(state, ForwardState::Disabled) {
                        let _ = self
                            .set_enabled_owned(owner, view_pane, None, id, false)
                            .await;
                    }
                }
                None => {
                    self.establish_owned(owner, view_pane, conn.clone(), rule)
                        .await;
                }
            }
        }
    }

    /// Recover every forward waiting to reconnect on `host_key` onto the newly
    /// established `conn` (a fresh carrier generation).
    ///
    /// Each forward attempts to bind its original port first. If that port is
    /// occupied, the forward transitions to [`ForwardState::PortConflict`] so
    /// the user is prompted to choose a new port instead of silently moving or
    /// claiming `Listening`.
    pub async fn recover_host(&self, host_key: &ConnectionKey, conn: &Arc<SshConnection>) {
        struct PendingRecovery {
            owner: ForwardOwner,
            id: u64,
            rule: SshForwardRule,
            old_cancel: ForwardCancel,
        }

        let new_gen = conn.generation();
        let mut pending = Vec::new();
        {
            let mut owners = self.owners.lock().unwrap();
            for (owner, entries) in owners.iter_mut() {
                for entry in entries.iter_mut() {
                    let on_host = entry
                        .carrier
                        .as_ref()
                        .is_some_and(|c| &c.host_key == host_key && c.generation != new_gen);
                    if !on_host || !entry.rule.enabled {
                        continue;
                    }
                    let state = entry.live_state();
                    if !matches!(state, ForwardState::WaitingToReconnect) {
                        continue;
                    }
                    let old_cancel =
                        std::mem::replace(&mut entry.listener.cancel, ForwardCancel::None);
                    let mut rule = entry.rule();
                    rule.bind_port = entry.recovery_port();
                    rule.enabled = true;
                    pending.push(PendingRecovery {
                        owner: owner.clone(),
                        id: entry.rule.id,
                        rule,
                        old_cancel,
                    });
                }
            }
        }

        for item in pending {
            // Release any old listener socket before trying to rebind the
            // original port on the new carrier.
            Self::cancel(item.old_cancel).await;
            let outcome = self.start_checked(conn, &item.rule).await;
            let leftover = {
                let mut owners = self.owners.lock().unwrap();
                match Self::entry_mut(&mut owners, &item.owner, item.id) {
                    Ok(entry) if entry.rule.enabled => match outcome {
                        StartOutcome::Active {
                            bound_port,
                            state,
                            cancel,
                        } => {
                            entry.carrier = Some(ForwardCarrier::new(conn));
                            entry.rule.original_port = bound_port;
                            entry.listener.bound_port = bound_port;
                            entry.listener.state = state;
                            Some(std::mem::replace(&mut entry.listener.cancel, cancel))
                        }
                        StartOutcome::PortConflict {
                            requested_port,
                            reason,
                        } => {
                            entry.carrier = Some(ForwardCarrier::new(conn));
                            entry.listener.bound_port = requested_port;
                            entry.listener.state =
                                Arc::new(Mutex::new(ForwardState::PortConflict {
                                    requested_port,
                                    reason,
                                }));
                            Some(std::mem::replace(
                                &mut entry.listener.cancel,
                                ForwardCancel::None,
                            ))
                        }
                        StartOutcome::Failed { reason } => {
                            let next = if !conn.is_alive() {
                                ForwardState::WaitingToReconnect
                            } else {
                                ForwardState::Ended { reason }
                            };
                            entry.listener.state = Arc::new(Mutex::new(next));
                            Some(std::mem::replace(
                                &mut entry.listener.cancel,
                                ForwardCancel::None,
                            ))
                        }
                    },
                    _ => match outcome {
                        StartOutcome::Active { cancel, .. } => Some(cancel),
                        _ => None,
                    },
                }
            };
            if let Some(cancel) = leftover {
                Self::cancel(cancel).await;
            }
        }
    }

    async fn establish_owned(
        &self,
        owner: &ForwardOwner,
        view_pane: u64,
        conn: Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> ManagedForward {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (bound_port, state, cancel) = if rule.enabled {
            match self.start_checked(&conn, rule).await {
                StartOutcome::Active {
                    bound_port,
                    state,
                    cancel,
                } => (bound_port, state, cancel),
                StartOutcome::PortConflict { reason, .. } | StartOutcome::Failed { reason } => (
                    rule.bind_port,
                    Arc::new(Mutex::new(ForwardState::Ended { reason })),
                    ForwardCancel::None,
                ),
            }
        } else {
            (rule.bind_port, disabled_state(), ForwardCancel::None)
        };
        let original_port = if matches!(*state.lock().unwrap(), ForwardState::Active) {
            bound_port
        } else {
            rule.bind_port
        };
        let entry = ForwardEntry {
            rule: ForwardRuleRecord {
                id,
                kind: rule.kind,
                bind_host: rule.bind_host.clone(),
                requested_port: rule.bind_port,
                original_port,
                target_host: rule.target_host.clone(),
                target_port: rule.target_port,
                description: rule.description.clone(),
                auto_local: false,
                enabled: rule.enabled,
                saved: rule.saved,
            },
            carrier: Some(ForwardCarrier::new(&conn)),
            listener: ForwardListener {
                bound_port,
                state,
                cancel,
            },
        };
        let managed = entry.to_managed(view_pane);
        self.owners
            .lock()
            .unwrap()
            .entry(owner.clone())
            .or_default()
            .push(entry);
        managed
    }

    fn list_owned(&self, owner: &ForwardOwner, view_pane: u64) -> Vec<ManagedForward> {
        let owners = self.owners.lock().unwrap();
        let mut list: Vec<_> = owners
            .get(owner)
            .into_iter()
            .flatten()
            .map(|e| e.to_managed(view_pane))
            .collect();
        list.sort_by_key(|m| m.id);
        list
    }

    async fn remove_owned(
        &self,
        owner: &ForwardOwner,
        view_pane: u64,
        forward_id: u64,
    ) -> Vec<ManagedForward> {
        let removed = {
            let mut owners = self.owners.lock().unwrap();
            owners.get_mut(owner).and_then(|entries| {
                let pos = entries.iter().position(|e| e.rule.id == forward_id)?;
                Some(entries.remove(pos))
            })
        };
        if let Some(entry) = removed {
            *entry.listener.state.lock().unwrap() = ForwardState::Ended {
                reason: "closed".to_string(),
            };
            Self::cancel(entry.listener.cancel).await;
        }
        self.list_owned(owner, view_pane)
    }

    /// Switch one forward off or back on, keeping its entry — and so its
    /// place in the list and the rule it was made from — either way.
    ///
    /// Switching on refuses, rather than fails at bind time with whatever the
    /// OS says, when another switched-on forward of the same owner already
    /// holds the port: the answer then names that forward, which is the one
    /// the user has to switch off first. A forward that cannot be started for
    /// any other reason stays off, with the reason as the error.
    async fn set_enabled_owned(
        &self,
        owner: &ForwardOwner,
        view_pane: u64,
        conn: Option<Arc<SshConnection>>,
        forward_id: u64,
        enabled: bool,
    ) -> Result<Vec<ManagedForward>, String> {
        if !enabled {
            let cancel = {
                let mut owners = self.owners.lock().unwrap();
                let entry = Self::entry_mut(&mut owners, owner, forward_id)?;
                entry.rule.enabled = false;
                *entry.listener.state.lock().unwrap() = ForwardState::Disabled;
                entry.listener.state = disabled_state();
                std::mem::replace(&mut entry.listener.cancel, ForwardCancel::None)
            };
            Self::cancel(cancel).await;
            return Ok(self.list_owned(owner, view_pane));
        }

        let Some(rule) = self.enable_plan(owner, forward_id)? else {
            return Ok(self.list_owned(owner, view_pane));
        };
        let Some(conn) = conn else {
            return Err("the SSH connection is gone — reconnect and try again".to_string());
        };
        let (bound, state, cancel) = match self.start_checked(&conn, &rule).await {
            StartOutcome::Active {
                bound_port,
                state,
                cancel,
            } => (bound_port, state, cancel),
            StartOutcome::PortConflict { reason, .. } | StartOutcome::Failed { reason } => {
                return Err(reason);
            }
        };
        if let Some(e) = bind_error(&state) {
            Self::cancel(cancel).await;
            return Err(e);
        }
        if let Some(cancel) =
            self.finish_enable(owner, forward_id, Some(&conn), bound, state, cancel)
        {
            // Removed while it was being started: nobody wants what was bound.
            Self::cancel(cancel).await;
        }
        Ok(self.list_owned(owner, view_pane))
    }

    fn entry_mut<'a>(
        owners: &'a mut HashMap<ForwardOwner, Vec<ForwardEntry>>,
        owner: &ForwardOwner,
        forward_id: u64,
    ) -> Result<&'a mut ForwardEntry, String> {
        owners
            .get_mut(owner)
            .and_then(|entries| entries.iter_mut().find(|e| e.rule.id == forward_id))
            .ok_or_else(|| format!("no forward {forward_id}"))
    }

    /// The rule to start for switching `forward_id` on, `None` when it is on
    /// already and active, or why it may not be switched on.
    fn enable_plan(
        &self,
        owner: &ForwardOwner,
        forward_id: u64,
    ) -> Result<Option<SshForwardRule>, String> {
        let mut owners = self.owners.lock().unwrap();
        let entry = Self::entry_mut(&mut owners, owner, forward_id)?;
        if entry.rule.enabled && matches!(entry.live_state(), ForwardState::Active) {
            return Ok(None);
        }
        let rule = SshForwardRule {
            enabled: true,
            ..entry.rule()
        };
        let holder = owners.get(owner).into_iter().flatten().find(|e| {
            e.rule.id != forward_id
                && e.rule.enabled
                && same_socket(
                    e.rule.kind,
                    e.listener.bound_port,
                    rule.kind,
                    rule.bind_port,
                )
        });
        if let Some(h) = holder {
            let what = match h.rule.kind {
                SshForwardKind::Dynamic => "a SOCKS forward".to_string(),
                _ => format!(
                    "the forward to {}:{}",
                    h.rule.target_host, h.rule.target_port
                ),
            };
            return Err(format!(
                "port {} is already used by {what}; switch that one off first",
                rule.bind_port
            ));
        }
        Ok(Some(rule))
    }

    /// Record a started forward as switched on. Hands `cancel` back when the
    /// entry is no longer there to take it.
    fn finish_enable(
        &self,
        owner: &ForwardOwner,
        forward_id: u64,
        conn: Option<&Arc<SshConnection>>,
        bound: u16,
        state: SharedState,
        cancel: ForwardCancel,
    ) -> Option<ForwardCancel> {
        let mut owners = self.owners.lock().unwrap();
        let Ok(entry) = Self::entry_mut(&mut owners, owner, forward_id) else {
            return Some(cancel);
        };
        entry.rule.enabled = true;
        entry.rule.original_port = bound;
        if let Some(conn) = conn {
            entry.carrier = Some(ForwardCarrier::new(conn));
        }
        entry.listener.bound_port = bound;
        entry.listener.state = state;
        // Anything already in the slot is a second switch-on that raced this
        // one; it is replaced, and has to be stopped rather than leaked.
        Some(std::mem::replace(&mut entry.listener.cancel, cancel))
    }

    async fn start_checked(
        &self,
        conn: &Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> StartOutcome {
        match rule.kind {
            SshForwardKind::Local => self.start_local(conn, rule).await,
            SshForwardKind::Dynamic => self.start_dynamic(conn, rule).await,
            SshForwardKind::Remote => self.start_remote(conn, rule).await,
        }
    }

    async fn teardown_owned(&self, owner: &ForwardOwner) {
        let entries = self.owners.lock().unwrap().remove(owner);
        for entry in entries.into_iter().flatten() {
            *entry.listener.state.lock().unwrap() = ForwardState::Ended {
                reason: "closed".to_string(),
            };
            Self::cancel(entry.listener.cancel).await;
        }
    }

    async fn cancel(cancel: ForwardCancel) {
        match cancel {
            ForwardCancel::Task(handle) => {
                handle.abort();
                let _ = handle.await;
            }
            ForwardCancel::Remote {
                conn,
                bind_host,
                bind_port,
                watcher,
            } => {
                watcher.abort();
                let _ = watcher.await;
                if let Some(conn) = conn.upgrade() {
                    conn.cancel_remote_forward(&bind_host, bind_port).await;
                }
            }
            ForwardCancel::None => {}
        }
    }

    async fn start_local(&self, conn: &Arc<SshConnection>, rule: &SshForwardRule) -> StartOutcome {
        let listener = match TcpListener::bind((rule.bind_host.as_str(), rule.bind_port)).await {
            Ok(l) => l,
            Err(e) => {
                let reason = format!("bind {}:{} failed: {e}", rule.bind_host, rule.bind_port);
                return if e.kind() == io::ErrorKind::AddrInUse && rule.bind_port != 0 {
                    StartOutcome::PortConflict {
                        requested_port: rule.bind_port,
                        reason,
                    }
                } else {
                    StartOutcome::Failed { reason }
                };
            }
        };
        let bound = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(rule.bind_port);
        let conn = conn.clone();
        let mut dead_rx = conn.subscribe_dead();
        let target_host = rule.target_host.clone();
        let target_port = rule.target_port;
        let state: SharedState = Arc::new(Mutex::new(ForwardState::Active));
        let task_state = state.clone();
        let handle = tokio::spawn(async move {
            let exit = loop {
                let sock = tokio::select! {
                    _ = wait_for_dead(&mut dead_rx) => break LoopExit::ConnectionLost,
                    accepted = accept_retrying(&listener) => match accepted {
                        Some((sock, _peer)) => sock,
                        None => break LoopExit::ListenerLost,
                    },
                };
                if !conn.is_alive() {
                    break LoopExit::ConnectionLost;
                }
                let conn = conn.clone();
                let target_host = target_host.clone();
                tokio::spawn(async move {
                    match conn.open_direct_tcpip(&target_host, target_port).await {
                        Ok(channel) => {
                            let _ = bridge(sock, channel.into_stream()).await;
                        }
                        Err(e) => {
                            log::info!("local forward to {target_host}:{target_port} rejected: {e}")
                        }
                    }
                });
            };
            let mut st = task_state.lock().unwrap();
            if *st == ForwardState::Active {
                *st = loop_exit_state(exit);
            }
        });
        StartOutcome::Active {
            bound_port: bound,
            state,
            cancel: ForwardCancel::Task(handle),
        }
    }

    async fn start_dynamic(
        &self,
        conn: &Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> StartOutcome {
        let listener = match TcpListener::bind((rule.bind_host.as_str(), rule.bind_port)).await {
            Ok(l) => l,
            Err(e) => {
                let reason = format!("bind {}:{} failed: {e}", rule.bind_host, rule.bind_port);
                return if e.kind() == io::ErrorKind::AddrInUse && rule.bind_port != 0 {
                    StartOutcome::PortConflict {
                        requested_port: rule.bind_port,
                        reason,
                    }
                } else {
                    StartOutcome::Failed { reason }
                };
            }
        };
        let bound = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(rule.bind_port);
        let conn = conn.clone();
        let mut dead_rx = conn.subscribe_dead();
        let state: SharedState = Arc::new(Mutex::new(ForwardState::Active));
        let task_state = state.clone();
        let handle = tokio::spawn(async move {
            let exit = loop {
                let sock = tokio::select! {
                    _ = wait_for_dead(&mut dead_rx) => break LoopExit::ConnectionLost,
                    accepted = accept_retrying(&listener) => match accepted {
                        Some((sock, _peer)) => sock,
                        None => break LoopExit::ListenerLost,
                    },
                };
                if !conn.is_alive() {
                    break LoopExit::ConnectionLost;
                }
                let conn = conn.clone();
                tokio::spawn(async move {
                    let mut sock = sock;
                    let (host, port) = match socks5_negotiate(&mut sock).await {
                        Ok(t) => t,
                        Err(e) => {
                            log::info!("dynamic forward: SOCKS5 negotiation failed: {e}");
                            return;
                        }
                    };
                    match conn.open_direct_tcpip(&host, port).await {
                        Ok(channel) => {
                            if socks5_reply(&mut sock, 0x00).await.is_err() {
                                return;
                            }
                            let _ = bridge(sock, channel.into_stream()).await;
                        }
                        Err(e) => {
                            let _ = socks5_reply(&mut sock, 0x05).await;
                            log::info!("dynamic forward to {host}:{port} rejected: {e}");
                        }
                    }
                });
            };
            let mut st = task_state.lock().unwrap();
            if *st == ForwardState::Active {
                *st = loop_exit_state(exit);
            }
        });
        StartOutcome::Active {
            bound_port: bound,
            state,
            cancel: ForwardCancel::Task(handle),
        }
    }

    /// A remote forward has no local accept loop, so it spawns a lightweight
    /// carrier watcher on `conn.subscribe_dead()`. The moment the SSH link
    /// drops, the forward leaves `Active` and enters `WaitingToReconnect`
    /// instead of showing stale `Listening`.
    async fn start_remote(&self, conn: &Arc<SshConnection>, rule: &SshForwardRule) -> StartOutcome {
        match conn
            .add_remote_forward(
                &rule.bind_host,
                rule.bind_port,
                &rule.target_host,
                rule.target_port,
            )
            .await
        {
            Ok(bound) => {
                let state: SharedState = Arc::new(Mutex::new(ForwardState::Active));
                let watcher_state = state.clone();
                let mut dead_rx = conn.subscribe_dead();
                let watcher = tokio::spawn(async move {
                    wait_for_dead(&mut dead_rx).await;
                    let mut st = watcher_state.lock().unwrap();
                    if *st == ForwardState::Active {
                        *st = ForwardState::WaitingToReconnect;
                    }
                });
                StartOutcome::Active {
                    bound_port: bound,
                    state,
                    cancel: ForwardCancel::Remote {
                        conn: Arc::downgrade(conn),
                        bind_host: rule.bind_host.clone(),
                        bind_port: bound,
                        watcher,
                    },
                }
            }
            Err(e) => {
                let reason = format!("remote forward request denied: {e}");
                if rule.bind_port != 0 && conn.is_alive() {
                    StartOutcome::PortConflict {
                        requested_port: rule.bind_port,
                        reason,
                    }
                } else {
                    StartOutcome::Failed { reason }
                }
            }
        }
    }

    pub async fn ensure_loopback(
        &self,
        pane_id: u64,
        conn: Arc<SshConnection>,
        _target: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> io::Result<LoopbackForward> {
        self.ensure_loopback_owned(&ForwardOwner::Pane(pane_id), conn, remote_host, remote_port)
            .await
    }

    pub async fn ensure_loopback_workspace(
        &self,
        workspace: WorkspaceId,
        conn: Arc<SshConnection>,
        remote_host: &str,
        remote_port: u16,
    ) -> io::Result<LoopbackForward> {
        self.ensure_loopback_owned(
            &ForwardOwner::Workspace(workspace),
            conn,
            remote_host,
            remote_port,
        )
        .await
    }

    async fn ensure_loopback_owned(
        &self,
        owner: &ForwardOwner,
        conn: Arc<SshConnection>,
        remote_host: &str,
        remote_port: u16,
    ) -> io::Result<LoopbackForward> {
        if let Some(local_port) = self.find_auto_local(owner, remote_host, remote_port) {
            return Ok(LoopbackForward { local_port });
        }
        let mut rule = SshForwardRule {
            kind: SshForwardKind::Local,
            bind_host: "127.0.0.1".to_string(),
            // The far side's own number first. An automatic forward used to
            // always bind 0, so the remote's :3000 came out on a different
            // five-digit port every session — an address nobody could predict,
            // guess or bookmark. When the number is free here, keeping it makes
            // localhost:3000 mean what it says.
            bind_port: remote_port,
            target_host: remote_host.to_string(),
            target_port: remote_port,
            description: Some(format!("localhost link → :{remote_port}")),
            enabled: true,
            saved: false,
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (bind_port, state, cancel) = match self.start_local(&conn, &rule).await {
            StartOutcome::Active {
                bound_port,
                state,
                cancel,
            } => (bound_port, state, cancel),
            StartOutcome::PortConflict { reason, .. } | StartOutcome::Failed { reason } => {
                if rule.bind_port == 0 {
                    return Err(io::Error::other(reason));
                }
                log::debug!(
                    "loopback forward could not keep :{remote_port} locally ({reason}); asking the OS for a port"
                );
                rule.bind_port = 0;
                match self.start_local(&conn, &rule).await {
                    StartOutcome::Active {
                        bound_port,
                        state,
                        cancel,
                    } => (bound_port, state, cancel),
                    StartOutcome::PortConflict { reason, .. } | StartOutcome::Failed { reason } => {
                        return Err(io::Error::other(reason));
                    }
                }
            }
        };
        let entry = ForwardEntry {
            rule: ForwardRuleRecord {
                id,
                kind: SshForwardKind::Local,
                bind_host: rule.bind_host.clone(),
                requested_port: rule.bind_port,
                original_port: bind_port,
                target_host: rule.target_host.clone(),
                target_port: rule.target_port,
                description: rule.description.clone(),
                auto_local: true,
                enabled: true,
                saved: false,
            },
            carrier: Some(ForwardCarrier::new(&conn)),
            listener: ForwardListener {
                bound_port: bind_port,
                state,
                cancel,
            },
        };
        self.owners
            .lock()
            .unwrap()
            .entry(owner.clone())
            .or_default()
            .push(entry);
        Ok(LoopbackForward {
            local_port: bind_port,
        })
    }

    fn find_auto_local(
        &self,
        owner: &ForwardOwner,
        remote_host: &str,
        remote_port: u16,
    ) -> Option<u16> {
        let owners = self.owners.lock().unwrap();
        owners
            .get(owner)?
            .iter()
            .find(|e| {
                e.rule.auto_local
                    && e.rule.kind == SshForwardKind::Local
                    && e.rule.target_host == remote_host
                    && e.rule.target_port == remote_port
                    // Now that a dead loop says so, this stops handing out the
                    // port of a forward that no longer serves anything.
                    && e.live_state() == ForwardState::Active
            })
            .map(|e| e.listener.bound_port)
    }
}

impl SshManager {
    pub fn existing_connection(&self, spec: &NativeSshSpec) -> Option<Arc<SshConnection>> {
        let key = ConnectionKey::from_spec(spec);
        let slot = self.conns.lock().unwrap().get(&key).cloned()?;
        let guard = slot.try_lock().ok()?;
        // Any live one: a forward rides a tcpip channel, which the server's
        // session limit does not count.
        guard.live().next()
    }

    pub fn add_workspace_forward(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        conn: Arc<SshConnection>,
        rule: &SshForwardRule,
    ) -> Vec<ManagedForward> {
        self.runtime.block_on(async {
            self.forwards
                .establish_workspace(workspace, view_pane, conn, rule)
                .await;
            self.forwards.list_workspace(workspace, view_pane)
        })
    }

    pub fn remove_workspace_forward(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        forward_id: u64,
    ) -> Vec<ManagedForward> {
        self.runtime.block_on(
            self.forwards
                .remove_workspace(workspace, view_pane, forward_id),
        )
    }

    pub fn set_workspace_forward_enabled(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
        conn: Option<Arc<SshConnection>>,
        forward_id: u64,
        enabled: bool,
    ) -> Result<Vec<ManagedForward>, String> {
        self.runtime.block_on(
            self.forwards
                .set_enabled_workspace(workspace, view_pane, conn, forward_id, enabled),
        )
    }

    pub fn list_workspace_forwards(
        &self,
        workspace: WorkspaceId,
        view_pane: u64,
    ) -> Vec<ManagedForward> {
        self.forwards.list_workspace(workspace, view_pane)
    }

    pub fn teardown_workspace_forwards(&self, workspace: WorkspaceId) {
        self.runtime
            .block_on(self.forwards.teardown_workspace(workspace));
    }

    /// Deliberately disconnect a host: end temporary forwards on that host so
    /// they do not return on the next connection, and retire cached connections.
    pub(super) fn disconnect_host(&self, key: &ConnectionKey) -> io::Result<()> {
        let slot = self.conns.lock().unwrap().get(key).cloned();
        if let Some(slot) = slot {
            // Dial and authentication hold this lock, possibly while the GUI
            // waits for a prompt. Report contention instead of waiting on it.
            let mut pool = slot.try_lock().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "SSH link '{}' is busy — retry disconnect after connecting",
                        key.as_str()
                    ),
                )
            })?;
            for conn in pool.live() {
                conn.mark_dead();
            }
            pool.prune();
        }
        self.runtime.block_on(self.forwards.disconnect_host(key));
        Ok(())
    }

    pub fn ensure_workspace_loopback(
        &self,
        workspace: WorkspaceId,
        conn: Arc<SshConnection>,
        remote_host: &str,
        remote_port: u16,
    ) -> io::Result<LoopbackForward> {
        self.runtime
            .block_on(self.forwards.ensure_loopback_workspace(
                workspace,
                conn,
                remote_host,
                remote_port,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn socks5_rejects_v4() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0x04, 0x01]).await.unwrap();
        let err = socks5_negotiate(&mut server).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn socks5_v5_connect_ipv4() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        client
            .write_all(&[0x05, 0x01, 0x00, 0x01, 1, 2, 3, 4, 0x00, 0x50])
            .await
            .unwrap();
        let (host, port) = socks5_negotiate(&mut server).await.unwrap();
        assert_eq!(host, "1.2.3.4");
        assert_eq!(port, 80);
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x05, 0x00]);
    }

    #[tokio::test]
    async fn socks5_v5_connect_domain() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let host = b"example.com";
        let mut req = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
        req.extend_from_slice(host);
        req.extend_from_slice(&443u16.to_be_bytes());
        client.write_all(&req).await.unwrap();
        let (host, port) = socks5_negotiate(&mut server).await.unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 443);
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x05, 0x00]);
    }

    #[tokio::test]
    async fn socks5_v5_connect_ipv6() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut req = vec![0x05, 0x01, 0x00, 0x04];
        req.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
        req.extend_from_slice(&22u16.to_be_bytes());
        client.write_all(&req).await.unwrap();
        let (host, port) = socks5_negotiate(&mut server).await.unwrap();
        assert_eq!(host, "::1");
        assert_eq!(port, 22);
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0x05, 0x00]);
    }

    #[tokio::test]
    async fn socks5_rejects_bind_command() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        client
            .write_all(&[0x05, 0x02, 0x00, 0x01, 1, 2, 3, 4, 0x00, 0x50])
            .await
            .unwrap();
        let err = socks5_negotiate(&mut server).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let mut method = [0u8; 2];
        client.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [0x05, 0x00]);
        let mut rep = [0u8; 10];
        client.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[1], 0x07);
    }

    #[tokio::test]
    async fn bridge_propagates_data_and_eof_both_directions() {
        let (mut client_a, a) = tokio::io::duplex(64);
        let (b, mut server_b) = tokio::io::duplex(64);
        let bridged = tokio::spawn(async move { bridge(a, b).await });

        client_a.write_all(b"ping").await.unwrap();
        client_a.shutdown().await.unwrap();

        let mut got = Vec::new();
        server_b.read_to_end(&mut got).await.unwrap();
        assert_eq!(
            got, b"ping",
            "A→B data delivered and A-side EOF closed B read"
        );

        server_b.write_all(b"pong").await.unwrap();
        server_b.shutdown().await.unwrap();
        let mut back = Vec::new();
        client_a.read_to_end(&mut back).await.unwrap();
        assert_eq!(
            back, b"pong",
            "B→A reply delivered and B-side EOF closed A read"
        );

        bridged.await.unwrap().unwrap();
    }

    #[test]
    fn remote_forward_table_lookup() {
        let table = RemoteForwardTable::default();
        table.register("localhost", 9000, "127.0.0.1", 3000);
        assert_eq!(
            table.lookup("localhost", 9000),
            Some(("127.0.0.1".to_string(), 3000))
        );
        assert_eq!(
            table.lookup("127.0.0.1", 9000),
            Some(("127.0.0.1".to_string(), 3000))
        );
        assert_eq!(table.lookup("localhost", 9999), None);
        table.unregister("localhost", 9000);
        assert_eq!(table.lookup("localhost", 9000), None);
    }

    #[test]
    fn a_stopped_forward_says_why_it_stopped() {
        let listener = loop_exit_state(LoopExit::ListenerLost);
        let connection = loop_exit_state(LoopExit::ConnectionLost);
        assert_ne!(
            listener, connection,
            "a socket that closed and a transport that died are different problems"
        );
        assert_eq!(connection, ForwardState::WaitingToReconnect);
        assert!(matches!(listener, ForwardState::Ended { .. }));
        for state in [&listener, &connection] {
            assert!(
                matches!(status_from_state(state), ForwardStatus::Error(_)),
                "an older remote has to be able to deserialise this, so no new variant"
            );
        }
    }

    /// A forward's status used to be copied into `ManagedForward` from a field
    /// written once when the forward was set up, so a forward whose loop had
    /// long since exited answered `Listening` to every poll of the panel.
    #[tokio::test]
    async fn a_forward_whose_loop_exited_stops_reporting_listening() {
        let reg = SshForwardRegistry::default();
        push_listener(&reg, ForwardOwner::Pane(7), 0).await;
        assert!(matches!(reg.list(7)[0].status, ForwardStatus::Listening));
        assert_eq!(reg.list(7)[0].effective_state(), ForwardState::Active);

        // What the accept loop does on its way out. The entry is already in the
        // registry by then, which is the whole reason the state is shared.
        let state = reg.owners.lock().unwrap()[&ForwardOwner::Pane(7)][0]
            .listener
            .state
            .clone();
        *state.lock().unwrap() = loop_exit_state(LoopExit::ConnectionLost);

        let item = &reg.list(7)[0];
        assert_eq!(item.effective_state(), ForwardState::WaitingToReconnect);
        match &item.status {
            ForwardStatus::Error(msg) => assert!(
                msg.contains("waiting to reconnect"),
                "legacy status carries the real reason: {msg}"
            ),
            other => panic!("a dead forward still reports {other:?}"),
        }
    }

    #[tokio::test]
    async fn registry_add_list_remove_teardown_bookkeeping() {
        let reg = SshForwardRegistry::default();
        let make = |id: u64, port: u16| {
            let task = tokio::spawn(async { std::future::pending::<()>().await });
            ForwardEntry {
                rule: ForwardRuleRecord {
                    id,
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    requested_port: port,
                    original_port: port,
                    target_host: "h".into(),
                    target_port: 80,
                    description: None,
                    auto_local: false,
                    enabled: true,
                    saved: false,
                },
                carrier: None,
                listener: ForwardListener {
                    bound_port: port,
                    state: Arc::new(Mutex::new(ForwardState::Active)),
                    cancel: ForwardCancel::Task(task),
                },
            }
        };
        {
            let mut owners = reg.owners.lock().unwrap();
            let entries = owners.entry(ForwardOwner::Pane(7)).or_default();
            entries.push(make(0, 8000));
            entries.push(make(1, 8001));
        }
        let list = reg.list(7);
        assert_eq!(list.iter().map(|m| m.id).collect::<Vec<_>>(), vec![0, 1]);
        assert!(reg.list(99).is_empty(), "other panes see nothing");

        let remaining = reg.remove(7, 0).await;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, 1);

        reg.teardown_pane(7).await;
        assert!(reg.list(7).is_empty());
    }

    #[tokio::test]
    async fn remove_frees_listening_socket_synchronously() {
        async fn spawn_listener_entry(id: u64, guard: &Arc<()>) -> ForwardEntry {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let guard = guard.clone();
            let handle = tokio::spawn(async move {
                let _guard = guard;
                loop {
                    if listener.accept().await.is_err() {
                        break;
                    }
                }
            });
            ForwardEntry {
                rule: ForwardRuleRecord {
                    id,
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    requested_port: port,
                    original_port: port,
                    target_host: "h".into(),
                    target_port: 80,
                    description: None,
                    auto_local: false,
                    enabled: true,
                    saved: false,
                },
                carrier: None,
                listener: ForwardListener {
                    bound_port: port,
                    state: Arc::new(Mutex::new(ForwardState::Active)),
                    cancel: ForwardCancel::Task(handle),
                },
            }
        }

        let reg = SshForwardRegistry::default();

        let guard = Arc::new(());
        let entry = spawn_listener_entry(0, &guard).await;
        reg.owners
            .lock()
            .unwrap()
            .entry(ForwardOwner::Pane(1))
            .or_default()
            .push(entry);
        assert_eq!(
            Arc::strong_count(&guard),
            2,
            "task holds the socket while live"
        );
        reg.remove(1, 0).await;
        assert_eq!(
            Arc::strong_count(&guard),
            1,
            "remove() must drop the accept task (and its TcpListener) synchronously"
        );

        let guard2 = Arc::new(());
        let entry2 = spawn_listener_entry(1, &guard2).await;
        reg.owners
            .lock()
            .unwrap()
            .entry(ForwardOwner::Pane(2))
            .or_default()
            .push(entry2);
        reg.teardown_pane(2).await;
        assert_eq!(
            Arc::strong_count(&guard2),
            1,
            "teardown_pane() must drop every accept task synchronously"
        );
    }

    async fn push_listener(reg: &SshForwardRegistry, owner: ForwardOwner, id: u64) -> Arc<()> {
        let guard = Arc::new(());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = guard.clone();
        let handle = tokio::spawn(async move {
            let _held = held;
            while listener.accept().await.is_ok() {}
        });
        let entry = ForwardEntry {
            rule: ForwardRuleRecord {
                id,
                kind: SshForwardKind::Local,
                bind_host: "127.0.0.1".into(),
                requested_port: port,
                original_port: port,
                target_host: "127.0.0.1".into(),
                target_port: 3000,
                description: None,
                auto_local: true,
                enabled: true,
                saved: false,
            },
            carrier: None,
            listener: ForwardListener {
                bound_port: port,
                state: Arc::new(Mutex::new(ForwardState::Active)),
                cancel: ForwardCancel::Task(handle),
            },
        };
        reg.owners
            .lock()
            .unwrap()
            .entry(owner)
            .or_default()
            .push(entry);
        guard
    }

    #[tokio::test]
    async fn ssh_pane_forwards_die_with_the_pane() {
        let reg = SshForwardRegistry::default();
        let guard = push_listener(&reg, ForwardOwner::Pane(7), 0).await;
        assert_eq!(reg.list(7).len(), 1, "the pane owns its forward");

        reg.teardown_pane(7).await;

        assert!(reg.list(7).is_empty(), "the pane's forwards are gone");
        assert_eq!(
            Arc::strong_count(&guard),
            1,
            "and its listening socket was actually released"
        );
    }

    #[tokio::test]
    async fn remote_workspace_forwards_survive_their_panes() {
        let reg = SshForwardRegistry::default();
        let ws = WorkspaceId::new();
        let pane_guard = push_listener(&reg, ForwardOwner::Pane(7), 0).await;
        let ws_guard = push_listener(&reg, ForwardOwner::Workspace(ws), 1).await;

        reg.teardown_pane(7).await;

        assert!(reg.list(7).is_empty(), "the SSH pane's forward went away");
        assert_eq!(Arc::strong_count(&pane_guard), 1, "…and freed its socket");
        assert_eq!(
            reg.list_workspace(ws, 7).len(),
            1,
            "the workspace's forward is still there — the browser tab still works"
        );
        assert_eq!(
            Arc::strong_count(&ws_guard),
            2,
            "…and its listener is still bound"
        );

        reg.teardown_workspace(ws).await;
        assert!(reg.list_workspace(ws, 7).is_empty());
        assert_eq!(Arc::strong_count(&ws_guard), 1);
    }

    #[tokio::test]
    async fn workspaces_on_one_host_do_not_share_forwards() {
        let reg = SshForwardRegistry::default();
        let (a, b) = (WorkspaceId::new(), WorkspaceId::new());
        push_listener(&reg, ForwardOwner::Workspace(a), 0).await;
        push_listener(&reg, ForwardOwner::Workspace(b), 1).await;

        assert!(
            reg.find_auto_local(&ForwardOwner::Workspace(a), "127.0.0.1", 3000)
                .is_some()
        );
        assert!(
            reg.find_auto_local(&ForwardOwner::Pane(0), "127.0.0.1", 3000)
                .is_none(),
            "a pane never inherits a workspace's auto forward"
        );

        reg.teardown_workspace(a).await;
        assert!(reg.list_workspace(a, 0).is_empty());
        assert_eq!(
            reg.list_workspace(b, 0).len(),
            1,
            "the other window on the same host is untouched"
        );
    }

    #[test]
    fn remote_forward_table_rekey() {
        let table = RemoteForwardTable::default();
        table.register("", 0, "127.0.0.1", 3000);
        table.rekey("", 0, 40000);
        assert_eq!(
            table.lookup("", 40000),
            Some(("127.0.0.1".to_string(), 3000))
        );
        assert_eq!(table.lookup("", 0), None);
    }

    fn push_disabled(
        reg: &SshForwardRegistry,
        owner: ForwardOwner,
        id: u64,
        kind: SshForwardKind,
        port: u16,
    ) {
        reg.owners
            .lock()
            .unwrap()
            .entry(owner)
            .or_default()
            .push(ForwardEntry {
                rule: ForwardRuleRecord {
                    id,
                    kind,
                    bind_host: "127.0.0.1".into(),
                    requested_port: port,
                    original_port: port,
                    target_host: "srv-b".into(),
                    target_port: 80,
                    description: None,
                    auto_local: false,
                    enabled: false,
                    saved: false,
                },
                carrier: None,
                listener: ForwardListener {
                    bound_port: port,
                    state: disabled_state(),
                    cancel: ForwardCancel::None,
                },
            });
    }

    /// Switching a forward off has to release what it bound — that is the
    /// point, so the port can be taken by another rule — while leaving the
    /// entry, and the rule in it, exactly where it was.
    #[tokio::test]
    async fn switching_a_forward_off_frees_its_socket_and_keeps_its_rule() {
        let reg = SshForwardRegistry::default();
        let guard = push_listener(&reg, ForwardOwner::Pane(7), 3).await;
        let port = reg.list(7)[0].bind_port;

        let list = reg.set_enabled(7, None, 3, false).await.unwrap();
        assert_eq!(list.len(), 1, "the forward is still listed");
        assert_eq!(list[0].id, 3);
        assert!(!list[0].enabled);
        assert_eq!(list[0].bind_port, port);
        assert_eq!(
            (list[0].target_host.as_str(), list[0].target_port),
            ("127.0.0.1", 3000)
        );
        assert!(matches!(list[0].status, ForwardStatus::Error(_)));
        assert_eq!(Arc::strong_count(&guard), 1, "…and its listener is gone");
        TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("the port is free for someone else");

        // Twice is the same as once, and a forward nobody has is an error.
        assert_eq!(reg.set_enabled(7, None, 3, false).await.unwrap(), list);
        assert!(reg.set_enabled(7, None, 99, false).await.is_err());

        reg.teardown_pane(7).await;
        assert!(reg.list(7).is_empty());
    }

    /// Two rules on one local port, pointed at different targets, is the
    /// whole use of the switch. Turning the second on while the first still
    /// holds the port is refused by name, not left to fail at bind time.
    #[tokio::test]
    async fn switching_on_a_forward_whose_port_is_held_is_refused_by_name() {
        let reg = SshForwardRegistry::default();
        push_listener(&reg, ForwardOwner::Pane(7), 0).await;
        let port = reg.list(7)[0].bind_port;
        push_disabled(&reg, ForwardOwner::Pane(7), 1, SshForwardKind::Local, port);

        let err = reg.set_enabled(7, None, 1, true).await.unwrap_err();
        assert!(err.contains(&port.to_string()), "{err}");
        assert!(err.contains("127.0.0.1:3000"), "names the holder: {err}");
        assert!(!reg.list(7)[1].enabled, "the refused forward stays off");

        // A SOCKS forward listens here too, so it collides the same way.
        push_disabled(
            &reg,
            ForwardOwner::Pane(7),
            2,
            SshForwardKind::Dynamic,
            port,
        );
        assert!(reg.set_enabled(7, None, 2, true).await.is_err());

        // Once the holder is off, the only thing left in the way is the
        // missing connection — which is said, and changes nothing.
        reg.set_enabled(7, None, 0, false).await.unwrap();
        let err = reg.set_enabled(7, None, 1, true).await.unwrap_err();
        assert!(err.contains("connection"), "{err}");
        assert!(reg.list(7).iter().all(|m| !m.enabled));

        // Another owner's forwards are not this one's business.
        push_disabled(&reg, ForwardOwner::Pane(8), 0, SshForwardKind::Local, port);
        assert!(
            reg.enable_plan(&ForwardOwner::Pane(8), 0)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn only_the_same_port_on_the_same_side_collides() {
        use SshForwardKind::{Dynamic, Local, Remote};
        assert!(same_socket(Local, 8080, Local, 8080));
        assert!(same_socket(Local, 8080, Dynamic, 8080));
        assert!(same_socket(Remote, 8080, Remote, 8080));
        assert!(!same_socket(Local, 8080, Remote, 8080), "different hosts");
        assert!(!same_socket(Local, 8080, Local, 8081));
        assert!(
            !same_socket(Local, 0, Local, 0),
            "0 asks the OS for a fresh one"
        );
    }

    /// Switching back on asks for the port the rule asked for, not the one
    /// the OS last picked for it, and records what it got this time.
    #[tokio::test]
    async fn switching_on_starts_from_the_rule_and_records_the_new_listener() {
        let reg = SshForwardRegistry::default();
        push_disabled(&reg, ForwardOwner::Pane(7), 0, SshForwardKind::Local, 0);
        reg.owners
            .lock()
            .unwrap()
            .get_mut(&ForwardOwner::Pane(7))
            .unwrap()[0]
            .listener
            .bound_port = 41000;

        let rule = reg
            .enable_plan(&ForwardOwner::Pane(7), 0)
            .unwrap()
            .expect("an off forward has something to start");
        assert_eq!(rule.bind_port, 0);
        assert!(rule.enabled);
        assert_eq!((rule.target_host.as_str(), rule.target_port), ("srv-b", 80));

        let guard = Arc::new(());
        let held = guard.clone();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await
        });
        let state: SharedState = Arc::new(Mutex::new(ForwardState::Active));
        let leftover = reg.finish_enable(
            &ForwardOwner::Pane(7),
            0,
            None,
            42000,
            state,
            ForwardCancel::Task(task),
        );
        assert!(matches!(leftover, Some(ForwardCancel::None)));
        let now = &reg.list(7)[0];
        assert!(now.enabled);
        assert_eq!(now.bind_port, 42000);
        assert_eq!(now.status, ForwardStatus::Listening);
        assert_eq!(now.effective_state(), ForwardState::Active);
        assert!(
            reg.enable_plan(&ForwardOwner::Pane(7), 0)
                .unwrap()
                .is_none(),
            "an on forward has nothing to start"
        );

        reg.teardown_pane(7).await;
        assert_eq!(Arc::strong_count(&guard), 1, "the new listener is owned");
    }

    mod recovery_tests {
        use super::*;
        use std::time::{Duration, Instant};

        use russh::keys::PrivateKey;
        use russh::keys::ssh_key::private::Ed25519Keypair;
        use russh::server::{self, Auth, ChannelOpenHandle, Session};
        use russh::{Channel, ChannelOpenFailure};

        use crate::daemon::ssh::broker::PromptBroker;
        use crate::daemon::ssh::handler::ClientHandler;

        /// In-process SSH server supporting real `direct-tcpip` (local & dynamic
        /// forwards) and real `tcpip-forward` / `forwarded-tcpip` (remote
        /// forwards), plus abrupt server-side drop for unexpected disconnect tests.
        struct ForwardTestSshd {
            conn: Arc<SshConnection>,
            server_task: JoinHandle<()>,
            server_handle: Arc<Mutex<Option<russh::server::Handle>>>,
            remote_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
        }

        struct ForwardServerHandler {
            server_handle: Arc<Mutex<Option<russh::server::Handle>>>,
            remote_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
        }

        impl server::Handler for ForwardServerHandler {
            type Error = russh::Error;

            async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
                Ok(Auth::Accept)
            }

            async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
                *self.server_handle.lock().unwrap() = Some(session.handle());
                Ok(())
            }

            async fn channel_open_direct_tcpip(
                &mut self,
                channel: Channel<server::Msg>,
                host_to_connect: &str,
                port_to_connect: u32,
                _originator_address: &str,
                _originator_port: u32,
                reply: ChannelOpenHandle,
                _session: &mut Session,
            ) -> Result<(), Self::Error> {
                match TcpStream::connect((host_to_connect, port_to_connect as u16)).await {
                    Ok(sock) => {
                        reply.accept().await;
                        tokio::spawn(async move {
                            let _ = bridge(channel.into_stream(), sock).await;
                        });
                    }
                    Err(_) => {
                        reply.reject(ChannelOpenFailure::ConnectFailed).await;
                    }
                }
                Ok(())
            }

            async fn tcpip_forward(
                &mut self,
                address: &str,
                port: &mut u32,
                session: &mut Session,
            ) -> Result<bool, Self::Error> {
                let bind_addr = if address.is_empty() {
                    "127.0.0.1"
                } else {
                    address
                };
                let Ok(listener) = TcpListener::bind((bind_addr, *port as u16)).await else {
                    return Ok(false);
                };
                let bound = listener.local_addr().map(|a| a.port()).unwrap_or(0);
                *port = u32::from(bound);
                let handle = session.handle();
                let addr_owned = bind_addr.to_string();
                let task = tokio::spawn(async move {
                    while let Ok((sock, peer)) = listener.accept().await {
                        let handle = handle.clone();
                        let addr = addr_owned.clone();
                        tokio::spawn(async move {
                            if let Ok(ch) = handle
                                .channel_open_forwarded_tcpip(
                                    addr,
                                    u32::from(bound),
                                    peer.ip().to_string(),
                                    u32::from(peer.port()),
                                )
                                .await
                            {
                                let _ = bridge(sock, ch.into_stream()).await;
                            }
                        });
                    }
                });
                self.remote_tasks.lock().unwrap().push(task);
                Ok(true)
            }

            async fn cancel_tcpip_forward(
                &mut self,
                _address: &str,
                _port: u32,
                _session: &mut Session,
            ) -> Result<bool, Self::Error> {
                for task in self.remote_tasks.lock().unwrap().drain(..) {
                    task.abort();
                }
                Ok(true)
            }
        }

        impl ForwardTestSshd {
            async fn connect(host_key: ConnectionKey) -> Self {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let mut config = server::Config {
                    inactivity_timeout: None,
                    ..Default::default()
                };
                config
                    .keys
                    .push(PrivateKey::from(Ed25519Keypair::from_seed(&[11; 32])));
                let remote_tasks = Arc::new(Mutex::new(Vec::new()));
                let server_handle = Arc::new(Mutex::new(None));
                let srv_tasks = Arc::clone(&remote_tasks);
                let srv_handle = Arc::clone(&server_handle);
                let server_task = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let handler = ForwardServerHandler {
                        server_handle: srv_handle,
                        remote_tasks: srv_tasks,
                    };
                    let running = server::run_stream(Arc::new(config), socket, handler)
                        .await
                        .unwrap();
                    let _ = running.await;
                });

                let remote_forwards = RemoteForwardTable::default();
                let (dead_tx, _) = tokio::sync::watch::channel(false);
                let handler = ClientHandler {
                    host: "127.0.0.1".into(),
                    port: addr.port(),
                    verify_host_keys: false,
                    skip_banner: true,
                    known_hosts_path: None,
                    broker: PromptBroker::new(Box::new(|_| true)),
                    remote_forwards: remote_forwards.clone(),
                    dead_tx: Some(dead_tx.clone()),
                };
                let mut handle = russh::client::connect(
                    Arc::new(russh::client::Config::default()),
                    addr,
                    handler,
                )
                .await
                .unwrap();
                assert!(handle.authenticate_none("tester").await.unwrap().success());
                let conn =
                    SshConnection::new_with_dead_tx(handle, host_key, remote_forwards, dead_tx);
                Self {
                    conn,
                    server_task,
                    server_handle,
                    remote_tasks,
                }
            }

            /// Simulate an unexpected network drop by disconnecting the server
            /// session and closing its remote-forward listeners.
            async fn drop_abruptly(self) {
                for task in self.remote_tasks.lock().unwrap().drain(..) {
                    task.abort();
                    let _ = task.await;
                }
                let srv = self.server_handle.lock().unwrap().take();
                if let Some(handle) = srv {
                    let _ = handle
                        .disconnect(
                            russh::Disconnect::ConnectionLost,
                            "link dropped".into(),
                            String::new(),
                        )
                        .await;
                }
                self.server_task.abort();
                let _ = self.server_task.await;
                let deadline = Instant::now() + Duration::from_secs(5);
                while self.conn.is_alive() {
                    assert!(Instant::now() < deadline, "connection did not notice drop");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }

        async fn spawn_echo_server() -> (u16, JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        while let Ok(n) = sock.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            });
            (port, handle)
        }

        async fn echo_roundtrip(port: u16, payload: &[u8]) {
            let mut sock = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect to forwarded port");
            sock.write_all(payload).await.unwrap();
            let mut buf = vec![0u8; payload.len()];
            sock.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf, payload);
        }

        async fn socks5_echo_roundtrip(socks_port: u16, target_port: u16, payload: &[u8]) {
            let mut sock = TcpStream::connect(("127.0.0.1", socks_port))
                .await
                .expect("connect to SOCKS5 forward");
            sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
            let mut method = [0u8; 2];
            sock.read_exact(&mut method).await.unwrap();
            assert_eq!(method, [0x05, 0x00]);
            let mut req = vec![0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1];
            req.extend_from_slice(&target_port.to_be_bytes());
            sock.write_all(&req).await.unwrap();
            let mut rep = [0u8; 10];
            sock.read_exact(&mut rep).await.unwrap();
            assert_eq!(rep[1], 0x00, "SOCKS5 connect succeeded");
            sock.write_all(payload).await.unwrap();
            let mut buf = vec![0u8; payload.len()];
            sock.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf, payload);
        }

        async fn wait_state(
            reg: &SshForwardRegistry,
            ws: WorkspaceId,
            id: u64,
            expected: ForwardState,
        ) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let list = reg.list_workspace(ws, 1);
                if let Some(f) = list.iter().find(|f| f.id == id)
                    && f.effective_state() == expected
                {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for forward {id} to reach {expected:?}; got {:?}",
                    reg.list_workspace(ws, 1)
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        #[tokio::test]
        async fn local_dynamic_and_remote_forwards_reflect_real_state_and_recover_with_traffic() {
            let (echo_port, echo_task) = spawn_echo_server().await;
            let host_key = ConnectionKey("tester@example-recover:22".into());
            let ws = WorkspaceId::new();
            let reg = SshForwardRegistry::default();

            let sshd1 = ForwardTestSshd::connect(host_key.clone()).await;

            let local = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Local,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        description: Some("local".into()),
                        enabled: true,
                        saved: false,
                    },
                )
                .await;
            let dynamic = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Dynamic,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: String::new(),
                        target_port: 0,
                        description: Some("socks".into()),
                        enabled: true,
                        saved: false,
                    },
                )
                .await;
            let remote = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Remote,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        description: Some("remote".into()),
                        enabled: true,
                        saved: false,
                    },
                )
                .await;

            assert_eq!(local.effective_state(), ForwardState::Active);
            assert_eq!(dynamic.effective_state(), ForwardState::Active);
            assert_eq!(remote.effective_state(), ForwardState::Active);

            // Prove data flows over all three before the drop.
            echo_roundtrip(local.bind_port, b"before-local").await;
            socks5_echo_roundtrip(dynamic.bind_port, echo_port, b"before-socks").await;
            echo_roundtrip(remote.bind_port, b"before-remote").await;

            // Unexpected network drop: ALL THREE (including idle local/dynamic
            // and remote!) must leave Listening and enter WaitingToReconnect.
            sshd1.drop_abruptly().await;
            wait_state(&reg, ws, local.id, ForwardState::WaitingToReconnect).await;
            wait_state(&reg, ws, dynamic.id, ForwardState::WaitingToReconnect).await;
            wait_state(&reg, ws, remote.id, ForwardState::WaitingToReconnect).await;

            for fwd in reg.list_workspace(ws, 1) {
                assert_ne!(
                    fwd.status,
                    ForwardStatus::Listening,
                    "forward {:?} must not report stale Listening after drop",
                    fwd.kind
                );
            }

            // Reconnect to the same host -> all three recover on their ORIGINAL ports.
            let sshd2 = ForwardTestSshd::connect(host_key.clone()).await;
            reg.recover_host(&host_key, &sshd2.conn).await;

            let recovered = reg.list_workspace(ws, 1);
            assert_eq!(recovered.len(), 3);
            let r_local = recovered.iter().find(|f| f.id == local.id).unwrap();
            let r_dynamic = recovered.iter().find(|f| f.id == dynamic.id).unwrap();
            let r_remote = recovered.iter().find(|f| f.id == remote.id).unwrap();
            assert_eq!(r_local.effective_state(), ForwardState::Active);
            assert_eq!(r_local.bind_port, local.bind_port);
            assert_eq!(r_dynamic.effective_state(), ForwardState::Active);
            assert_eq!(r_dynamic.bind_port, dynamic.bind_port);
            assert_eq!(r_remote.effective_state(), ForwardState::Active);
            assert_eq!(r_remote.bind_port, remote.bind_port);

            // Verify recovery by sending and receiving data over a NEW connection after reconnect.
            echo_roundtrip(r_local.bind_port, b"after-local").await;
            socks5_echo_roundtrip(r_dynamic.bind_port, echo_port, b"after-socks").await;
            echo_roundtrip(r_remote.bind_port, b"after-remote").await;

            reg.teardown_workspace(ws).await;
            sshd2.drop_abruptly().await;
            echo_task.abort();
        }

        #[tokio::test]
        async fn occupied_original_port_on_reconnect_reports_port_conflict() {
            let (echo_port, echo_task) = spawn_echo_server().await;
            let host_key = ConnectionKey("tester@example-conflict:22".into());
            let ws = WorkspaceId::new();
            let reg = SshForwardRegistry::default();

            let sshd1 = ForwardTestSshd::connect(host_key.clone()).await;
            let local = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Local,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        description: None,
                        enabled: true,
                        saved: false,
                    },
                )
                .await;
            let orig_port = local.bind_port;

            sshd1.drop_abruptly().await;
            wait_state(&reg, ws, local.id, ForwardState::WaitingToReconnect).await;

            // Another process occupies the original port while disconnected.
            let squatter = TcpListener::bind(("127.0.0.1", orig_port))
                .await
                .expect("original port was released while waiting to reconnect");

            // Reconnect -> recovery must report PortConflict on the original port.
            let sshd2 = ForwardTestSshd::connect(host_key.clone()).await;
            reg.recover_host(&host_key, &sshd2.conn).await;

            let list = reg.list_workspace(ws, 1);
            assert_eq!(list.len(), 1);
            match list[0].effective_state() {
                ForwardState::PortConflict { requested_port, .. } => {
                    assert_eq!(requested_port, orig_port);
                }
                other => panic!("expected PortConflict on {orig_port}, got {other:?}"),
            }

            drop(squatter);
            reg.teardown_workspace(ws).await;
            sshd2.drop_abruptly().await;
            echo_task.abort();
        }

        #[tokio::test]
        async fn manual_close_and_deliberate_disconnect_end_temporary_forwards_and_respect_saved_rules()
         {
            let (echo_port, echo_task) = spawn_echo_server().await;
            let host_key = ConnectionKey("tester@example-disconnect:22".into());
            let ws = WorkspaceId::new();
            let reg = SshForwardRegistry::default();

            let sshd1 = ForwardTestSshd::connect(host_key.clone()).await;
            // Two temporary forwards + two saved rules (one enabled, one disabled).
            let temp_manual = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Local,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        description: Some("temp-manual".into()),
                        enabled: true,
                        saved: false,
                    },
                )
                .await;
            let _temp_disconnect = reg
                .establish_workspace(
                    ws,
                    1,
                    sshd1.conn.clone(),
                    &SshForwardRule {
                        kind: SshForwardKind::Local,
                        bind_host: "127.0.0.1".into(),
                        bind_port: 0,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        description: Some("temp-disconnect".into()),
                        enabled: true,
                        saved: false,
                    },
                )
                .await;

            let saved_rules = vec![
                SshForwardRule {
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 0,
                    target_host: "127.0.0.1".into(),
                    target_port: echo_port,
                    description: Some("saved-on".into()),
                    enabled: true,
                    saved: true,
                },
                SshForwardRule {
                    kind: SshForwardKind::Local,
                    bind_host: "127.0.0.1".into(),
                    bind_port: 0,
                    target_host: "127.0.0.1".into(),
                    target_port: echo_port,
                    description: Some("saved-off".into()),
                    enabled: false,
                    saved: true,
                },
            ];
            reg.apply_saved_rules(&ForwardOwner::Workspace(ws), 1, &sshd1.conn, &saved_rules)
                .await;

            // Manually close the first temporary forward.
            reg.remove_workspace(ws, 1, temp_manual.id).await;

            // Deliberately disconnect the host.
            reg.disconnect_host(&host_key).await;
            let after_disc = reg.list_workspace(ws, 1);
            assert!(
                after_disc.iter().all(|f| f.saved),
                "all temporary forwards must end and be removed on deliberate disconnect: {after_disc:?}"
            );
            assert!(
                after_disc
                    .iter()
                    .all(|f| f.effective_state() != ForwardState::WaitingToReconnect),
                "deliberate disconnect must not leave forwards in WaitingToReconnect: {after_disc:?}"
            );

            // Subsequent connection: temporary forwards do NOT return; only saved+enabled
            // rules auto-start, and saved+disabled rules stay off.
            let sshd2 = ForwardTestSshd::connect(host_key.clone()).await;
            reg.recover_host(&host_key, &sshd2.conn).await;
            reg.apply_saved_rules(&ForwardOwner::Workspace(ws), 1, &sshd2.conn, &saved_rules)
                .await;

            let next = reg.list_workspace(ws, 1);
            assert_eq!(next.len(), 2, "only the two saved rules exist: {next:?}");
            let saved_on = next
                .iter()
                .find(|f| f.description.as_deref() == Some("saved-on"))
                .unwrap();
            let saved_off = next
                .iter()
                .find(|f| f.description.as_deref() == Some("saved-off"))
                .unwrap();
            assert_eq!(saved_on.effective_state(), ForwardState::Active);
            assert!(saved_on.enabled);
            echo_roundtrip(saved_on.bind_port, b"saved-on-ok").await;

            assert_eq!(saved_off.effective_state(), ForwardState::Disabled);
            assert!(!saved_off.enabled);

            reg.teardown_workspace(ws).await;
            sshd1.drop_abruptly().await;
            sshd2.drop_abruptly().await;
            echo_task.abort();
        }
    }
}

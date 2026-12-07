//! 连接路由、协议协商、Spawn/Attach 判定与接入前图形 admission。
//! reader 接管之后不再读取此流；attach 预读字节完整移交单一 reader。
use super::{
    PaneRoute, PtySource, RemoteTerminal, RestoreFrom, ShellSpec, SpawnCancellation, TermSize,
    win_size,
};
use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg, DaemonVersion, NativeSshSpec};
use lyrel_core::daemon::transport::{self, Stream};
#[cfg(test)]
use std::io::Read as _;
use std::path::PathBuf;

pub struct PaneHandshake {
    stream: Stream,
    images: crate::legacy_terminal::images::ImageStore,
    /// The endpoint this pane actually reached (local daemon or routed
    /// server). Its feature list decides which capabilities are usable; the
    /// local build's own capabilities are never assumed.
    version: DaemonVersion,
}

/// The spawn request a pending pane carries: the route and grid geometry it
/// opens with, the optional launch context, and the cancellation hook the
/// pending slot owns.
pub struct SpawnRequest<'a> {
    pub route: &'a PaneRoute,
    pub size: TermSize,
    pub cell_w: u16,
    pub cell_h: u16,
    pub cwd: Option<PathBuf>,
    pub shell: Option<ShellSpec>,
    pub owner: Option<String>,
    pub restore: Option<RestoreFrom>,
    pub cancellation: Option<&'a SpawnCancellation>,
}

/// Separate timing breakdown for a batched visible-pane reconnect (#569):
/// control ticket batching time vs per-pane data connection times.
#[derive(Debug, Clone)]
pub struct BatchAttachTimings {
    pub control_request_duration: std::time::Duration,
    pub data_connect_durations: Vec<(u64, std::time::Duration)>,
    pub total_data_connect_duration: std::time::Duration,
}

/// Recorded when a spawn requested scrollback restore, but the negotiated
/// endpoint (local daemon or routed `lyrel-server`) did not advertise
/// [`FEATURE_RESTORE_SCROLLBACK`](lyrel_core::daemon::protocol::FEATURE_RESTORE_SCROLLBACK).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreUnsupported {
    pub pane_id: u64,
    pub build: String,
    pub protocol: u32,
    pub remote: bool,
}

fn gate_restore_for_version(
    restore: Option<RestoreFrom>,
    version: &DaemonVersion,
    remote: bool,
) -> (Option<RestoreFrom>, Option<RestoreUnsupported>) {
    let Some(want) = restore else {
        return (None, None);
    };
    if version.has_feature(lyrel_core::daemon::protocol::FEATURE_RESTORE_SCROLLBACK) {
        return (Some(want), None);
    }
    log::info!(
        "not asking to restore pane {}'s screen: endpoint (build {}, pane protocol v{}, remote={remote}) \
         does not advertise {}",
        want.pane_id,
        version.build,
        version.protocol,
        lyrel_core::daemon::protocol::FEATURE_RESTORE_SCROLLBACK,
    );
    let reason = RestoreUnsupported {
        pane_id: want.pane_id,
        build: version.build.clone(),
        protocol: version.protocol,
        remote,
    };
    (None, Some(reason))
}

impl PaneHandshake {
    fn open(route: &PaneRoute, cell_w: u16, cell_h: u16) -> anyhow::Result<Self> {
        let stream = connect_routed(route)?;
        Self::open_stream(stream, route, cell_w, cell_h)
    }

    fn open_stream(
        mut stream: Stream,
        route: &PaneRoute,
        cell_w: u16,
        cell_h: u16,
    ) -> anyhow::Result<Self> {
        let version = Self::negotiate_pane_protocol(&mut stream, attach_reply_wait(route))?;
        Self::require_pane_colors(&version)?;
        if version.has_feature(lyrel_core::daemon::protocol::FEATURE_VIEWPORT_ATTACH) {
            ClientMsg::SubscribeViewportAttach.encode(&mut stream)?;
        }
        let images = crate::legacy_terminal::images::ImageStore::new();
        images.set_cell_metrics(cell_w, cell_h);
        Self::send_graphics_capacity(&mut stream, &images)?;
        Ok(Self {
            stream,
            images,
            version,
        })
    }

    /// A rendering pane needs the backend's authoritative colour layer. A
    /// backend that predates it would silently drop a program's colour
    /// requests (or answer queries from the wrong table), so the attach is
    /// refused with a user-visible update message instead. Nothing is stopped,
    /// restarted, or replaced here: the old daemon and its panes keep running,
    /// and the user decides when to update.
    fn require_pane_colors(version: &DaemonVersion) -> anyhow::Result<()> {
        if version.has_feature(lyrel_core::daemon::protocol::FEATURE_PANE_COLORS) {
            return Ok(());
        }
        Err(anyhow::anyhow!(
            "pane colours require an updated lyrel daemon or lyrel-server: \
             the backend (build {}, pane protocol v{}) predates pane-local colour state. \
             Update lyrel or lyrel-server; existing panes and the running backend are left untouched",
            version.build,
            version.protocol
        ))
    }

    pub fn spawn_on(request: &SpawnRequest<'_>) -> anyhow::Result<(RemoteTerminal, u64)> {
        match Self::spawn_once(request) {
            Ok(term) => Ok(term),
            Err(first_err) if request.route.is_local() && daemon_not_listening(&first_err) => {
                log::warn!(
                    "local daemon unavailable during spawn; attempting recovery: {first_err:#}"
                );
                if let Err(start_err) = lyrel_core::daemon::spawn::ensure_running() {
                    return Err(anyhow::anyhow!(
                        "daemon not running ({first_err}); starting one failed: {start_err}"
                    ));
                }
                Self::spawn_once(request).map_err(|second_err| {
                    anyhow::anyhow!(
                        "daemon not running ({first_err}); started one but Spawn still failed: {second_err}"
                    )
                })
            }
            Err(first_err)
                if request.route.is_local()
                    && daemon_disconnected_before_spawn_reply(&first_err) =>
            {
                log::warn!(
                    "spawn connection ended before reply; probing daemon without forcing a restart: {first_err:#}"
                );
                if let Err(restart_err) = lyrel_core::daemon::spawn::ensure_running() {
                    return Err(anyhow::anyhow!(
                        "daemon disconnected before Spawn reply ({first_err}); recovery failed: {restart_err}"
                    ));
                }
                Self::spawn_once(request).map_err(|second_err| {
                    anyhow::anyhow!(
                        "daemon disconnected before Spawn reply ({first_err}); recovery attempted but Spawn still failed: {second_err}"
                    )
                })
            }
            Err(err) => Err(err),
        }
    }

    fn spawn_once(request: &SpawnRequest<'_>) -> anyhow::Result<(RemoteTerminal, u64)> {
        let stream = connect_routed(request.route)?;
        Self::spawn_on_stream(stream, request)
    }

    pub(crate) fn spawn_on_stream(
        stream: Stream,
        request: &SpawnRequest<'_>,
    ) -> anyhow::Result<(RemoteTerminal, u64)> {
        let SpawnRequest {
            route,
            size,
            cell_w,
            cell_h,
            cwd,
            shell,
            owner,
            restore,
            cancellation,
        } = request;
        let Self {
            mut stream,
            images,
            version,
        } = Self::open_stream(stream, route, *cell_w, *cell_h)?;
        let await_claim = route.is_local() && cancellation.is_some();
        if await_claim
            && !lyrel_core::daemon::spawn::local_daemon_supports(
                lyrel_core::daemon::protocol::FEATURE_SPAWN_CLAIM,
            )
        {
            anyhow::bail!(
                "the local daemon does not support cancellable pane creation; restart it to update"
            );
        }
        let win = win_size(*size, *cell_w, *cell_h);

        let workspace = spawn_workspace(owner.as_deref(), route);
        let spawned_in = cwd.clone();

        let owner = owner.clone().filter(|_| {
            route.is_local()
                && lyrel_core::daemon::spawn::local_daemon_supports(
                    lyrel_core::daemon::protocol::FEATURE_PANE_OWNER,
                )
        });

        // Gate restore on the endpoint we actually negotiated with (local
        // daemon or routed remote server). If an older remote server did not
        // advertise `FEATURE_RESTORE_SCROLLBACK`, omit `restore` so we never
        // send an unsupported request and surface the reason on the terminal.
        let (restore, restore_unsupported) =
            gate_restore_for_version(restore.clone(), &version, !route.is_local());

        ClientMsg::Spawn {
            cwd: cwd.clone(),
            size: win,
            shell: shell.clone(),
            owner,
            workspace,
            restore,
            allow_remote_clipboard_write: route.allow_remote_clipboard_write(),
            await_claim,
        }
        .encode(&mut stream)?;
        let reply = if let Some(cancellation) = (*cancellation).filter(|_| await_claim) {
            cancellable_spawn_reply_with_images(&mut stream, cancellation, &images)?
        } else {
            spawn_reply(&mut stream, attach_reply_wait(route), "Spawn", &images)?
        };
        let pane_id = match reply {
            DaemonMsg::Spawned { pane_id } => pane_id,
            // Passed through, not wrapped: the caller already logs which
            // spawn this was, and the window shows only this text.
            DaemonMsg::Error(msg) => return Err(anyhow::anyhow!(msg)),
            other => {
                return Err(anyhow::anyhow!(
                    "unexpected daemon reply to Spawn: {other:?}"
                ));
            }
        };

        let pty = PtySource::for_handshake(route, Some(&version));
        let mut term = RemoteTerminal::from_stream_parts(
            stream,
            *size,
            Vec::new(),
            pty,
            false,
            images,
            Some(version),
        )?;
        term.restore_unsupported = restore_unsupported;
        term.connection
            .finish_spawn((*route).clone(), await_claim.then_some((pane_id, win)));
        term.seed_cwd(spawned_in);
        Ok((term, pane_id))
    }

    fn negotiate_pane_protocol(
        stream: &mut Stream,
        wait: std::time::Duration,
    ) -> anyhow::Result<DaemonVersion> {
        let _ = stream.set_read_timeout(Some(wait));
        // This handshake produces a rendering GUI consumer: it asserts the
        // complete monochrome contract so the pane may answer `s` truthfully.
        let result = lyrel_core::daemon::protocol::negotiate_pane_rendering(stream, true);
        let _ = stream.set_read_timeout(None);
        Ok(result?)
    }
    fn send_graphics_capacity(
        stream: &mut Stream,
        images: &crate::legacy_terminal::images::ImageStore,
    ) -> anyhow::Result<()> {
        let (encoded_bytes, decoded_bytes) = images.graphics_capacity();
        ClientMsg::GraphicsCapacity {
            encoded_bytes,
            decoded_bytes,
            offers: true,
        }
        .encode(stream)?;
        Ok(())
    }

    pub fn attach_on(
        route: &PaneRoute,
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        pane_id: u64,
    ) -> anyhow::Result<RemoteTerminal> {
        Self::attach(route, size, cell_w, cell_h, pane_id, None)
    }

    pub fn attach_native_ssh(
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        pane_id: u64,
        spec: &NativeSshSpec,
    ) -> anyhow::Result<RemoteTerminal> {
        Self::attach(&PaneRoute::Local, size, cell_w, cell_h, pane_id, Some(spec))
    }

    fn attach(
        route: &PaneRoute,
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        pane_id: u64,
        native: Option<&NativeSshSpec>,
    ) -> anyhow::Result<RemoteTerminal> {
        let Self {
            mut stream,
            images,
            version,
        } = Self::open(route, cell_w, cell_h)?;
        let win = win_size(size, cell_w, cell_h);

        ClientMsg::Attach {
            pane_id,
            size: win,
            allow_remote_clipboard_write: native.map_or_else(
                || route.allow_remote_clipboard_write(),
                |spec| spec.remote_clipboard_write,
            ),
        }
        .encode(&mut stream)?;
        let buffered = attach_reply_prefix_with_images(
            &mut stream,
            pane_id,
            attach_reply_wait(route),
            &images,
        )?;
        let pty = if native.is_some() {
            PtySource::Raw
        } else {
            PtySource::for_handshake(route, Some(&version))
        };
        let mut term = RemoteTerminal::from_stream_parts(
            stream,
            size,
            buffered,
            pty,
            true,
            images,
            Some(version),
        )?;
        if let Some(spec) = native {
            term.ssh_endpoint = Some((spec.host.clone(), spec.port));
            term.ssh_user = Some(spec.user.clone());
        }
        term.connection.finish_spawn(route.clone(), None);
        Ok(term)
    }

    /// Open an existing v0.5.x pane on its original daemon. No route here
    /// resolves the Next server or permits spawning a pane.
    pub fn open_legacy(
        daemon: &lyrel_core::client::legacy::LegacyDaemon,
        pane_id: u64,
        controller: bool,
    ) -> anyhow::Result<RemoteTerminal> {
        let size = TermSize::new(80, 24);
        let win = win_size(size, 0, 0);
        let mut stream = if controller {
            daemon.take_control(pane_id, win)?
        } else {
            daemon.observe(pane_id, win)?
        };
        let images = crate::legacy_terminal::images::ImageStore::new();
        let buffered = attach_reply_prefix_with_images(
            &mut stream,
            pane_id,
            std::time::Duration::from_secs(3),
            &images,
        )?;
        let version = daemon.version();
        let pty = PtySource::for_handshake(&PaneRoute::Local, Some(version));
        RemoteTerminal::from_stream_with_replay(
            stream,
            size,
            buffered,
            pty,
            true,
            images,
            Some(version.clone()),
            Some(!controller),
        )
    }

    /// Attach to an existing pane as a read-only observer, optionally
    /// presenting a batched attach ticket and requesting bounded sequence
    /// catch-up from `since_seq` (#569).
    pub fn observe_on(
        route: &PaneRoute,
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        pane_id: u64,
        since_seq: Option<u64>,
        ticket: Option<String>,
    ) -> anyhow::Result<RemoteTerminal> {
        let mut stream = connect_routed(route)?;
        let version = Self::negotiate_pane_protocol(&mut stream, attach_reply_wait(route))?;
        Self::require_pane_colors(&version)?;
        let supports_viewport =
            version.has_feature(lyrel_core::daemon::protocol::FEATURE_VIEWPORT_ATTACH);
        let supports_multi =
            version.has_feature(lyrel_core::daemon::protocol::FEATURE_MULTI_CLIENT);
        if supports_viewport {
            ClientMsg::SubscribeViewportAttach.encode(&mut stream)?;
        }
        if supports_multi {
            ClientMsg::SubscribeMultiClient.encode(&mut stream)?;
        }
        let images = crate::legacy_terminal::images::ImageStore::new();
        images.set_cell_metrics(cell_w, cell_h);
        Self::send_graphics_capacity(&mut stream, &images)?;
        let win = win_size(size, cell_w, cell_h);
        if supports_multi {
            ClientMsg::ObserveSince {
                pane_id,
                size: win,
                since_seq,
                ticket,
            }
            .encode(&mut stream)?;
        } else {
            ClientMsg::Observe { pane_id, size: win }.encode(&mut stream)?;
        }
        let buffered = attach_reply_prefix_with_images(
            &mut stream,
            pane_id,
            attach_reply_wait(route),
            &images,
        )?;
        let pty = PtySource::for_handshake(route, Some(&version));
        let mut term = RemoteTerminal::from_stream_parts(
            stream,
            size,
            buffered,
            pty,
            true,
            images,
            Some(version),
        )?;
        term.controlling
            .store(false, std::sync::atomic::Ordering::Release);
        term.connection.finish_spawn(route.clone(), None);
        Ok(term)
    }

    /// Reconnect a batch of visible panes read-only: requests all attach
    /// tickets in ONE control RPC, then opens each pane's data connection,
    /// recording control request time and data connection time separately (#569).
    pub fn observe_batch_with_tickets(
        control: &lyrel_core::daemon::control::ControlClient,
        route: &PaneRoute,
        panes: &[(u64, TermSize, Option<u64>)],
        cell_w: u16,
        cell_h: u16,
    ) -> anyhow::Result<(
        Vec<(u64, anyhow::Result<RemoteTerminal>)>,
        BatchAttachTimings,
    )> {
        let pane_ids: Vec<u64> = panes.iter().map(|(id, _, _)| *id).collect();
        let (tickets, control_request_duration) = control.request_attach_tickets(pane_ids)?;
        let data_started = std::time::Instant::now();
        let mut results = Vec::with_capacity(panes.len());
        let mut data_connect_durations = Vec::with_capacity(panes.len());
        for ((pane_id, size, since_seq), ticket_info) in panes.iter().zip(tickets.into_iter()) {
            let t0 = std::time::Instant::now();
            let res = match ticket_info.ticket {
                Some(token) => Self::observe_on(
                    route,
                    *size,
                    cell_w,
                    cell_h,
                    *pane_id,
                    *since_seq,
                    Some(token),
                ),
                None => Err(anyhow::anyhow!("no such pane {pane_id}")),
            };
            data_connect_durations.push((*pane_id, t0.elapsed()));
            results.push((*pane_id, res));
        }
        let timings = BatchAttachTimings {
            control_request_duration,
            data_connect_durations,
            total_data_connect_duration: data_started.elapsed(),
        };
        Ok((results, timings))
    }

    /// Opens the daemon connection a relink will adopt, and waits for the
    /// daemon's verdict on the `Attach`. Bytes read past the verdict are
    /// returned so the adopted reader loses none of the replay. Waiting here
    /// is what makes a relink's failure classifiable: fire-and-forget handed
    /// a "no such pane" refusal to the reader thread, which could only die
    /// with it — indistinguishable from the link dropping again.
    pub fn open_relink(
        route: &PaneRoute,
        pane_id: u64,
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        images: crate::legacy_terminal::images::ImageStore,
    ) -> anyhow::Result<(Stream, Vec<u8>, DaemonVersion)> {
        let mut stream = connect_routed(route)?;
        let version = Self::negotiate_pane_protocol(&mut stream, attach_reply_wait(route))?;
        Self::require_pane_colors(&version)?;
        if version.has_feature(lyrel_core::daemon::protocol::FEATURE_VIEWPORT_ATTACH) {
            ClientMsg::SubscribeViewportAttach.encode(&mut stream)?;
        }

        Self::send_graphics_capacity(&mut stream, &images)?;
        ClientMsg::Attach {
            pane_id,
            size: win_size(size, cell_w, cell_h),
            allow_remote_clipboard_write: route.allow_remote_clipboard_write(),
        }
        .encode(&mut stream)?;
        let buffered = attach_reply_prefix_with_images(
            &mut stream,
            pane_id,
            attach_reply_wait(route),
            &images,
        )?;
        Ok((stream, buffered, version))
    }

    /// `remote_start_dir` is a directory on the far host, carried as
    /// [`ClientMsg::SpawnNativeSsh`]'s `cwd`.
    pub fn spawn_native_ssh(
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        remote_start_dir: Option<PathBuf>,
        spec: Box<NativeSshSpec>,
        restore: Option<RestoreFrom>,
    ) -> anyhow::Result<(RemoteTerminal, u64)> {
        if restore.is_none() {
            return Self::spawn_native_ssh_once(
                size,
                cell_w,
                cell_h,
                remote_start_dir,
                spec,
                None,
                false,
            );
        }
        match Self::spawn_native_ssh_once(
            size,
            cell_w,
            cell_h,
            remote_start_dir.clone(),
            spec.clone(),
            restore.clone(),
            false,
        ) {
            Err(first_err) if daemon_disconnected_before_spawn_reply(&first_err) => {
                log::warn!(
                    "spawn connection ended before reply; probing daemon without forcing a restart: {first_err:#}"
                );
                if let Err(restart_err) = lyrel_core::daemon::spawn::ensure_running() {
                    return Err(anyhow::anyhow!(
                        "daemon disconnected before SpawnNativeSsh reply ({first_err}); recovery failed: {restart_err}"
                    ));
                }
                Self::spawn_native_ssh_once(size, cell_w, cell_h, remote_start_dir, spec, restore, true)
                    .map_err(|second_err| anyhow::anyhow!("daemon disconnected before SpawnNativeSsh reply ({first_err}); reopen retry failed: {second_err:#}"))
            }
            other => other,
        }
    }

    fn spawn_native_ssh_once(
        size: TermSize,
        cell_w: u16,
        cell_h: u16,
        remote_start_dir: Option<PathBuf>,
        spec: Box<NativeSshSpec>,
        restore: Option<RestoreFrom>,
        reopen_retry: bool,
    ) -> anyhow::Result<(RemoteTerminal, u64)> {
        let Self {
            mut stream,
            images,
            version,
        } = Self::open(&PaneRoute::Local, cell_w, cell_h)?;
        let win = win_size(size, cell_w, cell_h);
        let endpoint = (spec.host.clone(), spec.port);
        let user = spec.user.clone();
        let auto_supplied_password = spec.password.is_some();

        let (restore, restore_unsupported) = gate_restore_for_version(restore, &version, false);

        ClientMsg::SpawnNativeSsh {
            cwd: remote_start_dir,
            size: win,
            spec,
            restore,
            reopen_retry,
        }
        .encode(&mut stream)?;
        // Native SSH is always dialled through the local daemon, whatever the
        // far end turns out to be, so this waits on the local budget.
        let pane_id = match spawn_reply(
            &mut stream,
            attach_reply_wait(&PaneRoute::Local),
            "SpawnNativeSsh",
            &images,
        )? {
            DaemonMsg::Spawned { pane_id } => pane_id,
            DaemonMsg::Error(msg) => {
                return Err(anyhow::anyhow!("daemon refused SpawnNativeSsh: {msg}"));
            }
            other => {
                return Err(anyhow::anyhow!(
                    "unexpected daemon reply to SpawnNativeSsh: {other:?}"
                ));
            }
        };

        // The local daemon dialled this one, but it opened no pty for it: the
        // pane is an ssh channel bridged straight through, so the bytes are the
        // far host's raw pty and no conhost ever sees them.
        let mut term = RemoteTerminal::from_stream_parts(
            stream,
            size,
            Vec::new(),
            PtySource::Raw,
            false,
            images,
            Some(version),
        )?;
        term.restore_unsupported = restore_unsupported;
        term.ssh_endpoint = Some(endpoint);
        term.ssh_user = Some(user);
        term.auto_supplied_password = auto_supplied_password;
        Ok((term, pane_id))
    }
}

/// The workspace id a spawn carries, so the pane's shell gets `$LYREL_WS` and a
/// CLI running in it can use workspace-scoped verbs with no argument.
///
/// This is the same id as `owner`, but decided separately: `owner` is also
/// gated on FEATURE_PANE_OWNER, while the workspace field rides the owned spawn
/// kind and needs no feature probe. Local routes only — a remote server keeps
/// its own machine tree, and this id names a workspace in ours.
fn spawn_workspace(owner: Option<&str>, route: &PaneRoute) -> Option<String> {
    owner.filter(|_| route.is_local()).map(|id| id.to_string())
}

fn daemon_not_listening(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            )
        })
    })
}

/// How long an `Attach` may stay silent before it is called unanswered.
///
/// Only a silent connection ever pays this: a dead pane answers `Error` at
/// once and a live one answers `Size` at once, so the budget is not a cost in
/// the common case. What bounds it is the caller — a local restore attaches
/// synchronously on the UI thread, one pane after another, so N silent panes
/// hold the window still for N times this. What argues for more is the other
/// side of the same silence: a daemon merely slow to serve — an execve handoff
/// keeps the listener and its backlog across the exec, and a fresh daemon is
/// adopting panes and seeding ids before it can take an `Attach` — would have
/// served this connection a moment later, and calling it unanswered spawns a
/// fresh pane over a live one, carries the live pane's history onto it and
/// starts an agent resume against a session the old process still holds. The
/// [`AttachUnanswered`] verdict is confirmed against that case in `attach_on`
/// rather than by waiting longer here.
fn attach_reply_wait(route: &PaneRoute) -> std::time::Duration {
    match route.is_local() {
        true => std::time::Duration::from_secs(2),
        false => std::time::Duration::from_secs(15),
    }
}

fn graphics_admission_reply(
    message: DaemonMsg,
    stream: &mut Stream,
    images: &crate::legacy_terminal::images::ImageStore,
) -> std::io::Result<Option<DaemonMsg>> {
    match message {
        DaemonMsg::GraphicsOffer {
            token,
            key,
            width,
            height,
            encoded_bytes,
            metadata_bytes,
        } => {
            let accepted = images.offer(token, key, width, height, encoded_bytes, metadata_bytes);
            if let Err(error) = (ClientMsg::GraphicsGrant { token, accepted }).encode(stream) {
                images.cancel_offer(token);
                return Err(error);
            }
            Ok(None)
        }
        DaemonMsg::GraphicsCancel { token } => {
            images.cancel_offer(token);
            Ok(None)
        }
        message => Ok(Some(message)),
    }
}

#[cfg(test)]
fn cancellable_spawn_reply(
    stream: &mut Stream,
    cancellation: &SpawnCancellation,
) -> anyhow::Result<DaemonMsg> {
    cancellable_spawn_reply_with_images(stream, cancellation, &crate::legacy_terminal::images::ImageStore::new())
}

/// Polling only bounds cancellation latency, not pane creation. Read's caller
/// retains partial frames, so a delayed or split Spawned frame is never lost.
fn cancellable_spawn_reply_with_images(
    stream: &mut Stream,
    cancellation: &SpawnCancellation,
    images: &crate::legacy_terminal::images::ImageStore,
) -> anyhow::Result<DaemonMsg> {
    struct Reader<'a> {
        stream: &'a mut Stream,
        cancellation: &'a SpawnCancellation,
    }
    impl std::io::Read for Reader<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            loop {
                if self.cancellation.cancelled() {
                    return Err(std::io::Error::other("pane spawn cancelled"));
                }
                match self.stream.read(bytes) {
                    Err(error) if would_block(&error) => continue,
                    result => return result,
                }
            }
        }
    }
    stream.set_read_timeout(Some(std::time::Duration::from_millis(100)))?;
    let reply = loop {
        let message = DaemonMsg::read(&mut Reader {
            stream: &mut *stream,
            cancellation,
        });
        match message.and_then(|message| graphics_admission_reply(message, stream, images)) {
            Ok(Some(message)) => break Ok(message),
            Ok(None) => continue,
            Err(error) => break Err(error),
        }
    };
    let reset = stream.set_read_timeout(None);
    if cancellation.cancelled() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
        images.cancel_unclaimed_offers();
        anyhow::bail!("pane spawn cancelled");
    }
    reset?;
    if reply.is_err() {
        images.cancel_unclaimed_offers();
    }
    reply.map_err(|error| anyhow::Error::new(error).context("reading the daemon's answer to Spawn"))
}

/// Legacy synchronous/native-SSH callers retain their bounded exchange. GUI
/// shell creation instead uses `cancellable_spawn_reply`: expiration is not a
/// failed Spawn, because the daemon may still be creating its real pane.
fn spawn_reply(
    stream: &mut Stream,
    wait: std::time::Duration,
    what: &str,
    images: &crate::legacy_terminal::images::ImageStore,
) -> anyhow::Result<DaemonMsg> {
    let _ = stream.set_read_timeout(Some(wait));
    let reply = loop {
        match DaemonMsg::read(stream)
            .and_then(|message| graphics_admission_reply(message, stream, images))
        {
            Ok(Some(message)) => break Ok(message),
            Ok(None) => continue,
            Err(error) => break Err(error),
        }
    };
    let _ = stream.set_read_timeout(None);
    if reply.is_err() {
        images.cancel_unclaimed_offers();
    }
    match reply {
        Ok(msg) => Ok(msg),
        Err(e) if would_block(&e) => {
            log::warn!("daemon request timed out; request={what} timeout={wait:?}");
            Err(anyhow::anyhow!("no answer to {what} within {wait:?}"))
        }
        Err(e) => {
            Err(anyhow::Error::new(e).context(format!("reading the daemon's answer to {what}")))
        }
    }
}

/// An `Attach` that produced no bytes within its wait — nobody served the
/// connection. Distinct from a refusal (`Error` frame) and from a hangup so
/// the caller can say the true thing: the pane may well still exist.
#[derive(Debug)]
struct AttachUnanswered {
    pane_id: u64,
    wait: std::time::Duration,
}

impl std::fmt::Display for AttachUnanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the daemon did not answer Attach for pane {} within {:?} (an attached pane replays \
             its screen at once, so nobody is serving this connection)",
            self.pane_id, self.wait
        )
    }
}

impl std::error::Error for AttachUnanswered {}

/// Whether `err` is an `Attach` that went unanswered, as opposed to refused or
/// hung up on. The pane behind an unanswered attach may still be alive.
#[cfg(all(test, unix))]
fn attach_unanswered(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.downcast_ref::<AttachUnanswered>().is_some())
}

/// The daemon explicitly reported that the requested pane does not exist.
/// Other Error frames (including graphics admission failures) are retryable
/// attach failures, not evidence that the original session is gone.
#[derive(Debug)]
struct AttachRefused {
    message: String,
}

impl std::fmt::Display for AttachRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "daemon refused Attach: {}", self.message)
    }
}

impl std::error::Error for AttachRefused {}

/// Whether the daemon explicitly reported the requested pane missing. Only
/// this verdict permits abandoning a relink or spawning a replacement shell.
pub fn attach_refused(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.downcast_ref::<AttachRefused>().is_some())
}

/// Reads far enough into the daemon's answer to an `Attach` to classify it, and
/// hands back every byte read so the reader thread loses none of the replay.
///
/// Silence is a verdict, not a quiet pane. A daemon that attached replays the
/// pane's ring before it reads a byte of our input, and the ring always holds
/// a segment, so the first frame on a good attach is a `Size` — a quiet pane
/// still sends that. An `Attach` that produced nothing within `wait` is one
/// nobody is serving: a daemon still mid-restart, a socket held open by a
/// process that will never read it. Taken for success it gave the window a
/// pane drawn as restored whose every keystroke went into that socket — no
/// fresh shell, no restored-screen banner, no agent resume, and Ctrl-C did
/// nothing (#673). Treat it as an attach failure and retain the pane identity;
/// only an explicit missing-pane reply allows a replacement shell.
#[cfg(test)]
pub fn attach_reply_prefix(
    stream: &mut Stream,
    pane_id: u64,
    wait: std::time::Duration,
) -> anyhow::Result<Vec<u8>> {
    attach_reply_prefix_with_images(stream, pane_id, wait, &crate::legacy_terminal::images::ImageStore::new())
}

fn attach_reply_prefix_with_images(
    stream: &mut Stream,
    pane_id: u64,
    wait: std::time::Duration,
    images: &crate::legacy_terminal::images::ImageStore,
) -> anyhow::Result<Vec<u8>> {
    let result = attach_reply_prefix_inner(stream, pane_id, wait, images);
    if result.is_err() {
        images.cancel_unclaimed_offers();
        let _ = stream.set_read_timeout(None);
    }
    result
}

fn attach_reply_prefix_inner(
    stream: &mut Stream,
    pane_id: u64,
    wait: std::time::Duration,
    images: &crate::legacy_terminal::images::ImageStore,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;

    let _ = stream.set_read_timeout(Some(wait));
    let mut buffered: Vec<u8> = Vec::new();
    let mut scratch = [0u8; 4096];
    let mut kind = None;
    while kind.is_none() {
        match stream.read(&mut scratch) {
            Ok(0) => {
                let _ = stream.set_read_timeout(None);
                return Err(anyhow::anyhow!(
                    "the daemon closed the connection without answering Attach for pane {pane_id}"
                ));
            }
            Ok(n) => buffered.extend_from_slice(&scratch[..n]),
            Err(e) if would_block(&e) => break,
            Err(e) => {
                let _ = stream.set_read_timeout(None);
                return Err(anyhow::Error::new(e).context(format!(
                    "reading the daemon's answer to Attach for pane {pane_id}"
                )));
            }
        }
        kind = lyrel_core::daemon::protocol::peek_frame_kind(&buffered);
        while kind.is_some_and(lyrel_core::daemon::protocol::is_graphics_admission_kind) {
            let Some((frame_kind, payload)) =
                lyrel_core::daemon::protocol::take_frame(&mut buffered)?
            else {
                kind = None;
                break;
            };
            let message = DaemonMsg::from_frame(frame_kind, payload)?;
            graphics_admission_reply(message, stream, images)?;
            kind = lyrel_core::daemon::protocol::peek_frame_kind(&buffered);
        }
    }
    let _ = stream.set_read_timeout(None);
    if buffered.is_empty() {
        return Err(anyhow::Error::new(AttachUnanswered { pane_id, wait }));
    }
    if !kind.is_some_and(lyrel_core::daemon::protocol::is_error_kind) {
        return Ok(buffered);
    }
    let message = read_error_frame(stream, &mut buffered, wait).ok_or_else(|| {
        anyhow::anyhow!("incomplete daemon error answering Attach for pane {pane_id}")
    })?;
    if message == format!("no such pane {pane_id}") {
        Err(anyhow::Error::new(AttachRefused { message }))
    } else {
        Err(anyhow::anyhow!("daemon refused Attach: {message}"))
    }
}

fn read_error_frame(
    stream: &mut Stream,
    buffered: &mut Vec<u8>,
    wait: std::time::Duration,
) -> Option<String> {
    use std::io::Read as _;

    let _ = stream.set_read_timeout(Some(wait));
    let mut scratch = [0u8; 1024];
    let message = loop {
        match lyrel_core::daemon::protocol::take_frame(buffered) {
            Ok(Some(frame)) => match DaemonMsg::from_frame(frame.0, frame.1) {
                Ok(DaemonMsg::Error(message)) => break Some(message),
                _ => break None,
            },
            Ok(None) => match stream.read(&mut scratch) {
                Ok(0) => break None,
                Ok(n) => buffered.extend_from_slice(&scratch[..n]),
                Err(_) => break None,
            },
            Err(_) => break None,
        }
    };
    let _ = stream.set_read_timeout(None);
    message
}

fn would_block(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn daemon_disconnected_before_spawn_reply(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
            )
        })
    })
}

pub fn connect() -> anyhow::Result<Stream> {
    transport::connect().map_err(|e| {
        anyhow::Error::new(e).context(format!(
            "connect to daemon at {}",
            transport::endpoint_display()
        ))
    })
}

pub fn connect_routed(route: &PaneRoute) -> anyhow::Result<Stream> {
    if let PaneRoute::Unroutable(reason) = route {
        return Err(anyhow::anyhow!("{reason}"));
    }
    let Some(header) = route.header() else {
        return connect();
    };

    lyrel_core::host::guard_off_ui();

    // No `ensure_wsl_server` here on purpose. The daemon runs exactly the same
    // probe inside `router::open_link` before it opens the link, so asking from
    // this side too bought nothing and cost a second full round of `wsl.exe`
    // invocations — five of them, serially, on every single pane. On a machine
    // where a `wsl.exe` round trip is slow (issue #454 measured 3.3s) that
    // duplicate was half of the wait before a new tab could take a key.
    //
    // Nothing is lost by dropping it: the returned path was discarded, the
    // failure is reported just as well through the route ack below, and the
    // first-install consent question still reaches this process — the daemon
    // runs its probe under `RouteSetup::blocking`, which installs the relay
    // that turns the question into a frame on this very connection.
    let mut stream = connect()?;
    let ack = lyrel_core::daemon::router::negotiate(&mut stream, header)
        .map_err(|e| anyhow::anyhow!("route this pane to {}: {e}", header.describe()))?;
    log::debug!(
        "pane routed to {} over {}",
        header.describe(),
        ack.link.as_deref().unwrap_or("?")
    );
    Ok(stream)
}

#[cfg(test)]
mod color_capability_tests {
    use super::*;
    use lyrel_core::daemon::protocol::{FEATURE_PANE_COLORS, PROTOCOL_VERSION};

    /// A backend without the colour guarantee is refused before any attach or
    /// spawn is sent, with the negotiated build and protocol named. This is the
    /// same `io::Error`/`anyhow` path the window already shows for a failed
    /// pane handshake — not a log line or an internal capability enum.
    #[test]
    fn an_old_backend_is_refused_with_a_visible_update_error() {
        let old = DaemonVersion {
            protocol: PROTOCOL_VERSION,
            build: "26.7.4".into(),
            features: Vec::new(),
            instance: "old-instance".into(),
        };
        let message = PaneHandshake::require_pane_colors(&old)
            .expect_err("a backend without pane-colour state must be refused")
            .to_string();
        assert!(
            message
                .to_lowercase()
                .contains("update lyrel or lyrel-server"),
            "the refusal must tell the user what to do: {message}"
        );
        assert!(
            message.contains("26.7.4") && message.contains(&format!("v{PROTOCOL_VERSION}")),
            "the refusal must name the negotiated backend: {message}"
        );
        assert!(
            message.contains("left untouched"),
            "the refusal must not imply that panes or the daemon were stopped: {message}"
        );
    }

    #[test]
    fn a_backend_that_advertises_the_feature_is_accepted() {
        let current = DaemonVersion {
            protocol: PROTOCOL_VERSION,
            build: "test".into(),
            features: vec![FEATURE_PANE_COLORS.into()],
            instance: "new-instance".into(),
        };
        PaneHandshake::require_pane_colors(&current).expect("advertised feature is sufficient");
    }
}

#[cfg(all(test, unix))]
mod attach_tests;
#[cfg(test)]
mod spawn_tests;

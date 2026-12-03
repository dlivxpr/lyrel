use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use russh::client::Msg;
use russh::{Channel, ChannelMsg};

use crate::daemon::install::ProvedServer;
use crate::daemon::protocol::WinSize;
use crate::daemon::remote_link::RemoteEntry;

use super::ConnectionKey;
use super::forward::RemoteForwardTable;

const DATA_CHANNEL_DEPTH: usize = 16;

/// How long a connection the server refused a session on is passed over when
/// the cache hands one out. Nothing tells us when one of its sessions closes,
/// so after this it is asked again: one refused round trip if it is still
/// full, a free slot if a pane on it has gone since.
const SATURATION_HOLD: Duration = Duration::from_secs(30);

/// How long a channel open may wait for the server's answer before the
/// connection it was asked on is written off. Only for the opens the server
/// answers by itself (session, direct-streamlocal) — not direct-tcpip, whose
/// answer waits on a connect of the server's own.
///
/// One round trip on a healthy link. A connection whose peer stopped
/// answering — a stalled path, a host that rebooted under it — never answers
/// and never errors either: its TCP socket stays established for as long as
/// nothing is sent on it, and russh waits on the confirmation for ever. Every
/// open on such a connection used to hang, the cache kept handing it out, and
/// the link it backed showed "connected" while nothing could reach the
/// machine.
#[cfg(not(test))]
const CHANNEL_OPEN_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(test)]
const CHANNEL_OPEN_TIMEOUT: Duration = Duration::from_secs(2);

pub type SharedConnection = Arc<Mutex<Weak<SshConnection>>>;
pub type SharedExitCode = Arc<Mutex<Option<i32>>>;

pub enum ChannelCmd {
    Data(Vec<u8>),
    Resize(WinSize),
    Close,
}

pub struct SshSessionHandle {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<ChannelCmd>,
}

impl SshSessionHandle {
    pub fn resize(&self, size: WinSize) {
        let _ = self.cmd_tx.send(ChannelCmd::Resize(size));
    }

    pub fn close(&self) {
        let _ = self.cmd_tx.send(ChannelCmd::Close);
    }

    fn send_data(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.cmd_tx
            .send(ChannelCmd::Data(bytes))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ssh channel closed"))
    }
}

pub struct SshReader {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    leftover: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl SshReader {
    pub(crate) async fn recv_async(&mut self) -> Option<Vec<u8>> {
        if self.eof {
            return None;
        }
        loop {
            match self.rx.recv().await {
                Some(data) if !data.is_empty() => return Some(data),
                Some(_) => continue,
                None => {
                    self.eof = true;
                    return None;
                }
            }
        }
    }

    pub(crate) fn stash_prefetched(&mut self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if self.pos >= self.leftover.len() {
            self.leftover = data;
            self.pos = 0;
        } else {
            self.leftover.extend_from_slice(&data);
        }
    }

    pub(crate) fn mark_eof(&mut self) {
        self.eof = true;
    }

    pub(crate) fn read_or_idle(
        &mut self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> io::Result<crate::daemon::pane::idle_wake::ReadOrIdle> {
        use crate::daemon::pane::idle_wake::ReadOrIdle;

        if self.pos < self.leftover.len() {
            let n = (self.leftover.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.leftover[self.pos..self.pos + n]);
            self.pos += n;
            if self.pos >= self.leftover.len() {
                self.leftover.clear();
                self.leftover.shrink_to_fit();
                self.pos = 0;
            }
            return Ok(ReadOrIdle::Bytes(n));
        }
        if self.eof {
            return Ok(ReadOrIdle::Eof);
        }
        // Fast path: non-blocking check before entering the runtime timer.
        loop {
            match self.rx.try_recv() {
                Ok(data) if !data.is_empty() => {
                    self.leftover = data;
                    self.pos = 0;
                    return self.read_or_idle(buf, timeout);
                }
                Ok(_) => continue,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    self.eof = true;
                    return Ok(ReadOrIdle::Eof);
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
            }
        }
        let handle = super::SshManager::global().handle();
        let res = handle.block_on(async {
            tokio::time::timeout(timeout, async {
                loop {
                    match self.rx.recv().await {
                        Some(data) if !data.is_empty() => return Some(data),
                        Some(_) => continue,
                        None => return None,
                    }
                }
            })
            .await
        });
        match res {
            Ok(Some(data)) => {
                self.leftover = data;
                self.pos = 0;
                self.read_or_idle(buf, timeout)
            }
            Ok(None) => {
                self.eof = true;
                Ok(ReadOrIdle::Eof)
            }
            Err(_) => Ok(ReadOrIdle::Idle),
        }
    }
}

impl Read for SshReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.leftover.len() {
            if self.eof {
                return Ok(0);
            }
            match self.rx.blocking_recv() {
                Some(data) if !data.is_empty() => {
                    self.leftover = data;
                    self.pos = 0;
                }
                Some(_) => continue,
                None => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
        let n = (self.leftover.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.leftover[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

pub struct SshWriter {
    handle: Arc<SshSessionHandle>,
}

impl Write for SshWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.handle.send_data(buf.to_vec())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct BridgeEnds {
    pub reader: SshReader,
    pub writer: SshWriter,
    pub handle: Arc<SshSessionHandle>,
    pub data_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    pub cmd_rx: tokio::sync::mpsc::UnboundedReceiver<ChannelCmd>,
    pub exit_code: SharedExitCode,
}

pub fn make_bridge() -> BridgeEnds {
    let (data_tx, data_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(DATA_CHANNEL_DEPTH);
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<ChannelCmd>();
    let handle = Arc::new(SshSessionHandle { cmd_tx });
    BridgeEnds {
        reader: SshReader {
            rx: data_rx,
            leftover: Vec::new(),
            pos: 0,
            eof: false,
        },
        writer: SshWriter {
            handle: handle.clone(),
        },
        handle,
        data_tx,
        cmd_rx,
        exit_code: Arc::new(Mutex::new(None)),
    }
}

fn signal_exit_code(sig: &russh::Sig) -> i32 {
    let num = match sig {
        russh::Sig::HUP => 1,
        russh::Sig::INT => 2,
        russh::Sig::QUIT => 3,
        russh::Sig::ILL => 4,
        russh::Sig::ABRT => 6,
        russh::Sig::FPE => 8,
        russh::Sig::KILL => 9,
        russh::Sig::USR1 => 10,
        russh::Sig::SEGV => 11,
        russh::Sig::PIPE => 13,
        russh::Sig::ALRM => 14,
        russh::Sig::TERM => 15,
        russh::Sig::Custom(_) => 0,
    };
    128 + num
}

fn pixels(size: WinSize) -> (u32, u32) {
    (
        u32::from(size.cols).saturating_mul(u32::from(size.cell_w)),
        u32::from(size.rows).saturating_mul(u32::from(size.cell_h)),
    )
}

/// How long `drive_channel` waits after `CHANNEL_EOF` for a trailing
/// `exit-status` / `exit-signal` request before closing the pane reader.
/// OpenSSH `sshd` routinely sends `EOF` before `exit-status` and `CLOSE`.
const POST_EOF_EXIT_STATUS_TIMEOUT: Duration = Duration::from_millis(500);

pub async fn drive_channel(
    mut channel: Channel<Msg>,
    data_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<ChannelCmd>,
    exit_code: SharedExitCode,
    _conn: Arc<SshConnection>,
) {
    loop {
        tokio::select! {
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) => {
                    if data_tx.send(data.to_vec()).await.is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    if data_tx.send(data.to_vec()).await.is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    *exit_code.lock().unwrap() = Some(exit_status as i32);
                }
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    *exit_code.lock().unwrap() = Some(signal_exit_code(&signal_name));
                }
                Some(ChannelMsg::Eof) => {
                    if exit_code.lock().unwrap().is_none() {
                        let _ = tokio::time::timeout(POST_EOF_EXIT_STATUS_TIMEOUT, async {
                            while let Some(msg) = channel.wait().await {
                                match msg {
                                    ChannelMsg::ExitStatus { exit_status } => {
                                        *exit_code.lock().unwrap() = Some(exit_status as i32);
                                        break;
                                    }
                                    ChannelMsg::ExitSignal { signal_name, .. } => {
                                        *exit_code.lock().unwrap() =
                                            Some(signal_exit_code(&signal_name));
                                        break;
                                    }
                                    ChannelMsg::Close => break,
                                    _ => {}
                                }
                            }
                        })
                        .await;
                    }
                    break;
                }
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            },
            cmd = cmd_rx.recv() => match cmd {
                Some(ChannelCmd::Data(bytes)) => {
                    let _ = channel.data(&bytes[..]).await;
                }
                Some(ChannelCmd::Resize(size)) => {
                    let (pw, ph) = pixels(size);
                    let _ = channel
                        .window_change(u32::from(size.cols), u32::from(size.rows), pw, ph)
                        .await;
                }
                Some(ChannelCmd::Close) | None => break,
            }
        }
    }
    // Every way out closes, not only the pane's own Close. A pane whose
    // reader is gone leaves a shell still running on the far side, and only
    // a CHANNEL_CLOSE from here gives sshd that session back. After a close
    // the server sent first, both of these put nothing on the wire.
    let _ = channel.eof().await;
    let _ = channel.close().await;
}

/// A session channel for one command, closed whichever way its holder leaves.
///
/// russh sends nothing for a `Channel` that is dropped. Its one close-on-drop
/// sits behind `into_stream`, and a command's output is read with `wait`, not
/// through a stream. Left to the holder, a `?` after the open or the timeout
/// wrapped around the whole exchange leaves the channel open on the server
/// for as long as the connection lives — and sshd counts every one of those
/// against `MaxSessions`, refusing the eleventh.
pub struct CommandChannel {
    channel: Option<Channel<Msg>>,
    runtime: tokio::runtime::Handle,
}

impl CommandChannel {
    fn new(channel: Channel<Msg>) -> Self {
        Self {
            channel: Some(channel),
            // Taken here, on the runtime by construction, rather than looked
            // up in `drop`, which runs wherever the holder is let go.
            runtime: tokio::runtime::Handle::current(),
        }
    }
}

impl std::ops::Deref for CommandChannel {
    type Target = Channel<Msg>;

    fn deref(&self) -> &Channel<Msg> {
        self.channel.as_ref().expect("held until drop")
    }
}

impl std::ops::DerefMut for CommandChannel {
    fn deref_mut(&mut self) -> &mut Channel<Msg> {
        self.channel.as_mut().expect("held until drop")
    }
}

impl Drop for CommandChannel {
    fn drop(&mut self) {
        // `close` only queues the CHANNEL_CLOSE for the session task, which
        // outlives this channel and writes it — the same best effort russh's
        // own close-on-drop makes. A channel the server closed first is
        // already out of the session's table, so this puts nothing more on
        // the wire for it.
        if let Some(channel) = self.channel.take() {
            self.runtime.spawn(async move {
                let _ = channel.close().await;
            });
        }
    }
}

/// sshd's answer to a session open once the connection's `MaxSessions` are
/// all taken, by channels still running or by ones never closed. It says
/// nothing about this channel and everything about the connection — which is
/// full, not broken: every session already on it keeps working.
fn refuses_every_session(e: &russh::Error) -> bool {
    matches!(
        e,
        russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)
    )
}

static NEXT_CONNECTION_GEN: AtomicU64 = AtomicU64::new(1);

pub struct SshConnection {
    /// Not behind a lock. Every request on it takes `&self` and waits on a
    /// reply of its own, and a lock held across that wait — a full network
    /// round trip — made every pane on the connection open its channel after
    /// the one before it: a workspace of twenty tabs on a 300ms link took ten
    /// seconds to come back, one tab at a time.
    handle: russh::client::Handle<super::handler::ClientHandler>,
    key: ConnectionKey,
    /// Monotonic carrier generation so port forward recovery distinguishes
    /// the dropped connection from a freshly dialled one on the same host.
    generation: u64,
    remote_forwards: RemoteForwardTable,
    alive: AtomicBool,
    /// Broadcasts `true` the instant this carrier dies — either via
    /// `ClientHandler::disconnected`, `ClientHandler::drop`, or `mark_dead()`.
    dead_tx: tokio::sync::watch::Sender<bool>,
    remote_entry: tokio::sync::Mutex<Option<RemoteEntry>>,
    /// What this connection's server probe proved, once it has. See
    /// [`SshConnection::proved_server`].
    proved_server: Mutex<Option<ProvedServer>>,
    /// When the server last refused a session here for being at its limit.
    /// See [`SshConnection::is_saturated`].
    saturated_at: Mutex<Option<Instant>>,
}

impl SshConnection {
    pub(super) fn new_with_dead_tx(
        handle: russh::client::Handle<super::handler::ClientHandler>,
        key: ConnectionKey,
        remote_forwards: RemoteForwardTable,
        dead_tx: tokio::sync::watch::Sender<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            handle,
            key,
            generation: NEXT_CONNECTION_GEN.fetch_add(1, Ordering::Relaxed),
            remote_forwards,
            alive: AtomicBool::new(true),
            dead_tx,
            remote_entry: tokio::sync::Mutex::new(None),
            proved_server: Mutex::new(None),
            saturated_at: Mutex::new(None),
        })
    }

    pub fn key(&self) -> &ConnectionKey {
        &self.key
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn subscribe_dead(&self) -> tokio::sync::watch::Receiver<bool> {
        self.dead_tx.subscribe()
    }

    pub fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) || *self.dead_tx.borrow() {
            return false;
        }
        !self.handle.is_closed()
    }

    pub(super) fn mark_dead(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.dead_tx.send(true);
    }

    /// Whether the server recently refused a session here because every one
    /// it allows on this connection is taken (sshd's `MaxSessions`, ten by
    /// default — one per remote pane).
    ///
    /// A full connection is not a dead one. Retiring it used to be the answer,
    /// and it took the connection out of the cache while every pane on it was
    /// still using it: the next pane dialled a fresh link and paid a whole
    /// handshake and server probe for it, and so did everything short-lived
    /// after that, because nothing held the replacement. The cache passes a
    /// full connection over instead and adds another beside it.
    pub fn is_saturated(&self) -> bool {
        self.saturated_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some_and(|at| at.elapsed() < SATURATION_HOLD)
    }

    fn set_saturated(&self, saturated: bool) {
        *self
            .saturated_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = saturated.then(Instant::now);
    }

    /// Waits out `open` for at most [`CHANNEL_OPEN_TIMEOUT`]. A connection
    /// that does not answer in time is marked dead, so the cache stops handing
    /// it out and the next open dials a fresh one; whatever is already running
    /// on it is left alone.
    async fn bounded_open<T>(
        &self,
        what: &str,
        open: impl std::future::Future<Output = Result<T, russh::Error>>,
    ) -> Result<T, russh::Error> {
        match tokio::time::timeout(CHANNEL_OPEN_TIMEOUT, open).await {
            Ok(result) => result,
            Err(_) => {
                log::warn!(
                    "ssh {:?}: {what} got no answer in {CHANNEL_OPEN_TIMEOUT:?}; \
                     retiring this connection",
                    self.key
                );
                self.mark_dead();
                Err(russh::Error::ConnectionTimeout)
            }
        }
    }

    pub async fn open_session_channel(&self) -> Result<Channel<Msg>, russh::Error> {
        let opened = self
            .bounded_open("a session channel", self.handle.channel_open_session())
            .await;
        match &opened {
            Ok(_) => self.set_saturated(false),
            Err(e) if refuses_every_session(e) => self.set_saturated(true),
            Err(_) => {}
        }
        opened
    }

    /// A session channel for one command, closed whichever way the caller
    /// leaves it — see [`CommandChannel`].
    pub async fn open_command_channel(&self) -> Result<CommandChannel, russh::Error> {
        self.open_session_channel().await.map(CommandChannel::new)
    }

    /// Not bounded by [`CHANNEL_OPEN_TIMEOUT`]: the server answers a
    /// direct-tcpip open only once its own connect to `host:port` succeeds or
    /// fails, and a target that drops SYNs keeps it waiting a TCP connect
    /// timeout — a minute or more — on a perfectly healthy link. Writing the
    /// connection off then would stop every forward on it (they quit once it
    /// reads dead) and send the next pane to dial and authenticate afresh. A
    /// peer that really has stopped answering is caught by the keepalive,
    /// which fails this open along with the session.
    pub async fn open_direct_tcpip(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Channel<Msg>, russh::Error> {
        self.handle
            .channel_open_direct_tcpip(
                host.to_string(),
                u32::from(port),
                "127.0.0.1".to_string(),
                0,
            )
            .await
    }

    pub async fn open_direct_streamlocal(
        &self,
        socket_path: &str,
    ) -> Result<Channel<Msg>, russh::Error> {
        self.bounded_open(
            "a direct-streamlocal channel",
            self.handle
                .channel_open_direct_streamlocal(socket_path.to_string()),
        )
        .await
    }

    pub async fn remote_entry_or_init<F, Fut>(&self, init: F) -> RemoteEntry
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = RemoteEntry>,
    {
        let mut guard = self.remote_entry.lock().await;
        if let Some(entry) = guard.as_ref() {
            return entry.clone();
        }
        let entry = init().await;
        log::debug!(
            "ssh {:?}: remote workspace entry is {}",
            self.key,
            entry.kind_label()
        );
        *guard = Some(entry.clone());
        entry
    }

    pub async fn set_remote_entry(&self, entry: RemoteEntry) {
        *self.remote_entry.lock().await = Some(entry);
    }

    /// Where this connection's server was proved to be, and the lock that
    /// makes the second pane wait for the first rather than prove it again.
    ///
    /// The memo lives on the connection rather than beside its key, and that
    /// is the whole of the invalidation story for a reconnect: a dropped or
    /// evicted link is a dropped `SshConnection`, and the one dialled in its
    /// place starts with an empty slot. Nothing has to remember to forget.
    /// What does have to remember is anything that changes the server *over
    /// there* while the link stays up — see
    /// [`crate::daemon::install::forget_remote_server`].
    ///
    /// A blocking `Mutex` on purpose: the probe behind it is a chain of
    /// blocking SSH round trips run on a blocking thread, and a pane that
    /// arrives mid-install wants to wait for that install rather than start a
    /// second one.
    pub(crate) fn proved_server(&self) -> std::sync::MutexGuard<'_, Option<ProvedServer>> {
        self.proved_server
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Where this connection's server was last proved to be, or `None` if the
    /// next pane would have to go and ask — including while it is being asked,
    /// since this never waits. A hint for callers deciding whether a failure is
    /// worth re-proving; the answer itself comes from `ensure_remote_server`.
    pub fn remembered_server(&self) -> Option<String> {
        self.proved_server
            .try_lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|proved| proved.binary.clone()))
    }

    pub async fn add_remote_forward(
        &self,
        bind_host: &str,
        bind_port: u16,
        target_host: &str,
        target_port: u16,
    ) -> Result<u16, String> {
        if !self
            .remote_forwards
            .register(bind_host, bind_port, target_host, target_port)
        {
            return Err(format!(
                "remote forward {bind_host}:{bind_port} already exists on this connection"
            ));
        }
        let requested = self
            .handle
            .tcpip_forward(bind_host.to_string(), u32::from(bind_port))
            .await;
        match requested {
            Ok(assigned) => {
                let real = if bind_port == 0 {
                    assigned as u16
                } else {
                    bind_port
                };
                if real != bind_port {
                    self.remote_forwards.rekey(bind_host, bind_port, real);
                }
                Ok(real)
            }
            Err(e) => {
                self.remote_forwards.unregister(bind_host, bind_port);
                Err(format!("{e}"))
            }
        }
    }

    pub async fn cancel_remote_forward(&self, bind_host: &str, bind_port: u16) {
        self.remote_forwards.unregister(bind_host, bind_port);
        let _ = self
            .handle
            .cancel_tcpip_forward(bind_host.to_string(), u32::from(bind_port))
            .await;
    }
}

impl Drop for SshConnection {
    fn drop(&mut self) {
        self.mark_dead();
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{Exec, FakeSshd};
    use super::*;
    use std::io::Read;

    #[test]
    fn reader_delivers_chunks_then_eofs_on_sender_drop() {
        let mut bridge = make_bridge();
        bridge.data_tx.try_send(b"hello ".to_vec()).unwrap();
        bridge.data_tx.try_send(b"world".to_vec()).unwrap();

        let mut buf = [0u8; 64];
        let n = bridge.reader.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello ");
        let n = bridge.reader.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"world");

        drop(bridge.data_tx);
        assert_eq!(bridge.reader.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn reader_preserves_chunk_tail_across_reads() {
        let mut bridge = make_bridge();
        bridge.data_tx.try_send(b"abcdef".to_vec()).unwrap();
        let mut small = [0u8; 4];
        let n = bridge.reader.read(&mut small).unwrap();
        assert_eq!(&small[..n], b"abcd");
        let n = bridge.reader.read(&mut small).unwrap();
        assert_eq!(&small[..n], b"ef");
    }

    #[test]
    fn bounded_channel_applies_backpressure_until_drained() {
        let mut bridge = make_bridge();
        for i in 0..DATA_CHANNEL_DEPTH {
            bridge
                .data_tx
                .try_send(vec![i as u8])
                .expect("within capacity");
        }
        assert!(bridge.data_tx.try_send(vec![0xff]).is_err());

        let mut buf = [0u8; 8];
        let n = bridge.reader.read(&mut buf).unwrap();
        assert_eq!(n, 1);
        assert!(bridge.data_tx.try_send(vec![0xff]).is_ok());
    }

    /// The pane's reader is gone before the shell's first byte, and the
    /// shell keeps running: the one exit from `drive_channel` that used to
    /// drop the channel with the far side none the wiser.
    #[tokio::test]
    async fn a_pane_that_is_gone_closes_the_shell_channel_behind_it() {
        let sshd = FakeSshd::connect(Exec::Hangs, None).await;
        let channel = sshd
            .conn
            .open_session_channel()
            .await
            .expect("open the shell channel");
        channel.request_shell(true).await.expect("shell request");

        let BridgeEnds {
            reader,
            writer: _writer,
            handle: _handle,
            data_tx,
            cmd_rx,
            exit_code,
        } = make_bridge();
        drop(reader);

        drive_channel(channel, data_tx, cmd_rx, exit_code, sshd.conn.clone()).await;
        sshd.wait_for_closed(1).await;
        assert_eq!(sshd.opened(), 1);
    }

    #[tokio::test]
    async fn drive_channel_captures_zero_and_nonzero_exit_status() {
        for expected in [0u32, 42u32] {
            let sshd = FakeSshd::connect(Exec::ExitStatus(expected), None).await;
            let channel = sshd
                .conn
                .open_session_channel()
                .await
                .expect("open session channel");
            channel.exec(true, "run").await.expect("exec");

            let BridgeEnds {
                mut reader,
                writer: _writer,
                handle: _handle,
                data_tx,
                cmd_rx,
                exit_code,
            } = make_bridge();

            let drain = tokio::task::spawn_blocking(move || {
                let mut out = Vec::new();
                let _ = reader.read_to_end(&mut out);
                out
            });

            drive_channel(
                channel,
                data_tx,
                cmd_rx,
                exit_code.clone(),
                sshd.conn.clone(),
            )
            .await;

            let out = drain.await.expect("reader drained");
            assert_eq!(out, b"bye\n");
            assert_eq!(*exit_code.lock().unwrap(), Some(expected as i32));
        }
    }

    /// The peer stopped answering with the connection still up: a stalled
    /// path, or a host that rebooted under it. The open gives up instead of
    /// waiting for ever, and the connection is out of the cache's hands so
    /// the next open dials a fresh one.
    #[tokio::test]
    async fn an_open_the_peer_never_answers_retires_the_connection() {
        let sshd = FakeSshd::connect_unanswering().await;
        assert!(sshd.conn.is_alive());

        let opened =
            tokio::time::timeout(CHANNEL_OPEN_TIMEOUT * 2, sshd.conn.open_session_channel())
                .await
                .expect("the open waited on a peer that will never answer");
        assert!(
            matches!(opened, Err(russh::Error::ConnectionTimeout)),
            "the open must give up: {opened:?}"
        );
        assert!(
            !sshd.conn.is_alive(),
            "a connection that stopped answering must not be handed out again"
        );
    }

    /// A direct-tcpip open waits on the server's own connect to the target,
    /// which can outlast the open timeout on a healthy link. Retiring the
    /// connection for that would stop every forward on it.
    #[tokio::test]
    async fn a_slow_forward_target_does_not_retire_the_connection() {
        let sshd = FakeSshd::connect_unanswering().await;

        let opened = tokio::time::timeout(
            CHANNEL_OPEN_TIMEOUT * 2,
            sshd.conn.open_direct_tcpip("10.255.255.1", 80),
        )
        .await;
        assert!(opened.is_err(), "the open is still waiting on the target");
        assert!(
            sshd.conn.is_alive(),
            "a forward target that is slow to answer says nothing about the link"
        );
    }

    #[tokio::test]
    async fn a_link_at_its_session_limit_is_full_not_dead() {
        let sshd = FakeSshd::connect(Exec::Hangs, Some(1)).await;
        let held = sshd
            .conn
            .open_session_channel()
            .await
            .expect("the one session the server allows");
        assert!(sshd.conn.is_alive());

        let refused = sshd.conn.open_session_channel().await;
        assert!(
            matches!(
                refused,
                Err(russh::Error::ChannelOpenFailure(
                    russh::ChannelOpenFailure::ConnectFailed
                ))
            ),
            "the fake answers like sshd at MaxSessions: {refused:?}"
        );
        assert!(
            sshd.conn.is_saturated(),
            "the cache must pass this link over for the next session"
        );
        assert!(
            sshd.conn.is_alive(),
            "the session already on it is still in use"
        );
        assert_eq!(sshd.refused(), 1);

        held.close().await.expect("close the held session");
        sshd.wait_for_closed(1).await;
        let _again = sshd
            .conn
            .open_session_channel()
            .await
            .expect("a slot freed up");
        assert!(
            !sshd.conn.is_saturated(),
            "a session that opens says the link has room again"
        );
    }

    #[test]
    fn only_a_refused_connect_means_the_link_is_spent() {
        use russh::ChannelOpenFailure;
        assert!(refuses_every_session(&russh::Error::ChannelOpenFailure(
            ChannelOpenFailure::ConnectFailed
        )));
        // A user whose account may not open sessions gets this on a fresh
        // link too; retiring it would only dial again to be told the same.
        assert!(!refuses_every_session(&russh::Error::ChannelOpenFailure(
            ChannelOpenFailure::AdministrativelyProhibited
        )));
        assert!(!refuses_every_session(&russh::Error::Disconnect));
    }
}

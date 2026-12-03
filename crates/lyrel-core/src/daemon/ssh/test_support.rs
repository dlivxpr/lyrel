//! An SSH server in the test process, for what `FakeRemote` cannot see.
//!
//! The install layer's fake answers `RemoteOps` calls without a wire, so
//! whether the channels behind those calls are ever closed — what sshd's
//! `MaxSessions` counts — was outside every test. This server takes one
//! connection, accepts session channels up to a limit, answers `exec` the way
//! the test asks, and counts accepted and released session slots.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{self, Auth, ChannelOpenHandle, Session};
use russh::{Channel, ChannelId, ChannelOpenFailure};

use crate::daemon::protocol::{NativeSshSpec, SshAuthMode, SshProxy};

use super::broker::PromptBroker;
use super::forward::RemoteForwardTable;
use super::handler::ClientHandler;
use super::{ConnectionKey, SshConnection};

/// How the server answers an `exec` request.
#[derive(Clone, Copy)]
pub(crate) enum Exec {
    /// Success, a line of output, exit status 0, EOF and CLOSE: a command
    /// that ran and finished, after which the server closes first.
    Exits,
    /// Success, a line of output, the given exit status, EOF and CLOSE.
    ExitStatus(u32),
    /// Success and nothing more: a command that never finishes. The server
    /// never closes, so only the client can.
    Hangs,
    /// The login shell refused the launch before a daemon could be started.
    Refuses,
    /// Responds with a fixed stdout payload and exit status 0, or a non-zero
    /// failure for `PROBE_COMMAND` followed by a Nushell probe response.
    Probe(&'static [u8]),
    /// Rejects `PROBE_COMMAND` with exit 1 (as Nushell does for `$SHELL`) and
    /// answers `NU_PROBE_COMMAND` with the given payload.
    NushellProbe(&'static [u8]),
}

/// How the server answers a request for the `sftp` subsystem.
#[derive(Clone, Copy)]
pub(crate) enum Subsystem {
    /// A working SFTP server behind the channel.
    Sftp,
    /// CHANNEL_FAILURE: sshd with no `Subsystem sftp` line.
    Refused,
    /// Success, then the program behind it exits without a byte: a
    /// `Subsystem` line naming an sftp-server that is not installed.
    Exits,
    /// Success, then this text ahead of anything SFTP: a shell startup file
    /// that prints on a non-interactive login.
    Prints(&'static [u8]),
}

#[derive(Default)]
struct Counts {
    opened: AtomicUsize,
    closed: AtomicUsize,
    refused: AtomicUsize,
}

struct Sshd {
    exec: Exec,
    subsystem: Subsystem,
    channels: HashMap<ChannelId, Channel<server::Msg>>,
    max_sessions: Option<usize>,
    counts: Arc<Counts>,
    /// `Some` for a server that has stopped answering: each open is held
    /// here, neither accepted nor refused, the way a request sits when its
    /// reply can no longer get back.
    unanswered: Option<Vec<ChannelOpenHandle>>,
}

impl server::Handler for Sshd {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(held) = self.unanswered.as_mut() {
            held.push(reply);
            return Ok(());
        }
        let open = self
            .counts
            .opened
            .load(Ordering::SeqCst)
            .saturating_sub(self.counts.closed.load(Ordering::SeqCst));
        if self.max_sessions.is_some_and(|max| open >= max) {
            self.counts.refused.fetch_add(1, Ordering::SeqCst);
            // sshd's answer once MaxSessions are all taken.
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        }
        self.counts.opened.fetch_add(1, Ordering::SeqCst);
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.subsystem {
            Subsystem::Refused => session.channel_failure(channel)?,
            Subsystem::Exits => {
                session.channel_success(channel)?;
                session.exit_status_request(channel, 127)?;
                session.eof(channel)?;
                session.close(channel)?;
                // russh releases the session on our CLOSE. Its reply is no
                // longer delivered to channel_close for a removed channel.
                self.channels.remove(&channel);
                self.counts.closed.fetch_add(1, Ordering::SeqCst);
            }
            Subsystem::Prints(text) => {
                session.channel_success(channel)?;
                session.data(channel, text)?;
            }
            Subsystem::Sftp => {
                session.channel_success(channel)?;
                if let Some(ch) = self.channels.remove(&channel) {
                    russh_sftp::server::run(ch.into_stream(), SftpServer).await;
                }
            }
        }
        Ok(())
    }

    /// Held the same way when the server has stopped answering — which, from
    /// the client's side, is indistinguishable from a server still waiting
    /// on its own connect to a target that drops SYNs.
    async fn channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<server::Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(held) = self.unanswered.as_mut() {
            held.push(reply);
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        match self.exec {
            Exec::Exits => {
                session.data(channel, &b"ok\n"[..])?;
                session.exit_status_request(channel, 0)?;
            }
            Exec::ExitStatus(code) => {
                session.data(channel, &b"bye\n"[..])?;
                session.exit_status_request(channel, code)?;
            }
            Exec::Refuses => {
                session.extended_data(channel, 1, &b"fixture shell: launch denied\n"[..])?;
                session.exit_status_request(channel, 126)?;
            }
            Exec::Probe(payload) => {
                session.data(channel, payload)?;
                session.exit_status_request(channel, 0)?;
            }
            Exec::NushellProbe(payload) => {
                if command == crate::daemon::shell_integration::remote::NU_PROBE_COMMAND.as_bytes()
                {
                    session.data(channel, payload)?;
                    session.exit_status_request(channel, 0)?;
                } else {
                    session.extended_data(channel, 1, &b"Error: Variable not found\n"[..])?;
                    session.exit_status_request(channel, 1)?;
                }
            }
            Exec::Hangs => return Ok(()),
        }
        session.eof(channel)?;
        session.close(channel)?;
        self.channels.remove(&channel);
        self.counts.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, &b"$ "[..])?;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        self.counts.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct SftpServer;

impl russh_sftp::server::Handler for SftpServer {
    type Error = russh_sftp::protocol::StatusCode;

    fn unimplemented(&self) -> Self::Error {
        russh_sftp::protocol::StatusCode::OpUnsupported
    }
}

/// One connection to a server in this process, and what the server counted.
pub(crate) struct FakeSshd {
    pub(crate) conn: Arc<SshConnection>,
    counts: Arc<Counts>,
}

impl FakeSshd {
    pub(crate) async fn connect(exec: Exec, max_sessions: Option<usize>) -> FakeSshd {
        Self::start(exec, Subsystem::Sftp, max_sessions, false).await
    }

    /// A server that answers the `sftp` subsystem request as `subsystem` says.
    pub(crate) async fn with_subsystem(subsystem: Subsystem) -> FakeSshd {
        Self::start(Exec::Hangs, subsystem, None, false).await
    }

    /// A server that completes the handshake and then never answers a channel
    /// open: the connection stays up and nothing on it errors.
    pub(crate) async fn connect_unanswering() -> FakeSshd {
        Self::start(Exec::Hangs, Subsystem::Sftp, None, true).await
    }

    async fn start(
        exec: Exec,
        subsystem: Subsystem,
        max_sessions: Option<usize>,
        unanswering: bool,
    ) -> FakeSshd {
        let counts = Arc::new(Counts::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback port");
        let addr = listener.local_addr().expect("bound address");

        let mut config = server::Config {
            inactivity_timeout: None,
            ..Default::default()
        };
        config
            .keys
            .push(PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32])));
        let handler = Sshd {
            exec,
            subsystem,
            channels: HashMap::new(),
            max_sessions,
            counts: Arc::clone(&counts),
            unanswered: unanswering.then(Vec::new),
        };
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept the test client");
            let running = server::run_stream(Arc::new(config), socket, handler)
                .await
                .expect("server handshake");
            let _ = running.await;
        });

        let spec = spec_for(addr.port());
        let remote_forwards = RemoteForwardTable::default();
        let (dead_tx, _) = tokio::sync::watch::channel(false);
        let handler = ClientHandler {
            host: spec.host.clone(),
            port: spec.port,
            verify_host_keys: false,
            skip_banner: true,
            known_hosts_path: None,
            broker: PromptBroker::new(Box::new(|_| true)),
            remote_forwards: remote_forwards.clone(),
            dead_tx: Some(dead_tx.clone()),
        };
        let mut handle =
            russh::client::connect(Arc::new(russh::client::Config::default()), addr, handler)
                .await
                .expect("client handshake");
        let auth = handle
            .authenticate_none("tester")
            .await
            .expect("auth round trip");
        assert!(auth.success(), "the fake accepts everyone");
        let conn = SshConnection::new_with_dead_tx(
            handle,
            ConnectionKey::from_spec(&spec),
            remote_forwards,
            dead_tx,
        );
        FakeSshd { conn, counts }
    }

    /// Session channels the server accepted.
    pub(crate) fn opened(&self) -> usize {
        self.counts.opened.load(Ordering::SeqCst)
    }

    /// Session slots released by either the server or the client.
    pub(crate) fn closed(&self) -> usize {
        self.counts.closed.load(Ordering::SeqCst)
    }

    /// Session opens the server refused at its limit.
    pub(crate) fn refused(&self) -> usize {
        self.counts.refused.load(Ordering::SeqCst)
    }

    /// Waits for `n` session slots to have been released. A client close sent
    /// on drop is queued for its session task, so release can lag the holder.
    pub(crate) async fn wait_for_closed(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.closed() < n {
            assert!(
                Instant::now() < deadline,
                "the server released {} of {n} session slots",
                self.closed()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

pub(crate) fn base_spec() -> NativeSshSpec {
    NativeSshSpec {
        host: "h".into(),
        port: 22,
        user: "u".into(),
        auth_mode: SshAuthMode::Auto,
        identity_files: vec![],
        agent_forward: false,
        password: None,
        key_passphrases: None,
        proxy: SshProxy::None,
        jump: None,
        forwards: vec![],
        keepalive_interval_s: None,
        keepalive_count_max: None,
        connect_timeout_s: None,
        algorithms: Default::default(),
        x11: false,
        term: "xterm-256color".into(),
        verify_host_keys: true,
        skip_banner: false,
        shell_integration: true,
        remote_clipboard_write: false,
        login_script: vec![],
        display_name: None,
        profile_id: None,
    }
}

fn spec_for(port: u16) -> NativeSshSpec {
    let mut spec = base_spec();
    spec.host = "127.0.0.1".into();
    spec.port = port;
    spec.verify_host_keys = false;
    spec
}

/// What a password server was asked for, so a test can say not only what the
/// user was shown but what actually went out on the wire.
#[derive(Default)]
struct AuthCounts {
    passwords: AtomicUsize,
    kbdint: AtomicUsize,
}

/// A server that wants a password and offers `keyboard-interactive` as the
/// other way to hand it one, counting both.
///
/// This is the shape of the host in #820: OpenSSH with `PasswordAuthentication
/// yes` advertises both methods, and a client that treats them as two separate
/// questions asks the same person the same thing twice.
struct PasswordSshd {
    secret: String,
    counts: Arc<AuthCounts>,
}

impl PasswordSshd {
    fn reject() -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(russh::MethodSet::from(
                &[
                    russh::MethodKind::Password,
                    russh::MethodKind::KeyboardInteractive,
                ][..],
            )),
            partial_success: false,
        }
    }
}

impl server::Handler for PasswordSshd {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(Self::reject())
    }

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.counts.passwords.fetch_add(1, Ordering::SeqCst);
        match password == self.secret {
            true => Ok(Auth::Accept),
            false => Ok(Self::reject()),
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        self.counts.kbdint.fetch_add(1, Ordering::SeqCst);
        match response {
            // The opening request asks the question; only a client that got an
            // answer out of somebody comes back carrying one.
            None => Ok(Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: vec![("Password: ".into(), false)].into(),
            }),
            Some(_) => Ok(Self::reject()),
        }
    }
}

/// A client handle parked on a password server with not one authentication
/// method run yet, so a test can drive [`super::auth::authenticate`] itself.
pub(crate) struct PasswordFake {
    pub(crate) handle: russh::client::Handle<ClientHandler>,
    pub(crate) spec: NativeSshSpec,
    counts: Arc<AuthCounts>,
}

impl PasswordFake {
    pub(crate) async fn connect(secret: &str) -> PasswordFake {
        let counts = Arc::new(AuthCounts::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback port");
        let addr = listener.local_addr().expect("bound address");

        let mut config = server::Config {
            inactivity_timeout: None,
            // Rejections are deliberately slow in the default config, and these
            // tests walk through several.
            auth_rejection_time: Duration::from_millis(0),
            auth_rejection_time_initial: Some(Duration::from_millis(0)),
            ..Default::default()
        };
        config
            .keys
            .push(PrivateKey::from(Ed25519Keypair::from_seed(&[9; 32])));
        let handler = PasswordSshd {
            secret: secret.to_string(),
            counts: Arc::clone(&counts),
        };
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept the test client");
            let running = server::run_stream(Arc::new(config), socket, handler)
                .await
                .expect("server handshake");
            let _ = running.await;
        });

        let spec = spec_for(addr.port());
        let handler = ClientHandler {
            host: spec.host.clone(),
            port: spec.port,
            verify_host_keys: false,
            skip_banner: true,
            known_hosts_path: None,
            broker: PromptBroker::new(Box::new(|_| true)),
            remote_forwards: RemoteForwardTable::default(),
            dead_tx: None,
        };
        let handle =
            russh::client::connect(Arc::new(russh::client::Config::default()), addr, handler)
                .await
                .expect("client handshake");
        PasswordFake {
            handle,
            spec,
            counts,
        }
    }

    /// `userauth` requests the server saw, per method.
    pub(crate) fn password_attempts(&self) -> usize {
        self.counts.passwords.load(Ordering::SeqCst)
    }

    pub(crate) fn kbdint_attempts(&self) -> usize {
        self.counts.kbdint.load(Ordering::SeqCst)
    }
}

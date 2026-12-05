use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use lyrel_protocol::client::{ControlClient, PaneClient, PaneSession};
use lyrel_protocol::core::agent_hooks::{HookAgent, HookTarget, HooksState, hooks_state};
use lyrel_protocol::core::session::WorkspaceId;
use lyrel_protocol::daemon::control::{
    ControlEvent, ControlHello, ControlHelloOk, ControlRequest, ReplyOk, RouteInfo, feature,
};
use lyrel_protocol::daemon::protocol::{
    DaemonMsg, PaneInfo, PaneProcs, ShellSpec, WinSize, WorkspaceOp, WorkspaceRequest,
};
use lyrel_protocol::daemon::router::{RouteAction, RouteChannel, RouteHeader, RouteTarget};
use lyrel_protocol::host::control::ControlHost;
use lyrel_protocol::host::{HostId, SharedHost};

use super::{Backend, CaptureSegment, RunSpec};
use crate::exec::{ExecEnd, ExecRun, Transcript};

const SESSION_SIZE: WinSize = WinSize {
    cols: 120,
    rows: 30,
    cell_w: 8,
    cell_h: 16,
};

const REPLAY_FIRST_WAIT: Duration = Duration::from_secs(10);
const REPLAY_SETTLE: Duration = Duration::from_millis(300);
/// Bound replay at a peer with an explicit boundary, and also bound exec's
/// legacy replay when a peer keeps sending status without printing.
const REPLAY_MAX: Duration = Duration::from_secs(10);
/// How long a prompt that came back before the command started is given to
/// turn out to be the one the shell was still drawing. The daemon reports a
/// pane at its prompt from the `D` precmd writes first, before the user's own
/// precmd hooks have run and the prompt is on screen, so a line sent in that
/// window is followed by that prompt's `A` and only then read and run. A line
/// the shell really refused leaves the prompt standing.
const REPROMPT_SETTLE: Duration = Duration::from_millis(750);

const NOT_RUNNING: &str =
    "could not reach the lyrel server on this machine — `lyrel server start` brings one up";

pub struct RealBackend {
    machine: Option<String>,
    route: Option<RouteTarget>,
    control: Option<Arc<ControlClient>>,
    panes: Option<PaneClient>,
    running: Option<RunningCommand>,
}

struct RunningCommand {
    session: PaneSession,
    keep: bool,
    stream_to_stderr: bool,
}

impl RealBackend {
    /// The server's config dir arrives in this process's environment as
    /// `LYREL_CONFIG_DIR`, which is what `lyrel_protocol`'s own endpoint derivation
    /// reads. So there is nothing to plumb: `ControlClient::connect` and
    /// `PaneClient::local` resolve the same two sockets the server opened.
    pub fn new(machine: Option<String>) -> RealBackend {
        RealBackend {
            machine,
            route: None,
            control: None,
            panes: None,
            running: None,
        }
    }

    fn hello_msg() -> ControlHello {
        ControlHello::host_rpc(format!("lyrel-cli-{}", std::process::id()), hostname())
    }

    fn local_control(&self, hello: &ControlHello) -> Result<ControlClient> {
        ControlClient::connect(hello).context(NOT_RUNNING)
    }

    fn route(&mut self) -> Result<Option<RouteTarget>> {
        let Some(name) = self.machine.clone() else {
            return Ok(None);
        };
        if let Some(target) = &self.route {
            return Ok(Some(target.clone()));
        }
        let local = self.local_control(&Self::hello_msg())?;
        let routes = match local
            .request(ControlRequest::Routes)
            .context("asking the local server for its machine links")?
        {
            ReplyOk::Routes(routes) => routes,
            other => bail!("the server answered Routes with {other:?}"),
        };
        local.close();
        let target = resolve_route(&name, &routes)?;
        self.route = Some(target.clone());
        Ok(Some(target))
    }

    fn control_client_arc(&mut self) -> Result<Arc<ControlClient>> {
        if self.control.is_none() {
            let hello = Self::hello_msg();
            let client = match self.route()? {
                Some(target) => ControlClient::routed(target, &hello).with_context(|| {
                    format!(
                        "routing to machine '{}' through the local server",
                        self.machine.as_deref().unwrap_or_default()
                    )
                })?,
                None => self.local_control(&hello)?,
            };
            self.control = Some(Arc::new(client));
        }
        Ok(Arc::clone(self.control.as_ref().expect("just filled")))
    }

    fn control_client(&mut self) -> Result<&ControlClient> {
        let _ = self.control_client_arc()?;
        Ok(self.control.as_deref().expect("just filled"))
    }

    fn control_host(&mut self) -> Result<Arc<ControlHost>> {
        let client = self.control_client_arc()?;
        let key = match &self.route {
            Some(target) => target.origin_key(),
            None => self
                .machine
                .as_deref()
                .map(|name| format!("machine:{name}"))
                .unwrap_or_else(|| "remote".into()),
        };
        Ok(ControlHost::new(HostId::from_connection_key(&key), client))
    }

    fn pane_client(&mut self) -> Result<&PaneClient> {
        if self.panes.is_none() {
            let client = match self.route()? {
                Some(target) => PaneClient::routed(target),
                None => PaneClient::local(),
            };
            self.panes = Some(client);
        }
        Ok(self.panes.as_ref().expect("just filled"))
    }
}

impl Backend for RealBackend {
    fn control(&mut self, req: ControlRequest) -> Result<ReplyOk> {
        let reply = self.control_client()?.request(req)?;
        Ok(reply)
    }

    fn hello(&mut self) -> Result<ControlHelloOk> {
        Ok(self.control_client()?.hello().clone())
    }

    fn spawn_shell(&mut self, workspace: WorkspaceId, cwd: Option<String>) -> Result<u64> {
        let workspace = workspace.to_string();
        let session = self
            .pane_client()?
            .spawn(
                cwd.map(PathBuf::from),
                SESSION_SIZE,
                None,
                Some(workspace.clone()),
                Some(workspace),
            )
            .context("spawning a shell")?;
        let pane = session.pane_id();
        session.detach()?;
        Ok(pane)
    }

    fn send_input(&mut self, pane: u64, bytes: Vec<u8>) -> Result<()> {
        self.pane_client()?
            .send_input(pane, &bytes)
            .with_context(|| format!("sending input to pane %{pane}"))?;
        Ok(())
    }

    fn capture(&mut self, pane: u64, scrollback: bool) -> Result<Vec<CaptureSegment>> {
        let mut session = self
            .pane_client()?
            .observe_with_replay_end(pane, SESSION_SIZE)
            .with_context(|| format!("observing pane %{pane}"))?;
        let has_replay_end = session.has_replay_end();
        let until = Instant::now() + REPLAY_MAX;
        // Reading reports the peer's actual failure even if setting the timeout
        // raced with socket shutdown. A negotiated replay must finish at its
        // boundary or a known exit before its text can be returned as complete.
        let _ = session.set_recv_timeout(Some(REPLAY_FIRST_WAIT));
        // The daemon replays each ring segment as `Size` then `Snapshot`, so the
        // last size seen is the one the next snapshot was recorded at. Observing
        // does not resize anything — the daemon ignores the size we asked with —
        // so `SESSION_SIZE` is only the stand-in for a server too old to have
        // sent one.
        let mut segments: Vec<CaptureSegment> = Vec::new();
        let mut size = SESSION_SIZE;
        loop {
            match session.recv() {
                Ok(DaemonMsg::Size(seen)) => size = seen,
                Ok(DaemonMsg::Snapshot(bytes)) => segments.push(CaptureSegment { size, bytes }),
                Ok(DaemonMsg::Exited { .. } | DaemonMsg::ReplayEnd) => break,
                Ok(DaemonMsg::Output(_)) if !has_replay_end => break,
                Ok(DaemonMsg::Output(_)) => {
                    bail!("live output arrived before the pane replay ended")
                }
                // Legacy observers also receive graphics replay errors after the text.
                Ok(DaemonMsg::Error(message)) if has_replay_end => {
                    bail!("reading the pane replay: {message}")
                }
                Ok(_) => {}
                Err(e) if !has_replay_end && legacy_replay_end(&e) => break,
                Err(e) => return Err(anyhow!(e).context("reading the pane replay")),
            }
            wait_for_replay(&session, has_replay_end, until)?;
        }
        let _ = session.detach();
        Ok(what_was_asked_for(segments, scrollback))
    }

    fn procs(&mut self, pane: u64) -> Result<PaneProcs> {
        let procs = self.pane_client()?.procs(pane)?;
        Ok(procs)
    }

    fn ensure_loopback_forward(
        &mut self,
        pane: u64,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<Option<u16>> {
        if let Some(RouteTarget::Ssh(spec)) = self.route()? {
            // A managed pane runs a regular PTY on the remote daemon. Resolve
            // its workspace there, then bind the forward on the local router.
            let machine = match self.control(ControlRequest::MachineGet)? {
                ReplyOk::MachineTree(machine) => machine,
                other => bail!("the server answered MachineGet with {other:?}"),
            };
            let workspace = crate::resolve::workspace_of_pane(&machine, pane)?.id;
            let reply = PaneClient::local()
                .on_workspace(WorkspaceRequest {
                    workspace,
                    spec,
                    view_pane: pane,
                    op: WorkspaceOp::EnsureLoopback {
                        remote_host: remote_host.to_string(),
                        remote_port,
                    },
                })
                .context("establishing a loopback forward on the local server")?;
            return match reply {
                DaemonMsg::LoopbackForward(forward) => Ok(Some(forward.local_port)),
                other => bail!("the local server answered EnsureLoopback with {other:?}"),
            };
        }

        match self
            .pane_client()?
            .ensure_loopback_forward(pane, remote_host, remote_port)
        {
            Ok(forward) => Ok(Some(forward.local_port)),
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("pane has no ssh remote context")
                    || msg.contains("pane is not a native ssh session")
                {
                    Ok(None)
                } else {
                    Err(err.into())
                }
            }
        }
    }

    fn teardown_workspace_forwards(&mut self, workspace: WorkspaceId) -> Result<()> {
        let Some(RouteTarget::Ssh(spec)) = self.route()? else {
            return Ok(());
        };
        match PaneClient::local().on_workspace(WorkspaceRequest {
            workspace,
            spec,
            view_pane: 0,
            op: WorkspaceOp::TeardownForwards,
        })? {
            DaemonMsg::ForwardList(_) => Ok(()),
            other => bail!("the local server answered TeardownForwards with {other:?}"),
        }
    }

    fn agent_hooks_state(&mut self, agent: HookAgent) -> Option<HooksState> {
        let launch_commands = lyrel_protocol::core::config::Config::load().agent_launch;
        if self.machine.is_some() {
            let host = self.control_host().ok()?;
            let home = host.home();
            if home.as_os_str().is_empty() || host.peer().agent_environment.is_none() {
                return None;
            }
            let target = HookTarget::remote(&*host, home).with_launch_commands(&launch_commands);
            return Some(hooks_state(&target, agent));
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let executable = crate::gui::find_executable().ok()?;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let executable = crate::server::server_exe().ok()?;
        let host = lyrel_protocol::host::local::LocalHost::new();
        let target =
            HookTarget::local_for_exe(&*host, executable)?.with_launch_commands(&launch_commands);
        Some(hooks_state(&target, agent))
    }

    fn host(&mut self) -> Result<SharedHost> {
        if self.machine.is_some() {
            Ok(self.control_host()?.into_shared())
        } else {
            Ok(lyrel_protocol::host::local::LocalHost::new())
        }
    }

    fn host_for_machine(&mut self, machine: Option<&str>) -> Result<SharedHost> {
        let Some(name) = machine else {
            return Ok(lyrel_protocol::host::local::LocalHost::new());
        };
        if self.machine.as_deref() == Some(name) {
            return Ok(self.control_host()?.into_shared());
        }
        let hello = Self::hello_msg();
        let local = self.local_control(&hello)?;
        let routes = match local
            .request(ControlRequest::Routes)
            .context("asking the local server for its machine links")?
        {
            ReplyOk::Routes(routes) => routes,
            other => bail!("the server answered Routes with {other:?}"),
        };
        local.close();
        let target = resolve_route(name, &routes)?;
        let key = target.origin_key();
        let client = ControlClient::routed(target, &hello)
            .with_context(|| format!("routing to machine '{name}' through the local server"))?;
        Ok(ControlHost::new(HostId::from_connection_key(&key), Arc::new(client)).into_shared())
    }

    fn reconnect_host(&mut self, machine: Option<&str>) -> Result<SharedHost> {
        if let Some(name) = machine
            && self.machine.as_deref() == Some(name)
        {
            self.control = None;
            self.route = None;
        }
        self.host_for_machine(machine)
    }

    fn list_panes(&mut self) -> Result<Vec<PaneInfo>> {
        let panes = self
            .pane_client()?
            .list()
            .context("asking the server for its running panes")?;
        Ok(panes)
    }

    fn kill_pane(&mut self, pane: u64) -> Result<()> {
        self.pane_client()?
            .kill(pane)
            .with_context(|| format!("hanging up pane %{pane}"))?;
        Ok(())
    }

    fn run_spawn(&mut self, spec: RunSpec) -> Result<u64> {
        let (program, args) = spec
            .command
            .split_first()
            .ok_or_else(|| anyhow!("run needs a command after `--`"))?;
        let shell = ShellSpec {
            program: program.clone(),
            args: args.to_vec(),
            args_are_lyrel_defaults: false,
        };
        // A `run` with no workspace is nobody's pane, so it is left unowned
        // rather than stamped: an owner names the workspace that may attach to
        // it, and there is none until `--keep` files it into a tab.
        let workspace = spec.workspace.map(|ws| ws.to_string());
        let session = self
            .pane_client()?
            .spawn(
                spec.cwd.map(PathBuf::from),
                SESSION_SIZE,
                Some(shell),
                workspace.clone(),
                workspace,
            )
            .with_context(|| format!("spawning `{program}`"))?;
        let pane = session.pane_id();
        self.running = Some(RunningCommand {
            session,
            keep: spec.keep,
            stream_to_stderr: spec.stream_to_stderr,
        });
        Ok(pane)
    }

    fn run_wait(&mut self) -> Result<Option<i32>> {
        let RunningCommand {
            mut session,
            keep,
            stream_to_stderr,
        } = self
            .running
            .take()
            .ok_or_else(|| anyhow!("run_wait without a spawned command"))?;
        let code = loop {
            match session.recv() {
                Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                    if stream_to_stderr {
                        // Keep stdout strictly for the structured JSON result (#558).
                        crate::stdio::err(&bytes);
                    } else {
                        // Not `stdout.write_all`: a caller who stopped reading
                        // (`lyrel run -- … | head`) must end the pipeline, not turn
                        // into an error about the command we were streaming.
                        crate::stdio::out(&bytes);
                    }
                }
                Ok(DaemonMsg::Exited { code }) => break code,
                Ok(_) => {}
                Err(e) => return Err(anyhow!(e).context("streaming the command's output")),
            }
        };
        if keep {
            session.detach()?;
        } else {
            session.kill()?;
        }
        Ok(code)
    }

    fn run_detach(&mut self) -> Result<()> {
        let RunningCommand { session, .. } = self
            .running
            .take()
            .ok_or_else(|| anyhow!("run_detach without a spawned command"))?;
        session.detach()?;
        Ok(())
    }

    fn exec(&mut self, pane: u64, line: Vec<u8>, timeout: Option<Duration>) -> Result<ExecRun> {
        let deadline = timeout.and_then(|t| std::time::Instant::now().checked_add(t));
        // Watching starts before anything is typed, so no byte the command
        // prints can go past unseen. The replay that comes first is only read
        // for the pane's state — the daemon includes its initial prompt report.
        let mut session = self
            .pane_client()?
            .observe_with_replay_end(pane, SESSION_SIZE)
            .with_context(|| format!("observing pane %{pane}"))?;
        let mut size = SESSION_SIZE;
        // (integration active, at a prompt), as the daemon last reported them.
        let mut prompt: Option<(bool, bool)> = None;
        let has_replay_end = session.has_replay_end();
        let until = Instant::now() + REPLAY_MAX;
        let _ = session.set_recv_timeout(Some(REPLAY_FIRST_WAIT));
        let finish = |session: PaneSession, end, size| -> Result<ExecRun> {
            let _ = session.detach();
            Ok(ExecRun {
                end,
                output: Vec::new(),
                dropped: 0,
                size,
            })
        };
        loop {
            match session.recv() {
                Ok(DaemonMsg::Size(seen)) => size = seen,
                Ok(DaemonMsg::Prompt {
                    active, at_prompt, ..
                }) => prompt = Some((active, at_prompt)),
                Ok(DaemonMsg::Exited { code }) => {
                    return finish(session, ExecEnd::PaneExited(code), size);
                }
                Ok(DaemonMsg::ReplayEnd) => break,
                // Old peers signal the end by live output or a quiet spell.
                Ok(DaemonMsg::Output(_)) if !has_replay_end => break,
                Ok(DaemonMsg::Output(_)) => {
                    bail!("live output arrived before the pane replay ended")
                }
                Ok(DaemonMsg::Error(message)) if has_replay_end => {
                    bail!("reading the pane replay: {message}")
                }
                Ok(_) => {}
                Err(e) if !has_replay_end && timed_out(&e) => break,
                Err(e) if !has_replay_end && e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return finish(session, ExecEnd::PaneExited(None), size);
                }
                Err(e) => return Err(anyhow!(e).context("reading the pane replay")),
            }
            if !has_replay_end && Instant::now() >= until {
                break;
            }
            wait_for_replay(&session, has_replay_end, until)?;
        }
        match prompt {
            Some((true, true)) => {}
            Some((true, false)) => return finish(session, ExecEnd::Busy, size),
            _ => return finish(session, ExecEnd::NoIntegration, size),
        }

        self.send_input(pane, line)?;
        let mut transcript = Transcript::new();
        // When a prompt came back with no command started before it: the
        // line is only taken as refused once that has held for
        // `REPROMPT_SETTLE`.
        let mut reprompted: Option<std::time::Instant> = None;
        let end = loop {
            if transcript.started() {
                reprompted = None;
            }
            let settle = match reprompted {
                Some(at) => {
                    let left = REPROMPT_SETTLE.saturating_sub(at.elapsed());
                    if left.is_zero() {
                        break ExecEnd::Finished {
                            exit: None,
                            ran: false,
                        };
                    }
                    Some(left)
                }
                None => None,
            };
            let wait = match deadline {
                Some(d) => {
                    let left = d.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break ExecEnd::TimedOut {
                            started: transcript.started(),
                        };
                    }
                    Some(left)
                }
                None => None,
            };
            let wait = match (wait, settle) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let _ = session.set_recv_timeout(wait);
            match session.recv() {
                Ok(DaemonMsg::Output(bytes)) => {
                    transcript.output(&bytes);
                    transcript.compact();
                }
                Ok(DaemonMsg::Size(seen)) => size = seen,
                Ok(DaemonMsg::Prompt {
                    at_prompt,
                    last_exit,
                    ..
                }) => match transcript.prompt(at_prompt, last_exit) {
                    Some(done) if done.ran => {
                        break ExecEnd::Finished {
                            exit: done.exit,
                            ran: true,
                        };
                    }
                    Some(_) => {
                        reprompted.get_or_insert_with(std::time::Instant::now);
                    }
                    None => {}
                },
                Ok(DaemonMsg::Exited { code }) => break ExecEnd::PaneExited(code),
                Ok(_) => {}
                Err(e) if timed_out(&e) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    break ExecEnd::PaneExited(None);
                }
                Err(e) => return Err(anyhow!(e).context("following the command's output")),
            }
        };
        let _ = session.detach();
        let (output, dropped) = transcript.take();
        Ok(ExecRun {
            end,
            output,
            dropped,
            size,
        })
    }

    fn events(&mut self, on_event: &mut dyn FnMut(ControlEvent) -> Result<()>) -> Result<()> {
        let client = self.control_client()?;
        for event in client.events() {
            on_event(event)?;
        }
        Ok(())
    }

    fn restart_remote_server(&mut self) -> Result<()> {
        let target = self
            .route()?
            .ok_or_else(|| anyhow!("no remote machine selected"))?;
        let mut stream = lyrel_protocol::daemon::transport::connect().context(NOT_RUNNING)?;
        let header = RouteHeader {
            target,
            server_command: None,
            channel: RouteChannel::Control,
            action: RouteAction::RestartServer,
        };
        let machine = self.machine.as_deref().unwrap_or_default();
        let ack = lyrel_protocol::daemon::router::negotiate(&mut stream, &header)
            .with_context(|| format!("restarting server on machine '{machine}'"))?;
        if !ack.performed(RouteAction::RestartServer) {
            bail!("the local server is too old to restart remote servers");
        }
        self.control = None;
        self.panes = None;
        Ok(())
    }

    fn read_file(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let resp = self
            .control_client()?
            .request_full(
                ControlRequest::ReadFile {
                    path: path.to_string(),
                    max_bytes,
                },
                &[],
            )
            .with_context(|| format!("reading '{path}'"))?;
        Ok(resp.blob)
    }

    fn open_remote_workspace_in_local_gui(&mut self, workspace: WorkspaceId) -> Result<bool> {
        let target = self
            .route()?
            .ok_or_else(|| anyhow!("no remote machine selected"))?;
        let origin_key = target.origin_key();
        let local = self.local_control(&Self::hello_msg())?;
        if !local.hello().has_feature(feature::GUI_OPEN_REMOTE) {
            local.close();
            bail!("the local server is too old to open remote workspaces in the GUI");
        }
        let reply = local.request(ControlRequest::GuiOpen {
            path: None,
            workspace: Some(workspace),
            machine: Some(origin_key),
        });
        local.close();
        match reply? {
            ReplyOk::Bool(opened) => Ok(opened),
            other => bail!("the local server answered GuiOpen with {other:?}"),
        }
    }
}

/// What the caller asked for, out of everything the replay carried.
///
/// A segment with no bytes is not a screen — it is the placeholder the daemon's
/// ring leaves behind on a resize. `ReplayRing::resize` seals the segment that
/// holds the output and pushes an empty one at the new geometry, and the replay
/// sends every segment it has, so the newest segment of a pane that has been
/// resized since it last printed anything is that empty placeholder. Keeping
/// "the last one" then answered a live pane with zero bytes and exit 0 —
/// byte-identical to a pane that had genuinely never printed (#841). A pane
/// restored from disk lands in the same state: seeding the ring ends in a
/// resize too.
///
/// An empty segment carries nothing in either form, so they are dropped on both
/// paths rather than only on the newest-segment one: it costs no output and
/// keeps `--scrollback` and the default describing the same bytes. The daemon
/// keeps sending them — its trailing `Size` is how an attaching client learns
/// the pane's current geometry, which is not ours to take away from here.
///
/// This makes the zero-byte answer impossible; it does not make the default
/// form robust to a resize, and it cannot. On Unix a resize raises SIGWINCH and
/// the shell repaints its prompt into the new segment, so the newest segment is
/// no longer empty — it holds the repaint, and the output is still stranded in
/// the segment sealed behind it. Nothing in the byte stream distinguishes a
/// prompt repaint from output the pane meant, so no rule here can tell which
/// side of the boundary the answer is on. The boundary itself is the flaw: the
/// default form's unit is the last resize, an event in the window rather than
/// in the pane. Moving it means redefining what the default returns — the last
/// screenful of the whole ring, say — which would shrink what every caller with
/// a never-resized pane gets today, so it is left alone and documented instead.
fn what_was_asked_for(segments: Vec<CaptureSegment>, scrollback: bool) -> Vec<CaptureSegment> {
    let mut segments: Vec<CaptureSegment> = segments
        .into_iter()
        .filter(|segment| !segment.bytes.is_empty())
        .collect();
    if !scrollback {
        // Only the newest segment, which is the one holding the screen — but
        // in the modes the segments before it left on. A resize while `vim`
        // is open starts the newest segment inside the alternate screen, and
        // replayed from the ground state its redraws landed on the main
        // screen, so `vim`'s `~` column still read as the pane's text after it
        // had exited.
        let dropped = segments.len().saturating_sub(1);
        let mut modes = lyrel_protocol::core::term_modes::TerminalModes::new();
        for segment in segments.drain(..dropped) {
            modes.feed(&segment.bytes);
        }
        if let (Some(restore), Some(newest)) = (modes.restore_bytes(), segments.first_mut()) {
            let mut bytes = restore;
            bytes.extend_from_slice(&newest.bytes);
            newest.bytes = bytes;
        }
    }
    segments
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn legacy_replay_end(error: &std::io::Error) -> bool {
    timed_out(error) || error.kind() == std::io::ErrorKind::UnexpectedEof
}

fn wait_for_replay(session: &PaneSession, has_replay_end: bool, until: Instant) -> Result<()> {
    let wait = if has_replay_end {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!("timed out waiting for the pane replay to end");
        }
        left
    } else {
        REPLAY_SETTLE
    };
    let _ = session.set_recv_timeout(Some(wait));
    Ok(())
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "lyrel-cli".to_string())
}

fn resolve_route(name: &str, routes: &[RouteInfo]) -> Result<RouteTarget> {
    let matches: Vec<&RouteInfo> = routes.iter().filter(|r| route_matches(name, r)).collect();
    match matches.as_slice() {
        [one] if !one.connected => bail!(
            "the link to machine '{}' is down — the CLI will not dial a fresh connection of \
             its own (that would guess at auth instead of using the profile's credentials); \
             reconnect the link from the GUI or its SSH profile, then retry",
            one.key
        ),
        [one] => target_for(one),
        [] if routes.is_empty() => bail!(
            "the local server holds no machine links — connect one from the GUI first \
             (`lyrel machine ls` shows them)"
        ),
        [] => bail!(
            "no machine '{name}' — known machines: {}",
            keys(routes.iter())
        ),
        many => bail!(
            "'{name}' names {} machines — use the full key: {}",
            many.len(),
            keys(many.iter().copied())
        ),
    }
}

fn keys<'a>(routes: impl Iterator<Item = &'a RouteInfo>) -> String {
    routes
        .map(|r| r.key.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn route_matches(name: &str, route: &RouteInfo) -> bool {
    route.key == name || route.host() == Some(name)
}

fn target_for(route: &RouteInfo) -> Result<RouteTarget> {
    route.target().map_err(|e| anyhow!(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(key: &str, kind: &str, connected: bool) -> RouteInfo {
        RouteInfo {
            key: key.into(),
            kind: kind.into(),
            connected,
        }
    }

    fn seg(cols: u16, bytes: &[u8]) -> CaptureSegment {
        CaptureSegment {
            size: WinSize {
                cols,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            bytes: bytes.to_vec(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_graphics_failure_preserves_capture_and_prevents_unobserved_exec() {
        use std::os::unix::net::UnixListener;

        use lyrel_protocol::daemon::protocol::{ClientMsg, DaemonVersion, FEATURE_XTGETTCAP_OWNER};

        const PANE: u64 = 7;
        const TEXT: &[u8] = b"existing terminal text\r\n";
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("pane.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let mut backend = RealBackend::new(None);
        backend.panes = Some(PaneClient::at(socket));

        for capture in [true, false] {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let ClientMsg::Negotiate { protocol } = ClientMsg::read(&mut stream).unwrap()
                    else {
                        panic!("expected pane negotiation");
                    };
                    DaemonMsg::Version(DaemonVersion {
                        protocol,
                        build: "legacy fixture".into(),
                        features: vec![FEATURE_XTGETTCAP_OWNER.into()],
                        instance: "legacy observer".into(),
                    })
                    .encode(&mut stream)
                    .unwrap();
                    assert!(matches!(
                        ClientMsg::read(&mut stream).unwrap(),
                        ClientMsg::GraphicsCapacity { .. }
                    ));
                    assert!(matches!(
                        ClientMsg::read(&mut stream).unwrap(),
                        ClientMsg::Observe { pane_id: PANE, .. }
                    ));
                    for frame in [
                        DaemonMsg::Size(SESSION_SIZE),
                        DaemonMsg::Snapshot(TEXT.to_vec()),
                        DaemonMsg::Error("Graphics replay metadata work budget exhausted".into()),
                    ] {
                        frame.encode(&mut stream).unwrap();
                    }
                    // Graphics replay stops before the initial prompt state.
                    stream.shutdown(std::net::Shutdown::Write).unwrap();
                    assert!(matches!(
                        ClientMsg::read(&mut stream),
                        Ok(ClientMsg::Detach)
                    ));
                });
                if capture {
                    let segments = backend.capture(PANE, true).unwrap();
                    assert_eq!(
                        segments,
                        vec![CaptureSegment {
                            size: SESSION_SIZE,
                            bytes: TEXT.to_vec(),
                        }]
                    );
                } else {
                    let run = backend
                        .exec(PANE, b"must not run\n".to_vec(), None)
                        .unwrap();
                    assert_eq!(run.end, ExecEnd::PaneExited(None));
                    assert!(run.output.is_empty());
                }
            });
        }
    }

    #[test]
    fn the_empty_segment_a_resize_leaves_is_not_the_newest_screen() {
        // What a resized pane replays: everything it printed, sealed at the old
        // width, then the empty segment the ring opened at the new one. Keeping
        // the last segment verbatim returned that empty one, which is how
        // `capture` answered a live pane with nothing at all (#841).
        let replay = vec![seg(100, b"$ make\r\nok\r\n"), seg(80, b"")];
        assert_eq!(
            what_was_asked_for(replay.clone(), false),
            vec![seg(100, b"$ make\r\nok\r\n")]
        );
        assert_eq!(
            what_was_asked_for(replay, true),
            vec![seg(100, b"$ make\r\nok\r\n")],
            "an empty segment is nothing in either form, so --scrollback drops it too"
        );
    }

    #[test]
    fn output_after_the_resize_is_still_what_the_newest_screen_means() {
        let replay = vec![seg(100, b"before\r\n"), seg(80, b"after\r\n")];
        assert_eq!(
            what_was_asked_for(replay.clone(), false),
            vec![seg(80, b"after\r\n")],
            "the fix must not reach past a segment that does hold the screen"
        );
        assert_eq!(what_was_asked_for(replay.clone(), true), replay);
    }

    #[test]
    fn a_resize_inside_a_full_screen_program_keeps_its_screen_off_the_capture() {
        // `vim` opened, the pane was resized, `vim` redrew and exited: the
        // newest segment starts inside the alternate screen.
        let replay = vec![
            seg(100, b"$ vim\r\n\x1b[?1049h~\r\n~\r\n"),
            seg(80, b"\x1b[H~\r\n~\r\n\x1b[?1049l$ "),
        ];
        let newest = what_was_asked_for(replay, false);
        assert_eq!(newest.len(), 1);
        let text = crate::screen::render(&newest);
        assert!(
            !text.contains('~'),
            "vim's screen leaked into the capture: {text:?}"
        );
        assert!(text.contains('$'));
    }

    #[test]
    fn a_pane_that_never_printed_still_replays_as_nothing() {
        // The other half of the contract: a genuinely blank pane must keep
        // answering with nothing, or the new signal would say "bytes were
        // dropped" for every freshly spawned pane.
        assert!(what_was_asked_for(vec![seg(80, b"")], false).is_empty());
        assert!(what_was_asked_for(Vec::new(), true).is_empty());
    }

    #[test]
    fn a_machine_resolves_by_full_key_or_bare_host() {
        let routes = vec![
            route("me@build-box:22", "ssh", true),
            route("me@web-box:2222", "ssh", true),
        ];
        for name in ["me@build-box:22", "build-box"] {
            let RouteTarget::Ssh(spec) = resolve_route(name, &routes).unwrap() else {
                panic!("ssh routes resolve to ssh targets");
            };
            assert_eq!(spec.user, "me");
            assert_eq!(spec.host, "build-box");
            assert_eq!(spec.port, 22);
        }
        let RouteTarget::Ssh(spec) = resolve_route("web-box", &routes).unwrap() else {
            panic!("ssh routes resolve to ssh targets");
        };
        assert_eq!(spec.port, 2222);
    }

    #[test]
    fn unknown_and_ambiguous_names_list_the_candidates() {
        let routes = vec![
            route("a@shared:22", "ssh", true),
            route("b@shared:22", "ssh", true),
        ];
        let err = resolve_route("nowhere", &routes).unwrap_err().to_string();
        assert!(err.contains("a@shared:22"), "{err}");
        assert!(err.contains("b@shared:22"), "{err}");

        let err = resolve_route("shared", &routes).unwrap_err().to_string();
        assert!(err.contains("2 machines"), "{err}");

        let err = resolve_route("anything", &[]).unwrap_err().to_string();
        assert!(err.contains("no machine links"), "{err}");
    }

    #[test]
    fn a_down_link_is_refused_instead_of_dialed_fresh() {
        let routes = vec![route("me@build-box:22", "ssh", false)];
        let err = resolve_route("build-box", &routes).unwrap_err().to_string();
        assert!(err.contains("down"), "{err}");
        assert!(err.contains("reconnect"), "{err}");
        assert!(err.contains("me@build-box:22"), "{err}");
    }

    #[test]
    fn chained_keys_are_refused_with_the_reason() {
        let routes = vec![route("me@inner:22|jump:me@bastion:22", "ssh", true)];
        let err = resolve_route("me@inner:22|jump:me@bastion:22", &routes)
            .unwrap_err()
            .to_string();
        assert!(err.contains("jump/proxy chain"), "{err}");
    }

    #[test]
    fn remote_agent_hooks_state_inspects_remote_files_over_control_client() {
        use std::collections::BTreeMap;
        use std::path::Path;

        use lyrel_protocol::core::agent_hooks::install_hooks;
        use lyrel_protocol::daemon::control::{
            CONTROL_VERSION, ControlClientMsg, ControlReply, ControlServerMsg, WireError,
        };
        use lyrel_protocol::daemon::protocol::PROTOCOL_VERSION;
        use lyrel_protocol::host::local::LocalHost;

        let remote_dir = tempfile::tempdir().expect("temp remote home");
        let home_path = remote_dir.path().to_path_buf();
        let config_dir = tempfile::tempdir().expect("temp config");
        lyrel_protocol::core::config::set_config_dir(config_dir.path().to_path_buf());

        let serve_home = |home: PathBuf, with_env: bool| {
            let (client_end, server_end) = crate::testbed::stream_pair();
            let server = std::thread::spawn(move || {
                let mut r = server_end.try_clone().expect("clone");
                let mut w = server_end;
                let local = LocalHost::new();
                assert!(matches!(
                    ControlClientMsg::read(&mut r).expect("read hello"),
                    ControlClientMsg::Hello(_)
                ));
                let agent_environment = with_env.then(|| {
                    let mut env = BTreeMap::new();
                    let home_key = if local.separator() == '\\' {
                        "USERPROFILE"
                    } else {
                        "HOME"
                    };
                    env.insert(home_key.into(), home.to_string_lossy().into_owned());
                    env.insert("LYREL_HOST_OS".into(), std::env::consts::OS.into());
                    env
                });
                ControlServerMsg::HelloOk(ControlHelloOk {
                    control_version: CONTROL_VERSION,
                    protocol_version: PROTOCOL_VERSION,
                    build: "test-remote".into(),
                    separator: local.separator(),
                    home: home.to_string_lossy().into_owned(),
                    os: local.os().map(str::to_string),
                    agent_environment,
                    features: vec![feature::CONTROL.into()],
                    instance: "remote-hooks-test".into(),
                    started_at: None,
                })
                .encode(&mut w)
                .unwrap();

                while let Ok(msg) = ControlClientMsg::read(&mut r) {
                    match msg {
                        ControlClientMsg::Request { req_id, req } => match req {
                            ControlRequest::ReadFile { path, max_bytes } => {
                                match local.read_file(Path::new(&path), max_bytes) {
                                    Ok(blob) => {
                                        let meta = local.stat(Path::new(&path)).unwrap();
                                        ControlServerMsg::ResponseBlob {
                                            req_id,
                                            reply: ControlReply::Ok(ReplyOk::FileMeta { meta }),
                                            blob,
                                        }
                                        .encode(&mut w)
                                        .unwrap();
                                    }
                                    Err(e) => {
                                        ControlServerMsg::Response {
                                            req_id,
                                            reply: ControlReply::Err(WireError::from_io(&e)),
                                        }
                                        .encode(&mut w)
                                        .unwrap();
                                    }
                                }
                            }
                            ControlRequest::CreateDir { path, recursive } => {
                                let reply = match local.create_dir(Path::new(&path), recursive) {
                                    Ok(()) => ControlReply::Ok(ReplyOk::Unit),
                                    Err(e) => ControlReply::Err(WireError::from_io(&e)),
                                };
                                ControlServerMsg::Response { req_id, reply }
                                    .encode(&mut w)
                                    .unwrap();
                            }
                            ControlRequest::Stat { path } => {
                                let reply = match local.stat(Path::new(&path)) {
                                    Ok(meta) => ControlReply::Ok(ReplyOk::Meta(meta)),
                                    Err(e) => ControlReply::Err(WireError::from_io(&e)),
                                };
                                ControlServerMsg::Response { req_id, reply }
                                    .encode(&mut w)
                                    .unwrap();
                            }
                            other => panic!("unexpected hooks request: {other:?}"),
                        },
                        ControlClientMsg::RequestBlob {
                            req_id,
                            req: ControlRequest::WriteFile(lyrel_protocol::daemon::control::FileWriteTarget::Unconditional { path }),
                            blob,
                        } => {
                            let reply = match local.write_file(Path::new(&path), &blob) {
                                Ok(meta) => ControlReply::Ok(ReplyOk::Meta(meta)),
                                Err(e) => ControlReply::Err(WireError::from_io(&e)),
                            };
                            ControlServerMsg::Response { req_id, reply }
                                .encode(&mut w)
                                .unwrap();
                        }
                        other => panic!("unexpected client msg: {other:?}"),
                    }
                }
            });
            let client = Arc::new(
                ControlClient::over_stream(client_end, &RealBackend::hello_msg())
                    .expect("handshake"),
            );
            let mut backend = RealBackend::new(Some("devbox".into()));
            backend.control = Some(Arc::clone(&client));
            (backend, client, server)
        };

        // 1. Fresh remote home: Pi hook is NotInstalled.
        let (mut backend, client, server) = serve_home(home_path.clone(), true);
        assert_eq!(
            backend.agent_hooks_state(HookAgent::Pi),
            Some(HooksState::NotInstalled)
        );

        // 2. Stale/outdated Pi hook on remote home: Outdated.
        let pi_ext = home_path
            .join(".pi")
            .join("agent")
            .join("extensions")
            .join("lyrel")
            .join("index.ts");
        std::fs::create_dir_all(pi_ext.parent().unwrap()).unwrap();
        std::fs::write(&pi_ext, "// lyrel agent-hook pi — stale\n").unwrap();
        assert_eq!(
            backend.agent_hooks_state(HookAgent::Pi),
            Some(HooksState::Outdated)
        );

        // 3. Up-to-date Pi hook installed for remote target: Installed.
        let remote_host = backend.host().expect("control host");
        let target = HookTarget::remote(&*remote_host, home_path.clone());
        install_hooks(&target, HookAgent::Pi).expect("install remote pi hook");
        assert_eq!(
            backend.agent_hooks_state(HookAgent::Pi),
            Some(HooksState::Installed)
        );

        client.close();
        server.join().expect("server thread");

        // 4. Legacy remote peer without agent_environment fails closed with None.
        let (mut legacy_backend, legacy_client, legacy_server) = serve_home(home_path, false);
        assert_eq!(legacy_backend.agent_hooks_state(HookAgent::Pi), None);
        legacy_client.close();
        legacy_server.join().expect("legacy server thread");
    }
}

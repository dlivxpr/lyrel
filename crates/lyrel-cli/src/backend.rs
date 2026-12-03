use anyhow::Result;
use lyrel_protocol::core::agent_hooks::{HookAgent, HooksState};
use lyrel_protocol::core::session::WorkspaceId;
use lyrel_protocol::daemon::control::{ControlEvent, ControlHelloOk, ControlRequest, ReplyOk};
use lyrel_protocol::daemon::protocol::{PaneInfo, PaneProcs, WinSize};
use lyrel_protocol::host::SharedHost;

mod real;

pub use real::RealBackend;

/// One replayed snapshot together with the size it was recorded at.
///
/// The daemon's scrollback ring starts a new segment on every resize and sends
/// `Size` immediately before each `Snapshot`, so the two always arrive paired.
/// Keeping them paired is what lets `capture --plain` replay a segment through a
/// grid of the right width — parse 203 columns of output at 120 and every wrap
/// lands in the wrong place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSegment {
    pub size: WinSize,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunSpec {
    pub workspace: Option<WorkspaceId>,
    pub cwd: Option<String>,
    pub command: Vec<String>,
    pub keep: bool,
    /// When true (e.g. `--json`), child output streams to stderr so stdout
    /// remains exclusively the structured JSON result (#558).
    pub stream_to_stderr: bool,
}

pub trait Backend {
    fn control(&mut self, req: ControlRequest) -> Result<ReplyOk>;

    fn hello(&mut self) -> Result<ControlHelloOk>;

    fn spawn_shell(&mut self, workspace: WorkspaceId, cwd: Option<String>) -> Result<u64>;

    fn send_input(&mut self, pane: u64, bytes: Vec<u8>) -> Result<()>;

    /// The pane's replay: the newest segment, or every one with `scrollback`.
    fn capture(&mut self, pane: u64, scrollback: bool) -> Result<Vec<CaptureSegment>>;

    fn procs(&mut self, pane: u64) -> Result<PaneProcs>;

    /// The install state for an agent's status hooks on the machine this
    /// backend addresses. Local runs inspect the local filesystem; routed `-m`
    /// runs inspect the remote host over `ControlClient`. Returns `None` when
    /// the target cannot be inspected (e.g. an older remote peer without
    /// `agent_environment`, or a missing local executable).
    fn agent_hooks_state(&mut self, agent: HookAgent) -> Option<HooksState>;

    /// A [`lyrel_protocol::host::Host`] targeting the addressed machine:
    /// `LocalHost` locally, or a `ControlHost` over the routed control link
    /// when `-m <machine>` is set.
    fn host(&mut self) -> Result<SharedHost>;

    /// A [`lyrel_protocol::host::Host`] targeting `machine` (`None` = local
    /// machine, `Some(name)` = routed `ControlHost` over the local server's
    /// link to `name`).
    fn host_for_machine(&mut self, machine: Option<&str>) -> Result<SharedHost>;

    /// Re-establish a fresh [`lyrel_protocol::host::Host`] for `machine`
    /// (used for post-reconnect verification after an ambiguous commit).
    fn reconnect_host(&mut self, machine: Option<&str>) -> Result<SharedHost>;

    /// Every pane the server is actually running, straight from its registry —
    /// including ones no workspace tree references. The machine tree cannot see
    /// those, so this is the only way an orphan becomes visible.
    fn list_panes(&mut self) -> Result<Vec<PaneInfo>>;

    /// Hang up a pane by id alone, with no workspace to route the request
    /// through. Orphans have no workspace, so `PaneClose` cannot reach them.
    fn kill_pane(&mut self, pane: u64) -> Result<()>;

    fn run_spawn(&mut self, spec: RunSpec) -> Result<u64>;

    fn run_wait(&mut self) -> Result<Option<i32>>;

    /// Detach from the spawned command without waiting for exit or killing it
    /// (used by `lyrel run --wait=false`).
    fn run_detach(&mut self) -> Result<()>;

    /// Type `line` at the pane's shell prompt and follow the pane until its
    /// prompt comes back, the deadline passes, or it exits. Refuses — sending
    /// nothing — a pane with no shell integration or one that is not at a
    /// prompt; see [`ExecEnd`](crate::exec::ExecEnd).
    fn exec(
        &mut self,
        pane: u64,
        line: Vec<u8>,
        timeout: Option<std::time::Duration>,
    ) -> Result<crate::exec::ExecRun>;

    fn events(&mut self, on_event: &mut dyn FnMut(ControlEvent) -> Result<()>) -> Result<()>;

    /// Ask the local router to restart the remote machine's server
    /// (`RouteAction::RestartServer`).
    fn restart_remote_server(&mut self) -> Result<()>;

    /// Read a file on the addressed machine via `ControlRequest::ReadFile`.
    fn read_file(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>>;

    /// Ask a connected local desktop GUI to open a workspace created on the
    /// remote machine (`-m <machine> new --open`).
    fn open_remote_workspace_in_local_gui(&mut self, workspace: WorkspaceId) -> Result<bool>;

    /// Ensure a temporary loopback forward for a native SSH pane or a managed
    /// SSH workspace. Returns the local port, or `None` when no tunnel is needed.
    fn ensure_loopback_forward(
        &mut self,
        pane: u64,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<Option<u16>>;

    /// Close forwards owned by a removed workspace on the local SSH router.
    fn teardown_workspace_forwards(&mut self, workspace: WorkspaceId) -> Result<()>;
}

#[cfg(test)]
pub mod mock {
    use std::collections::VecDeque;

    use anyhow::Result;
    use lyrel_protocol::core::agent_hooks::{HookAgent, HooksState};
    use lyrel_protocol::core::machine::Machine;
    use lyrel_protocol::core::session::WorkspaceId;
    use lyrel_protocol::daemon::control::{
        CONTROL_VERSION, ControlEvent, ControlHelloOk, ControlRequest, ReplyOk, feature,
    };
    use lyrel_protocol::daemon::protocol::{PROTOCOL_VERSION, PaneInfo, PaneProcs};

    use super::{Backend, CaptureSegment, RunSpec, SharedHost};
    use crate::exec::{ExecEnd, ExecRun};

    pub struct MockBackend {
        pub machine: Machine,
        pub replies: VecDeque<ReplyOk>,
        pub control_calls: Vec<ControlRequest>,
        pub spawned: Vec<(WorkspaceId, Option<String>)>,
        pub next_spawn_id: u64,
        pub sent: Vec<(u64, Vec<u8>)>,
        pub captured: Vec<(u64, bool)>,
        pub capture_segments: Vec<CaptureSegment>,
        pub procs_calls: Vec<u64>,
        pub procs_reply: PaneProcs,
        /// Consumed one per call before falling back to `procs_reply`, so a
        /// test can script a pane going busy and then quiet again — which is
        /// the whole of what `wait --until free` watches for.
        pub procs_replies: VecDeque<PaneProcs>,
        pub agent_hooks_states: Vec<(HookAgent, HooksState)>,
        pub registry: Vec<PaneInfo>,
        pub killed: Vec<u64>,
        pub kill_failures: Vec<u64>,
        pub runs: Vec<RunSpec>,
        pub run_exit: Option<i32>,
        pub run_detached: usize,
        pub events: Vec<ControlEvent>,
        /// Set to make `hello` fail — doctor's unreachable-server branch.
        pub unreachable: bool,
        /// Whether `hello().features` advertises `feature::PREVIEW_HTML`.
        pub preview_html_supported: bool,
        /// Whether `hello().features` advertises `feature::BROWSER_HANDOFF`.
        pub browser_handoff_supported: bool,
        pub loopback_forward_calls: Vec<(u64, String, u16)>,
        pub loopback_forward_port: Option<u16>,
        /// Whether `hello().features` advertises `feature::WORKSPACE_STOP`.
        pub workspace_stop_supported: bool,
        /// Whether `hello().features` advertises `feature::MACHINE_LINK`.
        pub machine_link_supported: bool,
        pub hello_separator: char,
        pub hello_home: String,
        pub hello_override: Option<ControlHelloOk>,
        pub execs: Vec<(u64, Vec<u8>, Option<std::time::Duration>)>,
        pub exec_run: ExecRun,
        pub remote_restarts: usize,
        pub remote_restart_error: Option<String>,
        pub files: std::collections::HashMap<String, Vec<u8>>,
        pub read_file_calls: Vec<(String, u64)>,
        pub read_file_error: Option<String>,
        pub local_gui_opens: Vec<WorkspaceId>,
        pub local_gui_open_result: bool,
        pub host: Option<SharedHost>,
        pub machine_hosts: std::collections::HashMap<Option<String>, SharedHost>,
        pub reconnect_hosts:
            std::collections::HashMap<Option<String>, VecDeque<Result<SharedHost, String>>>,
    }

    impl Default for MockBackend {
        fn default() -> MockBackend {
            MockBackend {
                machine: Machine::default(),
                replies: VecDeque::new(),
                control_calls: Vec::new(),
                spawned: Vec::new(),
                next_spawn_id: 6,
                sent: Vec::new(),
                captured: Vec::new(),
                capture_segments: Vec::new(),
                procs_calls: Vec::new(),
                procs_reply: PaneProcs::default(),
                procs_replies: VecDeque::new(),
                agent_hooks_states: Vec::new(),
                registry: Vec::new(),
                killed: Vec::new(),
                kill_failures: Vec::new(),
                runs: Vec::new(),
                run_exit: Some(0),
                run_detached: 0,
                events: Vec::new(),
                unreachable: false,
                preview_html_supported: true,
                browser_handoff_supported: true,
                loopback_forward_calls: Vec::new(),
                loopback_forward_port: None,
                workspace_stop_supported: true,
                machine_link_supported: true,
                hello_separator: '\\',
                hello_home: "C:\\Users\\mock".into(),
                hello_override: None,
                execs: Vec::new(),
                exec_run: ExecRun {
                    end: ExecEnd::Finished {
                        exit: Some(0),
                        ran: true,
                    },
                    output: Vec::new(),
                    dropped: 0,
                    size: lyrel_protocol::daemon::protocol::WinSize {
                        cols: 80,
                        rows: 24,
                        cell_w: 8,
                        cell_h: 16,
                    },
                },
                remote_restarts: 0,
                remote_restart_error: None,
                files: std::collections::HashMap::new(),
                read_file_calls: Vec::new(),
                read_file_error: None,
                local_gui_opens: Vec::new(),
                local_gui_open_result: true,
                host: None,
                machine_hosts: std::collections::HashMap::new(),
                reconnect_hosts: std::collections::HashMap::new(),
            }
        }
    }

    impl MockBackend {
        pub fn with_machine(machine: Machine) -> MockBackend {
            MockBackend {
                machine,
                ..MockBackend::default()
            }
        }
    }

    impl Backend for MockBackend {
        fn control(&mut self, req: ControlRequest) -> Result<ReplyOk> {
            let is_machine_get = req == ControlRequest::MachineGet;
            self.control_calls.push(req);
            if is_machine_get {
                return Ok(ReplyOk::MachineTree(Box::new(self.machine.clone())));
            }
            Ok(self.replies.pop_front().unwrap_or(ReplyOk::Unit))
        }

        fn hello(&mut self) -> Result<ControlHelloOk> {
            if self.unreachable {
                anyhow::bail!("connect: no server is listening");
            }
            if let Some(hello) = &self.hello_override {
                return Ok(hello.clone());
            }
            let mut features = vec![feature::CONTROL.into(), feature::MACHINE_TREE.into()];
            if self.preview_html_supported {
                features.push(feature::PREVIEW_HTML.into());
            }
            if self.browser_handoff_supported {
                features.push(feature::BROWSER_HANDOFF.into());
            }
            if self.workspace_stop_supported {
                features.push(feature::WORKSPACE_STOP.into());
            }
            if self.machine_link_supported {
                features.push(feature::MACHINE_LINK.into());
            }
            Ok(ControlHelloOk {
                control_version: CONTROL_VERSION,
                protocol_version: PROTOCOL_VERSION,
                build: "mock".into(),
                separator: self.hello_separator,
                home: self.hello_home.clone(),
                os: None,
                agent_environment: None,
                features,
                instance: "mock-instance".into(),
                started_at: None,
            })
        }

        fn spawn_shell(&mut self, workspace: WorkspaceId, cwd: Option<String>) -> Result<u64> {
            self.spawned.push((workspace, cwd));
            let id = self.next_spawn_id;
            self.next_spawn_id += 1;
            Ok(id)
        }

        fn send_input(&mut self, pane: u64, bytes: Vec<u8>) -> Result<()> {
            self.sent.push((pane, bytes));
            Ok(())
        }

        fn capture(&mut self, pane: u64, scrollback: bool) -> Result<Vec<CaptureSegment>> {
            self.captured.push((pane, scrollback));
            Ok(self.capture_segments.clone())
        }

        fn procs(&mut self, pane: u64) -> Result<PaneProcs> {
            self.procs_calls.push(pane);
            Ok(self
                .procs_replies
                .pop_front()
                .unwrap_or_else(|| self.procs_reply.clone()))
        }

        fn agent_hooks_state(&mut self, agent: HookAgent) -> Option<HooksState> {
            self.agent_hooks_states
                .iter()
                .find_map(|(candidate, state)| (*candidate == agent).then_some(*state))
        }

        fn host(&mut self) -> Result<SharedHost> {
            Ok(self
                .host
                .clone()
                .unwrap_or_else(|| lyrel_protocol::host::local::LocalHost::new()))
        }

        fn host_for_machine(&mut self, machine: Option<&str>) -> Result<SharedHost> {
            let key = machine.map(str::to_string);
            if let Some(h) = self.machine_hosts.get(&key) {
                return Ok(h.clone());
            }
            if machine.is_none() {
                return self.host();
            }
            anyhow::bail!(
                "no mock host configured for machine '{}'",
                machine.unwrap_or_default()
            )
        }

        fn reconnect_host(&mut self, machine: Option<&str>) -> Result<SharedHost> {
            let key = machine.map(str::to_string);
            if let Some(queue) = self.reconnect_hosts.get_mut(&key)
                && let Some(next) = queue.pop_front()
            {
                return next.map_err(|msg| anyhow::anyhow!("{msg}"));
            }
            self.host_for_machine(machine)
        }

        fn list_panes(&mut self) -> Result<Vec<PaneInfo>> {
            Ok(self.registry.clone())
        }

        fn kill_pane(&mut self, pane: u64) -> Result<()> {
            self.killed.push(pane);
            if self.kill_failures.contains(&pane) {
                anyhow::bail!("mock hangup failure for pane %{pane}");
            }
            Ok(())
        }

        fn run_spawn(&mut self, spec: RunSpec) -> Result<u64> {
            self.runs.push(spec);
            let id = self.next_spawn_id;
            self.next_spawn_id += 1;
            Ok(id)
        }

        fn run_wait(&mut self) -> Result<Option<i32>> {
            Ok(self.run_exit)
        }

        fn run_detach(&mut self) -> Result<()> {
            self.run_detached += 1;
            Ok(())
        }

        fn exec(
            &mut self,
            pane: u64,
            line: Vec<u8>,
            timeout: Option<std::time::Duration>,
        ) -> Result<ExecRun> {
            self.execs.push((pane, line, timeout));
            Ok(self.exec_run.clone())
        }

        fn events(&mut self, on_event: &mut dyn FnMut(ControlEvent) -> Result<()>) -> Result<()> {
            for event in self.events.drain(..) {
                on_event(event)?;
            }
            Ok(())
        }

        fn restart_remote_server(&mut self) -> Result<()> {
            self.remote_restarts += 1;
            if let Some(err) = &self.remote_restart_error {
                anyhow::bail!("{err}");
            }
            Ok(())
        }

        fn read_file(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
            self.read_file_calls.push((path.to_string(), max_bytes));
            if let Some(err) = &self.read_file_error {
                anyhow::bail!("{err}");
            }
            match self.files.get(path) {
                Some(bytes) => Ok(bytes.clone()),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("not found: {path}"),
                )
                .into()),
            }
        }

        fn open_remote_workspace_in_local_gui(&mut self, workspace: WorkspaceId) -> Result<bool> {
            self.local_gui_opens.push(workspace);
            Ok(self.local_gui_open_result)
        }

        fn ensure_loopback_forward(
            &mut self,
            pane: u64,
            remote_host: &str,
            remote_port: u16,
        ) -> Result<Option<u16>> {
            self.loopback_forward_calls
                .push((pane, remote_host.to_string(), remote_port));
            Ok(self.loopback_forward_port)
        }

        fn teardown_workspace_forwards(&mut self, _workspace: WorkspaceId) -> Result<()> {
            Ok(())
        }
    }
}

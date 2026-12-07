use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_wire::terminal::{Launch, Process, Size, SshHost, Terminal, WriteOutcome};
use russh::ChannelMsg;
use tokio::sync::mpsc as async_mpsc;
use uuid::Uuid;

use crate::{grid::Grid, ssh};

pub(crate) struct Bare {
    pub id: Terminal,
    pub destination: String,
    pub controller: Mutex<Option<Uuid>>,
    pub state: Arc<Mutex<State>>,
    commands: async_mpsc::Sender<(Command, mpsc::SyncSender<Result<()>>)>,
}

pub(crate) struct State {
    pub grid: Grid,
    pub process: Process,
    pub revision: u64,
    pub geometry: u64,
    pub journal: crate::push::Journal,
    offset: u64,
}

pub(crate) enum Command {
    Input(Vec<u8>),
    Resize(Size),
    Interrupt,
    Close,
}

impl Bare {
    pub fn spawn(host: SshHost, launch: Launch) -> Result<Self> {
        if !launch.size.valid()
            || launch.argv.iter().any(|arg| arg.contains('\0'))
            || launch.cwd.as_ref().is_some_and(|path| path.contains('\0'))
        {
            bail!("invalid SSH terminal command or size");
        }
        let state = Arc::new(Mutex::new(State {
            grid: Grid::new(launch.size),
            process: Process::SshConnected,
            revision: 1,
            geometry: 0,
            journal: crate::push::Journal::new(),
            offset: 0,
        }));
        let tracked = Arc::clone(&state);
        let (commands, mut receive) =
            async_mpsc::channel::<(Command, mpsc::SyncSender<Result<()>>)>(16);
        let (ready, opened) = mpsc::sync_channel(1);
        let destination = format!("{}@{}:{}", host.user, host.host, host.port);
        std::thread::Builder::new().name("bare-ssh-terminal".into()).spawn(move || {
            let run = || -> Result<Option<u32>> {
                ssh::reactor()?.block_on(async {
                    let session = ssh::connect(host).await?;
                    let mut remote = ssh::open_terminal(&session, launch).await?;
                    ready.send(Ok(()))?;
                    let mut exit = None;
                    loop {
                        tokio::select! {
                            command = receive.recv() => {
                                let Some((command, reply)) = command else { break };
                                let closes = matches!(command, Command::Close);
                                let result = match command {
                                    Command::Input(bytes) => remote.data_bytes(bytes).await,
                                    Command::Interrupt => remote.data_bytes(vec![3]).await,
                                    Command::Resize(size) => {
                                        let result = remote.window_change(u32::from(size.cols), u32::from(size.rows), 0, 0).await;
                                        if result.is_ok() {
                                            let mut state = tracked.lock().unwrap();
                                            state.grid.resize(size);
                                            state.geometry += 1;
                                            state.revision += 1;
                                        }
                                        result
                                    }
                                    Command::Close => remote.close().await,
                                };
                                let failed = result.is_err();
                                let _ = reply.send(result.map_err(Into::into));
                                if closes || failed { break }
                            }
                            event = remote.wait() => match event {
                                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                                    let responses = {
                                        let mut state = tracked.lock().unwrap();
                                        let offset = state.offset;
                                        let responses = state.grid.feed(offset, &data, true, None);
                                        state.offset += data.len() as u64;
                                        state.revision += 1;
                                        responses
                                    };
                                    for (_, bytes) in responses {
                                        remote.data_bytes(bytes).await?;
                                    }
                                }
                                Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                                Some(ChannelMsg::Close) | None => break,
                                _ => {}
                            }
                        }
                    }
                    Ok(exit)
                })
            };
            let exit_code = match run() {
                Ok(code) => code,
                Err(error) => { let _ = ready.try_send(Err(error)); None }
            };
            let mut state = tracked.lock().unwrap();
            state.set_process(Process::SshDisconnected { exit_code });
        })?;
        opened
            .recv_timeout(Duration::from_secs(10))
            .context("waiting for SSH terminal startup")??;
        Ok(Self {
            id: Terminal {
                id: Uuid::new_v4(),
                generation: Uuid::new_v4(),
            },
            destination,
            controller: Mutex::new(None),
            state,
            commands,
        })
    }

    pub fn running(&self) -> bool {
        matches!(self.state.lock().unwrap().process, Process::SshConnected)
    }

    pub fn command(&self, command: Command) -> Result<WriteOutcome> {
        let (reply, result) = mpsc::sync_channel(1);
        self.commands
            .try_send((command, reply))
            .context("SSH terminal disconnected or busy")?;
        Ok(match result.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => WriteOutcome::Applied,
            _ => WriteOutcome::OutcomeUnknown,
        })
    }

    pub fn close(&self) -> Result<()> {
        let mut controller = self.controller.lock().unwrap();
        self.close_locked(&mut controller)
    }

    pub fn close_locked(&self, controller: &mut Option<Uuid>) -> Result<()> {
        if self.running() && self.command(Command::Close)? != WriteOutcome::Applied {
            bail!("SSH disconnect outcome is unknown");
        }
        self.set_controller(controller, None);
        self.state
            .lock()
            .unwrap()
            .set_process(Process::SshDisconnected { exit_code: None });
        Ok(())
    }

    pub fn take_control(&self, current: &mut Option<Uuid>, id: Uuid) {
        if *current != Some(id) {
            self.set_controller(current, Some(id));
        } else {
            let mut state = self.state.lock().unwrap();
            state.geometry = state.geometry.saturating_add(1);
            state.revision += 1;
        }
    }

    pub fn set_controller(&self, current: &mut Option<Uuid>, next: Option<Uuid>) {
        if *current != next {
            *current = next;
            let mut state = self.state.lock().unwrap();
            state.geometry = state.geometry.saturating_add(1);
            state
                .journal
                .push(lyrel_wire::push::Change::Controller(next));
            state.revision += 1;
        }
    }
}

impl State {
    fn set_process(&mut self, process: Process) {
        if self.process != process {
            self.process = process;
            self.revision += 1;
            self.journal
                .push(lyrel_wire::push::Change::Process(self.process.clone()));
        }
    }
}

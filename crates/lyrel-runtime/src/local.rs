use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_wire::holder::{Bootstrap, Event, Evidence, Position, Request, Response, Writer};
use lyrel_wire::io::{Endpoint, PRIVATE, Wire};
use lyrel_wire::terminal::{HOLDER_VERSION, Launch, Precision, Process, Size, Terminal};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{grid::Grid, resume::Resume};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) terminal: Terminal,
    pub(crate) endpoint: Endpoint,
    pub(crate) initial_size: Size,
    pub(crate) pid: u32,
}

pub(crate) struct Local {
    pub(crate) entry: Entry,
    pub(crate) writer: Writer,
    pub(crate) grid: Grid,
    pub(crate) precision: Precision,
    pub(crate) process: Process,
    pub(crate) controller: Option<Uuid>,
    pub(crate) position: Position,
    pub(crate) rev: u64,
    pub(crate) resume: Option<Resume>,
    wire: Option<Wire>,
    pending: Vec<(u64, Vec<u8>)>,
    replay_end: Option<u64>,
    sealed: u64,
    observed_head: Position,
    closed: bool,
    resources: crate::resources::Resources,
}

impl Local {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        dir: &Path,
        holder: PathBuf,
        owner: Uuid,
        launch: Launch,
        retained_bytes: usize,
    ) -> Result<Self> {
        let terminal = Terminal {
            id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        };
        let initial_size = launch.size;
        let mut command = Command::new(holder);
        detach(&mut command)?;
        let mut process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting Holder. Check the lyrel-holder installation, available process slots, and host job child-process policy")?;
        let boot = Bootstrap {
            terminal,
            owner,
            launch,
            retained_bytes,
            state_dir: dir.to_owned(),
        };
        if let Err(error) = serde_json::to_writer(process.stdin.take().unwrap(), &boot) {
            let _ = process.kill();
            let _ = process.wait();
            return Err(error.into());
        }
        let stdout = process.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let startup = std::thread::Builder::new()
            .name("holder-bootstrap".into())
            .spawn(move || {
                let mut line = String::new();
                let result = BufReader::new(stdout).read_line(&mut line).and_then(|_| {
                    serde_json::from_str::<Result<Endpoint, String>>(&line)
                        .map_err(std::io::Error::other)
                });
                let _ = tx.send(result);
            });
        let announced = startup
            .context("Holder bootstrap thread quota exhausted")
            .and_then(|_| {
                rx.recv_timeout(Duration::from_secs(5))
                    .context("Holder launch did not complete within five seconds")
            })
            .and_then(|result| Ok(result?.map_err(anyhow::Error::msg)?));
        let endpoint = match announced {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(error);
            }
        };
        if let Err(error) = std::thread::Builder::new()
            .name("holder-reaper".into())
            .spawn(move || {
                let _ = process.wait();
            })
        {
            if let Ok(mut wire) = endpoint.connect(HOLDER_VERSION, PRIVATE) {
                let _ = wire.send(&Request::Close {
                    writer: Writer { owner, epoch: 1 },
                });
            }
            return Err(error).context("Holder reaper thread quota exhausted; close a terminal or raise the host thread limit");
        }
        let mut local = Self::new(
            Entry {
                terminal,
                endpoint,
                initial_size,
                pid: 0,
            },
            owner,
        );
        if let Err(error) = local
            .adopt(Request::Owner { owner })
            .and_then(|()| local.sync())
        {
            let _ = local.close();
            return Err(error);
        }
        local.entry.pid = match local.process {
            Process::Running { pid } | Process::Exited { pid, .. } => pid,
            Process::HolderLost { .. } => bail!("Holder exited during launch"),
            Process::SshConnected | Process::SshDisconnected { .. } => bail!("Holder returned an SSH channel status"),
        };
        Ok(local)
    }

    pub(crate) fn new(entry: Entry, owner: Uuid) -> Self {
        let size = entry.initial_size;
        let pid = entry.pid;
        Self {
            entry,
            writer: Writer { owner, epoch: 1 },
            grid: Grid::new(size),
            precision: Precision::Inexact {
                missing: None,
                reason: "Holder memory unavailable".into(),
            },
            process: Process::HolderLost { last_pid: pid },
            controller: None,
            position: Position::INITIAL,
            rev: 1,
            resume: None,
            wire: None,
            pending: Vec::new(),
            replay_end: None,
            sealed: 0,
            observed_head: Position::INITIAL,
            closed: false,
            resources: Default::default(),
        }
    }

    pub(crate) fn adopt(&mut self, request: Request) -> Result<()> {
        let Response::Claimed {
            writer,
            resume_token,
            rex_token,
        } = self.rpc(request)?
        else {
            bail!("invalid Holder ownership response")
        };
        self.writer = writer;
        self.precision = Precision::Exact;
        self.resume = Some(Resume::new(resume_token, rex_token));
        Ok(())
    }

    pub(crate) fn rpc(&mut self, request: Request) -> Result<Response> {
        if self.wire.is_none() {
            self.wire = Some(self.entry.endpoint.connect(HOLDER_VERSION, PRIVATE)?);
        }
        let wire = self.wire.as_mut().unwrap();
        let result = wire.send(&request).and_then(|()| wire.recv::<Response>());
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.wire = None;
                return Err(error.into());
            }
        };
        match response {
            Response::Error { code, message } => bail!("{code}: {message}"),
            response => Ok(response),
        }
    }

    pub(crate) fn catch_up(&mut self) -> Result<()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        self.sync()?;
        let initial_head = self.observed_head;
        while self.position.next_needed < initial_head.next_needed
            || self.position.last_resize < initial_head.last_resize
        {
            if std::time::Instant::now() >= deadline {
                bail!("terminal catch-up exceeded its deadline")
            }
            self.sync()?;
        }
        Ok(())
    }

    pub(crate) fn sync(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.flush_replies()?;
        // Bound each pass so an endless producer cannot monopolize the Runtime.
        for _ in 0..8 {
            let Response::Read { evidence, events } = self.rpc(Request::Read {
                from: self.position,
            })?
            else {
                bail!("unexpected Holder evidence response")
            };
            if self.entry.terminal != evidence.terminal {
                bail!("Holder terminal generation changed")
            }
            if evidence.first_kept.next_needed > evidence.head.next_needed
                || evidence.first_kept.last_resize > evidence.head.last_resize
                || self.position.next_needed > evidence.head.next_needed
                || self.position.last_resize > evidence.head.last_resize
            {
                self.degrade("Holder replay evidence is out of order");
                return Ok(());
            }
            self.observed_head = evidence.head;
            self.mark_evidence(&evidence);
            let pid = match evidence.process {
                Process::Running { pid } | Process::Exited { pid, .. } => pid,
                Process::HolderLost { last_pid } => last_pid,
                Process::SshConnected | Process::SshDisconnected { .. } => bail!("Holder returned an SSH channel status"),
            };
            let changed = !events.is_empty();
            for event in events {
                match event {
                    Event::Output { start, bytes }
                        if start == self.position.next_needed
                            && !bytes.is_empty()
                            && bytes.len() as u64 <= evidence.head.next_needed - start =>
                    {
                        self.resources.feed(&bytes);
                        if let Some(reason) = self.resources.missing
                            && matches!(self.precision, Precision::Exact)
                        {
                            self.precision = Precision::Inexact {
                                missing: None,
                                reason: reason.into(),
                            };
                        }
                        if let Some(resume) = &mut self.resume
                            && self.replay_end.is_none()
                        {
                            resume.feed(&bytes, pid);
                        }
                        let skip = self.replay_end.map_or(0, |end| {
                            end.saturating_sub(start).min(bytes.len() as u64) as usize
                        });
                        if skip > 0 {
                            self.grid.feed(start, &bytes[..skip], false);
                        }
                        self.pending.extend(self.grid.feed(
                            start + skip as u64,
                            &bytes[skip..],
                            true,
                        ));
                        self.position.next_needed += bytes.len() as u64;
                        if self
                            .replay_end
                            .is_some_and(|end| self.position.next_needed >= end)
                        {
                            self.replay_end = None;
                        }
                    }
                    Event::Resize {
                        offset,
                        serial,
                        size,
                    } if offset == self.position.next_needed
                        && serial == self.position.last_resize + 1
                        && serial <= evidence.head.last_resize
                        && size.valid() =>
                    {
                        self.grid.resize(size);
                        self.position.last_resize = serial;
                    }
                    _ => {
                        self.degrade("Holder event stream violates byte or resize continuity");
                        return Ok(());
                    }
                }
            }
            if changed {
                self.rev += 1;
            }
            self.flush_replies()?;
            if evidence.first_kept.next_needed > self.sealed {
                self.rpc(Request::Seal {
                    writer: self.writer,
                    through: self.position.next_needed,
                })?;
                self.sealed = evidence.first_kept.next_needed;
            }
            if self.position == evidence.head || !changed {
                break;
            }
        }
        Ok(())
    }

    fn degrade(&mut self, reason: &str) {
        let next = Precision::Inexact {
            missing: None,
            reason: reason.into(),
        };
        if self.precision != next {
            self.precision = next;
            self.rev += 1;
        }
    }

    fn mark_evidence(&mut self, e: &Evidence) {
        if self.process != e.process {
            self.process = e.process.clone();
            self.rev += 1;
        }
        if self.position.next_needed < e.first_kept.next_needed
            || self.position.last_resize < e.first_kept.last_resize
        {
            let missing = (self.position.next_needed < e.first_kept.next_needed)
                .then_some(self.position.next_needed..e.first_kept.next_needed);
            self.precision = Precision::Inexact {
                missing,
                reason: "Holder no longer retains the terminal event baseline".into(),
            };
            self.grid = Grid::new(e.first_size.unwrap_or(e.current_size));
            self.resources = Default::default();
            self.position = e.first_kept;
            self.replay_end = Some(e.head.next_needed);
            self.rev += 1;
        }
    }

    fn flush_replies(&mut self) -> Result<()> {
        let pending = std::mem::take(&mut self.pending);
        let mut remaining = pending.into_iter();
        while let Some((end, bytes)) = remaining.next() {
            if let Err(error) = self.rpc(Request::Reply {
                writer: self.writer,
                generation: self.entry.terminal.generation,
                end,
                bytes: bytes.clone(),
            }) {
                self.pending.push((end, bytes));
                self.pending.extend(remaining);
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn lost(&mut self) {
        if !matches!(self.process, Process::HolderLost { .. }) {
            self.process = Process::HolderLost {
                last_pid: self.entry.pid,
            };
            self.rev += 1;
        }
    }

    pub(crate) fn close(&mut self) -> Result<()> {
        self.rpc(Request::Close {
            writer: self.writer,
        })?;
        self.closed = true;
        Ok(())
    }
}

#[cfg(unix)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches only the forked child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() >= 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    Ok(())
}

#[cfg(windows)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetCurrentProcess,
    };
    let mut in_job = 0;
    // SAFETY: a current-process pseudo handle and writable local BOOL.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    if in_job != 0 {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: null selects the calling process's immediate job. The
        // output buffer matches the selected information class and size.
        if unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error())
                .context("reading the Windows host job policy");
        }
        // Explicit breakaway is rejected by a restrictive job. Ordinary child
        // creation inherits that job and remains independent of this Runtime
        // until the host itself closes the job. Silent breakaway needs no flag.
        if limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0 {
            flags |= CREATE_BREAKAWAY_FROM_JOB;
        }
    }
    command.creation_flags(flags);
    Ok(())
}

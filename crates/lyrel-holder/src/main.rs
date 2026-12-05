mod journal;
mod native;

#[cfg(windows)]
use native::bundled_files as conpty_files;

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_wire::holder::{Bootstrap, Evidence, Position, Request, Response, Writer};
use lyrel_wire::io::{Endpoint, PRIVATE};
use lyrel_wire::terminal::{HOLDER_VERSION, Process, Size, Terminal, WriteOutcome};
use native::Native;
use uuid::Uuid;

use journal::Journal;

struct Output {
    journal: Journal,
    process: Process,
    drained: bool,
    cancelled: bool,
}

struct Holder {
    terminal: Terminal,
    initial_size: Size,
    resume_token: String,
    rex_token: String,
    state_dir: std::path::PathBuf,
    output: Arc<(Mutex<Output>, Condvar)>,
    writer: Writer,
    transfer: Option<(Uuid, Uuid, Instant)>,
    last_claim: Option<(Uuid, Uuid)>,
    receipts: BTreeMap<u64, WriteOutcome>,
    sealed: u64,
    closing: Option<Instant>,
    native: Option<Native>,
}

impl Holder {
    fn error(code: &str, message: impl Into<String>) -> Response {
        Response::Error {
            code: code.into(),
            message: message.into(),
        }
    }

    fn reap(&mut self) {
        let Some(native) = &mut self.native else {
            return;
        };
        let Ok(Some(exit)) = native.child.try_wait() else {
            return;
        };
        let mut out = self.output.0.lock().unwrap();
        let Process::Running { pid } = out.process else {
            return;
        };
        out.process = Process::Exited {
            pid,
            code: exit.exit_code(),
        };
        // Closing the console can block on ConPTY output. The reader remains
        // active until EOF while the supervisor keeps servicing IPC.
        drop(out);
        let native = self.native.take();
        let _ = thread::Builder::new()
            .name("conpty-close".into())
            .spawn(move || drop(native));
    }

    fn unpin(&mut self) {
        self.transfer = None;
        self.output.0.lock().unwrap().journal.pinned = false;
        self.output.1.notify_all();
    }

    fn tick(&mut self) -> bool {
        if self.transfer.is_some_and(|(source, target, expires)| {
            Instant::now() >= expires && !self.decided(source, target)
        }) {
            self.unpin();
        }
        self.reap();
        let out = self.output.0.lock().unwrap();
        self.closing
            .is_some_and(|deadline| out.drained || Instant::now() >= deadline)
    }

    fn decided(&self, source: Uuid, target: Uuid) -> bool {
        use lyrel_wire::holder::{Decision, TRANSFER_FILE};
        std::fs::read(self.state_dir.join(TRANSFER_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Decision>(&bytes).ok())
            .is_some_and(|decision| {
                decision.version == lyrel_wire::terminal::STATE_VERSION
                    && decision.source == source
                    && decision.target == target
                    && decision.terminals.contains(&self.terminal)
            })
    }

    fn material(&self) -> Response {
        Response::Claimed {
            writer: self.writer,
            resume_token: self.resume_token.clone(),
            rex_token: self.rex_token.clone(),
        }
    }

    fn handle(&mut self, request: Request) -> Response {
        match request {
            Request::Owner { owner } if owner == self.writer.owner => self.material(),
            Request::CaughtUp { writer } if writer == self.writer => {
                self.unpin();
                Response::Done
            }
            Request::Seal { writer, through } if writer == self.writer => {
                let out = self.output.0.lock().unwrap();
                if !out.journal.pinned {
                    self.sealed = self.sealed.max(through.min(out.journal.first.next_needed));
                    self.receipts = self.receipts.split_off(&(self.sealed + 1));
                }
                Response::Done
            }
            Request::Read { from } => {
                let out = self.output.0.lock().unwrap();
                Response::Read {
                    evidence: Evidence {
                        terminal: self.terminal,
                        holder_pid: std::process::id(),
                        process: out.process.clone(),
                        initial_size: self.initial_size,
                        current_size: out.journal.size,
                        first_kept: out.journal.first,
                        first_size: Some(out.journal.first_size),
                        head: out.journal.head,
                    },
                    events: out.journal.page(from),
                }
            }
            Request::Prepare { writer, target } if writer == self.writer => {
                let mut out = self.output.0.lock().unwrap();
                if out.journal.first != Position::INITIAL {
                    return Self::error(
                        "IncompleteEvidence",
                        "initial terminal state no longer has a complete retained event range; keep the current Runtime or close the terminal",
                    );
                }
                out.journal.pinned = true;
                self.transfer = Some((
                    writer.owner,
                    target,
                    Instant::now() + Duration::from_secs(30),
                ));
                Response::Prepared
            }
            Request::Abort { writer, target }
                if writer == self.writer
                    && self
                        .transfer
                        .is_some_and(|(source, id, _)| source == writer.owner && id == target) =>
            {
                self.unpin();
                Response::Done
            }
            Request::Claim { source, target } => {
                if self.last_claim != Some((source, target)) {
                    if self.writer.owner != source
                        || !self.decided(source, target)
                        || !self
                            .transfer
                            .is_some_and(|(from, to, _)| from == source && to == target)
                    {
                        return Self::error(
                            "Unprepared",
                            "Holder has no matching prepared transfer",
                        );
                    }
                    self.writer = Writer {
                        owner: target,
                        epoch: self.writer.epoch + 1,
                    };
                    self.last_claim = Some((source, target));
                }
                self.material()
            }
            Request::Input { writer, bytes } if writer == self.writer => self.write(&bytes),
            Request::Reply {
                writer,
                generation,
                end,
                bytes,
            } if writer == self.writer => {
                let head = self.output.0.lock().unwrap().journal.head.next_needed;
                if self.terminal.generation != generation || end == 0 || end > head {
                    return Self::error(
                        "InvalidReply",
                        "reply does not identify a query in this terminal generation",
                    );
                }
                if end <= self.sealed {
                    return Response::Written(WriteOutcome::Sealed);
                }
                if let Some(outcome) = self.receipts.get(&end) {
                    return Response::Written(*outcome);
                }
                if self.receipts.len() >= 65_536 {
                    return Self::error(
                        "ReceiptQuota",
                        "terminal reply quota exhausted; close this terminal to reclaim it",
                    );
                }
                let response = self.write(&bytes);
                if let Response::Written(outcome) = response {
                    self.receipts.insert(end, outcome);
                }
                response
            }
            Request::Resize { writer, size } if writer == self.writer => {
                if !size.valid() {
                    return Self::error("InvalidSize", "invalid terminal size");
                }
                let mut out = self.output.0.lock().unwrap();
                let Some(native) = &self.native else {
                    return Self::error("Exited", "foreground command has exited");
                };
                if !out.journal.can_resize() {
                    return Self::error("PreparationQuota", "handover buffer is full");
                }
                match native.master.resize(native::pty_size(size)) {
                    Ok(()) => {
                        out.journal.resize(size);
                        Response::Done
                    }
                    Err(error) => Self::error("ResizeFailed", error.to_string()),
                }
            }
            Request::Interrupt { writer } if writer == self.writer => self.write(&[3]),
            Request::Close { writer } if writer == self.writer => {
                self.unpin();
                if let Some(native) = &mut self.native {
                    let _ = native.child.kill();
                }
                self.closing = Some(Instant::now() + Duration::from_secs(2));
                Response::Done
            }
            _ => Self::error(
                "StaleWriter",
                "the Runtime no longer owns this Holder writer epoch",
            ),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Response {
        if bytes.len() > 16 * 1024 {
            return Self::error(
                "InputQuota",
                "split terminal input into chunks of at most 16 KiB",
            );
        }
        let Some(native) = &self.native else {
            return Self::error("Exited", "foreground command has exited");
        };
        match native.writer.write(bytes) {
            Ok(()) => Response::Written(WriteOutcome::Applied),
            Err(_) => Response::Written(WriteOutcome::OutcomeUnknown),
        }
    }
}

fn serve() -> Result<()> {
    let init: Bootstrap =
        serde_json::from_reader(io::stdin().lock()).context("reading Holder bootstrap")?;
    if !init.launch.size.valid() || !(8192..=64 * 1024 * 1024).contains(&init.retained_bytes) {
        bail!("invalid Holder launch limits");
    }
    let initial_size = init.launch.size;
    let resume_token = Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string();
    let rex_token = Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let endpoint = Endpoint::new(listener.local_addr()?);
    let (native, mut reader) = native::start(init.launch, &resume_token, &rex_token)?;
    let pid = native
        .child
        .process_id()
        .context("foreground PID unavailable")?;
    let output = Arc::new((
        Mutex::new(Output {
            journal: Journal::new(initial_size, init.retained_bytes),
            process: Process::Running { pid },
            drained: false,
            cancelled: false,
        }),
        Condvar::new(),
    ));
    let drain = Arc::clone(&output);
    thread::Builder::new()
        .name("pty-drain".into())
        .spawn(move || {
            let mut bytes = [0; 8192];
            loop {
                let received = match reader.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if drain.0.lock().unwrap().cancelled {
                            break;
                        }
                        thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    Err(_) => break,
                };
                let out = drain.0.lock().unwrap();
                let mut out = drain
                    .1
                    .wait_while(out, |out| !out.cancelled && !out.journal.room(received))
                    .unwrap();
                if out.cancelled {
                    break;
                }
                out.journal.output(&bytes[..received]);
            }
            drain.0.lock().unwrap().drained = true;
        })
        .context(
            "Holder thread quota exhausted; close a terminal or raise the host thread limit",
        )?;
    let holder = Arc::new(Mutex::new(Holder {
        terminal: init.terminal,
        initial_size,
        resume_token,
        rex_token,
        output,
        state_dir: init.state_dir,
        writer: Writer {
            owner: init.owner,
            epoch: 1,
        },
        transfer: None,
        last_claim: None,
        receipts: BTreeMap::new(),
        sealed: 0,
        closing: None,
        native: Some(native),
    }));
    let stdout = io::stdout();
    serde_json::to_writer(stdout.lock(), &Ok::<_, String>(&endpoint))?;
    writeln!(stdout.lock())?;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let peers = Arc::new(AtomicUsize::new(0));
    loop {
        if holder.lock().unwrap().tick() {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) if peers.load(Ordering::Relaxed) < 8 => {
                let holder = Arc::clone(&holder);
                let endpoint = endpoint.clone();
                let count = Arc::clone(&peers);
                count.fetch_add(1, Ordering::Relaxed);
                if thread::Builder::new()
                    .name("holder-ipc".into())
                    .spawn(move || {
                        let serve = || -> io::Result<()> {
                            let mut wire = endpoint.accept(stream, HOLDER_VERSION, PRIVATE)?;
                            wire.idle_read()?;
                            loop {
                                let request = wire.recv::<Request>()?;
                                let response = holder.lock().unwrap().handle(request);
                                wire.send(&response)?;
                            }
                        };
                        let _ = serve();
                        count.fetch_sub(1, Ordering::Relaxed);
                    })
                    .is_err()
                {
                    peers.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(3))
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn main() {
    if let Err(error) = serve() {
        let _ = serde_json::to_writer(
            io::stdout().lock(),
            &Result::<(), _>::Err(format!("{error:#}")),
        );
        let _ = writeln!(io::stdout().lock());
        std::process::exit(1);
    }
}

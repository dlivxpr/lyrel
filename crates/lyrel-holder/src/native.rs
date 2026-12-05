use std::io::{self, Read, Write};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use lyrel_wire::terminal::{Launch, Size};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
#[cfg(unix)]
use std::os::fd::{AsRawFd, BorrowedFd};

#[cfg(windows)]
#[path = "../../lyrel-core/src/daemon/conpty.rs"]
#[allow(dead_code)]
mod conpty;
#[cfg(windows)]
#[path = "../../lyrel-core/src/conpty_files.rs"]
#[allow(dead_code)]
pub(crate) mod conpty_files;
#[cfg(windows)]
pub(crate) use conpty_files as bundled_files;

pub(crate) struct Native {
    pub(crate) master: Box<dyn MasterPty + Send>,
    pub(crate) child: Box<dyn Child + Send + Sync>,
    pub(crate) writer: Input,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

#[cfg(unix)]
struct UnixReader(std::fs::File);

#[cfg(unix)]
impl UnixReader {
    fn new(master: &dyn MasterPty) -> Result<Self> {
        let fd = master
            .as_raw_fd()
            .context("native PTY file descriptor unavailable")?;
        // SAFETY: master owns fd throughout this call, and the duplicate owns
        // its own descriptor. Status flags are shared with the writer.
        let fd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        let raw = fd.as_raw_fd();
        // SAFETY: raw belongs to the live duplicate.
        unsafe {
            let flags = libc::fcntl(raw, libc::F_GETFL);
            if flags < 0 || libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(Self(fd.into()))
    }
}

#[cfg(unix)]
impl Read for UnixReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // Darwin's PTY writer can wait for each small output batch
                    // to drain. Wake as soon as the master is readable.
                    let mut descriptor = libc::pollfd {
                        fd: self.0.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: descriptor is initialized and valid for this call.
                    if unsafe { libc::poll(&mut descriptor, 1, -1) } < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(0),
                result => return result,
            }
        }
    }
}

pub(crate) fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

pub(crate) fn start(
    launch: Launch,
    resume: &str,
    rex: &str,
) -> Result<(Native, Box<dyn Read + Send>)> {
    #[cfg(windows)]
    conpty::ensure_prepared().context("bundled Windows ConPTY unavailable")?;
    let (program, args) = launch
        .argv
        .split_first()
        .context("empty foreground command")?;
    let mut command = CommandBuilder::new(program);
    command.args(args);
    if let Some(cwd) = launch.cwd {
        command.cwd(cwd);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("LYREL_RESUME_TOKEN", resume);
    command.env("OSC7577_TOKEN", rex);
    let pty = portable_pty::native_pty_system()
        .openpty(pty_size(launch.size))
        .context("opening platform PTY")?;
    #[cfg(unix)]
    let reader = Box::new(UnixReader::new(&*pty.master)?);
    #[cfg(windows)]
    let reader = pty.master.try_clone_reader()?;
    let writer = pty.master.take_writer()?;
    let writer = Input::start(writer)?;
    let child = pty
        .slave
        .spawn_command(command)
        .context("starting foreground command")?;
    #[cfg(windows)]
    let (child, job) = {
        let mut child = child;
        match bind_job(&*child) {
            Ok(job) => (child, job),
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        }
    };
    drop(pty.slave);
    Ok((
        Native {
            master: pty.master,
            child,
            writer,
            #[cfg(windows)]
            _job: job,
        },
        reader,
    ))
}

#[cfg(windows)]
fn bind_job(child: &dyn Child) -> Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle as _;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let child = child
        .as_raw_handle()
        .context("missing ConPTY foreground process handle")?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: null attributes create an unnamed, private job. Wrap the new
    // handle immediately so every error closes it.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error()).context("creating a ConPTY foreground job");
    }
    let job = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
    // SAFETY: both handles are live and the buffer has the specified type.
    if unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
        || unsafe { AssignProcessToJobObject(raw, child) } == 0
    {
        return Err(io::Error::last_os_error()).context("binding the bundled ConPTY foreground process; the host job may prohibit detached terminals");
    }
    Ok(job)
}

type WriteRequest = (Vec<u8>, mpsc::SyncSender<io::Result<()>>);

pub(crate) struct Input {
    send: mpsc::SyncSender<WriteRequest>,
    #[cfg(windows)]
    worker: thread::JoinHandle<()>,
}

impl Input {
    fn start(mut writer: Box<dyn Write + Send>) -> Result<Self> {
        let (send, receive) = mpsc::sync_channel::<WriteRequest>(0);
        let worker = thread::Builder::new().name("pty-input".into()).spawn(move || {
            while let Ok((bytes, response)) = receive.recv() {
                let result = writer.write_all(&bytes);
                let _ = response.send(result);
            }
        }).context("Holder input thread quota exhausted; close a terminal or raise the host thread limit")?;
        #[cfg(not(windows))]
        drop(worker);
        Ok(Self {
            send,
            #[cfg(windows)]
            worker,
        })
    }

    pub(crate) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let (response, receive) = mpsc::sync_channel(1);
        let deadline = std::time::Instant::now() + Duration::from_millis(450);
        let mut request = (bytes.to_vec(), response);
        loop {
            match self.send.try_send(request) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(pending)) if std::time::Instant::now() < deadline => {
                    request = pending;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => return Err(io::Error::other(error.to_string())),
            }
        }
        match receive.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(result) => result,
            Err(error) => {
                self.cancel();
                Err(io::Error::other(error))
            }
        }
    }

    fn cancel(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            // SAFETY: the live JoinHandle owns a thread handle. Cancelling its
            // pending write does not release the buffer until the worker returns.
            unsafe {
                windows_sys::Win32::System::IO::CancelSynchronousIo(self.worker.as_raw_handle());
            }
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.cancel();
    }
}

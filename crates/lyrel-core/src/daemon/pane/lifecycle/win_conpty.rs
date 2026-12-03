//! Windows x86_64 ConPTY with an overlapped output pipe so idle panes can
//! release their dedicated reader thread to a single shared IOCP watcher
//! without interrupting the child process or losing bytes.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, ChildKiller, CommandBuilder, ExitStatus, MasterPty, PtySize};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile,
};
use windows_sys::Win32::System::Console::{COORD, HPCON};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, CreatePipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResetEvent, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::daemon::conpty::{self, ConPtyApi};
use crate::daemon::pane::idle_wake::ReadOrIdle;

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel handles for pipes, events, and processes can be sent across threads.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Overlapped read end of a Windows ConPTY output pipe.
///
/// The pipe handle is associated once with the shared `WinIdleIocp` completion
/// port. Active reads set bit 0 on `OVERLAPPED::hEvent` so their completions
/// signal only this reader's manual-reset event without waking the IOCP.
/// Idle reads leave `hEvent = null` so completions route straight to the single
/// shared IOCP thread.
pub(crate) struct WinOverlappedPipeReader {
    pipe: OwnedHandle,
    event: OwnedHandle,
    prefetched: Vec<u8>,
    prefetched_pos: usize,
    eof: bool,
}

impl WinOverlappedPipeReader {
    fn new(pipe: OwnedHandle) -> io::Result<Self> {
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe,
            event: OwnedHandle(event),
            prefetched: Vec::new(),
            prefetched_pos: 0,
            eof: false,
        })
    }

    pub(crate) fn raw_handle(&self) -> HANDLE {
        self.pipe.0
    }

    pub(crate) fn stash_prefetched(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.prefetched_pos >= self.prefetched.len() {
            self.prefetched.clear();
            self.prefetched_pos = 0;
        }
        self.prefetched.extend_from_slice(bytes);
    }

    pub(crate) fn mark_eof(&mut self) {
        self.eof = true;
    }

    pub(crate) fn read_or_idle(
        &mut self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> io::Result<ReadOrIdle> {
        if self.prefetched_pos < self.prefetched.len() {
            let avail = self.prefetched.len() - self.prefetched_pos;
            let n = avail.min(buf.len());
            buf[..n]
                .copy_from_slice(&self.prefetched[self.prefetched_pos..self.prefetched_pos + n]);
            self.prefetched_pos += n;
            if self.prefetched_pos >= self.prefetched.len() {
                self.prefetched.clear();
                self.prefetched.shrink_to_fit();
                self.prefetched_pos = 0;
            }
            return Ok(ReadOrIdle::Bytes(n));
        }
        if self.eof {
            return Ok(ReadOrIdle::Eof);
        }
        if buf.is_empty() {
            return Ok(ReadOrIdle::Bytes(0));
        }

        unsafe {
            ResetEvent(self.event.0);
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        // Setting the low-order bit of hEvent suppresses IOCP queuing for this
        // active read so completions go solely to `self.event`.
        ov.hEvent = ((self.event.0 as usize) | 1) as HANDLE;

        let mut read_now: u32 = 0;
        let ok = unsafe {
            ReadFile(
                self.pipe.0,
                buf.as_mut_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                &mut read_now,
                &mut ov,
            )
        };
        if ok != 0 {
            if read_now == 0 {
                self.eof = true;
                return Ok(ReadOrIdle::Eof);
            }
            return Ok(ReadOrIdle::Bytes(read_now as usize));
        }

        let err = io::Error::last_os_error();
        match err.raw_os_error().map(|c| c as u32) {
            Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF) => {
                self.eof = true;
                return Ok(ReadOrIdle::Eof);
            }
            Some(ERROR_IO_PENDING) => {}
            _ => return Err(err),
        }

        let timeout_ms = if timeout.is_zero() {
            INFINITE
        } else {
            timeout.as_millis().min(u32::MAX as u128 - 1) as u32
        };

        let wait = unsafe { WaitForSingleObject(self.event.0, timeout_ms) };
        if wait == WAIT_OBJECT_0 {
            let mut transferred: u32 = 0;
            let res = unsafe { GetOverlappedResult(self.pipe.0, &ov, &mut transferred, 0) };
            if res != 0 {
                if transferred == 0 {
                    self.eof = true;
                    return Ok(ReadOrIdle::Eof);
                }
                return Ok(ReadOrIdle::Bytes(transferred as usize));
            }
            let err = io::Error::last_os_error();
            return match err.raw_os_error().map(|c| c as u32) {
                Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF) => {
                    self.eof = true;
                    Ok(ReadOrIdle::Eof)
                }
                _ => Err(err),
            };
        }

        if wait == WAIT_TIMEOUT {
            // Cancel the pending read and await kernel acknowledgement so `buf`
            // and `ov` are no longer referenced before returning.
            unsafe {
                CancelIoEx(self.pipe.0, &ov);
            }
            let mut transferred: u32 = 0;
            let res = unsafe { GetOverlappedResult(self.pipe.0, &ov, &mut transferred, 1) };
            if res != 0 {
                if transferred == 0 {
                    self.eof = true;
                    return Ok(ReadOrIdle::Eof);
                }
                // Data raced with cancellation — deliver it cleanly!
                return Ok(ReadOrIdle::Bytes(transferred as usize));
            }
            let err = io::Error::last_os_error();
            return match err.raw_os_error().map(|c| c as u32) {
                Some(ERROR_OPERATION_ABORTED) => Ok(ReadOrIdle::Idle),
                Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF) => {
                    self.eof = true;
                    Ok(ReadOrIdle::Eof)
                }
                _ => Err(err),
            };
        }

        Err(io::Error::last_os_error())
    }
}

struct ConPtyInner {
    hpc: HPCON,
    api: ConPtyApi,
    size: PtySize,
    writer: Option<File>,
}

// SAFETY: HPCON is a kernel handle synchronized by the surrounding Mutex.
unsafe impl Send for ConPtyInner {}

impl Drop for ConPtyInner {
    fn drop(&mut self) {
        if self.hpc != 0 {
            unsafe {
                (self.api.close)(self.hpc);
            }
            self.hpc = 0;
        }
    }
}

pub(crate) struct WinConPtyMaster {
    inner: Arc<Mutex<ConPtyInner>>,
}

impl MasterPty for WinConPtyMaster {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let coord = COORD {
            X: size.cols.max(1) as i16,
            Y: size.rows.max(1) as i16,
        };
        let hr = unsafe { (inner.api.resize)(inner.hpc, coord) };
        if hr != 0 {
            anyhow::bail!("ResizePseudoConsole failed with HRESULT 0x{hr:08x}");
        }
        inner.size = size;
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        Ok(self.inner.lock().unwrap().size)
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
        anyhow::bail!("WinConPtyMaster uses WinOverlappedPipeReader directly")
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
        let file = self
            .inner
            .lock()
            .unwrap()
            .writer
            .take()
            .ok_or_else(|| anyhow::anyhow!("ConPTY writer already taken"))?;
        Ok(Box::new(file))
    }
}

struct WinConPtyChild {
    process: Arc<Mutex<OwnedHandle>>,
    pid: u32,
}

impl std::fmt::Debug for WinConPtyChild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinConPtyChild")
            .field("pid", &self.pid)
            .finish()
    }
}

impl ChildKiller for WinConPtyChild {
    fn kill(&mut self) -> io::Result<()> {
        let handle = self.process.lock().unwrap();
        let ok = unsafe { TerminateProcess(handle.0, 1) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            // Process may already have exited; treat ACCESS_DENIED on exited process as benign.
            let mut code: u32 = 0;
            if unsafe { GetExitCodeProcess(handle.0, &mut code) } != 0
                && code != STILL_ACTIVE as u32
            {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(WinConPtyChild {
            process: self.process.clone(),
            pid: self.pid,
        })
    }
}

impl Child for WinConPtyChild {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let handle = self.process.lock().unwrap();
        let wait = unsafe { WaitForSingleObject(handle.0, 0) };
        if wait == WAIT_OBJECT_0 {
            let mut code: u32 = 0;
            if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(ExitStatus::with_exit_code(code)))
        } else if wait == WAIT_TIMEOUT {
            Ok(None)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        let handle = self.process.lock().unwrap();
        let wait = unsafe { WaitForSingleObject(handle.0, INFINITE) };
        if wait != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code: u32 = 0;
        if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ExitStatus::with_exit_code(code))
    }

    fn process_id(&self) -> Option<u32> {
        Some(self.pid)
    }

    fn as_raw_handle(&self) -> Option<RawHandle> {
        Some(self.process.lock().unwrap().0 as RawHandle)
    }
}

pub(crate) struct WinConPtyLaunch {
    inner: Arc<Mutex<ConPtyInner>>,
    reader: WinOverlappedPipeReader,
}

impl WinConPtyLaunch {
    pub(crate) fn open(size: PtySize) -> anyhow::Result<Self> {
        let api = conpty::api()?;
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\lyrel-conpty-{}-{seq}", std::process::id());
        let wide_name = to_wide_nul(OsStr::new(&pipe_name));

        let out_read = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                null(),
            )
        };
        if out_read == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        let out_read = OwnedHandle(out_read);

        let out_write = unsafe {
            CreateFileW(
                wide_name.as_ptr(),
                GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if out_write == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        let out_write = OwnedHandle(out_write);

        let mut in_read: HANDLE = null_mut();
        let mut in_write: HANDLE = null_mut();
        if unsafe { CreatePipe(&mut in_read, &mut in_write, null(), 0) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let in_read = OwnedHandle(in_read);
        let in_write = OwnedHandle(in_write);

        let coord = COORD {
            X: size.cols.max(1) as i16,
            Y: size.rows.max(1) as i16,
        };
        let mut hpc: HPCON = 0;
        let hr = unsafe { (api.create)(coord, in_read.0, out_write.0, 0, &mut hpc) };
        if hr != 0 {
            anyhow::bail!("CreatePseudoConsole failed with HRESULT 0x{hr:08x}");
        }
        // ConPTY owns its own duplicated ends now; close ours immediately so
        // pipe EOF triggers cleanly when ConPTY closes.
        drop(in_read);
        drop(out_write);

        let writer_handle = in_write.0;
        std::mem::forget(in_write);
        let writer = unsafe { File::from_raw_handle(writer_handle as RawHandle) };

        let reader = WinOverlappedPipeReader::new(out_read)?;
        crate::daemon::pane::idle_wake::associate_win_conpty_handle(reader.raw_handle())?;

        let inner = Arc::new(Mutex::new(ConPtyInner {
            hpc,
            api,
            size,
            writer: Some(writer),
        }));

        Ok(Self { inner, reader })
    }

    pub(crate) fn spawn(
        self,
        cmd: CommandBuilder,
    ) -> anyhow::Result<(
        Box<dyn MasterPty + Send>,
        Box<dyn Child + Send + Sync>,
        WinOverlappedPipeReader,
        Box<dyn Write + Send>,
    )> {
        let child = spawn_with_conpty(self.inner.lock().unwrap().hpc, &cmd)?;
        let master = WinConPtyMaster { inner: self.inner };
        let writer = master.take_writer()?;
        Ok((Box::new(master), Box::new(child), self.reader, writer))
    }
}

fn quote_windows_arg(arg: &OsStr) -> OsString {
    let s = arg.to_string_lossy();
    let needs_quotes = s.is_empty() || s.bytes().any(|b| b == b' ' || b == b'\t' || b == b'"');
    if !needs_quotes {
        return arg.to_os_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    OsString::from(out)
}

fn resolve_windows_executable(program: &OsStr, path_env: Option<&str>) -> Option<PathBuf> {
    let prog_path = Path::new(program);
    if prog_path.components().count() > 1 {
        if prog_path.is_file() {
            return Some(prog_path.to_path_buf());
        }
        if prog_path.extension().is_none() {
            for ext in ["exe", "cmd", "bat", "com"] {
                let with_ext = prog_path.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        return None;
    }

    let path_str = path_env
        .map(str::to_owned)
        .or_else(|| std::env::var("PATH").ok())?;
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let exts: Vec<&str> = pathext.split(';').filter(|e| !e.is_empty()).collect();
    let has_ext = prog_path.extension().is_some();

    for dir in std::env::split_paths(&path_str) {
        let candidate = dir.join(program);
        if has_ext {
            if candidate.is_file() {
                return Some(candidate);
            }
        } else {
            for ext in &exts {
                let mut name = program.to_os_string();
                name.push(ext);
                let with_ext = dir.join(name);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn spawn_with_conpty(hpc: HPCON, cmd: &CommandBuilder) -> anyhow::Result<WinConPtyChild> {
    let argv = cmd.get_argv();
    if argv.is_empty() {
        anyhow::bail!("CommandBuilder has empty argv");
    }

    // Build UTF-16 environment block and capture PATH for executable resolution.
    let mut env_pairs: Vec<(&str, &str)> = cmd.iter_full_env_as_str().collect();
    let path_env = env_pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| *v);
    env_pairs.sort_by(|(a, _), (b, _)| a.to_ascii_uppercase().cmp(&b.to_ascii_uppercase()));
    let mut env_block: Vec<u16> = Vec::new();
    for (k, v) in env_pairs {
        env_block.extend(OsStr::new(k).encode_wide());
        env_block.push(b'=' as u16);
        env_block.extend(OsStr::new(v).encode_wide());
        env_block.push(0);
    }
    env_block.push(0);

    let resolved = resolve_windows_executable(&argv[0], path_env);
    let mut cmdline = OsString::new();
    let first = resolved.as_deref().map(Path::as_os_str).unwrap_or(&argv[0]);
    cmdline.push(quote_windows_arg(first));
    for arg in &argv[1..] {
        cmdline.push(" ");
        cmdline.push(quote_windows_arg(arg));
    }
    let mut wide_cmdline = to_wide_nul(&cmdline);
    let wide_cwd = cmd.get_cwd().map(|d| to_wide_nul(d));

    // Prepare PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE attribute list.
    let mut attr_size: usize = 0;
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_size);
    }
    let mut attr_buf = vec![0u8; attr_size];
    let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    if unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) } == 0 {
        return Err(io::Error::last_os_error().into());
    }

    struct AttrListGuard(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.0);
            }
        }
    }
    let _attr_guard = AttrListGuard(attr_list);

    if unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            hpc as *const std::ffi::c_void,
            std::mem::size_of::<HPCON>(),
            null_mut(),
            null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }

    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        ..unsafe { std::mem::zeroed() }
    };
    si.lpAttributeList = attr_list;

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            null(),
            wide_cmdline.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),
            wide_cwd.as_ref().map_or(null(), |w| w.as_ptr()),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        anyhow::bail!("Unable to spawn {}: {err}", argv[0].to_string_lossy());
    }
    unsafe {
        CloseHandle(pi.hThread);
    }
    Ok(WinConPtyChild {
        process: Arc::new(Mutex::new(OwnedHandle(pi.hProcess))),
        pid: pi.dwProcessId,
    })
}

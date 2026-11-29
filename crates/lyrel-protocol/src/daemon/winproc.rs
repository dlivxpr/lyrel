//! Windows process enumeration and lifetime helpers shared by the daemon
//! side (pane facts, port tables, installation reaps) and the client side
//! (`spawn`'s version probes and stranded-daemon reaps). One implementation
//! lives here so a thin client reaps exactly the way the daemon does.
//!
//! Public only as a cross-package seam: everything here is an internal
//! utility, not a supported API surface.

use std::collections::{HashSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

fn walk(procs: &[Proc], root: u32) -> Vec<(u32, u32, &str)> {
    let mut seen = HashSet::new();
    seen.insert(root);
    let mut frontier = VecDeque::new();
    frontier.push_back((root, 0u32));
    let mut out = Vec::new();
    while let Some((parent, depth)) = frontier.pop_front() {
        for p in procs {
            if p.parent == parent && p.pid != parent && seen.insert(p.pid) {
                out.push((depth + 1, p.pid, p.name.as_str()));
                frontier.push_back((p.pid, depth + 1));
            }
        }
    }
    out
}

pub fn descendants(procs: &[Proc], root: u32) -> Vec<u32> {
    let mut walked = walk(procs, root);
    walked.sort_by_key(|&(depth, ..)| std::cmp::Reverse(depth));
    walked.into_iter().map(|(_, pid, _)| pid).collect()
}

pub fn foreground_name(procs: &[Proc], shell_pid: u32) -> Option<String> {
    walk(procs, shell_pid)
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, _, name)| name.to_string())
}

/// Match Antigravity's launcher or runtime only below this pane's shell.
/// ConPTY exposes no foreground PGID, and some shells emit no command mark.
pub fn has_antigravity_child(procs: &[Proc], shell_pid: u32) -> bool {
    procs.iter().any(|process| {
        if process.pid == shell_pid
            || !(process.name.eq_ignore_ascii_case("agy.exe")
                || process.name.eq_ignore_ascii_case("antigravity-cli.exe"))
        {
            return false;
        }
        let mut parent = process.parent;
        for _ in 0..procs.len() {
            if parent == shell_pid {
                return true;
            }
            let Some(ancestor) = procs.iter().find(|p| p.pid == parent && p.pid != p.parent) else {
                break;
            };
            parent = ancestor.parent;
        }
        false
    })
}

/// Antigravity's launcher or runtime running as a *direct* child of this
/// pane's shell — the ConPTY stand-in for "foreground", which has no PGID.
/// The launcher shim is what the shell spawns (`pwsh → agy.exe →
/// antigravity-cli.exe`), so a foreground launch always has one of the two
/// names directly under the shell. An agy that only appears deeper — a tool
/// call under the agent that still owns the pane, or an explicit wrapper —
/// is not the foreground and must not replace that agent.
pub fn has_foreground_antigravity(procs: &[Proc], shell_pid: u32) -> bool {
    procs.iter().any(|process| {
        process.pid != shell_pid
            && process.parent == shell_pid
            && (process.name.eq_ignore_ascii_case("agy.exe")
                || process.name.eq_ignore_ascii_case("antigravity-cli.exe"))
    })
}

pub fn snapshot() -> Vec<Proc> {
    checked_snapshot().unwrap_or_default()
}

/// A complete process table, or `None` if enumeration failed or was partial.
pub fn checked_snapshot() -> Option<Vec<Proc>> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) == 0 {
            CloseHandle(snap);
            return None;
        }
        loop {
            out.push(Proc {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: exe_name(&entry.szExeFile),
            });
            if Process32NextW(snap, &mut entry) == 0 {
                let complete = GetLastError() == ERROR_NO_MORE_FILES;
                CloseHandle(snap);
                return complete.then_some(out);
            }
        }
    }
}

pub fn terminate(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

fn exe_name(raw: &[u16]) -> String {
    let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..len])
}

/// The full image path of a running process, or `None` for one this user
/// cannot query (system processes, another session's).
pub fn image_path(pid: u32) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        Some(std::path::PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

/// When the process started, or `None` for one this user cannot query. What
/// makes a pid an identity: a process claiming to be the writer of a file
/// must have started *before* that file was written, or it merely inherited
/// the writer's number.
pub fn creation_time(pid: u32) -> Option<std::time::SystemTime> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        // FILETIME counts 100 ns ticks from 1601-01-01; Unix time starts
        // 11 644 473 600 seconds later.
        let unix_ticks = ticks.checked_sub(11_644_473_600 * 10_000_000)?;
        Some(
            std::time::UNIX_EPOCH
                + std::time::Duration::new(
                    unix_ticks / 10_000_000,
                    (unix_ticks % 10_000_000) as u32 * 100,
                ),
        )
    }
}

/// Waits until the process is gone, up to `timeout`. Returns whether it exited
/// in time. A pid that cannot be opened is reported as exited: the handle is
/// what names the process, and no handle means there is nothing left to wait
/// on that this user could ever observe.
pub fn wait_for_exit(pid: u32, timeout: std::time::Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return true;
        }
        let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        let result = WaitForSingleObject(handle, millis);
        CloseHandle(handle);
        result == WAIT_OBJECT_0
    }
}

/// Terminates every pid in order and waits for each to release its image,
/// all bounded by the one `deadline` — never a fresh timeout per process.
/// Callers pass parents after children when a parent could respawn one.
pub fn terminate_and_wait_all(pids: &[u32], deadline: std::time::Instant) {
    for &pid in pids {
        terminate(pid);
    }
    for &pid in pids {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if !wait_for_exit(pid, left) {
            log::warn!("process {pid} did not exit in time");
        }
    }
}

/// Terminates every descendant of `root` and waits for them to release their
/// images, bounded by `timeout` overall. Used for daemon/installation teardown;
/// deepest-first so a parent never respawns a child we already visited.
pub fn reap_descendants_of(root: u32, timeout: std::time::Duration) {
    terminate_and_wait_all(
        &descendants(&snapshot(), root),
        std::time::Instant::now() + timeout,
    );
}

/// Pids (other than the caller's own) whose executable image lives under
/// `dir`. These are the processes that keep Windows from replacing the files
/// there: a stale daemon, or ConPTY hosts orphaned by a daemon that never got
/// to shut down.
pub(crate) fn processes_running_from(dir: &std::path::Path, reap_conpty_hosts: bool) -> Vec<u32> {
    let own = std::process::id();
    // Image paths come back in long, resolved form, so a `dir` spelled
    // through a junction, a subst drive, or an 8.3 short name would never
    // prefix-match them. Trying the canonical spelling as well closes that —
    // one syscall for the directory, not one per process. (A miss here still
    // cannot let an installer proceed over a lock: `wait_until_images_unlocked`
    // probes the files themselves and its callers abort on timeout.)
    let canonical = std::fs::canonicalize(dir).ok().and_then(|real| {
        let text = real.to_str()?;
        Some(std::path::PathBuf::from(
            text.strip_prefix(r"\\?\").unwrap_or(text),
        ))
    });
    snapshot()
        .iter()
        .filter(|p| p.pid != own && p.pid > 4)
        .filter(|p| reap_conpty_hosts || !p.name.eq_ignore_ascii_case("OpenConsole.exe"))
        .filter(|p| {
            image_path(p.pid).is_some_and(|image| {
                path_is_under(&image, dir)
                    || canonical
                        .as_deref()
                        .is_some_and(|canonical| path_is_under(&image, canonical))
            })
        })
        .map(|p| p.pid)
        .collect()
}

/// Whether `path` names a file inside `dir`, the way the filesystem sees it:
/// case-insensitive, and only at a component boundary so `...\lyrel-two` is not
/// inside `...\lyrel`.
pub fn path_is_under(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let (Some(path), Some(dir)) = (path.to_str(), dir.to_str()) else {
        return false;
    };
    let path = path.to_lowercase().replace('/', "\\");
    let mut dir = dir
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
        .replace('/', "\\");
    if dir.is_empty() {
        return false;
    }
    dir.push('\\');
    path.starts_with(&dir)
}

/// Makes Ctrl+C reach the processes this one goes on to spawn.
///
/// Windows keeps an "ignore Ctrl+C" bit per process, and a child inherits it at
/// creation. Anything that sets it on the daemon — being created with
/// `CREATE_NEW_PROCESS_GROUP`, or simply being launched from a shell that
/// already had it — silently disarms Ctrl+C in every pane, because the pane's
/// shell and everything it runs are all descendants. The pane still writes 0x03
/// into the pty and conhost still turns it into a keypress; what never happens
/// is the CTRL_C_EVENT, so `go run` and `npm install` keep going (#451, #314).
///
/// A `NULL` routine with `FALSE` clears the bit, and it is what descendants
/// created afterwards inherit. Cheap and idempotent, so the pane spawn path
/// calls it rather than relying on a single well-placed call at startup.
pub fn allow_ctrl_c_in_children() {
    // SAFETY: A NULL handler routine is the documented spelling of "stop
    // ignoring Ctrl+C"; there is no handler list entry to keep alive.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, name: &str) -> Proc {
        Proc {
            pid,
            parent,
            name: name.to_string(),
        }
    }

    #[test]
    fn descendants_collects_only_the_shell_subtree() {
        let procs = vec![
            p(1, 0, "System"),
            p(100, 1, "powershell.exe"),
            p(200, 100, "git.exe"),
            p(300, 200, "less.exe"),
            p(201, 100, "node.exe"),
            p(999, 1, "explorer.exe"),
        ];
        let mut got = descendants(&procs, 100);
        got.sort();
        assert_eq!(got, vec![200, 201, 300]);
    }

    #[test]
    fn descendants_are_ordered_deepest_first() {
        let procs = vec![p(100, 1, "sh"), p(200, 100, "a"), p(300, 200, "b")];
        assert_eq!(descendants(&procs, 100), vec![300, 200]);
    }

    #[test]
    fn descendants_survive_a_pid_reuse_cycle() {
        let procs = vec![p(100, 200, "a"), p(200, 100, "b")];
        assert_eq!(descendants(&procs, 100), vec![200]);
    }

    #[test]
    fn descendants_survive_self_parenting() {
        let procs = vec![p(100, 1, "sh"), p(100, 100, "self")];
        assert!(descendants(&procs, 100).is_empty());
    }

    #[test]
    fn descendants_empty_without_children() {
        let procs = vec![p(100, 1, "sh"), p(999, 1, "other")];
        assert!(descendants(&procs, 100).is_empty());
    }

    #[test]
    fn foreground_name_is_the_deepest_command() {
        let procs = vec![
            p(100, 1, "powershell.exe"),
            p(200, 100, "git.exe"),
            p(300, 200, "less.exe"),
        ];
        assert_eq!(foreground_name(&procs, 100).as_deref(), Some("less.exe"));
    }

    #[test]
    fn foreground_name_is_none_at_idle_prompt() {
        let procs = vec![p(100, 1, "powershell.exe"), p(999, 1, "explorer.exe")];
        assert_eq!(foreground_name(&procs, 100), None);
    }

    #[test]
    fn foreground_name_breaks_depth_ties_by_pid() {
        let procs = vec![p(100, 1, "sh"), p(200, 100, "a"), p(201, 100, "b")];
        assert_eq!(foreground_name(&procs, 100).as_deref(), Some("b"));
    }

    #[test]
    fn antigravity_belongs_only_to_its_own_shell() {
        let procs = [
            p(100, 1, "pwsh.exe"),
            p(200, 1, "pwsh.exe"),
            p(210, 200, "agy.exe"),
            p(220, 210, "Antigravity-CLI.exe"),
        ];
        assert!(!has_antigravity_child(&procs, 100));
        assert!(has_antigravity_child(&procs, 200));
        assert!(has_antigravity_child(
            &[procs[1].clone(), p(220, 200, "antigravity-cli.exe")],
            200
        ));
        assert!(!has_antigravity_child(&procs[..2], 200));
    }

    #[test]
    fn foreground_antigravity_is_a_direct_child_of_the_shell() {
        // Foreground launch: the shell spawns the launcher shim, which spawns
        // the runtime. The shim is the direct child.
        let foreground = [
            p(100, 1, "pwsh.exe"),
            p(210, 100, "agy.exe"),
            p(220, 210, "antigravity-cli.exe"),
        ];
        assert!(has_foreground_antigravity(&foreground, 100));
        // A direct runtime launch (no shim) is also the foreground.
        assert!(has_foreground_antigravity(
            &[p(100, 1, "pwsh.exe"), p(220, 100, "antigravity-cli.exe")],
            100
        ));

        // Nested: another agent's tool call runs agy under its own process
        // (node.exe here), so no agy name sits directly under the shell.
        let nested = [
            p(100, 1, "pwsh.exe"),
            p(300, 100, "node.exe"),
            p(310, 300, "cmd.exe"),
            p(320, 310, "agy.exe"),
            p(330, 320, "antigravity-cli.exe"),
        ];
        assert!(has_antigravity_child(&nested, 100));
        assert!(!has_foreground_antigravity(&nested, 100));

        // An explicit wrapper is not the foreground either.
        let wrapped = [
            p(100, 1, "pwsh.exe"),
            p(300, 100, "cmd.exe"),
            p(320, 300, "agy.exe"),
        ];
        assert!(has_antigravity_child(&wrapped, 100));
        assert!(!has_foreground_antigravity(&wrapped, 100));
    }

    #[test]
    fn path_is_under_respects_component_boundaries_and_case() {
        use std::path::Path;
        let dir = Path::new(r"C:\Users\me\Apps\lyrel");
        assert!(path_is_under(
            Path::new(r"C:\Users\me\Apps\lyrel\OpenConsole.exe"),
            dir
        ));
        assert!(path_is_under(
            Path::new(r"c:\users\me\apps\LYREL\server\lyrel-server"),
            dir
        ));
        assert!(!path_is_under(
            Path::new(r"C:\Users\me\Apps\lyrel-two\a.exe"),
            dir
        ));
        assert!(!path_is_under(Path::new(r"C:\Users\me\Apps\lyrel"), dir));
        assert!(path_is_under(
            Path::new(r"C:\Users\me\Apps\lyrel\x.exe"),
            Path::new(r"C:\Users\me\Apps\lyrel\"),
        ));
        assert!(!path_is_under(Path::new(r"C:\anything"), Path::new("")));
    }

    #[test]
    fn creation_time_of_this_process_is_in_the_past() {
        let started = creation_time(std::process::id()).expect("own process is queryable");
        assert!(started <= std::time::SystemTime::now());
    }

    #[test]
    fn exe_name_reads_up_to_the_nul() {
        let mut raw = [0u16; 260];
        for (i, c) in "cmd.exe".encode_utf16().enumerate() {
            raw[i] = c;
        }
        assert_eq!(exe_name(&raw), "cmd.exe");
    }
}

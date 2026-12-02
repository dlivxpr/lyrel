use anyhow::{Result, bail};
use lyrel_protocol::daemon::control::{ControlEvent, ControlRequest, ReplyOk, feature};
use serde_json::{Value, json};

use super::{Outcome, report};
use crate::backend::Backend;
use crate::cli::{MachineCmd, ServerCmd};
use crate::output;

const REMOTE_LOG_TAIL_LINES: usize = 40;
/// `lyrel-core`'s rotating log caps at 4 MiB; 8 MiB leaves headroom while
/// staying well below the 64 MiB control frame limit.
const REMOTE_LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;

pub(super) fn execute(
    cmd: ServerCmd,
    machine: Option<&str>,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    match cmd {
        ServerCmd::Status => status(backend),
        ServerCmd::Start => local_server(machine, "start", crate::server::start),
        ServerCmd::Stop => local_server(machine, "stop", crate::server::stop),
        ServerCmd::Restart { hard } => match machine {
            Some(machine) => remote_restart(machine, hard, backend),
            None => crate::server::restart(hard),
        },
        ServerCmd::Logs => match machine {
            Some(machine) => remote_logs(machine, backend),
            None => crate::server::logs(),
        },
    }
}

fn remote_restart(machine: &str, hard: bool, backend: &mut dyn Backend) -> Result<Outcome> {
    backend.restart_remote_server()?;
    report(
        format!("restarted server on '{machine}'"),
        json!({
            "restarted": true,
            "machine": machine,
            "hard": hard,
        }),
    )
}

fn remote_logs(machine: &str, backend: &mut dyn Backend) -> Result<Outcome> {
    let hello = backend.hello()?;
    let status = match backend.control(ControlRequest::Status)? {
        ReplyOk::Status(status) => status,
        other => bail!("the server answered Status with {other:?}"),
    };
    let candidates = remote_log_candidates(&status.socket, &hello.home, hello.separator);
    let Some(primary) = candidates.first().cloned() else {
        bail!("could not determine remote log file location on '{machine}'");
    };

    for candidate in &candidates {
        match backend.read_file(candidate, REMOTE_LOG_MAX_BYTES) {
            Ok(bytes) => {
                let contents = String::from_utf8_lossy(&bytes);
                let mut lines: Vec<String> = contents
                    .lines()
                    .rev()
                    .take(REMOTE_LOG_TAIL_LINES)
                    .map(str::to_string)
                    .collect();
                lines.reverse();
                let mut human = format!("{candidate}\n");
                for line in &lines {
                    human.push_str(line);
                    human.push('\n');
                }
                return report(
                    human,
                    json!({
                        "machine": machine,
                        "path": candidate,
                        "lines": lines,
                    }),
                );
            }
            Err(err) if is_not_found(&err) => continue,
            Err(err) => return Err(err),
        }
    }

    let human = format!(
        "{primary}\nno log file yet — logging defaults to info; check the config directory, permissions, or LYREL_LOG=off\n"
    );
    report(
        human,
        json!({
            "machine": machine,
            "path": primary,
            "lines": Vec::<String>::new(),
        }),
    )
}

fn is_not_found(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

fn remote_log_candidates(socket: &str, home: &str, separator: char) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(parent) = parent_dir(socket, separator) {
        candidates.push(join_remote(&parent, "lyrel.log", separator));
    }
    let home = trim_trailing_sep(home, separator);
    if !home.is_empty() {
        let default_log = if separator == '\\' {
            format!("{home}\\AppData\\Roaming\\lyrel\\lyrel.log")
        } else {
            format!("{home}/.config/lyrel/lyrel.log")
        };
        if !candidates.iter().any(|existing| existing == &default_log) {
            candidates.push(default_log);
        }
    }
    candidates
}

fn parent_dir(path: &str, separator: char) -> Option<String> {
    let trimmed = trim_trailing_sep(path, separator);
    let idx = if separator == '\\' {
        trimmed.rfind(['\\', '/'])?
    } else {
        trimmed.rfind('/')?
    };
    if idx == 0 {
        return None;
    }
    Some(trimmed[..idx].to_string())
}

fn trim_trailing_sep(path: &str, separator: char) -> &str {
    if separator == '\\' {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    }
}

fn join_remote(dir: &str, leaf: &str, separator: char) -> String {
    let dir = trim_trailing_sep(dir, separator);
    format!("{dir}{separator}{leaf}")
}

pub(super) fn machine(cmd: MachineCmd, backend: &mut dyn Backend) -> Result<Outcome> {
    match cmd {
        MachineCmd::Ls => machine_ls(backend),
        MachineCmd::Connect { profile } => machine_connect(profile, backend),
        MachineCmd::Disconnect { machine } => machine_disconnect(machine, backend),
    }
}

fn machine_connect(profile: String, backend: &mut dyn Backend) -> Result<Outcome> {
    let hello = backend.hello()?;
    if !hello.has_feature(feature::MACHINE_LINK) {
        bail!(
            "the server does not support `machine connect` (missing capability `{}`)",
            feature::MACHINE_LINK
        );
    }
    let route = match backend.control(ControlRequest::MachineConnect { profile })? {
        ReplyOk::Route(route) => route,
        other => bail!("the server answered MachineConnect with {other:?}"),
    };
    report(
        format!("connected {}\n", route.key),
        json!({
            "key": route.key,
            "kind": route.kind,
            "connected": route.connected,
        }),
    )
}

fn machine_disconnect(machine: String, backend: &mut dyn Backend) -> Result<Outcome> {
    let hello = backend.hello()?;
    if !hello.has_feature(feature::MACHINE_LINK) {
        bail!(
            "the server does not support `machine disconnect` (missing capability `{}`)",
            feature::MACHINE_LINK
        );
    }
    let route = match backend.control(ControlRequest::MachineDisconnect { machine })? {
        ReplyOk::Route(route) => route,
        other => bail!("the server answered MachineDisconnect with {other:?}"),
    };
    report(
        format!("disconnected {}\n", route.key),
        json!({
            "key": route.key,
            "kind": route.kind,
            "connected": route.connected,
        }),
    )
}

fn local_server(
    machine: Option<&str>,
    verb: &str,
    act: impl FnOnce() -> Result<Outcome>,
) -> Result<Outcome> {
    if let Some(machine) = machine {
        bail!(
            "`lyrel server {verb}` manages only the server on THIS machine — with -m {machine} \
             it would still have acted on the LOCAL server, so it was refused; a remote \
             machine's server lifecycle is handled by the install/reconnect flows, not the CLI"
        );
    }
    act()
}

pub(super) fn events(json_mode: bool, backend: &mut dyn Backend) -> Result<Outcome> {
    backend.events(&mut |event| {
        if json_mode {
            crate::stdio::line(&serde_json::to_string(&event)?);
        } else {
            crate::stdio::line(&event_line(&event));
        }
        Ok(())
    })?;
    report("", Value::Null)
}

fn event_line(event: &ControlEvent) -> String {
    match event {
        ControlEvent::PaneExited { pane_id, code } => match code {
            Some(code) => format!("pane %{pane_id} exited with code {code}"),
            None => format!("pane %{pane_id} exited"),
        },
        ControlEvent::AgentStatus { pane_id, json } => {
            format!("pane %{pane_id} agent status: {json}")
        }
        ControlEvent::Preempted { workspace, by } => {
            format!("workspace {workspace} taken over by {by}")
        }
        ControlEvent::Layout { workspace, delta } => {
            format!("workspace {workspace} layout: {delta:?}")
        }
        ControlEvent::LayoutResync => "layout resync".to_string(),
        other => format!("{other:?}"),
    }
}

pub(super) fn status(backend: &mut dyn Backend) -> Result<Outcome> {
    match backend.control(ControlRequest::Status)? {
        ReplyOk::Status(status) => report(
            output::status_lines(&status),
            serde_json::to_value(&status)?,
        ),
        other => bail!("the server answered Status with {other:?}"),
    }
}

fn machine_ls(backend: &mut dyn Backend) -> Result<Outcome> {
    match backend.control(ControlRequest::Routes)? {
        ReplyOk::Routes(routes) => report(
            output::routes_table(&routes),
            json!({ "machines": serde_json::to_value(&routes)? }),
        ),
        other => bail!("the server answered Routes with {other:?}"),
    }
}

#[cfg(test)]
mod tests;

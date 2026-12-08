//! Local `lyrel-runtime` lifecycle management (`lyrel runtime start|stop|restart|logs`).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use lyrel_client::PushClient;
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use serde_json::json;

use crate::commands::{Outcome, Report};
use crate::runtime_client;

const LOG_TAIL_LINES: usize = 40;

fn report(human: impl Into<String>, json: serde_json::Value) -> Result<Outcome> {
    Ok(Outcome::Report(Report {
        human: human.into(),
        json,
    }))
}

pub fn start(runtime_dir: Option<&Path>, config_dir: Option<&str>) -> Result<Outcome> {
    let dir = runtime_client::default_runtime_dir(runtime_dir, config_dir)?;
    if let Ok(mut client) = PushClient::connect(&dir) {
        let status = client.runtime_status()?;
        return report(
            format!(
                "Lyrel runtime already running (pid {}, state {})",
                status.pid, status.state_dir
            ),
            json!({
                "started": false,
                "already_running": true,
                "pid": status.pid,
                "state_dir": status.state_dir,
            }),
        );
    }

    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating runtime state dir {}", dir.display()))?;
    let bin = runtime_client::find_local_runtime_binary()?;
    let mut cmd = Command::new(&bin);
    cmd.arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    let child = cmd
        .spawn()
        .with_context(|| format!("spawning {}", bin.display()))?;
    let spawned_pid = child.id();

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(mut client) = PushClient::connect(&dir)
            && let Ok(status) = client.runtime_status()
        {
            return report(
                format!(
                    "started Lyrel runtime (pid {}, state {})",
                    status.pid, status.state_dir
                ),
                json!({
                    "started": true,
                    "already_running": false,
                    "pid": status.pid,
                    "state_dir": status.state_dir,
                }),
            );
        }
        if Instant::now() >= deadline {
            bail!(
                "Lyrel runtime (pid {spawned_pid}) did not publish its endpoint at {} in time",
                dir.display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn stop(runtime_dir: Option<&Path>, config_dir: Option<&str>) -> Result<Outcome> {
    let dir = runtime_client::default_runtime_dir(runtime_dir, config_dir)?;
    let Ok(mut client) = PushClient::connect(&dir) else {
        return report(
            "Lyrel runtime is not running",
            json!({
                "stopped": false,
                "was_running": false,
                "state_dir": dir.to_string_lossy(),
            }),
        );
    };
    let pid = client.runtime_status().ok().map(|s| s.pid);
    match client.request(ClientRequest::Shutdown)? {
        ClientResponse::Done => {}
        ClientResponse::Error { code, message } => bail!("{code}: {message}"),
        other => bail!("unexpected Shutdown response: {other:?}"),
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while PushClient::connect(&dir).is_ok() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    report(
        format!(
            "stopped Lyrel runtime{}",
            pid.map(|p| format!(" (pid {p})")).unwrap_or_default()
        ),
        json!({
            "stopped": true,
            "was_running": true,
            "pid": pid,
            "state_dir": dir.to_string_lossy(),
        }),
    )
}

pub fn restart(
    runtime_dir: Option<&Path>,
    config_dir: Option<&str>,
    hard: bool,
) -> Result<Outcome> {
    let _ = stop(runtime_dir, config_dir)?;
    let started = start(runtime_dir, config_dir)?;
    match started {
        Outcome::Report(mut r) => {
            if let Some(obj) = r.json.as_object_mut() {
                obj.insert("restarted".into(), json!(true));
                obj.insert("hard".into(), json!(hard));
            }
            Ok(Outcome::Report(r))
        }
        other => Ok(other),
    }
}

pub fn logs(runtime_dir: Option<&Path>, config_dir: Option<&str>) -> Result<Outcome> {
    let mut candidates = Vec::new();
    if let Some(dir) = runtime_client::resolve_runtime_dir(runtime_dir, config_dir) {
        candidates.push(dir.join("runtime.log"));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("lyrel.log"));
        }
    }
    if let Some(cfg) = config_dir {
        candidates.push(Path::new(cfg).join("lyrel.log"));
    } else if let Some(cfg) = lyrel_foundation::core::config::config_dir_path() {
        candidates.push(cfg.join("lyrel.log"));
    }

    for path in &candidates {
        if let Ok(contents) = std::fs::read_to_string(path) {
            let mut lines: Vec<String> = contents
                .lines()
                .rev()
                .take(LOG_TAIL_LINES)
                .map(str::to_string)
                .collect();
            lines.reverse();
            let mut human = format!("{}\n", path.display());
            for line in &lines {
                human.push_str(line);
                human.push('\n');
            }
            return report(
                human,
                json!({
                    "path": path.to_string_lossy(),
                    "lines": lines,
                }),
            );
        }
    }
    let primary = candidates
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "lyrel.log".into());
    report(
        format!("{primary}\nno log file yet"),
        json!({
            "path": primary,
            "lines": Vec::<String>::new(),
        }),
    )
}

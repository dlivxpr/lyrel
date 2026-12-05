use anyhow::{Result, bail};
use lyrel_protocol::client::legacy::LegacyEndpoint;
use lyrel_protocol::client::{DaemonMsg, WinSize};
use lyrel_protocol::daemon::protocol::ClientMsg;
use serde_json::json;

use super::{Outcome, report};
use crate::backend::CaptureSegment;
use crate::cli::{LegacyArgs, LegacyCmd};

const OBSERVER_SIZE: WinSize = WinSize {
    cols: 80,
    rows: 24,
    cell_w: 0,
    cell_h: 0,
};

pub(super) fn execute(args: LegacyArgs, machine: Option<&str>) -> Result<Outcome> {
    if machine.is_some() {
        bail!("legacy sessions are discovered on this machine");
    }
    let source = match args.legacy_dir {
        Some(dir) => LegacyEndpoint::at(dir)?,
        None => LegacyEndpoint::discover()?,
    };
    if let Some(next) = lyrel_protocol::core::config::config_dir_path() {
        source.backup_workspace(&next)?;
    }
    let daemon = source.connect()?;
    let pane_version = daemon.version().protocol;
    let control_version = daemon.control_version();
    match args.command {
        LegacyCmd::List => {
            let panes = daemon.panes()?;
            let mut display =
                format!("Legacy sessions (Pane {pane_version}, Control {control_version})\n");
            if panes.is_empty() {
                display.push_str("No surviving terminals.\n");
            }
            for pane in &panes {
                use std::fmt::Write as _;
                writeln!(display, "%{}  {}", pane.pane_id, pane.title.escape_debug())?;
            }
            report(
                display,
                json!({ "pane_version": pane_version, "control_version": control_version, "panes": panes }),
            )
        }
        LegacyCmd::Open { pane } => {
            let mut size = OBSERVER_SIZE;
            let mut stream = daemon.observe(pane, size)?;
            let mut segments = Vec::new();
            let range = loop {
                match DaemonMsg::read(&mut stream)? {
                    DaemonMsg::Size(next) => size = next,
                    DaemonMsg::Snapshot(bytes) => segments.push(CaptureSegment { size, bytes }),
                    DaemonMsg::ViewportCheckpoint(checkpoint) => {
                        segments.extend(checkpoint.segments.into_iter().map(|seg| {
                            CaptureSegment {
                                size: seg.size,
                                bytes: seg.bytes,
                            }
                        }));
                        break checkpoint.oldest_seq..checkpoint.checkpoint_seq;
                    }
                    DaemonMsg::ControlRole {
                        controlling: false, ..
                    } => (),
                    DaemonMsg::Error(message) => bail!("legacy terminal %{pane}: {message}"),
                    _ if !segments.is_empty() => {
                        break 0..segments.iter().map(|seg| seg.bytes.len() as u64).sum();
                    }
                    DaemonMsg::Exited { .. } => bail!("legacy terminal %{pane} has ended"),
                    _ => (),
                }
            };
            let text = crate::screen::render(&segments);
            let indexing = if daemon.has_in_place_takeover() {
                "sequence"
            } else {
                "relative"
            };
            report(
                format!(
                    "Legacy replay (observer, {indexing} bytes {}..{})\n{text}",
                    range.start, range.end
                ),
                json!({ "pane": pane, "pane_version": pane_version, "control_version": control_version,
                    "role": "observer", "retained": { "indexing": indexing, "start": range.start, "end": range.end }, "text": text }),
            )
        }
        LegacyCmd::TakeControl { pane, line } => {
            if line.is_empty() || line.chars().any(char::is_control) {
                bail!("enter one nonempty line of text");
            }
            let mut observer = daemon.observe(pane, OBSERVER_SIZE)?;
            loop {
                match DaemonMsg::read(&mut observer)? {
                    DaemonMsg::Size(_) | DaemonMsg::ViewportCheckpoint(_) => break,
                    DaemonMsg::Error(message) => bail!("legacy terminal %{pane}: {message}"),
                    DaemonMsg::Exited { .. } => bail!("legacy terminal %{pane} has ended"),
                    _ => (),
                }
            }
            let mut owner = if daemon.has_in_place_takeover() {
                ClientMsg::TakeControl {
                    allow_remote_clipboard_write: false,
                }
                .encode(&mut observer)?;
                observer
            } else {
                daemon.take_control(pane, OBSERVER_SIZE)?
            };
            loop {
                match DaemonMsg::read(&mut owner)? {
                    DaemonMsg::ControlRole {
                        controlling: true, ..
                    } => break,
                    DaemonMsg::Size(_) if !daemon.has_in_place_takeover() => break,
                    DaemonMsg::Error(message) => bail!("legacy terminal %{pane}: {message}"),
                    DaemonMsg::Exited { .. } => bail!("legacy terminal %{pane} has ended"),
                    _ => (),
                }
            }
            let mut bytes = line.into_bytes();
            bytes.push(b'\r');
            ClientMsg::Input(bytes).encode(&mut owner)?;
            ClientMsg::Detach.encode(&mut owner)?;
            report(
                format!("Submitted input to legacy terminal %{pane}"),
                json!({ "pane": pane }),
            )
        }
    }
}

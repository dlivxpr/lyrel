//! Next `lyrel-runtime` v3 connection & helper layer for `lyrel-cli`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lyrel_client::PushClient;
use lyrel_wire::push::{HISTORY_BYTES, HISTORY_ROWS, HistoryItem, HistoryRequest};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, ManagedSsh, Row, Size, Terminal};
use lyrel_wire::workspace::{Block, BlockId};
use uuid::Uuid;

const PUSH_ENDPOINT_FILE: &str = "terminal-runtime-v2.json";

/// Resolves a Next runtime state directory when explicitly requested or when a
/// live Next v3 runtime endpoint is present.
pub(crate) fn resolve_runtime_dir(
    explicit: Option<&Path>,
    config_dir: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_path_buf());
    }
    if let Some(env_dir) = std::env::var_os("LYREL_NEXT_STATE_DIR")
        && !env_dir.is_empty()
    {
        return Some(PathBuf::from(env_dir));
    }
    if let Some(cfg) = config_dir {
        let base = PathBuf::from(cfg);
        for candidate in [base.join("next"), base.join("next-terminal"), base.clone()] {
            if candidate.join(PUSH_ENDPOINT_FILE).exists() {
                return Some(candidate);
            }
        }
        return None;
    }
    if cfg!(test) {
        return None;
    }
    if let Some(base) = lyrel_protocol::core::config::config_dir_path() {
        for candidate in [base.join("next"), base.join("next-terminal"), base.clone()] {
            if candidate.join(PUSH_ENDPOINT_FILE).exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Connects to a managed SSH Next runtime when `$LYREL_NEXT_SSH_SPEC` is set.
fn connect_managed_ssh_from_env() -> Result<Option<PushClient>> {
    let Some(raw) = std::env::var_os("LYREL_NEXT_SSH_SPEC") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let raw_str = raw.to_string_lossy();
    let json_text = if Path::new(raw_str.as_ref()).is_file() {
        std::fs::read_to_string(raw_str.as_ref())
            .with_context(|| format!("reading LYREL_NEXT_SSH_SPEC file {raw_str}"))?
    } else {
        raw_str.into_owned()
    };
    let spec: ManagedSsh =
        serde_json::from_str(&json_text).context("parsing LYREL_NEXT_SSH_SPEC JSON")?;
    let runtime_bin = find_local_runtime_binary()?;
    let client = PushClient::prefer_managed_bootstrap(&runtime_bin, &spec, None)?
        .context("managed remote runtime did not advertise a v3 push endpoint")?;
    Ok(Some(client))
}

fn find_local_runtime_binary() -> Result<PathBuf> {
    if let Some(bin) = std::env::var_os("LYREL_RUNTIME_BIN")
        && !bin.is_empty()
    {
        return Ok(PathBuf::from(bin));
    }
    let exe = std::env::current_exe().context("locating current lyrel binary")?;
    if let Some(install_dir) = exe.parent()
        && let Some(packaged) = lyrel_foundation::next_helpers::resolve_runtime(
            install_dir,
            Some(env!("CARGO_PKG_VERSION")),
        )
    {
        return Ok(packaged);
    }
    let sibling = exe.with_file_name(format!("lyrel-runtime{}", std::env::consts::EXE_SUFFIX));
    if sibling.exists() {
        return Ok(sibling);
    }
    Ok(PathBuf::from(format!(
        "lyrel-runtime{}",
        std::env::consts::EXE_SUFFIX
    )))
}

/// Connects to a Next v3 runtime, failing if none can be located.
pub(crate) fn connect_required(
    explicit: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<PushClient> {
    if machine.is_some()
        && let Some(client) = connect_managed_ssh_from_env()?
    {
        return Ok(client);
    }
    if let Some(dir) = resolve_runtime_dir(explicit, config_dir) {
        return PushClient::connect(&dir)
            .with_context(|| format!("connecting to Next runtime at {}", dir.display()));
    }
    if let Some(base) = lyrel_protocol::core::config::config_dir_path() {
        let dir = base.join("next");
        return PushClient::connect(&dir)
            .with_context(|| format!("connecting to Next runtime at {}", dir.display()));
    }
    bail!(
        "unable to locate Next runtime state directory; pass --runtime-dir or set LYREL_NEXT_STATE_DIR"
    )
}

/// Connects to a Next v3 runtime when active, or returns `Ok(None)` so legacy-only
/// environments (and legacy `-m <machine>` workflows) continue with zero regression.
pub(crate) fn maybe_connect(
    explicit: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Option<PushClient>> {
    if machine.is_some() {
        return connect_managed_ssh_from_env();
    }
    if let Some(dir) = explicit {
        let client = PushClient::connect(dir)
            .with_context(|| format!("connecting to Next runtime at {}", dir.display()))?;
        return Ok(Some(client));
    }
    if let Some(env_dir) = std::env::var_os("LYREL_NEXT_STATE_DIR")
        && !env_dir.is_empty()
    {
        let dir = PathBuf::from(env_dir);
        let client = PushClient::connect(&dir)
            .with_context(|| format!("connecting to Next runtime at {}", dir.display()))?;
        return Ok(Some(client));
    }
    if let Some(dir) = resolve_runtime_dir(None, config_dir) {
        return Ok(Some(PushClient::connect(&dir).with_context(|| {
            format!("connecting to Next runtime at {}", dir.display())
        })?));
    }
    Ok(None)
}

/// Parses a `BlockId` from an explicit CLI argument or `$LYREL_BLOCK_ID`.
pub(crate) fn resolve_block_id(explicit: Option<&str>) -> Result<BlockId> {
    if let Some(raw) = explicit {
        return Uuid::parse_str(raw.trim()).with_context(|| format!("invalid Block UUID '{raw}'"));
    }
    if let Ok(env_id) = std::env::var("LYREL_BLOCK_ID")
        && !env_id.trim().is_empty()
    {
        return Uuid::parse_str(env_id.trim())
            .with_context(|| format!("invalid $LYREL_BLOCK_ID '{env_id}'"));
    }
    bail!("missing target Block UUID; pass <BLOCK_ID> or set $LYREL_BLOCK_ID")
}

/// Parses `<id>:<generation>` into a `Terminal`.
pub(crate) fn parse_terminal_spec(raw: &str) -> Result<Terminal> {
    let (id_str, gen_str) = raw
        .split_once(':')
        .with_context(|| format!("expected <terminal_id>:<generation>, got '{raw}'"))?;
    Ok(Terminal {
        id: Uuid::parse_str(id_str.trim())
            .with_context(|| format!("invalid terminal id '{id_str}'"))?,
        generation: Uuid::parse_str(gen_str.trim())
            .with_context(|| format!("invalid terminal generation '{gen_str}'"))?,
    })
}

/// Resolves a target string (`<id>:<gen>`, `<block_uuid>`, or `<terminal_uuid>`) to a live `Terminal`.
pub(crate) fn resolve_terminal(client: &mut PushClient, target: &str) -> Result<Terminal> {
    if let Ok(term) = parse_terminal_spec(target) {
        return Ok(term);
    }
    let uuid = Uuid::parse_str(target.trim())
        .with_context(|| format!("invalid Block or Terminal UUID '{target}'"))?;

    // 1. Check all workspace snapshots for a Terminal Block with matching BlockId.
    if let Ok(workspaces) = client.list_workspaces() {
        for ws in workspaces {
            if let Ok(layout) = client.workspace_snapshot(ws.workspace_id)
                && let Some(Block::Terminal { terminal }) = layout.blocks.get(&uuid)
            {
                return Ok(*terminal);
            }
        }
    }

    // 2. Fallback: match directly against active terminals by Terminal.id.
    if let ClientResponse::Listed(terminals) = client.request(ClientRequest::List)?
        && let Some(term) = terminals.into_iter().find(|t| t.id == uuid)
    {
        return Ok(term);
    }

    bail!("no Next terminal found for Block or Terminal ID '{target}'")
}

/// Renders a slice of wire `Row`s into plain UTF-8 lines.
pub(crate) fn render_rows_plain(rows: &[Row]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for row in rows {
        let mut line = String::new();
        for run in &row.runs {
            let col = usize::from(run.column);
            while line.chars().count() < col {
                line.push(' ');
            }
            for cell in &run.cells {
                if cell.is_empty() {
                    continue;
                }
                line.push_str(cell);
            }
        }
        let trimmed = line.trim_end().to_owned();
        if row.wrapped
            && let Some(prev) = lines.last_mut()
        {
            prev.push_str(&trimmed);
        } else {
            lines.push(trimmed);
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

/// Attaches to a Next terminal as a read-only observer and captures its viewport
/// (and optionally scrollback history) as plain text.
pub(crate) fn capture_terminal_text(
    client: &mut PushClient,
    terminal: Terminal,
    scrollback: bool,
) -> Result<String> {
    let viewport = Size {
        cols: 120,
        rows: 40,
    };
    let _ = client.attach(terminal, viewport, None)?;
    // Wait for the initial Display frame pushed right after `Control::Attached`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        match client.next(std::time::Duration::from_millis(100))? {
            Some(lyrel_client::PushNotice::Display { .. }) => {
                if let Some(rev) = client.screen().map(|s| s.rev) {
                    let _ = client.acknowledge_painted(rev);
                }
                break;
            }
            Some(_) => continue,
            None => continue,
        }
    }
    let mut text = String::new();
    if scrollback {
        let mut history_lines = Vec::new();
        let mut before = None;
        for _ in 0..32 {
            let page = client.history_page(HistoryRequest {
                terminal,
                before,
                rows: HISTORY_ROWS,
                bytes: HISTORY_BYTES,
            })?;
            let mut chunk = Vec::new();
            for item in page.items {
                if let HistoryItem::Row(row) = item {
                    let wire_row = Row {
                        index: 0,
                        anchor: row.start.anchor,
                        wrapped: row.wrapped,
                        runs: row.runs,
                    };
                    chunk.push(wire_row);
                }
            }
            if !chunk.is_empty() {
                history_lines.push(render_rows_plain(&chunk));
            }
            match page.next {
                Some(next) => before = Some(next),
                None => break,
            }
        }
        history_lines.reverse();
        for part in history_lines {
            text.push_str(&part);
        }
    }
    text.push_str(&render_rows_plain(client.rows()));
    Ok(text)
}

/// Splits a runtime error string `"ErrorCode: message"` into `(code, message)`.
pub(crate) fn split_runtime_error(err: &anyhow::Error) -> (String, String) {
    let full = format!("{err:#}");
    if let Some((code, msg)) = full.split_once(": ")
        && !code.is_empty()
        && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return (code.to_owned(), msg.to_owned());
    }
    ("RuntimeError".to_owned(), full)
}

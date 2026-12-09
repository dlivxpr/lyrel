//! Lyrel runtime v4 connection, remote `-m` targeting, and helper layer for `lyrel-cli`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use lyrel_client::{PUSH_ENDPOINT as PUSH_ENDPOINT_FILE, PushClient};
use lyrel_foundation::host::local::LocalHost;
use lyrel_foundation::host::{HostId, SharedHost};
use lyrel_foundation::runtime_helpers::{
    ENV_RUNTIME_DISK_HISTORY, ENV_RUNTIME_MACHINE_DIR_PREFIX, ENV_RUNTIME_SSH_SPEC,
    ENV_RUNTIME_STATE_DIR, runtime_state_dir_for_config,
};
use lyrel_host::RemoteHost;
use lyrel_wire::push::{HISTORY_BYTES, HISTORY_ROWS, HistoryItem, HistoryRequest};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, ManagedSsh, Row, Size, SshHost, Terminal,
};
use lyrel_wire::workspace::{Block, BlockId, WorkspaceId};
use uuid::Uuid;

/// Resolves a Lyrel runtime state directory when explicitly requested or when a
/// live runtime endpoint is present.
pub(crate) fn resolve_runtime_dir(
    explicit: Option<&Path>,
    config_dir: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_path_buf());
    }
    if let Some(env_dir) = std::env::var_os(ENV_RUNTIME_STATE_DIR)
        && !env_dir.is_empty()
    {
        return Some(PathBuf::from(env_dir));
    }
    if let Some(cfg) = config_dir {
        let dir = runtime_state_dir_for_config(Path::new(cfg));
        if dir.join(PUSH_ENDPOINT_FILE).exists() {
            return Some(dir);
        }
        return None;
    }
    if cfg!(test) {
        return None;
    }
    if let Some(base) = lyrel_foundation::core::config::config_dir_path() {
        let dir = runtime_state_dir_for_config(&base);
        if dir.join(PUSH_ENDPOINT_FILE).exists() {
            return Some(dir);
        }
    }
    None
}

/// Returns the target Lyrel runtime state directory, even if no endpoint exists yet
/// (used by `lyrel runtime start`).
pub(crate) fn default_runtime_dir(
    explicit: Option<&Path>,
    config_dir: Option<&str>,
) -> Result<PathBuf> {
    if let Some(dir) = resolve_runtime_dir(explicit, config_dir) {
        return Ok(dir);
    }
    if let Some(cfg) = config_dir {
        return Ok(runtime_state_dir_for_config(Path::new(cfg)));
    }
    if let Some(base) = lyrel_foundation::core::config::config_dir_path() {
        return Ok(runtime_state_dir_for_config(&base));
    }
    bail!(
        "unable to locate Lyrel runtime state directory; pass --runtime-dir or set {ENV_RUNTIME_STATE_DIR}"
    )
}

pub(crate) fn machine_env_override_dir(machine: &str) -> Option<PathBuf> {
    let key = format!(
        "{ENV_RUNTIME_MACHINE_DIR_PREFIX}{}",
        machine
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            })
            .collect::<String>()
    );
    std::env::var_os(&key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Connects to a managed SSH Lyrel runtime when `$LYREL_RUNTIME_SSH_SPEC` is set.
fn connect_managed_ssh_from_env() -> Result<Option<PushClient>> {
    let Some(raw) = std::env::var_os(ENV_RUNTIME_SSH_SPEC) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let raw_str = raw.to_string_lossy();
    let json_text = if Path::new(raw_str.as_ref()).is_file() {
        std::fs::read_to_string(raw_str.as_ref())
            .with_context(|| format!("reading {ENV_RUNTIME_SSH_SPEC} file {raw_str}"))?
    } else {
        raw_str.into_owned()
    };
    let spec: ManagedSsh = serde_json::from_str(&json_text)
        .with_context(|| format!("parsing {ENV_RUNTIME_SSH_SPEC} JSON"))?;
    let runtime_bin = find_local_runtime_binary()?;
    let client = PushClient::prefer_managed_bootstrap(&runtime_bin, &spec, None)?
        .context("managed remote runtime did not advertise a Lyrel runtime push endpoint")?;
    Ok(Some(client))
}

/// Connects to a named remote machine via `$LYREL_RUNTIME_MACHINE_DIR_<NAME>`,
/// `$LYREL_RUNTIME_SSH_SPEC`, or saved SSH profiles (`lyrel_foundation::core::ssh_profile`).
fn connect_machine(machine: &str) -> Result<PushClient> {
    if let Some(dir) = machine_env_override_dir(machine) {
        return PushClient::connect(&dir).with_context(|| {
            format!(
                "connecting to Lyrel runtime for machine '{machine}' at {}",
                dir.display()
            )
        });
    }
    if let Some(client) = connect_managed_ssh_from_env()? {
        return Ok(client);
    }
    let profiles = lyrel_foundation::core::config::Config::load().ssh_profiles;
    if let Some(profile) = profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(machine) || p.host.eq_ignore_ascii_case(machine))
    {
        let identity = profile
            .expanded_identity_files()
            .into_iter()
            .next()
            .map(PathBuf::from)
            .unwrap_or_default();
        let known_hosts = lyrel_foundation::core::config::config_dir_path()
            .map(|d| d.join("known_hosts"))
            .unwrap_or_default();
        let spec = ManagedSsh {
            host: SshHost {
                host: profile.host.clone(),
                port: profile.port,
                user: lyrel_foundation::core::ssh_profile::login_user(&profile.user),
                identity,
                known_hosts,
                passphrase: None,
                password: None,
            },
            runtime: String::new(),
            state: String::new(),
        };
        let runtime_bin = find_local_runtime_binary()?;
        let client = PushClient::prefer_managed_bootstrap(&runtime_bin, &spec, None)?
            .with_context(|| {
                format!(
                    "managed remote runtime on '{machine}' did not advertise a Next push endpoint"
                )
            })?;
        return Ok(client);
    }
    bail!("unknown machine '{machine}' — configure an SSH profile or set {ENV_RUNTIME_SSH_SPEC}")
}

pub(crate) fn find_local_runtime_binary() -> Result<PathBuf> {
    if let Some(bin) = std::env::var_os("LYREL_RUNTIME_BIN")
        && !bin.is_empty()
    {
        return Ok(PathBuf::from(bin));
    }
    let exe = std::env::current_exe().context("locating current lyrel binary")?;
    if let Some(install_dir) = exe.parent()
        && let Some(packaged) = lyrel_foundation::runtime_helpers::resolve_runtime(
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

/// Connects to a Next v4 runtime, failing if none can be located.
pub(crate) fn connect_required(
    explicit: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<PushClient> {
    if let Some(machine) = machine {
        return connect_machine(machine);
    }
    let dir = default_runtime_dir(explicit, config_dir)?;
    PushClient::connect(&dir)
        .with_context(|| format!("connecting to Lyrel runtime at {}", dir.display()))
}

/// Connects to a Next v4 runtime when active, or returns `Ok(None)` if no local endpoint exists.
pub(crate) fn maybe_connect(
    explicit: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Option<PushClient>> {
    if let Some(machine) = machine {
        return connect_machine(machine).map(Some);
    }
    if let Some(dir) = resolve_runtime_dir(explicit, config_dir) {
        if !dir.join(PUSH_ENDPOINT_FILE).exists() {
            return Ok(None);
        }
        return Ok(Some(PushClient::connect(&dir).with_context(|| {
            format!("connecting to Lyrel runtime at {}", dir.display())
        })?));
    }
    Ok(None)
}

/// Returns a `Host` implementation for `machine` (`None` = local `LocalHost`,
/// `Some(name)` = `RemoteHost` over `Command::Host` + 16 KiB `BULK`).
pub(crate) fn host_for_machine(
    explicit_runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<SharedHost> {
    match machine {
        None => Ok(LocalHost::new()),
        Some(name) => {
            let client = connect_required(explicit_runtime_dir, Some(name), config_dir)?;
            let id = HostId::from_connection_key(name);
            let host = RemoteHost::from_push_client(id, client)
                .with_context(|| format!("initializing Next RPC host for '{name}'"))?;
            Ok(Arc::new(host))
        }
    }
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

/// Resolves a `WorkspaceId` from an explicit UUID, `$LYREL_WS`, or the sole active workspace.
pub(crate) fn resolve_workspace_id(
    client: &mut PushClient,
    explicit: Option<&str>,
    env_ws: Option<&str>,
) -> Result<WorkspaceId> {
    let raw = explicit.or(env_ws);
    if let Some(s) = raw {
        if let Ok(id) = Uuid::parse_str(s.trim()) {
            return Ok(id);
        }
        // Fallback: match by prefix of workspace UUID.
        let list = client.list_workspaces()?;
        let matches: Vec<_> = list
            .iter()
            .filter(|w| w.workspace_id.to_string().starts_with(s.trim()))
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0].workspace_id);
        }
        bail!("workspace '{s}' not found (pass a workspace UUID from `lyrel ws ls`)");
    }
    let list = client.list_workspaces()?;
    match list.as_slice() {
        [only] => Ok(only.workspace_id),
        [] => bail!("no workspaces found — create one with `lyrel ws new`"),
        _ => bail!("multiple workspaces exist — pass a workspace UUID or set $LYREL_WS"),
    }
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

    if let Ok(workspaces) = client.list_workspaces() {
        for ws in workspaces {
            if let Ok(layout) = client.workspace_snapshot(ws.workspace_id)
                && let Some(Block::Terminal { terminal }) = layout.blocks.get(&uuid)
            {
                return Ok(*terminal);
            }
        }
    }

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

/// Builds the terminal open request honoring the user's `disk_history`
/// privacy setting (default `true` -> `OpenWithDiskHistory`, enabling
/// encrypted cold history and hibernation; `false` -> memory-only `Open`).
pub(crate) fn open_terminal_request(
    launch: Launch,
    override_disk_history: Option<bool>,
) -> ClientRequest {
    let enabled = override_disk_history.unwrap_or_else(|| {
        if let Ok(val) = std::env::var(ENV_RUNTIME_DISK_HISTORY) {
            return !matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off"
            );
        }
        lyrel_foundation::core::config::Config::load().disk_history
    });
    if enabled {
        ClientRequest::OpenWithDiskHistory(launch)
    } else {
        ClientRequest::Open(launch)
    }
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

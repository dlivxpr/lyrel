//! `clap` command tree covering global flags, `daemon`, `agent` (+11 aliases), `workspace`,
//! hidden COMPAT `worktree`, `project`, `terminal`, `script`, `clone`, 5 daemon shortcuts, and `onboard`.

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

use crate::commands::access_auth::{AccessCommand, AuthCommand, PermitCommand};
use crate::commands::host_hub::{HostCommand, HubCommand};
use crate::commands::plugin::PluginCommand;
use crate::commands::provider_usage::{ProviderCommand, UsageCommand};
use crate::commands::schedule_heartbeat::{HeartbeatCommand, ScheduleCommand};
use crate::commands::speech::SpeechCommand;
use crate::output::OutputFormat;

/// Top-level `lyrel` CLI parser.
#[derive(Debug, Parser)]
#[command(
    name = "lyrel",
    version,
    disable_version_flag = true,
    about = "Lyrel ADE unified multi-role CLI and daemon binary"
)]
pub struct Cli {
    /// Output format: table, json, yaml (default: "table").
    #[arg(short = 'o', long = "format", global = true, value_enum)]
    pub format: Option<OutputFormat>,

    /// Output in JSON format (alias for --format json).
    #[arg(long, global = true)]
    pub json: bool,

    /// Minimal output (IDs only).
    #[arg(short = 'q', long = "quiet", global = true)]
    pub quiet: bool,

    /// Omit table headers.
    #[arg(long = "no-headers", global = true)]
    pub no_headers: bool,

    /// Disable colored output.
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    /// Target daemon host (duplicate or conflicting values fail with `TARGET_AMBIGUOUS`).
    #[arg(long, global = true, action = ArgAction::Append)]
    pub host: Vec<String>,

    /// Override `$LYREL_HOME` (default: `~/.lyrel`).
    #[arg(long, global = true)]
    pub home: Option<PathBuf>,

    /// Print version information and exit.
    #[arg(short = 'v', long = "version", action = ArgAction::Version)]
    pub version: Option<bool>,

    /// Request relay setup when running default `onboard`.
    #[arg(long, conflicts_with = "no_relay")]
    pub relay: bool,

    /// Skip relay setup when running default `onboard`.
    #[arg(long, conflicts_with = "relay")]
    pub no_relay: bool,

    /// Subcommand (defaults to `onboard` when omitted).
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Top-level commands supported by the `lyrel` CLI.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Manage the Lyrel daemon supervisor, configuration, pairing, and host password.
    Daemon {
        /// Daemon subcommand.
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Manage agent sessions (16 subcommands).
    Agent {
        /// Agent subcommand.
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Manage workspaces and worktrees.
    Workspace {
        /// Workspace subcommand.
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Deprecated alias for `workspace`.
    // COMPAT(worktreeCli): remove after 2027-01-17
    #[command(hide = true)]
    Worktree {
        /// Worktree subcommand mapped directly to `workspace`.
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Manage projects registered with the daemon.
    Project {
        /// Project subcommand.
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Manage daemon terminals.
    Terminal {
        /// Terminal subcommand.
        #[command(subcommand)]
        command: TerminalCommand,
    },
    /// Manage workspace scripts and services.
    Script {
        /// Script subcommand.
        #[command(subcommand)]
        command: ScriptCommand,
    },
    /// Clone a Git repository (shell-free) and register it as a workspace.
    Clone(CloneArgs),
    // ── 11 top-level agent shortcut aliases ──
    /// List agent sessions (alias for `agent ls`).
    #[command(alias = "list")]
    Ls(AgentLsArgs),
    /// Create and optionally prompt an agent session (alias for `agent run`).
    Run(AgentRunArgs),
    /// Import an existing provider session (alias for `agent import`).
    Import(AgentImportArgs),
    /// Attach to an agent session timeline (alias for `agent attach`).
    Attach(AgentAttachArgs),
    /// Print agent session timeline entries (alias for `agent logs`).
    Logs(AgentLogsArgs),
    /// Stop/interrupt an active agent turn (alias for `agent stop`).
    Stop(AgentStopArgs),
    /// Delete an agent session permanently (alias for `agent delete`).
    Delete(AgentDeleteArgs),
    /// Send a message to an agent session (alias for `agent send`).
    Send(AgentSendArgs),
    /// Inspect an agent session record (alias for `agent inspect`).
    Inspect(AgentInspectArgs),
    /// Wait for an agent session to settle (alias for `agent wait`).
    Wait(AgentWaitArgs),
    /// Archive an agent session (alias for `agent archive`).
    Archive(AgentArchiveArgs),
    // ── 5 top-level daemon shortcut aliases ──
    /// Start the daemon in the background (shortcut for `daemon start`).
    Start(DaemonStartArgs),
    /// Show daemon status (shortcut for `daemon status`).
    Status(DaemonStatusArgs),
    /// Restart the daemon (shortcut for `daemon restart`).
    Restart(DaemonRestartArgs),
    /// Reload the daemon worker gracefully (shortcut for `daemon reload`).
    Reload(DaemonReloadArgs),
    /// Create a pairing invitation (shortcut for `daemon pair`).
    Pair(DaemonPairArgs),
    /// Initialize `$LYREL_HOME`, start the daemon, and output pairing details.
    Onboard(OnboardArgs),
    // --- Admin, automation, provider, host, plugin, and speech subcommand groups ---
    /// Manage persistent cron/one-shot schedules.
    Schedule {
        /// Schedule subcommand.
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    /// Manage agent-session-scoped heartbeat schedules (`LYREL_AGENT_ID` / `PASEO_AGENT_ID`).
    Heartbeat {
        /// Heartbeat subcommand.
        #[command(subcommand)]
        command: HeartbeatCommand,
    },
    /// Inspect providers, models, and diagnostics.
    Provider {
        /// Provider subcommand.
        #[command(subcommand)]
        command: ProviderCommand,
    },
    /// Inspect quota and metered usage reports.
    Usage {
        /// Usage subcommand.
        #[command(subcommand)]
        command: UsageCommand,
    },
    /// Manage connected host registrations.
    Host {
        /// Host subcommand.
        #[command(subcommand)]
        command: HostCommand,
    },
    /// Manage Hub CLI credentials and daemon Hub relationships.
    Hub {
        /// Hub subcommand.
        #[command(subcommand)]
        command: HubCommand,
    },
    /// Manage daemon access policy, accounts, invitations, and revocations.
    Access {
        /// Access subcommand.
        #[command(subcommand)]
        command: AccessCommand,
    },
    /// Manage plugin authentication sources (distinct from daemon pairing).
    Auth {
        /// Auth subcommand.
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Inspect and resolve pending agent permission requests.
    Permit {
        /// Permit subcommand.
        #[command(subcommand)]
        command: PermitCommand,
    },
    /// Scaffold, install, inspect, and manage Lyrel plugins.
    Plugin {
        /// Plugin subcommand.
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Run local speech diagnostics and offline WAV verification.
    Speech {
        /// Speech subcommand.
        #[command(subcommand)]
        command: SpeechCommand,
    },
}

/// Subcommands under `lyrel daemon`.
#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Start the daemon supervisor detached in the background.
    Start(DaemonStartArgs),
    /// Run the daemon supervisor in the foreground.
    Run(DaemonRunArgs),
    /// Query daemon status.
    Status(DaemonStatusArgs),
    /// Stop the running daemon.
    Stop(DaemonStopArgs),
    /// Restart the daemon.
    Restart(DaemonRestartArgs),
    /// Gracefully reload the daemon worker process.
    Reload(DaemonReloadArgs),
    /// Issue a pairing invitation token and invite links.
    Pair(DaemonPairArgs),
    /// Read, set, or unset persisted `$LYREL_HOME/lyrel.json` configuration values.
    Config {
        /// Config action.
        #[command(subcommand)]
        command: DaemonConfigCommand,
    },
    /// Set or remove the daemon host password.
    SetPassword(DaemonSetPasswordArgs),
}

/// Subcommands under `lyrel daemon config`.
#[derive(Debug, Subcommand)]
pub enum DaemonConfigCommand {
    /// Read the full config object or a dotted key path.
    Get {
        /// Optional dotted key path (e.g. `daemon.listen`).
        path: Option<String>,
    },
    /// Set a dotted key path (parses valid JSON values, otherwise stores as string).
    Set {
        /// Dotted key path.
        path: String,
        /// Value (JSON literal or string).
        value: String,
    },
    /// Remove a dotted key path from `$LYREL_HOME/lyrel.json`.
    Unset {
        /// Dotted key path.
        path: String,
    },
}

/// Arguments for `daemon start` / `start`.
#[derive(Debug, Clone, Args)]
pub struct DaemonStartArgs {
    /// TCP listen address (defaults to config `daemon.listen` or `127.0.0.1:6789`).
    #[arg(long)]
    pub listen: Option<String>,
    /// Mark the daemon lock as desktop-managed.
    #[arg(long)]
    pub desktop_managed: bool,
    /// Optional external static web directory served as SPA fallback.
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

/// Arguments for `daemon run`.
#[derive(Debug, Clone, Args)]
pub struct DaemonRunArgs {
    /// TCP listen address (defaults to config `daemon.listen` or `127.0.0.1:6789`).
    #[arg(long)]
    pub listen: Option<String>,
    /// Mark the daemon lock as desktop-managed.
    #[arg(long)]
    pub desktop_managed: bool,
    /// Optional external static web directory served as SPA fallback.
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

/// Arguments for `daemon status` / `status`.
#[derive(Debug, Clone, Args)]
pub struct DaemonStatusArgs {}

/// Arguments for `daemon stop`.
#[derive(Debug, Clone, Args)]
pub struct DaemonStopArgs {
    /// Keep detached terminal workers running after stopping the daemon.
    #[arg(long)]
    pub keep_terminals: bool,
}

/// Arguments for `daemon restart` / `restart`.
#[derive(Debug, Clone, Args)]
pub struct DaemonRestartArgs {
    /// TCP listen address (defaults to config `daemon.listen` or `127.0.0.1:6789`).
    #[arg(long)]
    pub listen: Option<String>,
    /// Mark the daemon lock as desktop-managed.
    #[arg(long)]
    pub desktop_managed: bool,
    /// Keep detached terminal workers running across restart.
    #[arg(long)]
    pub keep_terminals: bool,
    /// Optional external static web directory served as SPA fallback.
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

/// Arguments for `daemon reload` / `reload`.
#[derive(Debug, Clone, Args)]
pub struct DaemonReloadArgs {
    /// Keep detached terminal workers running across reload.
    #[arg(long)]
    pub keep_terminals: bool,
}

/// Arguments for `daemon pair` / `pair`.
#[derive(Debug, Clone, Args)]
pub struct DaemonPairArgs {
    /// Invitation lifetime in seconds (`60..=2592000`, default `86400`).
    #[arg(long, default_value_t = 86_400)]
    pub ttl: i64,
    /// Display label for the paired device invitation.
    #[arg(long, default_value = "Paired device")]
    pub label: String,
    /// Request relay invite link generation when relay configuration is available.
    #[arg(long, conflicts_with = "no_relay")]
    pub relay: bool,
    /// Omit relay link generation.
    #[arg(long, conflicts_with = "relay")]
    pub no_relay: bool,
    /// Optional direct `host:port` endpoint advertised in the invite bundle.
    #[arg(long)]
    pub direct: Option<String>,
}

/// Arguments for `daemon set-password`.
#[derive(Debug, Clone, Args)]
pub struct DaemonSetPasswordArgs {
    /// Remove the configured host password.
    #[arg(long)]
    pub remove: bool,
    /// Read the new password from the first line of stdin.
    #[arg(long)]
    pub password_stdin: bool,
}

/// Arguments for `onboard`.
#[derive(Debug, Clone, Args)]
pub struct OnboardArgs {
    /// Request relay pairing guidance.
    #[arg(long, conflicts_with = "no_relay")]
    pub relay: bool,
    /// Skip relay pairing guidance.
    #[arg(long, conflicts_with = "relay")]
    pub no_relay: bool,
    /// Optional listen address when starting the daemon.
    #[arg(long)]
    pub listen: Option<String>,
    /// Optional external static web directory served as SPA fallback.
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
}

// ── Agent command tree (16 subcommands) ──────────────────────────────────────

/// Subcommands under `lyrel agent`.
#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// List agent sessions.
    #[command(alias = "list")]
    Ls(AgentLsArgs),
    /// Create an agent session and optionally send an initial prompt.
    Run(AgentRunArgs),
    /// Import an existing external provider session handle.
    Import(AgentImportArgs),
    /// Attach to an agent session and display recent timeline items.
    Attach(AgentAttachArgs),
    /// Show agent timeline logs.
    Logs(AgentLogsArgs),
    /// Open the agent's workspace directory via `open-project`.
    Open(AgentOpenArgs),
    /// Interrupt/stop an active agent turn.
    Stop(AgentStopArgs),
    /// Permanently delete an agent session.
    Delete(AgentDeleteArgs),
    /// Send a prompt message to an agent session.
    Send(AgentSendArgs),
    /// Inspect an agent session record and pending permissions.
    Inspect(AgentInspectArgs),
    /// Wait for an agent session to leave `running`/`initializing`.
    Wait(AgentWaitArgs),
    /// Inspect, list, or switch an agent's mode.
    Mode(AgentModeArgs),
    /// Archive an agent session.
    Archive(AgentArchiveArgs),
    /// Reload/reattach an agent's provider runtime.
    Reload(AgentReloadArgs),
    /// Detach and close an agent's live runtime without archiving.
    Detach(AgentDetachArgs),
    /// Update mutable agent metadata (`--name`, `--thinking`, `--label`).
    Update(AgentUpdateArgs),
}

/// Arguments for `agent ls` / `ls`.
#[derive(Debug, Clone, Args)]
pub struct AgentLsArgs {
    /// Include archived and background agents.
    #[arg(short = 'a', long = "all")]
    pub all: bool,
    /// List agents across all directories.
    #[arg(short = 'g', long = "global")]
    pub global: bool,
    /// Include background agents.
    #[arg(long = "background")]
    pub background: bool,
    /// Include background agents (legacy alias for `--background`).
    #[arg(long)]
    pub include_background: bool,
    /// Include internal agents.
    #[arg(long)]
    pub include_internal: bool,
    /// Filter by workspace ID.
    #[arg(long)]
    pub workspace: Option<String>,
    /// Filter by label (`key=value`, repeatable).
    #[arg(long = "label")]
    pub label: Vec<String>,
    /// Filter by thinking option ID.
    #[arg(long = "thinking")]
    pub thinking: Option<String>,
}

/// Arguments for `agent run` / `run`.
#[derive(Debug, Clone, Args)]
pub struct AgentRunArgs {
    /// Provider ID (defaults to `mock`).
    #[arg(long, default_value = "mock")]
    pub provider: String,
    /// Working directory path.
    #[arg(long)]
    pub cwd: Option<String>,
    /// Optional workspace ID.
    #[arg(long)]
    pub workspace: Option<String>,
    /// Optional model ID.
    #[arg(long)]
    pub model: Option<String>,
    /// Optional mode ID.
    #[arg(long)]
    pub mode: Option<String>,
    /// Optional thinking level.
    #[arg(long)]
    pub thinking: Option<String>,
    /// Optional display title.
    #[arg(long)]
    pub title: Option<String>,
    /// Repeatable `key=value` label (or bare flag label).
    #[arg(long)]
    pub label: Vec<String>,
    /// Optional initial prompt sent after creation.
    #[arg(long)]
    pub prompt: Option<String>,
    /// Wait for the initial prompt turn to settle.
    #[arg(long)]
    pub wait: bool,
    /// Positional prompt words if `--prompt` is omitted.
    #[arg(trailing_var_arg = true)]
    pub prompt_words: Vec<String>,
}

/// Arguments for `agent import` / `import`.
#[derive(Debug, Clone, Args)]
pub struct AgentImportArgs {
    /// Provider ID (e.g. `mock`, `claude`).
    #[arg(long)]
    pub provider: String,
    /// External provider session handle/ID.
    #[arg(long)]
    pub session: String,
    /// Working directory path.
    #[arg(long)]
    pub cwd: Option<String>,
    /// Optional workspace ID.
    #[arg(long)]
    pub workspace: Option<String>,
    /// Optional display title.
    #[arg(long)]
    pub title: Option<String>,
    /// Optional model ID.
    #[arg(long)]
    pub model: Option<String>,
    /// Optional mode ID.
    #[arg(long)]
    pub mode: Option<String>,
    /// Optional thinking level.
    #[arg(long)]
    pub thinking: Option<String>,
    /// Repeatable `key=value` label.
    #[arg(long)]
    pub label: Vec<String>,
}

/// Arguments for `agent attach` / `attach`.
#[derive(Debug, Clone, Args)]
pub struct AgentAttachArgs {
    /// Target agent ID.
    pub id: String,
    /// Maximum timeline items to display.
    #[arg(long, default_value_t = 20)]
    pub limit: u64,
}

/// Arguments for `agent logs` / `logs`.
#[derive(Debug, Clone, Args)]
pub struct AgentLogsArgs {
    /// Target agent ID.
    pub id: String,
    /// Maximum timeline items to fetch.
    #[arg(long, default_value_t = 50)]
    pub limit: u64,
    /// Pagination direction (`tail`, `before`, `after`).
    #[arg(long, default_value = "tail")]
    pub direction: String,
}

/// Arguments for `agent open`.
#[derive(Debug, Clone, Args)]
pub struct AgentOpenArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent stop` / `stop`.
#[derive(Debug, Clone, Args)]
pub struct AgentStopArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent delete` / `delete`.
#[derive(Debug, Clone, Args)]
pub struct AgentDeleteArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent send` / `send`.
#[derive(Debug, Clone, Args)]
pub struct AgentSendArgs {
    /// Target agent ID.
    pub id: String,
    /// Optional urgency hint (`queue`, `steer`).
    #[arg(long)]
    pub urgency: Option<String>,
    /// Wait for the agent turn to settle after sending.
    #[arg(long)]
    pub wait: bool,
    /// Message text words.
    #[arg(required = true, trailing_var_arg = true)]
    pub text: Vec<String>,
}

/// Arguments for `agent inspect` / `inspect`.
#[derive(Debug, Clone, Args)]
pub struct AgentInspectArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent wait` / `wait`.
#[derive(Debug, Clone, Args)]
pub struct AgentWaitArgs {
    /// Target agent ID.
    pub id: String,
    /// Maximum seconds to wait before timing out.
    #[arg(long, default_value_t = 60)]
    pub timeout_secs: u64,
}

/// Arguments for `agent mode [id] [mode] [--list]`.
#[derive(Debug, Clone, Args)]
pub struct AgentModeArgs {
    /// Optional agent ID.
    pub id: Option<String>,
    /// Optional mode ID to activate.
    pub mode: Option<String>,
    /// List available modes for the agent or provider.
    #[arg(long)]
    pub list: bool,
    /// Explicit provider ID when listing modes.
    #[arg(long)]
    pub provider: Option<String>,
}

/// Arguments for `agent archive` / `archive`.
#[derive(Debug, Clone, Args)]
pub struct AgentArchiveArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent reload`.
#[derive(Debug, Clone, Args)]
pub struct AgentReloadArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent detach`.
#[derive(Debug, Clone, Args)]
pub struct AgentDetachArgs {
    /// Target agent ID.
    pub id: String,
}

/// Arguments for `agent update <id> [--name] [--thinking] [--label]`.
#[derive(Debug, Clone, Args)]
pub struct AgentUpdateArgs {
    /// Target agent ID.
    pub id: String,
    /// New agent display title/name.
    #[arg(long)]
    pub name: Option<String>,
    /// New thinking level.
    #[arg(long)]
    pub thinking: Option<String>,
    /// Repeatable `key=value` label (or bare flag label).
    #[arg(long)]
    pub label: Vec<String>,
}

// ── Workspace & hidden COMPAT Worktree command trees ─────────────────────────

/// Subcommands under `lyrel workspace`.
#[derive(Debug, Subcommand)]
pub enum WorkspaceCommand {
    /// Run configured workspace setup commands.
    Setup(WorkspaceIdArgs),
    /// Create a new workspace (directory or managed git worktree).
    Create(WorkspaceCreateArgs),
    /// List workspaces.
    #[command(alias = "list")]
    Ls(WorkspaceLsArgs),
    /// Rename a workspace title.
    Rename(WorkspaceRenameArgs),
    /// Archive a workspace safely.
    Archive(WorkspaceArchiveArgs),
}

/// Subcommands under hidden COMPAT alias `lyrel worktree`.
// COMPAT(worktreeCli): remove after 2027-01-17
#[derive(Debug, Subcommand)]
pub enum WorktreeCommand {
    /// List workspaces/worktrees.
    #[command(alias = "list")]
    Ls(WorkspaceLsArgs),
    /// Create a workspace/worktree.
    Create(WorkspaceCreateArgs),
    /// Archive a workspace/worktree.
    Archive(WorkspaceArchiveArgs),
}

/// Workspace ID wrapper arguments.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceIdArgs {
    /// Target workspace ID.
    pub id: String,
}

/// Arguments for `workspace ls` / `worktree ls`.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceLsArgs {
    /// Include background workspaces.
    #[arg(long)]
    pub include_background: bool,
}

/// Arguments for `workspace create` / `worktree create`.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceCreateArgs {
    /// Directory path for `project_directory` isolation (defaults to cwd).
    #[arg(long)]
    pub cwd: Option<String>,
    /// Repository root path when creating a managed git worktree (`--worktree`).
    #[arg(long)]
    pub repo_root: Option<String>,
    /// Create a new managed git worktree instead of registering a directory.
    #[arg(long)]
    pub worktree: bool,
    /// Optional git branch name for `--worktree`.
    #[arg(long)]
    pub branch: Option<String>,
    /// Optional base git ref for `--worktree`.
    #[arg(long)]
    pub base: Option<String>,
    /// Optional explicit workspace ID.
    #[arg(long)]
    pub id: Option<String>,
    /// Optional display title.
    #[arg(long)]
    pub title: Option<String>,
    /// Optional owning project ID.
    #[arg(long)]
    pub project: Option<String>,
}

/// Arguments for `workspace rename`.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceRenameArgs {
    /// Target workspace ID.
    pub id: String,
    /// New workspace title.
    pub title: String,
}

/// Arguments for `workspace archive` / `worktree archive`.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceArchiveArgs {
    /// Target workspace ID.
    pub id: String,
    /// Force archive ignoring non-fatal warnings.
    #[arg(long)]
    pub force: bool,
}

// ── Project command tree ─────────────────────────────────────────────────────

/// Subcommands under `lyrel project`.
#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Register/create a project from a directory path.
    Create(ProjectCreateArgs),
    /// List registered projects.
    #[command(alias = "list")]
    Ls,
    /// Rename a project (or `--clear` to revert to default name).
    Rename(ProjectRenameArgs),
    /// Remove a project registration.
    Delete(ProjectDeleteArgs),
}

/// Arguments for `project create`.
#[derive(Debug, Clone, Args)]
pub struct ProjectCreateArgs {
    /// Project directory path (defaults to cwd).
    pub path: Option<String>,
}

/// Arguments for `project rename`.
#[derive(Debug, Clone, Args)]
pub struct ProjectRenameArgs {
    /// Target project ID.
    pub id: String,
    /// New custom display name.
    pub name: Option<String>,
    /// Revert the custom name back to default.
    #[arg(long)]
    pub clear: bool,
}

/// Arguments for `project delete`.
#[derive(Debug, Clone, Args)]
pub struct ProjectDeleteArgs {
    /// Target project ID.
    pub id: String,
    /// Force deletion ignoring archive warnings.
    #[arg(long)]
    pub force: bool,
}

// ── Terminal command tree ────────────────────────────────────────────────────

/// Subcommands under `lyrel terminal`.
#[derive(Debug, Subcommand)]
pub enum TerminalCommand {
    /// List active daemon terminals.
    #[command(alias = "list")]
    Ls(TerminalLsArgs),
    /// Create a new daemon-managed terminal.
    Create(TerminalCreateArgs),
    /// Kill a terminal.
    Kill(TerminalIdArgs),
    /// Capture terminal scrollback/screen text.
    Capture(TerminalCaptureArgs),
    /// Send keystrokes to a terminal.
    SendKeys(TerminalSendKeysArgs),
}

/// Terminal ID wrapper arguments.
#[derive(Debug, Clone, Args)]
pub struct TerminalIdArgs {
    /// Target terminal ID.
    pub id: String,
}

/// Arguments for `terminal ls`.
#[derive(Debug, Clone, Args)]
pub struct TerminalLsArgs {
    /// Filter by working directory.
    #[arg(long)]
    pub cwd: Option<String>,
    /// Filter by workspace ID.
    #[arg(long)]
    pub workspace: Option<String>,
}

/// Arguments for `terminal create`.
#[derive(Debug, Clone, Args)]
pub struct TerminalCreateArgs {
    /// Working directory path (defaults to cwd).
    #[arg(long)]
    pub cwd: Option<String>,
    /// Optional workspace ID.
    #[arg(long)]
    pub workspace: Option<String>,
    /// Optional display name.
    #[arg(long)]
    pub name: Option<String>,
    /// Optional owning agent ID.
    #[arg(long)]
    pub agent: Option<String>,
    /// Optional startup command.
    #[arg(long)]
    pub command: Option<String>,
    /// Repeatable argument passed to `--command`.
    #[arg(long)]
    pub arg: Vec<String>,
}

/// Arguments for `terminal capture`.
#[derive(Debug, Clone, Args)]
pub struct TerminalCaptureArgs {
    /// Target terminal ID.
    pub id: String,
    /// Optional start line.
    #[arg(long)]
    pub start: Option<i64>,
    /// Optional end line.
    #[arg(long)]
    pub end: Option<i64>,
    /// Preserve raw ANSI escape sequences.
    #[arg(long)]
    pub raw: bool,
}

/// Arguments for `terminal send-keys`.
#[derive(Debug, Clone, Args)]
pub struct TerminalSendKeysArgs {
    /// Target terminal ID.
    pub id: String,
    /// Append carriage return (`\r`) after keystrokes.
    #[arg(long)]
    pub enter: bool,
    /// Keystrokes text words to send.
    #[arg(required = true, trailing_var_arg = true)]
    pub keys: Vec<String>,
}

// ── Script command tree ──────────────────────────────────────────────────────

/// Subcommands under `lyrel script`.
#[derive(Debug, Subcommand)]
pub enum ScriptCommand {
    /// List workspace scripts and live statuses.
    #[command(alias = "list")]
    Ls(ScriptLsArgs),
    /// Start a workspace script or service.
    Start(ScriptNameArgs),
    /// Stop a running workspace script or service.
    Stop(ScriptNameArgs),
}

/// Arguments for `script ls`.
#[derive(Debug, Clone, Args)]
pub struct ScriptLsArgs {
    /// Target workspace ID.
    #[arg(long)]
    pub workspace: String,
}

/// Arguments for `script start <name>` / `script stop <name>`.
#[derive(Debug, Clone, Args)]
pub struct ScriptNameArgs {
    /// Script name defined in project config.
    pub name: String,
    /// Target workspace ID.
    #[arg(long)]
    pub workspace: String,
}

// ── Clone arguments ──────────────────────────────────────────────────────────

/// Arguments for `lyrel clone <repo> --dir <path> [--protocol https|ssh]`.
#[derive(Debug, Clone, Args)]
pub struct CloneArgs {
    /// Repository URL, local bare repo path, or `owner/repo` shorthand.
    pub repo: String,
    /// Target directory to clone into.
    #[arg(long)]
    pub dir: PathBuf,
    /// Optional clone protocol (`https` or `ssh`).
    #[arg(long)]
    pub protocol: Option<String>,
}

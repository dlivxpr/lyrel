use clap::{ArgGroup, Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "lyrel",
    version,
    about = "A terminal workbench, from the command line",
    long_about = "One name, three artifacts: this CLI, the lyrel GUI (lyrel-app), and\n\
                  lyrel-runtime.\n\n\
                  The GUI and this CLI are both clients of lyrel-runtime on each machine —\n\
                  neither needs the other to be running. This CLI is built for coding\n\
                  agents: every verb is non-interactive, and --json makes the output\n\
                  machine-readable.\n\n\
                  An agent reaches the runtime through this binary, not through a wire\n\
                  protocol of its own. Inside a lyrel shell, $LYREL_CONFIG_DIR points at\n\
                  the runtime config, and $LYREL_BLOCK_ID / $LYREL_WS let the address-taking verbs run\n\
                  with no address given."
)]
pub struct Cli {
    #[arg(
        short = 'm',
        long,
        global = true,
        value_name = "MACHINE",
        help = "Route to that machine over the local Lyrel runtime's existing link"
    )]
    pub machine: Option<String>,

    #[arg(
        long,
        global = true,
        help = "Machine-readable output, one JSON object per command"
    )]
    pub json: bool,

    #[arg(short, long, global = true, help = "Quiet mode: no output on success")]
    pub quiet: bool,

    #[arg(
        long,
        global = true,
        value_name = "DIR",
        help = "Lyrel runtime state directory (defaults to $LYREL_RUNTIME_STATE_DIR or <config_dir>/runtime)"
    )]
    pub runtime_dir: Option<std::path::PathBuf>,

    #[arg(
        value_name = "PATH",
        help = "Windows/macOS: launch or activate the GUI, opening a new tab at PATH if given"
    )]
    pub path: Option<std::path::PathBuf>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Args)]
pub struct ApiArgs {
    #[command(subcommand)]
    pub command: ApiCmd,
}

#[derive(Debug, Subcommand)]
pub enum ApiCmd {
    #[command(
        about = "List live Lyrel runtime methods, capabilities, permissions, and idempotency"
    )]
    List,
    #[command(about = "Describe a single Lyrel runtime method schema")]
    Describe {
        #[arg(value_name = "METHOD")]
        method: String,
    },
    #[command(
        about = "Export read-only runtime-api/ (methods.openrpc.json, layout.schema.json, plugin.d.luau)"
    )]
    Export {
        #[arg(
            long,
            value_name = "DIR",
            help = "Base config directory under which runtime-api/ is written (defaults to Lyrel config dir)"
        )]
        out: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct PluginArgs {
    #[command(subcommand)]
    pub command: PluginCmd,
}

#[derive(Debug, Subcommand)]
pub enum PluginCmd {
    #[command(
        about = "Validate a plugin directory (plugin.toml and --!strict Luau scripts) offline"
    )]
    Check {
        #[arg(value_name = "DIR")]
        dir: std::path::PathBuf,
    },
}

#[derive(Debug, Args)]
pub struct ShotArgs {
    #[arg(
        long,
        value_name = "NAME",
        help = "Declarative layout name (under layouts/<NAME>.json) or JSON file path"
    )]
    pub layout: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        default_value = "lyrel-shot.png",
        help = "Destination PNG path"
    )]
    pub out: std::path::PathBuf,
    #[arg(long, default_value_t = 1280, help = "Output PNG width in pixels")]
    pub width: u32,
    #[arg(long, default_value_t = 720, help = "Output PNG height in pixels")]
    pub height: u32,
    #[arg(
        long,
        value_name = "DIR",
        help = "Configuration directory containing layouts/ (defaults to Lyrel config dir)"
    )]
    pub config_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Args)]
pub struct LayoutArgs {
    #[command(subcommand)]
    pub command: LayoutCmd,
}

#[derive(Debug, Subcommand)]
pub enum LayoutCmd {
    #[command(about = "Validate a declarative shell layout JSON file offline")]
    Check {
        #[arg(value_name = "FILE")]
        file: std::path::PathBuf,
    },
    #[command(about = "List Lyrel runtime workspaces and their layout revisions")]
    List,
    #[command(about = "Show the authoritative Lyrel runtime Block layout tree for a workspace")]
    Show {
        #[arg(value_name = "WORKSPACE_ID")]
        workspace_id: String,
    },
    #[command(about = "Retrieve the stored op_id receipt for a workspace layout mutation")]
    Receipt {
        #[arg(value_name = "WORKSPACE_ID")]
        workspace_id: String,
        #[arg(value_name = "OP_ID")]
        op_id: String,
    },
}

#[derive(Debug, Args)]
pub struct InboxArgs {
    #[command(subcommand)]
    pub command: InboxCmd,
}

#[derive(Debug, Subcommand)]
pub enum InboxCmd {
    #[command(about = "Deliver a structured report to a target Block's bounded FIFO Inbox")]
    Deliver {
        #[arg(value_name = "BLOCK_ID")]
        block_id: String,
        #[arg(value_name = "BODY")]
        body: String,
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        #[arg(long, value_name = "JSON")]
        metadata: Option<String>,
    },
    #[command(
        visible_alias = "ls",
        about = "Read (peek or one-shot --consume) messages from a Block's Inbox"
    )]
    Read {
        #[arg(value_name = "BLOCK_ID")]
        block_id: Option<String>,
        #[arg(long, help = "Atomically remove returned messages from the Inbox")]
        consume: bool,
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    #[command(about = "Explicitly acknowledge and remove messages from a Block's Inbox")]
    Ack {
        #[arg(value_name = "BLOCK_ID")]
        block_id: Option<String>,
        #[arg(long = "id", value_name = "MSG_ID")]
        ids: Vec<u64>,
        #[arg(long, value_name = "MSG_ID")]
        up_to: Option<u64>,
    },
}

#[derive(Debug, Args)]
pub struct BlockArgs {
    #[command(subcommand)]
    pub command: BlockCmd,
}

#[derive(Debug, Subcommand)]
pub enum BlockCmd {
    #[command(about = "List Lyrel runtime workspaces or blocks in a workspace")]
    List {
        #[arg(long, value_name = "WORKSPACE_ID")]
        ws: Option<String>,
    },
    #[command(
        about = "Atomically split an anchor Block (or create the root Block) with op_id idempotency"
    )]
    Split {
        #[arg(value_name = "WORKSPACE_ID")]
        workspace_id: String,
        #[arg(long, value_name = "BLOCK_ID")]
        anchor: Option<String>,
        #[arg(long, value_name = "BLOCK_ID")]
        block_id: Option<String>,
        #[arg(long, value_name = "OP_ID")]
        op_id: Option<String>,
        #[arg(long, value_name = "REV")]
        expected_rev: Option<u64>,
        #[arg(long)]
        horizontal: bool,
        #[arg(long)]
        vertical: bool,
        #[arg(long)]
        first: bool,
        #[arg(long, value_name = "TERM_ID:GEN")]
        terminal: Option<String>,
        #[arg(long, value_name = "KIND")]
        unknown_kind: Option<String>,
        #[arg(long, value_name = "PAYLOAD")]
        unknown_payload: Option<String>,
    },
    #[command(about = "Atomically move an existing Block relative to an anchor Block")]
    Move {
        #[arg(value_name = "WORKSPACE_ID")]
        workspace_id: String,
        #[arg(value_name = "BLOCK_ID")]
        block_id: String,
        #[arg(long, value_name = "ANCHOR_ID")]
        anchor: String,
        #[arg(long, value_name = "OP_ID")]
        op_id: Option<String>,
        #[arg(long, value_name = "REV")]
        expected_rev: Option<u64>,
        #[arg(long)]
        horizontal: bool,
        #[arg(long)]
        vertical: bool,
        #[arg(long)]
        first: bool,
    },
    #[command(about = "Atomically close a Block leaf guarded by expected_layout_rev and op_id")]
    Close {
        #[arg(value_name = "WORKSPACE_ID")]
        workspace_id: String,
        #[arg(value_name = "BLOCK_ID")]
        block_id: String,
        #[arg(long, value_name = "OP_ID")]
        op_id: Option<String>,
        #[arg(long, value_name = "REV")]
        expected_rev: Option<u64>,
    },
    #[command(
        subcommand,
        about = "Manage revocable scoped PTY injection authorization tokens"
    )]
    PtyToken(PtyTokenCmd),
}

#[derive(Debug, Subcommand)]
pub enum PtyTokenCmd {
    #[command(about = "Grant a revocable scoped PTY injection token")]
    Grant {
        #[arg(long, value_name = "BLOCK_ID")]
        block: Option<String>,
        #[arg(long, value_name = "WORKSPACE_ID")]
        ws: Option<String>,
        #[arg(long, value_name = "SECS")]
        ttl: Option<u64>,
    },
    #[command(about = "Revoke an issued PTY injection token")]
    Revoke {
        #[arg(value_name = "TOKEN_ID")]
        token_id: String,
    },
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(
        long,
        visible_alias = "allow",
        value_name = "SCOPE,...",
        help = "Comma-separated permission scopes (default: read_status,deliver_inbox; allowed: read_status,deliver_inbox,mutate_workspace,inject_pty)"
    )]
    pub scopes: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "This machine on one screen (= lyrel ws ls)")]
    Ls,

    #[command(about = "Inspect live self-describing Lyrel runtime API methods and schemas")]
    Api(ApiArgs),

    #[command(
        about = "Run the four-permission stdio JSON-RPC 2.0 MCP server backed by Lyrel runtime"
    )]
    Mcp(McpArgs),

    #[command(about = "Deliver, read, and acknowledge per-Block Agent Inbox messages")]
    Inbox(InboxArgs),

    #[command(about = "Manage host-owned workspace Blocks and PTY injection tokens")]
    Block(BlockArgs),

    #[command(
        about = "Validate declarative layouts offline or inspect live Lyrel runtime workspace layouts"
    )]
    Layout(LayoutArgs),

    #[command(about = "Validate Dual-Half Luau plugins offline")]
    Plugin(PluginArgs),

    #[command(
        about = "Capture a deterministic offscreen PNG screenshot of a declarative workbench layout"
    )]
    Shot(ShotArgs),

    #[command(about = "Start a pane running a command, stream it, pass through the exit code")]
    Run(RunArgs),

    #[command(about = "Create a workspace and its first tab, print the id")]
    New {
        #[arg(value_name = "PATH")]
        path: Option<String>,
        #[arg(
            long,
            help = "Also open a window on it, if a GUI is running on this machine"
        )]
        open: bool,
    },

    #[command(about = "Split a pane (= lyrel pane split)")]
    Split(SplitArgs),

    // The key list is built from the table it is a list *of*, rather than
    // written out here: a hand-copied vocabulary drifts the first time a key
    // is added, and this is the text a caller reaches for to learn the names.
    #[command(
        about = "Type text into a pane — from an argument, --stdin or --from-file — or send \
                 it keystrokes with --key",
        long_about = crate::keys::send_long_help()
    )]
    Send(SendArgs),

    // `run` is the other half of this pair, and the split is docker's: `run`
    // makes a new place for a command, `exec` uses one that already exists.
    // Not a flag on `run` — that verb execs an argv in a fresh pty, while this
    // types a line into a shell that is already sitting at its prompt, and
    // none of `run`'s flags (`--keep`, `--cwd`, `--ws`) mean anything here.
    #[command(
        about = "Run a command line in an existing Block's shell, wait for its prompt to \
                 come back, print what the command printed, and exit with its exit code",
        long_about = "Run a command line in an existing Block's shell, wait for its prompt to \
                      come back, print what the command printed, and exit with its exit code.\n\n\
                      The line is typed at the shell's prompt, exactly as `send … --enter` \
                      would, so it runs with that shell's cwd, environment and history. The \
                      pane's shell integration is what says where the command's output starts \
                      and ends and what its exit code was: a pane with none (no OSC 133 prompt \
                      marks yet) is refused rather than waited on, and so is a pane that is not \
                      at a prompt. The output is what the pane printed between the command \
                      starting and the prompt coming back, replayed through a terminal to \
                      plain grid text — or as raw bytes with `--raw`.\n\n\
                      A line the shell never runs — an unclosed quote waiting on a continuation \
                      prompt — has no end to wait for; pass --timeout in anything unattended. \
                      On timeout the wait stops with exit code 124 and the command is left \
                      running in the pane."
    )]
    Exec(ExecArgs),

    #[command(
        about = "Print a Block's rendered terminal grid text (newest scrollback segment by \
                 default; no ANSI escapes, wrapped lines rejoined)",
        long_about = "Print a Block's rendered terminal grid text: the stored output replayed \
                      through a terminal grid, so escapes are resolved, wrapped lines are \
                      rejoined, and overwrites are applied. The newest scrollback segment is \
                      printed unless --scrollback reads the whole ring, and --tail N keeps \
                      only the last N lines."
    )]
    Capture(CaptureArgs),

    #[command(
        about = "Ask the side panel showing this pane's workspace to open an http(s) URL \
                 or workspace HTML file as a preview, without taking the keyboard"
    )]
    Preview(PreviewArgs),

    #[command(
        about = "List active terminals (or one Block's OSC 7577 resume status with a target)"
    )]
    Procs {
        #[arg(value_name = "BLOCK_ID")]
        target: Option<String>,
    },

    #[command(
        about = "Every agent on this machine: running, waiting for a reply, idle \
                 (active Blocks by default; pass --all to include recently closed Blocks)"
    )]
    Agents {
        /// Include retained closed-block tombstones alongside active Blocks.
        #[arg(long)]
        all: bool,
    },

    #[command(
        about = "Block until a Block's agent needs input, finishes a turn, or the Block's \
                 terminal exits — the orchestration primitive: `lyrel wait $LYREL_BLOCK_ID && \
                 lyrel capture $LYREL_BLOCK_ID`"
    )]
    Wait(WaitArgs),

    #[command(about = "Stream Lyrel runtime events, one per line (NDJSON with --json)")]
    Events,

    #[command(about = "Lyrel runtime health at a glance (= lyrel runtime status)")]
    Status,

    #[command(
        about = "Check this install: socket, dialect, config, versions, agent hooks, links, \
                 context"
    )]
    Doctor,

    #[command(
        subcommand,
        about = "Workspaces: the named trees of tabs and panes the Lyrel runtime keeps alive"
    )]
    Ws(WsCmd),

    #[command(subcommand, about = "Tabs within a workspace (@N addresses)")]
    Tab(TabCmd),

    #[command(subcommand, about = "Panes: the terminals themselves (%N addresses)")]
    Pane(PaneCmd),

    #[command(
        subcommand,
        about = "Git worktrees lyrel makes: one per task, set up and handed to an agent"
    )]
    Worktree(WorktreeCmd),

    #[command(
        subcommand,
        about = "Machines: this one plus every remote the Lyrel runtime has a link to"
    )]
    Machine(MachineCmd),

    #[command(subcommand, about = "Manage the Lyrel runtime process on this machine")]
    Runtime(RuntimeCmd),

    #[command(subcommand, hide = true)]
    Server(RuntimeCmd),

    #[command(
        subcommand,
        about = "Install, inspect, show, or remove the embedded Lyrel usage guide"
    )]
    Skill(SkillCmd),

    #[command(
        about = "Copy files bidirectionally between this machine and remote machines via the daemon/Host",
        long_about = "Copy one or more files between local paths and `<machine>:<path>` endpoints.\n\n\
                      Preflight validates every source and destination before the first write: if any\n\
                      target conflicts (for example, a directory of the same name), no target is\n\
                      modified and `lyrel cp` exits non-zero naming the conflicting path.\n\n\
                      Each file is staged in a temporary file and atomically replaced on commit.\n\
                      On interruption or disconnect, per-file outcomes (`completed`, `failed`,\n\
                      `not_started`, `result_unknown`) are reported. When a commit acknowledgement\n\
                      is lost (`result_unknown`), `lyrel cp` verifies the destination after reconnect\n\
                      before deciding whether to retransmit."
    )]
    Cp(CpArgs),

    #[command(
        subcommand,
        about = "Open or share forwarded and listening ports, or hand off HTTP(S) URLs to the desktop browser"
    )]
    Forward(ForwardCmd),
}

#[derive(Debug, Args)]
pub struct CpArgs {
    #[arg(
        short = 'n',
        long,
        help = "Fail preflight if any destination file already exists instead of replacing it"
    )]
    pub no_clobber: bool,

    #[arg(
        long,
        help = "When a commit acknowledgement is lost (`result_unknown`), verify after reconnect without automatically retransmitting"
    )]
    pub no_retry_unknown: bool,

    #[arg(
        required = true,
        num_args = 2..,
        value_name = "PATH",
        help = "One or more source paths followed by the destination path (`<path>` or `<machine>:<path>`)"
    )]
    pub paths: Vec<String>,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[arg(long, help = "Keep the pane after the command exits")]
    pub keep: bool,

    #[arg(long, value_name = "DIR", help = "Working directory for the command")]
    pub cwd: Option<String>,

    #[arg(
        long,
        value_name = "WORKSPACE",
        help = "Sets the pane's LYREL_WS and, with --keep, the workspace the kept pane is \
                filed into; defaults to $LYREL_WS inside a lyrel shell"
    )]
    pub ws: Option<String>,

    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "true",
        default_value_t = false,
        action = clap::ArgAction::Set,
        help = "Move keyboard focus to the new pane in an attached GUI (default: false)"
    )]
    pub focus: bool,

    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "true",
        default_value_t = true,
        action = clap::ArgAction::Set,
        help = "Wait for the command to exit and pass through its exit code; pass --wait=false \
                to return the pane ID immediately while the command keeps running"
    )]
    pub wait: bool,

    #[arg(
        last = true,
        required = true,
        value_name = "CMD",
        help = "The command, after `--`: lyrel run -- cargo test"
    )]
    pub cmd: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ExecArgs {
    #[arg(
        value_name = "BLOCK_ID",
        help = "Block whose shell runs the command; defaults to $LYREL_BLOCK_ID"
    )]
    pub target: Option<String>,

    #[arg(
        long,
        value_name = "SECS",
        help = "Give up after this many seconds, with exit code 124; the command is left \
                running in the pane"
    )]
    pub timeout: Option<u64>,

    // Text is the default here, unlike `capture`: what a caller of this verb
    // wants is the answer, and the raw bytes between the marks are not only
    // the command's — zsh draws its PROMPT_SP (the `%` that marks a missing
    // newline, then a row of spaces and a CR) *before* its precmd hooks run,
    // so before the `D` mark. Replayed through a grid that erases itself, as
    // it does on screen; left raw it is a line of noise after every command.
    #[arg(
        long,
        help = "Print the output as the pane received it, escapes intact, instead of \
                replaying it through a terminal to text (the `capture` default)"
    )]
    pub raw: bool,

    #[arg(
        long,
        value_name = "SECRET",
        help = "Revocable PTY injection authorization token secret"
    )]
    pub pty_token: Option<String>,

    #[arg(
        long,
        value_name = "UUID",
        help = "Live controller confirmation ID for PTY injection"
    )]
    pub confirm_id: Option<String>,

    // Joined with spaces and handed to the pane's shell as one line, which is
    // what separates this from `run`: `lyrel exec %3 -- 'make && ls'` means the
    // shell's `&&`, where `run` would look for a program called `make && ls`.
    #[arg(
        last = true,
        required = true,
        value_name = "CMD",
        help = "The command line, after `--`: lyrel exec %3 -- cargo test"
    )]
    pub cmd: Vec<String>,
}

#[derive(Debug, Args)]
#[command(group = ArgGroup::new("axis").required(true))]
pub struct SplitArgs {
    #[arg(
        value_name = "BLOCK_ID",
        help = "Block to split; defaults to $LYREL_BLOCK_ID"
    )]
    pub target: Option<String>,

    // Spelled out, with the one-letter forms kept as aliases: `--h` alone reads
    // like a typo for `-h`, and scripts written against it keep working.
    #[arg(
        long = "horizontal",
        visible_alias = "h",
        group = "axis",
        help = "Side by side: the new pane goes to the right"
    )]
    pub horizontal: bool,

    #[arg(
        long = "vertical",
        visible_alias = "v",
        group = "axis",
        help = "Stacked: the new pane goes below"
    )]
    pub vertical: bool,

    #[arg(
        long,
        default_value_t = 5000,
        value_parser = clap::value_parser!(u64).range(1500..=8500),
        value_name = "BPS",
        help = "Share kept by the existing pane, in basis points (1500-8500; \
                5000 = an even 50/50 split)"
    )]
    pub ratio: u64,

    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "true",
        default_value_t = false,
        action = clap::ArgAction::Set,
        help = "Move keyboard focus to the new pane in an attached GUI (default: false)"
    )]
    pub focus: bool,
}

#[derive(Debug, Args)]
pub struct SendArgs {
    #[arg(value_name = "BLOCK_ID|TEXT")]
    pub first: Option<String>,

    #[arg(value_name = "TEXT")]
    pub second: Option<String>,

    #[arg(
        long,
        conflicts_with = "paste",
        help = "Press Enter after the text, or on its own when there is none \
                (= --key enter). Conflicts with --paste: a pasted block never \
                auto-submits, send Enter separately"
    )]
    pub enter: bool,

    // Text covers "type this command"; it cannot express the keystrokes a pane
    // asks for once something is already running — the arrow keys a permission
    // prompt is answered with, the Escape that closes a TUI, the Ctrl-C that
    // stops a runaway build. Repeatable, and delivered in the order given.
    #[arg(
        long = "key",
        value_name = "KEY",
        value_parser = crate::keys::parse,
        help = "Send a keystroke instead of text; repeat for a sequence \
                (C-c, escape, up, enter, …). See `lyrel send --help`"
    )]
    pub keys: Vec<crate::keys::Key>,

    // The other place the text can come from. A secret in an argument is in
    // this process's command line, where every local user can read it in
    // `ps`, and in the caller's own shell history; reading it from a pipe or a
    // file keeps it out of both. The bytes go to the pty exactly as read.
    #[arg(
        long,
        conflicts_with_all = ["from_file", "second"],
        help = "Send what stdin holds, byte for byte, instead of TEXT — keeps a secret \
                out of `ps` and your shell history"
    )]
    pub stdin: bool,

    #[arg(
        long,
        value_name = "PATH",
        conflicts_with = "second",
        help = "Send the file's contents, byte for byte, instead of TEXT"
    )]
    pub from_file: Option<std::path::PathBuf>,

    #[arg(
        long,
        help = "Send the text as a paste, the way the GUI pastes: framed in bracketed \
                paste (ESC[200~ … ESC[201~]), so the lines of a multi-line text arrive as \
                text rather than each running on its own. Never auto-submits"
    )]
    pub paste: bool,

    #[arg(
        long,
        help = "Explicitly inject bytes into an interactive PTY (fail-closed unless authorized)"
    )]
    pub inject_pty: bool,

    #[arg(
        long,
        help = "Submit after draft or PTY injection (enforces draft_wait & alt-screen guard)"
    )]
    pub submit: bool,

    #[arg(
        long,
        help = "Deliver a structured draft to a sendable TSP surface or editable Block"
    )]
    pub draft: bool,

    #[arg(
        long,
        value_name = "SECRET",
        help = "Revocable scoped PTY injection authorization token secret"
    )]
    pub pty_token: Option<String>,

    #[arg(
        long,
        value_name = "UUID",
        help = "Approved live controller confirmation ID"
    )]
    pub confirm_id: Option<String>,

    #[arg(
        long,
        value_name = "MS",
        help = "Quiescence wait in milliseconds before --submit"
    )]
    pub draft_wait_ms: Option<u64>,

    #[arg(
        long,
        help = "Explicitly allow --submit while the terminal is in alt-screen"
    )]
    pub allow_alt_screen: bool,

    #[arg(long, value_name = "KIND", help = "Optional Inbox message kind")]
    pub kind: Option<String>,
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    #[arg(
        value_name = "BLOCK_ID",
        help = "Block to watch; defaults to $LYREL_BLOCK_ID"
    )]
    pub target: Option<String>,

    #[arg(
        long,
        value_name = "SECS",
        help = "Wait at most this many seconds and exit 124 on timeout; without \
                --timeout the wait runs indefinitely"
    )]
    pub timeout: Option<u64>,

    #[arg(
        long,
        value_name = "CURSOR",
        help = "Atomic event cursor to resume from"
    )]
    pub since_cursor: Option<u64>,

    #[arg(
        long,
        value_name = "EVENT,...",
        value_delimiter = ',',
        help = "Lifecycle event filter (any, process_exited, turn_completed, block_closed, terminal_hibernated)"
    )]
    pub filter: Vec<String>,
}

#[derive(Debug, Args)]
pub struct CaptureArgs {
    #[arg(
        value_name = "BLOCK_ID",
        help = "Block to read; defaults to $LYREL_BLOCK_ID"
    )]
    pub target: Option<String>,

    #[arg(
        long,
        help = "Print the whole scrollback ring; the ring splits into segments on resize, \
                and without this flag only the last segment is printed (for a \
                never-resized pane the two are identical)"
    )]
    pub scrollback: bool,

    // "How did the last command end?" is the common question, and answering it
    // meant `| tail -n 5` — a pipe that only exists to throw most of the answer
    // away, and one more thing a script has to have on PATH (Windows does not).
    // The trim is the last thing that happens, after the grid has decided what
    // a line even is: a wrapped line is one line to the grid and three to a
    // byte counter, so trimming earlier would answer a different question than
    // the one the flag composes with.
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u64).range(1..),
        help = "Keep only the last N lines of the answer, the way `tail -n N` would"
    )]
    pub tail: Option<u64>,
}

#[derive(Debug, Args)]
pub struct PreviewArgs {
    #[arg(
        value_name = "URL_OR_PATH",
        help = "Absolute http(s) URL, .html/.htm/.xhtml file path, or file:// HTML URI; \
                non-HTML local files, `about:blank` and other schemes are refused"
    )]
    pub url: String,

    #[arg(
        long,
        value_name = "%PANE",
        help = "Pane whose workspace receives the preview; defaults to $LYREL_PANE inside a \
                lyrel shell. The pane also names the agent an explicit share returns to."
    )]
    pub pane: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum WsCmd {
    #[command(about = "Every workspace on this machine")]
    Ls,

    #[command(about = "One workspace as a tree: tabs, splits, panes")]
    Tree {
        #[arg(value_name = "WORKSPACE")]
        ws: Option<String>,
    },

    #[command(about = "Create an empty workspace")]
    New {
        #[arg(value_name = "NAME")]
        name: Option<String>,
    },

    #[command(about = "End the shells in a workspace, keeping its layout")]
    Stop {
        #[arg(value_name = "WORKSPACE")]
        ws: String,
    },

    #[command(about = "Delete the workspace and hang up its panes")]
    Rm {
        #[arg(value_name = "WORKSPACE")]
        ws: String,
    },

    #[command(about = "Become the workspace's controlling client")]
    Attach {
        #[arg(value_name = "WORKSPACE")]
        ws: String,
    },

    #[command(about = "Let go without interrupting anything")]
    Detach {
        #[arg(value_name = "WORKSPACE")]
        ws: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TabCmd {
    #[command(about = "Tabs of a workspace")]
    Ls {
        #[arg(value_name = "WORKSPACE")]
        ws: Option<String>,
    },

    #[command(about = "Add a tab with a fresh shell, or around a pane already running")]
    New {
        #[arg(value_name = "WORKSPACE")]
        ws: Option<String>,
        #[arg(
            long,
            value_name = "DIR",
            help = "Working directory for the tab's shell"
        )]
        cwd: Option<String>,

        // The recovery half of `pane ls --all`. Until this existed, a pane that
        // came out from under its tab — an interrupted `run`, or a client that
        // closed tabs whose shells were still alive (#716) — could only be
        // listed and killed. The shell is fine; it just has no tab, and
        // `TabCreate` has always been able to take an existing pane id.
        #[arg(
            long,
            value_name = "%PANE",
            help = "Re-home a pane that is already running instead of spawning a shell — \
                    for the orphans `lyrel pane ls --all` lists. Defaults the workspace to \
                    the one the pane was spawned for"
        )]
        pane: Option<String>,

        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = "true",
            default_value_t = false,
            action = clap::ArgAction::Set,
            help = "Move keyboard focus to the new tab in an attached GUI (default: false)"
        )]
        focus: bool,
    },

    #[command(about = "Close a tab and every pane in it")]
    Close {
        #[arg(value_name = "@TAB")]
        tab: String,
    },

    #[command(about = "Name or rename a tab")]
    Rename {
        #[arg(value_name = "@TAB")]
        tab: String,
        #[arg(value_name = "NAME")]
        name: String,
    },

    #[command(about = "Move a tab to another position in its workspace")]
    Move {
        #[arg(value_name = "@TAB")]
        tab: String,
        #[arg(value_name = "INDEX")]
        index: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorktreeCmd {
    #[command(
        about = "Create a worktree under <repo>/.lyrel/worktrees, open a tab there, and run \
                 .lyrel/setup then the agent in it; print the path",
        long_about = "Create a worktree under <repo>/.lyrel/worktrees, open a tab there, and \
                      run .lyrel/setup then the agent in it; print the path.\n\n\
                      Gitignored files listed in .worktreeinclude are copied over first \
                      (copy-on-write where the filesystem can). The setup script gets \
                      LYREL_ROOT_PATH, LYREL_WORKTREE_PATH, LYREL_WORKTREE_NAME and LYREL_PORT, \
                      the first of ten ports this worktree has to itself."
    )]
    New {
        #[arg(
            value_name = "NAME",
            help = "Directory name (default: a fresh two-word name)"
        )]
        name: Option<String>,
        #[arg(long, value_name = "BRANCH", help = "Branch to create (default: NAME)")]
        branch: Option<String>,
        #[arg(
            long,
            value_name = "REF",
            help = "Start point (default: the remote's default branch, fetched first)"
        )]
        from: Option<String>,
        #[arg(
            long,
            value_name = "AGENT",
            help = "Agent to start after setup: claude, codex, …"
        )]
        agent: Option<String>,
        #[arg(
            long,
            value_name = "TEXT",
            requires = "agent",
            help = "The agent's first message (claude, codex and gemini take one)"
        )]
        task: Option<String>,
        #[arg(long, help = "Do not run .lyrel/setup")]
        no_setup: bool,
        #[arg(
            long,
            value_name = "WORKSPACE",
            help = "Workspace for the tab (default: this one)"
        )]
        ws: Option<String>,
        #[arg(
            long,
            value_name = "DIR",
            help = "Repository to branch (default: the current directory)"
        )]
        repo: Option<std::path::PathBuf>,
    },

    #[command(about = "Checkouts of the repository here; lyrel's are marked")]
    Ls {
        #[arg(
            long,
            value_name = "DIR",
            help = "Repository (default: the current directory)"
        )]
        repo: Option<std::path::PathBuf>,
    },

    #[command(
        about = "Remove a lyrel worktree and its branch if merged; its last state stays under \
                 refs/lyrel/trash/<name>"
    )]
    Rm {
        #[arg(value_name = "NAME|PATH")]
        target: String,
        #[arg(
            long,
            help = "Remove even with uncommitted changes (they are still snapshotted)"
        )]
        force: bool,
        #[arg(long, help = "Close the panes still working in it first")]
        close_panes: bool,
        #[arg(
            long,
            value_name = "DIR",
            help = "Repository (default: the current directory)"
        )]
        repo: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PaneCmd {
    #[command(about = "Panes of a workspace, or of the whole machine")]
    Ls {
        #[arg(value_name = "WORKSPACE")]
        ws: Option<String>,

        #[arg(
            long,
            conflicts_with = "ws",
            help = "Every pane the Lyrel runtime runs, including ones no workspace holds \
                    (an interrupted `run` leaves those behind)"
        )]
        all: bool,
    },

    #[command(about = "Split a pane in two")]
    Split(SplitArgs),

    #[command(about = "Close panes; their shells are hung up")]
    Close {
        #[arg(value_name = "%PANE", help = "Panes to close; defaults to $LYREL_PANE")]
        targets: Vec<String>,

        // `pane ls --all` has been able to *show* the panes an interrupted
        // `run` leaves behind for a while, and the only way to act on that was
        // to read ids off the table and close them one at a time. The CLI
        // creates these; it should be able to clear them.
        #[arg(
            long,
            conflicts_with = "targets",
            help = "Close every pane no workspace holds — what an interrupted `run` \
                    leaves behind. Lists them; pass --json for the ids"
        )]
        orphans: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MachineCmd {
    #[command(about = "This machine and every linked remote")]
    Ls,

    #[command(about = "Open a link to a machine from an SSH profile")]
    Connect {
        #[arg(value_name = "PROFILE")]
        profile: String,
    },

    #[command(about = "Drop the link; the remote Lyrel runtime keeps running")]
    Disconnect {
        #[arg(id = "disconnect_target", value_name = "MACHINE")]
        machine: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum RuntimeCmd {
    #[command(about = "Start the Lyrel runtime on this machine")]
    Start,

    #[command(about = "Stop the Lyrel runtime; sessions end")]
    Stop,

    #[command(about = "Restart in place; sessions keep running (--hard: stop, then start)")]
    Restart {
        #[arg(long, help = "Stop, then start — every session ends")]
        hard: bool,
    },

    #[command(about = "Version, uptime, panes, links")]
    Status,

    #[command(about = "Tail the Lyrel runtime log")]
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SkillAgent {
    Omp,
    Kimi,
    Pi,
    Opencode,
    Hermes,
    Antigravity,
}

impl SkillAgent {
    pub fn into_hook_agent(self) -> lyrel_foundation::core::agent_hooks::HookAgent {
        use lyrel_foundation::core::agent_hooks::HookAgent;
        match self {
            SkillAgent::Omp => HookAgent::OhMyPi,
            SkillAgent::Kimi => HookAgent::Kimi,
            SkillAgent::Pi => HookAgent::Pi,
            SkillAgent::Opencode => HookAgent::OpenCode,
            SkillAgent::Hermes => HookAgent::Hermes,
            SkillAgent::Antigravity => HookAgent::Antigravity,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    #[command(about = "Install or update the embedded Lyrel usage guide on the selected host")]
    Setup(SkillSetupArgs),

    #[command(about = "Show the installation path and status of the Lyrel usage guide")]
    Status(SkillStatusArgs),

    #[command(about = "Print the Lyrel usage guide embedded in this binary")]
    Show(SkillShowArgs),

    #[command(
        about = "Remove the Lyrel-managed usage guide copy without touching foreign or user-modified files"
    )]
    Remove(SkillRemoveArgs),
}

#[derive(Debug, Args)]
pub struct SkillTargetArgs {
    #[arg(
        long,
        value_enum,
        conflicts_with = "project",
        help = "Target a supported agent's dedicated skills directory instead of ~/.agents/skills/lyrel"
    )]
    pub agent: Option<SkillAgent>,

    #[arg(
        long,
        value_name = "DIR",
        num_args = 0..=1,
        default_missing_value = ".",
        conflicts_with = "agent",
        help = "Explicitly target a project's .agents/skills/lyrel directory (defaults to current directory when no DIR is given)"
    )]
    pub project: Option<std::path::PathBuf>,
}

#[derive(Debug, Args)]
pub struct SkillSetupArgs {
    #[command(flatten)]
    pub target: SkillTargetArgs,

    #[arg(long, help = "Preview planned changes without writing anything")]
    pub dry_run: bool,

    #[arg(long, help = "Overwrite user-modified Lyrel-managed files")]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct SkillStatusArgs {
    #[command(flatten)]
    pub target: SkillTargetArgs,

    #[arg(
        long,
        conflicts_with = "agent",
        help = "Inspect the default shared location and all six supported agents' dedicated directories"
    )]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct SkillShowArgs {
    #[arg(
        long,
        value_name = "PATH",
        help = "Show a specific embedded file (default: SKILL.md; e.g. references/commands.md, references/delegation.md)"
    )]
    pub file: Option<String>,
}

#[derive(Debug, Args)]
pub struct SkillRemoveArgs {
    #[command(flatten)]
    pub target: SkillTargetArgs,

    #[arg(long, help = "Preview planned removals without deleting anything")]
    pub dry_run: bool,
}

#[derive(Debug, Subcommand)]
pub enum ForwardCmd {
    #[command(
        about = "Open a listening port or HTTP(S) URL in the desktop system browser (or print its URL with --url-only)"
    )]
    Open(ForwardOpenArgs),

    #[command(
        about = "Ensure a port forward is reachable and print its URL without opening a browser"
    )]
    Share(ForwardShareArgs),
}

#[derive(Debug, Args)]
pub struct ForwardOpenArgs {
    #[arg(
        value_name = "PORT_OR_URL",
        help = "Port number (e.g. 3000) or http(s) URL. When omitted, inspects listening ports in the target pane."
    )]
    pub target: Option<String>,

    #[arg(
        long,
        value_name = "%PANE",
        help = "Pane whose Host and listening ports are used; defaults to $LYREL_PANE inside a lyrel shell"
    )]
    pub pane: Option<String>,

    #[arg(
        long,
        help = "Print the resolved URL without opening a browser (headless / script mode)"
    )]
    pub url_only: bool,

    #[arg(
        long,
        value_name = "CLIENT",
        help = "Desktop client hostname or token to open the browser on when multiple clients are attached"
    )]
    pub client: Option<String>,
}

#[derive(Debug, Args)]
pub struct ForwardShareArgs {
    #[arg(
        value_name = "PORT_OR_URL",
        help = "Port number (e.g. 3000) or localhost URL. When omitted, inspects listening ports in the target pane."
    )]
    pub target: Option<String>,

    #[arg(
        long,
        value_name = "%PANE",
        help = "Pane whose Host and listening ports are used; defaults to $LYREL_PANE inside a lyrel shell"
    )]
    pub pane: Option<String>,

    #[arg(
        long,
        help = "Print only the bare URL (headless / script mode; share never opens a browser)"
    )]
    pub url_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("this invocation is part of the documented grammar")
    }

    #[test]
    fn bare_lyrel_is_the_gui_launcher() {
        let cli = parse(&["lyrel"]);
        assert!(cli.command.is_none(), "no subcommand means launch the GUI");
        assert!(cli.path.is_none());
    }

    #[test]
    fn a_path_that_is_not_a_verb_still_launches_the_gui() {
        let cli = parse(&["lyrel", "C:\\Users\\me\\proj"]);
        assert!(cli.command.is_none());
        assert_eq!(
            cli.path.as_deref(),
            Some(std::path::Path::new("C:\\Users\\me\\proj"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_gui_path_preserves_native_windows_arguments() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt as _;

        let native_path =
            OsString::from_wide(&[b'C' as u16, b':' as u16, b'\\' as u16, 0xD800, b'x' as u16]);
        let cli = Cli::try_parse_from([OsString::from("lyrel"), native_path.clone()])
            .expect("PathBuf arguments accept native Windows strings");

        assert_eq!(cli.path, Some(std::path::PathBuf::from(native_path)));
    }

    #[test]
    fn every_top_level_verb_parses() {
        assert!(matches!(parse(&["lyrel", "ls"]).command, Some(Command::Ls)));
        assert!(matches!(
            parse(&["lyrel", "new"]).command,
            Some(Command::New { path: None, .. })
        ));
        assert!(matches!(
            parse(&["lyrel", "new", "C:\\proj"]).command,
            Some(Command::New { path: Some(p), .. }) if p == "C:\\proj"
        ));
        assert!(matches!(
            parse(&["lyrel", "agents"]).command,
            Some(Command::Agents { all: false })
        ));
        assert!(matches!(
            parse(&["lyrel", "agents", "--all"]).command,
            Some(Command::Agents { all: true })
        ));
        assert!(matches!(
            parse(&["lyrel", "events"]).command,
            Some(Command::Events)
        ));
        assert!(matches!(
            parse(&["lyrel", "status"]).command,
            Some(Command::Status)
        ));
        assert!(matches!(
            parse(&["lyrel", "doctor"]).command,
            Some(Command::Doctor)
        ));
        assert!(matches!(
            parse(&["lyrel", "procs", "%3"]).command,
            Some(Command::Procs { target: Some(t) }) if t == "%3"
        ));
    }

    #[test]
    fn run_takes_the_command_after_a_double_dash() {
        let cli = parse(&["lyrel", "run", "--", "cargo", "test", "--keep"]);
        let Some(Command::Run(args)) = cli.command else {
            panic!("run did not parse");
        };
        assert_eq!(args.cmd, vec!["cargo", "test", "--keep"]);
        assert!(
            !args.keep,
            "--keep after -- belongs to the child, not to lyrel"
        );

        let cli = parse(&["lyrel", "run", "--keep", "--cwd", "C:\\proj", "--", "make"]);
        let Some(Command::Run(args)) = cli.command else {
            panic!("run did not parse");
        };
        assert!(args.keep);
        assert_eq!(args.cwd.as_deref(), Some("C:\\proj"));
        assert_eq!(args.cmd, vec!["make"]);
    }

    #[test]
    fn run_without_a_command_is_a_usage_error() {
        let err = Cli::try_parse_from(["lyrel", "run"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn split_requires_exactly_one_axis() {
        let cli = parse(&["lyrel", "split", "--v"]);
        let Some(Command::Split(args)) = cli.command else {
            panic!("split did not parse");
        };
        assert!(args.vertical && !args.horizontal);
        assert!(
            args.target.is_none(),
            "the block comes from $LYREL_BLOCK_ID"
        );
        assert_eq!(args.ratio, 5000, "even split is the default");

        let cli = parse(&[
            "lyrel",
            "pane",
            "split",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--h",
            "--ratio",
            "3000",
        ]);
        let Some(Command::Pane(PaneCmd::Split(args))) = cli.command else {
            panic!("pane split did not parse");
        };
        assert!(args.horizontal);
        assert_eq!(
            args.target.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
        assert_eq!(args.ratio, 3000);

        let err = Cli::try_parse_from(["lyrel", "split", "--v", "--ratio", "1000"]).unwrap_err();
        assert_eq!(err.exit_code(), 2, "ratio below 1500 bps is a usage error");
        let err = Cli::try_parse_from(["lyrel", "split", "--v", "--ratio", "9000"]).unwrap_err();
        assert_eq!(err.exit_code(), 2, "ratio above 8500 bps is a usage error");

        let err = Cli::try_parse_from(["lyrel", "split", "%1"]).unwrap_err();
        assert_eq!(
            err.kind(),
            ErrorKind::MissingRequiredArgument,
            "an axis must be chosen"
        );
        let err = Cli::try_parse_from(["lyrel", "split", "--h", "--v"]).unwrap_err();
        assert_eq!(
            err.kind(),
            ErrorKind::ArgumentConflict,
            "the two axes exclude each other"
        );
    }

    #[test]
    fn send_takes_an_optional_address_then_text() {
        let cli = parse(&[
            "lyrel",
            "send",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "make -j8",
            "--enter",
        ]);
        let Some(Command::Send(args)) = cli.command else {
            panic!("send did not parse");
        };
        assert_eq!(
            args.first.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
        assert_eq!(args.second.as_deref(), Some("make -j8"));
        assert!(args.enter);

        let cli = parse(&["lyrel", "send", "make -j8"]);
        let Some(Command::Send(args)) = cli.command else {
            panic!("send did not parse");
        };
        assert_eq!(args.first.as_deref(), Some("make -j8"));
        assert!(args.second.is_none());
    }

    /// `--key` is the reason TEXT became optional: `send <block> --key C-c` has an
    /// address and no text, which every other shape would read as a mistake.
    #[test]
    fn send_accepts_keys_with_or_without_text() {
        let cli = parse(&[
            "lyrel",
            "send",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--key",
            "C-c",
        ]);
        let Some(Command::Send(args)) = cli.command else {
            panic!("send did not parse");
        };
        assert_eq!(
            args.first.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
        assert!(args.second.is_none());
        assert_eq!(args.keys.len(), 1);
        assert_eq!(args.keys[0].bytes, vec![0x03]);

        // A sequence keeps the order it was written in — that is the whole
        // point for a menu that has to be walked down and then confirmed.
        let cli = parse(&["lyrel", "send", "--key", "down", "--key", "enter"]);
        let Some(Command::Send(args)) = cli.command else {
            panic!("send did not parse");
        };
        assert!(args.first.is_none(), "the block comes from $LYREL_BLOCK_ID");
        let names: Vec<&str> = args.keys.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(names, vec!["down", "enter"]);

        // An unknown key is a usage error, caught before anything is sent —
        // half a key sequence in a live pane is worse than none.
        let err = Cli::try_parse_from(["lyrel", "send", "--key", "f7"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn every_ws_verb_parses() {
        assert!(matches!(
            parse(&["lyrel", "ws", "ls"]).command,
            Some(Command::Ws(WsCmd::Ls))
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "tree", "api"]).command,
            Some(Command::Ws(WsCmd::Tree { ws: Some(w) })) if w == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "new", "api"]).command,
            Some(Command::Ws(WsCmd::New { name: Some(n) })) if n == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "stop", "api"]).command,
            Some(Command::Ws(WsCmd::Stop { ws })) if ws == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "rm", "api"]).command,
            Some(Command::Ws(WsCmd::Rm { ws })) if ws == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "attach", "api"]).command,
            Some(Command::Ws(WsCmd::Attach { ws })) if ws == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "ws", "detach", "api"]).command,
            Some(Command::Ws(WsCmd::Detach { ws })) if ws == "api"
        ));
    }

    #[test]
    fn every_tab_verb_parses() {
        assert!(matches!(
            parse(&["lyrel", "tab", "ls", "api"]).command,
            Some(Command::Tab(TabCmd::Ls { ws: Some(w) })) if w == "api"
        ));
        assert!(matches!(
            parse(&["lyrel", "tab", "new", "api", "--cwd", "C:\\proj"]).command,
            Some(Command::Tab(TabCmd::New { ws: Some(w), cwd: Some(c), pane: None, focus: false }))
                if w == "api" && c == "C:\\proj"
        ));
        assert!(matches!(
            parse(&["lyrel", "tab", "new", "--pane", "%37"]).command,
            Some(Command::Tab(TabCmd::New { ws: None, cwd: None, pane: Some(p), focus: false })) if p == "%37"
        ));
        assert!(matches!(
            parse(&["lyrel", "tab", "close", "@7"]).command,
            Some(Command::Tab(TabCmd::Close { tab })) if tab == "@7"
        ));
        assert!(matches!(
            parse(&["lyrel", "tab", "rename", "@7", "build"]).command,
            Some(Command::Tab(TabCmd::Rename { tab, name })) if tab == "@7" && name == "build"
        ));
        assert!(matches!(
            parse(&["lyrel", "tab", "move", "@7", "0"]).command,
            Some(Command::Tab(TabCmd::Move { tab, index: 0 })) if tab == "@7"
        ));
    }

    #[test]
    fn every_pane_verb_parses() {
        assert!(matches!(
            parse(&["lyrel", "pane", "ls"]).command,
            Some(Command::Pane(PaneCmd::Ls {
                ws: None,
                all: false
            }))
        ));
        assert!(matches!(
            parse(&["lyrel", "pane", "close", "%9"]).command,
            Some(Command::Pane(PaneCmd::Close { targets, orphans: false })) if targets == ["%9"]
        ));
        // Several at once, because a cleanup usually has more than one thing
        // to clean up — and the whole registry with `--orphans`.
        assert!(matches!(
            parse(&["lyrel", "pane", "close", "%9", "%10"]).command,
            Some(Command::Pane(PaneCmd::Close { targets, .. })) if targets == ["%9", "%10"]
        ));
        assert!(matches!(
            parse(&["lyrel", "pane", "close", "--orphans"]).command,
            Some(Command::Pane(PaneCmd::Close { targets, orphans: true })) if targets.is_empty()
        ));
        // Naming panes *and* asking for every orphan is a contradiction: which
        // set did the caller mean? Refuse rather than pick one.
        let err = Cli::try_parse_from(["lyrel", "pane", "close", "%9", "--orphans"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }

    #[test]
    fn every_machine_and_server_verb_parses() {
        assert!(matches!(
            parse(&["lyrel", "machine", "ls"]).command,
            Some(Command::Machine(MachineCmd::Ls))
        ));
        assert!(matches!(
            parse(&["lyrel", "machine", "connect", "devbox"]).command,
            Some(Command::Machine(MachineCmd::Connect { profile })) if profile == "devbox"
        ));
        let disconnect = parse(&["lyrel", "machine", "disconnect", "devbox"]);
        assert_eq!(disconnect.machine, None);
        assert!(matches!(
            disconnect.command,
            Some(Command::Machine(MachineCmd::Disconnect { machine })) if machine == "devbox"
        ));
        for (verb, want) in [
            ("start", RuntimeCmd::Start),
            ("stop", RuntimeCmd::Stop),
            ("restart", RuntimeCmd::Restart { hard: false }),
            ("status", RuntimeCmd::Status),
            ("logs", RuntimeCmd::Logs),
        ] {
            let cli = parse(&["lyrel", "runtime", verb]);
            let Some(Command::Runtime(got)) = cli.command else {
                panic!("runtime {verb} did not parse");
            };
            assert_eq!(
                std::mem::discriminant(&got),
                std::mem::discriminant(&want),
                "runtime {verb} parsed as the wrong verb"
            );

            // Hidden compatibility alias `lyrel server` still parses identically.
            let alias = parse(&["lyrel", "server", verb]);
            let Some(Command::Server(alias_got)) = alias.command else {
                panic!("hidden alias server {verb} did not parse");
            };
            assert_eq!(
                std::mem::discriminant(&alias_got),
                std::mem::discriminant(&want),
                "hidden alias server {verb} parsed as the wrong verb"
            );
        }
        assert!(matches!(
            parse(&["lyrel", "runtime", "restart", "--hard"]).command,
            Some(Command::Runtime(RuntimeCmd::Restart { hard: true }))
        ));
        assert!(matches!(
            parse(&["lyrel", "server", "restart", "--hard"]).command,
            Some(Command::Server(RuntimeCmd::Restart { hard: true }))
        ));

        // Top-level `--help` documents `runtime`, hides `server`, and contains no transitional
        // "Next runtime" or "Next v3" phrasing.
        use clap::CommandFactory;
        let help = Cli::command().render_long_help().to_string();
        assert!(
            help.contains("runtime"),
            "top-level help must list `runtime`"
        );
        assert!(
            !help
                .lines()
                .any(|line| line.trim_start().starts_with("server")),
            "top-level help must hide the compatibility `server` alias:\n{help}"
        );
        assert!(
            !help.contains("Next runtime") && !help.contains("Next v3"),
            "top-level help must not contain transitional Next phrasing:\n{help}"
        );
    }

    #[test]
    fn global_flags_are_accepted_anywhere() {
        let cli = parse(&["lyrel", "-m", "devbox", "ls", "--json"]);
        assert_eq!(cli.machine.as_deref(), Some("devbox"));
        assert!(cli.json);
        assert!(matches!(cli.command, Some(Command::Ls)));

        let cli = parse(&["lyrel", "ws", "ls", "-q", "-m", "devbox"]);
        assert!(cli.quiet);
        assert_eq!(cli.machine.as_deref(), Some("devbox"));

        let cli = parse(&[
            "lyrel",
            "capture",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--scrollback",
            "--json",
        ]);
        assert!(cli.json);
        let Some(Command::Capture(args)) = cli.command else {
            panic!("capture did not parse");
        };
        assert!(args.scrollback);
        assert_eq!(
            args.target.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
    }

    #[test]
    fn capture_renders_grid_text_and_composes_scrollback_with_tail() {
        // Output is always the replayed terminal grid text; the retired
        // `--plain` switch is gone from the grammar entirely.
        let err = Cli::try_parse_from(["lyrel", "capture", "--plain"]).unwrap_err();
        assert_eq!(err.exit_code(), 2, "--plain is no longer a flag");

        let Some(Command::Capture(args)) = parse(&["lyrel", "capture"]).command else {
            panic!("capture did not parse");
        };
        assert!(!args.scrollback);
        assert_eq!(args.tail, None);
        assert!(
            args.target.is_none(),
            "the block comes from $LYREL_BLOCK_ID"
        );

        let Some(Command::Capture(args)) = parse(&[
            "lyrel",
            "capture",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--scrollback",
            "--tail",
            "5",
        ])
        .command
        else {
            panic!("capture did not parse");
        };
        assert!(args.scrollback);
        assert_eq!(args.tail, Some(5));
    }

    #[test]
    fn wait_accepts_only_the_atomic_cursor_contract() {
        let Some(Command::Wait(args)) = parse(&[
            "lyrel",
            "wait",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--since-cursor",
            "7",
            "--filter",
            "process_exited,turn_completed",
            "--timeout",
            "30",
        ])
        .command
        else {
            panic!("wait did not parse");
        };
        assert_eq!(
            args.target.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
        assert_eq!(args.since_cursor, Some(7));
        assert_eq!(args.filter, vec!["process_exited", "turn_completed"]);
        assert_eq!(args.timeout, Some(30));

        // The retired one-generation polling flags are gone: every remaining
        // option is genuinely honored.
        for ghost in [
            vec!["lyrel", "wait", "--until", "done"],
            vec!["lyrel", "wait", "--changed"],
            vec!["lyrel", "wait", "--interval", "500"],
        ] {
            let err = Cli::try_parse_from(&ghost).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{ghost:?} should be a usage error");
        }
    }

    #[test]
    fn capture_tail_takes_a_count_and_refuses_zero() {
        let Some(Command::Capture(args)) = parse(&[
            "lyrel",
            "capture",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--tail",
            "5",
        ])
        .command
        else {
            panic!("capture did not parse");
        };
        assert_eq!(args.tail, Some(5));

        let Some(Command::Capture(args)) =
            parse(&["lyrel", "capture", "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001"]).command
        else {
            panic!("capture did not parse");
        };
        assert_eq!(args.tail, None, "the whole answer stays the default");

        // A tail of nothing is a mistake, not a request for an empty string —
        // and it would read as a blank pane, which is the very ambiguity #841
        // is about.
        for bad in [
            vec![
                "lyrel",
                "capture",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "--tail",
                "0",
            ],
            vec![
                "lyrel",
                "capture",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "--tail",
                "-1",
            ],
            vec![
                "lyrel",
                "capture",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "--tail",
                "lots",
            ],
        ] {
            let err = Cli::try_parse_from(&bad).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{bad:?} should be a usage error");
        }
    }

    #[test]
    fn usage_errors_exit_with_code_2() {
        let err = Cli::try_parse_from(["lyrel", "ws", "frobnicate"]).unwrap_err();
        assert_eq!(
            err.exit_code(),
            2,
            "clap's usage-error exit code is the CLI contract"
        );
        let err = Cli::try_parse_from(["lyrel", "tab", "move", "@7", "not-a-number"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn exec_takes_an_address_then_the_command_after_the_separator() {
        let Some(Command::Exec(args)) = parse(&[
            "lyrel",
            "exec",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--timeout",
            "5",
            "--",
            "make",
            "--raw",
        ])
        .command
        else {
            panic!("exec did not parse");
        };
        assert_eq!(
            args.target.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );
        assert_eq!(args.timeout, Some(5));
        assert!(!args.raw, "after `--` a flag belongs to the command");
        assert_eq!(args.cmd, ["make", "--raw"]);

        let Some(Command::Exec(args)) = parse(&["lyrel", "exec", "--", "ls"]).command else {
            panic!("exec without an address did not parse");
        };
        assert_eq!(
            args.target, None,
            "the block then comes from $LYREL_BLOCK_ID"
        );

        let err = Cli::try_parse_from(["lyrel", "exec", "%3"]).unwrap_err();
        assert_eq!(err.exit_code(), 2, "a command is required");
    }

    #[test]
    fn send_reads_its_text_from_one_place() {
        let Some(Command::Send(args)) = parse(&[
            "lyrel",
            "send",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--stdin",
            "--paste",
        ])
        .command
        else {
            panic!("send --stdin did not parse");
        };
        assert!(args.stdin && args.paste);
        assert_eq!(
            args.first.as_deref(),
            Some("9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001")
        );

        // A pasted block never auto-submits, so --enter is a contradiction.
        let err = Cli::try_parse_from([
            "lyrel",
            "send",
            "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
            "--paste",
            "--enter",
        ])
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);

        for bad in [
            vec![
                "lyrel",
                "send",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "text",
                "--stdin",
            ],
            vec![
                "lyrel",
                "send",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "text",
                "--from-file",
                "f",
            ],
            vec![
                "lyrel",
                "send",
                "9b7b2412-4d1c-4f98-b1a6-3ad6a6a0b001",
                "--stdin",
                "--from-file",
                "f",
            ],
        ] {
            let err = Cli::try_parse_from(&bad).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{bad:?} should be a usage error");
        }
    }
}

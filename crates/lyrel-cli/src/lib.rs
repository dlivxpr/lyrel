//! Single multi-role `lyrel` binary library.
//!
//! Dispatches:
//! - Ultra-fast fail-open `hooks <agent> <event>` / `--hook` (always exits `0` silently).
//! - `--daemon` (Supervisor/Worker, with optional `--web-dir`) and internal self-spawn `daemon --worker`.
//! - `--terminal-worker` (`--launch` / `--serve`).
//! - `--speech-worker`.
//! - Full `clap` CLI frontend (`daemon`, top-level shortcuts, `onboard`).

pub mod cli;
pub mod commands;
pub mod daemon_rpc_client;
pub mod exit_code;
pub mod host_keys;
pub mod output;
pub mod signal;

use std::path::PathBuf;

use clap::Parser;
use clap::error::ErrorKind;
use lyrel_daemon::paths::{default_port, resolve_lyrel_home};
use lyrel_daemon::supervisor::{SupervisorConfig, WorkerConfig, run_supervisor, run_worker};

use crate::cli::{Cli, Commands, DaemonCommand, OnboardArgs};
use crate::commands::agent::{
    cmd_agent, cmd_agent_archive, cmd_agent_attach, cmd_agent_delete, cmd_agent_import,
    cmd_agent_inspect, cmd_agent_logs, cmd_agent_ls, cmd_agent_run, cmd_agent_send, cmd_agent_stop,
    cmd_agent_wait,
};
use crate::commands::daemon::{
    cmd_daemon_config, cmd_daemon_pair, cmd_daemon_reload, cmd_daemon_restart, cmd_daemon_run,
    cmd_daemon_set_password, cmd_daemon_start, cmd_daemon_status, cmd_daemon_stop, cmd_onboard,
    resolve_home,
};
use crate::commands::open_dir::{classify_implicit_dir, dispatch_open_project};
use crate::commands::terminal_script::{cmd_script, cmd_terminal};
use crate::commands::workspace_project::{cmd_clone, cmd_project, cmd_workspace, cmd_worktree};
use crate::commands::{access_auth, host_hub, plugin, provider_usage, schedule_heartbeat, speech};
use crate::exit_code::{CliError, EXIT_OK, EXIT_SIGINT, EXIT_USAGE};
use crate::output::{OutputContext, OutputFormat};
use crate::signal::{install_sigint_handler, is_interrupted};

/// Fast-path dispatcher executed before `clap` parsing so `hooks` and internal worker roles
/// incur zero CLI-parser overhead.
pub fn dispatch_fast_path(args: &[String]) -> Option<i32> {
    let first = args.first().map(String::as_str)?;
    match first {
        "hooks" | "--hook" => Some(run_hooks_fast_path(&args[1..])),
        "--terminal-worker" => {
            if let Err(msg) = lyrel_terminal_worker::dispatch_cli(&args[1..]) {
                eprintln!("{msg}");
                Some(exit_code::EXIT_ERROR)
            } else {
                Some(EXIT_OK)
            }
        }
        // Self-spawn compatibility when `lyrel-terminal-worker` launcher copies `lyrel` into
        // `$LYREL_HOME/terminal-worker/<ver>-<hash>/` and invokes `--serve` / `--launch` directly.
        "--serve" | "--launch" => {
            if let Err(msg) = lyrel_terminal_worker::dispatch_cli(args) {
                eprintln!("{msg}");
                Some(exit_code::EXIT_ERROR)
            } else {
                Some(EXIT_OK)
            }
        }
        "--speech-worker" => {
            if let Err(msg) = lyrel_daemon::speech::local_worker::run_speech_worker_cli(&args[1..])
            {
                eprintln!("{msg}");
                Some(exit_code::EXIT_ERROR)
            } else {
                Some(EXIT_OK)
            }
        }
        "--daemon" => Some(run_daemon_role(&args[1..])),
        // Self-spawn compatibility for `lyrel_daemon::supervisor::spawn_and_await_worker`.
        "daemon" if args.iter().any(|a| a == "--worker") => Some(run_daemon_role(&args[1..])),
        _ => None,
    }
}

/// Runs the complete `lyrel` CLI against `args` (excluding `argv[0]`) and returns an exit code.
pub fn run_cli(args: &[String]) -> i32 {
    if let Some(code) = dispatch_fast_path(args) {
        return code;
    }

    install_sigint_handler();
    let out_hint = detect_output_hint(args);

    // Clap overwrites global `ArgAction::Append` flags when passed both before and after a
    // subcommand (`--host A status --host B`), so count raw occurrences explicitly first.
    if count_host_flags(args) > 1 {
        out_hint.print_error(&CliError::ambiguous_target(
            "multiple --host flags provided; specify at most one target host",
        ));
        return EXIT_USAGE;
    }

    // Implicit `<dir>` classifier: when the first non-flag positional arg is not a known
    // command/alias and points to an existing directory, route through `open-project` wakeup.
    if let Some(raw_dir) = classify_implicit_dir(args) {
        return match dispatch_open_project(&raw_dir, &out_hint) {
            Ok(()) => {
                if is_interrupted() {
                    EXIT_SIGINT
                } else {
                    EXIT_OK
                }
            }
            Err(err) => {
                out_hint.print_error(&err);
                err.exit_code
            }
        };
    }

    let argv = std::iter::once("lyrel".to_owned()).chain(args.iter().cloned());
    let parsed = match Cli::try_parse_from(argv) {
        Ok(cli) => cli,
        Err(err) => match err.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                let _ = err.print();
                return EXIT_OK;
            }
            _ => {
                if out_hint.format != OutputFormat::Table {
                    out_hint.print_error(&CliError::usage("INVALID_ARGS", err.to_string().trim()));
                } else {
                    let _ = err.print();
                }
                return EXIT_USAGE;
            }
        },
    };

    let out = match OutputContext::from_flags(
        parsed.format,
        parsed.json,
        parsed.quiet,
        parsed.no_headers,
        parsed.no_color,
    ) {
        Ok(o) => o,
        Err(err) => {
            out_hint.print_error(&err);
            return err.exit_code;
        }
    };
    match execute_parsed(parsed, &out) {
        Ok(code) => {
            if is_interrupted() {
                EXIT_SIGINT
            } else {
                code
            }
        }
        Err(err) => {
            if is_interrupted() || err.exit_code == EXIT_SIGINT {
                EXIT_SIGINT
            } else {
                out.print_error(&err);
                err.exit_code
            }
        }
    }
}

fn execute_parsed(cli: Cli, out: &OutputContext) -> Result<i32, CliError> {
    let host_override = resolve_host_override(&cli.host)?;
    let home = resolve_home(cli.home)?;

    if cli.command.is_some() && (cli.relay || cli.no_relay) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "--relay and --no-relay can only be used with `onboard` or default invocation",
        ));
    }

    let host_ref = host_override.as_deref();
    match cli.command {
        None => cmd_onboard(
            &home,
            &OnboardArgs {
                relay: cli.relay,
                no_relay: cli.no_relay,
                listen: None,
                web_dir: None,
            },
            out,
        )
        .map(|()| EXIT_OK),
        Some(Commands::Onboard(args)) => cmd_onboard(&home, &args, out).map(|()| EXIT_OK),
        Some(Commands::Agent { command }) => {
            cmd_agent(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Workspace { command }) => {
            cmd_workspace(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        // COMPAT(worktreeCli): remove after 2027-01-17
        Some(Commands::Worktree { command }) => {
            cmd_worktree(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Project { command }) => {
            cmd_project(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Terminal { command }) => {
            cmd_terminal(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Script { command }) => {
            cmd_script(&home, host_ref, &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Clone(args)) => cmd_clone(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Ls(args)) => cmd_agent_ls(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Run(args)) => cmd_agent_run(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Import(args)) => {
            cmd_agent_import(&home, host_ref, &args, out).map(|()| EXIT_OK)
        }
        Some(Commands::Attach(args)) => {
            cmd_agent_attach(&home, host_ref, &args, out).map(|()| EXIT_OK)
        }
        Some(Commands::Logs(args)) => cmd_agent_logs(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Stop(args)) => cmd_agent_stop(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Delete(args)) => {
            cmd_agent_delete(&home, host_ref, &args, out).map(|()| EXIT_OK)
        }
        Some(Commands::Send(args)) => cmd_agent_send(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Inspect(args)) => {
            cmd_agent_inspect(&home, host_ref, &args, out).map(|()| EXIT_OK)
        }
        Some(Commands::Wait(args)) => cmd_agent_wait(&home, host_ref, &args, out).map(|()| EXIT_OK),
        Some(Commands::Archive(args)) => {
            cmd_agent_archive(&home, host_ref, &args, out).map(|()| EXIT_OK)
        }
        Some(Commands::Start(args)) => cmd_daemon_start(&home, &args, out).map(|()| EXIT_OK),
        Some(Commands::Status(_)) => cmd_daemon_status(&home, host_ref, out).map(|()| EXIT_OK),
        Some(Commands::Restart(args)) => cmd_daemon_restart(&home, &args, out).map(|()| EXIT_OK),
        Some(Commands::Reload(args)) => cmd_daemon_reload(&home, &args, out).map(|()| EXIT_OK),
        Some(Commands::Pair(args)) => cmd_daemon_pair(&home, &args, out).map(|()| EXIT_OK),
        Some(Commands::Daemon { command }) => match command {
            DaemonCommand::Start(args) => cmd_daemon_start(&home, &args, out),
            DaemonCommand::Run(args) => cmd_daemon_run(&home, &args),
            DaemonCommand::Status(_) => cmd_daemon_status(&home, host_ref, out),
            DaemonCommand::Stop(args) => cmd_daemon_stop(&home, &args, out),
            DaemonCommand::Restart(args) => cmd_daemon_restart(&home, &args, out),
            DaemonCommand::Reload(args) => cmd_daemon_reload(&home, &args, out),
            DaemonCommand::Pair(args) => cmd_daemon_pair(&home, &args, out),
            DaemonCommand::Config { command } => cmd_daemon_config(&home, &command, out),
            DaemonCommand::SetPassword(args) => cmd_daemon_set_password(&home, &args, out),
        }
        .map(|()| EXIT_OK),
        // --- Admin, provider, connectivity, access, plugin, and speech subcommand groups ---
        Some(Commands::Schedule { command }) => {
            schedule_heartbeat::cmd_schedule(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Heartbeat { command }) => {
            schedule_heartbeat::cmd_heartbeat(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Provider { command }) => {
            provider_usage::cmd_provider(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Usage { command }) => {
            provider_usage::cmd_usage(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Host { command }) => {
            host_hub::cmd_host(&home, host_override.as_deref(), &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Hub { command }) => {
            host_hub::cmd_hub(&home, host_override.as_deref(), &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Access { command }) => {
            access_auth::cmd_access(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Auth { command }) => {
            access_auth::cmd_auth(&home, host_override.as_deref(), &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Permit { command }) => {
            access_auth::cmd_permit(&home, host_override.as_deref(), &command, out)
                .map(|()| EXIT_OK)
        }
        Some(Commands::Plugin { command }) => {
            plugin::cmd_plugin(&home, host_override.as_deref(), &command, out).map(|()| EXIT_OK)
        }
        Some(Commands::Speech { command }) => Ok(speech::cmd_speech(&home, &command, out)),
    }
}

fn resolve_host_override(hosts: &[String]) -> Result<Option<String>, CliError> {
    if hosts.len() > 1 {
        return Err(CliError::ambiguous_target(
            "multiple --host flags provided; specify at most one target host",
        ));
    }
    let Some(raw) = hosts.first() else {
        return Ok(None);
    };
    let normalized = host_keys::normalize_host_target(raw)?;
    Ok(Some(normalized))
}

fn run_daemon_role(args: &[String]) -> i32 {
    let res = (|| -> Result<(), String> {
        let home = match flag_value(args, "--home") {
            Some(raw) => PathBuf::from(raw),
            None => resolve_lyrel_home().map_err(|e| e.to_string())?,
        };
        let listen =
            flag_value(args, "--listen").unwrap_or_else(|| format!("127.0.0.1:{}", default_port()));
        let desktop_managed = args.iter().any(|a| a == "--desktop-managed");
        let static_dir = flag_value(args, "--web-dir").map(PathBuf::from);

        if args.iter().any(|a| a == "--worker") {
            let supervisor_ipc = flag_value(args, "--supervisor-ipc")
                .ok_or_else(|| "--supervisor-ipc is required with --worker".to_owned())?;
            let server_id = flag_value(args, "--server-id");
            run_worker(WorkerConfig {
                home,
                listen_addr: listen,
                supervisor_ipc,
                server_id,
                desktop_managed,
                static_dir,
            })
            .map_err(|e| e.to_string())
        } else {
            let cfg = SupervisorConfig::new(home, listen, desktop_managed)
                .map_err(|e| e.to_string())?
                .with_static_dir(static_dir);
            run_supervisor(cfg).map_err(|e| e.to_string())
        }
    })();

    match res {
        Ok(()) => {
            if is_interrupted() {
                EXIT_SIGINT
            } else {
                EXIT_OK
            }
        }
        Err(msg) => {
            eprintln!("{msg}");
            exit_code::EXIT_ERROR
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn detect_output_hint(args: &[String]) -> OutputContext {
    let mut format: Option<OutputFormat> = None;
    let mut json_flag = false;
    let mut quiet = false;
    let mut no_headers = false;
    let mut no_color = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        match arg {
            "--json" => json_flag = true,
            "-q" | "--quiet" => quiet = true,
            "--no-headers" => no_headers = true,
            "--no-color" => no_color = true,
            "-o" | "--format" => {
                if let Some(val) = args.get(i + 1) {
                    format = parse_format_hint(val);
                    i += 2;
                    continue;
                }
            }
            _ => {
                if let Some(val) = arg.strip_prefix("--format=") {
                    format = parse_format_hint(val);
                } else if let Some(val) = arg.strip_prefix("-o=") {
                    format = parse_format_hint(val);
                }
            }
        }
        i += 1;
    }
    let resolved = if json_flag {
        Some(OutputFormat::Json)
    } else {
        format
    };
    OutputContext::from_flags(resolved, false, quiet, no_headers, no_color)
        .unwrap_or_else(|_| OutputContext::detect(json_flag))
}

fn parse_format_hint(raw: &str) -> Option<OutputFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "table" => Some(OutputFormat::Table),
        "json" => Some(OutputFormat::Json),
        "yaml" => Some(OutputFormat::Yaml),
        _ => None,
    }
}

fn count_host_flags(args: &[String]) -> usize {
    let mut count = 0usize;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--host" {
            count += 1;
            i += 2;
            continue;
        }
        if arg.starts_with("--host=") {
            count += 1;
        }
        i += 1;
    }
    count
}

fn run_hooks_fast_path(args: &[String]) -> i32 {
    let _ = std::panic::catch_unwind(|| {
        let has_event_flag = args.iter().any(|a| a == "--event");
        let normalized = if !has_event_flag && args.len() >= 2 && !args[0].starts_with('-') {
            let mut out = vec![
                "--agent".to_owned(),
                args[0].clone(),
                "--event".to_owned(),
                args[1].clone(),
            ];
            out.extend_from_slice(&args[2..]);
            out
        } else if !has_event_flag && args.len() == 1 && !args[0].starts_with('-') {
            vec!["--agent".to_owned(), args[0].clone()]
        } else {
            args.to_vec()
        };
        let _ = lyrel_daemon::terminal_hooks::run_fail_open_hook_cli(&normalized);
    });
    EXIT_OK
}

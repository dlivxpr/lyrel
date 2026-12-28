//! `lyrel-daemon` standalone entrypoint supporting Supervisor/Worker self-spawn and control CLI.

use std::path::PathBuf;
use std::time::Duration;

use lyrel_daemon::ipc::{ControlRequest, ControlResponse, send_control_request};
use lyrel_daemon::paths::{default_port, resolve_lyrel_home};
use lyrel_daemon::pid_lock::read_pid_lock;
use lyrel_daemon::supervisor::{SupervisorConfig, WorkerConfig, run_supervisor, run_worker};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first().map(String::as_str) {
        if first == "--hook" || first == "hooks" {
            let code = lyrel_daemon::terminal_hooks::run_fail_open_hook_cli(&args[1..]);
            std::process::exit(code);
        }
        if first == "--launch" || first == "--serve" {
            if let Err(msg) = lyrel_terminal_worker::dispatch_cli(&args) {
                eprintln!("{msg}");
                std::process::exit(1);
            }
            return;
        }
        if first == "--speech-worker" {
            if let Err(msg) = lyrel_daemon::speech::local_worker::run_speech_worker_cli(&args[1..])
            {
                eprintln!("{msg}");
                std::process::exit(1);
            }
            return;
        }
        if first == "speech" {
            let code = lyrel_daemon::speech::cli::run_speech_cli(&args[1..]);
            std::process::exit(code);
        }
    }
    if let Err(msg) = run(&args) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(
            "Usage: lyrel-daemon <daemon|status|reload|stop|replace-desktop-managed|speech|--hook|--launch|--serve|--speech-worker> [options]"
                .to_owned(),
        );
    };
    let rest = &args[1..];
    match cmd {
        "daemon" => cmd_daemon(rest),
        "status" => cmd_control(rest, ControlRequest::Status),
        "reload" => cmd_control(
            rest,
            ControlRequest::Reload {
                reason: Some("cli_reload".to_owned()),
                keep_terminals: has_flag(rest, "--keep-terminals"),
            },
        ),
        "stop" => cmd_control(
            rest,
            ControlRequest::Stop {
                keep_terminals: has_flag(rest, "--keep-terminals"),
                reason: Some("cli_stop".to_owned()),
            },
        ),
        "replace-desktop-managed" => cmd_control(
            rest,
            ControlRequest::ReplaceDesktopManaged {
                force: has_flag(rest, "--force"),
                keep_terminals: has_flag(rest, "--keep-terminals"),
                reason: Some("cli_replace_desktop_managed".to_owned()),
            },
        ),
        other => Err(format!("Unknown subcommand: {other}")),
    }
}

fn cmd_daemon(args: &[String]) -> Result<(), String> {
    let home = resolve_home_arg(args)?;
    let listen =
        flag_value(args, "--listen").unwrap_or_else(|| format!("127.0.0.1:{}", default_port()));
    let desktop_managed = has_flag(args, "--desktop-managed");
    let static_dir = flag_value(args, "--web-dir").map(PathBuf::from);

    if has_flag(args, "--worker") {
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
}

fn cmd_control(args: &[String], req: ControlRequest) -> Result<(), String> {
    let home = resolve_home_arg(args)?;
    let lock = read_pid_lock(&home)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No running Lyrel daemon lock found in {}", home.display()))?;
    let endpoint = lock
        .owner_endpoint
        .ok_or_else(|| "Daemon lock has no ownerEndpoint yet".to_owned())?;
    let resp = send_control_request(&endpoint, &req, Duration::from_secs(15))
        .map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string(&resp).map_err(|e| e.to_string())?
    );
    match resp {
        ControlResponse::Ok { .. } | ControlResponse::OwnerAuthorized { .. } => Ok(()),
        ControlResponse::Error { code, message } => Err(format!("{code}: {message}")),
    }
}

fn resolve_home_arg(args: &[String]) -> Result<PathBuf, String> {
    if let Some(raw) = flag_value(args, "--home") {
        return Ok(PathBuf::from(raw));
    }
    resolve_lyrel_home().map_err(|e| e.to_string())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

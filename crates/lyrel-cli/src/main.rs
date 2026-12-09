mod address;
mod cli;
mod commands;
mod gui;
mod keys;
mod output;
mod runtime_client;
mod runtime_lifecycle;
mod stdio;

use clap::Parser;

fn main() -> std::process::ExitCode {
    // Before the first byte goes out, and before clap can print a usage error.
    stdio::end_pipelines_quietly();
    let cli = cli::Cli::parse();
    let json = cli.json;
    let quiet = cli.quiet;
    let ctx = address::Context::from_env();
    match commands::execute(cli, &ctx) {
        Ok(commands::Outcome::Exit(code, report)) => {
            emit(report, json, quiet);
            std::process::exit(code)
        }
        Ok(commands::Outcome::Report(report)) => {
            emit(report, json, quiet);
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("lyrel: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn emit(report: commands::Report, json: bool, quiet: bool) {
    if quiet {
        return;
    }
    if json {
        if !report.json.is_null() {
            stdio::line(&report.json.to_string());
        }
    } else if !report.human.is_empty() {
        stdio::out(ensure_newline(report.human).as_bytes());
    }
}

fn ensure_newline(mut s: String) -> String {
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

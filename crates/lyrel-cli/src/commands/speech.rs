//! `lyrel speech` CLI subcommand delegating directly to `lyrel_daemon::speech::cli`.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use lyrel_daemon::speech::cli::execute_speech_cli;

use crate::exit_code::EXIT_OK;
use crate::output::OutputContext;

/// Subcommands under `lyrel speech`.
#[derive(Debug, Subcommand)]
pub enum SpeechCommand {
    /// Inspect speech configuration, local worker health, and downloaded models.
    Status,
    /// Run offline PCM16LE mono WAV recognition verification.
    TestWav {
        /// Path to a 16 kHz mono PCM16LE `.wav` file.
        file: PathBuf,
        /// Optional recognition prompt hint.
        #[arg(long)]
        prompt: Option<String>,
    },
}

/// Dispatches `lyrel speech` directly to `lyrel_daemon::speech::cli` and returns its exit code.
pub fn cmd_speech(home: &Path, command: &SpeechCommand, out: &OutputContext) -> i32 {
    let mut args = Vec::new();
    match command {
        SpeechCommand::Status => {
            args.push("status".to_owned());
        }
        SpeechCommand::TestWav { file, prompt } => {
            args.push("test-wav".to_owned());
            args.push(file.to_string_lossy().into_owned());
            if let Some(p) = prompt {
                args.push("--prompt".to_owned());
                args.push(p.clone());
            }
        }
    }
    args.push("--home".to_owned());
    args.push(home.to_string_lossy().into_owned());
    if out.json {
        args.push("--json".to_owned());
    }

    let result = execute_speech_cli(&args);
    if !result.stdout.is_empty() {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(result.stdout.as_bytes());
        let _ = stdout.flush();
    }
    if !result.stderr.is_empty() {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(result.stderr.as_bytes());
        let _ = stderr.flush();
    }
    if result.exit_code == EXIT_OK {
        EXIT_OK
    } else {
        result.exit_code
    }
}

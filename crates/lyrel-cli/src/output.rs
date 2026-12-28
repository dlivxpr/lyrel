//! TTY vs pipe adaptive output formatting without ANSI leakage in non-TTY or `--json` mode.

use std::io::{self, IsTerminal, Write};

use serde_json::{Value, json};

use crate::exit_code::CliError;

/// Output mode controlling JSON serialization, ANSI coloring, and interactive prompting.
#[derive(Debug, Clone, Copy)]
pub struct OutputContext {
    /// Emit machine-readable JSON only.
    pub json: bool,
    /// Whether stdout is attached to an interactive terminal.
    pub stdout_tty: bool,
    /// Whether stdin is attached to an interactive terminal.
    pub stdin_tty: bool,
    /// Whether ANSI styling is allowed (never true in `--json`, pipe, or `NO_COLOR`).
    pub color_enabled: bool,
}

impl OutputContext {
    /// Detects TTY capabilities for the current process.
    pub fn detect(json: bool) -> Self {
        let stdout_tty = io::stdout().is_terminal();
        let stdin_tty = io::stdin().is_terminal();
        let no_color = std::env::var_os("NO_COLOR").is_some();
        Self {
            json,
            stdout_tty,
            stdin_tty,
            color_enabled: !json && stdout_tty && !no_color,
        }
    }

    /// Returns whether interactive prompts are safe to display.
    pub fn is_interactive(&self) -> bool {
        !self.json && self.stdin_tty && self.stdout_tty
    }

    /// Applies an ANSI bold prefix/suffix only when [`Self::color_enabled`] is `true`.
    pub fn bold(&self, text: &str) -> String {
        if self.color_enabled {
            format!("\x1b[1m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    /// Writes a JSON payload to stdout.
    pub fn print_json(&self, value: &Value) {
        let rendered = if self.stdout_tty {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        } else {
            value.to_string()
        };
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{rendered}");
        let _ = out.flush();
    }

    /// Writes plain human-readable text to stdout.
    pub fn print_text(&self, text: &str) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }

    /// Emits a structured error respecting `--json` mode and TTY/pipe discipline.
    pub fn print_error(&self, err: &CliError) {
        if self.json {
            let body = json!({
                "ok": false,
                "error": {
                    "code": err.code,
                    "message": err.message,
                },
            });
            self.print_json(&body);
        } else {
            let mut stderr = io::stderr().lock();
            if self.color_enabled {
                let _ = writeln!(stderr, "\x1b[31m{}\x1b[0m: {}", err.code, err.message);
            } else {
                let _ = writeln!(stderr, "{}: {}", err.code, err.message);
            }
            let _ = stderr.flush();
        }
    }
}

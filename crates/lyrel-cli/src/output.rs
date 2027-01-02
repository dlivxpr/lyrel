//! TTY vs pipe adaptive output formatting across `table`, `json`, `yaml`, `--quiet`,
//! `--no-headers`, and `--no-color` without ANSI leakage in machine/pipe modes.

use std::io::{self, IsTerminal, Write};

use clap::ValueEnum;
use serde_json::{Value, json};

use crate::exit_code::CliError;

/// Supported CLI output formats matching Paseo CLI (`-o, --format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Human-readable aligned table / text output (default).
    Table,
    /// Machine-readable JSON output.
    Json,
    /// Machine-readable YAML output.
    Yaml,
}

/// Output mode controlling format (`table|json|yaml`), quiet IDs-only, headerless tables,
/// ANSI styling, and interactive prompting.
#[derive(Debug, Clone, Copy)]
pub struct OutputContext {
    /// Active output format (`Table`, `Json`, or `Yaml`).
    pub format: OutputFormat,
    /// Emit machine-readable JSON only (`format == OutputFormat::Json`).
    pub json: bool,
    /// Minimal output: IDs only (one per line).
    pub quiet: bool,
    /// Omit table header rows in `table` format.
    pub no_headers: bool,
    /// Explicitly disable ANSI coloring.
    pub no_color: bool,
    /// Whether stdout is attached to an interactive terminal.
    pub stdout_tty: bool,
    /// Whether stdin is attached to an interactive terminal.
    pub stdin_tty: bool,
    /// Whether ANSI styling is allowed (never true in JSON/YAML/quiet, pipe, `--no-color`, or `NO_COLOR`).
    pub color_enabled: bool,
}

impl OutputContext {
    /// Detects TTY capabilities with default `table` or `json` format.
    pub fn detect(json: bool) -> Self {
        let format = if json {
            OutputFormat::Json
        } else {
            OutputFormat::Table
        };
        Self::build(format, false, false, false)
    }

    /// Constructs an [`OutputContext`] from parsed global CLI flags, rejecting conflicting
    /// `--json` + `--format <non-json>` combinations.
    pub fn from_flags(
        format: Option<OutputFormat>,
        json_flag: bool,
        quiet: bool,
        no_headers: bool,
        no_color: bool,
    ) -> Result<Self, CliError> {
        let resolved_format = match (format, json_flag) {
            (Some(OutputFormat::Table), true) | (Some(OutputFormat::Yaml), true) => {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    "--json cannot be combined with a non-json --format",
                ));
            }
            (Some(f), _) => f,
            (None, true) => OutputFormat::Json,
            (None, false) => OutputFormat::Table,
        };
        Ok(Self::build(resolved_format, quiet, no_headers, no_color))
    }

    fn build(format: OutputFormat, quiet: bool, no_headers: bool, no_color_flag: bool) -> Self {
        let stdout_tty = io::stdout().is_terminal();
        let stdin_tty = io::stdin().is_terminal();
        let env_no_color = std::env::var_os("NO_COLOR").is_some();
        let no_color = no_color_flag || env_no_color;
        let json = format == OutputFormat::Json;
        let color_enabled = format == OutputFormat::Table && !quiet && stdout_tty && !no_color;
        Self {
            format,
            json,
            quiet,
            no_headers,
            no_color,
            stdout_tty,
            stdin_tty,
            color_enabled,
        }
    }

    /// Returns whether interactive prompts are safe to display.
    pub fn is_interactive(&self) -> bool {
        self.format == OutputFormat::Table && !self.quiet && self.stdin_tty && self.stdout_tty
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

    /// Writes a YAML payload to stdout.
    pub fn print_yaml(&self, value: &Value) {
        let rendered = serde_yaml_ng::to_string(value).unwrap_or_else(|_| value.to_string());
        let mut out = io::stdout().lock();
        let _ = write!(out, "{rendered}");
        if !rendered.ends_with('\n') {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    }

    /// Writes plain human-readable text to stdout.
    pub fn print_text(&self, text: &str) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }

    /// Prints an aligned ASCII table with optional headers and bold styling.
    pub fn print_table(&self, headers: &[&str], rows: &[Vec<String>]) {
        if rows.is_empty() {
            return;
        }
        let col_count = headers
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if col_count == 0 {
            return;
        }
        let mut widths = vec![0usize; col_count];
        if !self.no_headers {
            for (idx, h) in headers.iter().enumerate() {
                widths[idx] = widths[idx].max(h.chars().count());
            }
        }
        for row in rows {
            for (idx, cell) in row.iter().enumerate() {
                if idx < col_count {
                    widths[idx] = widths[idx].max(cell.chars().count());
                }
            }
        }

        let format_row = |cells: &[String]| -> String {
            (0..col_count)
                .map(|i| {
                    let cell = cells.get(i).map(String::as_str).unwrap_or("");
                    let len = cell.chars().count();
                    let pad = widths[i].saturating_sub(len);
                    if i + 1 == col_count {
                        cell.to_owned()
                    } else {
                        format!("{cell}{}", " ".repeat(pad))
                    }
                })
                .collect::<Vec<_>>()
                .join("  ")
        };

        let mut lines = Vec::new();
        if !self.no_headers && !headers.is_empty() {
            let header_cells: Vec<String> = headers.iter().map(|h| (*h).to_owned()).collect();
            let header_line = format_row(&header_cells);
            lines.push(self.bold(&header_line));
        }
        for row in rows {
            lines.push(format_row(row));
        }
        self.print_text(&lines.join("\n"));
    }

    /// Prints one ID per line in `--quiet` mode.
    pub fn print_quiet(&self, ids: &[String]) {
        let non_empty: Vec<&str> = ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !non_empty.is_empty() {
            self.print_text(&non_empty.join("\n"));
        }
    }

    /// Emits a list result respecting `json`, `yaml`, `quiet`, `no_headers`, and `table` modes.
    pub fn emit_list(
        &self,
        json_payload: &Value,
        quiet_ids: &[String],
        headers: &[&str],
        rows: &[Vec<String>],
        empty_text: &str,
    ) {
        if self.quiet {
            self.print_quiet(quiet_ids);
            return;
        }
        match self.format {
            OutputFormat::Json => self.print_json(json_payload),
            OutputFormat::Yaml => self.print_yaml(json_payload),
            OutputFormat::Table => {
                if rows.is_empty() {
                    if !self.no_headers {
                        self.print_text(empty_text);
                    }
                } else {
                    self.print_table(headers, rows);
                }
            }
        }
    }

    /// Emits a single structured result respecting `json`, `yaml`, `quiet`, and `table` modes.
    pub fn emit_single(&self, json_payload: &Value, quiet_id: Option<&str>, human_text: &str) {
        if self.quiet {
            if let Some(id) = quiet_id.map(str::trim).filter(|s| !s.is_empty()) {
                self.print_text(id);
            }
            return;
        }
        match self.format {
            OutputFormat::Json => self.print_json(json_payload),
            OutputFormat::Yaml => self.print_yaml(json_payload),
            OutputFormat::Table => self.print_text(human_text),
        }
    }

    /// Emits a structured error respecting `--format json|yaml`, `--json`, and TTY/pipe discipline.
    pub fn print_error(&self, err: &CliError) {
        match self.format {
            OutputFormat::Json => {
                let body = json!({
                    "ok": false,
                    "error": {
                        "code": err.code,
                        "message": err.message,
                    },
                });
                self.print_json(&body);
            }
            OutputFormat::Yaml => {
                let body = json!({
                    "ok": false,
                    "error": {
                        "code": err.code,
                        "message": err.message,
                    },
                });
                self.print_yaml(&body);
            }
            OutputFormat::Table => {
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
}

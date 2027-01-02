//! Safe `shell: false` companion CLI (`gh` / `glab` / `tea`) subprocess runner.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::github::GraphQlBudgetConfig;
use super::{DEFAULT_FORGE_CLI_TIMEOUT, DEFAULT_FORGE_PROBE_TIMEOUT, ForgeError};

/// Maximum captured stdout/stderr bytes from a companion CLI invocation (`8 MiB`).
const MAX_CLI_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// Returns `true` when companion CLI stderr/error output indicates missing or invalid auth.
pub(crate) fn is_unauthenticated_cli_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "not logged in",
        "not logged into",
        "gh auth login",
        "glab auth login",
        "tea login",
        "no logins found",
        "authentication failed",
        "authentication required",
        "not authenticated",
        "must be authenticated",
        "invalid token",
        "missing token",
        "no token",
        "bad credentials",
        "unauthorized",
        "401",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Specification for invoking a companion CLI executable safely with `shell: false`.
#[derive(Debug, Clone)]
pub struct ForgeCliExecutable {
    /// Path or binary name executed directly via `Command::new`.
    pub program: PathBuf,
    /// Optional fixed prefix arguments (enables cross-platform test helper binaries without shells).
    pub args_prefix: Vec<String>,
}

impl ForgeCliExecutable {
    /// Creates an executable referencing a bare command name on `PATH`.
    pub fn from_name(name: impl Into<PathBuf>) -> Self {
        Self {
            program: name.into(),
            args_prefix: Vec::new(),
        }
    }

    /// Creates an executable invoking `program` with fixed prefix arguments.
    pub fn with_prefix(program: impl Into<PathBuf>, args_prefix: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args_prefix,
        }
    }
}

/// Configurable companion CLI locations and budgets for [`super::ForgeRegistry`].
#[derive(Debug, Clone)]
pub struct ForgeCliConfig {
    /// GitHub CLI (`gh`).
    pub gh: ForgeCliExecutable,
    /// GitLab CLI (`glab`).
    pub glab: ForgeCliExecutable,
    /// Gitea/Forgejo/Codeberg CLI (`tea`).
    pub tea: ForgeCliExecutable,
    /// Per-command execution timeout.
    pub timeout: Duration,
    /// Timeout for guarded HTTP/1.1 self-hosted detection probes.
    pub probe_timeout: Duration,
    /// Optional explicit host -> brand overrides (still validated by host security guard).
    pub host_overrides: BTreeMap<String, String>,
    /// GitHub account-level GraphQL batch budget configuration.
    pub github_graphql_budget: GraphQlBudgetConfig,
}

impl Default for ForgeCliConfig {
    fn default() -> Self {
        Self {
            gh: ForgeCliExecutable::from_name("gh"),
            glab: ForgeCliExecutable::from_name("glab"),
            tea: ForgeCliExecutable::from_name("tea"),
            timeout: DEFAULT_FORGE_CLI_TIMEOUT,
            probe_timeout: DEFAULT_FORGE_PROBE_TIMEOUT,
            host_overrides: BTreeMap::new(),
            github_graphql_budget: GraphQlBudgetConfig::default(),
        }
    }
}

/// Captured output from a companion CLI execution.
#[derive(Debug, Clone)]
pub struct ForgeCliOutput {
    /// Exit status.
    pub status: ExitStatus,
    /// Captured stdout bytes (bounded).
    pub stdout: Vec<u8>,
    /// Captured stderr bytes (bounded).
    pub stderr: Vec<u8>,
}

impl ForgeCliOutput {
    /// Returns `true` when exit status is 0.
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// Lossily decodes stdout as UTF-8.
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Lossily decodes stderr as UTF-8.
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Safe `shell: false` companion CLI runner shared by all **Forge** adapters.
#[derive(Clone)]
pub struct ForgeCliRunner {
    config: ForgeCliConfig,
}

impl ForgeCliRunner {
    /// Constructs a runner from `config`.
    pub fn new(config: ForgeCliConfig) -> Self {
        Self { config }
    }

    /// Returns the active [`ForgeCliConfig`].
    pub fn config(&self) -> &ForgeCliConfig {
        &self.config
    }

    /// Resolves the configured executable for `cli_name` (`"gh"`, `"glab"`, or `"tea"`).
    pub fn executable(&self, cli_name: &str) -> Result<&ForgeCliExecutable, ForgeError> {
        match cli_name {
            "gh" => Ok(&self.config.gh),
            "glab" => Ok(&self.config.glab),
            "tea" => Ok(&self.config.tea),
            other => Err(ForgeError::CliUnavailable {
                cli: other.to_owned(),
                message: format!("unknown forge CLI '{other}'"),
            }),
        }
    }

    /// Runs a companion CLI directly via `std::process::Command` with `shell: false`, `LC_ALL=C`,
    /// bounded capture, and timeout enforcement.
    pub fn run(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
        stdin: Option<&[u8]>,
    ) -> Result<ForgeCliOutput, ForgeError> {
        let exe = self.executable(cli_name)?;
        let mut cmd = Command::new(&exe.program);
        cmd.args(&exe.args_prefix);
        cmd.args(args);
        cmd.env("LC_ALL", "C").env("NO_COLOR", "1");
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| ForgeError::CliUnavailable {
            cli: cli_name.to_owned(),
            message: e.to_string(),
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || read_bounded(stdout_pipe, MAX_CLI_CAPTURE_BYTES));
        let stderr_handle = thread::spawn(move || read_bounded(stderr_pipe, MAX_CLI_CAPTURE_BYTES));

        let stdin_handle = if let Some(data) = stdin
            && let Some(mut stdin_pipe) = child.stdin.take()
        {
            let owned = data.to_vec();
            Some(thread::spawn(move || -> std::io::Result<()> {
                stdin_pipe.write_all(&owned)?;
                stdin_pipe.flush()?;
                drop(stdin_pipe);
                Ok(())
            }))
        } else {
            None
        };

        let start = Instant::now();
        let timeout = self.config.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(h) = stdin_handle {
                            let _ = h.join();
                        }
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(ForgeError::CliTimeout {
                            cli: cli_name.to_owned(),
                            timeout_ms: timeout.as_millis() as u64,
                        });
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdin_handle {
                        let _ = h.join();
                    }
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(ForgeError::CliFailed {
                        cli: cli_name.to_owned(),
                        code: None,
                        stderr: e.to_string(),
                    });
                }
            }
        };

        let stdin_res = stdin_handle.and_then(|h| h.join().ok());
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();

        if let Some(Err(io_err)) = stdin_res
            && (io_err.kind() != std::io::ErrorKind::BrokenPipe || status.success())
        {
            return Err(ForgeError::CliFailed {
                cli: cli_name.to_owned(),
                code: status.code(),
                stderr: format!("failed writing stdin: {io_err}"),
            });
        }

        Ok(ForgeCliOutput {
            status,
            stdout,
            stderr,
        })
    }

    /// Runs a companion CLI and returns `Err(ForgeError::CliFailed)` on non-zero exit.
    pub fn run_checked(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
        stdin: Option<&[u8]>,
    ) -> Result<ForgeCliOutput, ForgeError> {
        let out = self.run(cli_name, args, cwd, env, stdin)?;
        if !out.success() {
            return Err(ForgeError::CliFailed {
                cli: cli_name.to_owned(),
                code: out.status.code(),
                stderr: out.stderr_lossy().trim().to_owned(),
            });
        }
        Ok(out)
    }

    /// Runs a companion CLI and parses stdout strictly as JSON.
    pub fn run_json(
        &self,
        cli_name: &str,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(&str, &str)],
    ) -> Result<Value, ForgeError> {
        let out = self.run_checked(cli_name, args, cwd, env, None)?;
        serde_json::from_slice::<Value>(&out.stdout).map_err(|e| ForgeError::InvalidResponse {
            cli: cli_name.to_owned(),
            message: e.to_string(),
        })
    }
}

pub(super) fn read_bounded<R: Read>(mut pipe: Option<R>, limit: usize) -> Vec<u8> {
    let Some(reader) = pipe.as_mut() else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = n.min(limit - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Err(_) => break,
        }
    }
    buf
}

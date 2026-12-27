//! Modular speech diagnostic CLI (`speech status`, `speech test-wav <file>`).
//!
//! Designed as a thin, reusable entrypoint hosted by `lyrel-daemon speech ...` today and ready
//! for direct 1:1 re-export by Slice 9's standalone `lyrel-cli` with zero logic duplication.
//!
//! Exit code contract:
//! - `0`: success
//! - `1`: runtime, provider, worker, or recognition error
//! - `2`: invalid CLI arguments, unknown subcommand/flag, or malformed/unsupported WAV format
//! - `4`: target WAV file not found
//!
//! Security & isolation invariants:
//! - Never touches `~/.paseo` or port `6767`; resolves `$LYREL_HOME` (or explicit `--home`).
//! - Never prints or logs API keys or raw PCM audio bytes.
//! - Always shuts down spawned `--speech-worker` child processes and removes ledger records.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use lyrel_protocol::session::voice_speech::{LocalSpeechModelInfo, LocalSpeechModelStatus};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::daemon_config::DaemonConfigStore;
use crate::managed_processes::ManagedProcessLedger;
use crate::paths::resolve_lyrel_home;
use crate::proxy::resolve_proxy_from_current_env;
use crate::speech::SpeechService;
use crate::speech::audio::{DEFAULT_SAMPLE_RATE_HZ, parse_pcm16_mono_wav};
use crate::speech::config::Resolvable;
use crate::speech::provider::redact_secret;

/// Exit code for successful command completion.
pub const EXIT_OK: i32 = 0;

/// Exit code for runtime, worker, provider, or recognition failures.
pub const EXIT_RUNTIME_ERROR: i32 = 1;

/// Exit code for invalid arguments, unknown subcommands/flags, or malformed/unsupported WAV input.
pub const EXIT_USAGE_OR_FORMAT_ERROR: i32 = 2;

/// Exit code when the target WAV file does not exist.
pub const EXIT_NOT_FOUND: i32 = 4;

/// Default PCM16LE mono chunk size fed to `DictationStreamManager::transcribe_pcm_stream`
/// (`200 ms` at `16 kHz`, mono, 16-bit = `6400` bytes).
const TEST_WAV_CHUNK_SIZE_BYTES: usize = (DEFAULT_SAMPLE_RATE_HZ as usize) * 2 / 5;

const USAGE: &str = "Usage: speech <status [--home <path>] [--json] | test-wav <file> [--home <path>] [--json] [--prompt <text>]>";

/// Captured output and exit status from a speech diagnostic command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechCliOutput {
    /// Process exit code (`0`, `1`, `2`, or `4`).
    pub exit_code: i32,
    /// Content written to stdout (includes trailing newline when non-empty).
    pub stdout: String,
    /// Content written to stderr (includes trailing newline when non-empty).
    pub stderr: String,
}

impl SpeechCliOutput {
    fn ok_stdout(text: String) -> Self {
        Self {
            exit_code: EXIT_OK,
            stdout: with_trailing_newline(text),
            stderr: String::new(),
        }
    }

    fn err(exit_code: i32, json_mode: bool, code: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        if json_mode {
            let body = json!({
                "ok": false,
                "error": {
                    "code": code,
                    "message": message,
                },
            });
            Self {
                exit_code,
                stdout: with_trailing_newline(body.to_string()),
                stderr: String::new(),
            }
        } else {
            Self {
                exit_code,
                stdout: String::new(),
                stderr: with_trailing_newline(format!("{code}: {message}")),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SpeechCliCommand {
    Status {
        home: Option<PathBuf>,
        json: bool,
    },
    TestWav {
        file: PathBuf,
        home: Option<PathBuf>,
        json: bool,
        prompt: Option<String>,
    },
}

/// Synchronous CLI entrypoint invoked by `lyrel-daemon speech ...` (and future `lyrel-cli`).
///
/// Writes formatted output to stdout/stderr and returns the contract exit code (`0`/`1`/`2`/`4`).
pub fn run_speech_cli(args: &[String]) -> i32 {
    let output = execute_speech_cli(args);
    if !output.stdout.is_empty() {
        let mut out = io::stdout().lock();
        let _ = out.write_all(output.stdout.as_bytes());
        let _ = out.flush();
    }
    if !output.stderr.is_empty() {
        let mut err = io::stderr().lock();
        let _ = err.write_all(output.stderr.as_bytes());
        let _ = err.flush();
    }
    output.exit_code
}

/// Executes the speech CLI on a temporary single-threaded Tokio runtime and returns captured output.
pub fn execute_speech_cli(args: &[String]) -> SpeechCliOutput {
    let cmd = match parse_speech_cli_args(args) {
        Ok(cmd) => cmd,
        Err((msg, json_mode)) => {
            return SpeechCliOutput::err(
                EXIT_USAGE_OR_FORMAT_ERROR,
                json_mode,
                "invalid_args",
                msg,
            );
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let json_mode = cmd_is_json(&cmd);
            return SpeechCliOutput::err(
                EXIT_RUNTIME_ERROR,
                json_mode,
                "runtime_init_failed",
                format!("failed initializing speech CLI runtime: {err}"),
            );
        }
    };

    runtime.block_on(execute_parsed_command(cmd))
}

/// Executes the speech CLI inside an existing async Tokio runtime and returns captured output.
pub async fn execute_speech_cli_async(args: &[String]) -> SpeechCliOutput {
    match parse_speech_cli_args(args) {
        Ok(cmd) => execute_parsed_command(cmd).await,
        Err((msg, json_mode)) => {
            SpeechCliOutput::err(EXIT_USAGE_OR_FORMAT_ERROR, json_mode, "invalid_args", msg)
        }
    }
}

fn cmd_is_json(cmd: &SpeechCliCommand) -> bool {
    match cmd {
        SpeechCliCommand::Status { json, .. } | SpeechCliCommand::TestWav { json, .. } => *json,
    }
}

fn parse_speech_cli_args(args: &[String]) -> Result<SpeechCliCommand, (String, bool)> {
    let json_hint = args.iter().any(|a| a == "--json");
    let Some(subcmd) = args.first().map(String::as_str) else {
        return Err((USAGE.to_owned(), json_hint));
    };
    let rest = &args[1..];
    match subcmd {
        "status" => parse_status_args(rest).map_err(|msg| (msg, json_hint)),
        "test-wav" => parse_test_wav_args(rest).map_err(|msg| (msg, json_hint)),
        other => Err((
            format!("unknown speech subcommand '{other}'. {USAGE}"),
            json_hint,
        )),
    }
}

fn parse_status_args(args: &[String]) -> Result<SpeechCliCommand, String> {
    let mut home: Option<PathBuf> = None;
    let mut json = false;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json = true;
                i += 1;
            }
            "--home" => {
                let value = args
                    .get(i + 1)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "--home requires a non-empty path value".to_owned())?;
                home = Some(PathBuf::from(value));
                i += 2;
            }
            other => {
                return Err(format!("unexpected argument '{other}' for 'speech status'"));
            }
        }
    }

    Ok(SpeechCliCommand::Status { home, json })
}

fn parse_test_wav_args(args: &[String]) -> Result<SpeechCliCommand, String> {
    let mut file: Option<PathBuf> = None;
    let mut home: Option<PathBuf> = None;
    let mut json = false;
    let mut prompt: Option<String> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json = true;
                i += 1;
            }
            "--home" => {
                let value = args
                    .get(i + 1)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "--home requires a non-empty path value".to_owned())?;
                home = Some(PathBuf::from(value));
                i += 2;
            }
            "--prompt" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| "--prompt requires a value".to_owned())?;
                prompt = Some(value.clone());
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}' for 'speech test-wav'"));
            }
            positional => {
                if file.is_some() {
                    return Err(format!(
                        "unexpected extra positional argument '{positional}' for 'speech test-wav'"
                    ));
                }
                file = Some(PathBuf::from(positional));
                i += 1;
            }
        }
    }

    let file =
        file.ok_or_else(|| "missing required <file> argument for 'speech test-wav'".to_owned())?;

    Ok(SpeechCliCommand::TestWav {
        file,
        home,
        json,
        prompt,
    })
}

async fn execute_parsed_command(cmd: SpeechCliCommand) -> SpeechCliOutput {
    match cmd {
        SpeechCliCommand::Status { home, json } => execute_status(home, json).await,
        SpeechCliCommand::TestWav {
            file,
            home,
            json,
            prompt,
        } => execute_test_wav(file, home, json, prompt).await,
    }
}

fn build_speech_service(home: &Path) -> SpeechService {
    let daemon_config = Arc::new(DaemonConfigStore::open(home));
    let ledger = Arc::new(ManagedProcessLedger::system(home));
    let proxy = resolve_proxy_from_current_env().config;
    SpeechService::new(home.to_path_buf(), daemon_config, ledger, proxy)
}

async fn execute_status(home_override: Option<PathBuf>, json_mode: bool) -> SpeechCliOutput {
    let home = match resolve_home(home_override) {
        Ok(path) => path,
        Err(msg) => {
            return SpeechCliOutput::err(EXIT_RUNTIME_ERROR, json_mode, "missing_lyrel_home", msg);
        }
    };

    let speech = build_speech_service(&home);
    let cfg = speech.config.resolve();
    let api_key = cfg.openai_api_key.as_deref();
    let redacted_cfg = cfg.to_redacted_summary();
    let models = speech.models.list();
    let models_dir = speech.models.models_dir().to_path_buf();

    let worker_health = speech.local_worker.health().await;
    // Always terminate the isolated helper subprocess and remove its ledger entry before exiting.
    speech.shutdown().await;

    let (exit_code, worker_json, worker_summary_line) = match worker_health {
        Ok(details) => {
            let backend = details
                .get("backend")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            (
                EXIT_OK,
                json!({
                    "healthy": true,
                    "details": details,
                }),
                format!("healthy (backend: {backend})"),
            )
        }
        Err(err) => {
            let safe_msg = redact_secret(&err.message, api_key);
            (
                EXIT_RUNTIME_ERROR,
                json!({
                    "healthy": false,
                    "error": {
                        "code": err.code,
                        "message": safe_msg,
                        "retryable": err.retryable,
                    },
                }),
                format!("unhealthy ({}: {safe_msg})", err.code),
            )
        }
    };

    if json_mode {
        let payload = json!({
            "home": home.to_string_lossy(),
            "dictation": redacted_cfg["dictation"],
            "voice": redacted_cfg["voice"],
            "openai": redacted_cfg["openai"],
            "worker": worker_json,
            "modelsDir": models_dir.to_string_lossy(),
            "models": models,
        });
        let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
        return SpeechCliOutput {
            exit_code,
            stdout: with_trailing_newline(text),
            stderr: String::new(),
        };
    }

    let text = format_status_human(
        &home,
        &redacted_cfg,
        &worker_summary_line,
        &models_dir,
        &models,
    );
    SpeechCliOutput {
        exit_code,
        stdout: with_trailing_newline(text),
        stderr: String::new(),
    }
}

async fn execute_test_wav(
    file: PathBuf,
    home_override: Option<PathBuf>,
    json_mode: bool,
    prompt: Option<String>,
) -> SpeechCliOutput {
    let meta = match fs::metadata(&file) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return SpeechCliOutput::err(
                EXIT_NOT_FOUND,
                json_mode,
                "file_not_found",
                format!("WAV file not found: {}", file.display()),
            );
        }
        Err(err) => {
            return SpeechCliOutput::err(
                EXIT_RUNTIME_ERROR,
                json_mode,
                "file_read_error",
                format!("failed accessing '{}': {err}", file.display()),
            );
        }
    };
    if !meta.is_file() {
        return SpeechCliOutput::err(
            EXIT_USAGE_OR_FORMAT_ERROR,
            json_mode,
            "invalid_wav_target",
            format!("target path is not a regular file: {}", file.display()),
        );
    }

    let bytes = match fs::read(&file) {
        Ok(b) => b,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return SpeechCliOutput::err(
                EXIT_NOT_FOUND,
                json_mode,
                "file_not_found",
                format!("WAV file not found: {}", file.display()),
            );
        }
        Err(err) => {
            return SpeechCliOutput::err(
                EXIT_RUNTIME_ERROR,
                json_mode,
                "file_read_error",
                format!("failed reading '{}': {err}", file.display()),
            );
        }
    };

    let parsed = match parse_pcm16_mono_wav(&bytes) {
        Ok(wav) => wav,
        Err(err) => {
            return SpeechCliOutput::err(
                EXIT_USAGE_OR_FORMAT_ERROR,
                json_mode,
                err.code(),
                err.to_string(),
            );
        }
    };

    if parsed.sample_rate != DEFAULT_SAMPLE_RATE_HZ
        || parsed.channels != 1
        || parsed.bits_per_sample != 16
    {
        return SpeechCliOutput::err(
            EXIT_USAGE_OR_FORMAT_ERROR,
            json_mode,
            "unsupported_audio_format",
            format!(
                "expected {DEFAULT_SAMPLE_RATE_HZ} Hz mono PCM16LE WAV, got {} Hz, {} ch, {}-bit",
                parsed.sample_rate, parsed.channels, parsed.bits_per_sample
            ),
        );
    }

    let home = match resolve_home(home_override) {
        Ok(path) => path,
        Err(msg) => {
            return SpeechCliOutput::err(EXIT_RUNTIME_ERROR, json_mode, "missing_lyrel_home", msg);
        }
    };

    let sample_count = (parsed.pcm_data.len() / 2) as u64;
    let duration_ms = sample_count.saturating_mul(1_000) / u64::from(parsed.sample_rate);
    let dictation_id = format!("cli-test-wav-{}", Uuid::new_v4().simple());

    let speech = build_speech_service(&home);
    let cfg = speech.config.resolve();
    let provider_name = cfg.dictation_provider.as_str().to_owned();
    let api_key = cfg.openai_api_key.as_deref();

    let started = Instant::now();
    let result = speech
        .dictation
        .transcribe_pcm_stream(
            dictation_id.clone(),
            &parsed.pcm_data,
            parsed.sample_rate,
            prompt,
            TEST_WAV_CHUNK_SIZE_BYTES,
        )
        .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    // Always clean up any spawned worker process and ledger entry.
    speech.shutdown().await;

    match result {
        Ok(summary) => {
            let safe_text = redact_secret(&summary.text, api_key);
            let safe_partials: Vec<String> = summary
                .partials
                .iter()
                .map(|p| redact_secret(p, api_key))
                .collect();

            if json_mode {
                let payload = json!({
                    "ok": true,
                    "provider": provider_name,
                    "dictationId": summary.dictation_id,
                    "file": file.to_string_lossy(),
                    "sampleRate": parsed.sample_rate,
                    "channels": parsed.channels,
                    "bitsPerSample": parsed.bits_per_sample,
                    "durationMs": duration_ms,
                    "elapsedMs": elapsed_ms,
                    "ackSeq": summary.ack_seq,
                    "finishTimeoutMs": summary.finish_timeout_ms,
                    "text": safe_text,
                    "partials": safe_partials,
                });
                let text =
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
                SpeechCliOutput::ok_stdout(text)
            } else {
                let mut lines = Vec::new();
                lines.push(format!("File: {}", file.display()));
                lines.push(format!("Provider: {provider_name}"));
                lines.push(format!("Duration: {duration_ms} ms"));
                lines.push(format!("Elapsed: {elapsed_ms} ms"));
                lines.push(format!("Ack seq: {}", summary.ack_seq));
                lines.push(format!("Finish timeout: {} ms", summary.finish_timeout_ms));
                lines.push(format!("Transcript: {safe_text}"));
                SpeechCliOutput::ok_stdout(lines.join("\n"))
            }
        }
        Err(err) => {
            let safe_message = redact_secret(&err.message, api_key);
            let safe_committed = err
                .committed_text
                .as_deref()
                .map(|t| redact_secret(t, api_key));

            if json_mode {
                let payload = json!({
                    "ok": false,
                    "provider": provider_name,
                    "dictationId": dictation_id,
                    "file": file.to_string_lossy(),
                    "durationMs": duration_ms,
                    "elapsedMs": elapsed_ms,
                    "error": {
                        "code": err.code,
                        "message": safe_message,
                        "retryable": err.retryable,
                        "committedText": safe_committed,
                    },
                });
                let text =
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
                SpeechCliOutput {
                    exit_code: EXIT_RUNTIME_ERROR,
                    stdout: with_trailing_newline(text),
                    stderr: String::new(),
                }
            } else {
                let mut msg = format!("{}: {safe_message}", err.code);
                if let Some(committed) = safe_committed {
                    msg.push_str(&format!("\nCommitted text: {committed}"));
                }
                SpeechCliOutput {
                    exit_code: EXIT_RUNTIME_ERROR,
                    stdout: String::new(),
                    stderr: with_trailing_newline(msg),
                }
            }
        }
    }
}

fn resolve_home(home_override: Option<PathBuf>) -> Result<PathBuf, String> {
    match home_override {
        Some(path) => Ok(path),
        None => resolve_lyrel_home().map_err(|e| e.to_string()),
    }
}

fn format_status_human(
    home: &Path,
    redacted_cfg: &Value,
    worker_summary: &str,
    models_dir: &Path,
    models: &[LocalSpeechModelInfo],
) -> String {
    let dictation_enabled = redacted_cfg["dictation"]["enabled"]
        .as_bool()
        .unwrap_or(true);
    let dictation_provider = redacted_cfg["dictation"]["provider"]
        .as_str()
        .unwrap_or("local");
    let voice_enabled = redacted_cfg["voice"]["enabled"].as_bool().unwrap_or(false);
    let voice_td = redacted_cfg["voice"]["turnDetection"]
        .as_str()
        .unwrap_or("local");
    let voice_stt = redacted_cfg["voice"]["stt"].as_str().unwrap_or("local");
    let voice_tts = redacted_cfg["voice"]["tts"].as_str().unwrap_or("local");
    let openai_base = redacted_cfg["openai"]["baseUrl"].as_str().unwrap_or("");
    let openai_key_cfg = redacted_cfg["openai"]["apiKeyConfigured"]
        .as_bool()
        .unwrap_or(false);
    let openai_stt_model = redacted_cfg["openai"]["sttModel"].as_str().unwrap_or("");
    let openai_tts_model = redacted_cfg["openai"]["ttsModel"].as_str().unwrap_or("");
    let openai_tts_voice = redacted_cfg["openai"]["ttsVoice"].as_str().unwrap_or("");

    let mut lines = Vec::new();
    lines.push(format!("Home: {}", home.display()));
    lines.push(format!(
        "Dictation: {} (provider: {dictation_provider})",
        if dictation_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));
    lines.push(format!(
        "Voice mode: {} (turnDetection: {voice_td}, stt: {voice_stt}, tts: {voice_tts})",
        if voice_enabled { "enabled" } else { "disabled" }
    ));
    lines.push(format!(
        "OpenAI: apiKeyConfigured={openai_key_cfg}, baseUrl={openai_base}, sttModel={openai_stt_model}, ttsModel={openai_tts_model}, ttsVoice={openai_tts_voice}"
    ));
    lines.push(format!("Local worker: {worker_summary}"));
    lines.push(format!("Models dir: {}", models_dir.display()));
    for model in models {
        let status = match model.status {
            LocalSpeechModelStatus::Ready => "ready",
            LocalSpeechModelStatus::NotDownloaded => "not_downloaded",
            LocalSpeechModelStatus::Downloading => "downloading",
            LocalSpeechModelStatus::Error => "error",
        };
        let size = match model.size_bytes {
            Some(bytes) => format!(" ({bytes} bytes)"),
            None => String::new(),
        };
        lines.push(format!(
            "  - {} [{:?}]: {status}{size}",
            model.id, model.kind
        ));
    }
    lines.join("\n")
}

fn with_trailing_newline(mut text: String) -> String {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

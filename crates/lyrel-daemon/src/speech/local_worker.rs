//! Isolated `--speech-worker` child process client and built-in multi-role worker entrypoint.
//!
//! Security & reliability invariants:
//! - Local `sherpa-onnx` inference (Parakeet STT, Sherpa TTS, Silero VAD `silero_vad.onnx`) ALWAYS
//!   runs in a separate `--speech-worker` child process so ONNX Runtime crashes or leaks never
//!   crash `lyrel-daemon`.
//! - Spawns strictly via [`ManagedProcessLedger::build_command`] (`shell: false`, never mutating
//!   child environments with daemon proxy settings) and registers via `register_helper`.
//! - Communicates over newline-delimited JSON IPC on stdio (`health`, `stt`, `tts`, `vad_step`,
//!   `shutdown`).
//! - Never logs raw PCM audio frames.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::managed_processes::ManagedProcessLedger;
use crate::paths::{resolve_lyrel_home, speech_models_dir};
use crate::speech::audio::{DEFAULT_SILENCE_PEAK_THRESHOLD, pcm16le_peak_abs};
use crate::speech::config::SpeechProviderKind;
use crate::speech::models::LOCAL_MODEL_CATALOG;
use crate::speech::provider::{
    SpeechError, SpeechFuture, SpeechProvider, SttRequest, SttResult, TtsRequest, TtsResult,
    TurnDetectionProvider, VadEvent, VadStepRequest, VadStepResult,
};

/// Default per-request IPC timeout for the local speech worker (`30s`).
pub const DEFAULT_WORKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Graceful timeout when sending `shutdown` to the speech worker (`2s`).
pub const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum byte length allowed for a single newline-delimited worker stdout response (`16 MiB`).
pub const MAX_WORKER_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of concurrent per-session VAD state entries retained by the worker.
const MAX_VAD_SESSION_KEYS: usize = 1_024;

/// Frozen newline-delimited JSON request envelope sent from daemon to `--speech-worker`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SpeechWorkerRequest {
    /// Checks worker liveness and model file presence on disk.
    Health {
        /// Request correlation identifier.
        id: String,
    },
    /// Transcribes base64-encoded PCM16LE mono audio.
    Stt {
        /// Request correlation identifier.
        id: String,
        /// Base64-encoded PCM16LE mono bytes.
        audio_b64: String,
        /// Sample rate in Hertz.
        sample_rate: u32,
        /// Optional language hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        /// Optional vocabulary prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    /// Synthesizes text into base64-encoded PCM16LE mono audio.
    Tts {
        /// Request correlation identifier.
        id: String,
        /// Text to synthesize.
        text: String,
        /// Optional voice identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
        /// Desired sample rate in Hertz.
        sample_rate: u32,
    },
    /// Evaluates one PCM16LE mono frame for voice activity detection.
    VadStep {
        /// Request correlation identifier.
        id: String,
        /// Base64-encoded PCM16LE mono frame bytes.
        audio_b64: String,
        /// Sample rate in Hertz.
        sample_rate: u32,
        /// Whether to reset internal VAD state before this step.
        #[serde(default)]
        reset: bool,
        /// Optional per-session key isolating VAD `in_speech` state across concurrent sessions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_key: Option<String>,
    },
    /// Requests clean worker shutdown.
    Shutdown {
        /// Request correlation identifier.
        id: String,
    },
}

/// Frozen newline-delimited JSON response envelope emitted by `--speech-worker`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SpeechWorkerResponse {
    /// Request succeeded.
    Ok {
        /// Request correlation identifier.
        id: String,
        /// Structured response payload.
        result: Value,
    },
    /// Request failed with a recoverable or fatal code.
    Error {
        /// Request correlation identifier.
        id: String,
        /// Stable machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
        /// Whether retrying (e.g. after worker respawn) may succeed.
        #[serde(default)]
        retryable: bool,
    },
}

/// Program and argv used to spawn the isolated local speech worker (`shell: false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechWorkerLaunchSpec {
    /// Executable path or name.
    pub program: String,
    /// Verbatim argv entries.
    pub args: Vec<String>,
}

impl SpeechWorkerLaunchSpec {
    /// Builds the default production launch spec invoking the current daemon binary with
    /// `--speech-worker --home <home>`.
    pub fn self_worker(home: &Path) -> Result<Self, SpeechError> {
        let exe = std::env::current_exe().map_err(|err| {
            SpeechError::retryable(
                "speech_worker_spawn_failed",
                format!("failed resolving daemon binary path: {err}"),
            )
        })?;
        Ok(Self {
            program: exe.to_string_lossy().into_owned(),
            args: vec![
                "--speech-worker".to_owned(),
                "--home".to_owned(),
                home.to_string_lossy().into_owned(),
            ],
        })
    }
}

struct WorkerProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pid: u32,
    ledger_id: String,
}

/// Supervising IPC client managing an isolated `--speech-worker` child process.
///
/// Worker crashes, EOF, malformed output, or timeouts never crash the daemon: the broken worker
/// is terminated, its ledger record is removed, a recoverable [`SpeechError`] is returned, and
/// the next request lazily spawns a fresh worker.
pub struct LocalSpeechWorkerClient {
    home: PathBuf,
    ledger: Arc<ManagedProcessLedger>,
    launch_spec: Option<SpeechWorkerLaunchSpec>,
    request_timeout: Duration,
    inner: Mutex<Option<WorkerProcess>>,
}

impl LocalSpeechWorkerClient {
    /// Creates a client that spawns the current executable as `--speech-worker --home <home>`.
    pub fn new(home: PathBuf, ledger: Arc<ManagedProcessLedger>) -> Self {
        Self {
            home,
            ledger,
            launch_spec: None,
            request_timeout: DEFAULT_WORKER_REQUEST_TIMEOUT,
            inner: Mutex::new(None),
        }
    }

    /// Creates a client using an explicit [`SpeechWorkerLaunchSpec`] (e.g. a deterministic Fake
    /// Worker binary/script in integration tests without mutating process env vars).
    pub fn with_launch_spec(
        home: PathBuf,
        ledger: Arc<ManagedProcessLedger>,
        launch_spec: SpeechWorkerLaunchSpec,
    ) -> Self {
        Self {
            home,
            ledger,
            launch_spec: Some(launch_spec),
            request_timeout: DEFAULT_WORKER_REQUEST_TIMEOUT,
            inner: Mutex::new(None),
        }
    }

    /// Overrides the per-request IPC timeout.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Returns the PID of the currently spawned worker, if alive in memory.
    pub async fn worker_pid(&self) -> Option<u32> {
        self.inner.lock().await.as_ref().map(|w| w.pid)
    }

    /// Returns the active [`ManagedProcessLedger`] record ID for the current worker, if running.
    pub async fn ledger_record_id(&self) -> Option<String> {
        self.inner
            .lock()
            .await
            .as_ref()
            .map(|w| w.ledger_id.clone())
    }

    /// Queries worker health (lazily spawning the worker if not yet running).
    pub async fn health(&self) -> Result<Value, SpeechError> {
        let req = SpeechWorkerRequest::Health {
            id: Uuid::new_v4().to_string(),
        };
        self.send_request(req).await
    }

    /// Gracefully shuts down the running worker and removes its ledger record.
    pub async fn shutdown(&self) {
        let mut guard = self.inner.lock().await;
        if let Some(mut proc) = guard.take() {
            let shutdown_req = SpeechWorkerRequest::Shutdown {
                id: Uuid::new_v4().to_string(),
            };
            if let Ok(mut line) = serde_json::to_string(&shutdown_req) {
                line.push('\n');
                let _ = tokio::time::timeout(WORKER_SHUTDOWN_TIMEOUT, async {
                    let _ = proc.stdin.write_all(line.as_bytes()).await;
                    let _ = proc.stdin.flush().await;
                    let mut reply = String::new();
                    let _ = proc.stdout.read_line(&mut reply).await;
                })
                .await;
            }
            drop(proc.stdin);
            let _ = tokio::time::timeout(WORKER_SHUTDOWN_TIMEOUT, proc.child.wait()).await;
            let _ = proc.child.kill().await;
            let _ = proc.child.wait().await;
            let _ = self.ledger.remove(&proc.ledger_id);
        }
    }

    async fn send_request(&self, req: SpeechWorkerRequest) -> Result<Value, SpeechError> {
        let mut guard = self.inner.lock().await;
        if guard.is_none() {
            let spawned = self.spawn_worker()?;
            *guard = Some(spawned);
        }

        let proc = guard.as_mut().expect("worker just initialized");
        let mut serialized = serde_json::to_string(&req).map_err(|err| {
            SpeechError::fatal(
                "speech_worker_encode_error",
                format!("failed encoding worker IPC request: {err}"),
            )
        })?;
        serialized.push('\n');

        let io_result = tokio::time::timeout(self.request_timeout, async {
            proc.stdin.write_all(serialized.as_bytes()).await?;
            proc.stdin.flush().await?;
            let mut buf = Vec::new();
            let mut reader = (&mut proc.stdout).take((MAX_WORKER_RESPONSE_BYTES + 1) as u64);
            let n = reader.read_until(b'\n', &mut buf).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "speech worker exited unexpectedly",
                ));
            }
            if buf.len() > MAX_WORKER_RESPONSE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "speech worker response exceeded maximum permitted size",
                ));
            }
            String::from_utf8(buf).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("speech worker response was not valid UTF-8: {err}"),
                )
            })
        })
        .await;

        let line = match io_result {
            Ok(Ok(line)) => line,
            Ok(Err(err)) if err.kind() == io::ErrorKind::InvalidData => {
                if let Some(broken) = guard.take() {
                    self.cleanup_broken_worker(broken).await;
                }
                return Err(SpeechError::retryable(
                    "speech_worker_protocol_error",
                    format!("invalid response from speech worker: {err}"),
                ));
            }
            Ok(Err(err)) => {
                if let Some(broken) = guard.take() {
                    self.cleanup_broken_worker(broken).await;
                }
                return Err(SpeechError::retryable(
                    "speech_worker_crashed",
                    format!("local speech worker disconnected: {err}"),
                ));
            }
            Err(_) => {
                if let Some(broken) = guard.take() {
                    self.cleanup_broken_worker(broken).await;
                }
                return Err(SpeechError::retryable(
                    "speech_worker_timeout",
                    "local speech worker request timed out",
                ));
            }
        };

        let response: SpeechWorkerResponse = match serde_json::from_str(line.trim()) {
            Ok(resp) => resp,
            Err(err) => {
                if let Some(broken) = guard.take() {
                    self.cleanup_broken_worker(broken).await;
                }
                return Err(SpeechError::retryable(
                    "speech_worker_protocol_error",
                    format!("malformed response from speech worker: {err}"),
                ));
            }
        };

        match response {
            SpeechWorkerResponse::Ok { result, .. } => Ok(result),
            SpeechWorkerResponse::Error {
                code,
                message,
                retryable,
                ..
            } => Err(SpeechError {
                code: normalize_worker_error_code(&code),
                message,
                retryable,
            }),
        }
    }

    fn spawn_worker(&self) -> Result<WorkerProcess, SpeechError> {
        let spec = match &self.launch_spec {
            Some(explicit) => explicit.clone(),
            None => SpeechWorkerLaunchSpec::self_worker(&self.home)?,
        };

        // Strictly `shell: false`, zero daemon proxy environment mutation.
        let std_cmd = self.ledger.build_command(&spec.program, &spec.args);
        let mut cmd = tokio::process::Command::from(std_cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = cmd.spawn().map_err(|err| {
            SpeechError::retryable(
                "speech_worker_spawn_failed",
                format!("failed spawning local speech worker: {err}"),
            )
        })?;
        let pid = child.id().unwrap_or(0);
        let Some(stdin) = child.stdin.take() else {
            let _ = child.start_kill();
            return Err(SpeechError::retryable(
                "speech_worker_spawn_failed",
                "speech worker stdin pipe unavailable",
            ));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            return Err(SpeechError::retryable(
                "speech_worker_spawn_failed",
                "speech worker stdout pipe unavailable",
            ));
        };

        let ledger_record = match self.ledger.register_helper(
            "speech",
            "local-worker",
            pid,
            &spec.program,
            &spec.args,
        ) {
            Ok(record) => record,
            Err(err) => {
                let _ = child.start_kill();
                return Err(SpeechError::retryable(
                    "speech_worker_ledger_error",
                    format!("failed recording speech worker in ledger: {err}"),
                ));
            }
        };

        Ok(WorkerProcess {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            pid,
            ledger_id: ledger_record.id,
        })
    }

    async fn cleanup_broken_worker(&self, mut proc: WorkerProcess) {
        let _ = proc.child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(1), proc.child.wait()).await;
        let _ = self.ledger.remove(&proc.ledger_id);
    }
}

fn normalize_worker_error_code(code: &str) -> &'static str {
    match code {
        "model_not_downloaded" => "model_not_downloaded",
        "sherpa_runtime_unavailable" => "sherpa_runtime_unavailable",
        "invalid_request" => "invalid_request",
        "invalid_audio" => "invalid_audio",
        "worker_internal_error" => "worker_internal_error",
        _ => "speech_worker_error",
    }
}

impl SpeechProvider for LocalSpeechWorkerClient {
    fn kind(&self) -> SpeechProviderKind {
        SpeechProviderKind::Local
    }

    fn transcribe<'a>(
        &'a self,
        req: SttRequest,
    ) -> SpeechFuture<'a, Result<SttResult, SpeechError>> {
        Box::pin(async move {
            let worker_req = SpeechWorkerRequest::Stt {
                id: Uuid::new_v4().to_string(),
                audio_b64: STANDARD.encode(&req.audio_pcm16le),
                sample_rate: req.sample_rate,
                language: req.language,
                prompt: req.prompt,
            };
            let result = self.send_request(worker_req).await?;
            let text = result
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    SpeechError::retryable(
                        "speech_worker_protocol_error",
                        "STT worker response missing string 'text'",
                    )
                })?
                .to_owned();
            let language = result
                .get("language")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(SttResult {
                text,
                language,
                provider: SpeechProviderKind::Local,
            })
        })
    }

    fn synthesize<'a>(
        &'a self,
        req: TtsRequest,
    ) -> SpeechFuture<'a, Result<TtsResult, SpeechError>> {
        Box::pin(async move {
            let worker_req = SpeechWorkerRequest::Tts {
                id: Uuid::new_v4().to_string(),
                text: req.text,
                voice: req.voice,
                sample_rate: req.sample_rate,
            };
            let result = self.send_request(worker_req).await?;
            let audio_b64 = result
                .get("audio_b64")
                .or_else(|| result.get("audioB64"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    SpeechError::retryable(
                        "speech_worker_protocol_error",
                        "TTS worker response missing string 'audio_b64'",
                    )
                })?;
            let audio_pcm16le = STANDARD.decode(audio_b64).map_err(|_| {
                SpeechError::retryable(
                    "speech_worker_protocol_error",
                    "TTS worker returned invalid base64 audio",
                )
            })?;
            let sample_rate = result
                .get("sample_rate")
                .or_else(|| result.get("sampleRate"))
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(req.sample_rate);
            let format = result
                .get("format")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("audio/pcm;rate={sample_rate};bits=16"));
            Ok(TtsResult {
                audio_pcm16le,
                sample_rate,
                format,
                provider: SpeechProviderKind::Local,
            })
        })
    }
}

impl TurnDetectionProvider for LocalSpeechWorkerClient {
    fn kind(&self) -> SpeechProviderKind {
        SpeechProviderKind::Local
    }

    fn vad_step<'a>(
        &'a self,
        req: VadStepRequest,
    ) -> SpeechFuture<'a, Result<VadStepResult, SpeechError>> {
        Box::pin(async move {
            let worker_req = SpeechWorkerRequest::VadStep {
                id: Uuid::new_v4().to_string(),
                audio_b64: STANDARD.encode(&req.audio_pcm16le),
                sample_rate: req.sample_rate,
                reset: req.reset,
                session_key: req.session_key,
            };
            let result = self.send_request(worker_req).await?;
            let probability = result
                .get("probability")
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            let is_speech = result
                .get("is_speech")
                .or_else(|| result.get("isSpeech"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let event = result
                .get("event")
                .and_then(Value::as_str)
                .and_then(VadEvent::parse_str)
                .unwrap_or(if is_speech {
                    VadEvent::VoiceActive
                } else {
                    VadEvent::Silence
                });
            Ok(VadStepResult {
                probability,
                is_speech,
                event,
            })
        })
    }
}

/// Built-in `--speech-worker` child-process entrypoint.
///
/// NOTE: Real `sherpa-onnx` C++/FFI inference runtime and ONNX model loading attach inside this
/// isolated process boundary (`parakeet-stt.onnx`, `sherpa-tts.onnx`, `silero_vad.onnx`). Until
/// that native runtime is linked, this worker honestly reports `sherpa_runtime_unavailable` for
/// STT/TTS inference (never fabricating transcripts) and uses deterministic PCM16LE peak-energy
/// detection for VAD steps so the IPC supervision & isolation boundary stays fully verifiable
/// without heavy ONNX C++ build dependencies.
pub fn run_speech_worker_cli(args: &[String]) -> Result<(), String> {
    let home = if let Some(raw) = args.windows(2).find(|w| w[0] == "--home").map(|w| &w[1]) {
        PathBuf::from(raw)
    } else {
        resolve_lyrel_home().map_err(|e| e.to_string())?
    };
    let models_dir = speech_models_dir(&home);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut writer = io::BufWriter::new(stdout.lock());
    let mut vad_states: HashMap<String, bool> = HashMap::new();

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: SpeechWorkerRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(err) => {
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Error {
                        id: String::new(),
                        code: "invalid_request".to_owned(),
                        message: format!("malformed worker request: {err}"),
                        retryable: false,
                    },
                )?;
                continue;
            }
        };

        match req {
            SpeechWorkerRequest::Health { id } => {
                let mut models_ready = serde_json::Map::new();
                for entry in LOCAL_MODEL_CATALOG {
                    models_ready.insert(
                        entry.id.to_owned(),
                        json!(models_dir.join(entry.filename).is_file()),
                    );
                }
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Ok {
                        id,
                        result: json!({
                            "backend": "sherpa-onnx-stub",
                            "sherpaLinked": false,
                            "home": home.to_string_lossy(),
                            "modelsDir": models_dir.to_string_lossy(),
                            "modelsReady": Value::Object(models_ready),
                        }),
                    },
                )?;
            }
            SpeechWorkerRequest::Stt { id, audio_b64, .. } => {
                if STANDARD.decode(audio_b64.as_bytes()).is_err() {
                    write_worker_response(
                        &mut writer,
                        &SpeechWorkerResponse::Error {
                            id,
                            code: "invalid_audio".to_owned(),
                            message: "invalid base64 PCM payload".to_owned(),
                            retryable: false,
                        },
                    )?;
                    continue;
                }
                let stt_model = models_dir.join("parakeet-stt.onnx");
                let (code, message) = if !stt_model.is_file() {
                    (
                        "model_not_downloaded",
                        "local STT model 'parakeet-stt' is not downloaded",
                    )
                } else {
                    (
                        "sherpa_runtime_unavailable",
                        "sherpa-onnx FFI runtime is not linked in this build; attach native inference at the --speech-worker boundary",
                    )
                };
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Error {
                        id,
                        code: code.to_owned(),
                        message: message.to_owned(),
                        retryable: false,
                    },
                )?;
            }
            SpeechWorkerRequest::Tts { id, .. } => {
                let tts_model = models_dir.join("sherpa-tts.onnx");
                let (code, message) = if !tts_model.is_file() {
                    (
                        "model_not_downloaded",
                        "local TTS model 'sherpa-tts' is not downloaded",
                    )
                } else {
                    (
                        "sherpa_runtime_unavailable",
                        "sherpa-onnx FFI runtime is not linked in this build; attach native inference at the --speech-worker boundary",
                    )
                };
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Error {
                        id,
                        code: code.to_owned(),
                        message: message.to_owned(),
                        retryable: false,
                    },
                )?;
            }
            SpeechWorkerRequest::VadStep {
                id,
                audio_b64,
                reset,
                session_key,
                ..
            } => {
                let key = session_key.as_deref().unwrap_or("default");
                if reset {
                    vad_states.remove(key);
                }
                let pcm = match STANDARD.decode(audio_b64.as_bytes()) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        write_worker_response(
                            &mut writer,
                            &SpeechWorkerResponse::Error {
                                id,
                                code: "invalid_audio".to_owned(),
                                message: "invalid base64 PCM payload".to_owned(),
                                retryable: false,
                            },
                        )?;
                        continue;
                    }
                };
                // Energy fallback until silero_vad.onnx FFI weights are linked inside this worker.
                let prev_in_speech = vad_states.get(key).copied().unwrap_or(false);
                let peak = pcm16le_peak_abs(&pcm);
                let is_speech = peak >= DEFAULT_SILENCE_PEAK_THRESHOLD;
                let event = match (prev_in_speech, is_speech) {
                    (false, true) => VadEvent::SpeechStarted,
                    (true, false) => VadEvent::SpeechStopped,
                    (true, true) => VadEvent::VoiceActive,
                    (false, false) => VadEvent::Silence,
                };
                if !is_speech {
                    vad_states.remove(key);
                } else {
                    if !vad_states.contains_key(key) && vad_states.len() >= MAX_VAD_SESSION_KEYS {
                        vad_states.clear();
                    }
                    vad_states.insert(key.to_owned(), true);
                }
                let probability = (f32::from(peak) / 32768.0).clamp(0.0, 1.0);
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Ok {
                        id,
                        result: json!({
                            "probability": probability,
                            "is_speech": is_speech,
                            "event": event.as_str(),
                            "backend": "energy-fallback",
                        }),
                    },
                )?;
            }
            SpeechWorkerRequest::Shutdown { id } => {
                write_worker_response(
                    &mut writer,
                    &SpeechWorkerResponse::Ok {
                        id,
                        result: json!({ "ok": true }),
                    },
                )?;
                break;
            }
        }
    }
    Ok(())
}

fn write_worker_response(
    writer: &mut impl Write,
    resp: &SpeechWorkerResponse,
) -> Result<(), String> {
    serde_json::to_writer(&mut *writer, resp).map_err(|e| e.to_string())?;
    writer.write_all(b"\n").map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())
}

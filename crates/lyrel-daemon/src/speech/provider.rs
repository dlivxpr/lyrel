//! Shared provider traits and secret/audio-safe types for STT, TTS, and Turn Detection (VAD).

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use thiserror::Error;

use crate::speech::config::SpeechProviderKind;

/// Boxed `Send` future returned by object-safe speech provider traits.
pub type SpeechFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Recoverable error returned by speech providers and the local speech worker client.
///
/// Messages must never contain API keys or raw PCM audio bytes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct SpeechError {
    /// Stable machine-readable error code.
    pub code: &'static str,
    /// Redacted human-readable diagnostic message.
    pub message: String,
    /// Whether retrying the operation (e.g. after worker respawn) may succeed.
    pub retryable: bool,
}

impl SpeechError {
    /// Constructs a retryable speech error.
    pub fn retryable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: true,
        }
    }

    /// Constructs a non-retryable speech error.
    pub fn fatal(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
        }
    }
}

/// Request payload passed to [`SpeechProvider::transcribe`].
#[derive(Clone, PartialEq, Eq)]
pub struct SttRequest {
    /// Raw PCM16LE mono audio bytes.
    pub audio_pcm16le: Vec<u8>,
    /// Sample rate of `audio_pcm16le` in Hertz.
    pub sample_rate: u32,
    /// Optional ISO-639-1 language hint.
    pub language: Option<String>,
    /// Optional contextual vocabulary prompt (workspace, files, domain terms).
    pub prompt: Option<String>,
}

impl fmt::Debug for SttRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SttRequest")
            .field("pcm_bytes", &self.audio_pcm16le.len())
            .field("sample_rate", &self.sample_rate)
            .field("language", &self.language)
            .field("has_prompt", &self.prompt.is_some())
            .finish()
    }
}

/// Output produced by [`SpeechProvider::transcribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SttResult {
    /// Recognized transcript text.
    pub text: String,
    /// Optional detected language code.
    pub language: Option<String>,
    /// Provider that produced this result.
    pub provider: SpeechProviderKind,
}

/// Request payload passed to [`SpeechProvider::synthesize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsRequest {
    /// Text to synthesize.
    pub text: String,
    /// Optional voice identifier override.
    pub voice: Option<String>,
    /// Desired output sample rate in Hertz (typically `16000`).
    pub sample_rate: u32,
}

/// Output produced by [`SpeechProvider::synthesize`].
#[derive(Clone, PartialEq, Eq)]
pub struct TtsResult {
    /// Raw PCM16LE mono audio bytes.
    pub audio_pcm16le: Vec<u8>,
    /// Actual sample rate of `audio_pcm16le` in Hertz.
    pub sample_rate: u32,
    /// Format descriptor (e.g. `"audio/pcm;rate=16000;bits=16"`).
    pub format: String,
    /// Provider that produced this audio.
    pub provider: SpeechProviderKind,
}

impl fmt::Debug for TtsResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TtsResult")
            .field("pcm_bytes", &self.audio_pcm16le.len())
            .field("sample_rate", &self.sample_rate)
            .field("format", &self.format)
            .field("provider", &self.provider)
            .finish()
    }
}

/// Request payload passed to [`TurnDetectionProvider::vad_step`].
#[derive(Clone, PartialEq, Eq)]
pub struct VadStepRequest {
    /// Raw PCM16LE mono frame bytes.
    pub audio_pcm16le: Vec<u8>,
    /// Sample rate of `audio_pcm16le` in Hertz.
    pub sample_rate: u32,
    /// Whether to reset internal VAD state before evaluating this frame.
    pub reset: bool,
    /// Optional per-session key isolating VAD state across concurrent voice sessions.
    pub session_key: Option<String>,
}

impl fmt::Debug for VadStepRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VadStepRequest")
            .field("pcm_bytes", &self.audio_pcm16le.len())
            .field("sample_rate", &self.sample_rate)
            .field("reset", &self.reset)
            .field("has_session_key", &self.session_key.is_some())
            .finish()
    }
}

/// Discrete turn-detection event produced by a VAD step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    /// Transition from silence to speech (barge-in trigger).
    SpeechStarted,
    /// Transition from speech to silence.
    SpeechStopped,
    /// Continued speech activity.
    VoiceActive,
    /// Continued silence.
    Silence,
}

impl VadEvent {
    /// Parses a wire string emitted by the speech worker.
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "speech_started" => Some(Self::SpeechStarted),
            "speech_stopped" => Some(Self::SpeechStopped),
            "voice_active" => Some(Self::VoiceActive),
            "silence" => Some(Self::Silence),
            _ => None,
        }
    }

    /// Canonical wire string for IPC serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SpeechStarted => "speech_started",
            Self::SpeechStopped => "speech_stopped",
            Self::VoiceActive => "voice_active",
            Self::Silence => "silence",
        }
    }
}

/// Result produced by [`TurnDetectionProvider::vad_step`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadStepResult {
    /// Estimated speech probability in `[0.0, 1.0]`.
    pub probability: f32,
    /// Whether the frame is classified as speech.
    pub is_speech: bool,
    /// Resulting transition/state event.
    pub event: VadEvent,
}

/// Abstraction over speech-to-text and text-to-speech backends (`local`, `openai`).
pub trait SpeechProvider: Send + Sync {
    /// Returns the provider kind identifier.
    fn kind(&self) -> SpeechProviderKind;

    /// Transcribes a PCM16LE mono buffer into text.
    fn transcribe<'a>(
        &'a self,
        req: SttRequest,
    ) -> SpeechFuture<'a, Result<SttResult, SpeechError>>;

    /// Synthesizes text into PCM16LE mono audio.
    fn synthesize<'a>(
        &'a self,
        req: TtsRequest,
    ) -> SpeechFuture<'a, Result<TtsResult, SpeechError>>;
}

/// Abstraction over voice activity / turn detection backends.
pub trait TurnDetectionProvider: Send + Sync {
    /// Returns the provider kind identifier.
    fn kind(&self) -> SpeechProviderKind;

    /// Evaluates one PCM16LE mono frame and reports speech activity/transitions.
    fn vad_step<'a>(
        &'a self,
        req: VadStepRequest,
    ) -> SpeechFuture<'a, Result<VadStepResult, SpeechError>>;
}

/// Replaces any exact occurrence of `secret` in `text` with `"<redacted>"`.
pub fn redact_secret(text: &str, secret: Option<&str>) -> String {
    let Some(secret) = secret.map(str::trim).filter(|s| !s.is_empty()) else {
        return text.to_owned();
    };
    text.replace(secret, "<redacted>")
}

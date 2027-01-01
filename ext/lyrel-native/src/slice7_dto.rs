//! Typed DTOs, request builders, and pure JSON parsers for Slice 7:
//! Voice capabilities, hot-switchable speech configuration, local `sherpa-onnx` speech models,
//! streaming Dictation, and Realtime Voice (`VoiceSpeech` domain).
//!
//! All types and parsers are `wasm32`-clean with zero panics and NEVER return, cache, or log
//! raw `openaiApiKey` secrets or raw PCM audio frames.

use std::fmt;

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Canonical default OpenAI API base URL matching `lyrel-daemon`.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Canonical default OpenAI STT model matching `lyrel-daemon`.
pub const DEFAULT_OPENAI_STT_MODEL: &str = "whisper-1";

/// Canonical default OpenAI TTS model matching `lyrel-daemon`.
pub const DEFAULT_OPENAI_TTS_MODEL: &str = "tts-1";

/// Canonical default OpenAI TTS voice matching `lyrel-daemon`.
pub const DEFAULT_OPENAI_TTS_VOICE: &str = "alloy";

// -----------------------------------------------------------------------------
// Capabilities DTO
// -----------------------------------------------------------------------------

/// Voice capabilities advertised inside `server_info.capabilities.voice`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCapabilitiesDto {
    /// Whether dictation streaming is enabled on the host.
    pub dictation: bool,
    /// Whether realtime voice mode is enabled on the host.
    pub voice: bool,
}

/// Parses `server_info.capabilities.voice` into [`VoiceCapabilitiesDto`].
///
/// Returns `None` when the host omits `capabilities.voice`.
pub fn parse_voice_capabilities(server_info: &Value) -> Option<VoiceCapabilitiesDto> {
    let voice = server_info.get("capabilities")?.get("voice")?;
    if !voice.is_object() {
        return None;
    }
    Some(VoiceCapabilitiesDto {
        dictation: voice
            .get("dictation")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        voice: voice.get("voice").and_then(Value::as_bool).unwrap_or(false),
    })
}

// -----------------------------------------------------------------------------
// Speech Configuration DTOs (secret-redacted!)
// -----------------------------------------------------------------------------

/// Secret-redacted effective speech configuration snapshot.
///
/// Raw `openaiApiKey` values are NEVER returned by reads; only `openai_api_key_configured`
/// indicates whether a key is stored on the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct SpeechConfigDto {
    /// Whether dictation streaming is enabled (daemon default `true`).
    pub dictation_enabled: bool,
    /// Dictation STT provider (`"local"` or `"openai"`).
    pub dictation_provider: String,
    /// Whether realtime voice mode is enabled (daemon default `false`).
    pub voice_enabled: bool,
    /// Realtime voice turn-detection / VAD provider (`"local"` or `"openai"`).
    pub voice_turn_detection: String,
    /// Realtime voice STT provider (`"local"` or `"openai"`).
    pub voice_stt: String,
    /// Realtime voice TTS provider (`"local"` or `"openai"`).
    pub voice_tts: String,
    /// OpenAI-compatible API base URL.
    pub openai_base_url: String,
    /// OpenAI transcription model identifier.
    pub openai_stt_model: String,
    /// OpenAI synthesis model identifier.
    pub openai_tts_model: String,
    /// OpenAI synthesis voice identifier.
    pub openai_tts_voice: String,
    /// Whether a non-empty OpenAI API key is configured on the daemon.
    pub openai_api_key_configured: bool,
}

impl Default for SpeechConfigDto {
    fn default() -> Self {
        Self {
            dictation_enabled: true,
            dictation_provider: "local".to_owned(),
            voice_enabled: false,
            voice_turn_detection: "local".to_owned(),
            voice_stt: "local".to_owned(),
            voice_tts: "local".to_owned(),
            openai_base_url: DEFAULT_OPENAI_BASE_URL.to_owned(),
            openai_stt_model: DEFAULT_OPENAI_STT_MODEL.to_owned(),
            openai_tts_model: DEFAULT_OPENAI_TTS_MODEL.to_owned(),
            openai_tts_voice: DEFAULT_OPENAI_TTS_VOICE.to_owned(),
            openai_api_key_configured: false,
        }
    }
}

/// Patch DTO for updating daemon speech configuration via `set_daemon_config_request`.
///
/// `openai_api_key` is redacted in `Debug` output. Use `clear_openai_api_key: true` to
/// transmit an explicit JSON `null` clear for `speech.openai.apiKey`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct SpeechConfigPatchInputDto {
    /// Optional toggle for dictation streaming.
    pub dictation_enabled: Option<bool>,
    /// Optional dictation STT provider (`"local"` or `"openai"`).
    pub dictation_provider: Option<String>,
    /// Optional toggle for realtime voice mode.
    pub voice_enabled: Option<bool>,
    /// Optional turn-detection provider (`"local"` or `"openai"`).
    pub voice_turn_detection: Option<String>,
    /// Optional realtime voice STT provider (`"local"` or `"openai"`).
    pub voice_stt: Option<String>,
    /// Optional realtime voice TTS provider (`"local"` or `"openai"`).
    pub voice_tts: Option<String>,
    /// Optional OpenAI-compatible base URL.
    pub openai_base_url: Option<String>,
    /// Optional OpenAI API key (redacted in `Debug` and never logged).
    pub openai_api_key: Option<String>,
    /// When `true`, sends JSON `null` for `speech.openai.apiKey` to clear the stored key.
    pub clear_openai_api_key: Option<bool>,
    /// Optional OpenAI STT model identifier.
    pub openai_stt_model: Option<String>,
    /// Optional OpenAI TTS model identifier.
    pub openai_tts_model: Option<String>,
    /// Optional OpenAI TTS voice identifier.
    pub openai_tts_voice: Option<String>,
}

impl fmt::Debug for SpeechConfigPatchInputDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpeechConfigPatchInputDto")
            .field("dictation_enabled", &self.dictation_enabled)
            .field("dictation_provider", &self.dictation_provider)
            .field("voice_enabled", &self.voice_enabled)
            .field("voice_turn_detection", &self.voice_turn_detection)
            .field("voice_stt", &self.voice_stt)
            .field("voice_tts", &self.voice_tts)
            .field("openai_base_url", &self.openai_base_url)
            .field(
                "openai_api_key",
                &self.openai_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("clear_openai_api_key", &self.clear_openai_api_key)
            .field("openai_stt_model", &self.openai_stt_model)
            .field("openai_tts_model", &self.openai_tts_model)
            .field("openai_tts_voice", &self.openai_tts_voice)
            .finish()
    }
}

fn normalize_provider(raw: &str, field: &str) -> Result<String, String> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "local" | "openai" => Ok(lower),
        _ => Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("{field} must be \"local\" or \"openai\", got '{raw}'"),
            false,
        )),
    }
}

fn parse_provider_lenient(raw: Option<&str>) -> Option<String> {
    raw.and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
        "local" => Some("local".to_owned()),
        "openai" => Some("openai".to_owned()),
        _ => None,
    })
}

fn apply_speech_overlay(cfg: &mut SpeechConfigDto, speech: &Map<String, Value>) {
    if let Some(dictation) = speech.get("dictation").and_then(Value::as_object) {
        if let Some(enabled) = dictation.get("enabled").and_then(Value::as_bool) {
            cfg.dictation_enabled = enabled;
        }
        if let Some(provider) =
            parse_provider_lenient(dictation.get("provider").and_then(Value::as_str))
        {
            cfg.dictation_provider = provider;
        }
    }
    if let Some(voice) = speech.get("voice").and_then(Value::as_object) {
        if let Some(enabled) = voice.get("enabled").and_then(Value::as_bool) {
            cfg.voice_enabled = enabled;
        }
        if let Some(td) = parse_provider_lenient(
            voice
                .get("turnDetection")
                .or_else(|| voice.get("turn_detection"))
                .and_then(Value::as_str),
        ) {
            cfg.voice_turn_detection = td;
        }
        if let Some(stt) = parse_provider_lenient(voice.get("stt").and_then(Value::as_str)) {
            cfg.voice_stt = stt;
        }
        if let Some(tts) = parse_provider_lenient(voice.get("tts").and_then(Value::as_str)) {
            cfg.voice_tts = tts;
        }
    }
    if let Some(openai) = speech.get("openai").and_then(Value::as_object) {
        if let Some(base_url) = openai
            .get("baseUrl")
            .or_else(|| openai.get("base_url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.openai_base_url = base_url.trim_end_matches('/').to_owned();
        }
        if let Some(configured) = openai.get("apiKeyConfigured").and_then(Value::as_bool) {
            cfg.openai_api_key_configured = configured;
        } else if let Some(key_val) = openai.get("apiKey").or_else(|| openai.get("api_key")) {
            cfg.openai_api_key_configured = match key_val {
                Value::Null => false,
                Value::String(s) => !s.trim().is_empty(),
                _ => false,
            };
        }
        if let Some(model) = openai
            .get("sttModel")
            .or_else(|| openai.get("stt_model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.openai_stt_model = model.to_owned();
        }
        if let Some(model) = openai
            .get("ttsModel")
            .or_else(|| openai.get("tts_model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.openai_tts_model = model.to_owned();
        }
        if let Some(voice) = openai
            .get("ttsVoice")
            .or_else(|| openai.get("tts_voice"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.openai_tts_voice = voice.to_owned();
        }
    }
}

/// Parses a secret-redacted [`SpeechConfigDto`] from `get_daemon_config_response` or
/// `set_daemon_config_response` JSON.
pub fn parse_speech_config_from_daemon_config(resp: &Value) -> SpeechConfigDto {
    let config = resp
        .get("payload")
        .and_then(|p| p.get("config"))
        .or_else(|| resp.get("config"))
        .unwrap_or(resp);
    let mut cfg = SpeechConfigDto::default();
    if let Some(speech) = config
        .get("daemon")
        .and_then(|d| d.get("speech"))
        .and_then(Value::as_object)
    {
        apply_speech_overlay(&mut cfg, speech);
    }
    if let Some(speech) = config.get("speech").and_then(Value::as_object) {
        apply_speech_overlay(&mut cfg, speech);
    }
    cfg
}

/// Builds a `set_daemon_config_request` message updating only the supplied speech fields.
pub fn build_set_speech_config_request(patch: &SpeechConfigPatchInputDto) -> Result<Value, String> {
    let mut speech = Map::new();

    let mut dictation = Map::new();
    if let Some(enabled) = patch.dictation_enabled {
        dictation.insert("enabled".to_owned(), Value::Bool(enabled));
    }
    if let Some(provider) = &patch.dictation_provider {
        let norm = normalize_provider(provider, "dictationProvider")?;
        dictation.insert("provider".to_owned(), Value::String(norm));
    }
    if !dictation.is_empty() {
        speech.insert("dictation".to_owned(), Value::Object(dictation));
    }

    let mut voice = Map::new();
    if let Some(enabled) = patch.voice_enabled {
        voice.insert("enabled".to_owned(), Value::Bool(enabled));
    }
    if let Some(td) = &patch.voice_turn_detection {
        let norm = normalize_provider(td, "voiceTurnDetection")?;
        voice.insert("turnDetection".to_owned(), Value::String(norm));
    }
    if let Some(stt) = &patch.voice_stt {
        let norm = normalize_provider(stt, "voiceStt")?;
        voice.insert("stt".to_owned(), Value::String(norm));
    }
    if let Some(tts) = &patch.voice_tts {
        let norm = normalize_provider(tts, "voiceTts")?;
        voice.insert("tts".to_owned(), Value::String(norm));
    }
    if !voice.is_empty() {
        speech.insert("voice".to_owned(), Value::Object(voice));
    }

    let mut openai = Map::new();
    if let Some(base_url) = &patch.openai_base_url {
        let trimmed = base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "openaiBaseUrl must not be empty",
                false,
            ));
        }
        openai.insert("baseUrl".to_owned(), Value::String(trimmed.to_owned()));
    }
    if patch.clear_openai_api_key == Some(true) {
        openai.insert("apiKey".to_owned(), Value::Null);
    } else if let Some(api_key) = &patch.openai_api_key {
        let trimmed = api_key.trim();
        if trimmed.is_empty() {
            openai.insert("apiKey".to_owned(), Value::Null);
        } else {
            openai.insert("apiKey".to_owned(), Value::String(trimmed.to_owned()));
        }
    }
    if let Some(model) = &patch.openai_stt_model {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "openaiSttModel must not be empty",
                false,
            ));
        }
        openai.insert("sttModel".to_owned(), Value::String(trimmed.to_owned()));
    }
    if let Some(model) = &patch.openai_tts_model {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "openaiTtsModel must not be empty",
                false,
            ));
        }
        openai.insert("ttsModel".to_owned(), Value::String(trimmed.to_owned()));
    }
    if let Some(voice_id) = &patch.openai_tts_voice {
        let trimmed = voice_id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "openaiTtsVoice must not be empty",
                false,
            ));
        }
        openai.insert("ttsVoice".to_owned(), Value::String(trimmed.to_owned()));
    }
    if !openai.is_empty() {
        speech.insert("openai".to_owned(), Value::Object(openai));
    }

    Ok(json!({
        "type": "set_daemon_config_request",
        "config": {
            "speech": Value::Object(speech),
        }
    }))
}

// -----------------------------------------------------------------------------
// Local Speech Models DTOs
// -----------------------------------------------------------------------------

/// Metadata describing a local `sherpa-onnx` speech model entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct LocalSpeechModelDto {
    /// Stable model identifier (e.g. `"parakeet-stt"`, `"sherpa-tts"`, `"silero-vad"`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Model category (`"stt"`, `"tts"`, or `"vad"`).
    pub kind: String,
    /// Availability state (`"not_downloaded"`, `"downloading"`, `"ready"`, or `"error"`).
    pub status: String,
    /// Expected or actual size on disk in bytes.
    pub size_bytes: Option<u64>,
    /// Download progress percentage (`0..=100`) while downloading.
    pub progress: Option<u32>,
    /// Optional error message when `status == "error"`.
    pub error: Option<String>,
}

/// Response snapshot returned by `HostApi.listLocalSpeechModels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct LocalSpeechModelsListResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Known local speech models and their states.
    pub models: Vec<LocalSpeechModelDto>,
    /// Optional error message reported by the daemon.
    pub error: Option<String>,
}

/// Result returned by `HostApi.downloadLocalSpeechModel` and `HostApi.deleteLocalSpeechModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct LocalSpeechModelActionResultDto {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target model identifier.
    pub model_id: String,
    /// Whether the operation succeeded.
    pub ok: bool,
    /// Updated model descriptor when returned by download.
    pub model: Option<LocalSpeechModelDto>,
    /// Optional error message when `ok == false`.
    pub error: Option<String>,
}

fn parse_local_speech_model(val: &Value) -> Option<LocalSpeechModelDto> {
    let id = val.get("id")?.as_str()?.to_owned();
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_owned();
    let kind = val
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("stt")
        .to_owned();
    let status = val
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("not_downloaded")
        .to_owned();
    let size_bytes = val.get("sizeBytes").and_then(Value::as_u64);
    let progress = val
        .get("progress")
        .and_then(Value::as_u64)
        .map(|p| p.min(100) as u32);
    let error = val
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(LocalSpeechModelDto {
        id,
        name,
        kind,
        status,
        size_bytes,
        progress,
        error,
    })
}

/// Parses `speech.local_models.list.response` JSON into [`LocalSpeechModelsListResultDto`].
pub fn parse_local_speech_models_list_response(
    resp: &Value,
) -> Result<LocalSpeechModelsListResultDto, String> {
    let payload = resp.get("payload").unwrap_or(resp);
    let request_id = payload
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let models = payload
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_local_speech_model).collect())
        .unwrap_or_default();
    let error = payload
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok(LocalSpeechModelsListResultDto {
        request_id,
        models,
        error,
    })
}

/// Parses `speech.local_models.download.response` or `delete.response` into
/// [`LocalSpeechModelActionResultDto`].
pub fn parse_local_speech_model_action_response(
    resp: &Value,
) -> Result<LocalSpeechModelActionResultDto, String> {
    let payload = resp.get("payload").unwrap_or(resp);
    let request_id = payload
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let model_id = payload
        .get("modelId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                "local speech model response missing modelId",
                false,
            )
        })?
        .to_owned();
    let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let model = payload.get("model").and_then(parse_local_speech_model);
    let error = payload
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok(LocalSpeechModelActionResultDto {
        request_id,
        model_id,
        ok,
        model,
        error,
    })
}

// -----------------------------------------------------------------------------
// Dictation DTOs
// -----------------------------------------------------------------------------

/// Input options for `HostApi.startDictation`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DictationStartInputDto {
    /// Optional explicit dictation stream identifier (auto-generated when omitted).
    pub dictation_id: Option<String>,
    /// Optional contextual prompt (workspace, files, domain terms) sent to STT.
    pub transcription_prompt: Option<String>,
    /// Use deterministic synthetic PCM capture instead of opening a physical microphone.
    pub use_synthetic: Option<bool>,
    /// Optional default source sample rate in Hz for subsequent chunks (defaults to `16000`).
    pub source_rate_hz: Option<u32>,
    /// Optional input audio device identifier (defaults to system default input device).
    pub device_id: Option<String>,
    /// When `use_synthetic` is `true`, optionally simulate OS microphone permission denial.
    pub simulate_permission_denied: Option<bool>,
}

/// Outcome returned by `HostApi.sendDictationPcmBase64`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DictationChunkResultDto {
    /// Active dictation stream identifier.
    pub dictation_id: String,
    /// Zero-based chunk sequence number transmitted to the daemon.
    pub seq: u64,
    /// Number of normalized 16 kHz PCM16LE mono bytes transmitted.
    pub bytes_sent: u32,
    /// Canonical wire audio format MIME descriptor.
    pub format: String,
    /// Normalized RMS energy (`0.0..=1.0`) measured on the chunk.
    pub level_rms: f64,
}

/// Read-only snapshot of Rust-owned dictation stream state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct DictationStateDto {
    /// Whether a dictation stream is currently active (recording or finalizing).
    pub active: bool,
    /// Active or most recent dictation stream identifier.
    pub dictation_id: Option<String>,
    /// State machine label: `"idle"`, `"recording"`, `"finalizing"`, `"final"`, `"cancelled"`, or `"error"`.
    pub state: String,
    /// Next chunk sequence number to send.
    pub next_seq: u64,
    /// Highest contiguous chunk sequence acknowledged by the daemon (`-1` before chunk 0).
    pub ack_seq: i64,
    /// Dynamic finish timeout ceiling reported by `dictation_stream_finish_accepted`.
    pub finish_timeout_ms: Option<u64>,
    /// Latest partial transcript text.
    pub partial_text: Option<String>,
    /// Final committed transcript text from the last completed stream.
    pub final_text: Option<String>,
    /// Latest error code/message if the stream failed.
    pub last_error: Option<String>,
    /// Whether a `KeepAwake` lease is currently held for dictation.
    pub keep_awake_active: bool,
}

// -----------------------------------------------------------------------------
// Realtime Voice DTOs
// -----------------------------------------------------------------------------

/// Result of `HostApi.setVoiceMode` parsed from `set_voice_mode_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModeResultDto {
    /// Whether voice mode is now enabled.
    pub enabled: bool,
    /// Optional correlating request identifier.
    pub request_id: Option<String>,
    /// Associated agent identifier (if enabled).
    pub agent_id: Option<String>,
    /// Stable error code when rejected (e.g. `"voice_mode_disabled"`, `"missing_local_models"`).
    pub error_code: Option<String>,
    /// Human-readable error message when rejected.
    pub error: Option<String>,
}

/// Parses `set_voice_mode_response` into [`VoiceModeResultDto`].
pub fn parse_set_voice_mode_response(resp: &Value) -> Result<VoiceModeResultDto, String> {
    let payload = resp.get("payload").unwrap_or(resp);
    let enabled = payload
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(VoiceModeResultDto {
        enabled,
        request_id: payload
            .get("requestId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        agent_id: payload
            .get("agentId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        error_code: payload
            .get("errorCode")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        error: payload
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// Read-only snapshot of Rust-owned Realtime Voice session state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionStateDto {
    /// Whether a realtime voice session is currently active.
    pub active: bool,
    /// Current state: `"idle"`, `"listening"`, `"thinking"`, `"speaking"`, `"interrupted"`, or `"suspended"`.
    pub state: String,
    /// Associated target or hidden background agent identifier.
    pub agent_id: Option<String>,
    /// Whether local microphone transmission is muted.
    pub muted: bool,
    /// Whether the session uses synthetic PCM capture/playback.
    pub use_synthetic: bool,
    /// Queued local TTS playback bytes awaiting output/drain.
    pub queued_playback_bytes: u32,
    /// Pending unacknowledged `audio_output` playback item IDs.
    pub pending_playback_ids: Vec<String>,
    /// Whether a `KeepAwake` lease is currently held for realtime voice.
    pub keep_awake_active: bool,
    /// Latest normalized RMS audio level (`0.0..=1.0`).
    pub level_rms: f64,
    /// Latest user transcription text.
    pub last_transcript: Option<String>,
    /// Latest assistant text chunk.
    pub last_assistant_text: Option<String>,
    /// Latest recoverable error string, if any.
    pub last_error: Option<String>,
}

// -----------------------------------------------------------------------------
// Inbound VoiceSpeech Event DTO & Classifier
// -----------------------------------------------------------------------------

/// Structured event pushed to `HostApi.onVoiceSpeechEvent` listeners.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSpeechEventDto {
    /// Wire event tag (e.g. `"dictation_stream_ack"`, `"voice_input_state"`, `"audio_output"`).
    pub kind: String,
    /// Owning host identifier.
    pub host_id: String,
    /// Serialized JSON object of the event `payload` (never logged).
    pub payload_json: String,
}

/// Wire tags forwarded to `HostApi.onVoiceSpeechEvent` and `HostRuntime.onEvent`.
pub const VOICE_SPEECH_EVENT_TAGS: &[&str] = &[
    "dictation_stream_ack",
    "dictation_stream_finish_accepted",
    "dictation_stream_partial",
    "dictation_stream_final",
    "dictation_stream_error",
    "set_voice_mode_response",
    "voice_input_state",
    "transcription_result",
    "assistant_chunk",
    "audio_output",
];

/// Maps a wire tag to its camelCase `RuntimeEventDto.kind` name.
pub fn voice_runtime_event_kind(wire_tag: &str) -> Option<&'static str> {
    match wire_tag {
        "dictation_stream_ack" => Some("dictationStreamAck"),
        "dictation_stream_finish_accepted" => Some("dictationStreamFinishAccepted"),
        "dictation_stream_partial" => Some("dictationStreamPartial"),
        "dictation_stream_final" => Some("dictationStreamFinal"),
        "dictation_stream_error" => Some("dictationStreamError"),
        "set_voice_mode_response" => Some("setVoiceModeResponse"),
        "voice_input_state" => Some("voiceInputState"),
        "transcription_result" => Some("transcriptionResult"),
        "assistant_chunk" => Some("assistantChunk"),
        "audio_output" => Some("audioOutput"),
        _ => None,
    }
}

/// Parses an inbound session notification into a [`VoiceSpeechEventDto`] if it belongs to
/// the `VoiceSpeech` streaming/event subset.
pub fn parse_voice_speech_event(host_id: &str, msg: &Value) -> Option<VoiceSpeechEventDto> {
    let tag = msg.get("type").and_then(Value::as_str)?;
    if !VOICE_SPEECH_EVENT_TAGS.contains(&tag) {
        return None;
    }
    let payload = msg.get("payload").unwrap_or(&Value::Null);
    let payload_json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    Some(VoiceSpeechEventDto {
        kind: tag.to_owned(),
        host_id: host_id.to_owned(),
        payload_json,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_voice_capabilities_from_server_info() {
        let present = json!({
            "capabilities": {
                "voice": { "dictation": true, "voice": false }
            }
        });
        assert_eq!(
            parse_voice_capabilities(&present),
            Some(VoiceCapabilitiesDto {
                dictation: true,
                voice: false,
            })
        );

        let missing = json!({ "features": { "speechSettings": true } });
        assert_eq!(parse_voice_capabilities(&missing), None);

        let non_object = json!({ "capabilities": { "voice": true } });
        assert_eq!(parse_voice_capabilities(&non_object), None);
    }

    #[test]
    fn parses_speech_config_redacting_raw_api_key_and_applying_overlay() {
        let resp = json!({
            "payload": {
                "config": {
                    "daemon": {
                        "speech": {
                            "dictation": { "enabled": false, "provider": "openai" },
                            "voice": { "enabled": false, "tts": "openai" }
                        }
                    },
                    "speech": {
                        "dictation": { "enabled": true },
                        "voice": { "enabled": true, "turnDetection": "local", "stt": "openai" },
                        "openai": {
                            "baseUrl": "http://127.0.0.1:9999/v1/",
                            "apiKey": "sk-super-secret-value",
                            "sttModel": "gpt-4o-transcribe",
                            "ttsModel": "tts-1-hd",
                            "ttsVoice": "nova"
                        }
                    }
                }
            }
        });
        let cfg = parse_speech_config_from_daemon_config(&resp);
        assert!(cfg.dictation_enabled);
        assert_eq!(cfg.dictation_provider, "openai");
        assert!(cfg.voice_enabled);
        assert_eq!(cfg.voice_turn_detection, "local");
        assert_eq!(cfg.voice_stt, "openai");
        assert_eq!(cfg.voice_tts, "openai");
        assert_eq!(cfg.openai_base_url, "http://127.0.0.1:9999/v1");
        assert_eq!(cfg.openai_stt_model, "gpt-4o-transcribe");
        assert_eq!(cfg.openai_tts_model, "tts-1-hd");
        assert_eq!(cfg.openai_tts_voice, "nova");
        assert!(cfg.openai_api_key_configured);

        // Secret value must NEVER appear in serialized DTO or Debug output.
        let json_out = serde_json::to_string(&cfg).unwrap();
        assert!(!json_out.contains("sk-super-secret-value"));
        assert!(!format!("{cfg:?}").contains("sk-super-secret-value"));
    }

    #[test]
    fn builds_set_speech_config_patch_with_tri_state_clear_and_redacted_debug() {
        let patch = SpeechConfigPatchInputDto {
            dictation_provider: Some("OPENAI".to_owned()),
            voice_enabled: Some(true),
            openai_api_key: Some("sk-secret-123".to_owned()),
            ..Default::default()
        };
        assert!(!format!("{patch:?}").contains("sk-secret-123"));
        assert!(format!("{patch:?}").contains("[REDACTED]"));

        let req = build_set_speech_config_request(&patch).unwrap();
        assert_eq!(req["type"], "set_daemon_config_request");
        assert_eq!(req["config"]["speech"]["dictation"]["provider"], "openai");
        assert_eq!(req["config"]["speech"]["voice"]["enabled"], true);
        assert_eq!(req["config"]["speech"]["openai"]["apiKey"], "sk-secret-123");

        let clear = SpeechConfigPatchInputDto {
            clear_openai_api_key: Some(true),
            openai_api_key: Some("ignored-when-clearing".to_owned()),
            ..Default::default()
        };
        let clear_req = build_set_speech_config_request(&clear).unwrap();
        assert!(clear_req["config"]["speech"]["openai"]["apiKey"].is_null());

        let bad = SpeechConfigPatchInputDto {
            voice_stt: Some("unknown".to_owned()),
            ..Default::default()
        };
        assert!(build_set_speech_config_request(&bad).is_err());
    }

    #[test]
    fn parses_local_speech_models_list_and_action_responses() {
        let list_resp = json!({
            "type": "speech.local_models.list.response",
            "payload": {
                "requestId": "req_1",
                "models": [
                    {
                        "id": "parakeet-stt",
                        "name": "Parakeet STT",
                        "kind": "stt",
                        "status": "ready",
                        "sizeBytes": 1234
                    },
                    {
                        "id": "silero-vad",
                        "name": "Silero VAD",
                        "kind": "vad",
                        "status": "downloading",
                        "progress": 64
                    }
                ],
                "error": null
            }
        });
        let parsed = parse_local_speech_models_list_response(&list_resp).unwrap();
        assert_eq!(parsed.request_id, "req_1");
        assert_eq!(parsed.models.len(), 2);
        assert_eq!(parsed.models[0].size_bytes, Some(1234));
        assert_eq!(parsed.models[1].progress, Some(64));

        let dl_resp = json!({
            "type": "speech.local_models.download.response",
            "payload": {
                "requestId": "req_2",
                "modelId": "silero-vad",
                "ok": true,
                "model": {
                    "id": "silero-vad",
                    "name": "Silero VAD",
                    "kind": "vad",
                    "status": "ready",
                    "sizeBytes": 512
                }
            }
        });
        let dl = parse_local_speech_model_action_response(&dl_resp).unwrap();
        assert!(dl.ok);
        assert_eq!(dl.model_id, "silero-vad");
        assert_eq!(dl.model.as_ref().map(|m| m.status.as_str()), Some("ready"));
    }

    #[test]
    fn parses_all_ten_voice_speech_events_and_ignores_unrelated() {
        for tag in VOICE_SPEECH_EVENT_TAGS {
            let msg = json!({ "type": tag, "payload": { "ok": true } });
            let evt = parse_voice_speech_event("h1", &msg).expect("should parse event");
            assert_eq!(evt.kind, *tag);
            assert_eq!(evt.host_id, "h1");
            assert!(voice_runtime_event_kind(tag).is_some());
        }
        assert!(
            parse_voice_speech_event("h1", &json!({ "type": "pong", "payload": {} })).is_none()
        );
    }
}

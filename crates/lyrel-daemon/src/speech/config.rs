//! Speech runtime defaults and hot-switchable configuration resolver backed by `DaemonConfigStore`.
//!
//! Default policy (matches Paseo `v0.22.4`):
//! - Dictation is **enabled** (`true`) using provider `local`.
//! - Voice mode is **disabled** (`false`) with `turn_detection`, `stt`, and `tts` all defaulting to `local`.

use std::fmt;
use std::sync::Arc;

use lyrel_protocol::capabilities::VoiceCapabilities;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::daemon_config::{DaemonConfigError, DaemonConfigStore};

/// Default OpenAI API base URL.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Default OpenAI STT model.
pub const DEFAULT_OPENAI_STT_MODEL: &str = "whisper-1";

/// Default OpenAI TTS model.
pub const DEFAULT_OPENAI_TTS_MODEL: &str = "tts-1";

/// Default OpenAI TTS voice.
pub const DEFAULT_OPENAI_TTS_VOICE: &str = "alloy";

/// Closed set of supported speech backend providers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechProviderKind {
    /// Local `sherpa-onnx` inference running inside an isolated `--speech-worker` subprocess.
    #[default]
    Local,
    /// OpenAI cloud speech API routed through the daemon's outbound proxy.
    OpenAi,
}

impl SpeechProviderKind {
    /// Canonical lowercase configuration string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
        }
    }

    fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "openai" => Some(Self::OpenAi),
            _ => None,
        }
    }
}

/// Effective speech configuration snapshot.
///
/// `Debug` intentionally redacts `openai_api_key` so secrets never reach logs or diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct SpeechConfig {
    /// Whether dictation streaming is enabled (default `true`).
    pub dictation_enabled: bool,
    /// Provider backing dictation STT (default `local`).
    pub dictation_provider: SpeechProviderKind,
    /// Whether realtime voice mode is enabled (default `false`).
    pub voice_mode_enabled: bool,
    /// Provider backing realtime turn detection / VAD (default `local`).
    pub voice_turn_detection: SpeechProviderKind,
    /// Provider backing realtime voice STT (default `local`).
    pub voice_stt: SpeechProviderKind,
    /// Provider backing realtime voice TTS (default `local`).
    pub voice_tts: SpeechProviderKind,
    /// OpenAI API base URL (overridable for loopback mock tests or compatible gateways).
    pub openai_base_url: String,
    /// Optional OpenAI API key (never hardcoded, never logged).
    pub openai_api_key: Option<String>,
    /// OpenAI transcription model identifier.
    pub openai_stt_model: String,
    /// OpenAI speech synthesis model identifier.
    pub openai_tts_model: String,
    /// OpenAI speech synthesis voice identifier.
    pub openai_tts_voice: String,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            dictation_enabled: true,
            dictation_provider: SpeechProviderKind::Local,
            voice_mode_enabled: false,
            voice_turn_detection: SpeechProviderKind::Local,
            voice_stt: SpeechProviderKind::Local,
            voice_tts: SpeechProviderKind::Local,
            openai_base_url: DEFAULT_OPENAI_BASE_URL.to_owned(),
            openai_api_key: None,
            openai_stt_model: DEFAULT_OPENAI_STT_MODEL.to_owned(),
            openai_tts_model: DEFAULT_OPENAI_TTS_MODEL.to_owned(),
            openai_tts_voice: DEFAULT_OPENAI_TTS_VOICE.to_owned(),
        }
    }
}

impl fmt::Debug for SpeechConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpeechConfig")
            .field("dictation_enabled", &self.dictation_enabled)
            .field("dictation_provider", &self.dictation_provider)
            .field("voice_mode_enabled", &self.voice_mode_enabled)
            .field("voice_turn_detection", &self.voice_turn_detection)
            .field("voice_stt", &self.voice_stt)
            .field("voice_tts", &self.voice_tts)
            .field("openai_base_url", &self.openai_base_url)
            .field(
                "openai_api_key",
                &self.openai_api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("openai_stt_model", &self.openai_stt_model)
            .field("openai_tts_model", &self.openai_tts_model)
            .field("openai_tts_voice", &self.openai_tts_voice)
            .finish()
    }
}

impl SpeechConfig {
    /// Projects this config into the `server_info.capabilities.voice` handshake payload.
    pub const fn capabilities(&self) -> VoiceCapabilities {
        VoiceCapabilities {
            dictation: self.dictation_enabled,
            voice: self.voice_mode_enabled,
        }
    }

    /// Returns a secret-free JSON summary suitable for status RPCs and `speech status` CLI.
    pub fn to_redacted_summary(&self) -> Value {
        json!({
            "dictation": {
                "enabled": self.dictation_enabled,
                "provider": self.dictation_provider.as_str(),
            },
            "voice": {
                "enabled": self.voice_mode_enabled,
                "turnDetection": self.voice_turn_detection.as_str(),
                "stt": self.voice_stt.as_str(),
                "tts": self.voice_tts.as_str(),
            },
            "openai": {
                "baseUrl": self.openai_base_url,
                "apiKeyConfigured": self.openai_api_key.as_deref().is_some_and(|k| !k.trim().is_empty()),
                "sttModel": self.openai_stt_model,
                "ttsModel": self.openai_tts_model,
                "ttsVoice": self.openai_tts_voice,
            },
        })
    }

    /// Parses a [`SpeechConfig`] overlay from a daemon configuration JSON object.
    ///
    /// Supports both top-level `speech` and nested `daemon.speech` (with top-level taking priority).
    pub fn from_daemon_config(value: &Value) -> Self {
        let mut cfg = Self::default();
        if let Some(speech) = value
            .get("daemon")
            .and_then(|d| d.get("speech"))
            .and_then(Value::as_object)
        {
            apply_speech_object(&mut cfg, speech);
        }
        if let Some(speech) = value.get("speech").and_then(Value::as_object) {
            apply_speech_object(&mut cfg, speech);
        }
        cfg
    }

    /// Converts this config into a `lyrel.json` patch object under the `"speech"` key.
    pub fn to_config_patch(&self) -> Value {
        let mut openai = serde_json::Map::new();
        openai.insert("baseUrl".to_owned(), json!(self.openai_base_url));
        openai.insert("sttModel".to_owned(), json!(self.openai_stt_model));
        openai.insert("ttsModel".to_owned(), json!(self.openai_tts_model));
        openai.insert("ttsVoice".to_owned(), json!(self.openai_tts_voice));
        match &self.openai_api_key {
            Some(key) => {
                openai.insert("apiKey".to_owned(), json!(key));
            }
            None => {
                openai.insert("apiKey".to_owned(), Value::Null);
            }
        }

        json!({
            "speech": {
                "dictation": {
                    "enabled": self.dictation_enabled,
                    "provider": self.dictation_provider.as_str(),
                },
                "voice": {
                    "enabled": self.voice_mode_enabled,
                    "turnDetection": self.voice_turn_detection.as_str(),
                    "stt": self.voice_stt.as_str(),
                    "tts": self.voice_tts.as_str(),
                },
                "openai": Value::Object(openai),
            }
        })
    }
}

fn apply_speech_object(cfg: &mut SpeechConfig, speech: &serde_json::Map<String, Value>) {
    if let Some(dictation) = speech.get("dictation").and_then(Value::as_object) {
        if let Some(enabled) = dictation.get("enabled").and_then(Value::as_bool) {
            cfg.dictation_enabled = enabled;
        }
        if let Some(provider) = dictation
            .get("provider")
            .and_then(Value::as_str)
            .and_then(SpeechProviderKind::parse_str)
        {
            cfg.dictation_provider = provider;
        }
    }
    if let Some(voice) = speech.get("voice").and_then(Value::as_object) {
        if let Some(enabled) = voice.get("enabled").and_then(Value::as_bool) {
            cfg.voice_mode_enabled = enabled;
        }
        if let Some(td) = voice
            .get("turnDetection")
            .or_else(|| voice.get("turn_detection"))
            .and_then(Value::as_str)
            .and_then(SpeechProviderKind::parse_str)
        {
            cfg.voice_turn_detection = td;
        }
        if let Some(stt) = voice
            .get("stt")
            .and_then(Value::as_str)
            .and_then(SpeechProviderKind::parse_str)
        {
            cfg.voice_stt = stt;
        }
        if let Some(tts) = voice
            .get("tts")
            .and_then(Value::as_str)
            .and_then(SpeechProviderKind::parse_str)
        {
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
        if let Some(api_key_val) = openai.get("apiKey").or_else(|| openai.get("api_key")) {
            if api_key_val.is_null() {
                cfg.openai_api_key = None;
            } else if let Some(api_key) = api_key_val.as_str() {
                let trimmed = api_key.trim();
                cfg.openai_api_key = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                };
            }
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

/// Lightweight hot-switch abstraction allowing managers to resolve live values without rebuilds.
pub trait Resolvable<T>: Send + Sync {
    /// Returns the currently active value.
    fn resolve(&self) -> T;
}

/// Hot-switchable [`SpeechConfig`] resolver backed directly by [`DaemonConfigStore`].
///
/// Reads missing keys from legacy `$LYREL_HOME/paseo.json` via [`DaemonConfigStore`], persists
/// updates atomically to `$LYREL_HOME/lyrel.json`, and preserves unknown sibling config keys.
pub struct SpeechConfigResolver {
    store: Arc<DaemonConfigStore>,
}

impl SpeechConfigResolver {
    /// Creates a resolver backed by `store`.
    pub fn new(store: Arc<DaemonConfigStore>) -> Self {
        Self { store }
    }

    /// Persists `next` atomically via `store` and returns the resolved snapshot.
    pub fn update(&self, next: &SpeechConfig) -> Result<SpeechConfig, DaemonConfigError> {
        let patch = next.to_config_patch();
        let updated = self.store.apply_patch(&patch)?;
        Ok(SpeechConfig::from_daemon_config(&updated))
    }

    /// Deep-merges a partial JSON patch into `lyrel.json` and returns the new [`SpeechConfig`].
    pub fn apply_patch(&self, patch: &Value) -> Result<SpeechConfig, DaemonConfigError> {
        let updated = self.store.apply_patch(patch)?;
        Ok(SpeechConfig::from_daemon_config(&updated))
    }

    /// Subscribes to live configuration change notifications from `store`.
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.store.subscribe()
    }
}

impl Resolvable<SpeechConfig> for SpeechConfigResolver {
    fn resolve(&self) -> SpeechConfig {
        SpeechConfig::from_daemon_config(&self.store.get())
    }
}
